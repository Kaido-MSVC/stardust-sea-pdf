//! 以三次曲線導數的 Bernstein 控制向量限制筆邊法向偏差。
use crate::render::coverage::Rational as Q;
use crate::{Error, Result};

type Point = [Q; 2];

fn difference(a: Point, b: Point) -> Result<Point> {
    Ok([a[0].sub(b[0])?, a[1].sub(b[1])?])
}

/// 導數位於其控制向量的凸錐。若各向量都朝弦前進，
/// max(abs(cross)/dot) 限制整個錐的 tan(theta)，也上界兩單位法向之差。
pub(super) fn within(controls: [[f64; 2]; 4], radius_bound: Q, allowance: Q) -> Result<bool> {
    let mut points = [[Q::ZERO; 2]; 4];
    for ([x, y], out) in controls.into_iter().zip(&mut points) {
        *out = [Q::from_f64(x)?, Q::from_f64(y)?];
    }
    if radius_bound.sign().is_lt() || !allowance.sign().is_gt() {
        return Err(Error::InvalidGeometry);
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
    use super::{Q, within};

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
}
