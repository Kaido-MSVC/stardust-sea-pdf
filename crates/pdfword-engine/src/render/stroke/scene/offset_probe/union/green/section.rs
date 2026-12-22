//! ADR-014。只有測試可用的法向截面診斷。每片按 Jacobian 定向後才求聯集。
#![expect(
    clippy::many_single_char_names,
    reason = "沿用參數曲線與區間運算的數學記號"
)]
use super::super::{Cubic, path, scale};
use super::{
    AtomicBool, BufferPool, Error, I, ManagedVec, Matrix, Polynomial, Rc, Result, Text, UNIT,
    Vector, abs, add, coord, cross, dot, hull, mul, quantize, span, sub, up,
};
use crate::content::PathSegment;
use crate::render::{clip::Mask, scan::Run};
use std::time::{Duration, Instant};

mod affine;
use affine::{Affine, linear, transform};
mod sweep;
const CAP: usize = 800_000_000;
const MAX_EDGES: usize = 1_500_000;
#[cfg(test)]
const ID: Matrix = Matrix([1., 0., 0., 1., 0., 0.]);
const BUILD: usize = 0;
const REFINE: usize = 1;
const SORT: usize = 2;
const CUT: usize = 3;
const UNION: usize = 4;
const AREA: usize = 5;
const OUTPUT: usize = 6;

#[derive(Default)]
struct Ledger {
    lines: usize,
    max_lines: usize,
    largest_path: usize,
    paths: usize,
    start_line: usize,
    moved: usize,
    sort_us: u128,
    build_us: u128,
    scan_us: u128,
}

impl Ledger {
    fn close_path(&mut self) {
        self.paths += 1;
        self.largest_path = self.largest_path.max(self.lines - self.start_line);
        self.start_line = self.lines;
    }
}

struct Meter<'a> {
    ledger: Ledger,
    start: Instant,
    cancel: &'a AtomicBool,
    left: usize,
    counts: [usize; 7],
}
impl<'a> Meter<'a> {
    fn new(cancel: &'a AtomicBool) -> Self {
        Self {
            ledger: Ledger::default(),
            start: Instant::now(),
            cancel,
            left: CAP,
            counts: [0; 7],
        }
    }
    fn pay(&mut self, k: usize, n: usize) -> Result<()> {
        crate::syntax::object::cancelled(self.cancel)?;
        let left = self.left.checked_sub(n).ok_or(Error::Limit)?;
        if self.left / 256 != left / 256 && self.start.elapsed() >= Duration::from_secs(90) {
            return Err(Error::Limit);
        }
        self.left = left;
        self.counts[k] += n;
        Ok(())
    }
    fn push<T: Copy>(
        &mut self,
        k: usize,
        items: &mut ManagedVec<T>,
        item: T,
        pool: &Rc<BufferPool>,
    ) -> Result<()> {
        self.pay(
            k,
            1 + if items.len() == items.capacity() {
                items.len()
            } else {
                0
            },
        )?;
        crate::render::storage::push(items, item, pool)
    }
}

#[derive(Clone, Copy)]
struct Edge {
    start: [f64; 2],
    end: [f64; 2],
    weight: i32,
}

#[derive(Clone, Copy)]
struct Source {
    poly: Polynomial,
    // B'=lambda D，先剝除端點零因子。
    direction: Option<([Vector; 2], bool)>,
}
impl Source {
    #[expect(clippy::float_cmp, reason = "只剝除完全相同控制點產生的零因子")]
    fn from(points: Cubic, kind: &str) -> Option<Self> {
        if points.iter().all(|p| *p == points[0]) {
            return None;
        }
        let [a, b, c, end] = points.map(|p| p.map(I::at));
        let direction = if kind == "C" && points[2] == points[3] && points[0] != points[1] {
            let u = scale(sub(b, a), 3.);
            Some(([u, sub(scale(sub(c, b), 6.), u)], false))
        } else if kind == "C" && points[0] == points[1] {
            if points[2] == points[3] {
                return Some(Self {
                    poly: Polynomial::from_points(points, "L"),
                    direction: None,
                });
            }
            let u = scale(sub(c, b), 6.);
            Some(([u, sub(scale(sub(end, c), 3.), u)], true))
        } else {
            None
        };

        Some(Self {
            poly: Polynomial::from_points(points, kind),
            direction,
        })
    }
    fn frame(self, t: I) -> Option<Frame> {
        let (neg, v, a) = self.poly.evaluate(t, [I::ZERO; 2]);
        let (d, acc, l) = if let Some(([u, w], start)) = self.direction {
            (add(u, mul(w, t)), w, if start { t } else { I::ONE.sub(t) })
        } else {
            (v, a, I::ONE)
        };
        let sq = dot(d, d);
        if sq.lo < 1e-24 || sq.hi > 1e30 {
            return None;
        }
        let speed = I {
            lo: -up(-sq.lo.sqrt()),
            hi: up(sq.hi.sqrt()),
        };
        let normal = mul([I::ZERO.sub(d[1]), d[0]], I::ONE.div_positive(speed));
        Some(Frame {
            p: sub([I::ZERO; 2], neg),
            d,
            l,
            n: normal,
            k: cross(d, acc).div_positive(sq.mul(speed)),
            speed,
        })
    }
}
#[derive(Clone, Copy)]
struct Frame {
    p: Vector,
    d: Vector,
    l: I,
    n: Vector,
    k: I,
    speed: I,
}
impl Frame {
    fn point(self, s: f64) -> Vector {
        add(self.p, mul(self.n, I::at(s)))
    }
    fn jac(self, s: I) -> I {
        self.l.sub(self.k.mul(s))
    }
}
fn center(i: I) -> f64 {
    i.lo + (i.hi - i.lo) * 0.5
}
fn extent(v: Vector) -> f64 {
    abs(v[0]).max(abs(v[1]))
}
fn width(i: I) -> f64 {
    if i.lo.to_bits() == i.hi.to_bits() {
        return 0.;
    }
    I::at(i.hi).sub(I::at(i.lo)).hi
}

