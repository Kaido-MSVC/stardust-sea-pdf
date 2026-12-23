//! 幾何裁切交集保留至掃描階段。
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{ClipShape, Event, FillRule, Matrix, Path, PathSegment, Scene};
use crate::syntax::object::cancelled;
use crate::{Error, Result};

use super::coverage::Rational as Q;
use super::curve::{self, Cubic, Shape, Topology};
use super::ring::{self, Outline};
use super::scan::{self, Doubt, Doubts, Layer, Point, Settings};
use super::source::{self, Meter, Owner, Precision, Source};
use super::storage::push_charged;
use super::stroke::Patch;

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
    /// 目前為止裝置座標與真值的最大偏差。
    drift: f64,
    pool: &'a Rc<BufferPool>,
    cancel: &'a AtomicBool,
}

impl<'a> Build<'a> {
    fn new(map: Matrix, target: &Target<'a>) -> Self {
        Self {
            map,
            remaining: target.settings.work,
            drift: 0.,
            pool: target.pool,
            cancel: target.cancel,
        }
    }

    fn meter(&mut self) -> Meter<'_> {
        Meter {
            pool: self.pool,
            cancel: self.cancel,
            left: &mut self.remaining,
        }
    }

    fn tick(&mut self) -> Result<()> {
        cancelled(self.cancel)?;
        self.remaining = self.remaining.checked_sub(1).ok_or(Error::Limit)?;
        Ok(())
    }

    fn point(&self, point: [f64; 2]) -> Result<Point> {
        let [x, y] = self.map.point(point)?;
        Ok([Q::from_f64(x)?, Q::from_f64(y)?])
    }

    fn rect(
        &mut self,
        [l, b, r, t]: [f64; 4],
        source: Option<(Source<'_>, &Scene)>,
    ) -> Result<Contours> {
        self.tick()?;
        if ![l, b, r, t].into_iter().all(f64::is_finite) {
            return Err(Error::InvalidGeometry);
        }
        let mut data = Contours::new(self.pool, FillRule::NonZero);
        let corners = if let Some((source, scene)) = source {
            // 空矩形也要量偏差，因為真值可能不是空的。
            let used = [self.map.point([l, b])?, self.map.point([r, t])?];
            let [first, last] = source.clip(scene, used, &mut self.meter())?;
            self.drift = self.drift.max(first.drift).max(last.drift);
            source
                .precision
                .eq(&Precision::Exact)
                .then_some([first.point, last.point])
        } else {
            None
        };
        // 對角兩點在軸對齊映射下決定四個角。
        if let Some([[x0, y0], [x1, y1]]) = corners {
            if x0 != x1 && y0 != y1 {
                data.points.reserve_total(4)?;
                for point in [[x0, y0], [x1, y0], [x1, y1], [x0, y1]] {
                    data.points.push(point)?;
                }
                data.range(0..4, self)?;
            }
        } else if l < r && b < t {
            data.points.reserve_total(4)?;
            for point in [[l, b], [r, b], [r, t], [l, t]] {
                data.points.push(self.point(point)?)?;
            }
            data.range(0..4, self)?;
        }
        Ok(data)
    }

    /// 加入一條路徑。提供來源時記錄偏差，或改用精確座標。
    fn append(
        &mut self,
        result: &mut Contours,
        pieces: &[PathSegment],
        to_page: impl Fn([f64; 2]) -> Result<[f64; 2]>,
        source: Option<(Source<'_>, &Scene, Owner)>,
    ) -> Result<()> {
        let Some((source, scene, owner)) = source else {
            return self.trace(result, pieces, |build, p| build.point(to_page(p)?));
        };
        let mut track = source.track(scene, owner, &mut self.meter())?;
        self.trace(result, pieces, |build, p| {
            let used = build.map.point(to_page(p)?)?;
            let placed = track.place(used, p, &mut build.meter())?;
            build.drift = build.drift.max(placed.drift);
            Ok(placed.point)
        })?;
        track.finish()
    }

    fn trace(
        &mut self,
        result: &mut Contours,
        pieces: &[PathSegment],
        mut place: impl FnMut(&mut Self, [f64; 2]) -> Result<Point>,
    ) -> Result<()> {
        let mut start_at = result.points.len();
        let mut origin = None;
        for &piece in pieces {
            self.tick()?;
            match piece {
                PathSegment::Move(point) => {
                    result.range(start_at..result.points.len(), self)?;
                    start_at = result.points.len();
                    let point = place(self, point)?;
                    push_charged(&mut result.points, point, self.pool, &mut self.remaining)?;
                    origin = Some(point);
                }
                PathSegment::Line(point) => {
                    let start = origin.ok_or(Error::InvalidGeometry)?;
                    if start_at == result.points.len() {
                        push_charged(&mut result.points, start, self.pool, &mut self.remaining)?;
                    }
                    let point = place(self, point)?;
                    push_charged(&mut result.points, point, self.pool, &mut self.remaining)?;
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
                    let [a, b, end] = points;
                    let [a, b, end] = [place(self, a)?, place(self, b)?, place(self, end)?];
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
    pub(super) proof: Proof,
    /// 尚待以精確座標確認的像素。交付前必須清空。
    pub(super) doubts: Doubts,
}

/// 遮罩的判定依據。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Proof {
    /// 首次計算已足以確定每一格。
    Direct,
    /// 以精確座標重算後確定。
    Rechecked,
    /// 座標偏差可能改變 A8。此時沒有像素，不得繪製。
    Undecided,
}

impl Mask {
    /// 將單一像素改為 `alpha`，保持各列由左至右且互不重疊。
    fn replace(&mut self, [x, y]: [usize; 2], alpha: u8, pool: &Rc<BufferPool>) -> Result<()> {
        let covers = |run: &scan::Run| run.y == y && (run.start..run.end).contains(&x);
        let current = self.runs.iter().find(|run| covers(run));
        if current.map_or(0, |run| run.alpha) == alpha {
            return Ok(());
        }
        let mut runs = ManagedVec::new(pool);
        let mut cell = (alpha != 0).then_some(scan::Run {
            y,
            start: x,
            end: x + 1,
            alpha,
        });
        for &run in self.runs.iter() {
            if covers(&run) {
                let parts = [
                    Some(scan::Run { end: x, ..run }),
                    cell.take(),
                    Some(scan::Run {
                        start: x + 1,
                        ..run
                    }),
                ];
                for part in parts.into_iter().flatten().filter(|r| r.start < r.end) {
                    push_charged(&mut runs, part, pool, &mut self.left)?;
                }
                continue;
            }
            if (run.y, run.start) > (y, x) {
                if let Some(cell) = cell.take() {
                    push_charged(&mut runs, cell, pool, &mut self.left)?;
                }
            }
            push_charged(&mut runs, run, pool, &mut self.left)?;
        }
        if let Some(cell) = cell {
            push_charged(&mut runs, cell, pool, &mut self.left)?;
        }
        self.runs = runs;
        Ok(())
    }

    fn undecided(pool: &Rc<BufferPool>, left: usize) -> Self {
        Self {
            runs: ManagedVec::new(pool),
            left,
            proof: Proof::Undecided,
            doubts: Doubts::default(),
        }
    }
}

fn sparse(
    shapes: &[Shape<'_>],
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Mask> {
    layered(shapes, Topology::Unknown, settings, pool, cancel)
}

/// 輸入各塊刻意重疊，不必嘗試證明輪廓單純。
fn overlapping(
    shapes: &[Shape<'_>],
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Mask> {
    layered(shapes, Topology::Overlapping, settings, pool, cancel)
}

fn layered(
    shapes: &[Shape<'_>],
    topology: Topology,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Mask> {
    let mut work = scan::Work {
        left: settings.work,
        cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    work.pay(shapes.len())?;
    if settings.slack > source::MAX_SLACK {
        return Ok(Mask::undecided(pool, work.left));
    }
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
                    proof: Proof::Direct,
                    doubts: Doubts::default(),
                });
            }
            Err(curve::UNDECIDED) if settings.slack > 0. => {
                return Ok(Mask::undecided(pool, work.left));
            }
            Err(Error::Limit) if work.left != 0 => {}
            Err(error) => return Err(error),
        }
    }
    match curve::runs(shapes, topology, settings, pool, &mut work) {
        Ok(runs) => {
            // 先只計靠近該格的邊。仍未決才需要精確座標。
            let mut doubts = Doubts::default();
            for &doubt in std::mem::take(&mut work.doubts).cells() {
                let slack = source::local_slack(shapes, settings.drift, doubt.cell, &mut work)?;
                if !curve::confirmed(doubt.area, slack)? {
                    doubts.push(doubt)?;
                }
            }
            Ok(Mask {
                runs,
                left: work.left,
                proof: Proof::Direct,
                doubts,
            })
        }
        Err(curve::UNDECIDED) if settings.slack > 0. => Ok(Mask::undecided(pool, work.left)),
        // binary64 座標的分母較大，直邊可能無法精確掃描。原始數值通常較短，
        // 還有餘額時改以精確座標再試一次。
        Err(Error::Limit) if settings.slack > 0. && work.left != 0 => {
            Ok(Mask::undecided(pool, work.left))
        }
        Err(error) => Err(error),
    }
}

pub(super) fn path_mask(
    target: &Target<'_>,
    path: &[PathSegment],
    rule: FillRule,
    to_page: impl Fn([f64; 2]) -> Result<[f64; 2]> + Copy,
) -> Result<Mask> {
    certified(target, |target, only| {
        path_with(target, path, rule, to_page, framed(only.map(Cells::one)))
    })
}

/// 只計算 `only` 指定的方塊。未指定時計算整個範圍。
fn framed(
    only: Option<Cells>,
) -> impl FnOnce(&[Shape<'_>], Settings, &Rc<BufferPool>, &AtomicBool) -> Result<Mask> {
    move |shapes, settings, pool, cancel| {
        let Some(cells) = only else {
            return sparse(shapes, settings, pool, cancel);
        };
        let corners = cells.corners()?;
        let frame = [&corners[..]];
        let mut all = ManagedVec::new(pool);
        all.reserve_total(shapes.len() + 1)?;
        all.extend_from_slice(shapes)?;
        all.push(Shape {
            layer: Layer {
                contours: &frame,
                rule: FillRule::NonZero,
            },
            curves: &[],
        })?;
        sparse(&all, settings, pool, cancel)
    }
}

/// 首次計算未決的像素，改以精確座標重算。全程共用同一份工作量，且只重算一次。
fn certified(
    target: &Target<'_>,
    make: impl Fn(&Target<'_>, Option<[usize; 2]>) -> Result<Mask>,
) -> Result<Mask> {
    let mut mask = make(target, None)?;
    if mask.proof == Proof::Direct && mask.doubts.is_empty() {
        return Ok(mask);
    }
    let source = target.source.ok_or(Error::InvalidGeometry)?;
    let exact = |work: usize| Target {
        settings: Settings {
            work,
            ..target.settings
        },
        source: Some(Source {
            precision: Precision::Exact,
            ..source
        }),
        ..*target
    };
    if mask.proof == Proof::Undecided {
        mask = make(&exact(mask.left), None)?;
        if mask.proof == Proof::Undecided || !mask.doubts.is_empty() {
            return Ok(Mask::undecided(target.pool, mask.left));
        }
    }
    let doubts = std::mem::take(&mut mask.doubts);
    for &Doubt { cell, .. } in doubts.cells() {
        let single = make(&exact(mask.left), Some(cell))?;
        mask.left = single.left;
        if single.proof == Proof::Undecided || !single.doubts.is_empty() {
            return Ok(Mask::undecided(target.pool, mask.left));
        }
        let [x, y] = cell;
        let byte = single
            .runs
            .iter()
            .find(|run| run.y == y && (run.start..run.end).contains(&x))
            .map_or(0, |run| run.alpha);
        mask.replace(cell, byte, target.pool)?;
    }
    mask.proof = Proof::Rechecked;
    Ok(mask)
}

/// 軸對齊閉合矩形的描邊。其他描邊回傳 `Unsupported`。
pub(super) fn ring_mask(target: &Target<'_>, path: &Path) -> Result<Mask> {
    certified(target, |target, only| {
        let mut build = Build::new(target.map, target);
        let sharp = ring_part(target, path, Outline::Square, only.map(Cells::one))?;
        build.remaining = sharp.left;
        let source = target.source.ok_or(Error::Unsupported)?;
        if sharp.proof == Proof::Undecided || ring::is_sharp(source, path)? {
            return Ok(sharp);
        }
        // 接角只影響角落方塊。其餘像素只有軸對齊的邊，由精確掃描決定，
        // 避免恰在半階的直邊落入無法收斂的區間判定。
        let extent = [target.settings.width, target.settings.height];
        let mut boxes = ManagedVec::new(target.pool);
        for corner in ring::corners(source, target.scene)? {
            if let Some(cells) = Cells::around(&corner, extent)? {
                insert(&mut boxes, cells, &mut build)?;
            }
        }
        if let Some(cell) = only.map(Cells::one) {
            if !boxes.iter().any(|other| other.overlaps(cell)) {
                return Ok(Mask {
                    left: build.remaining,
                    ..sharp
                });
            }
            boxes.truncate(0);
            boxes.push(cell)?;
        }
        let mut runs = outside(&sharp.runs, &boxes, &mut build)?;
        let mut doubts = sharp.doubts;
        for &cells in &*boxes {
            let target = Target {
                settings: Settings {
                    work: build.remaining,
                    ..target.settings
                },
                ..*target
            };
            let part = ring_part(&target, path, Outline::Joined, Some(cells))?;
            build.remaining = part.left;
            if part.proof == Proof::Undecided {
                return Ok(part);
            }
            for &run in part.runs.iter() {
                push_charged(&mut runs, run, target.pool, &mut build.remaining)?;
            }
            for &doubt in part.doubts.cells() {
                if doubts.push(doubt).is_err() {
                    return Ok(Mask::undecided(target.pool, build.remaining));
                }
            }
        }
        Ok(Mask {
            runs,
            left: build.remaining,
            proof: Proof::Direct,
            doubts,
        })
    })
}

/// 在指定方塊內繪製矩形描邊的外框與內框。
fn ring_part(
    target: &Target<'_>,
    path: &Path,
    outline: Outline,
    only: Option<Cells>,
) -> Result<Mask> {
    let source = target.source.ok_or(Error::Unsupported)?;
    let mut build = Build::new(target.map, target);
    let data = ring::build(source, target.scene, path, outline, &mut build.meter())?;
    let (outer, inner) = data.points.split_at(data.outer);
    let contours = [outer, inner];
    let count = if inner.is_empty() { 1 } else { 2 };
    mask_with(
        framed(only),
        &Target {
            settings: Settings {
                work: build.remaining,
                ..target.settings
            },
            drift: data.drift,
            ..*target
        },
        Shape {
            layer: Layer {
                contours: &contours[..count],
                rule: FillRule::EvenOdd,
            },
            curves: &data.curves,
        },
    )
}

pub(super) fn path_with<T>(
    target: &Target<'_>,
    path: &[PathSegment],
    rule: FillRule,
    to_page: impl Fn([f64; 2]) -> Result<[f64; 2]>,
    rasterize: impl FnOnce(&[Shape<'_>], Settings, &Rc<BufferPool>, &AtomicBool) -> Result<T>,
) -> Result<T> {
    let Target {
        scene,
        settings,
        pool,
        source,
        ..
    } = *target;
    let mut build = Build::new(target.map, target);
    let mut path_data = Contours::new(pool, rule);
    let source = source.map(|source| (source, scene, Owner::Event(source.event)));
    build.append(&mut path_data, path, to_page, source)?;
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
            drift: build.drift,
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
    /// 原始數值來源。提供時，所有 A8 都必須在座標偏差下成立。
    pub(super) source: Option<Source<'a>>,
    /// 繪製輪廓的座標偏差，由建構輪廓的步驟填入。
    pub(super) drift: f64,
}

/// 描邊各塊同向，非零繞數即為聯集。含曲邊扇形時改走曲邊掃描。
pub(super) fn patch_mask(target: &Target<'_>, patches: &[Patch]) -> Result<Mask> {
    let Target { settings, pool, .. } = *target;
    if target.source.is_some() {
        // 三角化描邊的弦容許尚未計入 A8 判定。
        return Err(Error::Unsupported);
    }
    if patches.len().checked_mul(3).ok_or(Error::Limit)? > settings.edges {
        return Err(Error::Limit);
    }
    let mut build = Build::new(Matrix([1., 0., 0., 1., 0., 0.]), target);
    if patches
        .iter()
        .any(|patch| matches!(patch, Patch::Sector { .. }))
    {
        return sector_mask(target, patches, build);
    }
    let mut entries = ManagedVec::new(pool);
    entries.reserve_total(patches.len())?;
    for patch in patches {
        build.tick()?;
        let &Patch::Triangle([a, b, c]) = patch else {
            return Err(Error::InvalidGeometry);
        };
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

/// 半開像素方塊。座標不超過輸出尺寸。
#[derive(Clone, Copy)]
struct Cells {
    lo: [usize; 2],
    hi: [usize; 2],
}

impl Cells {
    fn one([x, y]: [usize; 2]) -> Self {
        Self {
            lo: [x, y],
            hi: [x + 1, y + 1],
        }
    }

    fn overlaps(self, other: Self) -> bool {
        (0..2).all(|i| self.lo[i] < other.hi[i] && other.lo[i] < self.hi[i])
    }

    fn join(self, other: Self) -> Self {
        Self {
            lo: std::array::from_fn(|i| self.lo[i].min(other.lo[i])),
            hi: std::array::from_fn(|i| self.hi[i].max(other.hi[i])),
        }
    }

    /// 點集外框碰到的像素格。沒有面積的範圍不會影響覆蓋。
    fn around(points: &[[f64; 2]], extent: [usize; 2]) -> Result<Option<Self>> {
        let mut cells = Self {
            lo: [0; 2],
            hi: [0; 2],
        };
        for axis in 0..2 {
            let values = points.iter().map(|p| p[axis]);
            let low = Q::from_f64(values.clone().fold(f64::INFINITY, f64::min))?;
            let high = Q::from_f64(values.fold(f64::NEG_INFINITY, f64::max))?;
            let clamp = |n: i128| usize::try_from(n.max(0)).map_err(|_| Error::Limit);
            cells.lo[axis] = clamp(low.pixel_bounds()?[0])?;
            cells.hi[axis] = clamp(high.pixel_bounds()?[1])?.min(extent[axis]);
            if cells.lo[axis] >= cells.hi[axis] {
                return Ok(None);
            }
        }
        Ok(Some(cells))
    }

    fn corners(self) -> Result<[Point; 4]> {
        let [l, t] = self.lo.map(Q::from_usize);
        let [r, b] = self.hi.map(Q::from_usize);
        let (l, t, r, b) = (l?, t?, r?, b?);
        Ok([[l, t], [r, t], [r, b], [l, b]])
    }
}

/// 圓扇片外框碰到的像素方塊，合併到兩兩不重疊。
fn sector_cells(
    patches: &[Patch],
    extent: [usize; 2],
    build: &mut Build<'_>,
) -> Result<ManagedVec<Cells>> {
    let mut boxes = ManagedVec::<Cells>::new(build.pool);
    for patch in patches {
        build.tick()?;
        let &Patch::Sector {
            center,
            arc: [a, b, c, d],
        } = patch
        else {
            continue;
        };
        let Some(cells) = Cells::around(&[center, a, b, c, d], extent)? else {
            continue;
        };
        insert(&mut boxes, cells, build)?;
    }
    Ok(boxes)
}

/// 加入方塊並合併重疊者，使所有方塊兩兩不重疊。
fn insert(boxes: &mut ManagedVec<Cells>, mut cells: Cells, build: &mut Build<'_>) -> Result<()> {
    let mut index = 0;
    while index < boxes.len() {
        build.tick()?;
        if cells.overlaps(boxes[index]) {
            cells = cells.join(boxes[index]);
            let last = boxes.len() - 1;
            boxes[index] = boxes[last];
            boxes.truncate(last);
            // 合併後的方塊可能碰到先前判為分離的方塊。
            index = 0;
        } else {
            index += 1;
        }
    }
    push_charged(boxes, cells, build.pool, &mut build.remaining)
}

/// 移除方塊內的遮罩，其餘維持原順序。
fn outside(
    source: &[scan::Run],
    boxes: &[Cells],
    build: &mut Build<'_>,
) -> Result<ManagedVec<scan::Run>> {
    let pool = build.pool;
    let mut runs = ManagedVec::new(pool);
    for run in source {
        // 從左到右扣除各方塊。方塊互斥，故每次只需找下一個左緣。
        let mut start = run.start;
        while start < run.end {
            let mut end = run.end;
            let mut resume = run.end;
            for cells in boxes {
                build.tick()?;
                let [left, right] = [cells.lo[0], cells.hi[0]];
                if !(cells.lo[1]..cells.hi[1]).contains(&run.y) || right <= start {
                    continue;
                }
                if left < end {
                    end = left.max(start);
                    resume = right.min(run.end);
                }
            }
            if start < end {
                let part = scan::Run { start, end, ..*run };
                push_charged(&mut runs, part, pool, &mut build.remaining)?;
            }
            start = resume;
        }
    }
    Ok(runs)
}

/// 圓扇片只影響其外框碰到的像素，其餘像素由直邊塊的精確掃描決定，
/// 避免恰在半階的直邊落入無法收斂的區間判定。
fn sector_mask(target: &Target<'_>, patches: &[Patch], mut build: Build<'_>) -> Result<Mask> {
    let pool = target.pool;
    let extent = [target.settings.width, target.settings.height];
    let boxes = sector_cells(patches, extent, &mut build)?;
    let everywhere = Cells {
        lo: [0; 2],
        hi: extent,
    };
    let mut mask = cells_mask(target, patches, everywhere, Part::Straight, &mut build)?;
    if boxes.is_empty() {
        return Ok(mask);
    }
    build.remaining = mask.left;
    let mut runs = outside(&mask.runs, &boxes, &mut build)?;
    for &cells in boxes.iter() {
        let part = cells_mask(target, patches, cells, Part::All, &mut build)?;
        build.remaining = part.left;
        for &run in part.runs.iter() {
            push_charged(&mut runs, run, pool, &mut build.remaining)?;
        }
    }
    mask.runs = runs;
    mask.left = build.remaining;
    Ok(mask)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// 只含直邊塊。
    Straight,
    /// 直邊塊與圓扇片。
    All,
}

/// 各塊聯集與裁切在指定像素方塊內的覆蓋。
fn cells_mask(
    target: &Target<'_>,
    patches: &[Patch],
    cells: Cells,
    part: Part,
    build: &mut Build<'_>,
) -> Result<Mask> {
    let pool = target.pool;
    let extent = [target.settings.width, target.settings.height];
    let mut data = Contours::new(pool, FillRule::NonZero);
    for patch in patches {
        build.tick()?;
        let (ends, inner) = match *patch {
            Patch::Triangle(points) => (points, None),
            Patch::Sector { .. } if part == Part::Straight => continue,
            Patch::Sector {
                center,
                arc: [a, b, c, d],
            } => ([center, a, d], Some([b, c])),
        };
        if part == Part::All {
            // 控制點凸包與方塊沒有共同像素時，該塊在方塊內沒有覆蓋。
            let mut hull = [ends[0]; 5];
            hull[1..3].copy_from_slice(&ends[1..]);
            if let Some(inner) = inner {
                hull[3..].copy_from_slice(&inner);
            }
            if !Cells::around(&hull, extent)?.is_some_and(|other| other.overlaps(cells)) {
                continue;
            }
        }
        let start = data.points.len();
        for point in ends {
            let point = build.point(point)?;
            push_charged(&mut data.points, point, pool, &mut build.remaining)?;
        }
        if let Some([b, c]) = inner {
            let curve = Cubic {
                end: data.points.len() - 1,
                inner: [build.point(b)?, build.point(c)?],
            };
            push_charged(&mut data.curves, curve, pool, &mut build.remaining)?;
        }
        data.range(start..data.points.len(), build)?;
    }
    let mut contours = ManagedVec::new(pool);
    contours.reserve_total(data.ranges.len())?;
    for &(start, end) in data.ranges.iter() {
        build.tick()?;
        contours.push(&data.points[start..end])?;
    }
    let corners = cells.corners()?;
    let frame = [&corners[..]];
    let rasterize =
        |shapes: &[Shape<'_>], settings: Settings, pool: &Rc<BufferPool>, cancel: &AtomicBool| {
            if part == Part::Straight {
                return overlapping(shapes, settings, pool, cancel);
            }
            let mut framed = ManagedVec::new(pool);
            framed.reserve_total(shapes.len() + 1)?;
            framed.extend_from_slice(shapes)?;
            framed.push(Shape {
                layer: Layer {
                    contours: &frame,
                    rule: FillRule::NonZero,
                },
                curves: &[],
            })?;
            overlapping(&framed, settings, pool, cancel)
        };
    mask_with(
        rasterize,
        &Target {
            settings: Settings {
                work: build.remaining,
                ..target.settings
            },
            ..*target
        },
        Shape {
            layer: Layer {
                contours: &contours,
                rule: FillRule::NonZero,
            },
            curves: &data.curves,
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
            source: None,
            drift: 0.,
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
        source,
        drift,
    } = *target;
    let mut build = Build::new(map, target);
    build.drift = drift;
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
        owned.push(build.rect(bounds, source.map(|source| (source, scene)))?)?;
    }
    for &id in chain[..len].iter().rev() {
        build.tick()?;
        match &scene.clips[id].shape {
            ClipShape::Stroke(_) | ClipShape::Mask(_) => return Err(Error::Unsupported),
            ClipShape::Path(path) => {
                let mut data = Contours::new(pool, path.fill_rule);
                let source = source.map(|source| (source, scene, Owner::Clip(id)));
                build.append(&mut data, path.segments(), Ok, source)?;
                owned.push(data)?;
            }
            ClipShape::Text(clip) => {
                let mut glyphs = Contours::new(pool, FillRule::NonZero);
                for &index in clip.glyph_events() {
                    build.tick()?;
                    let Some(Event::Text(text)) = scene.events.get(index) else {
                        return Err(Error::InvalidGeometry);
                    };
                    let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
                    let source = source.map(|source| (source, scene, Owner::Event(index)));
                    let to_page = |p| text.glyph_transform.point(p);
                    build.append(&mut glyphs, outline.segments(), to_page, source)?;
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
    // 矩形裁切在 binary64 下可能是空的，因此另計四條邊。
    let extra = if clip.rect.is_some() { 4 } else { 0 };
    let drift = build.drift;
    settings.slack = source::slack(&shapes, drift, extra, settings.height, &mut build.meter())?;
    settings.drift = drift;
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
            doubts: crate::render::scan::Doubts::default(),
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
            slack: 0.,
            drift: 0.,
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
            source: None,
            drift: 0.,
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
            slack: 0.,
            drift: 0.,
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

    #[test]
    fn replacing_one_pixel_keeps_runs_ordered() {
        let pool = BufferPool::new(1 << 16);
        let run = |y, start, end, alpha| scan::Run {
            y,
            start,
            end,
            alpha,
        };
        for (cell, alpha, expected) in [
            (
                [3, 1],
                9,
                vec![run(0, 2, 5, 7), run(1, 3, 4, 9), run(2, 0, 2, 7)],
            ),
            (
                [3, 0],
                9,
                vec![
                    run(0, 2, 3, 7),
                    run(0, 3, 4, 9),
                    run(0, 4, 5, 7),
                    run(2, 0, 2, 7),
                ],
            ),
            ([0, 2], 0, vec![run(0, 2, 5, 7), run(2, 1, 2, 7)]),
            (
                [5, 2],
                1,
                vec![run(0, 2, 5, 7), run(2, 0, 2, 7), run(2, 5, 6, 1)],
            ),
            ([4, 0], 7, vec![run(0, 2, 5, 7), run(2, 0, 2, 7)]),
            ([9, 9], 0, vec![run(0, 2, 5, 7), run(2, 0, 2, 7)]),
        ] {
            let mut mask = super::Mask::undecided(&pool, 100);
            mask.runs.push(run(0, 2, 5, 7)).unwrap();
            mask.runs.push(run(2, 0, 2, 7)).unwrap();
            mask.replace(cell, alpha, &pool).unwrap();
            assert_eq!(&*mask.runs, expected.as_slice(), "{cell:?}");
        }
        assert_eq!(pool.usage().live, 0);
    }
}
