//! 僅供架構驗證。偏移邊以原曲線、參數區間與法向代理表示。
use super::{BufferPool, ManagedVec, Matrix, PathSegment, Rc, Text, composition, inverse, push};
use crate::render::interval::Interval as I;
use crate::render::scan::Work;
use crate::{Error, Result};
use std::io::Write;
use std::sync::atomic::AtomicBool;

mod union;
pub(crate) use union::green;
pub(crate) use union::tree::probe;

const TOL: f64 = 1. / 65536.;
const EDGES: usize = 4096;
const BUDGET: usize = 196_608;
type Point = [f64; 2];
type Vector = [I; 2];
type Cubic = [Point; 4];

#[derive(Clone, Copy)]
struct Pair {
    index: usize,
    range: [f64; 2],
    normal: Cubic,
    error: f64,
}

fn mid(a: Vector, b: Vector) -> Vector {
    std::array::from_fn(|k| a[k].add(b[k]).mul(I::at(0.5)))
}

fn abs(a: I) -> f64 {
    a.lo.abs().max(a.hi.abs())
}

// 法向估計只用來選取候選係數。正確性由下方 Bernstein 係數另行證明。
fn candidate(d: [Vector; 3]) -> Option<Cubic> {
    let mut n = [[0.; 2]; 4];
    for (row, t) in n.iter_mut().zip([0., 1. / 3., 2. / 3., 1.]) {
        let [dx, dy] = std::array::from_fn(|k| {
            d[0][k].lo * (1. - t) * (1. - t) + 2. * d[1][k].lo * (1. - t) * t + d[2][k].lo * t * t
        });
        let len = dx.hypot(dy);
        if len == 0. || !len.is_finite() {
            return None;
        }
        *row = [-dy / len, dx / len];
    }
    let [start, b, c, end] = n;
    for i in 0..2 {
        n[1][i] = (-5. * start[i] + 18. * b[i] - 9. * c[i] + 2. * end[i]) / 6.;
        n[2][i] = (2. * start[i] - 9. * b[i] + 18. * c[i] - 5. * end[i]) / 6.;
    }
    Some(n)
}

fn dot(a: Vector, b: Vector) -> I {
    a[0].mul(b[0]).add(a[1].mul(b[1]))
}
fn ratio(a: i128, b: i128) -> I {
    I::integer(a).div_positive(I::integer(b))
}

fn certificate(d: [Vector; 3], n: Cubic, scale: I) -> Option<f64> {
    let n = n.map(|v| v.map(I::at));
    let mut norm = [I::ZERO; 7];
    let mut tangent = [I::ZERO; 6];
    let mut orientation = [I::ZERO; 6];
    let c3 = [1, 3, 3, 1];
    for (i, &v) in n.iter().enumerate() {
        for (j, &w) in n.iter().enumerate() {
            let k = i + j;
            let weight = ratio(c3[i] * c3[j], [1, 6, 15, 20, 15, 6, 1][k]);
            norm[k] = norm[k].add(dot(v, w).mul(weight));
        }
        for (j, &w) in d.iter().enumerate() {
            let k = i + j;
            let weight = ratio(c3[i] * [1, 2, 1][j], [1, 5, 10, 10, 5, 1][k]);
            tangent[k] = tangent[k].add(dot(v, w).mul(weight));
            orientation[k] = orientation[k].add(w[0].mul(v[1]).sub(w[1].mul(v[0])).mul(weight));
        }
    }
    let lower = orientation
        .iter()
        .map(|v| v.lo)
        .fold(f64::INFINITY, f64::min);
    let e = norm.iter().map(|v| abs(v.sub(I::ONE))).fold(0., f64::max);
    if lower <= 0. || e >= 1. {
        return None;
    }
    // 令法向代理為 aT+bN。det(D,P)>0 且 |P|≤1+e，
    // 所以 |a|≤max|D·P|(1+e)/min det，|b-1|≤e+a²。
    let a = I::at(tangent.into_iter().map(abs).fold(0., f64::max))
        .mul(I::ONE.add(I::at(e)))
        .div_positive(I::at(lower));
    let error = a.add(I::at(e)).add(a.mul(a)).mul(scale).hi;
    (error.is_finite() && error <= TOL).then_some(error)
}