struct Grid {
    lo: [usize; 2],
    hi: [usize; 2],
    area: ManagedVec<I>,
    err: ManagedVec<f64>,
    bytes: ManagedVec<u8>,
    pending: ManagedVec<bool>,
}
impl Grid {
    fn width(&self) -> usize {
        self.hi[0] - self.lo[0]
    }
    fn id(&self, x: usize, y: usize) -> usize {
        (y - self.lo[1]) * self.width() + x - self.lo[0]
    }
    fn new(
        pool: &Rc<BufferPool>,
        meter: &mut Meter<'_>,
        lo: [usize; 2],
        hi: [usize; 2],
    ) -> Result<Self> {
        if (0..2).any(|k| hi[k] <= lo[k] || hi[k] > 4096) {
            return Err(Error::Unsupported);
        }
        let size = (hi[0] - lo[0])
            .checked_mul(hi[1] - lo[1])
            .ok_or(Error::Limit)?;
        if size > 1_000_000 {
            return Err(Error::Limit);
        }
        meter.pay(BUILD, size * 4)?;
        let mut g = Self {
            lo,
            hi,
            area: ManagedVec::new(pool),
            err: ManagedVec::new(pool),
            bytes: ManagedVec::new(pool),
            pending: ManagedVec::new(pool),
        };
        g.area.resize(size, I::ZERO)?;
        g.err.resize(size, 0.)?;
        g.bytes.resize(size, 0)?;
        g.pending.resize(size, true)?;
        Ok(g)
    }
}

struct Trial<'a> {
    meter: Meter<'a>,
    pool: &'a Rc<BufferPool>,
    map: Affine,
    r: f64,
    det: I,
    edges: ManagedVec<Edge>,
    grid: Grid,
    tol: f64,
    max_edges: usize,
    folds: usize,
    passes: usize,
}
impl Trial<'_> {
    fn charge(&mut self, bounds: Vector, amount: f64) -> Result<()> {
        if !amount.is_finite()
            || bounds
                .iter()
                .any(|i| !i.lo.is_finite() || !i.hi.is_finite())
        {
            return Err(Error::InvalidGeometry);
        }
        let [xs, ys] = [0, 1].map(|k| span(bounds[k], self.grid.hi[k]));
        for y in ys.start.max(self.grid.lo[1])..ys.end {
            self.meter.pay(REFINE, 1 + xs.len())?;
            for x in xs.start.max(self.grid.lo[0])..xs.end {
                let i = self.grid.id(x, y);
                self.grid.err[i] = up(self.grid.err[i] + amount);
            }
        }
        Ok(())
    }

    // 真邊界到弦的掃掠面積由導數外積取界。端點取中值誤差另計。
    fn line(
        &mut self,
        a: Vector,
        b: Vector,
        weight: i32,
        deviation: f64,
        error: f64,
    ) -> Result<()> {
        self.meter.pay(BUILD, 1)?;
        self.meter.ledger.lines += 1;
        let mut start = a.map(center);
        let mut end = b.map(center);
        let delta = extent(sub(b, a));
        let epsilon = a.into_iter().chain(b).map(width).fold(0., f64::max);
        let pad = up(deviation + epsilon);
        if !pad.is_finite() || pad > 1.07e-5 {
            return Err(Error::Unsupported);
        }
        let bounds = std::array::from_fn(|i| hull(a[i], b[i]).add(I { lo: -pad, hi: pad }));
        let rounding = I::at(epsilon)
            .mul(I::at(2.))
            .mul(I::at(delta).add(I::at(epsilon).mul(I::at(2.))));
        self.charge(bounds, I::at(error).add(rounding).hi)?;
        let mut w = weight;
        if start[1] > end[1] {
            std::mem::swap(&mut start, &mut end);
            w = -w;
        }
        if start[1] < end[1] {
            if self.edges.len() >= MAX_EDGES {
                return Err(Error::Limit);
            }
            if self.edges.len() == self.edges.capacity() {
                self.meter.ledger.moved += self.edges.len();
            }
            self.meter.push(
                BUILD,
                &mut self.edges,
                Edge {
                    start,
                    end,
                    weight: w,
                },
                self.pool,
            )?;
        }
        Ok(())
    }
}

