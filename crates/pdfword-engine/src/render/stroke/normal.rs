//! 以三次曲線導數的 Bernstein 控制向量限制筆邊法向偏差。
use crate::render::coverage::Rational as Q;
use crate::render::interval::Interval;
use crate::{Error, Result};

type Point = [Q; 2];

fn difference(a: Point, b: Point) -> Result<Point> {
    Ok([a[0].sub(b[0])?, a[1].sub(b[1])?])
}

/// 導數位於其控制向量的凸錐。若各向量都朝弦前進，
/// max(abs(cross)/dot) 限制整個錐的 tan(theta)，也上界兩單位法向之差。
pub(super) fn within(controls: [[f64; 2]; 4], radius_bound: Q, allowance: Q) -> Result<bool> {
    if radius_bound.sign().is_lt() || !allowance.sign().is_gt() {
        return Err(Error::InvalidGeometry);
    }
    match within_exact(controls, radius_bound, allowance) {
        Err(Error::Limit) => Ok(within_bounds(controls, radius_bound, allowance)),
        result => result,
    }
}

#[expect(clippy::float_cmp, reason = "只有數值完全相同的控制點才可省略零導數")]
fn within_bounds(controls: [[f64; 2]; 4], radius_bound: Q, allowance: Q) -> bool {
    if controls
        .iter()
        .flatten()
        .any(|value| !value.is_finite() || value.abs() > 1e100)
    {
        return false;
    }
    let vector = |from: [f64; 2], to: [f64; 2]| {
        std::array::from_fn::<_, 2, _>(|i| Interval::at(to[i]).sub(Interval::at(from[i])))
    };
    let chord = vector(controls[0], controls[3]);
    let radius = Interval::rational(radius_bound);
    let tolerance = Interval::rational(allowance);
    for pair in controls.windows(2) {
        if pair[0] == pair[1] {
            continue;
        }
        let tangent = vector(pair[0], pair[1]);
        let forward = tangent[0].mul(chord[0]).add(tangent[1].mul(chord[1]));
        let side = chord[0].mul(tangent[1]).sub(chord[1].mul(tangent[0]));
        let magnitude = Interval::at(side.lo.abs().max(side.hi.abs()));
        if forward.lo <= 0. || magnitude.mul(radius).hi > forward.mul(tolerance).lo {
            return false;
        }
    }
    true
}

fn within_exact(controls: [[f64; 2]; 4], radius_bound: Q, allowance: Q) -> Result<bool> {
    let mut points = [[Q::ZERO; 2]; 4];
    for ([x, y], out) in controls.into_iter().zip(&mut points) {
        *out = [Q::from_f64(x)?, Q::from_f64(y)?];
    }
    let chord = difference(points[3], points[0])?;
    if chord == [Q::ZERO; 2] {
        return Ok(points.iter().all(|&p| p == points[0]));
    }
    for pair in points.windows(2) {
        let derivative = difference(pair[1], pair[0])?;
        if derivative == [Q::ZERO; 2] {
            continue;
        }
        let forward = derivative[0]
            .mul(chord[0])?
            .add(derivative[1].mul(chord[1])?)?;
        if !forward.sign().is_gt() {
            return Ok(false);
        }
        let side = chord[0]
            .mul(derivative[1])?
            .sub(chord[1].mul(derivative[0])?)?;
        let magnitude = if side.sign().is_lt() {
            Q::ZERO.sub(side)?
        } else {
            side
        };
        if magnitude
            .mul(radius_bound)?
            .compare(forward.mul(allowance)?)
            .is_gt()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{Error, Q, within, within_exact};

    #[test]
    fn wider_pen_requires_tighter_tangent_cone() {
        let curve = [[0., 0.], [1., 0.125], [2., 0.125], [3., 0.]];
        let tolerance = Q::new(1, 4).expect("解析上界");
        assert_eq!(within(curve, Q::ONE, tolerance), Ok(true));
        assert_eq!(
            within(curve, Q::new(4, 1).expect("寬筆"), tolerance),
            Ok(false)
        );
        let cusp = [[0., 0.], [1., 0.], [-1., 0.], [2., 0.]];
        assert_eq!(within(cusp, Q::ONE, tolerance), Ok(false));
        let straight = [[0., 0.], [0., 0.], [1., 0.], [2., 0.]];
        assert_eq!(within(straight, Q::ONE, tolerance), Ok(true));
    }

    #[test]
    fn tangent_test_uses_outward_bounds_when_products_exceed_i128() {
        let curve = [[0., 0.], [1., 0.0625], [2., 0.125], [3., 0.25]];
        let radius = Q::new((1i128 << 125) + 1, (1i128 << 125) + 7).expect("接近一的筆頭半徑");
        let tolerance = Q::new(1, 4).expect("誤差上界");
        assert_eq!(within_exact(curve, radius, tolerance), Err(Error::Limit));
        assert_eq!(within(curve, radius, tolerance), Ok(true));
        assert_eq!(
            within(curve, radius, Q::new(1, 256).expect("細誤差上界")),
            Ok(false)
        );
    }
}
