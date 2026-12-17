//! 幾何裁切交集保留至掃描階段。
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{ClipShape, FillRule, Matrix, PathSegment, Scene};
use crate::syntax::object::cancelled;
use crate::{Error, Result};

use super::coverage::Rational as Q;
use super::scan::{self, Layer, Point, Settings};
use super::storage::push;

#[derive(Clone, Copy)]
pub(super) struct Clip {
    pub(super) rect: Option<[f64; 4]>,
    pub(super) node: Option<usize>,
}

struct Contours {
    points: ManagedVec<Point>,
    ranges: ManagedVec<(usize, usize)>,
    rule: FillRule,
}

impl Contours {
    fn new(pool: &Rc<BufferPool>, rule: FillRule) -> Self {
        Self {
            points: ManagedVec::new(pool),
            ranges: ManagedVec::new(pool),
            rule,
        }
    }

    fn range(&mut self, range: Range<usize>, pool: &Rc<BufferPool>) -> Result<()> {
        if !range.is_empty() {
            push(&mut self.ranges, (range.start, range.end), pool)?;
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
            data.range(0..4, self.pool)?;
        }
        Ok(data)
    }

    fn path(&mut self, pieces: &[PathSegment], rule: FillRule) -> Result<Contours> {
        let mut result = Contours::new(self.pool, rule);
        let mut start_at = 0;
        let mut origin = None;
        for &piece in pieces {
            self.tick()?;
            match piece {
                PathSegment::Move(point) => {
                    result.range(start_at..result.points.len(), self.pool)?;
                    start_at = result.points.len();
                    let point = self.point(point)?;
                    push(&mut result.points, point, self.pool)?;
                    origin = Some(point);
                }
                PathSegment::Line(point) => {
                    let start = origin.ok_or(Error::InvalidGeometry)?;
                    if start_at == result.points.len() {
                        push(&mut result.points, start, self.pool)?;
                    }
                    push(&mut result.points, self.point(point)?, self.pool)?;
                }
                PathSegment::Close => {
                    origin.ok_or(Error::InvalidGeometry)?;
                    result.range(start_at..result.points.len(), self.pool)?;
                    start_at = result.points.len();
                }
                PathSegment::Cubic(_) => return Err(Error::Unsupported),
            }
        }
        result.range(start_at..result.points.len(), self.pool)?;
        Ok(result)
    }
}

/// 幾何邊界交集，文字與曲線路徑須等待完整邊界驗收後接入。
pub(super) fn mask(
    scene: &Scene,
    clip: Clip,
    paint: Layer<'_>,
    map: Matrix,
    mut settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<u8>> {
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
            ClipShape::Text(_) => return Err(Error::Unsupported),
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
    let mut layers = ManagedVec::new(pool);
    layers.reserve_total(count.checked_add(1).ok_or(Error::Limit)?)?;
    layers.push(paint)?;
    for (refs, item) in groups.iter().zip(owned.iter()) {
        build.tick()?;
        layers.push(Layer {
            contours: refs,
            rule: item.rule,
        })?;
    }
    settings.work = build.remaining;
    scan::masked(&layers, settings, pool, cancel)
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
        scene.clips[1].parent = Some(1);
        assert!(matches!(
            mask(&scene, clip, paint, map, settings, &pool, &cancel),
            Err(Error::InvalidGeometry)
        ));
        assert_eq!(pool.usage().live, 0);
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