fn fold_error(f: Frame, qs: [I; 2], h: I, det: I) -> f64 {
    let mut wrong = 0.;
    for bound in qs {
        if width(bound) > 0. {
            wrong = up(wrong
                + h.mul(f.speed)
                    .mul(I::at(abs(f.jac(bound))))
                    .mul(I::at(width(bound)))
                    .mul(det)
                    .hi);
        }
    }
    wrong
}

fn cuts(f: Frame, r: f64) -> [I; 2] {
    [-1., 1.].map(|sign| {
        let k = f.k.mul(I::at(sign));
        if k.hi <= 0. || f.l.lo >= I::at(r).mul(k).hi {
            return I::at(r * sign);
        }
        if k.hi < 1e-100 {
            return if sign > 0. {
                I { lo: 0., hi: r }
            } else {
                I { lo: -r, hi: 0. }
            };
        }
        let lo = I::at(f.l.lo.max(0.))
            .div_positive(I::at(k.hi))
            .lo
            .clamp(0., r);
        let hi = if k.lo < 1e-100 {
            r
        } else {
            f.l.div_positive(I::at(k.lo)).hi.clamp(0., r)
        };
        if sign > 0. {
            I { lo, hi }
        } else {
            I { lo: -hi, hi: -lo }
        }
    })
}
fn rails(r: f64, q: [f64; 2]) -> [(f64, i32); 4] {
    [(-r, -1), (q[0], 2), (q[1], -2), (r, 1)]
}
#[derive(Clone, Copy)]
struct Segment {
    t: I,
    ends: [Frame; 2],
    depth: u8,
}
impl Trial<'_> {
    fn chord_bounds(
        &self,
        src: Source,
        t: I,
        f: Frame,
        h: I,
        tracks: [([f64; 2], i32); 4],
    ) -> Result<(f64, f64)> {
        let mut dev = 0_f64;
        let mut area = 0_f64;
        // B'=λD，偏移軌跡速度為 (λ-sk)D。直接求其導數，
        // 以線性內插餘項限制弦偏差與直紋同倫的掃掠面積。
        let (acc, jerk, dl) = if let Some(([_, w], start)) = src.direction {
            (w, [I::ZERO; 2], I::at(if start { 1. } else { -1. }))
        } else {
            (
                src.poly.evaluate(t, [I::ZERO; 2]).2,
                scale(src.poly.0[3], 6.),
                I::ZERO,
            )
        };
        let sq = dot(f.d, f.d);
        let dk = cross(f.d, jerk)
            .div_positive(sq.mul(f.speed))
            .sub(I::at(3.).mul(f.k).mul(dot(f.d, acc)).div_positive(sq));
        let h2 = h.mul(h);
        let mut prior = None;
        for (ends, _) in tracks {
            if prior == Some(ends.map(f64::to_bits)) {
                continue;
            }
            prior = Some(ends.map(f64::to_bits));
            let s = hull(I::at(ends[0]), I::at(ends[1]));
            let jac = f.jac(s);
            let mut velocity = mul(f.d, jac.mul(h));
            let mut second = mul(add(mul(acc, jac), mul(f.d, dl.sub(s.mul(dk)))), h2);
            // 以單位區間為參數，線性移動的截點另有 Δs N 與 2h Δs N′。
            if ends[0].to_bits() != ends[1].to_bits() {
                let ds = I::at(ends[1]).sub(I::at(ends[0]));
                velocity = add(velocity, mul(f.n, ds));
                second = sub(second, mul(f.d, h.mul(ds).mul(f.k).mul(I::at(2.))));
            }
            let velocity = linear(self.map, velocity);
            let second = linear(self.map, second);
            let curvature = extent(second);
            let swept = abs(cross(second, velocity));
            if !curvature.is_finite() || !swept.is_finite() {
                return Err(Error::Unsupported);
            }
            dev = dev.max(I::at(curvature).mul(I::at(0.125)).hi);
            area = area.max(I::at(swept).div_positive(I::at(12.)).hi);
        }
        Ok((dev, area))
    }

    fn branch(&mut self, src: Source, seg: &Segment, last: &mut [f64; 2]) -> Result<()> {
        self.meter.pay(REFINE, 1)?;
        let Segment {
            t,
            ends: [first, end],
            depth,
        } = *seg;
        let h = I::at(t.hi).sub(I::at(t.lo));
        let mut parts = 2_u32;
        if let Some(f) = src.frame(t) {
            let mut qs = cuts(f, self.r);
            let mut q = qs.map(center);
            let mut left = q;
            if qs.iter().any(|&x| width(x) > 0.) {
                self.meter.pay(REFINE, 2)?;
                left = cuts(first, self.r).map(center);
                q = cuts(end, self.r).map(center);
                for i in 0..2 {
                    qs[i] = hull(qs[i], hull(I::at(left[i]), I::at(q[i])));
                }
            }
            let wrong = fold_error(f, qs, h, self.det);
            let tracks = [
                ([-self.r; 2], -1),
                ([left[0], q[0]], 2),
                ([left[1], q[1]], -2),
                ([self.r; 2], 1),
            ];
            let (dev, area) = self.chord_bounds(src, t, f, h, tracks)?;
            let step = extent(linear(self.map, f.d));
            let goal = self.tol;
            if dev <= goal && wrong <= goal * (h.hi * step + 1e-6) {
                self.meter.pay(BUILD, 4)?;
                for i in 0..2 {
                    if last[i].to_bits() != left[i].to_bits() {
                        self.line(
                            transform(self.map, first.point(last[i])),
                            transform(self.map, first.point(left[i])),
                            if i == 0 { 2 } else { -2 },
                            0.,
                            0.,
                        )?;
                    }
                    if width(qs[i]) > 0. {
                        self.charge(transform(self.map, add(f.p, mul(f.n, qs[i]))), wrong)?;
                        self.folds += 1;
                    }
                }
                *last = q;
                let mut i = 0;
                while i < 4 {
                    let (s, mut w) = tracks[i];
                    i += 1;
                    while i < 4 && tracks[i].0.map(f64::to_bits) == s.map(f64::to_bits) {
                        w += tracks[i].1;
                        i += 1;
                    }
                    if w != 0 {
                        self.line(
                            transform(self.map, first.point(s[0])),
                            transform(self.map, end.point(s[1])),
                            w,
                            dev,
                            area,
                        )?;
                    }
                }
                return Ok(());
            }
            // 估計值只選擇分割數，每一子段仍須獨立通過所有區間檢查。
            let ratio = (dev / goal).max(wrong / (goal * (h.hi * step + 1e-6)));
            if ratio > 4. && ratio <= 64. && depth <= 21 {
                for n in 3..=8 {
                    self.meter.pay(REFINE, 1)?;
                    if ratio <= f64::from(n * n) {
                        parts = n;
                        break;
                    }
                }
            }
        }
        if depth == 24 {
            return Err(Error::Limit);
        }
        self.partition(src, seg, last, parts)
    }

    fn partition(
        &mut self,
        src: Source,
        seg: &Segment,
        last: &mut [f64; 2],
        parts: u32,
    ) -> Result<()> {
        let depth = seg.depth
            + if parts == 2 {
                1
            } else if parts <= 4 {
                2
            } else {
                3
            };
        let mut first = seg.ends[0];
        let mut lo = seg.t.lo;
        for i in 1..=parts {
            self.meter.pay(REFINE, 1)?;
            let (hi, end) = if i == parts {
                (seg.t.hi, seg.ends[1])
            } else {
                let split = seg.t.lo + (seg.t.hi - seg.t.lo) * f64::from(i) / f64::from(parts);
                if split <= lo || split >= seg.t.hi {
                    return Err(Error::Limit);
                }
                (split, src.frame(I::at(split)).ok_or(Error::Unsupported)?)
            };
            self.branch(
                src,
                &Segment {
                    t: I { lo, hi },
                    ends: [first, end],
                    depth,
                },
                last,
            )?;
            first = end;
            lo = hi;
        }
        Ok(())
    }

    fn band(&mut self, src: Source) -> Result<[Frame; 2]> {
        self.meter.pay(BUILD, 2)?;
        let a = src.frame(I::ZERO).ok_or(Error::Unsupported)?;
        let b = src.frame(I::ONE).ok_or(Error::Unsupported)?;
        let mut q = [-self.r, self.r];
        self.line(
            transform(self.map, a.point(self.r)),
            transform(self.map, a.point(-self.r)),
            1,
            0.,
            0.,
        )?;
        self.branch(
            src,
            &Segment {
                t: UNIT,
                ends: [a, b],
                depth: 0,
            },
            &mut q,
        )?;
        for (s, w) in rails(self.r, q) {
            self.line(
                transform(self.map, b.point(s)),
                transform(self.map, b.p),
                w,
                0.,
                0.,
            )?;
        }
        Ok([a, b])
    }

    fn join(&mut self, p: Vector, before: Frame, after: Frame, limit: f64) -> Result<()> {
        self.meter.pay(BUILD, 1)?;
        let turn = cross(before.n, after.n);
        let cosine = dot(before.n, after.n);

        if turn.lo <= 0. && turn.hi >= 0. {
            if cosine.lo <= 0. {
                return Err(Error::Unsupported);
            }
            let region = transform(
                self.map,
                add(
                    p,
                    [I {
                        lo: -2. * self.r,
                        hi: 2. * self.r,
                    }; 2],
                ),
            );
            return self.charge(
                region,
                I::at(2.)
                    .mul(I::at(abs(turn)))
                    .mul(I::at(self.r))
                    .mul(I::at(self.r))
                    .mul(self.det)
                    .hi,
            );
        }
        let sign = if turn.lo > 0. { 1 } else { -1 };
        let side = -f64::from(sign) * self.r;
        let a = mul(before.n, I::at(side));
        let b = mul(after.n, I::at(side));
        let denom = I::ONE.add(cosine);
        let check = denom.mul(I::at(limit)).mul(I::at(limit));
        let mut prev = transform(self.map, p);
        let mut edge = |vertex| {
            let next = transform(self.map, vertex);
            let result = self.line(prev, next, sign, 0., 0.);
            prev = next;
            result
        };
        edge(add(p, a))?;
        if check.lo >= 2. {
            edge(add(p, mul(add(a, b), I::ONE.div_positive(denom))))?;
        } else if check.hi >= 2. {
            return Err(Error::Unsupported);
        }
        edge(add(p, b))?;
        edge(p)
    }

    #[expect(clippy::float_cmp, reason = "來源路徑與常值曲段只比較精確端點")]
    fn geometry(&mut self, segments: &[PathSegment], user: Affine, miter: f64) -> Result<()> {
        let mut start = None;
        let mut prev = None;
        let mut prior = 0;
        let mut previous: Option<[f64; 2]> = None;
        self.meter.pay(BUILD, segments.len())?;
        path(segments, ID, |index, kind, points| {
            self.meter.pay(BUILD, 9 + index - prior)?;
            if points
                .iter()
                .flatten()
                .any(|v| !v.is_finite() || v.abs() > 1e7)
            {
                return Err(Error::InvalidGeometry);
            }
            let moved = segments[prior..index]
                .iter()
                .any(|p| matches!(p, PathSegment::Move(_)));
            prior = index;
            if moved {
                if let Some((p, first)) = start.take() {
                    if previous != Some(p) {
                        return Err(Error::Unsupported);
                    }
                    self.join(
                        transform(user, p.map(I::at)),
                        prev.take().ok_or(Error::Unsupported)?,
                        first,
                        miter,
                    )?;
                    self.meter.ledger.close_path();
                }
            }
            if points.iter().all(|p| *p == points[0]) {
                return Ok(());
            }
            let src = Source::from(points, kind)
                .ok_or(Error::Unsupported)?
                .mapped(user);
            let mut needed = self.passes <= 1;
            if !needed {
                let bbox = bounds(points, user, self.map, self.r);
                let [xs, ys] = [0, 1].map(|k| span(bbox[k], self.grid.hi[k]));
                'check: for y in ys.start.max(self.grid.lo[1])..ys.end {
                    self.meter.pay(REFINE, 1)?;
                    for x in xs.start.max(self.grid.lo[0])..xs.end {
                        self.meter.pay(REFINE, 1)?;
                        if self.grid.pending[self.grid.id(x, y)] {
                            needed = true;
                            break 'check;
                        }
                    }
                }
            }
            let [a, b] = if needed {
                self.band(src)?
            } else {
                self.meter.pay(BUILD, 2)?;
                [
                    src.frame(I::ZERO).ok_or(Error::Unsupported)?,
                    src.frame(I::ONE).ok_or(Error::Unsupported)?,
                ]
            };
            if let Some(last) = prev {
                self.join(transform(user, points[0].map(I::at)), last, a, miter)?;
            } else {
                start = Some((points[0], a));
            }
            prev = Some(b);
            previous = Some(points[3]);
            Ok(())
        })?;
        if let Some((p, first)) = start {
            if previous != Some(p) {
                return Err(Error::Unsupported);
            }
            self.join(
                transform(user, p.map(I::at)),
                prev.ok_or(Error::Unsupported)?,
                first,
                miter,
            )?;
            self.meter.ledger.close_path();
        }
        Ok(())
    }
}

