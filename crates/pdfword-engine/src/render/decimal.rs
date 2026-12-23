//! 以原始數值來源重放軸對齊的矩形填色與平端直線，契約見 ADR-017。
//!
//! 每格先用外包區間取 A8。兩端不同階時才以 checked i128 重建該事件一次。
use super::numeric::{Id, Record, Trace};
use super::source::Meter;
use super::{
    clip::{Mask, Proof},
    scan::{Doubts, Run},
    storage::push_charged,
};
use super::{coverage::Rational as Q, curve::quantize, interval::Interval as I};
use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{Event, Path, PathSegment, Scene};
use crate::syntax::object::cancelled;
use crate::{
    Error, Result, Rotation,
    document::{PdfDocument, ReadError},
};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

/// 以不可分離的方式保存數值來源，避免公開 Scene 被修改後重用舊數值。
pub(crate) struct RenderScene {
    scene: Scene,
    source: Option<Trace>,
}

impl RenderScene {
    pub(crate) fn read(
        doc: &mut PdfDocument<'_>,
        index: usize,
    ) -> std::result::Result<Self, ReadError> {
        let mut source = None;
        let scene = doc.read_scene_inner(index, Some(&mut source))?;
        Ok(Self { scene, source })
    }

    pub(crate) fn parts(&self) -> (&Scene, Option<&Trace>) {
        (&self.scene, self.source.as_ref())
    }
}

pub(super) trait Scalar: Copy {
    const HALF: Self;
    fn integer(value: usize) -> Result<Self>;
    fn plus(self, other: Self) -> Result<Self>;
    fn minus(self, other: Self) -> Result<Self>;
    fn times(self, other: Self) -> Result<Self>;
    /// 除數必須為正。
    fn over(self, other: Self) -> Result<Self>;
    fn least(self, other: Self) -> Self;
    fn greatest(self, other: Self) -> Self;
    fn unit(self) -> Self;
    /// 涵蓋此值的整數格 `[start, end)`。
    fn cells(low: Self, high: Self, limit: usize) -> Result<[usize; 2]>;
}

impl Scalar for I {
    const HALF: Self = I::at(0.5);

    fn integer(value: usize) -> Result<Self> {
        let value = u32::try_from(value).map_err(|_| Error::Limit)?;
        Ok(I::at(f64::from(value)))
    }

    fn plus(self, rhs: Self) -> Result<Self> {
        Ok(self.add(rhs))
    }

    fn minus(self, rhs: Self) -> Result<Self> {
        Ok(self.sub(rhs))
    }

    fn times(self, rhs: Self) -> Result<Self> {
        Ok(self.mul(rhs))
    }

    fn over(self, rhs: Self) -> Result<Self> {
        if rhs.lo > 0. {
            Ok(self.div_positive(rhs))
        } else {
            Err(Error::Limit)
        }
    }

    fn least(self, rhs: Self) -> Self {
        self.min(rhs)
    }

    fn greatest(self, rhs: Self) -> Self {
        self.max(rhs)
    }

    fn unit(self) -> Self {
        self.unit()
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "先限制在 0 至 limit，再取整。limit 至多 4096"
    )]
    fn cells(low: Self, high: Self, limit: usize) -> Result<[usize; 2]> {
        if limit > 4096 || low.lo.is_nan() || high.hi.is_nan() {
            return Err(Error::Limit);
        }
        let bound = |v: f64| v.clamp(0., limit as f64) as usize;
        Ok([bound(low.lo.floor()), bound(high.hi.ceil())])
    }
}

impl Scalar for Q {
    const HALF: Self = Q::HALF;

    fn integer(value: usize) -> Result<Self> {
        Q::from_usize(value)
    }

    fn plus(self, rhs: Self) -> Result<Self> {
        self.add(rhs)
    }

    fn minus(self, rhs: Self) -> Result<Self> {
        self.sub(rhs)
    }

    fn times(self, rhs: Self) -> Result<Self> {
        self.mul(rhs)
    }

