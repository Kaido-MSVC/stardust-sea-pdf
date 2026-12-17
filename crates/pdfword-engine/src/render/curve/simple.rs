//! 可證為單純閉合輪廓時，使用 Green 公式直接積分曲線。
use crate::buffers::{BufferPool, ManagedVec};
use crate::{Error, Result};
use std::rc::Rc;

use super::{I, Knot, Point, Rect, Shape, Work, alpha};

struct Segment {
    source: [Point; 4],
    hull: [Knot; 4],
}

impl Segment {
    fn new(source: [Point; 4]) -> Result<Self> {
        let [a, b, c, d] = source.map(Knot::new);
        Ok(Self {
            source,
            hull: [a?, b?, c?, d?],
        })
    }

    fn monotone(&self) -> bool {
        (0..2).any(|axis| {
            let cmp = self.source[0][axis].compare(self.source[3][axis]);
            !cmp.is_eq()
                && self
                    .source
                    .windows(2)
                    .all(|pair| pair[0][axis].compare(pair[1][axis]) != cmp.reverse())
        })
    }
}

fn separate(a: [Knot; 4], b: [Knot; 4], depth: u8, work: &mut Work<'_>) -> Result<bool> {
    work.pay(1)?;
    let first = Rect::hull(&a);
    let second = Rect::hull(&b);
    if (0..2).any(|i| first.hi[i] < second.lo[i] || second.hi[i] < first.lo[i]) {
        return Ok(true);
    }
    if depth == 0 {
        return Ok(false);
    }
    let span = |rect: Rect| (rect.hi[0] - rect.lo[0]).max(rect.hi[1] - rect.lo[1]);
    let (wide, thin) = if span(first) >= span(second) {
        (a, b)
    } else {
        (b, a)
    };
    let [left, right] = split(wide, Knot::mid);
    Ok(separate(left, thin, depth - 1, work)? && separate(right, thin, depth - 1, work)?)
}

fn split<T: Copy>([a, b, c, d]: [T; 4], mid: impl Fn(T, T) -> T) -> [[T; 4]; 2] {
    let ab = mid(a, b);
    let bc = mid(b, c);
    let cd = mid(c, d);
    let left = mid(ab, bc);
    let right = mid(bc, cd);
    let center = mid(left, right);
    [[a, ab, left, center], [center, right, cd, d]]
}

fn joined(a: &Segment, b: &Segment) -> bool {
    let joint = a.source[3];
    if b.source[0] != joint {
        return false;
    }
    // 共用端點使用同一個精確值。其餘控制點須落在穿過該端點
    // 的直線兩側，藉由凸包證明只在端點接觸。
    for [x, y] in [
        [1, 0],
        [0, 1],
        [1, 1],
        [1, -1],
        [-1, 0],
        [0, -1],
        [-1, -1],
        [-1, 1],
    ] {
        let project = |point: Knot| {
            let [a, b] = [x, y];
            let x = [point.lo[0] * a, point.hi[0] * a];
            let y = [point.lo[1] * b, point.hi[1] * b];
            [
                x[0].min(x[1]) + y[0].min(y[1]),
                x[0].max(x[1]) + y[0].max(y[1]),
            ]
        };
        let [lo, hi] = project(a.hull[3]);
        if a.source
            .iter()
            .zip(a.hull)
            .all(|(&p, k)| p == joint || project(k)[1] < lo)
            && b.source
                .iter()
                .zip(b.hull)
                .all(|(&p, k)| p == joint || project(k)[0] > hi)
        {
            return true;
        }
    }
    false
}