impl Trial<'_> {
    fn finish(&mut self) -> Result<usize> {
        let mut n = 0;
        let mut widest = 0_f64;
        for i in 0..self.grid.area.len() {
            self.meter.pay(OUTPUT, 1)?;
            if !self.grid.pending[i] {
                continue;
            }
            let v = self.grid.area[i];
            let e = self.grid.err[i];
            let area = v.add(I { lo: -e, hi: e });
            if !area.lo.is_finite() || !area.hi.is_finite() || area.hi < 0. || area.lo > 1. {
                return Err(Error::InvalidGeometry);
            }
            let bound = area.unit();
            widest = widest.max(width(bound));
            if width(bound) <= 1. / 4096. {
                if let Some(a) = quantize(bound)? {
                    self.grid.pending[i] = false;
                    self.grid.bytes[i] = a;
                    continue;
                }
            }
            self.grid.err[i] = 0.;
            n += 1;
        }
        println!(
            "pass={} edges={} pending={n} widest={widest:.4e} work={}",
            self.passes,
            self.edges.len(),
            CAP - self.meter.left
        );
        Ok(n)
    }
    fn mask(&mut self) -> Result<Mask> {
        let mut runs = ManagedVec::new(self.pool);
        for y in self.grid.lo[1]..self.grid.hi[1] {
            let mut x = self.grid.lo[0];
            while x < self.grid.hi[0] {
                self.meter.pay(OUTPUT, 1)?;
                let start = x;
                let alpha = self.grid.bytes[self.grid.id(x, y)];
                x += 1;
                while x < self.grid.hi[0] {
                    self.meter.pay(OUTPUT, 1)?;
                    if self.grid.bytes[self.grid.id(x, y)] != alpha {
                        break;
                    }
                    x += 1;
                }
                if alpha > 0 {
                    self.meter.push(
                        OUTPUT,
                        &mut runs,
                        Run {
                            y,
                            start,
                            end: x,
                            alpha,
                        },
                        self.pool,
                    )?;
                }
            }
        }
        crate::syntax::object::cancelled(self.meter.cancel)?;
        if self.meter.start.elapsed() >= Duration::from_secs(90) {
            return Err(Error::Limit);
        }
        Ok(Mask {
            runs,
            left: self.meter.left,
        })
    }
}

