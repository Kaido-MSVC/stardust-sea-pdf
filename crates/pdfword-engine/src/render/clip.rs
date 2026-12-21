//! 幾何裁切交集保留至掃描階段。
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{ClipShape, Event, FillRule, Matrix, PathSegment, Scene};
use crate::syntax::object::cancelled;
use crate::{Error, Result};

use super::coverage::Rational as Q;
use super::curve::{self, Cubic, Shape};
use super::scan::{self, Layer, Point, Settings};
use super::storage::push_charged;

#[derive(Clone, Copy)]
pub(super) struct Clip {
    pub(super) rect: Option<[f64; 4]>,
    pub(super) node: Option<usize>,
}

struct Contours {
    points: ManagedVec<Point>,
    ranges: ManagedVec<(usize, usize)>,
    curves: ManagedVec<Cubic>,
    rule: FillRule,
}

impl Contours {
    fn new(pool: &Rc<BufferPool>, rule: FillRule) -> Self {
        Self {
            points: ManagedVec::new(pool),
            ranges: ManagedVec::new(pool),
            curves: ManagedVec::new(pool),
            rule,
        }
    }

    fn range(&mut self, range: Range<usize>, build: &mut Build<'_>) -> Result<()> {
        if !range.is_empty() {
            push_charged(
                &mut self.ranges,
                (range.start, range.end),
                build.pool,
                &mut build.remaining,
            )?;
        }
        Ok(())
    }
}

struct Build<'a> {
    map: Matrix,
    remaining: usize,
    pool: &'a Rc<BufferPool>,
    cancel: &'a AtomicBool,
}

impl Build<'_> {
    fn tick(&mut self) -> Result<()> {
        cancelled(self.cancel)?;
        self.remaining = self.remaining.checked_sub(1).ok_or(Error::Limit)?;
        Ok(())
    }

    fn point(&self, point: [f64; 2]) -> Result<Point> {
        let [x, y] = self.map.point(point)?;
        Ok([Q::from_f64(x)?, Q::from_f64(y)?])
    }

    fn rect(&mut self, [l, b, r, t]: [f64; 4]) -> Result<Contours> {
        self.tick()?;
        if ![l, b, r, t].into_iter().all(f64::is_finite) {
            return Err(Error::InvalidGeometry);
        }
        let mut data = Contours::new(self.pool, FillRule::NonZero);
        if l < r && b < t {
            data.points.reserve_total(4)?;
            for point in [[l, b], [r, b], [r, t], [l, t]] {
                data.points.push(self.point(point)?)?;
            }
            data.range(0..4, self)?;
        }
        Ok(data)
    }

    fn path(&mut self, pieces: &[PathSegment], rule: FillRule) -> Result<Contours> {
        let mut result = Contours::new(self.pool, rule);
        self.append(&mut result, pieces, Ok)?;
        Ok(result)
    }

    fn append(
        &mut self,
        result: &mut Contours,
        pieces: &[PathSegment],
        mut to_page: impl FnMut([f64; 2]) -> Result<[f64; 2]>,
    ) -> Result<()> {
        let mut start_at = result.points.len();
        let mut origin = None;
        for &piece in pieces {
            self.tick()?;
            match piece {
                PathSegment::Move(point) => {
                    result.range(start_at..result.points.len(), self)?;
                    start_at = result.points.len();
                    let point = self.point(to_page(point)?)?;
                    push_charged(&mut result.points, point, self.pool, &mut self.remaining)?;
                    origin = Some(point);
                }
                PathSegment::Line(point) => {
                    let start = origin.ok_or(Error::InvalidGeometry)?;
                    if start_at == result.points.len() {
                        push_charged(&mut result.points, start, self.pool, &mut self.remaining)?;
                    }
                    push_charged(
                        &mut result.points,
                        self.point(to_page(point)?)?,
                        self.pool,
                        &mut self.remaining,
                    )?;
                }
                PathSegment::Close => {
                    origin.ok_or(Error::InvalidGeometry)?;
                    result.range(start_at..result.points.len(), self)?;
                    start_at = result.points.len();
                }
                PathSegment::Cubic(points) => {
                    let origin = origin.ok_or(Error::InvalidGeometry)?;
                    let current = if start_at == result.points.len() {
                        origin
                    } else {
                        *result.points.last().ok_or(Error::InvalidGeometry)?
                    };
                    let [a, b, end] = points.map(&mut to_page);
                    let [a, b, end] = [self.point(a?)?, self.point(b?)?, self.point(end?)?];
                    if start_at == result.points.len() {
                        push_charged(&mut result.points, origin, self.pool, &mut self.remaining)?;
                    }
                    // I128 交叉乘積超界時保留曲線，由有誤差界的掃描處理。
                    if !matches!(straight([current, a, b, end]), Ok(true)) {
                        push_charged(
                            &mut result.curves,
                            Cubic {
                                end: result.points.len(),
                                inner: [a, b],
                            },
                            self.pool,
                            &mut self.remaining,
                        )?;
                    }
                    push_charged(&mut result.points, end, self.pool, &mut self.remaining)?;
                }
            }
        }
        result.range(start_at..result.points.len(), self)?;
        Ok(())
    }
}

