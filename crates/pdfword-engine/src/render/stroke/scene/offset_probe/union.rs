//! 平端法向帶聯集實驗。B1 在法向足方程上隱式分片，不展開漸屈線。
//! B2 只證明根存在與距離界。兩者都不把未決區域當成透明。
#![expect(
    clippy::many_single_char_names,
    reason = "對應曲線多項式係數、法向足方程及 PDF 矩陣記號"
)]
use super::{
    AtomicBool, BUDGET, BufferPool, Cubic, EDGES, Error, I, ManagedVec, Matrix, PathSegment, Rc,
    Result, Vector, Work, dot, path, push,
};
use crate::render::coverage::Rational as Q;

pub(crate) mod green;
pub(crate) mod tree;

#[derive(Clone, Copy, Debug)]
enum Method {
    Jacobian,
    Distance,
}

#[derive(Clone, Copy)]
struct Polynomial([Vector; 4]);

fn sub(a: Vector, b: Vector) -> Vector {
    std::array::from_fn(|i| a[i].sub(b[i]))
}
fn add(a: Vector, b: Vector) -> Vector {
    std::array::from_fn(|i| a[i].add(b[i]))
}
fn scale(a: Vector, s: f64) -> Vector {
    a.map(|x| x.mul(I::at(s)))
}
fn mul(a: Vector, s: I) -> Vector {
    a.map(|x| x.mul(s))
}

impl Polynomial {
    fn from_points(points: Cubic, kind: &str) -> Self {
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

    fn evaluate(self, t: I, p: Vector) -> (Vector, Vector, Vector) {
        let [a, b, c, d] = self.0;
        let delta = sub(sub(p, a), mul(add(b, mul(add(c, mul(d, t)), t)), t));
        let speed = add(b, mul(add(scale(c, 2.), mul(scale(d, 3.), t)), t));
        (delta, speed, add(scale(c, 2.), mul(scale(d, 6.), t)))
    }

    fn foot(self, t: f64, p: Vector) -> I {
        let (q, v, _) = self.evaluate(I::at(t), p);
        dot(q, v)
    }
}

#[derive(PartialEq, Eq, Debug)]
enum State {
    In,
    Out,
    Unknown,
}

struct Job<'a> {
    method: Method,
    radius2: I,
    work: Work<'a>,
    nodes: usize,
    pixels: usize,
}

impl Job<'_> {
    fn classify(&mut self, curve: Polynomial, p: Vector, t: I, depth: u8) -> Result<State> {
        self.work.pay(1)?;
        self.nodes += 1;
        let (q, v, a) = curve.evaluate(t, p);
        let distance = dot(q, q);
        let g = dot(q, v);
        if distance.lo > self.radius2.hi || g.lo > 0. || g.hi < 0. {
            return Ok(State::Out);
        }
        let speed2 = dot(v, v);
        // 在 g=0 上，-g' = |B'|²(1-sκ)。方向相反的兩片都保留。
        let regular = if matches!(self.method, Method::Jacobian) {
            self.work.pay(1)?;
            let jac = speed2.sub(dot(q, a));
            jac.lo > 0. || jac.hi < 0.
        } else {
            true
        };
        if regular && (matches!(self.method, Method::Jacobian) || distance.hi <= self.radius2.lo) {
            self.work.pay(2)?;
            let l = curve.foot(t.lo, p);
            let r = curve.foot(t.hi, p);
            if matches!(self.method, Method::Jacobian)
                && ((l.lo > 0. && r.lo > 0.) || (l.hi < 0. && r.hi < 0.))
            {
                return Ok(State::Out);
            }
            if speed2.lo > 0.
                && distance.hi <= self.radius2.lo
                && ((l.lo > 0. && r.hi < 0.) || (l.hi < 0. && r.lo > 0.))
            {
                return Ok(State::In);
            }
        }
        if depth == 0 {
            return Ok(State::Unknown);
        }
        // 共用同一個切點，避免遺漏。若根落在切點，仍須細化或拒絕。
        let m = t.lo + (t.hi - t.lo) * 0.46875;
        let left = self.classify(curve, p, I { lo: t.lo, hi: m }, depth - 1)?;
        if left == State::In {
            return Ok(left);
        }
        let right = self.classify(curve, p, I { lo: m, hi: t.hi }, depth - 1)?;
        Ok(match (left, right) {
            (_, State::In) => State::In,
            (State::Out, State::Out) => State::Out,
            _ => State::Unknown,
        })
    }

    fn area(&mut self, curves: &[Polynomial], cell: [Vector; 2], depth: u8) -> Result<[i128; 2]> {
        self.work.pay(1)?;
        let units = 1i128 << (2 * depth);
        let mut unknown = false;
        for &curve in curves {
            match self.classify(
                curve,
                cell.map(|[lo, hi]| I {
                    lo: lo.lo,
                    hi: hi.hi,
                }),
                I { lo: 0., hi: 1. },
                10,
            )? {
                State::In => return Ok([units; 2]),
                State::Out => {}
                State::Unknown => unknown = true,
            }
        }
        if !unknown {
            return Ok([0; 2]);
        }
        if depth == 0 {
            return Ok([0, 1]);
        }
        let [xs, ys] = cell.map(|[lo, hi]| {
            let mid = lo.add(hi).mul(I::at(0.5));
            [[lo, mid], [mid, hi]]
        });
        let mut sum = [0; 2];
        for x in xs {
            for y in ys {
                let part = self.area(curves, [x, y], depth - 1)?;
                sum[0] += part[0];
                sum[1] += part[1];
            }
        }
        Ok(sum)
    }

    fn pixel(&mut self, curves: &[Polynomial], cell: [Vector; 2]) -> Result<u8> {
        for depth in 0..=16 {
            let [lo, hi] = self.area(curves, cell, depth)?;
            let quantize = |n| Q::new(n, 1i128 << (2 * depth))?.alpha();
            let byte = quantize(lo)?;
            if byte == quantize(hi)? {
                self.pixels += 1;
                return Ok(byte);
            }
        }
        Err(Error::Limit)
    }
}

