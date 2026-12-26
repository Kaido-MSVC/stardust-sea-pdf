//! JPEG 2000（ISO/IEC 15444-1）解碼。範圍與上限見 ADR-028。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::color::Space;
use crate::syntax::object::cancelled;
use crate::{Budget, Error};

mod block;
mod canvas;
mod codestream;
mod container;
mod mq;
mod packet;
#[cfg(test)]
mod tests;
mod tile;
mod wavelet;

use block::Block;
use canvas::{Canvas, Mix, Value, real, rounded, unmix};
use codestream::{Codestream, Component, Tile};
use container::{Channel, Container, FileColor, Role};
use packet::{Chunks, Reader};
use tile::{Layout, ceil_shift};
use wavelet::Wave;

/// 一張圖片的分區與碼塊數上限，兩者各自累計。
const MAX_CELLS: usize = 1 << 22;

/// 無法解碼的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    Malformed,
    /// 未支援的功能名稱。
    Unsupported(&'static str),
    /// 取消或超過上限。
    Engine(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Engine(error)
    }
}

type Outcome<T> = Result<T, Failure>;

/// 圖片字典指定的色彩空間。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// 沒有指定，採用檔內的色彩。
    File,
    /// 不展開檔內的調色盤。
    Indexed,
    Rgb,
    /// 其他色彩空間，附上分量數。
    Other(usize),
}

/// `SMaskInData` 的值（ISO 32000-2 表 87）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opacity {
    Ignored,
    Straight,
    Premultiplied,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Request {
    pub(crate) wanted: Wanted,
    pub(crate) opacity: Opacity,
    /// 縮小解碼，使長邊不超過此值。層級不足時可能仍較大。
    pub(crate) edge: usize,
    /// 解碼後的像素上限。
    pub(crate) pixels: usize,
}

/// 解碼結果。
#[derive(Debug)]
pub(crate) struct Picture {
    pub(crate) size: [usize; 2],
    /// 檔內的色彩空間。採用圖片字典的指定時為 `None`。
    pub(crate) space: Option<Space>,
    /// 每個樣本的有效位元數。
    pub(crate) depth: u8,
    /// 逐像素排列。`depth` 超過 8 時，每個樣本為兩個位元組，高位在前。
    pub(crate) samples: ManagedVec<u8>,
    /// 每個像素的不透明度。
    pub(crate) opacity: Option<ManagedVec<u8>>,
    /// 沒有任何資料的範圍：左、上、右、下。
    pub(crate) missing: Vec<[usize; 4]>,
    pub(crate) is_partial: bool,
    /// 確定不是無失真，也沒有使用檔內的調色盤。
    pub(crate) is_lossy: bool,
}

struct Env<'a> {
    pool: &'a Rc<BufferPool>,
    cancel: &'a AtomicBool,
    /// 尚未計入預算的工作量。
    work: Cell<usize>,
    budget: RefCell<&'a mut Budget>,
    cells: Cell<usize>,
    is_partial: Cell<bool>,
    /// 使用不可逆的小波。
    is_irreversible: Cell<bool>,
    /// 編碼時捨棄了部分的位元平面。
    is_reduced: Cell<bool>,
    /// 合併碼字用的暫存區。
    scratch: RefCell<Vec<u8>>,
}

impl Env<'_> {
    fn check(&self) -> crate::Result<()> {
        cancelled(self.cancel)
    }

    /// 計入工作量，約為走訪的係數數。
    fn spend(&self, amount: usize) -> crate::Result<()> {
        /// 累積到一定的量才計入預算並檢查取消。
        const STEP: usize = 1 << 20;
        let work = self.work.get().saturating_add(amount);
        if work < STEP {
            self.work.set(work);
            return Ok(());
        }
        self.work.set(0);
        self.budget.borrow_mut().wave(work, self.cancel)
    }

    /// 計入分區或碼塊。
    fn count(&self, amount: usize) -> crate::Result<()> {
        let left = self.cells.get().checked_sub(amount);
        self.cells.set(left.ok_or(Error::Limit)?);
        Ok(())
    }

    fn note_partial(&self) {
        self.is_partial.set(true);
    }
}

