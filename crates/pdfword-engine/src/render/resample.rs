//! 圖片取樣，契約見 ADR-019。
//!
//! 縮小時取目的像素範圍內的面積平均，放大時依 `Interpolate` 取最近像素或雙線性。
//! 顏色先乘上同一位置的遮罩再平均，完全透明處的顏色因此不會滲入邊緣。
#![expect(
    clippy::many_single_char_names,
    reason = "沿用仿射矩陣與圖片座標的數學記號"
)]
use std::rc::Rc;

use super::flat::{Meter, Point, coordinate};
use super::storage::push;
use crate::buffers::{BufferPool, ManagedVec};
use crate::content::Matrix;
use crate::image::{Interpolation, Placement};
use crate::{Error, Result};

/// 每像素跨過的格數超過此值才算縮小。等比例時直接取用原像素。
const SHRINK: f64 = 1. + 1e-9;
/// 斜置縮小時，每像素至少取樣的條數，以及每格的條數。
const MIN_LINES: f64 = 4.;
const LINES_PER_CELL: f64 = 4.;

/// 8 位元值到 0 至 1 的比例。
const UNIT: f64 = 1. / 255.;

/// 預乘 alpha 的顏色，範圍 0 至 1。
pub(super) type Texel = [f64; 4];

/// 一張格點資料。圖片與遮罩各有自己的尺寸與旗標，共用同一個單位方形。
struct Grid<'a> {
    size: [usize; 2],
    extent: [f64; 2],
    /// 一格的單位長度。
    step: [f64; 2],
    data: &'a [u8],
    /// 放大時採用雙線性。
    smooth: bool,
}

impl<'a> Grid<'a> {
    fn new(
        size: [usize; 2],
        channels: usize,
        data: &'a [u8],
        interpolation: Interpolation,
    ) -> Result<Self> {
        let count = size[0]
            .checked_mul(size[1])
            .and_then(|count| count.checked_mul(channels));
        if data.is_empty() || count != Some(data.len()) {
            return Err(Error::InvalidGeometry);
        }
        let extent = [coordinate(size[0])?, coordinate(size[1])?];
        Ok(Self {
            size,
            extent,
            step: extent.map(f64::recip),
            data,
            smooth: interpolation == Interpolation::On,
        })
    }

    /// 單位座標所在的格，界外取最近的邊緣。
    fn cell(&self, axis: usize, at: f64) -> usize {
        floor(at * self.extent[axis]).min(self.size[axis] - 1)
    }

    fn index(&self, [s, t]: Point) -> usize {
        self.cell(1, t) * self.size[0] + self.cell(0, s)
    }

    /// 雙線性的低格、高格與高格的權重。
    fn tap(&self, k: usize, at: f64) -> (usize, usize, f64) {
        let x = (at * self.extent[k] - 0.5).max(0.);
        let low = floor(x).min(self.size[k] - 1);
        // 不用 `fract`：基準 x86-64 沒有對應指令，會變成函式呼叫。
        let part = x - u32::try_from(low).map_or(0., f64::from);
        (low, (low + 1).min(self.size[k] - 1), part.min(1.))
    }

    /// 雙線性的四個格與權重。
    fn taps(&self, at: Point) -> [([usize; 2], f64); 4] {
        let ((l, r, x), (t, b, y)) = (self.tap(0, at[0]), self.tap(1, at[1]));
        [
            ([l, t], (1. - x) * (1. - y)),
            ([r, t], x * (1. - y)),
            ([l, b], (1. - x) * y),
            ([r, b], x * y),
        ]
    }

    /// 單通道格點在一個矩形四角的雙線性值，範圍 0 至 1，依列排列。
    fn corners(&self, columns: [f64; 2], rows: [f64; 2]) -> [[f64; 2]; 2] {
        let columns = columns.map(|s| self.tap(0, s));
        rows.map(|t| {
            let (top, bottom, y) = self.tap(1, t);
            let row = |index: usize| &self.data[index * self.size[0]..][..self.size[0]];
            let (top, bottom) = (row(top), row(bottom));
            columns.map(|(l, r, x)| {
                let level = |row: &[u8]| mix(f64::from(row[l]), f64::from(row[r]), x);
                mix(level(top), level(bottom), y) * UNIT
            })
        })
    }