struct Probe<'a> {
    pool: &'a Rc<BufferPool>,
    work: Work<'a>,
    pairs: ManagedVec<Pair>,
    scale: I,
    lines: usize,
    stationary: ManagedVec<(usize, Point)>,
}

impl<'a> Probe<'a> {
    fn new(
        pool: &'a Rc<BufferPool>,
        cancel: &'a AtomicBool,
        map: Matrix,
        radius: f64,
    ) -> Result<Self> {
        if !radius.is_finite()
            || radius <= 0.
            || map.0.iter().any(|x| !x.is_finite() || x.abs() > 1e8)
        {
            return Err(Error::InvalidGeometry);
        }
        let [a, b, c, d, ..] = map.0.map(|n| I::at(n.abs()));
        let row = a.add(c).hi.max(b.add(d).hi);
        let col = a.add(b).hi.max(c.add(d).hi);
        // 二範數不超過列和與行和兩者的最大值。
        let scale = I::at(row.max(col)).mul(I::at(radius));
        if scale.lo <= 0. || !scale.hi.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        Ok(Self {
            work: Work {
                left: BUDGET,
                cancel,
            },
            pool,
            pairs: ManagedVec::new(pool),
            scale,
            lines: 0,
            stationary: ManagedVec::new(pool),
        })
    }

    fn branch(&mut self, index: usize, d: [Vector; 3], range: [f64; 2], depth: u8) -> Result<()> {
        self.work.pay(1)?;
        if (self.lines + self.pairs.len()) * 2 >= EDGES {
            return Err(Error::Limit);
        }
        if let Some(normal) = candidate(d) {
            self.work.pay(28)?;
            if let Some(error) = certificate(d, normal, self.scale) {
                return push(
                    &mut self.pairs,
                    Pair {
                        index,
                        range,
                        normal,
                        error,
                    },
                    self.pool,
                );
            }
        }
        if depth == 24 {
            return Err(Error::Limit);
        }
        let [first, middle, last] = d;
        let left = mid(first, middle);
        let right = mid(middle, last);
        let m = mid(left, right);
        let [lo, hi] = range;
        let t = lo + (hi - lo) * 0.5;
        self.branch(index, [first, left, m], [lo, t], depth + 1)?;
        self.branch(index, [m, right, last], [t, hi], depth + 1)
    }

    #[expect(clippy::float_cmp, reason = "只接受逐座標完全重合的零導數")]
    fn curve(&mut self, index: usize, points: Cubic) -> Result<()> {
        self.work.pay(1)?;
        if points
            .iter()
            .flatten()
            .any(|v| !v.is_finite() || v.abs() > 1e8)
        {
            return Err(Error::InvalidGeometry);
        }
        if points.iter().all(|p| p == &points[0]) {
            // 常值曲段沒有方向，保留索引與位置供端帽及接角裁決。
            if self.stationary.len() >= EDGES {
                return Err(Error::Limit);
            }
            return push(&mut self.stationary, (index, points[0]), self.pool);
        }
        let [a, b, c]: [Vector; 3] = std::array::from_fn(|i| {
            std::array::from_fn(|k| I::at(points[i + 1][k]).sub(I::at(points[i][k])))
        });
        // 剝除端點的純量零因子，保留單側切向。內部駐點不跨越。
        let twice = |v: Vector| v.map(|x| x.mul(I::at(2.)));
        let d = match (points[0] == points[1], points[2] == points[3]) {
            (true, true) => [b; 3],
            (true, false) => [twice(b), mid(twice(b), c), c],
            (false, true) => [a, mid(a, twice(b)), twice(b)],
            (false, false) => [a, b, c],
        };
        self.branch(index, d, [0., 1.], 0)
    }
}