/// 座標換成索引。支援的平台上 `usize` 至少 32 位元。
fn index(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// 輸出的色版與色彩。
struct Plan {
    /// 各色彩的來源。
    colors: Vec<Channel>,
    opacity: Option<Channel>,
    space: Option<Space>,
    is_ycc: bool,
}

impl Plan {
    fn new(container: &Container<'_>, stream: &Codestream<'_>, request: &Request) -> Outcome<Self> {
        let components = &stream.frame.components;
        let channels = if request.wanted == Wanted::Indexed {
            (0..components.len())
                .map(|component| Channel {
                    component,
                    column: None,
                })
                .collect()
        } else {
            container.channels(components.len())
        };
        let available = channels.len().saturating_sub(container.opacities());
        let wanted = match request.wanted {
            Wanted::File => None,
            Wanted::Indexed => Some(1),
            Wanted::Rgb => Some(3),
            Wanted::Other(count) => Some(count),
        };
        // 分量數不足時，字典的色彩空間不可能正確。
        let wanted = wanted.filter(|&count| count <= available);
        let space = match (wanted, container.color) {
            (Some(_), _) => None,
            (None, Some(FileColor::Gray)) if available >= 1 => Some(Space::Gray),
            (None, Some(FileColor::Rgb | FileColor::Ycc)) if available >= 3 => Some(Space::Rgb),
            (None, Some(FileColor::Cmyk)) if available >= 4 => Some(Space::Cmyk),
            (None, Some(FileColor::Other)) => {
                return Err(Failure::Unsupported("檔內的色彩空間"));
            }
            (None, _) => Some(match available {
                1 | 2 => Space::Gray,
                3 => Space::Rgb,
                4 if stream.mixes => Space::Rgb,
                4 | 5 => Space::Cmyk,
                _ => return Err(Failure::Unsupported("成分數")),
            }),
        };
        let count = wanted.unwrap_or_else(|| space.map_or(0, Space::count));
        let find = |role: Role| {
            (0..channels.len())
                .find(|&at| container.role(at, count) == role)
                .and_then(|at| channels.get(at).copied())
        };
        let colors: Vec<_> = (0..count)
            .filter_map(|at| find(Role::Color(at)).or_else(|| channels.get(at).copied()))
            .collect();
        let opacity = match request.opacity {
            Opacity::Ignored => None,
            Opacity::Straight | Opacity::Premultiplied => find(Role::Opacity),
        };
        for channel in colors.iter().chain(&opacity) {
            let columns = container.palette.as_ref().map_or(0, |p| p.depths.len());
            if channel.component >= components.len()
                || channel.column.is_some_and(|column| column >= columns)
            {
                return Err(Failure::Malformed);
            }
        }
        let is_rgb =
            space == Some(Space::Rgb) || (space.is_none() && request.wanted == Wanted::Rgb);
        // 色度縮減取樣的三成分影像不可能是 RGB。
        let is_subsampled = matches!(
            colors.as_slice(),
            [luma, blue, red] if colors.iter().all(|color| color.column.is_none())
                && components[blue.component].step == components[red.component].step
                && components[blue.component].step != components[luma.component].step
        );
        Ok(Self {
            is_ycc: is_rgb && (container.color == Some(FileColor::Ycc) || is_subsampled),
            colors,
            opacity,
            space,
        })
    }

    fn channels(&self) -> impl Iterator<Item = &Channel> {
        self.colors.iter().chain(&self.opacity)
    }
}

/// 解碼整張圖片。
pub(crate) fn decode(
    data: &[u8],
    request: &Request,
    budget: &mut Budget,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Picture, Failure> {
    let container = Container::read(data)?;
    let stream = Codestream::read(container.stream)?;
    let env = Env {
        pool,
        cancel,
        work: Cell::new(0),
        budget: RefCell::new(budget),
        cells: Cell::new(MAX_CELLS),
        is_partial: Cell::new(stream.is_cut),
        is_irreversible: Cell::new(false),
        is_reduced: Cell::new(false),
        scratch: RefCell::default(),
    };
    let plan = Plan::new(&container, &stream, request)?;
    let grid = Grid::new(&stream, request)?;
    let components = &stream.frame.components;
    let mut needed = vec![false; components.len()];
    for channel in plan.channels() {
        needed[channel.component] = true;
    }
    if stream.mixes && components.len() >= 3 && needed[..3].contains(&true) {
        needed[..3].fill(true);
    }
    let mut canvases = Vec::with_capacity(components.len());
    for (component, is_needed) in components.iter().zip(&needed) {
        let canvas = is_needed.then(|| grid.canvas(component, &env));
        canvases.push(canvas.transpose()?);
    }
    let mut missing = Vec::new();
    let mut block = Block::default();
    let [across, down] = stream.frame.grid();
    for number in 0..across * down {
        env.check()?;
        let rect = stream.frame.tile(number);
        let number = u16::try_from(number).map_err(|_| Failure::Malformed)?;
        let done = stream.tile(number).and_then(|tile| {
            let place = Place {
                rect,
                components,
                reduction: grid.reduction,
            };
            place.decode(container.stream, tile, &mut canvases, &mut block, &env)
        });
        match done {
            Ok(Progress::Drawn) => {}
            Ok(Progress::Empty) | Err(Failure::Malformed) => {
                env.note_partial();
                missing.push(grid.area(rect));
            }
            Err(failure) => return Err(failure),
        }
    }
    let count = usize::try_from(across * down).unwrap_or(usize::MAX);
    if missing.len() == count {
        return Err(Failure::Malformed);
    }
    let mut output = Output::new(&plan, &container, components, &canvases, &grid)?;
    let (samples, opacity) = output.write(request.opacity, &env)?;
    let depth = output.depth;
    drop(output);
    // 剩餘的零頭也要計入。
    let work = env.work.take();
    env.budget.borrow_mut().wave(work, cancel)?;
    // 資料不完整時，缺少的位元平面可能是損壞造成的。
    let is_reduced = env.is_reduced.get() && !env.is_partial.get();
    let has_palette = plan.colors.iter().any(|color| color.column.is_some());
    Ok(Picture {
        is_lossy: (env.is_irreversible.get() || is_reduced) && !has_palette,
        size: grid.size,
        space: plan.space,
        depth,
        samples,
        opacity,
        missing,
        is_partial: env.is_partial.get(),
    })
}

/// 輸出的格線：以取樣最密的成分為準，再依解析度層級縮小。
struct Grid {
    /// 參考格線上的間隔。
    step: [u32; 2],
    image: [u32; 4],
    /// 捨棄的解析度層級數。
    reduction: u8,
    origin: [u32; 2],
    size: [usize; 2],
}

impl Grid {
    fn new(stream: &Codestream<'_>, request: &Request) -> Outcome<Self> {
        let components = &stream.frame.components;
        let step = [0, 1].map(|axis| {
            let steps = components.iter().map(|component| component.step[axis]);
            steps.min().unwrap_or(1)
        });
        let mut grid = Self {
            step,
            image: stream.frame.image,
            reduction: 0,
            origin: [0; 2],
            size: [0; 2],
        };
        loop {
            let [x0, y0, x1, y1] = grid.scaled(stream.frame.image);
            grid.origin = [x0, y0];
            grid.size = wavelet::size([x0, y0, x1, y1]);
            let longest = grid.size[0].max(grid.size[1]);
            if longest <= request.edge || grid.reduction == stream.levels {
                break;
            }
            grid.reduction += 1;
        }
        let area = grid.size[0].checked_mul(grid.size[1]);
        match area {
            Some(0) => Err(Failure::Malformed),
            Some(area) if area <= request.pixels => Ok(grid),
            _ => Err(Error::Limit.into()),
        }
    }

    /// 參考格線上的範圍換成輸出的座標。
    fn scaled(&self, rect: [u32; 4]) -> [u32; 4] {
        std::array::from_fn(|edge| {
            ceil_shift(rect[edge].div_ceil(self.step[edge % 2]), self.reduction)
        })
    }

    /// 圖磚涵蓋的輸出範圍。
    fn area(&self, rect: [u32; 4]) -> [usize; 4] {
        let scaled = self.scaled(rect);
        std::array::from_fn(|edge| index(scaled[edge] - self.origin[edge % 2]))
    }

    fn canvas(&self, component: &Component, env: &Env<'_>) -> Outcome<Canvas> {
        let edge = |edge: usize| {
            ceil_shift(
                self.image[edge].div_ceil(component.step[edge % 2]),
                self.reduction,
            )
        };
        let rect = [edge(0), edge(1), edge(2), edge(3)];
        let size = wavelet::size(rect);
        if size.contains(&0) {
            return Err(Failure::Malformed);
        }
        Canvas::new([rect[0], rect[1]], size, component.depth, env)
    }

    /// 輸出的每一格對應到成分的哪一格。
    fn positions(&self, axis: usize, component: &Component, canvas: &Canvas) -> Vec<usize> {
        let [step, own] = [self.step[axis], component.step[axis]].map(u64::from);
        let origin = u64::from(canvas.origin[axis]);
        let last = canvas.size[axis] - 1;
        (u64::from(self.origin[axis])..)
            .take(self.size[axis])
            .map(|at| {
                let at = (at * step / own).saturating_sub(origin);
                usize::try_from(at).unwrap_or(last).min(last)
            })
            .collect()
    }
}

/// 圖磚的位置與要解碼的層級。
struct Place<'a> {
    rect: [u32; 4],
    components: &'a [Component],
    reduction: u8,
}

/// 圖磚是否有任何資料。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Progress {
    Drawn,
    Empty,
}

