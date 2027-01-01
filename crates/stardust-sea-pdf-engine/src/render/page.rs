//! 整頁重放。以 f64 填色核心與整數混色依繪製順序完成一頁，契約見 ADR-019。
//!
//! 任何事件失敗時捨棄整張畫布。只有超過工作量上限的事件會改以取樣重算一次，見 ADR-038。
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use super::flat::stroke::{self, Cap, Dash, Join, Pen};
use super::flat::{Meter, Point, Raster, Run, Window, meet};
use super::pixel::{Paint, Pixel, straight};
use super::resample::Resampler;
use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{
    BlendMode, ClipNode, ClipShape, Event, FillRule, Matrix, Outline, Path, PathSegment, Scene,
    Text, TextStroke,
};
use crate::image::Placement;
use crate::syntax::object::cancelled;
use crate::{Error, Geometry, Result, Rotation};
use layer::{Layer, Mask, Masks, masked};

mod layer;

/// 輸出邊長上限，單位為像素。
pub(crate) const MAX_SIDE: u32 = 4096;
/// 單次填色或描邊的邊數上限。十頁 300 DPI 實測最大 9,662。
const MAX_EDGES: usize = 1 << 17;
/// 單次填色或描邊的工作量上限。十頁 300 DPI 實測最大 23,426,082。
const PAINT_WORK: usize = 1 << 28;
/// 整頁的工作量上限。十頁 300 DPI 實測最大 134,272,167。
const PAGE_WORK: usize = 1 << 31;
/// 兩張圖片的邊相距不超過此值，視為同一條邊。單位為裝置像素。
const SEAM: f64 = 0.05;

/// 資源上限。測試以較小的值驗證拒絕。
#[derive(Clone, Copy)]
struct Limits {
    edges: usize,
    paint: usize,
    page: usize,
}

const PRODUCT: Limits = Limits {
    edges: MAX_EDGES,
    paint: PAINT_WORK,
    page: PAGE_WORK,
};

/// 失敗位置只保留 Scene 索引，不包含文件正文。
#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) code: Error,
    pub(crate) event: Option<usize>,
}

impl From<Error> for Failure {
    fn from(code: Error) -> Self {
        Self { code, event: None }
    }
}

/// 已完成的頁面，像素為預乘 alpha。
pub(crate) struct Canvas {
    pixels: ManagedVec<Pixel>,
    width: usize,
    /// 以無墨色替代、沒有原始輪廓的文字事件數。
    pub(crate) substitutions: usize,
    /// 缺少輪廓而沒有畫出的字數。
    pub(crate) blank_glyphs: usize,
    /// 無法繪製而略過的其他事件數。
    pub(crate) skipped: usize,
    /// 這一頁用去的工作量。
    pub(crate) work: usize,
}

impl Canvas {
    /// 第 `y` 列疊在白底上的 RGB。像素已預乘 alpha，因此只需補上缺少的白色。
    pub(crate) fn over_white(&self, y: usize) -> Option<impl Iterator<Item = [u8; 3]> + '_> {
        let start = y.checked_mul(self.width)?;
        let row = self.pixels.get(start..start.checked_add(self.width)?)?;
        Some(row.iter().map(|&[r, g, b, a]| {
            let white = 255 - a;
            [r, g, b].map(|level| level.saturating_add(white))
        }))
    }

    /// 第 `y` 列各像素的不透明度。
    pub(crate) fn alpha(&self, y: usize) -> Option<impl DoubleEndedIterator<Item = u8> + '_> {
        let start = y.checked_mul(self.width)?;
        let row = self.pixels.get(start..start.checked_add(self.width)?)?;
        Some(row.iter().map(|pixel| pixel[3]))
    }

    /// 由上而下逐列交付直通 alpha 的 RGBA8。
    pub(crate) fn rows(
        self,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
        sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let height = self.pixels.len() / self.width.max(1);
        self.part([0, 0, self.width, height], pool, cancel, sink)
    }

    /// 與 [`Self::rows`] 相同，只交付範圍 `[左, 上, 右, 下]`。
    pub(crate) fn part(
        &self,
        [left, top, right, bottom]: [usize; 4],
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
        mut sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        cancelled(cancel)?;
        let count = bottom.checked_sub(top).ok_or(Error::InvalidGeometry)?;
        let width = right.checked_sub(left).ok_or(Error::InvalidGeometry)?;
        let mut row = ManagedVec::new(pool);
        row.resize(width.checked_mul(4).ok_or(Error::Limit)?, 0_u8)?;
        let mut lines = self.pixels.chunks_exact(self.width.max(1)).skip(top);
        for _ in 0..count {
            let source = lines.next().and_then(|line| line.get(left..right));
            let source = source.ok_or(Error::InvalidGeometry)?;
            cancelled(cancel)?;
            for (&pixel, output) in source.iter().zip(row.chunks_exact_mut(4)) {
                output.copy_from_slice(&straight(pixel));
            }
            sink(&row)?;
        }
        cancelled(cancel)
    }
}