fn bounds(points: Cubic, user: Affine, map: Affine, r: f64) -> Vector {
    let points = points.map(|p| transform(user, p.map(I::at)));
    let p = std::array::from_fn(|k| {
        points
            .iter()
            .fold(points[0][k], |a, b| hull(a, b[k]))
            .add(I { lo: -r, hi: r })
    });
    transform(map, p)
}

fn check_clip(text: &Text, map: Matrix, ink: Option<Vector>) -> Result<()> {
    if let Some([x, y, u, v]) = text.clip {
        if map.0[1] != 0. || map.0[2] != 0. {
            return Err(Error::Unsupported);
        }
        let map = Affine::new(map)?;
        let first = transform(map, [x, y].map(I::at));
        let last = transform(map, [u, v].map(I::at));
        for (k, z) in ink.ok_or(Error::Unsupported)?.into_iter().enumerate() {
            if !first[k].hi.is_finite()
                || !last[k].hi.is_finite()
                || !first[k].lo.is_finite()
                || !last[k].lo.is_finite()
                || z.lo < first[k].hi.min(last[k].hi)
                || z.hi > first[k].lo.max(last[k].lo)
            {
                return Err(Error::Unsupported);
            }
        }
    }
    Ok(())
}

fn run(t: &mut Trial<'_>, segments: &[PathSegment], to_user: Affine, miter: f64) -> Result<Mask> {
    for _ in 0..7 {
        t.passes += 1;
        t.edges.truncate(0);
        let start = Instant::now();
        let prior = t.meter.ledger.lines;
        t.geometry(segments, to_user, miter)?;
        t.meter.ledger.build_us += start.elapsed().as_micros();
        t.meter.ledger.max_lines = t.meter.ledger.max_lines.max(t.meter.ledger.lines - prior);
        t.max_edges = t.max_edges.max(t.edges.len());
        let start = Instant::now();
        let scanned = t.scan();
        t.meter.ledger.scan_us += start.elapsed().as_micros();
        scanned?;
        if t.finish()? == 0 {
            return t.mask();
        }
        t.tol /= 8.;
    }
    Err(Error::Unsupported)
}
fn report(t: &Trial<'_>, segments: &[PathSegment]) {
    let ledger = &t.meter.ledger;
    println!(
        "ledger segments={} paths={} lines={} peak_lines={} path_lines={} edge_moves={} build_us={} sort_us={} sweep_us={}",
        segments.len(),
        ledger.paths,
        ledger.lines,
        ledger.max_lines,
        ledger.largest_path,
        ledger.moved,
        ledger.build_us,
        ledger.sort_us,
        ledger.scan_us - ledger.sort_us
    );
}
pub(crate) fn diagnose(
    text: &Text,
    map: Matrix,
    dims: [usize; 2],
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<(Mask, usize)> {
    let style = &text.stroke_style;
    let glyph = text.outline.as_ref().ok_or(Error::Unsupported)?;
    if text.mode != 2
        || style.width <= 0.
        || style.join != 0
        || !style.dash.is_empty()
        || text.clip_id.is_some()
    {
        return Err(Error::Unsupported);
    }
    let mut meter = Meter::new(cancel);
    meter.pay(BUILD, 32 + glyph.segments().len())?;
    let r = style.width * 0.5;
    let ctm = Affine::new(style.ctm)?;
    let to_user = ctm.inverse()?.compose(Affine::new(text.glyph_transform)?)?;
    let device = Affine::new(map)?.compose(ctm)?;
    let det = I::at(abs(device.determinant()?));
    let mut lo = dims;
    let mut hi = [0, 0];
    if r < f64::MIN_POSITIVE
        || !r.is_finite()
        || r > 1e7
        || !style.miter.is_finite()
        || !(1.0..=1e4).contains(&style.miter)
    {
        return Err(Error::InvalidGeometry);
    }
    let mut ink = None;
    path(glyph.segments(), ID, |_, _, p| {
        meter.pay(BUILD, 5)?;
        if p.iter().flatten().any(|x| x.abs() > 1e7) {
            return Err(Error::Unsupported);
        }
        let bbox = bounds(p, to_user, device, up(r * style.miter.max(2.)));
        for k in 0..2 {
            let range = span(bbox[k], dims[k]);
            lo[k] = lo[k].min(range.start);
            hi[k] = hi[k].max(range.end);
        }
        ink = Some(ink.map_or(bbox, |v: Vector| {
            std::array::from_fn(|k| hull(v[k], bbox[k]))
        }));
        Ok(())
    })?;
    check_clip(text, map, ink)?;
    let grid = Grid::new(pool, &mut meter, lo, hi)?;
    let mut t = Trial {
        meter,
        pool,
        map: device,
        r,
        det,
        edges: ManagedVec::new(pool),
        grid,
        tol: 1e-5,
        max_edges: 0,
        folds: 0,
        passes: 0,
    };
    println!(
        "pen miter={} join={} radius={r:?} device={:?}",
        style.miter,
        style.join,
        device.0.map(center)
    );
    let result = run(&mut t, glyph.segments(), to_user, style.miter);
    report(&t, glyph.segments());
    let used = CAP - t.meter.left;
    if used != t.meter.counts.iter().sum::<usize>() {
        return Err(Error::InvalidGeometry);
    }
    println!(
        "section gid={} dim={}x{} result={:?} used={used} phases={:?} max_edges={} folds={} passes={} peak={} us={}",
        glyph.gid,
        dims[0],
        dims[1],
        result.as_ref().map(|m| m.runs.len()),
        t.meter.counts,
        t.max_edges.max(t.edges.len()),
        t.folds,
        t.passes,
        pool.usage().peak,
        t.meter.start.elapsed().as_micros()
    );
    if result.is_ok() {
        save(&t.grid, glyph.gid, dims)?;
    }
    result.map(|m| (m, used))
}

fn save(grid: &Grid, glyph_id: u32, dims: [usize; 2]) -> Result<()> {
    let lo = grid.lo;
    let hi = grid.hi;
    if let Some(folder) = std::env::var_os("P3_SECTION_OUT") {
        use std::io::Write;
        let path = std::path::PathBuf::from(folder).join(format!("{}-{}.a8", glyph_id, dims[0]));
        let mut out = std::fs::File::create_new(path).map_err(|_| Error::Unsupported)?;
        writeln!(
            out,
            "{} {} {} {} {} {}",
            dims[0], dims[1], lo[0], lo[1], hi[0], hi[1]
        )
        .map_err(|_| Error::Unsupported)?;
        out.write_all(&grid.bytes).map_err(|_| Error::Unsupported)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Band, Job};
    use super::*;

    fn render(curves: &[Cubic], r: f64, map: Matrix, dims: [usize; 2]) -> Vec<u8> {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut meter = Meter::new(&cancel);
        let grid = Grid::new(&pool, &mut meter, [0, 0], dims).expect("格網");
        let [a, b, c, d, ..] = map.0.map(I::at);
        let det = I::at(abs(a.mul(d).sub(b.mul(c))));
        let mut t = Trial {
            meter,
            grid,
            pool: &pool,
            map: Affine::new(map).unwrap(),
            r,
            det,
            edges: ManagedVec::new(&pool),
            tol: 1e-5,
            max_edges: 0,
            folds: 0,
            passes: 1,
        };
        for &points in curves {
            if let Some(curve) = Source::from(points, "C") {
                t.band(curve).expect("法向帶");
            }
        }
        t.scan().expect("截面聯集");
        assert_eq!(t.finish().expect("面積"), 0);
        let result = t.grid.bytes.to_vec();
        drop(t);
        assert_eq!(pool.usage().live, 0);
        result
    }

    #[test]
    fn folded_adr008() {
        let arc = [
            [-0.75, 0.1875],
            [0.25, -0.3125],
            [1.25, 0.1875],
            [2.25, 1.6875],
        ];
        assert_eq!(
            render(
                &[arc],
                3.,
                Matrix([512. / 3., 0., 0., 512. / 3., 0.5, -383.5]),
                [1, 1]
            ),
            [255]
        );
    }

    #[test]
    fn overlap_clip_and_cusp() {
        let h = [[-1., 0.5], [-1., 0.5], [2., 0.5], [2., 0.5]];
        let v = [[0.5, -1.], [0.5, -1.], [0.5, 2.], [0.5, 2.]];
        assert_eq!(render(&[h, v, h, [[0., 0.]; 4]], 0.25, ID, [1, 1]), [191]);
        let cusp = [
            [[3., -1.], [1., 0.], [0., 0.], [0., 0.]],
            [[0., 0.], [0., 0.], [1., 0.], [3., 1.]],
        ];
        assert_eq!(
            render(&cusp, 1., Matrix([16., 0., 0., 16., -11.5, 0.5]), [1, 1]),
            [255]
        );
        let crossing = [[9., -7.], [-3., 11.], [-3., -11.], [9., 7.]];
        assert_eq!(
            render(
                &[crossing],
                1.,
                Matrix([16., 0., 0., 16., -31.5, 0.5]),
                [1, 1]
            ),
            [255]
        );
    }

    #[test]
    fn green_cross_check() {
        let points = [[0., 0.], [1., 0.], [2., 0.5], [3., 1.5]];
        let map = Matrix([1., 0., 0., 0.25, 0.5, 1.25]);
        let actual = render(&[points], 0.125, map, [6, 3]);
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut green = Job::new(&pool, &cancel, 196_608);
        let band = Band {
            poly: Polynomial::from_points(points, "C"),
            radius: 0.125,
            map,
        };
        green.index(band, UNIT, 0).expect("單射");
        let mut oracle = [0; 18];
        green
            .scan([6, 3], |x, y, _, a| oracle[6 * y + x] = a.expect("同階"))
            .expect("Green");
        assert_eq!(actual, oracle);
        assert_eq!(&actual[6..12], &[8, 17, 19, 11, 0, 0]);
    }

    #[test]
    fn reflected_shear_and_threshold() {
        // 每個水平截面左右各有一條斜邊，左右兩格面積各為四分之一。
        let line = [[0., 0.], [0., 0.], [1., 0.], [1., 0.]];
        assert_eq!(
            render(
                &[line, line],
                0.25,
                Matrix([-1., 0., 1., 1., 1.5, 0.5]),
                [2, 1]
            ),
            [64, 64]
        );
        let threshold = I::at(0.5);
        assert_eq!(
            quantize(I {
                lo: -up(-threshold.lo),
                hi: up(threshold.hi)
            })
            .expect("跨階"),
            None
        );
        assert_eq!(quantize(threshold).expect("正好半階"), Some(128));
    }

    #[test]
    fn bounded_diagnostic() {
        let flag = AtomicBool::new(false);
        let mut m = Meter::new(&flag);
        assert_eq!(m.pay(AREA, CAP + 1), Err(Error::Limit));
        m.start -= Duration::from_secs(91);
        assert_eq!(m.pay(AREA, 257), Err(Error::Limit));
        flag.store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(m.pay(AREA, 1), Err(Error::Cancelled));
        assert_eq!(m.left, CAP);
    }
}