impl Place<'_> {
    fn decode(
        &self,
        data: &[u8],
        tile: Tile,
        canvases: &mut [Option<Canvas>],
        block: &mut Block,
        env: &Env<'_>,
    ) -> Outcome<Progress> {
        let [x0, y0, x1, y1] = self.rect;
        if x0 >= x1 || y0 >= y1 {
            return Ok(Progress::Drawn);
        }
        let settings = tile.settings;
        let mut layout = Layout::new(self.rect, self.components, &settings, env)?;
        let reader = Reader::new(data, tile.bodies, tile.headers, env)?;
        let (chunks, count) = reader.run(&mut layout, &settings.progressions(), env)?;
        if count == 0 && !layout.precincts.is_empty() {
            return Ok(Progress::Empty);
        }
        for (number, canvas) in canvases.iter_mut().enumerate() {
            let Some(canvas) = canvas else { continue };
            if layout.planes[number].reversible {
                if layout.is_reduced(number) {
                    env.is_reduced.set(true);
                }
                let convert = |value: i32, _| value / 2;
                self.draw(&layout, number, canvas, &chunks, block, convert, env)?;
            } else {
                env.is_irreversible.set(true);
                let convert = |value: i32, step: f32| real(value) * 0.5 * step;
                self.draw(&layout, number, canvas, &chunks, block, convert, env)?;
            }
        }
        if settings.mixes {
            self.unmix(&layout, canvases, env)?;
        }
        Ok(Progress::Drawn)
    }

    /// 還原一個成分並存入畫布。
    #[expect(clippy::too_many_arguments, reason = "只在 `decode` 內呼叫兩次")]
    fn draw<T: Wave + Value>(
        &self,
        layout: &Layout,
        number: usize,
        canvas: &mut Canvas,
        chunks: &Chunks<'_>,
        block: &mut Block,
        convert: impl Fn(i32, f32) -> T,
        env: &Env<'_>,
    ) -> Outcome<()> {
        let levels = &layout.planes[number].levels;
        let count = levels
            .len()
            .checked_sub(self.reduction.into())
            .filter(|&count| count > 0)
            .ok_or(Failure::Malformed)?;
        let rect = levels[count - 1].rect;
        let [width, height] = wavelet::size(rect);
        if width == 0 || height == 0 {
            return Ok(());
        }
        let values = layout.restore(number, count, chunks, block, convert, env)?;
        let [x, y] = [0, 1].map(|axis| index(rect[axis] - canvas.origin[axis]));
        for (row, values) in values.chunks_exact(width).enumerate() {
            canvas.store([x, y + row], values);
        }
        Ok(())
    }

    fn unmix(
        &self,
        layout: &Layout,
        canvases: &mut [Option<Canvas>],
        env: &Env<'_>,
    ) -> Outcome<()> {
        let [first, second, third, ..] = canvases else {
            return Ok(());
        };
        let (Some(a), Some(b), Some(c)) = (&first, &second, &third) else {
            return Ok(());
        };
        let planes = &layout.planes[..3];
        let steps = &self.components[..3];
        let is_uniform = planes.iter().all(|p| p.reversible == planes[0].reversible)
            && steps
                .iter()
                .all(|component| component.step == steps[0].step)
            && [b, c].iter().all(|other| other.bits() == a.bits());
        if !is_uniform {
            // 規格不允許，保留未轉換的樣本。
            env.note_partial();
            return Ok(());
        }
        let mix = if planes[0].reversible {
            Mix::Reversible
        } else {
            Mix::Irreversible
        };
        let rect = self.rect;
        let edges: [u32; 4] = std::array::from_fn(|edge| {
            ceil_shift(rect[edge].div_ceil(steps[0].step[edge % 2]), self.reduction)
        });
        let start = [0, 1].map(|axis| index(edges[axis] - a.origin[axis]));
        let size = wavelet::size(edges);
        let mut taken = [first.take(), second.take(), third.take()];
        if let [Some(a), Some(b), Some(c)] = &mut taken {
            unmix([a, b, c], start, size, mix, env)?;
        }
        [*first, *second, *third] = taken;
        Ok(())
    }
}

