//! 私有整頁重放。任何模組回傳錯誤時捨棄畫布。
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{BlendMode, Event, FillRule, Matrix, PathSegment, Scene, Text};
use crate::syntax::object::cancelled;
use crate::{Error, Geometry, Result, Rotation};

use super::blend::{self, Premul};
use super::clip::{self, Clip, Proof, Target};
use super::coverage::Rational as Q;
use super::sample::{Sampler, Transform};
use super::source::{Precision, Source};
use super::stroke::section;
use super::{path, scan, stroke};

#[derive(Clone, Copy)]
pub(crate) struct Settings {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) background: [u8; 4],
    pub(crate) work: usize,
    pub(crate) per_paint: usize,
    pub(crate) edges: usize,
    pub(crate) levels: usize,
    pub(crate) stroke_tolerance: f64,
}

impl Settings {
    /// 正式限制，背景透明。
    pub(crate) fn product([width, height]: [usize; 2]) -> Self {
        Self {
            width,
            height,
            background: [0; 4],
            work: 1_000_000_000,
            per_paint: 196_608,
            edges: 4096,
            levels: 128,
            stroke_tolerance: 1. / 65536.,
        }
    }
}

pub(crate) struct Canvas {
    pixels: ManagedVec<[u8; 4]>,
    width: usize,
    /// 以無墨色替代、沒有原始輪廓的文字事件數。
    pub(crate) substitutions: usize,
    /// 以精確座標重算後才確定的遮罩數。
    pub(crate) rechecks: usize,
    #[cfg(test)]
    pub(crate) cost: Charges,
}

#[cfg(test)]
#[derive(Default, Debug)]
pub(crate) struct Charges {
    pub(crate) init: usize,
    pub(crate) delivery: usize,
    pub(crate) events: usize,
    pub(crate) geometry: usize,
    pub(crate) runs: usize,
    pub(crate) blended: usize,
}

#[cfg(test)]
impl Charges {
    pub(crate) fn total(&self) -> usize {
        self.init + self.delivery + self.events + self.geometry + self.runs + self.blended
    }
}

impl Canvas {
    /// 呼叫端在暫存交易內接收逐列 RGBA8。整頁完成後才可呼叫。
    pub(crate) fn rows(
        self,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
        mut sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        cancelled(cancel)?;
        let stride = self.width.checked_mul(4).ok_or(Error::Limit)?;
        let mut row = ManagedVec::new(pool);
        row.resize(stride, 0u8)?;
        for source in self.pixels.chunks_exact(self.width) {
            cancelled(cancel)?;
            for (&pixel, output) in source.iter().zip(row.chunks_exact_mut(4)) {
                output.copy_from_slice(&blend::to_straight(pixel)?);
            }
            sink(&row)?;
        }
        cancelled(cancel)
    }
}

#[expect(clippy::many_single_char_names, reason = "頁框沿用 PDF 座標記號")]
fn device(geometry: Geometry, width: usize, height: usize) -> Result<Matrix> {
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

#[derive(Clone, Copy)]
enum SourceKind {
    Solid,
    Image,
}

struct Replay<'a> {
    #[cfg(test)]
    green_event: Option<usize>,
    scene: &'a Scene,
    numeric: Option<&'a super::numeric::Trace>,
    pool: &'a Rc<BufferPool>,
    cancel: &'a AtomicBool,
    canvas: Canvas,
    map: Matrix,
    settings: Settings,
    remaining: usize,
}