#[expect(clippy::many_single_char_names, reason = "頁框沿用 PDF 座標記號")]
/// 頁面座標到裝置像素的映射，只含縮放、翻轉與直角旋轉。
pub(super) fn device(geometry: Geometry, width: usize, height: usize) -> Result<Matrix> {
    let [l, b, r, t] = geometry.visible;
    // 重用正式 Geometry 的範圍檢查。用目的尺寸決定每個方向的點到像素比例。
    geometry.display([l, b])?;
    let unit = geometry.unit;
    let (horizontal, vertical, coefficients) = match geometry.rotation {
        Rotation::R0 => (r - l, t - b, [1., 0., 0., -1., -l, t]),
        Rotation::R90 => (t - b, r - l, [0., 1., 1., 0., -b, -l]),
        Rotation::R180 => (r - l, t - b, [-1., 0., 0., 1., r, -b]),
        Rotation::R270 => (t - b, r - l, [0., -1., -1., 0., t, r]),
    };
    let width = f64::from(u32::try_from(width).map_err(|_| Error::Limit)?);
    let height = f64::from(u32::try_from(height).map_err(|_| Error::Limit)?);
    let x = unit * (width / (horizontal * unit));
    let y = unit * (height / (vertical * unit));
    if !x.is_finite() || !y.is_finite() || x <= 0. || y <= 0. {
        return Err(Error::InvalidGeometry);
    }
    let [a, b, c, d, e, f] = coefficients;
    Ok(Matrix([a * x, b * y, c * x, d * y, e * x, f * y]))
}

/// 畫布涵蓋的範圍與略過的事件。
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    /// 整頁的像素尺寸，決定頁面到裝置的比例。
    pub(crate) page: [usize; 2],
    /// 畫布左上角在整頁中的位置。
    pub(crate) origin: [usize; 2],
    pub(crate) size: [usize; 2],
    /// 為 `true` 的事件不繪製，仍可作為裁切來源。
    pub(crate) skip: &'a [bool],
}

struct Replay<'a> {
    scene: &'a Scene,
    skip: &'a [bool],
    pool: &'a Rc<BufferPool>,
    map: Matrix,
    /// 目前圖層的裝置座標範圍。
    whole: Window,
    /// 整張畫布的裝置座標範圍。
    page: Window,
    raster: Raster<'a>,
    runs: ManagedVec<Run>,
    /// 目前繪製的圖層。
    layer: Layer,
    /// 全為零的緩衝，供下一個圖層沿用。
    spares: Vec<ManagedVec<Pixel>>,
    depth: usize,
    masks: Masks,
    /// 目前事件的軟遮罩。
    applied: Option<Rc<Mask>>,
    /// 還能因圖樣重放的事件數。
    replays: usize,
    /// 合成群組時的一列背景。
    row: ManagedVec<Pixel>,
    /// 正在處理的事件，供失敗時回報。
    current: usize,
    substitutions: usize,
    blank_glyphs: usize,
    skipped: usize,
}

/// 路徑與文字共用的描邊參數。
struct Style<'a> {
    ctm: Matrix,
    width: f64,
    cap: u8,
    join: u8,
    miter: f64,
    dash: &'a [f64],
    phase: f64,
}

