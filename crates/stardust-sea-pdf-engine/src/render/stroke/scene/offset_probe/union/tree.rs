//! C3 內部覆蓋證明。以區間樹篩選兩個相鄰像素可重用的根區間。
//! 只能提供聯集下界，未證明的格子不得交付為透明。
use super::super::{Text, composition, inverse};
use super::{
    AtomicBool, BUDGET, BufferPool, Cubic, EDGES, Error, I, ManagedVec, Matrix, Polynomial, Rc,
    Result, Vector, Work, dot, path, push,
};
use std::io::Write;

const GRID: u32 = 128;
type Cell = [u32; 3];

#[derive(Clone, Copy)]
pub(super) struct Curve {
    source: usize,
    pub(super) poly: Polynomial,
    pub(super) bounds: Vector,
    seed: [u32; 2],
}

#[derive(Clone, Copy)]
pub(super) struct Node {
    pub(super) bounds: Vector,
    pub(super) child: Option<[usize; 2]>,
    pub(super) id: usize,
}

pub(super) fn build(
    nodes: &mut ManagedVec<Node>,
    curves: &[Curve],
    start: usize,
    work: &mut Work<'_>,
) -> Result<usize> {
    work.pay(1)?;
    let mid = curves.len() / 2;
    let (bounds, child) = if mid == 0 {
        (curves[0].bounds, None)
    } else {
        let a = build(nodes, &curves[..mid], start, work)?;
        let b = build(nodes, &curves[mid..], start + mid, work)?;
        (
            std::array::from_fn(|i| I {
                lo: nodes[a].bounds[i].lo.min(nodes[b].bounds[i].lo),
                hi: nodes[a].bounds[i].hi.max(nodes[b].bounds[i].hi),
            }),
            Some([a, b]),
        )
    };
    let id = nodes.len();
    nodes.push(Node {
        bounds,
        child,
        id: start,
    })?;
    Ok(id)
}

pub(super) fn meets(a: Vector, b: Vector) -> bool {
    (0..2).all(|i| a[i].hi >= b[i].lo && a[i].lo <= b[i].hi)
}

#[derive(Clone, Copy)]
struct Root {
    index: usize,
    range: I,
}

struct Tree<'a> {
    curves: ManagedVec<Curve>,
    nodes: ManagedVec<Node>,
    active: ManagedVec<Root>,
    proofs: ManagedVec<Proof>,
    work: Work<'a>,
    device: Matrix,
    radius2: I,
    rows: usize,
    queries: usize,
    roots: usize,
    cells: usize,
}

#[derive(Clone, Copy)]
struct Proof {
    cell: Cell,
    source: usize,
    t: f64,
    range: I,
}

fn interval(device: Matrix, [x, y, w]: Cell, height: u32) -> Vector {
    let [sx, _, _, sy, ox, oy] = device.0;
    [(x, w, sx, ox), (y, height, sy, oy)].map(|(v, n, s, o)| {
        I {
            lo: f64::from(v) / f64::from(GRID),
            hi: f64::from(v + n) / f64::from(GRID),
        }
        .sub(I::at(o))
        .mul(I::at(s.signum()))
        .div_positive(I::at(s.abs()))
    })
}

fn bracket(poly: Polynomial, p: Vector, t: I) -> bool {
    let (_, v, _) = poly.evaluate(t, p);
    v.iter().any(|i| i.lo > 0. || i.hi < 0.)
        && poly.foot(t.lo, p).lo > 0.
        && poly.foot(t.hi, p).hi < 0.
}

