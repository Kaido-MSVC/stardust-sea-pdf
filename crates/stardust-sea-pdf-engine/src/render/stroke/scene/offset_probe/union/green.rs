//! 限測試的平端法向帶。只在已證明單射的參數片內使用 Green 公式。
mod exposed;
use super::super::{Text, abs, composition, inverse};
use super::{
    AtomicBool, BufferPool, EDGES, Error, I, ManagedVec, Matrix, Polynomial, Rc, Result, Vector,
    Work, add, dot, mul, path, sub,
};
use crate::render::stroke::section::algebra::{UNIT, coord, cross, hull, span};
use crate::render::{curve::quantize, interval::up, storage::push_charged};

fn linear(m: Matrix, v: Vector) -> Vector {
    let [a, b, c, d, ..] = m.0.map(I::at);
    [a.mul(v[0]).add(c.mul(v[1])), b.mul(v[0]).add(d.mul(v[1]))]
}
fn halves(t: I) -> [I; 2] {
    let mid = t.lo + (t.hi - t.lo) * 0.5;
    [I { lo: t.lo, hi: mid }, I { lo: mid, hi: t.hi }]
}
#[derive(Clone, Copy)]
struct Band {
    poly: Polynomial,
    map: Matrix,
    radius: f64,
}

#[derive(Clone, Copy)]
struct Frame {
    p: Vector,
    n: Vector,
    v: Vector,
    k: I,
}
impl Frame {
    fn side(self, s: f64) -> Vector {
        add(self.p, mul(self.n, I::at(s)))
    }
}
impl Band {
    fn frame(self, t: I) -> Option<Frame> {
        let (neg, v, a) = self.poly.evaluate(t, [I::ZERO; 2]);
        let speed2 = dot(v, v);
        if speed2.lo <= 1e-80 || speed2.hi > 1e30 {
            return None;
        }
        let speed = I {
            lo: -up(-speed2.lo.sqrt()),
            hi: up(speed2.hi.sqrt()),
        };
        let n = mul([I::ZERO.sub(v[1]), v[0]], I::ONE.div_positive(speed));
        let [.., x, y] = self.map.0;
        Some(Frame {
            p: sub([I::at(x), I::at(y)], linear(self.map, neg)),
            n: linear(self.map, n),
            v: linear(self.map, v),
            k: cross(v, a).div_positive(speed2.mul(speed)),
        })
    }
}

#[derive(Clone, Copy)]
struct Patch {
    band: Band,
    t: I,
    depth: u8,
    bounds: Vector,
    ends: [Frame; 2],
}
#[derive(Clone, Copy)]
enum Arc {
    Offset(Band, f64),
    Cap(Vector, Vector),
}
impl Arc {
    fn at(self, t: I) -> Result<(Vector, Vector)> {
        match self {
            Self::Offset(band, s) => {
                let f = band.frame(t).ok_or(Error::InvalidGeometry)?;
                Ok((f.side(s), mul(f.v, I::ONE.sub(I::at(s).mul(f.k)))))
            }
            Self::Cap(p, v) => Ok((add(p, mul(v, t)), v)),
        }
    }
}
#[derive(Clone, Copy)]
struct Piece {
    arc: Arc,
    t: I,
    ends: [Vector; 2],
    depth: u8,
}

fn clipped(p: I, v: I) -> I {
    if p.hi <= 0. || p.lo >= 1. {
        I::ZERO
    } else if p.lo >= 0. && p.hi <= 1. {
        v
    } else {
        hull(v, I::ZERO)
    }
}
struct Job<'a> {
    work: Work<'a>,
    pool: &'a Rc<BufferPool>,
    patches: ManagedVec<Patch>,
    uncertain: usize,
    integral: usize,
    refined: usize,
    cells: usize,
    resolved: usize,
    pairs: usize,
}
impl<'a> Job<'a> {
    fn new(pool: &'a Rc<BufferPool>, cancel: &'a AtomicBool, left: usize) -> Self {
        Self {
            work: Work {
                left,
                cancel,
                doubts: crate::render::scan::Doubts::default(),
            },
            pool,
            patches: ManagedVec::new(pool),
            uncertain: 0,
            integral: 0,
            refined: 0,
            cells: 0,
            resolved: 0,
            pairs: 0,
        }
    }
    fn index(&mut self, band: Band, t: I, depth: u8) -> Result<()> {
        self.work.pay(1)?;
        let r = band.radius;
        // 速度在某一軸不變號，且所有平行曲線在該軸同向前進。
        if let Some(f) = band.frame(t) {
            if I::at(abs(f.k)).mul(I::at(r)).hi < 1. {
                if self.patches.len() >= EDGES / 4 {
                    return Err(Error::Limit);
                }
                self.work.pay(3)?;
                let bounds = add(f.p, mul(f.n, I { lo: -r, hi: r }));
                let ends = [
                    band.frame(I::at(t.lo)).ok_or(Error::InvalidGeometry)?,
                    band.frame(I::at(t.hi)).ok_or(Error::InvalidGeometry)?,
                ];
                return push_charged(
                    &mut self.patches,
                    Patch {
                        band,
                        t,
                        depth,
                        bounds,
                        ends,
                    },
                    self.pool,
                    &mut self.work.left,
                );
            }
        }
        // 無法證明單射的片段保留為阻擋條件，不刪除後交付。
        if depth == 8 {
            self.uncertain += 1;
            return Ok(());
        }
        for child in halves(t) {
            self.index(band, child, depth + 1)?;
        }
        Ok(())
    }