/// 填色與裁切共用同一個座標轉接。
pub(super) struct Mask {
    pub(super) runs: ManagedVec<scan::Run>,
    pub(super) left: usize,
}

fn sparse(
    shapes: &[Shape<'_>],
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Mask> {
    let mut work = scan::Work {
        left: settings.work,
        cancel,
    };
    work.pay(shapes.len())?;
    if shapes.iter().all(|s| s.curves.is_empty()) {
        let mut layers = ManagedVec::new(pool);
        layers.reserve_total(shapes.len())?;
        for shape in shapes {
            work.pay(1)?;
            layers.push(shape.layer)?;
        }
        match scan::runs(&layers, settings, pool, &mut work) {
            Ok(runs) => {
                return Ok(Mask {
                    runs,
                    left: work.left,
                });
            }
            Err(Error::Limit) if work.left != 0 => {}
            Err(error) => return Err(error),
        }
    }
    let runs = curve::runs(shapes, settings, pool, &mut work)?;
    Ok(Mask {
        runs,
        left: work.left,
    })
}

pub(super) fn path_mask(
    target: &Target<'_>,
    path: &[PathSegment],
    rule: FillRule,
    to_page: impl FnMut([f64; 2]) -> Result<[f64; 2]>,
) -> Result<Mask> {
    path_with(target, path, rule, to_page, sparse)
}

pub(super) fn path_with<T>(
    target: &Target<'_>,
    path: &[PathSegment],
    rule: FillRule,
    to_page: impl FnMut([f64; 2]) -> Result<[f64; 2]>,
    rasterize: impl FnOnce(&[Shape<'_>], Settings, &Rc<BufferPool>, &AtomicBool) -> Result<T>,
) -> Result<T> {
    let Target {
        map,
        settings,
        pool,
        cancel,
        ..
    } = *target;
    let mut build = Build {
        map,
        remaining: settings.work,
        pool,
        cancel,
    };
    let mut path_data = Contours::new(pool, rule);
    build.append(&mut path_data, path, to_page)?;
    let mut contours = ManagedVec::new(pool);
    contours.reserve_total(path_data.ranges.len())?;
    for &(start, end) in path_data.ranges.iter() {
        build.tick()?;
        contours.push(&path_data.points[start..end])?;
    }
    mask_with(
        rasterize,
        &Target {
            settings: Settings {
                work: build.remaining,
                ..settings
            },
            ..*target
        },
        Shape {
            layer: Layer {
                contours: &contours,
                rule,
            },
            curves: &path_data.curves,
        },
    )
}

#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    pub(super) scene: &'a Scene,
    pub(super) clip: Clip,
    pub(super) map: Matrix,
    pub(super) settings: Settings,
    pub(super) pool: &'a Rc<BufferPool>,
    pub(super) cancel: &'a AtomicBool,
}

pub(super) fn triangle_mask(target: &Target<'_>, triangles: &[[[f64; 2]; 3]]) -> Result<Mask> {
    let Target {
        settings,
        pool,
        cancel,
        ..
    } = *target;
    if triangles.len().checked_mul(3).ok_or(Error::Limit)? > settings.edges {
        return Err(Error::Limit);
    }
    let mut build = Build {
        map: Matrix([1., 0., 0., 1., 0., 0.]),
        remaining: settings.work,
        pool,
        cancel,
    };
    let mut entries = ManagedVec::new(pool);
    entries.reserve_total(triangles.len())?;
    for &[a, b, c] in triangles {
        build.tick()?;
        entries.push([build.point(a)?, build.point(b)?, build.point(c)?])?;
    }
    let mut contours = ManagedVec::new(pool);
    contours.reserve_total(entries.len())?;
    for triangle in entries.iter() {
        build.tick()?;
        contours.push(&triangle[..])?;
    }
    mask_with(
        sparse,
        &Target {
            settings: Settings {
                work: build.remaining,
                ..settings
            },
            ..*target
        },
        Shape {
            layer: Layer {
                contours: &contours,
                rule: FillRule::NonZero,
            },
            curves: &[],
        },
    )
}

fn straight([start, first, second, end]: [Point; 4]) -> Result<bool> {
    if start == end {
        return Ok(first == start && second == start);
    }
    let dx = end[0].sub(start[0])?;
    let dy = end[1].sub(start[1])?;
    let mut previous = Q::ZERO;
    for point in [first, second] {
        let x = point[0].sub(start[0])?;
        let y = point[1].sub(start[1])?;
        if x.mul(dy)? != y.mul(dx)? {
            return Ok(false);
        }
        let t = if dx == Q::ZERO {
            y.div(dy)?
        } else {
            x.div(dx)?
        };
        if t.compare(previous).is_lt() || t.compare(Q::ONE).is_gt() {
            return Ok(false);
        }
        previous = t;
    }
    Ok(true)
}

#[cfg(test)]
pub(super) fn mask(
    scene: &Scene,
    clip: Clip,
    paint: Layer<'_>,
    map: Matrix,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<u8>> {
    mask_impl(
        &Target {
            scene,
            clip,
            map,
            settings,
            pool,
            cancel,
        },
        Shape {
            layer: paint,
            curves: &[],
        },
    )
}

/// 所有裁切形狀與繪製區域共同求交，再量化有效幾何。
#[cfg(test)]
fn mask_impl(target: &Target<'_>, paint: Shape<'_>) -> Result<ManagedVec<u8>> {
    mask_with(raster, target, paint)
}

fn mask_with<T>(
    rasterize: impl FnOnce(&[Shape<'_>], Settings, &Rc<BufferPool>, &AtomicBool) -> Result<T>,
    target: &Target<'_>,
    paint: Shape<'_>,
) -> Result<T> {
    let Target {
        scene,
        clip,
        map,
        mut settings,
        pool,
        cancel,
    } = *target;
    let mut build = Build {
        map,
        remaining: settings.work,
        pool,
        cancel,
    };
    let mut owned = ManagedVec::new(pool);
    // 父狀態最多 256 層，預先以小型固定索引表記錄鏈結。
    let mut chain = [0usize; 256];
    let mut len = 0usize;
    let mut index = clip.node;
    while let Some(id) = index {
        build.tick()?;
        let node = scene.clips.get(id).ok_or(Error::InvalidGeometry)?;
        if node.parent.is_some_and(|parent| parent >= id) {
            return Err(Error::InvalidGeometry);
        }
        *chain.get_mut(len).ok_or(Error::Limit)? = id;
        len = len.checked_add(1).ok_or(Error::Limit)?;
        index = node.parent;
    }
    let count = len
        .checked_add(usize::from(clip.rect.is_some()))
        .ok_or(Error::Limit)?;
    owned.reserve_total(count)?;
    if let Some(bounds) = clip.rect {
        owned.push(build.rect(bounds)?)?;
    }
    for &id in chain[..len].iter().rev() {
        build.tick()?;
        match &scene.clips[id].shape {
            ClipShape::Path(path) => owned.push(build.path(path.segments(), path.fill_rule)?)?,
            ClipShape::Text(clip) => {
                let mut glyphs = Contours::new(pool, FillRule::NonZero);
                for &index in clip.glyph_events() {
                    build.tick()?;
                    let Some(Event::Text(text)) = scene.events.get(index) else {
                        return Err(Error::InvalidGeometry);
                    };
                    let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
                    build.append(&mut glyphs, outline.segments(), |p| {
                        text.glyph_transform.point(p)
                    })?;
                }
                owned.push(glyphs)?;
            }
        }
    }
    let mut groups = ManagedVec::new(pool);
    groups.reserve_total(owned.len())?;
    for item in owned.iter() {
        build.tick()?;
        let mut refs = ManagedVec::<&[Point]>::new(pool);
        refs.reserve_total(item.ranges.len())?;
        for &(start, end) in item.ranges.iter() {
            build.tick()?;
            refs.push(&item.points[start..end])?;
        }
        groups.push(refs)?;
    }
    let mut shapes = ManagedVec::new(pool);
    shapes.reserve_total(count.checked_add(1).ok_or(Error::Limit)?)?;
    shapes.push(paint)?;
    for (refs, item) in groups.iter().zip(owned.iter()) {
        build.tick()?;
        shapes.push(Shape {
            layer: Layer {
                contours: refs,
                rule: item.rule,
            },
            curves: &item.curves,
        })?;
    }
    settings.work = build.remaining;
    rasterize(&shapes, settings, pool, cancel)
}

#[cfg(test)]
pub(super) fn raster(
    shapes: &[Shape<'_>],
    mut settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<u8>> {
    if shapes.iter().all(|shape| shape.curves.is_empty()) {
        let mut work = scan::Work {
            left: settings.work,
            cancel,
        };
        let mut layers = ManagedVec::new(pool);
        layers.reserve_total(shapes.len())?;
        for shape in shapes {
            work.pay(1)?;
            layers.push(shape.layer)?;
        }
        match scan::masked_work(&layers, settings, pool, &mut work) {
            Err(Error::Limit)
                if work.left != 0 && matches!(settings.sampling, scan::Sampling::Area) =>
            {
                // 數值超界可改用證明量化一致的包絡，沿用原繪製剩餘額度。
                settings.work = work.left;
            }
            result => return result,
        }
    }
    curve::masked(shapes, settings, pool, cancel)
}

#[cfg(test)]
mod tests {
    use super::{AtomicBool, BufferPool, FillRule, Layer, Q, Settings, scan};
    use crate::render::scan::Sampling;

    fn pdf_with_clip() -> Vec<u8> {
        use std::io::Write;
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let contents = "0 0 m 1 0 l 0 1 l h W n 0 0 m 1 0 l 1 1 l h W* n 0 0 1 1 re f";
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1 1] /Contents 4 0 R >>".to_owned(),
            format!(
                "<< /Length {} >>\nstream\n{contents}\nendstream",
                contents.len()
            ),
        ];
        let mut offsets = [0; 4];
        for (i, body) in bodies.iter().enumerate() {
            offsets[i] = pdf.len();
            writeln!(pdf, "{} 0 obj\n{body}\nendobj", i + 1).expect("合成物件");
        }
        let xref = pdf.len();
        writeln!(pdf, "xref\n0 5\n0000000000 65535 f ").expect("xref");
        for offset in offsets {
            writeln!(pdf, "{offset:010} 00000 n ").expect("xref entry");
        }
        writeln!(
            pdf,
            "trailer\n<< /Root 1 0 R /Size 5 >>\nstartxref\n{xref}\n%%EOF"
        )
        .expect("trailer");
        pdf
    }

    fn verify_overlap(sparse: &[super::scan::Run]) {
        let mut expanded = [[0; 4]; 84];
        for _ in 0..2 {
            for run in sparse {
                for x in run.start..run.end {
                    use crate::render::blend::{self, Premul};
                    blend::over(
                        &mut expanded[run.y * 12 + x],
                        Premul::rgba8([255, 0, 0, 255]).expect("紅色"),
                        run.alpha,
                        Q::HALF,
                        crate::content::BlendMode::Normal,
                    )
                    .expect("逐事件合成");
                }
            }
        }

        let mut reference = [[0; 4]; 84];
        // 32 + round(32 × 223/255) = 60。
        reference[43] = [60, 0, 0, 60];
        reference[44] = [60, 0, 0, 60];
        assert_eq!(expanded, reference);
    }

    #[test]
    fn scene_clip_chain_is_applied_and_bad_parents_are_rejected() {
        use super::{Clip, mask};
        use crate::content::{Event, Matrix};
        use crate::document::PdfDocument;
        use crate::{Error, Limits};

        let bytes = pdf_with_clip();
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("合成 PDF");
        let mut scene = doc.read_scene(0).expect("保留父子裁切");
        let [Event::Path(path)] = scene.events.as_slice() else {
            panic!("一個可見事件")
        };
        let clip = Clip {
            rect: path.clip,
            node: path.clip_id,
        };
        assert_eq!(clip.node, Some(1));
        let pool = BufferPool::new(1 << 18);
        let polygon = [
            [Q::ZERO; 2],
            [Q::ONE, Q::ZERO],
            [Q::ONE; 2],
            [Q::ZERO, Q::ONE],
        ];
        let contours = [&polygon[..]];
        let paint = Layer {
            contours: &contours,
            rule: FillRule::NonZero,
        };
        let map = Matrix([1., 0., 0., 1., 0., 0.]);
        let settings = Settings {
            width: 1,
            height: 1,
            edges: 32,
            levels: 16,
            work: 4096,
            sampling: Sampling::Area,
        };
        let result =
            mask(&scene, clip, paint, map, settings, &pool, &cancel).expect("Scene 裁切鏈");
        assert_eq!(&result[..], &[64]);
        drop(result);
        assert_eq!(pool.usage().live, 0);
        let target = super::Target {
            scene: &scene,
            clip,
            map: Matrix([-2., 0., 0., 1., 9., 3.]),
            settings: Settings {
                width: 12,
                height: 7,
                work: 196_608,
                ..settings
            },
            pool: &pool,
            cancel: &cancel,
        };
        let local = super::path_with(
            &target,
            &path.segments,
            FillRule::NonZero,
            Ok,
            super::curve::local::raster,
        )
        .expect("鏡射巢狀裁切");
        let sparse = super::path_mask(&target, &path.segments, FillRule::NonZero, Ok)
            .expect("直接產生裁切區間");
        verify_overlap(&sparse.runs);
        drop(sparse);
        let mut pixels = [[0; 4]; 84];
        local
            .visit(&cancel, |x, y, v| {
                use crate::render::blend::{self, Premul};
                blend::over(
                    &mut pixels[y * 12 + x],
                    Premul::rgba8([255, 0, 0, 255])?,
                    v,
                    Q::HALF,
                    crate::content::BlendMode::Normal,
                )
            })
            .expect("合成");
        let mut expected = [[0; 4]; 84];
        // 兩個三角形的交集底為 2、高為 1/2，每格面積 1/4。
        expected[43] = [32, 0, 0, 32];
        expected[44] = [32, 0, 0, 32];
        assert_eq!(pixels, expected);
        assert_eq!(pool.usage().live, 0);
        scene.clips[1].parent = Some(1);
        assert!(matches!(
            mask(&scene, clip, paint, map, settings, &pool, &cancel),
            Err(Error::InvalidGeometry)
        ));
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn exact_linear_cubics_preserve_certified_clip_edges() {
        let p = |x, y| [Q::new(x, 1).expect("整數"), Q::new(y, 1).expect("整數")];
        assert_eq!(
            super::straight([p(0, 0), p(1, 2), p(2, 4), p(3, 6)]),
            Ok(true)
        );
        assert_eq!(
            super::straight([p(0, 0), p(2, 4), p(1, 2), p(3, 6)]),
            Ok(false)
        );
        assert_eq!(
            super::straight([p(0, 0), p(1, 1), p(2, 4), p(3, 6)]),
            Ok(false)
        );
    }

    #[test]
    fn intersecting_nonrectangular_clips_are_idempotent_before_quantization() {
        let q = |value| Q::new(value, 1).expect("整數座標");
        let p = |x, y| [q(x), q(y)];
        let unit = [p(0, 0), p(1, 0), p(1, 1), p(0, 1)];
        let a = [p(0, 0), p(1, 0), p(0, 1)];
        let b = [p(0, 0), p(1, 0), p(1, 1)];
        let paint = [&unit[..]];
        let a = [&a[..]];
        let b = [&b[..]];
        let shape = |contours| Layer {
            contours,
            rule: FillRule::NonZero,
        };
        let pool = BufferPool::new(1 << 18);
        let cancel = AtomicBool::new(false);
        let settings = Settings {
            width: 1,
            height: 1,
            edges: 32,
            levels: 16,
            work: 4096,
            sampling: Sampling::Area,
        };
        for (layers, expected) in [
            (&[shape(&paint), shape(&a), shape(&a)][..], 128),
            (&[shape(&paint), shape(&a), shape(&a), shape(&b)][..], 64),
        ] {
            let result = scan::masked(layers, settings, &pool, &cancel).expect("先取幾何交集");
            assert_eq!(&result[..], &[expected]);
            drop(result);
            assert_eq!(pool.usage().live, 0);
        }
    }
}
