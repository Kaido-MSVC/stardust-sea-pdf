//! 可證為單純閉合輪廓時，使用 Green 公式直接積分曲線。
use crate::buffers::{BufferPool, ManagedVec};
use crate::{Error, Result};
use std::rc::Rc;

use super::{FillRule, I, Knot, Point, Rect, Shape, Work, alpha};

struct Segment {
    ring: usize,
    paired: bool,
    source: [Point; 4],
    hull: [Knot; 4],
}

impl Segment {
    fn new(ring: usize, source: [Point; 4]) -> Result<Self> {
        // 僅用於凸包分離，不參與活動邊交點乘法。軸限仍為 ±8192。
        let [a, b, c, d] = source.map(|p| {
            let [x, y] = [p[0].grid(42)?, p[1].grid(42)?];
            if x.into_iter().chain(y).any(|v| v.unsigned_abs() > 1 << 55) {
                return Err(Error::Limit);
            }
            Ok(Knot {
                lo: [x[0], y[0]],
                hi: [x[1], y[1]],
            })
        });
        Ok(Self {
            ring,
            paired: false,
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
        [3, 1],
        [3, -1],
        [-3, 1],
        [-3, -1],
        [1, 3],
        [1, -3],
        [-1, 3],
        [-1, -3],
        [12, 1],
        [12, -1],
        [-12, 1],
        [-12, -1],
        [1, 12],
        [1, -12],
        [-1, 12],
        [-1, -12],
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

struct Ring {
    first: usize,
    last: usize,
    sign: i32,
    bounds: Rect,
}

fn certify(
    segments: &mut [Segment],
    rings: &mut [Ring],

    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<bool> {
    let mut order = ManagedVec::new(pool);
    order.reserve_total(segments.len())?;
    for (i, segment) in segments.iter().enumerate() {
        work.pay(1)?;
        if !segment.monotone() {
            return Ok(false);
        }
        let r = Rect::hull(&segment.hull);
        order.push((r.lo[0], i, r.hi[0]))?;
    }
    super::sort_charged(&mut order, |item| item, work)?;
    for (k, &(_, index, right)) in order.iter().enumerate() {
        for &(left, other, _) in &order[k + 1..] {
            work.pay(1)?;
            if left > right {
                break;
            }
            let (i, j) = (index.min(other), index.max(other));
            let (a, b) = (&segments[i], &segments[j]);
            // 反向完全相同的曲段在繞數中相消，但仍保留每個閉合
            // 輪廓供其他曲段查詢內外關係。
            if a.ring != b.ring {
                if !a.paired && !b.paired && a.source.iter().eq(b.source.iter().rev()) {
                    segments[i].paired = true;
                    segments[j].paired = true;
                }
                continue;
            }
            let ring = &rings[a.ring];
            let valid = if j == i + 1 {
                joined(a, b)
            } else if i == ring.first && j == ring.last {
                joined(b, a)
            } else {
                separate(a.hull, b.hull, 16, work)?
            };
            if !valid {
                return Ok(false);
            }
        }
    }

    for ring in rings {
        let mut area = I::ZERO;
        for seg in &segments[ring.first..=ring.last] {
            work.pay(1)?;
            let r = Rect::hull(&seg.hull);
            for i in 0..2 {
                ring.bounds.lo[i] = ring.bounds.lo[i].min(r.lo[i]);
                ring.bounds.hi[i] = ring.bounds.hi[i].max(r.hi[i]);
            }
            area = area.add(integral(seg.source.map(|p| p.map(I::rational))));
        }
        ring.sign = if area.lo > 0. {
            1
        } else if area.hi < 0. {
            -1
        } else {
            return Ok(false);
        };
    }
    Ok(true)
}

#[derive(Clone, Copy)]
struct Piece {
    points: [Control; 4],
    weight: Option<i32>,
}
struct Boundary<'a> {
    sign: i32,
    rule: FillRule,
    candidates: &'a mut ManagedVec<[Knot; 4]>,
    pool: &'a Rc<BufferPool>,
    limit: usize,
}
#[derive(Clone, Copy)]
struct Branch {
    points: [Control; 4],
    start: usize,
    winding: i32,
}

impl Boundary<'_> {
    /// 加入分支對填色的貢獻。整段權重一致時回傳該權重，由上一層合併。
    fn emit(
        &mut self,
        branch: Branch,
        hull: [Knot; 4],
        depth: u8,
        pieces: &mut ManagedVec<Piece>,
        work: &mut Work<'_>,
    ) -> Result<Option<i32>> {
        work.pay(1)?;

        let Branch {
            points,
            start,
            winding,
        } = branch;
        let r = Rect::hull(&hull);
        let base = self.candidates.len();
        let mut outside = winding;
        let mut variable = 0;
        let mut certain = true;
        // 每層只保留仍可能接觸或改變射線穿越數的片段。
        // 格位弦的共用端點一致，右側往返穿越可直接相消。
        for index in start..base {
            work.pay(1)?;
            let c = self.candidates[index];
            let b = Rect::hull(&c);
            if b.hi[0] < r.lo[0] || b.hi[1] < r.lo[1] || b.lo[1] > r.hi[1] {
                continue;
            }
            if b.lo[0] > r.hi[0] {
                let begin = c[0].lo[1];
                let end = c[3].lo[1];
                let delta = i32::from(end > hull[0].lo[1]) - i32::from(begin > hull[0].lo[1]);
                if [begin, end].iter().all(|&y| y <= r.lo[1] || y > r.hi[1]) {
                    outside += delta;
                } else {
                    variable += delta;
                    if self.candidates.len() >= self.limit {
                        return Err(Error::Limit);
                    }
                    super::push_charged(self.candidates, c, self.pool, &mut work.left)?;
                }
            } else {
                certain = false;
                let span = |r: Rect| (r.hi[0] - r.lo[0]).max(r.hi[1] - r.lo[1]);
                if self.candidates.len() >= self.limit {
                    return Err(Error::Limit);
                }
                if span(b) < span(r) / 2 {
                    super::push_charged(self.candidates, c, self.pool, &mut work.left)?;
                    continue;
                }
                if self.candidates.len() + 2 > self.limit {
                    return Err(Error::Limit);
                }
                for half in split(c, Knot::mid) {
                    super::push_charged(self.candidates, half, self.pool, &mut work.left)?;
                }
            }
        }
        // 格位 2⁻⁴²。高度不超過 2⁻²⁷ 時改以總變差包住，
        // 不論是否繼續細分，都必須通過像素區間同階檢查。
        if !certain && depth > 0 && r.hi[1] - r.lo[1] > 1 << 15 {
            let halves = split(hull, Knot::mid);
            let children = split(points, |a, b| {
                std::array::from_fn(|i| a[i].add(b[i]).mul(I::at(0.5)))
            });
            let first = pieces.len();
            let mut uniform = [None; 2];
            for ((points, hull), weight) in children.into_iter().zip(halves).zip(&mut uniform) {
                *weight = self.emit(
                    Branch {
                        points,
                        start: base,
                        winding: outside,
                    },
                    hull,
                    depth - 1,
                    pieces,
                    work,
                )?;
            }
            self.candidates.truncate(base);
            return merge(pieces, first, points, uniform);
        }
        self.candidates.truncate(base);
        outside += variable;
        let filled = |n: i32| {
            i32::from(match self.rule {
                FillRule::NonZero => n != 0,
                FillRule::EvenOdd => n % 2 != 0,
            })
        };
        let weight = certain.then(|| self.sign * (filled(outside + self.sign) - filled(outside)));
        if weight != Some(0) {
            if pieces.len() >= self.limit {
                return Err(Error::Limit);
            }
            super::push_charged(pieces, Piece { points, weight }, self.pool, &mut work.left)?;
        }
        Ok(weight)
    }
}

/// 兩半的權重相同時，切分只反映候選較多，以未切分的曲段代替。
fn merge(
    pieces: &mut ManagedVec<Piece>,
    first: usize,
    points: [Control; 4],
    halves: [Option<i32>; 2],
) -> Result<Option<i32>> {
    let [weight, other] = halves;
    if weight.is_none() || weight != other {
        return Ok(None);
    }
    if pieces.len() > first {
        pieces.truncate(first);
        pieces.push(Piece { points, weight })?;
    }
    Ok(weight)
}

type Window = [[super::Q; 2]; 2];
fn window(shapes: &[Shape<'_>], limits: super::Settings) -> Result<Option<Window>> {
    let mut result = [
        [super::Q::ZERO, super::Q::from_usize(limits.width)?],
        [super::Q::ZERO, super::Q::from_usize(limits.height)?],
    ];
    for shape in &shapes[1..] {
        let [rectangle] = shape.layer.contours else {
            return Ok(None);
        };
        let &[a, b, c, d] = *rectangle else {
            return Ok(None);
        };
        if !shape.curves.is_empty() || a[1] != b[1] || b[0] != c[0] || c[1] != d[1] || d[0] != a[0]
        {
            return Ok(None);
        }
        for i in 0..2 {
            let (lo, hi) = if a[i].compare(c[i]).is_lt() {
                (a[i], c[i])
            } else {
                (c[i], a[i])
            };
            if lo.compare(result[i][0]).is_gt() {
                result[i][0] = lo;
            }
            if hi.compare(result[i][1]).is_lt() {
                result[i][1] = hi;
            }
        }
    }
    Ok(Some(result))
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

fn variation(points: [Control; 4]) -> I {
    let upper = points
        .windows(2)
        .fold(I::ZERO, |bound, pair| {
            let delta = pair[1][1].sub(pair[0][1]);
            bound.add(I::at(delta.lo.abs().max(delta.hi.abs())))
        })
        .hi;
    I {
        lo: -upper,
        hi: upper,
    }
}

fn integrate(points: [Control; 4], extent: Control, depth: u8, work: &mut Work<'_>) -> Result<I> {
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
    if x.hi <= 0. || y.hi <= 0. || y.lo >= extent[1].hi {
        return Ok(I::ZERO);
    }
    // 靠近右界時先積分常數項，剩餘部分仍以總變差取界。
    let gap = extent[0].sub(x).hi.max(0.);
    if gap < 1e-12 {
        let clamp = |v: I| I {
            lo: v.lo.clamp(0., extent[1].lo),
            hi: v.hi.clamp(0., extent[1].hi),
        };
        let delta = clamp(points[3][1]).sub(clamp(points[0][1]));
        return Ok(delta.mul(extent[0]).add(variation(points).mul(I::at(gap))));
    }
    if y.lo >= 0. && y.hi <= extent[1].lo && x.lo >= 0. && x.hi <= extent[0].lo {
        return Ok(integral(points));
    }
    if depth == 0 || x.hi < 1e-12 || y.hi - y.lo < 1e-13 {
        return Ok(variation(points).mul(I::at(x.hi.clamp(0., 1.))));
    }
    let [left, right] = split(points, |a, b| {
        std::array::from_fn(|i| a[i].add(b[i]).mul(I::at(0.5)))
    });
    Ok(integrate(left, extent, depth - 1, work)?.add(integrate(right, extent, depth - 1, work)?))
}

pub(super) fn render(
    shapes: &[Shape<'_>],
    bounds: Rect,
    limits: super::Settings,
    output: &mut super::Surface,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<bool> {
    let contours = shapes[0].layer.contours;
    let Some(clip) = window(shapes, limits)? else {
        return Ok(false);
    };
    if contours.is_empty() {
        return Ok(false);
    }
    let mut rings = ManagedVec::new(pool);
    rings.reserve_total(contours.len())?;
    let mut segments = ManagedVec::new(pool);
    segments.reserve_total(contours.iter().map(|c| c.len()).sum())?;
    let mut curves = shapes[0].curves.iter().peekable();
    let mut offset = 0;
    for paint in contours {
        let id = rings.len();
        let first = segments.len();
        for (i, (&a, &b)) in paint.iter().zip(paint.iter().cycle().skip(1)).enumerate() {
            work.pay(1)?;
            let inner =
                if i + 1 < paint.len() && curves.peek().is_some_and(|c| c.end == offset + i + 1) {
                    curves.next().ok_or(Error::InvalidGeometry)?.inner
                } else if a == b {
                    continue;
                } else {
                    [a, b]
                };
            segments.push(Segment::new(id, [a, inner[0], inner[1], b])?)?;
        }
        if segments.len() == first {
            offset += paint.len();
            continue;
        }
        if segments.len() - first < 3 {
            return Ok(false);
        }
        rings.push(Ring {
            first,
            last: segments.len() - 1,
            sign: 0,
            bounds: Rect::hull(&[]),
        })?;
        offset += paint.len();
    }
    if curves.next().is_some() || !certify(&mut segments, &mut rings, pool, work)? {
        return Ok(false);
    }

    let mut pieces = ManagedVec::new(pool);
    let mut candidates = ManagedVec::new(pool);
    candidates.reserve_total(segments.len())?;
    for seg in segments.iter() {
        if seg.paired {
            continue;
        }
        candidates.truncate(0);
        let r = Rect::hull(&seg.hull);
        let relevant = |b: Rect| b.hi[0] >= r.lo[0] && b.lo[1] <= r.hi[1] && b.hi[1] >= r.lo[1];
        for (id, ring) in rings.iter().enumerate() {
            work.pay(1)?;
            if id == seg.ring || !relevant(ring.bounds) || ring.bounds.lo[0] > r.hi[0] {
                continue;
            }
            for other in &segments[ring.first..=ring.last] {
                work.pay(1)?;
                if relevant(Rect::hull(&other.hull)) {
                    candidates.push(other.hull)?;
                }
            }
        }
        Boundary {
            sign: rings[seg.ring].sign,
            rule: shapes[0].layer.rule,
            candidates: &mut candidates,
            pool,
            limit: limits.edges,
        }
        .emit(
            Branch {
                points: seg.source.map(|p| p.map(I::rational)),
                start: 0,
                winding: 0,
            },
            seg.hull,
            super::DEPTH,
            &mut pieces,
            work,
        )?;
    }

    if output.indexed {
        #[cfg(test)]
        if std::env::var_os("P3_OFFSET_DIR").is_some() {
            print!("pieces={} before_area={} ", pieces.len(), work.left);
        }
        return indexed::paint(&pieces, bounds, (clip, limits.slack), output, pool, work);
    }
    paint(&pieces, bounds, (clip, limits.slack), output, work)
}

fn paint(
    pieces: &[Piece],
    bounds: Rect,
    (clip, slack): (Window, f64),
    output: &mut super::Surface,
    work: &mut Work<'_>,
) -> Result<bool> {
    for y in bounds.pixels(1) {
        for x in bounds.pixels(0) {
            work.pay(1)?;
            let mut origin = [I::ZERO; 2];
            let mut extent = [I::ZERO; 2];
            for (axis, n) in [x, y].into_iter().enumerate() {
                let a = super::Q::from_usize(n)?;
                let b = super::Q::from_usize(n + 1)?;
                let [lo, hi] = clip[axis];
                let left = if lo.compare(a).is_gt() { lo } else { a };
                let right = if hi.compare(b).is_lt() { hi } else { b };
                if left.compare(right).is_lt() {
                    origin[axis] = I::rational(left);
                    extent[axis] = if left == a && right == b {
                        I::at(1.)
                    } else {
                        I::rational(right).sub(origin[axis]).unit()
                    };
                }
            }
            if extent.iter().any(|i| i.hi == 0.) {
                output.put(x, y, 0)?;
                continue;
            }
            let mut byte = None;
            // 反射或交換積分軸時修正方向。水平與垂直段均須保留。
            for (depth, reverse, swap) in [
                (17, false, false),
                (32, false, false),
                (32, true, false),
                (32, false, true),
                (32, true, true),
            ] {
                let mut extent = extent;
                if swap {
                    extent.swap(0, 1);
                }
                let mut value = I::ZERO;

                for piece in pieces {
                    let mut points = piece
                        .points
                        .map(|p| std::array::from_fn(|i| p[i].sub(origin[i])));
                    if swap {
                        for p in &mut points {
                            p.swap(0, 1);
                        }
                    }
                    if reverse {
                        for p in &mut points {
                            p[0] = extent[0].sub(p[0]);
                        }
                    }
                    let contribution = if let Some(weight) = piece.weight {
                        integrate(points, extent, depth, work)?.mul(I::at(f64::from(
                            if reverse == swap { weight } else { -weight },
                        )))
                    } else {
                        // 交會未分離時，局部填色權重的絕對值最多為一。
                        work.pay(1)?;
                        if points.iter().all(|p| p[1].hi <= 0.)
                            || points.iter().all(|p| p[1].lo >= extent[1].hi)
                            || points.iter().all(|p| p[0].hi <= 0.)
                        {
                            I::ZERO
                        } else {
                            let cap = points
                                .iter()
                                .map(|p| p[0].hi)
                                .fold(0., f64::max)
                                .min(extent[0].hi);
                            variation(points).mul(I::at(cap))
                        }
                    };
                    value = value.add(contribution);
                }
                let value = value.unit();
                if output.indexed && value.hi - value.lo > 1. / 4096. {
                    continue;
                }
                byte = alpha(value, slack, [x, y], work)?;
                if byte.is_some() {
                    break;
                }
            }
            let Some(byte) = byte else {
                return Ok(false);
            };
            output.put(x, y, byte)?;
        }
    }
    Ok(true)
}

pub(in crate::render) mod indexed;