    fn green(&mut self, piece: &Piece, origin: Vector) -> Result<I> {
        self.work.pay(1)?;
        self.integral += 1;
        let Piece {
            arc,
            t,
            ends: [start, end],
            depth,
        } = *piece;
        let (pos, v) = arc.at(t)?;
        let [x, y] = sub(pos, origin);
        if x.hi <= 0. || y.hi <= 0. || y.lo >= 1. {
            return Ok(I::ZERO);
        }
        let [a, b] = [start, end].map(|p| sub(p, origin).map(I::unit));
        let dy = b[1].sub(a[1]);
        if x.lo >= 1. {
            return Ok(dy);
        }
        // 截斷後曲線與弦的有向面積差為導數外積在參數三角形上的積分之一半。
        let d = [clipped(x, v[0]), clipped(y, v[1])];
        let h = I::at(t.hi).sub(I::at(t.lo));
        let error = cross(d, d).mul(h).mul(h).mul(I::at(0.25));
        if error.hi <= 1e-7 || depth == 24 {
            return Ok(a[0].add(b[0]).mul(dy).mul(I::at(0.5)).add(error));
        }
        self.work.pay(1)?;
        self.refined += 1;
        let [left, right] = halves(t);
        let mid = arc.at(I::at(left.hi))?.0;
        let child = |t, ends| Piece {
            arc,
            t,
            ends,
            depth: depth + 1,
        };
        Ok(self
            .green(&child(left, [start, mid]), origin)?
            .add(self.green(&child(right, [mid, end]), origin)?))
    }