    /// 單通道格點的雙線性值，範圍 0 至 1。
    fn blurred(&self, at: Point) -> f64 {
        self.corners([at[0]; 2], [at[1]; 2])[0][0]
    }

    /// 格中心的單位座標。
    fn center(&self, cell: [usize; 2]) -> Point {
        std::array::from_fn(|k| {
            let cell = u32::try_from(cell[k]).map_or(0., f64::from);
            (cell + 0.5) / self.extent[k]
        })
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "負值與 NaN 飽和為零，呼叫端再限制上限"
)]
fn floor(value: f64) -> usize {
    value as usize
}

/// 面積平均中，圖片與遮罩格位都固定的一小段。
#[derive(Clone, Copy)]
struct Piece {
    color: usize,
    mask: usize,
    weight: f64,
}

/// 沿裝置一軸，每個像素對應的各段。
struct Axis {
    first: usize,
    /// 第 i 個像素的各段是 `pieces[starts[i]..starts[i + 1]]`。
    starts: ManagedVec<usize>,
    pieces: ManagedVec<Piece>,
}

impl Axis {
    fn at(&self, pixel: usize) -> Result<&[Piece]> {
        let i = pixel
            .checked_sub(self.first)
            .ok_or(Error::InvalidGeometry)?;
        let (Some(&from), Some(&to)) = (self.starts.get(i), self.starts.get(i + 1)) else {
            return Err(Error::InvalidGeometry);
        };
        self.pieces.get(from..to).ok_or(Error::InvalidGeometry)
    }
}

enum Plan {
    /// 每個像素只取中心一點。
    Center,
    /// 軸向或直角旋轉的縮小，兩軸各自精確求面積。`turned` 表示圖片橫軸沿裝置縱軸。
    Aligned { axes: [Axis; 2], turned: bool },
    /// 斜置的縮小。在像素範圍內沿圖片橫軸均勻取條，每條精確求長度平均。
    /// `forward` 由單位座標到裝置。另一張格點放大且平滑時，直放的圖片也採用此法。
    Slanted { forward: Matrix },
}

pub(super) struct Resampler<'a> {
    color: Grid<'a>,
    mask: Option<Grid<'a>>,
    /// 遮罩比平滑放大的圖片細緻時，圖片每格可見的比例。
    visible: Option<ManagedVec<u8>>,
    /// 裝置座標到單位座標，第二軸由圖片上緣往下。
    inverse: Matrix,
    plan: Plan,
}

/// 需要取樣的裝置像素範圍 `[左, 上, 右, 下)`。
pub(super) type Region = [usize; 4];

impl<'a> Resampler<'a> {
    /// `forward` 是 PDF 圖片單位方形到裝置的映射，`inverse` 是其反矩陣。
    pub(super) fn new(
        placement: &'a Placement,
        [forward, inverse]: [Matrix; 2],
        region: Region,
        pool: &Rc<BufferPool>,
        meter: &mut Meter<'_>,
    ) -> Result<Self> {
        let asset = &placement.asset;
        let external = asset.external.as_ref();
        let color = Grid::new(
            [asset.width, asset.height],
            4,
            external.map_or_else(|| asset.rgba(), |mask| &mask.source_rgba),
            placement.interpolate,
        )?;
        let mask = external
            .map(|m| Grid::new([m.width, m.height], 1, &m.opacity, m.interpolation))
            .transpose()?;
        // PDF 圖片的第一列在上緣，取樣座標改由上往下。
        let [a, b, c, d, e, f] = inverse.0;
        let inverse = Matrix([a, -b, c, -d, e, 1. - f]);
        let [a, b, c, d, e, f] = forward.0;
        let forward = Matrix([a, b, -c, -d, e + c, f + d]);
        let mut sampler = Self {
            color,
            mask,
            visible: None,
            inverse,
            plan: Plan::Center,
        };
        // 雙線性只用於放大。
        let color = sampler.shrinks(&sampler.color);
        let mask = sampler.mask.as_ref().is_some_and(|m| sampler.shrinks(m));
        sampler.color.smooth &= !color;
        if let Some(grid) = &mut sampler.mask {
            grid.smooth &= !mask;
        }
        sampler.visible = sampler.visible(pool, meter)?;
        if color || mask {
            sampler.plan = sampler.plan(forward, region, pool, meter)?;
        }
        Ok(sampler)
    }

