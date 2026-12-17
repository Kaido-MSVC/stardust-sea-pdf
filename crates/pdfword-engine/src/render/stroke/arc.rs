//! 以弦與控制多邊形的弧長上下界反解曲線虛線切點。
use std::sync::atomic::AtomicBool;

use crate::render::path::split_cubic;
use crate::syntax::object::cancelled;
use crate::{Error, Result};

use super::outline::Point;

type Cubic = [Point; 4];

pub(super) struct Cut {
    pub(super) point: Point,
    pub(super) tangent: Point,
}

pub(super) struct ArcWork<'a> {
    pub(super) remaining: usize,
    pub(super) cancel: &'a AtomicBool,
}

impl ArcWork<'_> {
    pub(super) fn tick(&mut self) -> Result<()> {
        cancelled(self.cancel)?;
        self.remaining = self.remaining.checked_sub(1).ok_or(Error::Limit)?;
        Ok(())
    }

    fn measure(&mut self, points: Cubic, depth: u8, error: f64) -> Result<[f64; 2]> {
        self.tick()?;
        let length = |a: Point, b: Point| (b[0] - a[0]).hypot(b[1] - a[1]);
        let [a, b, c, d] = points;
        let lower = length(a, d);
        let upper = (length(a, b) + length(b, c) + length(c, d)).max(lower);
        // 量測需為浮點運算留空間。無法在容許範圍內包住弧長時
        // 傳回限額，避免使用單一浮點估值硬選虛線邊界。
        let allowance = 32.
            * f64::EPSILON
            * points
                .into_iter()
                .flatten()
                .fold(upper, |m, v| m.max(v.abs()));
        let lower = (lower - allowance).max(0.);
        let upper = upper + allowance;
        if !upper.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        if upper - lower <= error {
            return Ok([lower, upper]);
        }
        if depth == 0 {
            return Err(Error::Limit);
        }
        let [first, second] = split_cubic(points, 0.5);
        let a = self.measure(first, depth - 1, error * 0.5)?;
        let b = self.measure(second, depth - 1, error * 0.5)?;
        let lower = a[0] + b[0];
        let upper = a[1] + b[1];
        if !upper.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        Ok([
            f64::from_bits(lower.to_bits().saturating_sub(1)),
            f64::from_bits(upper.to_bits() + 1),
        ])
    }

    /// `target` 包住從本段起點起算的弧長，包含前段累積的不確定性。
    /// 只交付沿曲線距離可限制在 `tolerance` 內的點。
    pub(super) fn locate(
        &mut self,
        controls: Cubic,
        target: [f64; 2],
        tolerance: f64,
    ) -> Result<Cut> {
        let [lower, upper] = target;
        if !(tolerance.is_finite()
            && tolerance > 0.
            && upper.is_finite()
            && 0. <= lower
            && lower <= upper)
        {
            return Err(Error::InvalidGeometry);
        }
        if upper - lower > tolerance * 0.5 {
            return Err(Error::Limit);
        }
        let (mut lo, mut hi) = (0., 1.);
        for _ in 0..32 {
            self.tick()?;
            let t = lo * 0.5 + hi * 0.5;
            let [prefix, _] = split_cubic(controls, t);
            let [a, b] = self.measure(prefix, 24, tolerance * 0.125)?;
            if b < lower - tolerance * 0.5 {
                lo = t;
            } else if a > upper + tolerance * 0.5 {
                hi = t;
            } else if b - lower <= tolerance && upper - a <= tolerance {
                let end = prefix[3];
                let previous = prefix[2];
                return Ok(Cut {
                    point: end,
                    tangent: [end[0] - previous[0], end[1] - previous[1]],
                });
            } else {
                return Err(Error::Limit);
            }
        }
        Err(Error::Limit)
    }
}

#[cfg(test)]
mod tests {
    use super::{ArcWork, AtomicBool, Error};
    use std::sync::atomic::Ordering;

    #[test]
    fn arc_cut_follows_quadratic_integral_and_asymmetric_collinear_curve() {
        let cancel = AtomicBool::new(false);
        let mut work = ArcWork {
            remaining: 65_536,
            cancel: &cancel,
        };
        let tolerance = 1. / 16_384.;
        let controls = [[0., 0.], [1., 1.], [2., 1.], [3., 0.]];
        let distance = 0.8;
        let p = work
            .locate(controls, [distance; 2], tolerance)
            .expect("可判定切點");
        // x=3t, y=3t(1-t)，以閉式積分反算候選點的 d。
        let u = 1. - 2. * p.point[0] / 3.;
        let primitive = |v: f64| v * v.hypot(1.) + v.asinh();
        let observed = 0.75 * (primitive(1.) - primitive(u));
        assert!((observed - distance).abs() <= tolerance);
        assert!((p.tangent[1] / p.tangent[0] - u).abs() < 1e-12);
        let controls = [[0., 0.], [0., 0.], [0., 0.], [8., 0.]];
        let p = work
            .locate(controls, [0.5; 2], tolerance)
            .expect("非均速曲線");
        assert!((p.point[0] - 0.5).abs() <= tolerance);
        assert!(p.point[1].abs() < f64::EPSILON);
    }

    #[test]
    fn cuts_report_ambiguous_interval_work_and_cancel() {
        let cancel = AtomicBool::new(false);
        let controls = [[0., 0.], [1., 1.], [2., 1.], [3., 0.]];
        let mut work = ArcWork {
            remaining: 1,
            cancel: &cancel,
        };
        assert!(matches!(
            work.locate(controls, [0.5, 0.6], 0.01),
            Err(Error::Limit)
        ));
        assert!(matches!(
            work.locate(controls, [0.5; 2], 0.01),
            Err(Error::Limit)
        ));
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            work.locate(controls, [0.5; 2], 0.01),
            Err(Error::Cancelled)
        ));
    }
}