fn certify(segments: &[Segment], work: &mut Work<'_>) -> Result<bool> {
    if segments.len() < 3 || segments.iter().any(|segment| !segment.monotone()) {
        return Ok(false);
    }
    for (i, a) in segments.iter().enumerate() {
        for (j, b) in segments.iter().enumerate().skip(i + 1) {
            work.pay(1)?;
            let valid = if j == i + 1 {
                joined(a, b)
            } else if i == 0 && j == segments.len() - 1 {
                joined(b, a)
            } else {
                separate(a.hull, b.hull, 8, work)?
            };
            if !valid {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn clip_contains(shapes: &[Shape<'_>], paint: &[Point]) -> bool {
    if shapes.len() == 1 {
        return true;
    }
    let [shape] = &shapes[1..] else { return false };
    let [rectangle] = shape.layer.contours else {
        return false;
    };
    let &[a, b, c, d] = *rectangle else {
        return false;
    };
    if !shape.curves.is_empty() || a[1] != b[1] || b[0] != c[0] || c[1] != d[1] || d[0] != a[0] {
        return false;
    }
    (0..2).all(|i| {
        let (lo, hi) = if a[i].compare(c[i]).is_lt() {
            (a[i], c[i])
        } else {
            (c[i], a[i])
        };
        !lo.compare(hi).is_eq()
            && paint
                .iter()
                .chain(shapes[0].curves.iter().flat_map(|c| &c.inner))
                .all(|point| !point[i].compare(lo).is_lt() && !point[i].compare(hi).is_gt())
    })
}

type Control = [I; 2];

fn integral(points: [Control; 4]) -> I {
    // ∫ x(t) y'(t) dt。由兩種 Bernstein 基底的乘積積分展開。
    let choose_three = [1, 3, 3, 1];
    let choose_two = [1, 2, 1];
    let choose_five = [1, 5, 10, 10, 5, 1];
    let mut value = I::ZERO;
    for (i, [x, _]) in points.into_iter().enumerate() {
        for (j, pair) in points.windows(2).enumerate() {
            let weight = I::integer(choose_three[i] * choose_two[j])
                .div_positive(I::integer(2 * choose_five[i + j]));
            value = value.add(x.mul(pair[1][1].sub(pair[0][1])).mul(weight));
        }
    }
    value
}

fn integrate(points: [Control; 4], depth: u8, work: &mut Work<'_>) -> Result<I> {
    work.pay(1)?;
    let [x, y] = [0, 1].map(|i| {
        points.iter().fold(
            I {
                lo: f64::INFINITY,
                hi: f64::NEG_INFINITY,
            },
            |hull, p| I {
                lo: hull.lo.min(p[i].lo),
                hi: hull.hi.max(p[i].hi),
            },
        )
    });
    if x.hi <= 0. || y.hi <= 0. || y.lo >= 1. {
        return Ok(I::ZERO);
    }
    if y.lo >= 0. && y.hi <= 1. {
        if x.lo >= 1. {
            return Ok(points[3][1].sub(points[0][1]));
        }
        if x.lo >= 0. && x.hi <= 1. {
            return Ok(integral(points));
        }
    }
    if depth == 0 {
        // 每個不確定子段的 |∫ clamp(x)dy| 不大於控制折線的 y 總變差。
        let upper = points
            .windows(2)
            .fold(I::ZERO, |bound, pair| {
                let delta = pair[1][1].sub(pair[0][1]);
                bound.add(I::at(delta.lo.abs().max(delta.hi.abs())))
            })
            .mul(I::at(x.hi.clamp(0., 1.)))
            .hi;
        return Ok(I {
            lo: -upper,
            hi: upper,
        });
    }
    let [left, right] = split(points, |a, b| {
        std::array::from_fn(|i| a[i].add(b[i]).mul(I::at(0.5)))
    });
    Ok(integrate(left, depth - 1, work)?.add(integrate(right, depth - 1, work)?))
}

pub(super) fn render(
    shapes: &[Shape<'_>],
    bounds: Rect,
    width: usize,
    output: &mut [u8],
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<bool> {
    let [paint] = shapes[0].layer.contours else {
        return Ok(false);
    };
    // 限制這項證明的配對成本。其他輪廓一律走一般活動邊路徑。
    if paint.len() < 3 || paint.len() > 64 || !clip_contains(shapes, paint) {
        return Ok(false);
    }
    let mut segments = ManagedVec::new(pool);
    segments.reserve_total(paint.len())?;
    let mut curves = shapes[0].curves.iter().peekable();
    for (i, (&a, &b)) in paint.iter().zip(paint.iter().cycle().skip(1)).enumerate() {
        work.pay(1)?;
        let inner = if curves.peek().is_some_and(|c| c.end == i + 1) {
            curves.next().ok_or(Error::InvalidGeometry)?.inner
        } else if a == b {
            continue;
        } else {
            [a, b]
        };
        segments.push(Segment::new([a, inner[0], inner[1], b])?)?;
    }
    if curves.next().is_some() || !certify(&segments, work)? {
        return Ok(false);
    }
    for y in bounds.pixels(1) {
        for x in bounds.pixels(0) {
            let origin = [x, y].map(|n| I::integer(i128::try_from(n).unwrap_or(i128::MAX)));
            let mut byte = None;
            for depth in [9, 15, 21, 27, 32] {
                let mut value = I::ZERO;
                for segment in segments.iter() {
                    if segment.source.iter().all(|p| p[1] == segment.source[0][1]) {
                        continue;
                    }
                    let points = segment
                        .source
                        .map(|p| std::array::from_fn(|i| I::rational(p[i]).sub(origin[i])));
                    value = value.add(integrate(points, depth, work)?);
                }
                // 單純閉合輪廓的繞數只會是 0 與方向相同的 ±1。
                let area = I {
                    lo: if value.lo <= 0. && value.hi >= 0. {
                        0.
                    } else {
                        value.lo.abs().min(value.hi.abs())
                    },
                    hi: value.lo.abs().max(value.hi.abs()),
                };
                byte = alpha(area, 0.)?;
                if byte.is_some() {
                    break;
                }
            }
            let Some(byte) = byte else { return Ok(false) };
            output[y * width + x] = byte;
        }
    }
    Ok(true)
}
