//! 曲線細分與有向子路徑。呼叫端提供座標映射與受管輸出。
use std::sync::atomic::AtomicBool;

use crate::content::PathSegment;
use crate::syntax::object::cancelled;
use crate::{Error, Result};

type Point = [f64; 2];

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Piece {
    Move(Point),
    Line(Point),
    CurveLeaf {
        controls: [Point; 4],
        length: [f64; 2],
    },
    Close,
}

/// 呼叫端提供誤差及工作上限，細分工作與傳送命令共用計數。
pub(super) struct Limits {
    pub(super) tolerance: f64,
    /// 每條原始曲線可接受的弧長區間寬度。
    pub(super) length_tolerance: f64,
    pub(super) work: usize,
    pub(super) depth: u8,
}

#[derive(Clone, Copy)]
pub(super) enum LengthUse {
    DashPhase,
    SolidOutline,
}

struct Flatten<'a, F, G> {
    cancel: &'a AtomicBool,
    sink: F,
    accept: G,
    limits: Limits,
    length_use: LengthUse,
}

impl<F: FnMut(Piece) -> Result<()>, G: FnMut([Point; 4]) -> Result<bool>> Flatten<'_, F, G> {
    fn tick(&mut self) -> Result<()> {
        cancelled(self.cancel)?;
        self.limits.work = self.limits.work.checked_sub(1).ok_or(Error::Limit)?;
        Ok(())
    }

    fn cubic(&mut self, points: [Point; 4], depth: u8, length_budget: f64) -> Result<()> {
        self.tick()?;
        let [start, first, second, end] = points;
        // Bézier 曲線與同參數弦線之差也是 Bézier 曲線。控制點距離
        // 的最大值在實數運算下包住整段偏離，包含共線折返。
        let [dx, dy] = [end[0] - start[0], end[1] - start[1]];
        let first_error = ((first[0] - start[0]) - dx / 3.).hypot((first[1] - start[1]) - dy / 3.);
        let second_error = ((second[0] - end[0]) + dx / 3.).hypot((second[1] - end[1]) + dy / 3.);
        let lower = dx.hypot(dy);
        let upper = distance(start, first) + distance(first, second) + distance(second, end);
        if ![first_error, second_error, lower, upper]
            .into_iter()
            .all(f64::is_finite)
        {
            return Err(Error::InvalidGeometry);
        }
        let upper = upper.max(lower);
        if first_error.max(second_error) <= self.limits.tolerance
            && (matches!(self.length_use, LengthUse::SolidOutline)
                || upper - lower <= length_budget)
            && (self.accept)(points)?
        {
            return (self.sink)(Piece::CurveLeaf {
                controls: points,
                length: [lower, upper],
            });
        }
        if depth == self.limits.depth {
            return Err(Error::Limit);
        }
        let [left, right] = split_cubic(points, 0.5);
        self.cubic(left, depth + 1, length_budget * 0.5)?;
        self.cubic(right, depth + 1, length_budget * 0.5)
    }
}

fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// de Casteljau 分割也供描邊的弧長反解重用。
pub(super) fn split_cubic([start, first, second, end]: [Point; 4], t: f64) -> [[Point; 4]; 2] {
    let lerp = |p: Point, q: Point| [p[0] * (1. - t) + q[0] * t, p[1] * (1. - t) + q[1] * t];
    let leading = lerp(start, first);
    let middle = lerp(first, second);
    let trailing = lerp(second, end);
    let left = lerp(leading, middle);
    let right = lerp(middle, trailing);
    let split = lerp(left, right);
    [[start, leading, left, split], [split, right, trailing, end]]
}

/// 逐段交付。收到錯誤時，呼叫端須丟棄已交付的暫存。
#[cfg(test)]
pub(super) fn flatten(
    segments: &[PathSegment],
    limits: Limits,
    cancel: &AtomicBool,
    map: impl FnMut(Point) -> Result<Point>,
    sink: impl FnMut(Piece) -> Result<()>,
) -> Result<()> {
    flatten_with(
        segments,
        limits,
        LengthUse::DashPhase,
        cancel,
        map,
        |_| Ok(true),
        sink,
    )
    .map(|_| ())
}