impl Tree<'_> {
    fn report(&mut self, size: u32, gid: u32, pool: &Rc<BufferPool>, base: usize) -> Result<usize> {
        let mut last = [0; 5];
        let full = self.full(size, &mut last, pool);
        println!(
            "bands size={size} gid={:?} result={full:?} last={last:?} nodes={} rows={} queries={} work={} live={} roots={} cells={}",
            gid,
            self.nodes.len(),
            self.rows,
            self.queries,
            BUDGET - self.work.left,
            pool.usage().live - base,
            self.roots,
            self.cells
        );
        full
    }

    // 對每個可能的足點使用平均值定理。導數區間含零時保留所有折返根。
    fn restrict(&mut self, root: Root, p: Vector) -> Result<Option<Root>> {
        self.work.pay(1)?;
        let curve = self.curves[root.index];
        if !meets(curve.bounds, p) {
            return Ok(None);
        }
        let mut t = root.range;
        for _ in 0..3 {
            self.work.pay(1)?;
            let (q, v, a) = curve.poly.evaluate(t, p);
            let g = dot(q, v);
            if g.lo > 0. || g.hi < 0. || dot(q, q).lo > self.radius2.hi {
                return Ok(None);
            }
            let d = dot(v, v).sub(dot(q, a));
            let sign = if d.lo > 0. {
                1.
            } else if d.hi < 0. {
                -1.
            } else {
                break;
            };
            self.work.pay(1)?;
            let m = t.lo + (t.hi - t.lo) * 0.5;
            let numerator = curve.poly.foot(m, p).mul(I::at(sign));
            let divisor = if sign > 0. {
                d
            } else {
                I {
                    lo: -d.hi,
                    hi: -d.lo,
                }
            };
            let bound = I::at(m).add(numerator.div_positive(divisor));
            t.lo = t.lo.max(bound.lo);
            t.hi = t.hi.min(bound.hi);
            if t.lo > t.hi {
                return Ok(None);
            }
        }
        Ok(Some(Root { range: t, ..root }))
    }

    fn query(&mut self, index: usize, row: Vector) -> Result<()> {
        self.work.pay(1)?;
        let node = self.nodes[index];
        if !meets(node.bounds, row) {
            return Ok(());
        }
        if let Some([a, b]) = node.child {
            self.query(a, row)?;
            return self.query(b, row);
        }
        let curve = self.curves[node.id];
        // 只要整段 g 不含零，即可從這對像素共同的參數區間刪除該半段。
        let mut range = I { lo: 0., hi: 1. };
        for _ in 0..5 {
            self.work.pay(2)?;
            let m = range.lo + (range.hi - range.lo) * 0.5;
            let possible = |t| {
                let (q, v, _) = curve.poly.evaluate(t, row);
                let g = dot(q, v);
                g.lo <= 0. && g.hi >= 0.
            };
            match (
                possible(I {
                    lo: range.lo,
                    hi: m,
                }),
                possible(I {
                    lo: m,
                    hi: range.hi,
                }),
            ) {
                (false, false) => return Ok(()),
                (false, true) => range.lo = m,
                (true, false) => range.hi = m,
                (true, true) => break,
            }
        }
        self.active.push(Root {
            index: node.id,
            range,
        })
    }

    // g 左正右負保證平方距離在開區間內取最小值。取樣點只供距離上界，
    // 整個參數區間至少有一個速度分量嚴格同號，排除零導數假根。
    fn witness(&mut self, root: Root, p: Vector, cell: Cell) -> Result<bool> {
        let curve = self.curves[root.index];
        let mid = root.range.lo + (root.range.hi - root.range.lo) * 0.5;
        // 折返根可能在整段端點同號的情況下成對出現。
        // 子區間只用來證明存在，找不到見證仍保留未知。
        for range in [
            root.range,
            I {
                lo: root.range.lo,
                hi: mid,
            },
            I {
                lo: mid,
                hi: root.range.hi,
            },
        ] {
            self.work.pay(3)?;
            if bracket(curve.poly, p, range) && self.near(curve, p, cell, range)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn near(&mut self, curve: Curve, p: Vector, cell: Cell, original: I) -> Result<bool> {
        let mut range = original;
        for _ in 0..9 {
            self.work.pay(1)?;
            let t = range.lo + (range.hi - range.lo) * 0.5;
            let (q, v, _) = curve.poly.evaluate(I::at(t), p);
            if dot(q, q).hi <= self.radius2.lo {
                if self.proofs.len() >= EDGES {
                    return Err(Error::Limit);
                }
                self.proofs.push(Proof {
                    cell,
                    source: curve.source,
                    t,
                    range: original,
                })?;
                return Ok(true);
            }
            let g = dot(q, v);
            if g.lo + g.hi > 0. {
                range.lo = t;
            } else {
                range.hi = t;
            }
        }
        Ok(false)
    }

    fn cover(&mut self, cell: Cell, min_side: u32, goal: u32) -> Result<u32> {
        self.work.pay(1)?;
        let [x, y, s] = cell;
        let p = interval(self.device, cell, s);
        let mut pending = false;
        for i in 0..self.active.len() {
            self.work.pay(1)?;
            let root = self.active[i];
            let curve = self.curves[root.index];
            if !meets(curve.bounds, p) {
                continue;
            }
            pending = true;
            if self.witness(root, p, cell)? {
                return Ok(s * s);
            }
        }
        if !pending || s <= min_side {
            return Ok(0);
        }
        let h = s / 2;
        let mut covered = 0;
        for dx in [0, h] {
            for dy in [0, h] {
                let part = self.cover([x + dx, y + dy, h], min_side, goal - covered)?;
                covered += part;
                if covered >= goal || (min_side > 1 && part < h * h) {
                    return Ok(covered);
                }
            }
        }
        Ok(covered)
    }

    // 整個法向帶的雙側證明。根區間只在同列重用，子格不可被重複加總。
    fn classify_cell(&mut self, square: [f64; 3]) -> Result<super::State> {
        use super::{Job, Method, State};
        self.work.pay(1)?;
        let [x0, y0, side] = square;
        let [sx, _, _, sy, tx, ty] = self.device.0;
        let cell = [(x0, sx, tx), (y0, sy, ty)].map(|(v, s, o)| {
            I {
                lo: v,
                hi: v + side,
            }
            .sub(I::at(o))
            .mul(I::at(s.signum()))
            .div_positive(I::at(s.abs()))
        });
        self.cells += 1;
        let mut uncertain = false;
        for root in self.active.iter() {
            self.work.pay(1)?;
            let curve = self.curves[root.index];
            if !meets(curve.bounds, cell) {
                continue;
            }
            let mut job = Job {
                work: Work {
                    left: self.work.left,
                    cancel: self.work.cancel,
                    doubts: crate::render::scan::Doubts::default(),
                },
                method: Method::Distance,
                radius2: self.radius2,
                nodes: 0,
                pixels: 0,
            };
            let before = job.work.left;
            let state = job.classify(curve.poly, cell, root.range, 6);
            self.roots += before - job.work.left;
            self.work.left = job.work.left;
            match state? {
                State::In => return Ok(State::In),
                State::Out => {}
                State::Unknown => uncertain = true,
            }
        }
        Ok(if uncertain {
            State::Unknown
        } else {
            State::Out
        })
    }

    fn full(&mut self, size: u32, last: &mut [u64; 5], pool: &Rc<BufferPool>) -> Result<usize> {
        use super::State;
        let mut row = ManagedVec::new(pool);
        row.reserve_total(self.curves.len())?;
        let mut pending = ManagedVec::new(pool);
        let mut next = ManagedVec::new(pool);
        if self.curves.is_empty() {
            return Err(Error::Unsupported);
        }
        let root = build(&mut self.nodes, &self.curves, 0, &mut self.work)?;
        let mut nonzero = 0;
        for y in 0..size {
            self.rows += 1;
            self.active.truncate(0);
            self.query(
                root,
                interval(self.device, [0, y * GRID, size * GRID], GRID),
            )?;
            if self.active.is_empty() {
                continue;
            }
            // 列索引給出保守的裝置水平範圍，負比例亦適用。
            let [sx, _, _, _, tx, _] = self.device.0;
            let mut left = f64::from(size);
            let mut right = 0.0_f64;
            for item in self.active.iter() {
                self.work.pay(1)?;
                let x = self.curves[item.index].bounds[0]
                    .mul(I::at(sx))
                    .add(I::at(tx));
                left = left.min(x.lo);
                right = right.max(x.hi);
            }
            std::mem::swap(&mut row, &mut self.active);
            for x in 0..size {
                self.work.pay(1)?;
                if f64::from(x + 1) < left || f64::from(x) > right {
                    continue;
                }
                self.active.truncate(0);
                let p = interval(self.device, [x * GRID, y * GRID, GRID], GRID);
                for &candidate in row.iter() {
                    if let Some(root) = self.restrict(candidate, p)? {
                        self.active.push(root)?;
                    }
                }
                if self.active.is_empty() {
                    continue;
                }
                self.queries += 1;
                let pixel = [f64::from(x), f64::from(y), 1.];
                *last = [u64::from(x), u64::from(y), 0, 1, 1];
                self.work.pay(1)?;
                pending.truncate(0);
                push(&mut pending, pixel, pool)?;
                let mut low = 0u64;
                for depth in 0..=16 {
                    next.truncate(0);
                    low *= 4;
                    let mut unknown = 0;
                    for &square in pending.iter() {
                        match self.classify_cell(square)? {
                            State::In => low += 1,
                            State::Out => (),
                            State::Unknown => {
                                unknown += 1;
                                if depth == 16 {
                                    return Err(Error::Limit);
                                }
                                let [a, b, s] = square;
                                let half = s * 0.5;
                                for u in [a, a + half] {
                                    for v in [b, b + half] {
                                        self.work.pay(1)?;
                                        if next.len() == next.capacity() {
                                            self.work.pay(next.len())?;
                                        }
                                        push(&mut next, [u, v, half], pool)?;
                                    }
                                }
                            }
                        }
                    }
                    let high = low + unknown;
                    let scale = 1u64 << (2 * depth);
                    *last = [u64::from(x), u64::from(y), low, high, scale];
                    let quantize = |n| (510 * n + scale) / (2 * scale);
                    if unknown * 4096 <= scale && quantize(low) == quantize(high) {
                        nonzero += usize::from(quantize(low) > 0);
                        break;
                    }
                    std::mem::swap(&mut pending, &mut next);
                }
            }
        }
        Ok(nonzero)
    }

    fn search(&mut self, size: u32) -> Result<([u32; 2], u32)> {
        if self.curves.is_empty() {
            return Err(Error::Unsupported);
        }
        let root = build(&mut self.nodes, &self.curves, 0, &mut self.work)?;
        for index in 0..self.curves.len() {
            let [cx, y] = self.curves[index].seed;
            let left = cx.min(size - 2);
            self.rows += 1;
            self.active.truncate(0);
            self.query(
                root,
                interval(self.device, [left * GRID, y * GRID, 2 * GRID], GRID),
            )?;
            for x in [cx, if cx == left { left + 1 } else { left }] {
                self.queries += 1;
                self.proofs.truncate(0);
                // 墨色見證只回答 A8 是否非零。4096 另要求整格皆在聯集內。
                let goal = if size >= 4096 {
                    GRID * GRID
                } else {
                    (GRID * GRID).div_ceil(510)
                };
                let count = self.cover(
                    [x * GRID, y * GRID, GRID],
                    if size >= 4096 { 4 } else { 1 },
                    goal,
                )?;
                if count == GRID * GRID || (size < 4096 && count * 510 >= GRID * GRID) {
                    return Ok(([x, y], count));
                }
            }
        }
        Err(Error::Limit)
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    reason = "種子位置裁在已驗證的畫布內，只用來決定搜尋順序"
)]
pub(super) fn curve(
    points: Cubic,
    kind: &str,
    source: usize,
    device: Matrix,
    radius: f64,
    size: u32,
) -> Result<Curve> {
    let poly = Polynomial::from_points(points, kind);
    let center = poly.evaluate(I::at(0.5), [I::ZERO; 2]).0.map(|i| -i.lo);
    let seed = device
        .point(center)?
        .map(|v| v.floor().clamp(0., f64::from(size - 1)) as u32);
    let bounds = std::array::from_fn(|i| {
        I {
            lo: points.iter().map(|p| p[i]).fold(f64::INFINITY, f64::min),
            hi: points
                .iter()
                .map(|p| p[i])
                .fold(f64::NEG_INFINITY, f64::max),
        }
        .add(I {
            lo: -radius,
            hi: radius,
        })
    });
    Ok(Curve {
        source,
        poly,
        bounds,
        seed,
    })
}

pub(crate) fn probe(
    text: &Text,
    map: Matrix,
    dir: &std::path::Path,
    size: usize,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) {
    let style = &text.stroke_style;
    let glyph = text.outline.as_ref().expect("實檔輪廓");
    let user =
        composition(inverse(style.ctm).expect("可逆"), text.glyph_transform).expect("使用者空間");
    let device = composition(map, style.ctm).expect("裝置映射");
    let radius = style.width * 0.5;
    let size = u32::try_from(size).expect("測試尺寸");
    let mut file =
        std::io::BufWriter::new(std::fs::File::create_new(dir.join("ink.txt")).expect("新證據"));
    writeln!(file, "R {radius:?} {:?}", device.0).expect("裝置");
    let mut tree = Tree {
        curves: ManagedVec::new(pool),
        nodes: ManagedVec::new(pool),
        active: ManagedVec::new(pool),
        proofs: ManagedVec::new(pool),
        work: Work {
            left: BUDGET,
            cancel,
            doubts: crate::render::scan::Doubts::default(),
        },
        device,
        radius2: I::at(radius).mul(I::at(radius)),
        rows: 0,
        queries: 0,
        roots: 0,
        cells: 0,
    };
    let base = pool.usage().live;
    let result = (|| -> Result<_> {
        let [sx, b, c, sy, _, _] = device.0;
        if !(2..=4096).contains(&size)
            || !style.dash.is_empty()
            || b != 0.
            || c != 0.
            || sx.abs().min(sy.abs()) < 1e-8
            || !(1e-8..=1e8).contains(&radius)
            || device.0.iter().any(|x| !x.is_finite() || x.abs() > 1e8)
        {
            return Err(Error::Unsupported);
        }
        tree.work.pay(glyph.segments().len())?;
        path(glyph.segments(), user, |i, kind, points| {
            tree.work.pay(1)?;
            if tree.curves.len() >= EDGES
                || points
                    .iter()
                    .flatten()
                    .any(|v| !v.is_finite() || v.abs() > 1e8)
            {
                return Err(Error::Limit);
            }
            writeln!(file, "{kind} {i} {points:?}").expect("原始曲段");
            if tree.curves.len() == tree.curves.capacity() {
                tree.work.pay(tree.curves.len())?;
            }
            push(
                &mut tree.curves,
                curve(points, kind, i, device, radius, size)?,
                pool,
            )
        })?;
        tree.nodes.reserve_total(tree.curves.len() * 2)?;
        tree.active.reserve_total(tree.curves.len())?;
        if std::env::var_os("P3_FULL_BANDS").is_some() {
            let full = tree.report(size, glyph.gid, pool, base);
            return full.map(|_| ([0, 0], 0));
        }
        tree.proofs.reserve_total(EDGES)?;
        tree.search(size)
    })();
    if std::env::var_os("P3_FULL_BANDS").is_some() {
        file.flush().expect("來源曲段");
        return;
    }
    if let Ok(([x, y], count)) = result {
        writeln!(file, "P {x} {y} {count}").expect("面積");
        for proof in tree.proofs.iter() {
            writeln!(
                file,
                "W {} {:?} {} {} {}",
                proof.source, proof.cell, proof.range.lo, proof.range.hi, proof.t
            )
            .expect("見證");
        }
    }
    file.flush().expect("儲存");
    println!(
        "C3 size={size} gid={:?} ink={result:?} nodes={} rows={} queries={} proofs={} work={} live={} full=unsupported",
        glyph.gid,
        tree.nodes.len(),
        tree.rows,
        tree.queries,
        tree.proofs.len(),
        BUDGET - tree.work.left,
        pool.usage().live - base
    );
}

#[test]
fn folded_pixel_is_inside() {
    let p = |x, y| [I::at(x), I::at(y)];
    let curve = Polynomial([p(-0.25, 0.0625), p(1., -0.5), p(0., 1.), p(0., 0.)]);
    let h = 1. / 1024.;
    let cell = [
        I { lo: -h, hi: h },
        I {
            lo: 0.75 - h,
            hi: 0.75 + h,
        },
    ];
    let range = I { lo: 0.5, hi: 1. };
    assert!(bracket(curve, cell, range));
    let q = curve.evaluate(I::at(0.75), cell).0;
    assert!(dot(q, q).hi < 1.);
    let pool = BufferPool::new(1 << 20);
    let cancel = AtomicBool::new(false);
    let mut tree = Tree {
        curves: ManagedVec::new(&pool),
        nodes: ManagedVec::new(&pool),
        active: ManagedVec::new(&pool),
        proofs: ManagedVec::new(&pool),
        work: Work {
            left: BUDGET,
            cancel: &cancel,
            doubts: crate::render::scan::Doubts::default(),
        },
        device: Matrix([512., 0., 0., 512., 0.5, -383.5]),
        radius2: I::ONE,
        rows: 0,
        queries: 0,
        roots: 0,
        cells: 0,
    };
    for source in 0..2 {
        tree.curves
            .push(Curve {
                source,
                poly: curve,
                bounds: [I { lo: -2., hi: 2. }; 2],
                seed: [0; 2],
            })
            .expect("重疊筆畫");
    }
    let (position, inside) = tree.search(4096).expect("聯集");
    assert_eq!(position, [0, 0]);
    assert_eq!(inside, GRID * GRID);
    assert_eq!(tree.proofs.len(), 1);
    // 同一批根的雙側面積證明，解析反例整格皆被兩段重疊覆蓋。
    assert_eq!(tree.classify_cell([0., 0., 1.]), Ok(super::State::In));
    tree.nodes.truncate(0);
    let mut last = [0; 5];
    assert_eq!(tree.full(1, &mut last, &pool), Ok(1));
    assert_eq!(last, [0, 0, 1, 1, 1]);
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(tree.search(128), Err(Error::Cancelled)));
    drop(tree);
    assert_eq!(pool.usage().live, 0);
}