#[expect(clippy::float_cmp, reason = "辨識確切常值段，保留端帽待決狀態")]
pub(super) fn measure(
    segments: &[PathSegment],
    user: Matrix,
    device: Matrix,
    radius: f64,
    size: usize,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) {
    for method in [Method::Jacobian, Method::Distance] {
        let start = std::time::Instant::now();
        let base = pool.usage().live;
        let mut job = Job {
            method,
            radius2: I::at(radius).mul(I::at(radius)),
            work: Work {
                left: BUDGET,
                cancel,
            },
            nodes: 0,
            pixels: 0,
        };
        let mut curves = ManagedVec::new(pool);
        let mut stationary = 0;
        let mut peak = 0;
        let mut nonzero = 0;
        let result = (|| -> Result<()> {
            let [a, b, c, d, e, f] = device.0;
            if b != 0.
                || c != 0.
                || a == 0.
                || d == 0.
                || device.0.iter().any(|x| !x.is_finite() || x.abs() > 1e8)
                || a.abs().min(d.abs()) < 1e-8
            {
                return Err(Error::Unsupported);
            }
            let mut bounds = [I {
                lo: f64::INFINITY,
                hi: f64::NEG_INFINITY,
            }; 2];
            job.work.pay(segments.len())?;
            path(segments, user, |_, kind, points| {
                job.work.pay(1)?;
                if curves.len() + stationary >= EDGES {
                    return Err(Error::Limit);
                }
                for point in points {
                    for (axis, (factor, offset)) in [(a, e), (d, f)].into_iter().enumerate() {
                        let v = point[axis];
                        if !v.is_finite() || v.abs() > 1e8 {
                            return Err(Error::InvalidGeometry);
                        }
                        let hull = I::at(v)
                            .add(I {
                                lo: -radius,
                                hi: radius,
                            })
                            .mul(I::at(factor))
                            .add(I::at(offset));
                        bounds[axis].lo = bounds[axis].lo.min(hull.lo);
                        bounds[axis].hi = bounds[axis].hi.max(hull.hi);
                    }
                }
                if points.iter().all(|p| p == &points[0]) {
                    stationary += 1;
                    return Ok(());
                }
                let old = if curves.len() == curves.capacity() {
                    curves.charged()
                } else {
                    0
                };
                push(&mut curves, Polynomial::from_points(points, kind), pool)?;
                peak = peak.max(old + curves.charged());
                Ok(())
            })?;
            let n = u32::try_from(size).map_err(|_| Error::Limit)?;
            let ranges = window(bounds, n, &mut job.work)?;
            for y in ranges[1].clone() {
                for x in ranges[0].clone() {
                    let byte = job.pixel(&curves, [axis(x, a, e), axis(y, d, f)])?;
                    nonzero += usize::from(byte != 0);
                }
            }
            if stationary > 0 {
                return Err(Error::Unsupported);
            }
            Ok(())
        })();
        println!(
            "method={method:?} body={result:?} segments={} stationary={stationary} nodes={} pixels={} nonzero={nonzero} work={} managed_peak={peak} live_delta={} elapsed_us={}",
            curves.len(),
            job.nodes,
            job.pixels,
            BUDGET - job.work.left,
            pool.usage().live - base,
            start.elapsed().as_micros()
        );
        drop(curves);
        assert_eq!(pool.usage().live, base);
    }
}