/// 一個輸出色版的樣本來源。
struct Source<'a> {
    canvas: &'a Canvas,
    /// 輸出的每一欄與每一列對應的樣本。
    columns: Vec<usize>,
    rows: Vec<usize>,
    is_direct: bool,
    /// 成分的位元數。
    depth: u8,
    /// 調色盤中對應的一欄，以及位元數。
    table: Option<(Vec<i32>, u8)>,
}

impl Source<'_> {
    fn depth(&self) -> u8 {
        self.table.as_ref().map_or(self.depth, |(_, depth)| *depth)
    }

    /// 讀出一列，數值為 0 至 2 的 `depth` 次方減 1。
    fn read(&self, y: usize, buffer: &mut [i32], row: &mut [i32]) {
        let bits = self.canvas.bits();
        let half = 1 << (bits - 1);
        let offset = 1 << (self.depth - 1);
        let most = top(self.depth);
        let level = |value: i32| ((value.saturating_add(half) >> bits) + offset).clamp(0, most);
        self.canvas.load([0, self.rows[y]], buffer);
        if self.is_direct {
            for (target, &value) in row.iter_mut().zip(&*buffer) {
                *target = level(value);
            }
        } else {
            for (target, &column) in row.iter_mut().zip(&self.columns) {
                *target = level(buffer[column]);
            }
        }
        if let Some((table, _)) = &self.table {
            for value in row {
                let at = usize::try_from(*value).unwrap_or(0).min(table.len() - 1);
                *value = table[at];
            }
        }
    }
}