    fn over(self, rhs: Self) -> Result<Self> {
        if rhs.sign().is_gt() {
            self.div(rhs)
        } else {
            Err(Error::InvalidGeometry)
        }
    }

    fn least(self, rhs: Self) -> Self {
        if self.compare(rhs).is_gt() { rhs } else { self }
    }

    fn greatest(self, rhs: Self) -> Self {
        if self.compare(rhs).is_lt() { rhs } else { self }
    }

    fn unit(self) -> Self {
        self.greatest(Self::ZERO).least(Self::ONE)
    }

    fn cells(low: Self, high: Self, limit: usize) -> Result<[usize; 2]> {
        let limit = i128::try_from(limit).map_err(|_| Error::Limit)?;
        let bound = |v: i128| usize::try_from(v.clamp(0, limit)).map_err(|_| Error::Limit);
        Ok([
            bound(low.pixel_bounds()?[0])?,
            bound(high.pixel_bounds()?[1])?,
        ])
    }
}

/// 事件所需的葉節點。所有項目由同一個運算圖提供。
#[derive(Clone, Copy)]
struct Leaves<T> {
    /// 對角兩點 `[x0, y0, x1, y1]`。
    corners: [T; 4],
    clip: [T; 4],
    view: [T; 4],
    /// 線寬與垂直於線段的縮放。填色時不使用。
    pen: [T; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Fill,
    /// 線段沿此座標軸，另一軸由線寬決定。
    Line(usize),
}

/// 裝置座標矩形 `[[左, 右], [上, 下]]`。
#[derive(Clone, Copy)]
struct Rect<T>([[T; 2]; 2]);

impl<T: Scalar> Rect<T> {
    fn new(leaves: Leaves<T>, shape: Shape, dims: [usize; 2]) -> Result<Self> {
        let Leaves {
            corners,
            clip,
            view,
            pen,
        } = leaves;
        let mut sides = [0, 1].map(|axis| {
            let [a, b] = [corners[axis], corners[axis + 2]];
            [a.least(b), a.greatest(b)]
        });
        if let Shape::Line(axis) = shape {
            // 兩端在此軸相同。縮放為負時，最小與最大值仍給出正確兩側。
            let half = pen[0].times(pen[1])?.times(T::HALF)?;
            let center = corners[1 - axis];
            let [a, b] = [center.minus(half)?, center.plus(half)?];
            sides[1 - axis] = [a.least(b), a.greatest(b)];
        }
        let mut output = [[T::HALF; 2]; 2];
        for axis in [0, 1] {
            let low = sides[axis][0].greatest(clip[axis]);
            let high = sides[axis][1].least(clip[axis + 2]);
            let extent = view[axis + 2].minus(view[axis])?;
            let scale = T::integer(dims[axis])?.over(extent)?;
            // 頁面 y 向上，裝置 y 向下。
            output[axis] = if axis == 0 {
                [
                    low.minus(view[0])?.times(scale)?,
                    high.minus(view[0])?.times(scale)?,
                ]
            } else {
                [
                    view[3].minus(high)?.times(scale)?,
                    view[3].minus(low)?.times(scale)?,
                ]
            };
        }
        Ok(Self(output))
    }

    /// 單一座標軸上，像素 `cell` 被覆蓋的長度。裁切後為空時是零。
    fn length(self, axis: usize, cell: usize) -> Result<T> {
        let origin = T::integer(cell)?;
        let [low, high] = self.0[axis];
        let low = low.minus(origin)?.unit();
        let high = high.minus(origin)?.unit();
        Ok(high.greatest(low).minus(low)?.unit())
    }
}

/// 單一事件的延後精確重建，同一事件至多重算一次。
struct Lazy<'a> {
    trace: &'a Trace,
    ids: Leaves<Id>,
    shape: Shape,
    dims: [usize; 2],
    pool: &'a Rc<BufferPool>,
    cancel: &'a AtomicBool,
    rect: Option<Rect<Q>>,
}