    fn area(&mut self, p: &Patch, origin: Vector) -> Result<I> {
        self.work.pay(1)?;
        let r = p.band.radius;
        let side = |s| Piece {
            arc: Arc::Offset(p.band, s),
            t: p.t,
            ends: p.ends.map(|f| f.side(s)),
            depth: p.depth,
        };
        let cap = |f: Frame| {
            let ends = [f.side(-r), f.side(r)];
            Piece {
                arc: Arc::Cap(ends[0], sub(ends[1], ends[0])),
                t: UNIT,
                ends,
                depth: 0,
            }
        };
        let sum = self
            .green(&side(-r), origin)?
            .add(self.green(&cap(p.ends[1]), origin)?)
            .sub(self.green(&side(r), origin)?)
            .sub(self.green(&cap(p.ends[0]), origin)?);
        if !sum.lo.is_finite() || !sum.hi.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        Ok(I {
            lo: sum.lo.max(-sum.hi).max(0.),
            hi: abs(sum),
        }
        .unit())
    }
    fn scan(
        &mut self,
        dims: [usize; 2],
        mut visit: impl FnMut(usize, usize, I, Option<u8>),
    ) -> Result<()> {
        let mut rows = ManagedVec::new(self.pool);
        let mut links = ManagedVec::new(self.pool);
        let mut top = dims[1];
        let mut bottom = 0;
        for p in self.patches.iter() {
            self.work.pay(1)?;
            let ys = span(p.bounds[1], dims[1]);
            top = top.min(ys.start);
            bottom = bottom.max(ys.end);
            self.pairs += span(p.bounds[0], dims[0]).len() * ys.len();
        }
        let height = bottom.saturating_sub(top);
        self.work.pay(height)?;
        rows.resize(height, None)?;
        for (id, p) in self.patches.iter().enumerate() {
            self.work.pay(1)?;
            for y in span(p.bounds[1], dims[1]) {
                self.work.pay(1)?;
                if links.len() == EDGES {
                    return Err(Error::Limit);
                }
                let next = links.len();
                push_charged(
                    &mut links,
                    (id, rows[y - top]),
                    self.pool,
                    &mut self.work.left,
                )?;
                rows[y - top] = Some(next);
            }
        }
        let mut row = ManagedVec::new(self.pool);
        row.reserve_total(dims[0])?;
        for (y, &head) in rows.iter().enumerate() {
            self.work.pay(1)?;
            let y = y + top;
            let mut link = head;
            if link.is_none() {
                continue;
            }
            let mut lo = dims[0];
            let mut hi = 0;
            while let Some(i) = link {
                self.work.pay(1)?;
                let (id, next) = links[i];
                let range = span(self.patches[id].bounds[0], dims[0]);
                lo = lo.min(range.start);
                hi = hi.max(range.end);
                link = next;
            }
            self.work.pay(hi - lo)?;
            row.truncate(0);
            row.resize(hi - lo, I::ZERO)?;
            link = head;
            while let Some(i) = link {
                self.work.pay(1)?;
                let (id, next) = links[i];
                let p = self.patches[id];
                for x in span(p.bounds[0], dims[0]) {
                    self.work.pay(1)?;
                    let area = self.area(&p, [coord(x)?, coord(y)?])?;
                    let total = &mut row[x - lo];
                    total.lo = total.lo.max(area.lo);
                    total.hi = total.add(area).hi.min(1.);
                }
                link = next;
            }
            for (x, &area) in (lo..hi).zip(row.iter()) {
                self.work.pay(1)?;
                self.cells += 1;
                let alpha = if I::at(area.hi).sub(I::at(area.lo)).hi <= 1. / 4096. {
                    quantize(area)?
                } else {
                    None
                };
                self.resolved += usize::from(alpha.is_some());
                visit(x, y, area, alpha);
            }
        }
        self.work.pay(1)?;
        if self.resolved != self.cells || self.uncertain != 0 {
            return Err(Error::Unsupported);
        }
        Ok(())
    }
}

pub(crate) fn measure(
    text: &Text,
    map: Matrix,
    dims: [usize; 2],
    budget: usize,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) {
    if std::env::var_os("P3_EXPOSED").is_some() {
        return exposed::measure(text, map, dims, budget, pool, cancel);
    }
    let mut job = Job::new(pool, cancel, budget);
    let glyph = text.outline.as_ref().expect("字形");
    let style = &text.stroke_style;
    assert_eq!(text.mode, 2);
    assert!(style.dash.is_empty() && style.width > 0.);
    let mut build = 0;
    let result = (|| {
        job.work.pay(3 + glyph.segments().len())?;
        let user = composition(inverse(style.ctm)?, text.glyph_transform)?;
        let device = composition(map, style.ctm)?;
        let radius = style.width * 0.5;
        if radius > 1e8 || device.0.iter().any(|x| x.abs() > 1e8) {
            return Err(Error::InvalidGeometry);
        }
        path(glyph.segments(), user, |_, kind, points| {
            job.work.pay(1)?;
            if points
                .iter()
                .flatten()
                .any(|x| !x.is_finite() || x.abs() > 1e8)
            {
                return Err(Error::InvalidGeometry);
            }
            let poly = Polynomial::from_points(points, kind);
            if points.iter().all(|p| {
                p.iter()
                    .zip(points[0])
                    .all(|(x, y)| x.to_bits() == y.to_bits())
            }) {
                job.uncertain += 1;
                return Ok(());
            }
            job.index(
                Band {
                    poly,
                    map: device,
                    radius,
                },
                UNIT,
                0,
            )
        })?;
        build = budget - job.work.left;
        job.scan(dims, |_, _, _, _| {})
    })();
    let used = budget - job.work.left;
    if build == 0 {
        build = used;
    }
    println!(
        "green gid={} dim={}x{} budget={budget} bands={result:?} used={used} build={build} integral={} refine={} other={} patches={} uncertain={} cells={} resolved={} pairs={} peak={} join={}",
        glyph.gid,
        dims[0],
        dims[1],
        job.integral,
        job.refined,
        used - build - job.integral - job.refined,
        job.patches.len(),
        job.uncertain,
        job.cells,
        job.resolved,
        job.pairs,
        pool.usage().peak,
        style.join
    );
}

