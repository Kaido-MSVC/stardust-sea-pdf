//! 私有整頁重放。任何模組回傳錯誤時捨棄畫布。
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{BlendMode, Event, FillRule, Matrix, PathSegment, Scene};
use crate::syntax::object::cancelled;
use crate::{Error, Geometry, Result, Rotation};

use super::blend::{self, Premul};
use super::clip::{self, Clip, Target};
use super::coverage::Rational as Q;
use super::sample::{Sampler, Transform};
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

pub(crate) struct Canvas {
    pixels: ManagedVec<[u8; 4]>,
    width: usize,
}

impl Canvas {
    /// 呼叫端在暫存交易內接收逐列 RGBA8。整頁完成後才可呼叫。
    pub(crate) fn rows(
        &self,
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

struct Replay<'a> {
    scene: &'a Scene,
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

    fn target(&self, clip: Clip) -> Target<'_> {
        Target {
            scene: self.scene,
            clip,
            map: self.map,
            settings: scan::Settings {
                width: self.settings.width,
                height: self.settings.height,
                edges: self.settings.edges,
                levels: self.settings.levels,
                work: self.settings.per_paint,
                sampling: scan::Sampling::Area,
            },
            pool: self.pool,
            cancel: self.cancel,
        }
    }

    fn stroke_settings(&self) -> stroke::scene::Settings {
        stroke::scene::Settings {
            path: path::Limits {
                tolerance: self.settings.stroke_tolerance,
                length_tolerance: self.settings.stroke_tolerance / 8.,
                work: self.settings.per_paint,
                depth: 24,
            },
            // 在整頁額度之外保留每事件固定成本上界。
            max_subpaths: 64,
            work_per_subpath: self.settings.per_paint / 64,
            triangles: self.settings.edges / 3,
            tolerance: self.settings.stroke_tolerance,
        }
    }

    fn apply(
        &mut self,
        mask: &[u8],
        alpha: f64,
        mode: BlendMode,
        mut source: impl FnMut(usize, usize) -> Result<Premul>,
    ) -> Result<()> {
        if mask.len() != self.canvas.pixels.len() {
            return Err(Error::InvalidGeometry);
        }
        self.pay(mask.len())?;
        let opacity = Q::from_f64(alpha)?;
        for (y, (mask_row, row)) in mask
            .chunks_exact(self.canvas.width)
            .zip(self.canvas.pixels.chunks_exact_mut(self.canvas.width))
            .enumerate()
        {
            cancelled(self.cancel)?;
            for (x, (&coverage, pixel)) in mask_row.iter().zip(row).enumerate() {
                if coverage > 0 {
                    blend::over(pixel, source(x, y)?, coverage, opacity, mode)?;
                }
            }
        }
        Ok(())
    }

    fn color(
        &mut self,
        mask: &[u8],
        [r, g, b]: [f64; 3],
        alpha: f64,
        mode: BlendMode,
    ) -> Result<()> {
        let color = Premul::straight([Q::from_f64(r)?, Q::from_f64(g)?, Q::from_f64(b)?, Q::ONE])?;
        self.apply(mask, alpha, mode, |_, _| Ok(color))
    }

    fn stroke_cost(&mut self) -> Result<()> {
        // 計入 path、虛線、弧長反解、輪廓展開與下一個掃描。
        self.pay(self.settings.per_paint.checked_mul(5).ok_or(Error::Limit)?)
    }

    fn event(&mut self, event: &Event) -> Result<()> {
        self.pay(1)?;
        match event {
            // TextClip 僅往後影響裁切，後續事件的 clip_id 已保存生效時間。
            Event::TextClip(_) => Ok(()),
            Event::Path(path) => {
                let clip = Clip {
                    rect: path.clip,
                    node: path.clip_id,
                };
                if let Some((color, rule)) = path.fill {
                    self.pay(self.settings.per_paint)?;
                    let mask = clip::path_mask(&self.target(clip), &path.segments, rule, Ok)?;
                    self.color(&mask, color, path.fill_alpha, path.blend_mode)?;
                }
                if let Some(color) = path.stroke {
                    self.stroke_cost()?;
                    let triangles = stroke::scene::vector(
                        path,
                        self.map,
                        self.stroke_settings(),
                        self.pool,
                        self.cancel,
                    )?;
                    let mask = clip::triangle_mask(&self.target(clip), &triangles)?;
                    self.color(&mask, color, path.stroke_alpha, path.blend_mode)?;
                }
                Ok(())
            }
            Event::Text(text) => {
                if text.char_proc || text.mode == 3 || text.mode == 7 {
                    return Ok(());
                }
                let clip = Clip {
                    rect: text.clip,
                    node: text.clip_id,
                };
                if matches!(text.mode, 0 | 2 | 4 | 6) {
                    self.pay(self.settings.per_paint)?;
                    let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
                    let mask = clip::path_mask(
                        &self.target(clip),
                        outline.segments(),
                        FillRule::NonZero,
                        |p| text.glyph_transform.point(p),
                    )?;
                    self.color(&mask, text.fill, text.fill_alpha, text.blend_mode)?;
                }
                if matches!(text.mode, 1 | 2 | 5 | 6) {
                    self.stroke_cost()?;
                    let triangles = stroke::scene::glyph(
                        text,
                        self.map,
                        self.stroke_settings(),
                        self.pool,
                        self.cancel,
                    )?;
                    let mask = clip::triangle_mask(&self.target(clip), &triangles)?;
                    self.color(&mask, text.stroke, text.stroke_alpha, text.blend_mode)?;
                }
                Ok(())
            }
            Event::Image(placement) => {
                self.pay(self.settings.per_paint)?;
                let sampler =
                    Sampler::placement(placement, Transform::new(self.map)?, self.cancel)?;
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
                let mask = clip::path_mask(&self.target(clip), &geometry, FillRule::NonZero, Ok)?;
                self.apply(&mask, placement.alpha, placement.blend_mode, |x, y| {
                    sampler.covered(x, y)
                })
            }
        }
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
    let coverage = clip::path_mask(&target, outline.segments(), FillRule::NonZero, |p| {
        text.glyph_transform.point(p)
    })?;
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
    let mask = clip::path_with(
        &target,
        outline.segments(),
        FillRule::NonZero,
        |p| text.glyph_transform.point(p),
        super::curve::local::indexed,
    )?;
    mask.report(settings.per_paint);
    mask.export(dir);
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
        },
        pool,
        cancel,
    };
    Ok((target, text))
}

pub(crate) fn page_with_failure(
    scene: &Scene,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> std::result::Result<Canvas, Failure> {
    cancelled(cancel)?;
    if !(1..=4096).contains(&settings.width) || !(1..=4096).contains(&settings.height) {
        return Err(Error::Limit.into());
    }
    let count = settings
        .width
        .checked_mul(settings.height)
        .ok_or(Error::Limit)?;
    let remaining = settings.work.checked_sub(count).ok_or(Error::Limit)?;
    let mut pixels = ManagedVec::new(pool);
    let map = device(scene.geometry, settings.width, settings.height)?;
    pixels.resize(count, Premul::rgba8(settings.background)?.encode()?)?;
    let mut replay = Replay {
        scene,
        pool,
        cancel,
        canvas: Canvas {
            pixels,
            width: settings.width,
        },
        map,
        settings,
        remaining,
    };
    for (index, event) in scene.events.iter().enumerate() {
        replay.event(event).map_err(|code| Failure {
            code,
            event: Some(index),
        })?;
    }
    cancelled(cancel)?;
    Ok(replay.canvas)
}
