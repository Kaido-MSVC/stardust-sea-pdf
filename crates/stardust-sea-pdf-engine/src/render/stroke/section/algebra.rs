//! 截面聯集使用的區間向量、曲線多項式與畫布格界。
#![expect(
    clippy::many_single_char_names,
    reason = "沿用曲線多項式係數的數學記號"
)]
use crate::content::{Matrix, PathSegment};
use crate::render::interval::Interval as I;
use crate::{Error, Result};

pub(in crate::render::stroke) type Point = [f64; 2];
pub(in crate::render::stroke) type Vector = [I; 2];
pub(in crate::render::stroke) type Cubic = [Point; 4];
pub(in crate::render::stroke) const UNIT: I = I { lo: 0., hi: 1. };

pub(in crate::render::stroke) fn abs(a: I) -> f64 {
    a.lo.abs().max(a.hi.abs())
}

pub(in crate::render::stroke) fn dot(a: Vector, b: Vector) -> I {
    a[0].mul(b[0]).add(a[1].mul(b[1]))
}

#[expect(clippy::float_cmp, reason = "閉合點必須完全重合")]
pub(in crate::render::stroke) fn path(
    segments: &[PathSegment],
    map: Matrix,
    mut visit: impl FnMut(usize, &str, Cubic) -> Result<()>,
) -> Result<()> {
    let mut start = None;
    let mut current = None;
    for (i, segment) in segments.iter().enumerate() {
        match *segment {
            PathSegment::Move(p) => {
                start = Some(map.point(p)?);
                current = start;
            }
            PathSegment::Line(p) => {
                let a = current.ok_or(Error::InvalidGeometry)?;
                let b = map.point(p)?;
                visit(i, "L", [a, a, b, b])?;
                current = Some(b);
            }
            PathSegment::Cubic([b, c, end]) => {
                let a = current.ok_or(Error::InvalidGeometry)?;
                let end = map.point(end)?;
                visit(i, "C", [a, map.point(b)?, map.point(c)?, end])?;
                current = Some(end);
            }
            PathSegment::Close => {
                let a = current.ok_or(Error::InvalidGeometry)?;
                let b = start.ok_or(Error::InvalidGeometry)?;
                if a != b {
                    visit(i, "L", [a, a, b, b])?;
                }
                current = start;
            }
        }
    }
    Ok(())
}

pub(in crate::render::stroke) fn sub(a: Vector, b: Vector) -> Vector {
    std::array::from_fn(|i| a[i].sub(b[i]))
}

pub(in crate::render::stroke) fn add(a: Vector, b: Vector) -> Vector {
    std::array::from_fn(|i| a[i].add(b[i]))
}

pub(in crate::render::stroke) fn scale(a: Vector, s: f64) -> Vector {
    a.map(|x| x.mul(I::at(s)))
}

pub(in crate::render::stroke) fn mul(a: Vector, s: I) -> Vector {
    a.map(|x| x.mul(s))
}

#[derive(Clone, Copy)]
pub(in crate::render::stroke) struct Polynomial(pub(in crate::render::stroke) [Vector; 4]);

impl Polynomial {
    pub(in crate::render::stroke) fn from_points(points: Cubic, kind: &str) -> Self {
        let [a, b, c, d] = points.map(|p| p.map(I::at));
        if kind == "L" {
            return Self([a, sub(d, a), [I::ZERO; 2], [I::ZERO; 2]]);
        }
        let u = sub(b, a);
        let v = sub(c, b);
        let w = sub(d, c);
        Self([
            a,
            scale(u, 3.),
            scale(sub(v, u), 3.),
            sub(sub(w, v), sub(v, u)),
        ])
    }

    pub(in crate::render::stroke) fn evaluate(self, t: I, p: Vector) -> (Vector, Vector, Vector) {
        let [a, b, c, d] = self.0;
        let delta = sub(sub(p, a), mul(add(b, mul(add(c, mul(d, t)), t)), t));
        let speed = add(b, mul(add(scale(c, 2.), mul(scale(d, 3.), t)), t));
        (delta, speed, add(scale(c, 2.), mul(scale(d, 6.), t)))
    }
}

pub(in crate::render::stroke) fn cross(u: Vector, v: Vector) -> I {
    u[0].mul(v[1]).sub(u[1].mul(v[0]))
}

pub(in crate::render::stroke) fn hull(a: I, b: I) -> I {
    I {
        lo: a.lo.min(b.lo),
        hi: a.hi.max(b.hi),
    }
}

pub(in crate::render::stroke) fn coord(n: usize) -> Result<I> {
    Ok(I::integer(i128::try_from(n).map_err(|_| Error::Limit)?))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "僅轉換畫布內格界，尺寸至多 4096"
)]
pub(in crate::render::stroke) fn span(v: I, len: usize) -> std::ops::Range<usize> {
    let bound = |x: f64| (x.clamp(0., 4096.) as usize).min(len);
    bound(v.lo.floor())..bound(v.hi.ceil())
}