impl Replay<'_> {
    fn pay(&mut self, work: usize) -> Result<()> {
        cancelled(self.cancel)?;
        self.remaining = self.remaining.checked_sub(work).ok_or(Error::Limit)?;
        Ok(())
    }

    fn target(&self, index: usize, clip: Clip, work: usize) -> Target<'_> {
        Target {
            scene: self.scene,
            clip,
            map: self.map,
            settings: scan::Settings {
                width: self.settings.width,
                height: self.settings.height,
                edges: self.settings.edges,
                levels: self.settings.levels,
                work,
                sampling: scan::Sampling::Area,
                slack: 0.,
                drift: 0.,
            },
            pool: self.pool,
            cancel: self.cancel,
            source: self.source(index),
            drift: 0.,
        }
    }

    fn stroke_settings(&self, part: usize) -> stroke::scene::Settings {
        stroke::scene::Settings {
            path: path::Limits {
                tolerance: self.settings.stroke_tolerance,
                length_tolerance: self.settings.stroke_tolerance / 8.,
                work: part,
                depth: 24,
            },
            // 各子路徑的上限總和不可超過已預留的份額。
            max_subpaths: 64,
            work_per_subpath: part / 64,
            triangles: self.settings.edges / 3,
            tolerance: self.settings.stroke_tolerance,
        }
    }

    fn apply(
        &mut self,
        mask: &clip::Mask,
        alpha: f64,
        mode: BlendMode,
        kind: SourceKind,
        mut source: impl FnMut(usize, usize) -> Result<Premul>,
    ) -> Result<()> {
        let opacity = Q::from_f64(alpha)?;
        for run in mask.runs.iter() {
            let n = run
                .end
                .checked_sub(run.start)
                .ok_or(Error::InvalidGeometry)?;
            if run.end > self.canvas.width || run.y >= self.settings.height {
                return Err(Error::InvalidGeometry);
            }
            // 一次走訪同時展開與合成，每個區間另計一次取用。
            self.pay(n.checked_add(1).ok_or(Error::Limit)?)?;
            #[cfg(test)]
            {
                self.canvas.cost.runs += 1;
                self.canvas.cost.blended += n;
            }
            let offset = run.y * self.canvas.width;
            let mut last = None;
            for x in run.start..run.end {
                let before = self.canvas.pixels[offset + x];
                if let Some((dst, result)) = last {
                    if before == dst {
                        self.canvas.pixels[offset + x] = result;
                        continue;
                    }
                }
                blend::over(
                    &mut self.canvas.pixels[offset + x],
                    source(x, run.y)?,
                    run.alpha,
                    opacity,
                    mode,
                )?;
                if matches!(kind, SourceKind::Solid) {
                    last = Some((before, self.canvas.pixels[offset + x]));
                }
            }
        }
        Ok(())
    }

    fn color(
        &mut self,
        mask: &clip::Mask,
        [r, g, b]: [f64; 3],
        alpha: f64,
        mode: BlendMode,
    ) -> Result<()> {
        match mask.proof {
            Proof::Direct => {}
            Proof::Rechecked => self.canvas.rechecks += 1,
            Proof::Undecided => return Err(Error::Unsupported),
        }
        let color = Premul::straight([Q::from_f64(r)?, Q::from_f64(g)?, Q::from_f64(b)?, Q::ONE])?;
        self.apply(mask, alpha, mode, SourceKind::Solid, |_, _| Ok(color))
    }

    // 同一事件只有一份上限。填色回傳餘額，描邊的路徑、虛線、弧長、
    // 輪廓各預留一份，掃描只能使用結算後的餘額。
    fn reserve(&mut self, ceiling: usize) -> Result<usize> {
        let amount = ceiling.min(self.remaining);
        self.pay(amount)?;
        #[cfg(test)]
        {
            self.canvas.cost.geometry += amount;
        }
        Ok(amount)
    }

    fn settle(&mut self, left: usize) -> Result<()> {
        #[cfg(test)]
        {
            self.canvas.cost.geometry -= left;
        }
        self.remaining = self.remaining.checked_add(left).ok_or(Error::Limit)?;
        Ok(())
    }

    #[cfg(test)]
    fn record_section(&self, text: &Text, mask: &clip::Mask, tag: &str) -> Result<()> {
        use std::io::Write;
        let selected = self
            .green_event
            .and_then(|id| self.scene.events.get(id))
            .is_some_and(|event| matches!(event, Event::Text(t) if std::ptr::eq(t, text)));
        let Some(folder) = std::env::var_os("P3_SECTION_OUT").filter(|_| selected) else {
            return Ok(());
        };
        let gid = text.outline.as_ref().ok_or(Error::Unsupported)?.gid;
        let path = std::path::PathBuf::from(folder)
            .join(format!("{gid}-{}-{tag}.txt", self.settings.width));
        let mut file = std::io::BufWriter::new(
            std::fs::File::create_new(path).map_err(|_| Error::Unsupported)?,
        );
        writeln!(
            file,
            "{:?} {:?} {} {:?} {}",
            text.blend_mode, text.fill, text.fill_alpha, text.stroke, text.stroke_alpha
        )
        .map_err(|_| Error::Unsupported)?;
        let mut reads = 0;
        for run in mask.runs.iter() {
            cancelled(self.cancel)?;
            let row = run.y * self.settings.width;
            for x in run.start..run.end {
                let [r, g, b, a] = self.canvas.pixels[row + x];
                writeln!(file, "{x} {} {} {r} {g} {b} {a}", run.y, run.alpha)
                    .map_err(|_| Error::Unsupported)?;
                reads += 1;
            }
        }
        println!("audit tag={tag} reads={reads} runs={}", mask.runs.len());
        file.flush().map_err(|_| Error::Unsupported)
    }

    /// 合格的 mode 2 描邊改走截面聯集。`budget` 是已預留的填色餘額，
    /// 不合格時回傳扣除判定成本後的餘額，由原流程接續。
    fn section(&mut self, index: usize, text: &Text, budget: usize) -> Result<Option<usize>> {
        let Some(outline) = text.outline.as_ref() else {
            return Err(Error::Unsupported);
        };
        let dims = [self.settings.width, self.settings.height];
        let strokes = match self.source(index) {
            Some(source) => Some(source.strokes(self.scene)?),
            None => None,
        };
        let (job, left) =
            section::qualify(text, self.map, dims, self.cancel, budget, strokes.as_ref())?;
        let Some(job) = job else {
            return Ok(Some(left));
        };
        // 兩級上限包含同事件的填色，因此只補足差額。
        let extra = section::ceiling(dims)?
            .checked_sub(self.settings.per_paint)
            .ok_or(Error::Limit)?;
        let available = left.checked_add(self.reserve(extra)?).ok_or(Error::Limit)?;
        let mask = job.render(outline.segments(), dims, available, self.pool, self.cancel)?;
        self.settle(mask.left)?;
        #[cfg(test)]
        self.record_section(text, &mask, "sb")?;
        self.color(&mask, text.stroke, text.stroke_alpha, text.blend_mode)?;
        #[cfg(test)]
        self.record_section(text, &mask, "sa")?;
        Ok(None)
    }

    /// 三角化描邊與影像取樣尚未把座標偏差納入 A8 判定。
    /// 提供原始數值來源時明確拒絕，不混用 binary64 結果。
    fn binary_only(&self) -> Result<()> {
        if self.numeric.is_some() {
            Err(Error::Unsupported)
        } else {
            Ok(())
        }
    }

    /// 未嵌入空白沒有墨色，文字位移已在 Scene 結算。逐件計數供回報。
    fn substituted(&mut self, text: &Text) -> bool {
        let blank = text.outline.is_none() && text.synthetic_blank.is_some();
        self.canvas.substitutions += usize::from(blank);
        blank
    }

    /// 軸對齊矩形與平端直線可直接由原始數值取得精確 A8。
    /// 不在此範圍時回傳餘額，由一般流程以同一份額度接續。
    fn numeric_path(
        &mut self,
        trace: &super::numeric::Trace,
        index: usize,
        path: &crate::content::Path,
    ) -> Result<Option<usize>> {
        let (color, alpha) = match (path.fill, path.stroke) {
            (Some((color, _)), None) => (color, path.fill_alpha),
            (None, Some(color)) => (color, path.stroke_alpha),
            _ => return Ok(Some(self.settings.per_paint)),
        };
        let mut left = self.reserve(self.settings.per_paint)?;
        let mask = super::decimal::mask(
            trace,
            self.scene,
            index,
            [self.settings.width, self.settings.height],
            self.pool,
            self.cancel,
            &mut left,
        );
        match mask {
            Ok(mask) => {
                self.settle(mask.left)?;
                self.color(&mask, color, alpha, path.blend_mode)?;
                Ok(None)
            }
            Err(Error::Unsupported) => {
                self.settle(left)?;
                Ok(Some(left))
            }
            Err(error) => Err(error),
        }
    }

    /// 提供原始數值來源時，每個 A8 都必須涵蓋座標偏差。
    fn source(&self, index: usize) -> Option<Source<'_>> {
        self.numeric.map(|trace| Source {
            trace,
            event: index,
            dims: [self.settings.width, self.settings.height],
            precision: Precision::Enclosed,
        })
    }

    fn event(&mut self, index: usize, event: &Event) -> Result<()> {
        self.pay(1)?;
        #[cfg(test)]
        {
            self.canvas.cost.events += 1;
        }
        let mut budget = self.settings.per_paint;
        if let (Some(trace), Event::Path(path)) = (self.numeric, event) {
            let Some(left) = self.numeric_path(trace, index, path)? else {
                return Ok(());
            };
            budget = left;
        }
        self.dispatch(index, event, budget)
    }

    fn path_stroke(
        &mut self,
        index: usize,
        path: &crate::content::Path,
        clip: Clip,
        budget: usize,
    ) -> Result<()> {
        let color = path.stroke.ok_or(Error::InvalidGeometry)?;
        let budget = self.reserve(budget)?;
        if self.numeric.is_some() {
            let mask = clip::ring_mask(&self.target(index, clip, budget), path)?;
            self.settle(mask.left)?;
            return self.color(&mask, color, path.stroke_alpha, path.blend_mode);
        }
        let part = budget / 5;
        let (patches, used) = stroke::scene::vector(
            path,
            self.map,
            self.stroke_settings(part),
            self.pool,
            self.cancel,
        )?;
        let mask = clip::patch_mask(
            &self.target(index, clip, budget.checked_sub(used).ok_or(Error::Limit)?),
            &patches,
        )?;
        self.settle(mask.left)?;
        self.color(&mask, color, path.stroke_alpha, path.blend_mode)
    }

    fn dispatch(&mut self, index: usize, event: &Event, mut budget: usize) -> Result<()> {
        match event {
            // TextClip 僅往後影響裁切，後續事件的 clip_id 已保存生效時間。
            Event::TextClip(_) => Ok(()),
            Event::Path(path) => {
                let clip = Clip {
                    rect: path.clip,
                    node: path.clip_id,
                };
                if let Some((color, rule)) = path.fill {
                    budget = self.reserve(budget)?;
                    let mask = clip::path_mask(
                        &self.target(index, clip, budget),
                        &path.segments,
                        rule,
                        Ok,
                    )?;
                    budget = mask.left;
                    self.settle(budget)?;
                    self.color(&mask, color, path.fill_alpha, path.blend_mode)?;
                }
                if path.stroke.is_some() {
                    return self.path_stroke(index, path, clip, budget);
                }
                Ok(())
            }
            Event::Text(text) => {
                if text.char_proc || text.mode == 3 || text.mode == 7 {
                    return Ok(());
                }
                if self.substituted(text) {
                    return Ok(());
                }
                // 缺少輪廓不能推定為空白。已取得且零段的輪廓沒有面積，
                // 也沒有子路徑可描邊，與字碼或 Unicode 無關。
                let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
                if outline.segments().is_empty() {
                    return Ok(());
                }
                let clip = Clip {
                    rect: text.clip,
                    node: text.clip_id,
                };
                if matches!(text.mode, 0 | 2 | 4 | 6) {
                    budget = self.reserve(budget)?;
                    let mask = clip::path_mask(
                        &self.target(index, clip, budget),
                        outline.segments(),
                        FillRule::NonZero,
                        |p| text.glyph_transform.point(p),
                    )?;
                    budget = mask.left;
                    self.settle(budget)?;
                    #[cfg(test)]
                    self.record_section(text, &mask, "fb")?;
                    self.color(&mask, text.fill, text.fill_alpha, text.blend_mode)?;
                    #[cfg(test)]
                    self.record_section(text, &mask, "fa")?;
                }
                if matches!(text.mode, 1 | 2 | 5 | 6) {
                    budget = self.reserve(budget)?;
                    let Some(left) = self.section(index, text, budget)? else {
                        return Ok(());
                    };
                    budget = left;
                    self.binary_only()?;
                    let part = budget / 5;
                    let (patches, used) = stroke::scene::glyph(
                        text,
                        self.map,
                        self.stroke_settings(part),
                        self.pool,
                        self.cancel,
                    )?;
                    let mask = clip::patch_mask(
                        &self.target(index, clip, budget.checked_sub(used).ok_or(Error::Limit)?),
                        &patches,
                    )?;
                    budget = mask.left;
                    self.settle(budget)?;
                    self.color(&mask, text.stroke, text.stroke_alpha, text.blend_mode)?;
                }
                Ok(())
            }
            Event::Image(placement) => {
                self.binary_only()?;
                self.image(index, placement)
            }
        }
    }

    fn image(&mut self, index: usize, placement: &crate::image::Placement) -> Result<()> {
        let budget = self.reserve(self.settings.per_paint)?;
        let sampler = Sampler::placement(placement, Transform::new(self.map)?, self.cancel)?;
        let [a, b, c, d] = placement.corners;
        let geometry = [
            PathSegment::Move(a),
            PathSegment::Line(b),
            PathSegment::Line(c),
            PathSegment::Line(d),
            PathSegment::Close,
        ];
        let clip = Clip {
            rect: placement.clip,
            node: placement.clip_id,
        };
        let mask = clip::path_mask(
            &self.target(index, clip, budget),
            &geometry,
            FillRule::NonZero,
            Ok,
        )?;
        self.settle(mask.left)?;
        self.apply(
            &mask,
            placement.alpha,
            placement.blend_mode,
            SourceKind::Image,
            |x, y| sampler.covered(x, y),
        )
    }
}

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