pub(super) fn flatten_with(
    segments: &[PathSegment],
    limits: Limits,
    length_use: LengthUse,
    cancel: &AtomicBool,
    mut map: impl FnMut(Point) -> Result<Point>,
    accept: impl FnMut([Point; 4]) -> Result<bool>,
    sink: impl FnMut(Piece) -> Result<()>,
) -> Result<usize> {
    if limits.depth > 32
        || ![limits.tolerance, limits.length_tolerance]
            .into_iter()
            .all(|n| n.is_finite() && n > 0.)
    {
        return Err(Error::Limit);
    }
    let magnitude = limits.tolerance / (128. * f64::EPSILON);
    let initial = limits.work;
    let mut flatten = Flatten {
        cancel,
        sink,
        accept,
        limits,
        length_use,
    };
    let mut point = |p| {
        let p = map(p)?;
        // 座標過大時，浮點運算可能掩蓋可見偏差。保留失敗訊號，
        // 讓呼叫端檢查局部座標。正式誤差界另由獨立參考驗證。
        if p.iter().all(|v| v.is_finite() && v.abs() <= magnitude) {
            Ok(p)
        } else {
            Err(Error::InvalidGeometry)
        }
    };
    let mut current = None;
    let mut origin = None;
    for &segment in segments {
        flatten.tick()?;
        match segment {
            PathSegment::Move(p) => {
                let p = point(p)?;
                (flatten.sink)(Piece::Move(p))?;
                origin = Some(p);
                current = origin;
            }
            PathSegment::Line(p) => {
                current.ok_or(Error::InvalidGeometry)?;
                let p = point(p)?;
                (flatten.sink)(Piece::Line(p))?;
                current = Some(p);
            }
            PathSegment::Cubic([a, b, c]) => {
                let start = current.ok_or(Error::InvalidGeometry)?;
                let end = point(c)?;
                flatten.cubic(
                    [start, point(a)?, point(b)?, end],
                    0,
                    flatten.limits.length_tolerance,
                )?;
                current = Some(end);
            }
            PathSegment::Close => {
                origin.ok_or(Error::InvalidGeometry)?;
                (flatten.sink)(Piece::Close)?;
                current = origin;
            }
        }
    }
    cancelled(cancel)?;
    Ok(initial - flatten.limits.work)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::{AtomicBool, Error, LengthUse, Limits, PathSegment, Piece, flatten, flatten_with};
    use crate::buffers::{BufferPool, ManagedVec};

    const CURVE: [PathSegment; 3] = [
        PathSegment::Move([0., 0.]),
        PathSegment::Cubic([[1., 1.], [2., 1.], [3., 0.]]),
        PathSegment::Close,
    ];

    #[test]
    fn solid_outline_uses_geometric_cutoff_without_dash_length_budget() {
        let curve = [
            PathSegment::Move([0., 0.]),
            PathSegment::Cubic([[0., 1.], [1., 1.], [1., 0.]]),
        ];
        let cancel = AtomicBool::new(false);
        let limits = || Limits {
            tolerance: 2.,
            length_tolerance: 1e-20,
            work: 64,
            depth: 1,
        };
        let mut leaves = 0;
        flatten_with(
            &curve,
            limits(),
            LengthUse::SolidOutline,
            &cancel,
            Ok,
            |_| Ok(true),
            |piece| {
                leaves += usize::from(matches!(piece, Piece::CurveLeaf { .. }));
                Ok(())
            },
        )
        .expect("實線弦偏差符合門檻");
        assert_eq!(leaves, 1);
        assert_eq!(
            flatten(&curve, limits(), &cancel, Ok, |_| Ok(())),
            Err(Error::Limit)
        );
    }

    fn limits(work: usize) -> Limits {
        Limits {
            tolerance: 1. / 1024.,
            length_tolerance: 1. / 1024.,
            work,
            depth: 20,
        }
    }

    #[test]
    fn cubic_leaves_follow_analytic_polynomial_and_close() {
        let mut points = Vec::new();
        flatten(&CURVE, limits(512), &AtomicBool::new(false), Ok, |p| {
            points.push(p);
            Ok(())
        })
        .expect("有限三次曲線");
        assert_eq!(points.first(), Some(&Piece::Move([0., 0.])));
        assert_eq!(points.last(), Some(&Piece::Close));
        let mut previous = [0., 0.];
        let (mut lower, mut upper) = (0., 0.);
        for piece in &points[1..points.len() - 1] {
            let Piece::CurveLeaf {
                controls: [_, _, _, p],
                length,
            } = *piece
            else {
                panic!("每個葉片是直線")
            };
            let t = p[0] / 3.;
            assert!(t > previous[0] / 3.);
            assert!((p[1] - 3. * t * (1. - t)).abs() < 1e-12);
            lower += length[0];
            upper += length[1];
            let middle = t * 0.5 + previous[0] / 6.;
            let residual = (3. * middle * (1. - middle) - previous[1] * 0.5 - p[1] * 0.5).abs();
            assert!(residual <= limits(0).tolerance);
            previous = p;
        }
        assert_eq!(previous, [3., 0.]);
        let analytic = 1.5 * (2f64.sqrt() + 1f64.asinh());
        assert!((lower..=upper).contains(&analytic));
        assert!(upper - lower <= limits(0).length_tolerance);
    }

    #[test]
    fn work_cancel_and_reservation_rejection_drop_partial_output() {
        let cancel = AtomicBool::new(false);
        let pool = BufferPool::new(16 * std::mem::size_of::<Piece>());
        let mut held = ManagedVec::new(&pool);
        held.resize(8, Piece::Close).expect("共用池保留既有緩衝區");
        let baseline = pool.usage().live;
        for (capacity, work, cancel_early, expected) in [
            (16, 512, false, Error::Limit),
            (8, 2, false, Error::Limit),
            (8, 512, false, Error::Allocation("path test")),
            (8, 512, true, Error::Cancelled),
        ] {
            cancel.store(false, Ordering::Relaxed);
            let run = || {
                let mut output = ManagedVec::new(&pool);
                output.reserve_total(capacity)?;
                flatten(&CURVE, limits(work), &cancel, Ok, |piece| {
                    if output.len() == capacity {
                        return Err(Error::Allocation("path test"));
                    }
                    output.push(piece)?;
                    if cancel_early {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    Ok(())
                })
            };
            assert_eq!(run(), Err(expected));
            assert_eq!(pool.usage().live, baseline);
        }
        drop(held);
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn collinear_reversal_does_not_collapse_to_zero_length() {
        let curve = [
            PathSegment::Move([0., 0.]),
            PathSegment::Cubic([[2., 0.], [-2., 0.], [0., 0.]]),
        ];
        let mut interval = [0.; 2];
        flatten(&curve, limits(2048), &AtomicBool::new(false), Ok, |piece| {
            if let Piece::CurveLeaf { length, .. } = piece {
                interval[0] += length[0];
                interval[1] += length[1];
            }
            Ok(())
        })
        .expect("保留折返弧長");
        let analytic = 4. / 3f64.sqrt();
        assert!(
            (interval[0]..=interval[1]).contains(&analytic),
            "{interval:?}"
        );
        assert!(interval[1] - interval[0] <= limits(0).length_tolerance);
    }

    #[test]
    fn rejects_exhausted_depth_and_nonfinite_coordinates() {
        let cancel = AtomicBool::new(false);
        let mut bounded = limits(512);
        bounded.depth = 0;
        assert_eq!(
            flatten(&CURVE, bounded, &cancel, Ok, |_| Ok(())),
            Err(Error::Limit)
        );
        let invalid = [PathSegment::Move([f64::NAN, 0.])];
        assert_eq!(
            flatten(&invalid, limits(512), &cancel, Ok, |_| Ok(())),
            Err(Error::InvalidGeometry)
        );
    }
}