    /// 只取遮罩的一點無法代表整格，內插時會跳色，因此取整格的平均。
    fn visible(
        &self,
        pool: &Rc<BufferPool>,
        meter: &mut Meter<'_>,
    ) -> Result<Option<ManagedVec<u8>>> {
        let [w, h] = self.color.size;
        let Some(mask) = &self.mask else {
            return Ok(None);
        };
        if !self.color.smooth || (mask.size[0] <= w && mask.size[1] <= h) {
            return Ok(None);
        }
        // 圖片第 `cell` 格在遮罩上的範圍。
        let span = |k: usize, cell: usize| {
            let (from, to) = (cell * mask.size[k], (cell + 1) * mask.size[k]);
            from / self.color.size[k]..to.div_ceil(self.color.size[k])
        };
        let mut shares = ManagedVec::new(pool);
        for y in 0..h {
            for x in 0..w {
                let (rows, columns) = (span(1, y), span(0, x));
                let count = rows.len() * columns.len();
                meter.pay(count)?;
                let sum: usize = rows
                    .map(|row| {
                        let row = &mask.data[row * mask.size[0]..][columns.clone()];
                        row.iter().copied().map(usize::from).sum::<usize>()
                    })
                    .sum();
                // 進位讓稍微可見的格仍有權重。
                let share = u8::try_from(sum.div_ceil(count)).map_err(|_| Error::Limit)?;
                push(&mut shares, share, pool)?;
            }
        }
        Ok(Some(shares))
    }

    /// 裝置上移動一個像素時，在格點上移動超過一格。
    fn shrinks(&self, grid: &Grid<'_>) -> bool {
        let [a, b, c, d, ..] = self.inverse.0;
        let [w, h] = grid.extent;
        (a * w).hypot(b * h) > SHRINK || (c * w).hypot(d * h) > SHRINK
    }

    /// 縮小時的取樣方式。
    fn plan(
        &self,
        forward: Matrix,
        [left, top, right, bottom]: Region,
        pool: &Rc<BufferPool>,
        meter: &mut Meter<'_>,
    ) -> Result<Plan> {
        let [a, b, c, d, e, f] = self.inverse.0;
        let grids = || std::iter::once(&self.color).chain(&self.mask);
        // 整個輸出範圍內的偏移不到千分之一格時，視為沒有傾斜。
        let reach = grids().fold(0_f64, |n, g| n.max(g.extent[0]).max(g.extent[1]))
            * f64::from(super::page::MAX_SIDE);
        let flat = |u: f64, v: f64| u.abs().max(v.abs()) * reach < 1e-3;
        let smooth = grids().any(|grid| grid.smooth);
        let turned = flat(a, d);
        if smooth || !(turned || flat(b, c)) {
            return Ok(Plan::Slanted { forward });
        }
        let (columns, rows) = ([left, right], [top, bottom]);
        let axes = if turned {
            [
                self.axis(0, [c, e], rows, pool, meter)?,
                self.axis(1, [b, f], columns, pool, meter)?,
            ]
        } else {
            [
                self.axis(0, [a, e], columns, pool, meter)?,
                self.axis(1, [d, f], rows, pool, meter)?,
            ]
        };
        Ok(Plan::Aligned { axes, turned })
    }