fn window(bounds: Vector, n: u32, work: &mut Work<'_>) -> Result<[std::ops::Range<u32>; 2]> {
    let mut ranges = [0..0, 0..0];
    for (range, hull) in ranges.iter_mut().zip(bounds) {
        // 單次掃描，對各軸的每一格只收費一次。
        work.pay(usize::try_from(n).map_err(|_| Error::Limit)?)?;
        let mut start = n;
        let mut end = 0;
        for i in 0..n {
            if f64::from(i + 1) > hull.lo && f64::from(i) < hull.hi {
                start = start.min(i);
                end = i + 1;
            }
        }
        *range = start..end.max(start);
    }
    Ok(ranges)
}

fn axis(i: u32, s: f64, o: f64) -> Vector {
    let ends = if s > 0. { [i, i + 1] } else { [i + 1, i] };
    ends.map(|k| {
        I::at(f64::from(k))
            .sub(I::at(o))
            .mul(I::at(s.signum()))
            .div_positive(I::at(s.abs()))
    })
}

#[test]
fn folded_band_and_repeated_ink() {
    let p = |x, y| [I::at(x), I::at(y)];
    // t=u-1/4，B=(t,t²)，所有係數均可精確表示。
    let parabola = Polynomial([p(-0.25, 0.0625), p(1., -0.5), p(0., 1.), p(0., 0.)]);
    let h = 1. / 1024.;
    let cell = |x: f64| [I::at(x - h), I::at(x + h)];
    for method in [Method::Jacobian, Method::Distance] {
        let mut job = Job {
            method,
            radius2: I::ONE,
            work: Work {
                left: BUDGET,
                cancel: &AtomicBool::new(false),
            },
            nodes: 0,
            pixels: 0,
        };
        let ink = job
            .pixel(&[parabola, parabola], [cell(0.), cell(0.75)])
            .expect("折返聯集");
        assert_eq!(ink, 255);
        let mut pixel = [0; 4];
        for (color, coverage) in [([255, 0, 0, 255], 255), ([0, 0, 255, 255], ink)] {
            crate::render::blend::over(
                &mut pixel,
                crate::render::blend::Premul::rgba8(color).expect("原色"),
                coverage,
                Q::HALF,
                crate::content::BlendMode::Normal,
            )
            .expect("填色後只疊一次聯集");
        }
        assert_eq!(pixel, [64, 0, 128, 192]);
        assert_eq!(
            job.pixel(&[parabola], [cell(0.), cell(3.)]).expect("外部"),
            0
        );
        // B=(t²,t³-t), t=3u-3/2。兩個原像都落在開區間。
        let crossing = Polynomial([p(2.25, -1.875), p(-9., 17.25), p(9., -40.5), p(0., 27.)]);
        job.radius2 = I::at(1. / 256.);
        assert_eq!(
            job.pixel(&[crossing], [cell(1.), cell(0.)])
                .expect("自交聯集"),
            255
        );
        let cusp = Polynomial([p(0.75, -0.125), p(-3., 0.75), p(3., -1.5), p(0., 1.)]);
        assert_ne!(
            job.classify(cusp, [I { lo: -h, hi: h }; 2], I { lo: 0., hi: 1. }, 10)
                .expect("尖點"),
            State::Out
        );
    }
}