impl<'a> Style<'a> {
    /// `map` 是頁面到裝置，`glyph` 是字形到頁面。路徑本身已在頁面座標。
    fn pen(&self, map: Matrix, glyph: Option<Matrix>) -> Result<(Pen, Dash<'a>)> {
        const IDENTITY: Matrix = Matrix([1., 0., 0., 1., 0., 0.]);
        let cap = match self.cap {
            0 => Cap::Butt,
            1 => Cap::Round,
            2 => Cap::Square,
            _ => return Err(Error::Unsupported),
        };
        let join = match self.join {
            0 => Join::Miter,
            1 => Join::Round,
            2 => Join::Bevel,
            _ => return Err(Error::Unsupported),
        };
        let device = map.compose(self.ctm)?;
        // 線寬零是裝置上最細的線，固定為一像素，筆不隨座標系變形。
        let hairline = self.width == 0.;
        // 虛線間隔屬於使用者空間，在裝置空間展開時須換算長度。
        let measure = if hairline && !self.dash.is_empty() {
            inverse(device)?
        } else {
            IDENTITY
        };
        let source = if hairline { map } else { inverse(self.ctm)? };
        let dash = Dash {
            lengths: self.dash,
            phase: self.phase,
            measure,
        };
        let pen = Pen {
            source: match glyph {
                Some(glyph) => source.compose(glyph)?,
                None => source,
            },
            device: if hairline { IDENTITY } else { device },
            width: if hairline { 1. } else { self.width },
            cap,
            join,
            miter: self.miter,
        };
        Ok((pen, dash))
    }
}

impl<'a> From<&'a TextStroke> for Style<'a> {
    fn from(style: &'a TextStroke) -> Self {
        Self {
            ctm: style.ctm,
            width: style.width,
            cap: style.cap,
            join: style.join,
            miter: style.miter,
            dash: &style.dash,
            phase: style.phase,
        }
    }
}

/// 事件的裁切：頁面座標的外接矩形與裁切鏈。
#[derive(Clone, Copy)]
struct Clip {
    rect: Option<[f64; 4]>,
    node: Option<usize>,
}