    /// 圖片第 `k` 軸的單位座標為 `slope`·裝置座標 + `offset`。
    fn axis(
        &self,
        k: usize,
        [slope, offset]: [f64; 2],
        [first, end]: [usize; 2],
        pool: &Rc<BufferPool>,
        meter: &mut Meter<'_>,
    ) -> Result<Axis> {
        let mut starts = ManagedVec::new(pool);
        let mut pieces = ManagedVec::new(pool);
        push(&mut starts, 0, pool)?;
        let shrinks = |grid: &Grid<'_>| slope.abs() * grid.extent[k] > SHRINK;
        for pixel in first..end {
            let x = coordinate(pixel)?;
            let (p, q) = (slope * x + offset, slope * (x + 1.) + offset);
            let middle = p.midpoint(q).clamp(0., 1.);
            let (from, to) = (p.min(q).max(0.), p.max(q).min(1.));
            // 沒有縮小的格點固定取像素中心。
            let area = [
                shrinks(&self.color),
                self.mask.as_ref().is_some_and(shrinks),
            ];
            let before = pieces.len();
            self.walk(k, [from, to], (area, middle), |piece| {
                meter.pay(1)?;
                push(&mut pieces, piece, pool)
            })?;
            if pieces.len() == before {
                // 只有捨入誤差才會落在圖片外，取最近的邊緣。
                let piece = Piece {
                    color: self.color.cell(k, middle),
                    mask: self.mask.as_ref().map_or(0, |grid| grid.cell(k, middle)),
                    weight: 1.,
                };
                push(&mut pieces, piece, pool)?;
            }
            push(&mut starts, pieces.len(), pool)?;
        }
        Ok(Axis {
            first,
            starts,
            pieces,
        })
    }