impl Lazy<'_> {
    fn alpha(&mut self, [x, y]: [usize; 2], left: &mut usize) -> Result<u8> {
        *left = left.checked_sub(32).ok_or(Error::Limit)?;
        let rect = if let Some(rect) = self.rect {
            rect
        } else {
            let leaves = exact_leaves(self.trace, self.ids, self.pool, self.cancel, left)?;
            let rect = Rect::new(leaves, self.shape, self.dims)?;
            self.rect = Some(rect);
            rect
        };
        rect.length(0, x)?.times(rect.length(1, y)?)?.alpha()
    }
}

#[expect(clippy::many_single_char_names, reason = "十四個根值依序搬移")]
fn exact_leaves(
    trace: &Trace,
    ids: Leaves<Id>,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
    left: &mut usize,
) -> Result<Leaves<Q>> {
    let [a, b, c, d] = ids.corners;
    let [e, f, g, h] = ids.clip;
    let [i, j, k, l] = ids.view;
    let [m, n] = ids.pen;
    let roots = [a, b, c, d, e, f, g, h, i, j, k, l, m, n];
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n] = trace.exact(roots, pool, cancel, left)?;
    Ok(Leaves {
        corners: [a, b, c, d],
        clip: [e, f, g, h],
        view: [i, j, k, l],
        pen: [m, n],
    })
}

fn enclosed_leaves(trace: &Trace, ids: Leaves<Id>) -> Result<Leaves<I>> {
    fn all<const N: usize>(trace: &Trace, ids: [Id; N]) -> Result<[I; N]> {
        let mut output = [I::ZERO; N];
        for (slot, id) in output.iter_mut().zip(ids) {
            *slot = trace.bounds(id)?;
        }
        Ok(output)
    }
    Ok(Leaves {
        corners: all(trace, ids.corners)?,
        clip: all(trace, ids.clip)?,
        view: all(trace, ids.view)?,
        pen: all(trace, ids.pen)?,
    })
}

/// 判斷兩值是否精確相等。先看節點與區間，仍無法判定才以 checked i128 求值。
fn equal(
    trace: &Trace,
    [a, b]: [Id; 2],
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
    left: &mut usize,
) -> Result<bool> {
    if trace.same(a, b) {
        return Ok(true);
    }
    let (x, y) = (trace.bounds(a)?, trace.bounds(b)?);
    if x.hi < y.lo || y.hi < x.lo {
        return Ok(false);
    }
    let [x, y] = trace.exact([a, b], pool, cancel, left)?;
    Ok(x == y)
}