pub(crate) fn render(
    scene: &Scene,
    size: [usize; 2],
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> std::result::Result<Canvas, Failure> {
    run(scene, size, PRODUCT, pool, cancel)
}

fn run(
    scene: &Scene,
    size: [usize; 2],
    limits: Limits,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> std::result::Result<Canvas, Failure> {
    let view = View {
        page: size,
        origin: [0; 2],
        size,
        skip: &[],
    };
    render_view(scene, view, limits, pool, cancel)
}

/// 只繪製 `view` 涵蓋的範圍。
pub(crate) fn render_part(
    scene: &Scene,
    view: View<'_>,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> std::result::Result<Canvas, Failure> {
    render_view(scene, view, PRODUCT, pool, cancel)
}

fn render_view(
    scene: &Scene,
    view: View<'_>,
    limits: Limits,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> std::result::Result<Canvas, Failure> {
    let size = view.size;
    let mut whole = [0.; 4];
    for (slot, pixels) in whole[2..].iter_mut().zip(size) {
        let pixels = u32::try_from(pixels).map_err(|_| Error::Limit)?;
        if !(1..=MAX_SIDE).contains(&pixels) {
            return Err(Error::Limit.into());
        }
        *slot = f64::from(pixels);
    }
    let mut map = device(scene.geometry, view.page[0], view.page[1])?;
    for (offset, origin) in map.0[4..].iter_mut().zip(view.origin) {
        *offset -= f64::from(u32::try_from(origin).map_err(|_| Error::Limit)?);
    }
    let mut raster = Raster::new(
        pool,
        Meter::new(limits.page, limits.paint, cancel),
        limits.edges,
    );
    let layer = Layer::new([0; 2], size, pool, cancel)?;
    raster.meter.next();
    let mut replay = Replay {
        scene,
        skip: view.skip,
        pool,
        map,
        whole,
        page: whole,
        raster,
        runs: ManagedVec::new(pool),
        layer,
        spares: Vec::new(),
        depth: 0,
        masks: Masks::new(),
        applied: None,
        replays: layer::REPLAYS,
        row: ManagedVec::new(pool),
        current: 0,
        substitutions: 0,
        blank_glyphs: 0,
        skipped: 0,
    };
    if let Err(code) = replay.span(0, scene.events.len()) {
        return Err(Failure {
            code,
            event: Some(replay.current),
        });
    }
    cancelled(cancel)?;
    Ok(Canvas {
        width: size[0],
        substitutions: replay.substitutions,
        blank_glyphs: replay.blank_glyphs,
        skipped: replay.skipped,
        work: replay.raster.meter.spent(),
        pixels: replay.layer.pixels,
    })
}

impl Replay<'_> {
    fn event(&mut self, index: usize, event: &Event) -> Result<()> {
        let node = match event {
            Event::Text(text) => text.clip_id,
            Event::Path(path) => path.clip_id,
            Event::Image(placement) => placement.clip_id,
            Event::Shade(shade) => shade.clip_id,
            Event::Tile(tile) => tile.clip_id,
            Event::TextClip(_) | Event::Group(_) | Event::Hidden(_) => None,
        };
        // 遮罩只會是鏈的最前端。算遮罩會用到填色核心，必須在建立路徑之前完成。
        self.applied = match node.and_then(|id| self.scene.clips.get(id)) {
            Some(ClipNode {
                shape: ClipShape::Mask(id),
                ..
            }) => Some(self.mask(*id)?),
            _ => None,
        };
        match event {
            // 文字裁切已在後續事件的裁切鏈中，可直接繪製的群組由後續事件繪製。
            Event::TextClip(_) | Event::Group(_) | Event::Hidden(_) => Ok(()),
            Event::Shade(shade) => self.shade(shade),
            Event::Tile(tile) => self.tile(tile),
            Event::Path(path) => self.path(path),
            Event::Text(text) => self.text(text),
            Event::Image(placement) => self.image(index, placement),
        }
    }

    fn path(&mut self, path: &Path) -> Result<()> {
        let clip = Clip {
            rect: path.clip,
            node: path.clip_id,
        };
        let map = self.map;
        if let Some((color, rule)) = path.fill {
            let paint = Paint::new(color, path.fill_alpha, path.blend_mode)?;
            self.paint(clip, rule, paint, |raster| {
                raster.path(&path.segments, |p| map.point(p))
            })?;
        }
        let Some(color) = path.stroke else {
            return Ok(());
        };
        let style = Style {
            ctm: path.stroke_ctm,
            width: path.line_width,
            cap: path.line_cap,
            join: path.line_join,
            miter: path.miter_limit,
            dash: &path.dash,
            phase: path.dash_phase,
        };
        let (pen, dash) = style.pen(map, None)?;
        let paint = Paint::new(color, path.stroke_alpha, path.blend_mode)?;
        self.paint(clip, FillRule::NonZero, paint, |raster| {
            stroke::outline(raster, pen, dash, &path.segments)
        })
    }

    /// 字形的輪廓。啟用已安裝字型就可能取得時回報錯誤，由使用者決定，否則略過該字。
    fn outline<'t>(&mut self, text: &'t Text) -> Result<Option<&'t [PathSegment]>> {
        if let Some(outline) = &text.outline {
            return Ok(Some(outline.segments()));
        }
        if self.scene.installable {
            return Err(Error::Unsupported);
        }
        self.blank_glyphs += 1;
        Ok(None)
    }

    fn text(&mut self, text: &Text) -> Result<()> {
        if text.char_proc || matches!(text.mode, 3 | 7) {
            return Ok(());
        }
        // 未嵌入空白沒有墨色，文字位移已在 Scene 結算。逐件計數供回報。
        if text.outline.is_none() && text.synthetic_blank.is_some() {
            self.substitutions += 1;
            return Ok(());
        }
        // 缺少輪廓不能推定為空白。已取得且零段的輪廓才沒有墨色。
        let Some(outline) = self.outline(text)?.filter(|outline| !outline.is_empty()) else {
            return Ok(());
        };
        let clip = Clip {
            rect: text.clip,
            node: text.clip_id,
        };
        let whole = self.map.compose(text.glyph_transform)?;
        // 模式 4 至 7 另加裁切，由 Scene 的裁切鏈表示。
        if matches!(text.mode, 0 | 2 | 4 | 6) {
            let paint = Paint::new(text.fill, text.fill_alpha, text.blend_mode)?;
            self.paint(clip, FillRule::NonZero, paint, |raster| {
                raster.path(outline, |p| whole.point(p))
            })?;
        }
        if !matches!(text.mode, 1 | 2 | 5 | 6) {
            return Ok(());
        }
        let style = Style::from(&text.stroke_style);
        let (pen, dash) = style.pen(self.map, Some(text.glyph_transform))?;
        let paint = Paint::new(text.stroke, text.stroke_alpha, text.blend_mode)?;
        self.paint(clip, FillRule::NonZero, paint, |raster| {
            stroke::outline(raster, pen, dash, outline)
        })
    }

    /// 可參與拼接的圖片在裝置上的範圍 `[左, 上, 右, 下]`。
    #[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
    fn piece(&self, event: Option<&Event>) -> Option<Window> {
        let Some(Event::Image(placement)) = event else {
            return None;
        };
        let Matrix([a, b, c, d, e, f]) = self.map.compose(placement.transform).ok()?;
        let flat = |u: f64, v: f64| u.abs().max(v.abs()) < 1e-6;
        if !(flat(b, c) || flat(a, d))
            || !placement.asset.opaque
            || placement.alpha < 1.
            || placement.blend_mode != BlendMode::Normal
        {
            return None;
        }
        // 直放或直角旋轉時，對角點的位移就是寬與高。
        let reach = [a + c, b + d];
        Some([
            e + reach[0].min(0.),
            f + reach[1].min(0.),
            e + reach[0].max(0.),
            f + reach[1].max(0.),
        ])
    }

    /// 與前後相鄰繪製的圖片共用一條邊時，該邊對齊到同一個整數像素。
    ///
    /// 回傳原範圍與對齊後的範圍。沒有共用邊時為 `None`。
    fn seams(&self, index: usize) -> Option<[Window; 2]> {
        let events = &self.scene.events;
        let own = self.piece(events.get(index))?;
        let mut snapped = own;
        let mut shared = false;
        let near = |a: f64, b: f64| (a - b).abs() <= SEAM;
        for other in [index.checked_sub(1), index.checked_add(1)] {
            let Some(other) = other.and_then(|i| self.piece(events.get(i))) else {
                continue;
            };
            for axis in [0, 1] {
                let across = 1 - axis;
                if !near(own[across], other[across]) || !near(own[across + 2], other[across + 2]) {
                    continue;
                }
                // 兩側算出同一個中點，因此會取到同一個整數。
                for (mine, theirs) in [(axis, axis + 2), (axis + 2, axis)] {
                    if near(own[mine], other[theirs]) {
                        snapped[mine] = own[mine].midpoint(other[theirs]).round();
                        shared = true;
                    }
                }
            }
        }
        shared.then_some([own, snapped])
    }

    /// 圖片邊緣依覆蓋面積混合，內部逐像素取樣。
    ///
    /// 共用邊只移動繪製範圍，不改變取樣位置，圖片內容不會因此位移。
    fn image(&mut self, index: usize, placement: &Placement) -> Result<()> {
        let clip = Clip {
            rect: placement.clip,
            node: placement.clip_id,
        };
        let forward = self.map.compose(placement.transform)?;
        let inverse = inverse(forward)?;
        let square = [
            PathSegment::Move([0., 0.]),
            PathSegment::Line([1., 0.]),
            PathSegment::Line([1., 1.]),
            PathSegment::Line([0., 1.]),
            PathSegment::Close,
        ];
        if let Some(seams) = self.seams(index) {
            self.cover_tile(clip, seams)?;
        } else {
            self.cover(clip, FillRule::NonZero, |raster| {
                raster.path(&square, |p| forward.point(p))
            })?;
        }
        let Some(region) = self.extent() else {
            return Ok(());
        };
        let meter = &mut self.raster.meter;
        let maps = [forward, inverse];
        let source = Resampler::new(placement, maps, region, self.pool, meter)?;
        for run in self.runs.iter() {
            let mask = self.applied.as_deref();
            self.layer.blend(run.y, [run.start, run.end], |x| {
                let texel = source.pixel(x, run.y, meter)?;
                let paint = Paint::premultiplied(texel, placement.alpha, placement.blend_mode)?;
                Ok(Some((paint, masked(run.alpha, mask, x, run.y))))
            })?;
        }
        Ok(())
    }

    /// `runs` 的外接像素範圍 `[左, 上, 右, 下]`。
    fn extent(&self) -> Option<[usize; 4]> {
        self.runs.iter().fold(None, |region, run| {
            let [l, t, r, b] = region.unwrap_or([run.start, run.y, run.end, run.y + 1]);
            Some([
                l.min(run.start),
                t.min(run.y),
                r.max(run.end),
                b.max(run.y + 1),
            ])
        })
    }

    /// 以 `build` 建立各層並回傳視窗，將交集存入 `runs`。每次呼叫使用一份工作量上限。
    ///
    /// 超過上限時改以取樣重算一次。沒有超過的事件不受影響，見 ADR-038。
    fn compose(&mut self, build: impl Fn(&mut Self) -> Result<Window>) -> Result<()> {
        let blank_glyphs = self.blank_glyphs;
        self.raster.meter.next();
        if self.raster.meter.sampling() {
            // 建立的邊已經合併，改用取樣時不必重建。
            let window = self.build(&build)?;
            return match self.raster.render(window, &mut self.runs) {
                Err(Error::Limit) => {
                    self.raster.meter.sample();
                    self.raster.render(window, &mut self.runs)
                }
                result => result,
            };
        }
        let exact =
            (self.build(&build)).and_then(|window| self.raster.render(window, &mut self.runs));
        if exact != Err(Error::Limit) {
            return exact;
        }
        // 裁切中的文字會再走訪一次，避免重複計數。
        self.blank_glyphs = blank_glyphs;
        self.raster.meter.sample();
        let window = self.build(&build)?;
        self.raster.render(window, &mut self.runs)
    }

    fn build(&mut self, build: &impl Fn(&mut Self) -> Result<Window>) -> Result<Window> {
        self.raster.clear();
        self.runs.truncate(0);
        build(self)
    }

    /// 建立填色層與裁切層，將交集存入 `runs`。
    fn cover(
        &mut self,
        clip: Clip,
        rule: FillRule,
        build: impl Fn(&mut Raster<'_>) -> Result<()>,
    ) -> Result<()> {
        self.compose(|replay| {
            replay.raster.layer(rule)?;
            build(&mut replay.raster)?;
            replay.clip(clip)
        })
    }

    /// 拼接圖片的繪製範圍。裁切若恰好落在共用邊上，也跟著對齊。
    fn cover_tile(&mut self, clip: Clip, [own, snapped]: [Window; 2]) -> Result<()> {
        self.compose(|replay| {
            let mut window = replay.clip(clip)?;
            for ((edge, own), snapped) in window.iter_mut().zip(own).zip(snapped) {
                if (*edge - own).abs() <= SEAM {
                    *edge = snapped;
                }
            }
            // 比一個像素還薄的圖片對齊後可能沒有面積，由相鄰的圖片補滿。
            let [left, top, right, bottom] = snapped;
            if !(left < right && top < bottom) {
                return Ok([0.; 4]);
            }
            let corners = [[left, top], [right, top], [right, bottom], [left, bottom]];
            replay.raster.layer(FillRule::NonZero)?;
            let [first, rest @ ..] = corners;
            let mut segments = [PathSegment::Close; 5];
            segments[0] = PathSegment::Move(first);
            for (segment, corner) in segments[1..].iter_mut().zip(rest) {
                *segment = PathSegment::Line(corner);
            }
            replay.raster.path(&segments, Ok)?;
            Ok(window)
        })
    }

    /// 以單一顏色疊到畫布。
    fn paint(
        &mut self,
        clip: Clip,
        rule: FillRule,
        paint: Paint,
        build: impl Fn(&mut Raster<'_>) -> Result<()>,
    ) -> Result<()> {
        self.cover(clip, rule, build)?;
        for run in self.runs.iter() {
            self.raster.meter.pay(1 + run.end - run.start)?;
            let mask = self.applied.as_deref();
            self.layer.fill(run, paint, mask)?;
        }
        Ok(())
    }

    /// 軸對齊的矩形裁切併入視窗，其餘各成一層。
    fn clip(&mut self, clip: Clip) -> Result<Window> {
        let mut window = self.whole;
        if let Some([l, b, r, t]) = clip.rect {
            if ![l, b, r, t].iter().all(|v| v.is_finite()) {
                return Err(Error::InvalidGeometry);
            }
            // 空矩形不可因重新排序座標而變成有面積。
            if !(l < r && b < t) {
                return Ok([0.; 4]);
            }
            window = meet(window, self.rectangle([l, b], [r, t])?);
        }
        let scene = self.scene;
        let mut next = clip.node;
        while let Some(id) = next {
            self.raster.meter.pay(1)?;
            let node = scene.clips.get(id).ok_or(Error::InvalidGeometry)?;
            if node.parent.is_some_and(|parent| parent >= id) {
                return Err(Error::InvalidGeometry);
            }
            next = node.parent;
            let map = self.map;
            match &node.shape {
                ClipShape::Path(path) => {
                    if let Some([a, b]) = diagonal(path.segments()) {
                        window = meet(window, self.rectangle(a, b)?);
                    } else {
                        self.raster.layer(path.fill_rule)?;
                        self.raster.path(path.segments(), |p| map.point(p))?;
                    }
                }
                ClipShape::Stroke(clip) => {
                    let (glyph, segments) = match &clip.outline {
                        Outline::Path(path) => (None, path.segments()),
                        Outline::Glyph(index) => {
                            let Some(Event::Text(text)) = scene.events.get(*index) else {
                                return Err(Error::InvalidGeometry);
                            };
                            let outline = self.outline(text)?.unwrap_or_default();
                            (Some(text.glyph_transform), outline)
                        }
                    };
                    let (pen, dash) = Style::from(&clip.style).pen(map, glyph)?;
                    self.raster.layer(FillRule::NonZero)?;
                    stroke::outline(&mut self.raster, pen, dash, segments)?;
                }
                // 已在事件開始時算好。
                ClipShape::Mask(_) => {}
                ClipShape::Text(clip) => {
                    self.raster.layer(FillRule::NonZero)?;
                    for &index in clip.glyph_events() {
                        let Some(Event::Text(text)) = scene.events.get(index) else {
                            return Err(Error::InvalidGeometry);
                        };
                        let Some(outline) = self.outline(text)? else {
                            continue;
                        };
                        let whole = map.compose(text.glyph_transform)?;
                        self.raster.path(outline, |p| whole.point(p))?;
                    }
                }
            }
        }
        Ok(window)
    }

    /// 頁面座標的對角兩點在裝置上的範圍。頁面映射只含直角旋轉，矩形仍是矩形。
    fn rectangle(&self, a: Point, b: Point) -> Result<Window> {
        let (p, q) = (self.map.point(a)?, self.map.point(b)?);
        Ok([
            p[0].min(q[0]),
            p[1].min(q[1]),
            p[0].max(q[0]),
            p[1].max(q[1]),
        ])
    }
}

#[expect(clippy::float_cmp, reason = "矩形的角點必須共用完全相同的座標")]
#[expect(clippy::many_single_char_names, reason = "依序為矩形的四個角")]
/// 路徑恰為軸對齊矩形時，回傳對角兩點。
fn diagonal(segments: &[PathSegment]) -> Option<[Point; 2]> {
    let segments = match segments {
        [rest @ .., PathSegment::Close] => rest,
        all => all,
    };
    let (
        &[
            PathSegment::Move(a),
            PathSegment::Line(b),
            PathSegment::Line(c),
            PathSegment::Line(d),
        ],
        rest,
    ) = segments.split_first_chunk::<4>()?
    else {
        return None;
    };
    let returned = match rest {
        [] => true,
        &[PathSegment::Line(e)] => e == a,
        _ => false,
    };
    let sides = [[a[0], c[1]], [c[0], a[1]]];
    (returned && ([b, d] == sides || [d, b] == sides)).then_some([a, c])
}

#[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
fn inverse(matrix: Matrix) -> Result<Matrix> {
    let [a, b, c, d, e, f] = matrix.0;
    let det = a * d - b * c;
    let result = [
        d / det,
        -b / det,
        -c / det,
        a / det,
        (c * f - d * e) / det,
        (b * e - a * f) / det,
    ];
    // 行列式為零時係數是無限大或 NaN。
    if result.iter().all(|v| v.is_finite()) {
        Ok(Matrix(result))
    } else {
        Err(Error::InvalidGeometry)
    }
}

#[cfg(test)]
mod tests;