    /// 將第 `k` 軸上的一段依兩張格點的分界切開。
    ///
    /// `area` 標示需要切開的格點，其餘固定取 `middle` 所在的格。
    fn walk(
        &self,
        k: usize,
        [mut from, to]: [f64; 2],
        (area, middle): ([bool; 2], f64),
        mut visit: impl FnMut(Piece) -> Result<()>,
    ) -> Result<()> {
        // 目前所在的格與它的終點。
        let enter = |grid: &Grid<'_>, area: bool| {
            if area {
                let cell = grid.cell(k, from);
                (cell, limit(cell, grid.step[k]))
            } else {
                (grid.cell(k, middle), f64::INFINITY)
            }
        };
        let mut color = enter(&self.color, area[0]);
        let mut mask = (self.mask.as_ref()).map_or((0, f64::INFINITY), |m| enter(m, area[1]));
        while from < to {
            let next = color.1.min(mask.1).min(to);
            if next > from {
                visit(Piece {
                    color: color.0,
                    mask: mask.0,
                    weight: next - from,
                })?;
            }
            let advance = |(cell, end): (usize, f64), grid: &Grid<'_>| {
                if end > next {
                    (cell, end)
                } else if cell + 1 < grid.size[k] {
                    (cell + 1, limit(cell + 1, grid.step[k]))
                } else {
                    (cell, f64::INFINITY)
                }
            };
            color = advance(color, &self.color);
            if let Some(grid) = &self.mask {
                mask = advance(mask, grid);
            }
            from = from.max(next);
        }
        Ok(())
    }

    /// 裝置像素的顏色，已預乘。像素必須位於建立時的範圍內。
    pub(super) fn pixel(&self, x: usize, y: usize, meter: &mut Meter<'_>) -> Result<Texel> {
        match &self.plan {
            Plan::Center => {
                meter.pay(1)?;
                let center = self.unit([x, y], [0.5, 0.5])?;
                Ok(self.sample(center.map(|v| v.clamp(0., 1.))))
            }
            Plan::Aligned { axes, turned } => {
                let [along, down] = if *turned { [y, x] } else { [x, y] };
                let (columns, rows) = (axes[0].at(along)?, axes[1].at(down)?);
                meter.pay(columns.len().checked_mul(rows.len()).ok_or(Error::Limit)?)?;
                Ok(self.average(columns, rows))
            }
            Plan::Slanted { forward } => self.scatter(*forward, [x, y], meter),
        }
    }

    fn unit(&self, [x, y]: [usize; 2], inside: Point) -> Result<Point> {
        self.inverse
            .point([coordinate(x)? + inside[0], coordinate(y)? + inside[1]])
    }

    fn average(&self, columns: &[Piece], rows: &[Piece]) -> Texel {
        let (mut sum, mut area) = ([0.; 4], 0.);
        for row in rows {
            for column in columns {
                let weight = row.weight * column.weight;
                area += weight;
                self.blend(&mut sum, [column, row], weight);
            }
        }
        sum.map(|v| v / area)
    }

    /// 加入一格圖片與一格遮罩重疊的部分。
    fn blend(&self, sum: &mut Texel, [column, row]: [&Piece; 2], weight: f64) {
        let opacity = self.opacity([column.mask, row.mask]);
        let texel = self.texel(row.color * self.color.size[0] + column.color);
        add(sum, texel, weight * opacity);
    }

    /// 斜置的像素。取樣線與像素的交集是一段區間，沿線的平均沒有取樣誤差。
    fn scatter(&self, forward: Matrix, at: [usize; 2], meter: &mut Meter<'_>) -> Result<Texel> {
        let mut low = [1_f64; 2];
        let mut high = [0_f64; 2];
        for corner in [[0., 0.], [1., 0.], [0., 1.], [1., 1.]] {
            let corner = self.unit(at, corner)?;
            for k in 0..2 {
                low[k] = low[k].min(corner[k].max(0.));
                high[k] = high[k].max(corner[k].min(1.));
            }
        }
        let ([left, low], [right, high]) = (low, high);
        let veil = self.mask.as_ref().filter(|grid| grid.smooth);
        // 平滑的格點都是放大的，不需要依格切開。
        let split = [!self.color.smooth, veil.is_none()];
        let finest = |k: usize| {
            let mask = self.mask.as_ref().map_or(0., |grid| grid.extent[k]);
            self.color.extent[k].max(mask)
        };
        let cells = (high - low).max(0.) * finest(1);
        let lines = (cells * LINES_PER_CELL).ceil().max(MIN_LINES);
        let origin = [coordinate(at[0])?, coordinate(at[1])?];
        let [a, b, c, d, e, f] = forward.0;
        // 斜率為零時倒數不是有限值，由下方的判斷處理。
        let (across, along) = (a.recip(), b.recip());
        let (mut sum, mut area, mut shown) = ([0.; 4], 0., 0.);
        // 放大的遮罩在一個像素內變化平緩，由外接矩形四個角的值內插。
        let veil = veil.map(|grid| grid.corners([left, right], [low, high]));
        let width = (right - left).recip();
        let mut line = 0.5;
        while line < lines {
            let down = line / lines;
            let t = low + (high - low) * down;
            line += 1.;
            let inside = [
                (across, c * t + e - origin[0]),
                (along, d * t + f - origin[1]),
            ];
            let [from, to] = inside.iter().fold([0., 1.], |span, &(scale, offset)| {
                let ends = [-offset * scale, (1. - offset) * scale];
                if ends.iter().all(|v| v.is_finite()) {
                    meet(span, [ends[0].min(ends[1]), ends[0].max(ends[1])])
                } else if (0. ..1.).contains(&offset) {
                    span
                } else {
                    [0., 0.]
                }
            });
            if from >= to {
                meter.pay(1)?;
                continue;
            }
            area += to - from;
            let row = Piece {
                color: self.color.cell(1, t),
                mask: self.mask.as_ref().map_or(0, |grid| grid.cell(1, t)),
                weight: 1.,
            };
            let ends = veil.map(|[top, bottom]| [0, 1].map(|k| mix(top[k], bottom[k], down)));
            let mut start = from;
            let mut count = 1;
            self.walk(0, [from, to], (split, from), |piece| {
                count += 1;
                let place = (start + piece.weight / 2. - left) * width;
                start += piece.weight;
                let opacity = match ends {
                    Some([first, last]) => mix(first, last, place),
                    None => self.opacity([piece.mask, row.mask]),
                };
                if self.color.smooth {
                    shown += piece.weight * opacity;
                } else {
                    let texel = self.texel(row.color * self.color.size[0] + piece.color);
                    add(&mut sum, texel, piece.weight * opacity);
                }
                Ok(())
            })?;
            meter.pay(count)?;
        }
        let center = self.unit(at, [0.5, 0.5])?.map(|v| v.clamp(0., 1.));
        if area > 0. && self.color.smooth {
            // 放大的顏色與一般放大相同，取像素中心。
            return Ok(self.blurred(center).map(|v| v * shown / area));
        }
        if area > 0. {
            return Ok(sum.map(|v| v / area));
        }
        // 像素只碰到圖片的一角。
        Ok(self.sample(center))
    }

    /// 單位座標一點的顏色，已乘上遮罩。
    fn sample(&self, at: Point) -> Texel {
        let color = if self.color.smooth {
            self.blurred(at)
        } else {
            self.texel(self.color.index(at))
        };
        let Some(mask) = &self.mask else {
            return color;
        };
        let shown = if mask.smooth {
            mask.blurred(at)
        } else {
            self.opacity([mask.cell(0, at[0]), mask.cell(1, at[1])])
        };
        color.map(|v| v * shown)
    }

    /// 雙線性的顏色，尚未乘上遮罩。
    ///
    /// 各格依遮罩加權後再內插，透明處的顏色不影響可見的部分。
    fn blurred(&self, at: Point) -> Texel {
        let (mut sum, mut seen, mut plain) = ([0.; 4], 0., [0.; 4]);
        for (cell, weight) in self.color.taps(at) {
            let index = cell[1] * self.color.size[0] + cell[0];
            let texel = self.texel(index);
            add(&mut plain, texel, weight);
            if let Some(mask) = &self.mask {
                let share = if let Some(shares) = &self.visible {
                    f64::from(shares[index]) * UNIT
                } else {
                    let [s, t] = self.color.center(cell);
                    self.opacity([mask.cell(0, s), mask.cell(1, t)])
                };
                let local = weight * share;
                add(&mut sum, texel, local);
                seen += local;
            }
        }
        if seen > 0. {
            sum.map(|v| v / seen)
        } else {
            plain
        }
    }

    /// 遮罩一格的不透明度。沒有遮罩時為 1。
    fn opacity(&self, [column, row]: [usize; 2]) -> f64 {
        self.mask.as_ref().map_or(1., |grid| {
            f64::from(grid.data[row * grid.size[0] + column]) * UNIT
        })
    }

    /// 圖片本身的一格，已乘上色鍵或模板的 alpha。
    fn texel(&self, index: usize) -> Texel {
        let start = index * 4;
        let Some(&[r, g, b, a]) = self.color.data[start..].first_chunk::<4>() else {
            return [0.; 4];
        };
        if a == 255 {
            return [r, g, b, a].map(|v| f64::from(v) * UNIT);
        }
        let alpha = f64::from(a) * UNIT;
        let [r, g, b] = [r, g, b].map(|v| f64::from(v) * UNIT * alpha);
        [r, g, b, alpha]
    }
}

/// 第 `cell` 格終點的單位座標。
fn limit(cell: usize, step: f64) -> f64 {
    u32::try_from(cell).map_or(f64::INFINITY, |cell| (f64::from(cell) + 1.) * step)
}

fn mix(from: f64, to: f64, at: f64) -> f64 {
    from + (to - from) * at
}

fn meet(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0].max(b[0]), a[1].min(b[1])]
}

fn add(sum: &mut Texel, texel: Texel, weight: f64) {
    for (slot, value) in sum.iter_mut().zip(texel) {
        *slot += value * weight;
    }
}