/// `depth` 位元的最大值。
fn top(depth: u8) -> i32 {
    (1 << depth) - 1
}

/// 將成分的樣本組成逐像素排列的色版。
struct Output<'a> {
    sources: Vec<Source<'a>>,
    colors: usize,
    is_ycc: bool,
    size: [usize; 2],
    depth: u8,
}

impl<'a> Output<'a> {
    fn new(
        plan: &Plan,
        container: &Container<'_>,
        components: &[Component],
        canvases: &'a [Option<Canvas>],
        grid: &Grid,
    ) -> Outcome<Self> {
        let source = |channel: &Channel| {
            let component = &components[channel.component];
            let canvas = canvases[channel.component].as_ref();
            let canvas = canvas.ok_or(Failure::Malformed)?;
            let table = channel.column.zip(container.palette.as_ref());
            let table = table.map(|(column, palette)| {
                let values = palette.values.iter().skip(column);
                let values = values.step_by(palette.depths.len());
                (
                    values.copied().map(i32::from).collect(),
                    palette.depths[column],
                )
            });
            let columns = grid.positions(0, component, canvas);
            Ok(Source {
                is_direct: columns.len() == canvas.size[0]
                    && columns.iter().enumerate().all(|(at, &column)| at == column),
                columns,
                rows: grid.positions(1, component, canvas),
                canvas,
                depth: component.depth,
                table,
            })
        };
        let sources = plan.channels().map(source).collect::<Outcome<Vec<_>>>()?;
        let depths = sources[..plan.colors.len()].iter().map(Source::depth);
        Ok(Self {
            depth: depths.max().ok_or(Failure::Malformed)?,
            colors: plan.colors.len(),
            is_ycc: plan.is_ycc,
            size: grid.size,
            sources,
        })
    }