/// 供截面聯集比對的獨立參考。只適用已證明單射的單一曲段。
pub(in crate::render) fn reference(
    points: [[f64; 2]; 4],
    radius: f64,
    map: Matrix,
    dims: [usize; 2],
) -> Result<Vec<u8>> {
    let pool = BufferPool::new(256 << 20);
    let cancel = AtomicBool::new(false);
    let mut job = Job::new(&pool, &cancel, super::BUDGET);
    let band = Band {
        poly: Polynomial::from_points(points, "C"),
        map,
        radius,
    };
    job.index(band, UNIT, 0)?;
    let mut mask = vec![0; dims[0] * dims[1]];
    job.scan(dims, |x, y, _, a| {
        mask[dims[0] * y + x] = a.expect("同階");
    })?;
    Ok(mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    const B: usize = super::super::BUDGET;
    fn parabola() -> Band {
        Band {
            poly: Polynomial::from_points([[0., 0.], [1., 0.], [2., 0.5], [3., 1.5]], "C"),
            map: Matrix([1., 0., 0., 0.25, 0.5, 1.25]),
            radius: 0.125,
        }
    }

    #[test]
    fn complete_parabola() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut job = Job::new(&pool, &cancel, B);
        job.index(parabola(), UNIT, 0).expect("單調弧");
        let mut mask = [[0; 6]; 3];
        job.scan([6, 3], |x, y, a, q| {
            println!("curve x={x} y={y} lo={} hi={} alpha={q:?}", a.lo, a.hi);
            mask[y][x] = q.expect("同階");
        })
        .expect("完整積分");
        println!(
            "mask={mask:?} work={} peak={}",
            B - job.work.left,
            pool.usage().peak
        );
        assert_eq!(mask[0], [0; 6]);
        assert_eq!(mask[1], [8, 17, 19, 11, 0, 0]);
        assert_eq!(mask[2], [0; 6]);
    }

    #[test]
    fn mirrored_shear_and_viewport() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut job = Job::new(&pool, &cancel, B);
        let band = Band {
            poly: Polynomial::from_points([[0., 0.], [0., 0.], [3., 0.], [3., 0.]], "L"),
            map: Matrix([-1., 0., 1., 2., 2.25, 1.]),
            radius: 0.125,
        };
        job.index(band, UNIT, 0).expect("鏡射");
        let mut mask = [[0; 4]; 3];
        job.scan([4, 3], |x, y, _, q| mask[y][x] = q.expect("同階"))
            .expect("完整積分");
        assert_eq!(mask, [[64, 64, 12, 0], [64, 64, 20, 0], [0; 4]]);
    }

    #[test]
    fn unresolved_union_and_fold() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut job = Job::new(&pool, &cancel, B);
        for _ in 0..2 {
            job.index(parabola(), UNIT, 0).expect("重疊弧");
        }
        assert_eq!(job.scan([6, 3], |_, _, _, _| {}), Err(Error::Unsupported));
        let mut fold = Job::new(&pool, &cancel, B);
        fold.index(
            Band {
                // ADR-008，使用者空間乘三以保留精確的三次控制點。
                poly: Polynomial::from_points(
                    [
                        [-0.75, 0.1875],
                        [0.25, -0.3125],
                        [1.25, 0.1875],
                        [2.25, 1.6875],
                    ],
                    "C",
                ),
                radius: 3.,
                map: Matrix([512. / 3., 0., 0., 512. / 3., 0.5, -383.5]),
            },
            UNIT,
            0,
        )
        .expect("折返");
        assert!(fold.uncertain > 0);
        assert!(fold.scan([1, 1], |_, _, _, _| {}).is_err());
        assert!(
            quantize(I {
                lo: 0.5 - 1e-12,
                hi: 0.5 + 1e-12
            })
            .expect("分界")
            .is_none()
        );
    }

    #[test]
    fn cancellation_and_budget() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut job = Job::new(&pool, &cancel, B);
        job.index(parabola(), UNIT, 0).expect("建索引");
        let mut start = None;
        let result = job.scan([6, 3], |_, _, _, _| {
            start = Some(Instant::now());
            cancel.store(true, Ordering::Release);
        });
        println!("cancel_ns={}", start.expect("已觸發").elapsed().as_nanos());
        assert_eq!(result, Err(Error::Cancelled));
        cancel.store(false, Ordering::Release);
        let mut short = Job::new(&pool, &cancel, 3);
        assert_eq!(short.index(parabola(), UNIT, 0), Err(Error::Limit));
        assert_eq!(short.work.left, 0);
    }
}