/// 每一對的兩值是否都精確相等。
pub(super) fn aligned(trace: &Trace, pairs: &[[Id; 2]], meter: &mut Meter<'_>) -> Result<bool> {
    for &pair in pairs {
        if !equal(trace, pair, meter.pool, meter.cancel, meter.left)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 確認路徑種類並取得葉節點。無法以現有來源證明時拒絕。
fn describe(
    trace: &Trace,
    record: Record,
    path: &Path,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
    left: &mut usize,
) -> Result<(Leaves<Id>, Shape)> {
    let mut aligned = |pairs: &[[Id; 2]]| {
        let mut meter = Meter { pool, cancel, left };
        aligned(trace, pairs, &mut meter)
    };
    let points = trace.slice(record.data)?;
    let ctm = record.state.ctm;
    let mut leaves = Leaves {
        corners: [Id::ZERO; 4],
        clip: record.state.clip,
        view: trace.view(),
        pen: [Id::ZERO; 2],
    };
    if path.clip_id.is_some() || path.clip.is_none() {
        return Err(Error::Unsupported);
    }
    match (path.fill, path.stroke, path.segments.as_slice(), points) {
        (
            Some(_),
            None,
            [
                PathSegment::Move(_),
                PathSegment::Line(_),
                PathSegment::Line(_),
                PathSegment::Line(_),
            ]
            | [
                PathSegment::Move(_),
                PathSegment::Line(_),
                PathSegment::Line(_),
                PathSegment::Line(_),
                PathSegment::Close,
            ],
            &[ax, ay, bx, by, cx, cy, dx, dy],
        ) => {
            if !aligned(&[[ay, by], [bx, cx], [cy, dy], [dx, ax]])?
                && !aligned(&[[ax, bx], [by, cy], [cx, dx], [dy, ay]])?
            {
                return Err(Error::Unsupported);
            }
            leaves.corners = [ax, ay, cx, cy];
            Ok((leaves, Shape::Fill))
        }
        (None, Some(_), [PathSegment::Move(_), PathSegment::Line(_)], &[ax, ay, bx, by])
            if path.line_cap == 0
                && path.dash.is_empty()
                && ctm[1] == Id::ZERO
                && ctm[2] == Id::ZERO =>
        {
            let axis = match (aligned(&[[ay, by]])?, aligned(&[[ax, bx]])?) {
                (true, false) => 0,
                (false, true) => 1,
                _ => return Err(Error::Unsupported),
            };
            leaves.corners = [ax, ay, bx, by];
            // 線寬零另有裝置髮絲規則，不在此範圍。
            leaves.pen = [record.state.width, ctm[if axis == 0 { 3 } else { 0 }]];
            let width = trace.bounds(leaves.pen[0])?;
            let scale = trace.bounds(leaves.pen[1])?;
            if width.lo <= 0. || (scale.lo <= 0. && scale.hi >= 0.) {
                return Err(Error::Unsupported);
            }
            Ok((leaves, Shape::Line(axis)))
        }
        _ => Err(Error::Unsupported),
    }
}

/// 取得事件遮罩。`Unsupported` 只表示不在此路徑的範圍，已用的工作量仍由 `left` 扣除。
/// 每列先扣 1，邊緣像素各扣 1，精確像素另扣 32。
pub(super) fn mask(
    trace: &Trace,
    scene: &Scene,
    index: usize,
    dims: [usize; 2],
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
    left: &mut usize,
) -> Result<Mask> {
    let Some(Event::Path(path)) = scene.events.get(index) else {
        return Err(Error::Unsupported);
    };
    if scene.geometry.rotation != Rotation::R0 {
        return Err(Error::Unsupported);
    }
    *left = left.checked_sub(64).ok_or(Error::Limit)?;
    let (ids, shape) = describe(trace, trace.event(index)?, path, pool, cancel, left)?;
    let enclosure = Rect::new(enclosed_leaves(trace, ids)?, shape, dims)?;
    let mut exact = Lazy {
        trace,
        ids,
        shape,
        dims,
        pool,
        cancel,
        rect: None,
    };
    let [[x0, x1], [y0, y1]] = enclosure.0;
    let [first, last] = I::cells(x0, x1, dims[0])?;
    let [top, bottom] = I::cells(y0, y1, dims[1])?;
    // 必定完整覆蓋的水平範圍，整段共用同一個 A8。
    let [_, inner_start] = I::cells(x0, x0, dims[0])?;
    let inner_end = I::cells(x1, x1, dims[0])?[0];
    let mut runs = ManagedVec::new(pool);
    for y in top..bottom {
        cancelled(cancel)?;
        *left = left.checked_sub(1).ok_or(Error::Limit)?;
        let height = enclosure.length(1, y)?;
        let mut open: Option<Run> = None;
        let mut x = first;
        while x < last {
            *left = left.checked_sub(1).ok_or(Error::Limit)?;
            let inside = (inner_start..inner_end).contains(&x);
            let area = if inside {
                height
            } else {
                enclosure.length(0, x)?.times(height)?.unit()
            };
            let alpha = match quantize(area)? {
                Some(alpha) => alpha,
                None => exact.alpha([x, y], left)?,
            };
            let end = if inside { inner_end } else { x + 1 };
            match &mut open {
                Some(run) if run.alpha == alpha => run.end = end,
                _ => {
                    if let Some(run) = open.take() {
                        push_charged(&mut runs, run, pool, left)?;
                    }
                    open = (alpha > 0).then_some(Run {
                        y,
                        start: x,
                        end,
                        alpha,
                    });
                }
            }
            x = end;
        }
        if let Some(run) = open {
            push_charged(&mut runs, run, pool, left)?;
        }
    }
    Ok(Mask {
        runs,
        left: *left,
        proof: Proof::Direct,
        doubts: Doubts::default(),
    })
}

/// 實檔審核：缺少來源的事件數，以及 Scene 座標與原始數值的最大像素差上界。
#[cfg(test)]
#[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
pub(crate) fn audit(input: &RenderScene, dims: [usize; 2]) -> Result<(usize, f64)> {
    let (scene, trace) = input.parts();
    let trace = trace.ok_or(Error::Limit)?;
    let [x0, y0, x1, y1] = scene.geometry.visible;
    let size = |n: usize| f64::from(u32::try_from(n).expect("尺寸"));
    let scale = (size(dims[0]) / (x1 - x0)).max(size(dims[1]) / (y1 - y0));
    let mut missing = 0;
    let mut worst = 0_f64;
    for (index, event) in scene.events.iter().enumerate() {
        let record = trace.event(index)?;
        let ids = trace.slice(record.data)?;
        let mut compare = |id: Option<&Id>, value: f64, unit: f64| match id
            .ok_or(Error::Unsupported)
            .and_then(|&id| trace.bounds(id))
        {
            Ok(b) => {
                worst = worst.max((b.hi - value).max(value - b.lo) * unit * scale);
                true
            }
            Err(_) => false,
        };
        let known = match event {
            Event::Path(path) => {
                let values = path.segments.iter().flat_map(|segment| match segment {
                    PathSegment::Move(p) | PathSegment::Line(p) => p.to_vec(),
                    PathSegment::Cubic(points) => points.as_flattened().to_vec(),
                    PathSegment::Close => Vec::new(),
                });
                let mut ids = ids.iter();
                values.fold(true, |known, value| compare(ids.next(), value, 1.) & known)
                    && ids.next().is_none()
            }
            Event::Text(text) => {
                let all = record
                    .state
                    .ctm
                    .iter()
                    .chain(ids)
                    .map(|&id| trace.bounds(id))
                    .collect::<Result<Vec<_>>>();
                if let Ok(values) = all {
                    let [a, b, c, d, e, f, rest @ ..] = values.as_slice() else {
                        return Err(Error::Limit);
                    };
                    let &[g, h, i, j, k, l, _, _, rise, dx, dy] = rest else {
                        return Err(Error::Limit);
                    };
                    let dot = |p: &I, q: I, r: &I, s: I| p.mul(q).add(r.mul(s));
                    let m = [
                        dot(a, g, c, h),
                        dot(b, g, d, h),
                        dot(a, i, c, j),
                        dot(b, i, d, j),
                    ];
                    let y = rise.add(dy);
                    let origin = [
                        dot(a, k, c, l).add(*e).add(dot(&m[0], dx, &m[2], y)),
                        dot(b, k, d, l).add(*f).add(dot(&m[1], dx, &m[3], y)),
                    ];
                    for (bounds, value) in origin.into_iter().zip([text.origin[0], text.origin[1]])
                    {
                        worst = worst.max((bounds.hi - value).max(value - bounds.lo) * scale);
                    }
                    true
                } else {
                    false
                }
            }
            Event::Image(image) => record
                .state
                .ctm
                .iter()
                .zip(image.transform.0)
                .fold(true, |known, (id, value)| {
                    compare(Some(id), value, 1.) & known
                }),
            // 其餘事件沒有交給精確核心的座標。
            _ => true,
        };
        missing += usize::from(!known);
    }
    Ok((missing, worst))
}