#[cfg(test)]
pub(crate) fn page(
    scene: &Scene,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Canvas> {
    page_with_failure(scene, settings, pool, cancel).map_err(|failure| failure.code)
}

#[cfg(test)]
pub(crate) fn probe_offset(
    scene: &Scene,
    index: usize,
    size: usize,
    dir: &std::path::Path,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) {
    let Some(Event::Text(text)) = scene.events.get(index) else {
        panic!("缺少指定字形")
    };
    let map = device(scene.geometry, size, size).expect("裝置映射");
    stroke::scene::offset_probe::measure(text, map, dir, size, pool, cancel);
}

#[cfg(test)]
pub(crate) fn probe_tree(
    scene: &Scene,
    index: usize,
    size: usize,
    dir: &std::path::Path,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) {
    let Some(Event::Text(text)) = scene.events.get(index) else {
        panic!("缺少指定字形")
    };
    let map = device(scene.geometry, size, size).expect("裝置映射");
    stroke::scene::offset_probe::probe(text, map, dir, size, pool, cancel);
}

#[cfg(test)]
pub(crate) fn inspect_glyph_fill(
    scene: &Scene,
    index: usize,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<(ManagedVec<u8>, Matrix)> {
    let (target, text) = glyph_target(scene, index, settings, pool, cancel)?;
    let map = target.map;
    let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
    let coverage = clip::path_with(
        &target,
        outline.segments(),
        FillRule::NonZero,
        |p| text.glyph_transform.point(p),
        clip::raster,
    )?;
    Ok((coverage, map))
}

#[cfg(test)]
pub(crate) fn inspect_local(
    dir: &std::path::Path,
    scene: &Scene,
    index: usize,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Matrix> {
    let (target, text) = glyph_target(scene, index, settings, pool, cancel)?;
    let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
    let mask = clip::path_with(
        &target,
        outline.segments(),
        FillRule::NonZero,
        |p| text.glyph_transform.point(p),
        super::curve::local::raster,
    )?;
    mask.report(settings.per_paint);
    mask.export(dir);
    Ok(target.map)
}

#[cfg(test)]
pub(crate) fn inspect_indexed(
    dir: &std::path::Path,
    scene: &Scene,
    index: usize,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Matrix> {
    let (target, text) = glyph_target(scene, index, settings, pool, cancel)?;
    let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
    let sparse = clip::path_mask(&target, outline.segments(), FillRule::NonZero, |p| {
        text.glyph_transform.point(p)
    })?;
    let mut actual = vec![0; settings.width * settings.height];
    for run in sparse.runs.iter() {
        let row = run.y * settings.width;
        actual[row + run.start..row + run.end].fill(run.alpha);
    }
    print!(
        "integrated={} runs={} ",
        settings.per_paint - sparse.left,
        sparse.runs.len()
    );
    drop(sparse);
    let mask = clip::path_with(
        &target,
        outline.segments(),
        FillRule::NonZero,
        |p| text.glyph_transform.point(p),
        super::curve::local::indexed,
    )?;
    mask.report(settings.per_paint);
    mask.export(dir);
    let mut reference = vec![0; actual.len()];
    mask.visit(cancel, |x, y, a| {
        reference[y * settings.width + x] = a;
        Ok(())
    })?;
    if actual != reference {
        return Err(Error::InvalidGeometry);
    }
    Ok(target.map)
}

#[cfg(test)]
fn glyph_target<'a>(
    scene: &'a Scene,
    index: usize,
    settings: Settings,
    pool: &'a Rc<BufferPool>,
    cancel: &'a AtomicBool,
) -> Result<(Target<'a>, &'a crate::content::Text)> {
    let Some(Event::Text(text)) = scene.events.get(index) else {
        return Err(Error::InvalidGeometry);
    };
    if !matches!(text.mode, 0 | 2 | 4 | 6) || text.clip_id.is_some() {
        return Err(Error::Unsupported);
    }

    let map = device(scene.geometry, settings.width, settings.height)?;
    let target = Target {
        scene,
        clip: Clip {
            rect: text.clip,
            node: text.clip_id,
        },
        map,
        settings: scan::Settings {
            width: settings.width,
            height: settings.height,
            edges: settings.edges,
            levels: settings.levels,
            work: settings.per_paint,
            sampling: scan::Sampling::Area,
            slack: 0.,
            drift: 0.,
        },
        pool,
        cancel,
        source: None,
        drift: 0.,
    };
    Ok((target, text))
}

pub(crate) fn page_with_failure(
    scene: &Scene,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> std::result::Result<Canvas, Failure> {
    run_page(
        scene,
        None,
        settings,
        pool,
        cancel,
        #[cfg(test)]
        None,
    )
}

#[cfg(test)]
pub(crate) fn green_event(
    input: &super::decimal::RenderScene,
    index: usize,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) {
    let (scene, source) = input.parts();
    let (target, text) = glyph_target(scene, index, settings, pool, cancel).expect("字形");
    if std::env::var_os("P3_SECTION").is_none() {
        return stroke::scene::offset_probe::green::measure(
            text,
            target.map,
            [settings.width, settings.height],
            settings.per_paint,
            pool,
            cancel,
        );
    }
    let started = std::time::Instant::now();
    let canvas = run_page(scene, source, settings, pool, cancel, Some(index)).expect("指定事件");
    println!(
        "event={index} size={}x{} cost={:?} us={}",
        settings.width,
        settings.height,
        canvas.cost,
        started.elapsed().as_micros()
    );
    if let Some(path) = std::env::var_os("P3_EVENT_OUTPUT") {
        let name = format!("event-{index}-{}x{}.rgba", settings.width, settings.height);
        std::fs::write(
            std::path::Path::new(&path).join(name),
            canvas.pixels.as_flattened(),
        )
        .expect("寫入");
    }
}

pub(crate) fn render_scene(
    input: &super::decimal::RenderScene,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> std::result::Result<Canvas, Failure> {
    let (scene, source) = input.parts();
    run_page(
        scene,
        Some(source.ok_or(Error::Limit)?),
        settings,
        pool,
        cancel,
        #[cfg(test)]
        None,
    )
}

fn run_page(
    scene: &Scene,
    numeric: Option<&super::numeric::Trace>,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
    #[cfg(test)] green_event: Option<usize>,
) -> std::result::Result<Canvas, Failure> {
    cancelled(cancel)?;
    let cap = 196_608;
    // 單事件診斷可用較大但仍有界的填色額度，正式整頁輸出不受影響。
    #[cfg(test)]
    let cap = if green_event.is_some() { 1 << 24 } else { cap };
    if settings.per_paint > cap
        || settings.edges > 4096
        || settings.work > 1_000_000_000
        || !(settings.stroke_tolerance > 0. && settings.stroke_tolerance <= 1. / 65536.)
    {
        return Err(Error::Limit.into());
    }
    if !(1..=4096).contains(&settings.width) || !(1..=4096).contains(&settings.height) {
        return Err(Error::Limit.into());
    }
    let count = settings
        .width
        .checked_mul(settings.height)
        .ok_or(Error::Limit)?;
    // 畫布初始化、一次性直通輸出及列緩衝初始化。
    let base = count
        .checked_mul(2)
        .and_then(|v| v.checked_add(settings.width))
        .ok_or(Error::Limit)?;
    let remaining = settings.work.checked_sub(base).ok_or(Error::Limit)?;
    let mut pixels = ManagedVec::new(pool);
    let map = device(scene.geometry, settings.width, settings.height)?;
    let background = Premul::rgba8(settings.background)?.encode()?;
    pixels.reserve_total(count)?;
    while pixels.len() < count {
        cancelled(cancel)?;
        pixels.resize(count.min(pixels.len() + 4096), background)?;
    }
    let mut replay = Replay {
        numeric,
        #[cfg(test)]
        green_event,
        scene,
        pool,
        cancel,
        canvas: Canvas {
            pixels,
            width: settings.width,
            substitutions: 0,
            rechecks: 0,
            #[cfg(test)]
            cost: Charges {
                init: count + settings.width,
                delivery: count,
                ..Charges::default()
            },
        },
        map,
        settings,
        remaining,
    };
    for (index, event) in scene.events.iter().enumerate() {
        #[cfg(test)]
        let before = replay.canvas.cost.geometry;
        #[cfg(test)]
        if green_event == Some(index) {
            println!("target event={index}");
        }
        replay.event(index, event).map_err(|code| Failure {
            code,
            event: Some(index),
        })?;
        #[cfg(test)]
        if green_event == Some(index) {
            println!("target geometry={}", replay.canvas.cost.geometry - before);
            break;
        }
        #[cfg(test)]
        if green_event.is_some() && std::env::var_os("P3_EVENT_COSTS").is_some() {
            let stroked = matches!(event, Event::Text(text) if text.mode == 2);
            let spent = replay.canvas.cost.geometry - before;
            println!("spent event={index} stroked={stroked} geometry={spent}");
        }
    }
    cancelled(cancel)?;
    #[cfg(test)]
    if replay.canvas.cost.total() != settings.work - replay.remaining {
        return Err(Error::InvalidGeometry.into());
    }
    Ok(replay.canvas)
}