    fn write(
        &mut self,
        opacity: Opacity,
        env: &Env<'_>,
    ) -> Outcome<(ManagedVec<u8>, Option<ManagedVec<u8>>)> {
        let [width, height] = self.size;
        let bytes = if self.depth > 8 { 2 } else { 1 };
        let mut samples = ManagedVec::new(env.pool);
        samples.resize(width * height * self.colors * bytes, 0)?;
        let mut levels = ManagedVec::new(env.pool);
        let has_opacity = self.sources.len() > self.colors;
        if has_opacity {
            levels.resize(width * height, 0)?;
        }
        let longest = self.sources.iter().map(|source| source.canvas.size[0]);
        let mut buffer = vec![0; longest.max().unwrap_or(0)];
        let mut rows = vec![vec![0; width]; self.sources.len()];
        for (y, target) in samples
            .chunks_exact_mut(width * self.colors * bytes)
            .enumerate()
        {
            env.check()?;
            for (source, row) in self.sources.iter().zip(&mut rows) {
                source.read(y, &mut buffer[..source.canvas.size[0]], row);
            }
            let (colors, alpha) = rows.split_at_mut(self.colors);
            if let ([luma, blue, red], true) = (&mut *colors, self.is_ycc) {
                to_rgb([luma, blue, red], self.sources[0].depth);
            }
            for (source, row) in self.sources.iter().zip(&mut *colors) {
                rescale(row, source.depth(), self.depth);
            }
            if let Some(alpha) = alpha.first() {
                let most = top(self.sources[self.colors].depth());
                if opacity == Opacity::Premultiplied {
                    for row in &mut *colors {
                        separate(row, alpha, most, top(self.depth));
                    }
                }
                let levels = &mut levels[y * width..][..width];
                for (level, &alpha) in levels.iter_mut().zip(alpha) {
                    *level = u8::try_from((alpha * 255 + most / 2) / most).unwrap_or(u8::MAX);
                }
            }
            for (channel, row) in colors.iter().enumerate() {
                let pixels = target.chunks_exact_mut(self.colors * bytes);
                for (pixel, &value) in pixels.zip(row) {
                    let [.., high, low] = value.to_be_bytes();
                    if bytes == 1 {
                        pixel[channel] = low;
                    } else {
                        pixel[2 * channel] = high;
                        pixel[2 * channel + 1] = low;
                    }
                }
            }
        }
        Ok((samples, has_opacity.then_some(levels)))
    }
}

/// 統一各色版的位元數。
fn rescale(row: &mut [i32], from: u8, to: u8) {
    if from == to {
        return;
    }
    let [from, to] = [from, to].map(|depth| i64::from(top(depth)));
    for value in row {
        let scaled = (i64::from(*value) * to + from / 2) / from;
        *value = i32::try_from(scaled).unwrap_or(0);
    }
}

/// 還原預乘的色彩。完全透明的像素沒有色彩。
fn separate(row: &mut [i32], alpha: &[i32], most: i32, top: i32) {
    for (value, &alpha) in row.iter_mut().zip(alpha) {
        let [color, scale, alpha] = [*value, most, alpha].map(i64::from);
        let color = (color * scale + alpha / 2).checked_div(alpha).unwrap_or(0);
        *value = i32::try_from(color).unwrap_or(top).min(top);
    }
}

/// sYCC 轉為 RGB（IEC 61966-2-1 附錄 F）。
fn to_rgb([luma, blue, red]: [&mut Vec<i32>; 3], depth: u8) {
    let center = 1 << (depth - 1);
    let limit = |value: f32| rounded(value).clamp(0, top(depth));
    for ((luma, blue), red) in luma.iter_mut().zip(blue).zip(red) {
        let [y, cb, cr] = [*luma, *blue - center, *red - center].map(real);
        *luma = limit(y + 1.402 * cr);
        *blue = limit(y - 0.344_136 * cb - 0.714_136 * cr);
        *red = limit(y + 1.772 * cb);
    }
}