#[expect(clippy::float_cmp, reason = "閉合點必須完全重合")]
fn path(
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

pub(crate) fn measure(
    text: &Text,
    map: Matrix,
    dir: &std::path::Path,
    size: usize,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) {
    let style = &text.stroke_style;
    assert_eq!(text.mode, 2);
    assert!(style.dash.is_empty());
    let glyph = text.outline.as_ref().expect("輪廓");
    let user =
        composition(inverse(style.ctm).expect("反矩陣"), text.glyph_transform).expect("使用者映射");
    let device = composition(map, style.ctm).expect("裝置映射");
    let mut out =
        std::io::BufWriter::new(std::fs::File::create_new(dir.join("offset.txt")).expect("新檔"));
    let radius = style.width * 0.5;
    writeln!(out, "R {radius:?} {:?}", device.0).expect("變換");
    path(glyph.segments(), user, |i, kind, points| {
        writeln!(out, "{kind} {i} {points:?}").expect("來源");
        Ok(())
    })
    .expect("輪廓資料");
    let mut job = Probe::new(pool, cancel, device, radius).expect("正半徑");
    let mut failed_at = None;
    let result = path(glyph.segments(), user, |i, kind, points| {
        failed_at = Some(i);
        if kind == "C" {
            job.curve(i, points)?;
        } else {
            job.work.pay(1)?;
            if 2 * (job.lines + job.pairs.len()) >= EDGES {
                return Err(Error::Limit);
            }
            job.lines += 1;
        }
        failed_at = None;
        Ok(())
    });
    for pair in job.pairs.iter() {
        writeln!(
            out,
            "P {} {:?} {:?} {:?}",
            pair.index, pair.error, pair.range, pair.normal
        )
        .expect("包絡");
    }
    for (i, p) in job.stationary.iter() {
        writeln!(out, "Z {i} {p:?}").expect("退化段");
    }
    out.flush().expect("寫完證據");
    println!(
        "gid={:?} result={result:?} stop={failed_at:?} zero={} curves={} lines={} edges={} work={} peak={}",
        glyph.gid,
        job.stationary.len(),
        job.pairs.len(),
        job.lines,
        2 * (job.pairs.len() + job.lines),
        BUDGET - job.work.left,
        pool.usage().peak
    );
    drop(job);
    union::measure(glyph.segments(), user, device, radius, size, pool, cancel);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{BlendMode, FillRule};
    use crate::render::{blend, coverage::Rational as Q, scan};
    use std::sync::atomic::Ordering;

    const ID: Matrix = Matrix([1., 0., 0., 1., 0., 0.]);
    const ARCH: Cubic = [[0., 0.], [0., 1.], [1., 1.], [1., 0.]];

    #[test]
    fn stationary_cusp_and_mirrored_pen() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let mut job = Probe::new(&pool, &cancel, Matrix([-2., 0., 1., 3., 4., 7.]), 0.25)
            .expect("原型應成功");
        job.curve(0, [[2., 3.]; 4]).expect("原型應成功");
        assert_eq!(job.stationary.len(), 1);
        assert!(job.pairs.is_empty());
        job.curve(1, [[0., 0.], [0., 0.], [1., 0.], [1., 0.]])
            .expect("原型應成功");
        assert_eq!(job.pairs.len(), 1);
        // 使用者法向 (0,1) 經鏡射、剪切及非等比縮放後，偏移為 (1/4,3/4)。
        for [x, y] in job.pairs[0].normal {
            assert!(((-2. * x + y) * 0.25 - 0.25).abs() < TOL);
            assert!((3. * y * 0.25 - 0.75).abs() < TOL);
        }
        // t=1/2 有零導數，不得跨過尖點直接連接左右法向。
        let cusp = [[3., -1.], [-1., 1.], [-1., -1.], [3., 1.]];
        assert!(matches!(job.curve(2, cusp), Err(Error::Limit)));
        drop(job);
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn failure_and_cancel_return_pool() {
        let cancel = AtomicBool::new(false);
        let tiny = BufferPool::new(1);
        let mut denied = Probe::new(&tiny, &cancel, ID, 0.1).expect("原型應成功");
        assert!(matches!(denied.curve(0, ARCH), Err(Error::Limit)));
        drop(denied);
        assert_eq!(tiny.usage().live, 0);
        let pool = BufferPool::new(1 << 20);
        let mut job = Probe::new(&pool, &cancel, ID, 0.1).expect("原型應成功");
        job.curve(0, ARCH).expect("原型應成功");
        assert!(job.pairs.len() > 1);
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(job.curve(1, ARCH), Err(Error::Cancelled)));
        cancel.store(false, Ordering::Relaxed);
        job.work.left = 1;
        assert!(matches!(job.curve(2, ARCH), Err(Error::Limit)));
        drop(job);
        assert_eq!(pool.usage().live, 0);
        let mut retry = Probe::new(&pool, &cancel, ID, 0.1).expect("原型應成功");
        retry.curve(0, ARCH).expect("原型應成功");
        retry.lines = EDGES / 2 - retry.pairs.len();
        assert!(matches!(retry.curve(1, ARCH), Err(Error::Limit)));
    }

    // 軸對齊三次曲線的偏移為精確直線。用兩個包絡極值分別求聯集。
    fn crossing_mask(
        half: Q,
        work: usize,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<u8> {
        let low = Q::HALF.sub(half)?;
        let high = Q::HALF.add(half)?;
        let rectangle = |l, b, r, t| [[l, b], [r, b], [r, t], [l, t]];
        let horizontal = rectangle(Q::ZERO, low, Q::ONE, high);
        let vertical = rectangle(low, Q::ZERO, high, Q::ONE);
        let clip = rectangle(Q::ZERO, Q::ZERO, Q::HALF, Q::ONE);
        let layers = [
            scan::Layer {
                contours: &[&horizontal, &vertical],
                rule: FillRule::NonZero,
            },
            scan::Layer {
                contours: &[&clip],
                rule: FillRule::NonZero,
            },
        ];
        let settings = scan::Settings {
            width: 1,
            height: 1,
            edges: EDGES,
            levels: 128,
            work,
            sampling: scan::Sampling::Area,
        };
        Ok(scan::masked(&layers, settings, pool, cancel)?[0])
    }

    #[test]
    fn clipped_union_then_mode_two_alpha() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let mut job = Probe::new(&pool, &cancel, ID, 0.25).expect("原型應成功");
        let h = [[0., 0.5], [0.25, 0.5], [0.75, 0.5], [1., 0.5]];
        job.curve(0, h).expect("原型應成功");
        job.curve(1, h.map(|[x, y]| [y, x])).expect("原型應成功");
        assert_eq!(job.pairs.len(), 2);
        for (pair, axis) in job.pairs.iter().zip([[0., 1.], [-1., 0.]]) {
            assert!(pair.error <= TOL);
            for p in pair.normal {
                assert!((p[0] - axis[0]).abs() + (p[1] - axis[1]).abs() < TOL);
            }
        }
        // 聯集裁切後面積 3/8，兩個包絡均應量化為 96。
        for numerator in [16383, 16385] {
            assert_eq!(
                crossing_mask(
                    Q::new(numerator, 65536).expect("原型應成功"),
                    job.work.left / 2,
                    &pool,
                    &cancel
                )
                .expect("原型應成功"),
                96
            );
        }
        let mut pixel = [0; 4];
        for (color, mask) in [([255, 0, 0, 255], 255), ([0, 0, 255, 255], 96)] {
            blend::over(
                &mut pixel,
                blend::Premul::rgba8(color).expect("原型應成功"),
                mask,
                Q::HALF,
                BlendMode::Normal,
            )
            .expect("原型應成功");
        }
        assert_eq!(pixel, [104, 0, 48, 152]);
    }
}
