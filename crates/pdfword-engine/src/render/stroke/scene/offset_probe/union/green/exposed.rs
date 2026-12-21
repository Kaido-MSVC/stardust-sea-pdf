//! ADR-012。先證明外露，再將可用的有向邊送入列差分。未閉合時只量測。
use super::super::{
    Cubic,
    tree::{self, Curve, Node},
};
use super::{
    Arc, AtomicBool, Band, BufferPool, EDGES, Error, I, Job, ManagedVec, Matrix, Piece, Rc, Result,
    Text, UNIT, Vector, Work, abs, add, composition, coord, dot, halves, inverse, linear, path,
    push_charged, quantize, span, sub,
};
use crate::render::curve::simple::indexed::{activate, prefix};
const ID: Matrix = Matrix([1., 0., 0., 1., 0., 0.]);

#[derive(Clone, Copy)]
struct Edge {
    piece: Piece,
    bounds: Vector,
    sign: I,
}

#[derive(Default)]
struct Cost {
    build: usize,
    visibility: usize,
    local: usize,
    output: usize,
    unknown: usize,
    hidden: usize,
    removed: usize,
    visits: usize,
    active: usize,
    runs: usize,
}

struct Sweep<'a> {
    job: Job<'a>,
    map: Matrix,
    radius: f64,
    curves: ManagedVec<Curve>,
    nodes: ManagedVec<Node>,
    near: ManagedVec<usize>,
    edges: ManagedVec<Edge>,
    cost: Cost,
}

fn collect(
    nodes: &[Node],
    root: usize,
    id: usize,
    bounds: Vector,
    near: &mut ManagedVec<usize>,
    work: &mut Work<'_>,
) -> Result<()> {
    work.pay(1)?;
    let node = nodes[root];
    if tree::meets(node.bounds, bounds) {
        if let Some(children) = node.child {
            for child in children {
                collect(nodes, child, id, bounds, near, work)?;
            }
        } else if id != node.id {
            work.pay(1)?;
            near.push(node.id)?;
        }
    }
    Ok(())
}

// 片內速度同軸嚴格同號，曲率界成立才可消去所有人工截線。
fn regular(b: Band, t: I, depth: u8, work: &mut Work<'_>, cuts: &mut usize) -> Result<u8> {
    work.pay(1)?;
    if let Some(f) = b.frame(t) {
        if I::at(abs(f.k)).mul(I::at(b.radius)).hi < 1. {
            return Ok(u8::from(f.v[0].lo > 0.)
                | u8::from(f.v[0].hi < 0.) << 1
                | u8::from(f.v[1].lo > 0.) << 2
                | u8::from(f.v[1].hi < 0.) << 3);
        }
    }
    if depth == 0 {
        return Ok(0);
    }
    *cuts += 1;
    let [a, c] = halves(t);
    let first = regular(b, a, depth - 1, work, cuts)?;
    if first == 0 {
        return Ok(0);
    }
    Ok(first & regular(b, c, depth - 1, work, cuts)?)
}

#[derive(PartialEq, Eq)]
enum State {
    Outside,
    Inside,
    Unknown,
}

fn relation(other: Curve, p: Vector, radius: f64, work: &mut Work<'_>) -> Result<State> {
    work.pay(1)?;
    if !tree::meets(other.bounds, p) {
        return Ok(State::Outside);
    }
    let poly = other.poly;
    let r2 = I::at(radius).mul(I::at(radius));
    work.pay(1)?;
    let (delta, v, _) = poly.evaluate(UNIT, p);
    let g = dot(delta, v);
    if g.lo > 0. || g.hi < 0. || dot(delta, delta).lo > r2.hi {
        return Ok(State::Outside);
    }
    // 整個外框有共同的內部距離見證，端點異號保證最近點在內部。
    if dot(v, v).lo > 0. {
        work.pay(3)?;
        let mid = poly.evaluate(I::at(0.5), p).0;
        if poly.foot(0., p).lo > 0. && poly.foot(1., p).hi < 0. && dot(mid, mid).hi < r2.lo {
            return Ok(State::Inside);
        }
    }
    Ok(State::Unknown)
}

fn pixel(value: I, x: usize, y: usize) -> Result<u8> {
    if !value.lo.is_finite() || !value.hi.is_finite() || value.hi < 0. || value.lo > 1. {
        return Err(Error::InvalidGeometry);
    }
    let area = value.unit();
    if I::at(area.hi).sub(I::at(area.lo)).hi > 1. / 4096. {
        return Err(Error::Unsupported);
    }
    let byte = quantize(area)?.ok_or(Error::Unsupported)?;
    if byte != 0 {
        println!(
            "visible_cell x={} y={y} lo={} hi={} alpha=Some({byte})",
            x, area.lo, area.hi
        );
    }
    Ok(byte)
}

impl<'a> Sweep<'a> {
    fn new(
        pool: &'a Rc<BufferPool>,
        cancel: &'a AtomicBool,
        budget: usize,
        map: Matrix,
        radius: f64,
    ) -> Self {
        Self {
            job: Job::new(pool, cancel, budget),
            map,
            radius,
            curves: ManagedVec::new(pool),
            nodes: ManagedVec::new(pool),
            near: ManagedVec::new(pool),
            edges: ManagedVec::new(pool),
            cost: Cost::default(),
        }
    }

    fn source(&mut self, id: usize, kind: &str, points: Cubic) -> Result<()> {
        self.job.work.pay(2)?;
        if self.curves.len() >= EDGES {
            return Err(Error::Limit);
        }
        if points
            .iter()
            .flatten()
            .any(|x| !x.is_finite() || x.abs() > 1e8)
        {
            return Err(Error::InvalidGeometry);
        }
        let curve = tree::curve(points, kind, id, ID, self.radius, 4096)?;
        push_charged(
            &mut self.curves,
            curve,
            self.job.pool,
            &mut self.job.work.left,
        )
    }

    fn index(&mut self) -> Result<usize> {
        let n = self.curves.len();
        if n == 0 {
            return Err(Error::Unsupported);
        }
        self.nodes.reserve_total(n * 2 - 1)?;
        self.near.reserve_total(n)?;
        tree::build(&mut self.nodes, &self.curves, 0, &mut self.job.work)
    }

    fn save(&mut self, arc: Arc, t: I, sign: f64, depth: u8, p: Vector) -> Result<()> {
        if self.edges.len() >= EDGES {
            return Err(Error::Limit);
        }
        self.job.work.pay(3)?;
        let [.., x, y] = self.map.0;
        let offset = [I::at(x), I::at(y)];
        let bounds = add(linear(self.map, p), offset);
        let arc = match arc {
            Arc::Offset(b, s) => Arc::Offset(Band { map: self.map, ..b }, s),
            Arc::Cap(start, v) => {
                Arc::Cap(add(linear(self.map, start), offset), linear(self.map, v))
            }
        };
        let ends = [arc.at(I::at(t.lo))?.0, arc.at(I::at(t.hi))?.0];
        let edge = Edge {
            piece: Piece {
                arc,
                t,
                ends,
                depth,
            },
            bounds,
            sign: I::at(sign),
        };
        push_charged(
            &mut self.edges,
            edge,
            self.job.pool,
            &mut self.job.work.left,
        )
    }

    fn expose(&mut self, arc: Arc, t: I, sign: f64, depth: u8) -> Result<()> {
        self.job.work.pay(1)?;
        // 整段可由各子區間聯合證明，但整段速度的區間界仍可能跨零。
        if let Ok((p, _)) = arc.at(t) {
            let mut clear = true;
            for &id in self.near.iter() {
                match relation(self.curves[id], p, self.radius, &mut self.job.work)? {
                    State::Outside => (),
                    State::Inside => {
                        self.cost.hidden += 1;
                        return Ok(());
                    }
                    State::Unknown => clear = false,
                }
            }
            if clear {
                return self.save(arc, t, sign, depth, p);
            }
        }
        if depth == 3 {
            self.cost.unknown += 1;
            return Ok(());
        }
        let before = self.job.work.left;
        let result = halves(t)
            .into_iter()
            .try_for_each(|part| self.expose(arc, part, sign, depth + 1));
        if depth == 0 {
            self.cost.local += before - self.job.work.left;
        }
        result
    }

    fn boundary(&mut self, root: usize) -> Result<()> {
        for id in 0..self.curves.len() {
            let source = self.curves[id];
            let b = Band {
                map: ID,
                poly: source.poly,
                radius: self.radius,
            };
            let mut cuts = 0;
            if regular(b, UNIT, 3, &mut self.job.work, &mut cuts)? == 0 {
                self.cost.unknown += 1;
                continue;
            }
            self.cost.removed += 2 * cuts;
            self.near.truncate(0);
            collect(
                &self.nodes,
                root,
                id,
                source.bounds,
                &mut self.near,
                &mut self.job.work,
            )?;
            let r = self.radius;
            self.expose(Arc::Offset(b, -r), UNIT, 1., 0)?;
            self.expose(Arc::Offset(b, r), UNIT, -1., 0)?;
            for (u, sign) in [(0., -1.), (1., 1.)] {
                self.job.work.pay(1)?;
                let f = b.frame(I::at(u)).ok_or(Error::InvalidGeometry)?;
                let start = f.side(-r);
                self.expose(Arc::Cap(start, sub(f.side(r), start)), UNIT, sign, 0)?;
            }
        }
        Ok(())
    }

    fn row_edge(
        &mut self,
        e: &Edge,
        y: usize,
        start: usize,
        row: &mut [I],
        delta: &mut [I],
    ) -> Result<()> {
        self.job.work.pay(1)?;
        self.cost.active += 1;
        let yr = coord(y)?;
        let [a, b] = e.piece.ends.map(|q| q[1].sub(yr).unit());
        let cols = span(e.bounds[0], start + row.len());
        prefix(delta, cols.start - start, b.sub(a).mul(e.sign));
        for x in cols {
            let part = self.job.green(&e.piece, [coord(x)?, yr])?;
            row[x - start] = row[x - start].add(part.mul(e.sign));
        }
        Ok(())
    }

    fn scan(
        &mut self,
        dims: [usize; 2],
        mut emit: impl FnMut(usize, usize, usize, u8) -> Result<()>,
    ) -> Result<()> {
        let pool = self.job.pool;
        let mut lo = dims;
        let mut hi = [0, 0];
        for e in self.edges.iter() {
            self.job.work.pay(1)?;
            for axis in 0..2 {
                let r = span(e.bounds[axis], dims[axis]);
                lo[axis] = lo[axis].min(r.start);
                hi[axis] = hi[axis].max(r.end);
            }
        }
        let width = hi[0].saturating_sub(lo[0]);
        let height = hi[1].saturating_sub(lo[1]);
        let mut heads = ManagedVec::new(pool);
        let mut links = ManagedVec::new(pool);
        let mut row = ManagedVec::new(pool);
        let mut delta = ManagedVec::new(pool);
        self.job.work.pay(height + width * 2)?;
        heads.resize(height, None)?;
        row.resize(width, I::ZERO)?;
        delta.resize(width, I::ZERO)?;
        for (id, e) in self.edges.iter().enumerate() {
            self.job.work.pay(1)?;
            let r = span(e.bounds[1], dims[1]);
            activate(
                id,
                r.start - lo[1]..r.end - lo[1],
                &mut heads,
                &mut links,
                pool,
                &mut self.job.work,
            )?;
        }
        let [a, b, c, d, ..] = self.map.0.map(I::at);
        let det = a.mul(d).sub(b.mul(c));
        let sign = if det.lo > 0. {
            I::ONE
        } else if det.hi < 0. {
            I::at(-1.)
        } else {
            return Err(Error::InvalidGeometry);
        };
        let complete = self.cost.unknown == 0;
        for (y, &head) in (lo[1]..hi[1]).zip(heads.iter()) {
            self.job.work.pay(1)?;
            let mut next = head;
            while let Some(i) = next {
                let entry = links[i];
                let edge = self.edges[entry.id];
                self.row_edge(&edge, y, lo[0], &mut row, &mut delta)?;
                next = entry.next;
            }
            let mut sum = I::ZERO;
            let mut last = 0;
            let mut end = width;
            for x in (0..width).rev() {
                self.job.work.pay(1)?;
                self.cost.visits += 1;
                sum = sum.add(delta[x]);
                let value = sum.add(row[x]).mul(sign);
                row[x] = I::ZERO;
                delta[x] = I::ZERO;
                if !complete {
                    continue;
                }
                self.job.work.pay(1)?;
                self.cost.output += 1;
                let byte = pixel(value, lo[0] + x, y)?;
                if byte != last {
                    if last != 0 {
                        self.run(&mut emit, y, lo[0] + x + 1, lo[0] + end, last)?;
                    }
                    last = byte;
                    end = x + 1;
                }
            }
            if last != 0 {
                self.run(&mut emit, y, lo[0], lo[0] + end, last)?;
            }
        }
        if complete {
            crate::syntax::object::cancelled(self.job.work.cancel)?;
            Ok(())
        } else {
            Err(Error::Unsupported)
        }
    }

    fn run(
        &mut self,
        emit: &mut impl FnMut(usize, usize, usize, u8) -> Result<()>,
        y: usize,
        start: usize,
        end: usize,
        a: u8,
    ) -> Result<()> {
        self.job.work.pay(1)?;
        self.cost.output += 1;
        self.cost.runs += 1;
        emit(y, start, end, a)
    }
}

pub(super) fn measure(
    text: &Text,
    map: Matrix,
    dims: [usize; 2],
    budget: usize,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) {
    let glyph = text.outline.as_ref().expect("實檔輪廓");
    let style = &text.stroke_style;
    assert!(text.mode == 2 && style.width > 0. && style.dash.is_empty());
    let mut s = Sweep::new(pool, cancel, budget, ID, style.width * 0.5);
    let result = (|| {
        s.job.work.pay(3 + glyph.segments().len())?;
        let user = composition(inverse(style.ctm)?, text.glyph_transform)?;
        s.map = composition(map, style.ctm)?;
        if s.radius > 1e8 || s.map.0.iter().any(|x| !x.is_finite() || x.abs() > 1e8) {
            return Err(Error::InvalidGeometry);
        }
        path(glyph.segments(), user, |id, kind, points| {
            s.source(id, kind, points)
        })?;
        let root = s.index()?;
        s.cost.build = budget - s.job.work.left;
        let boundary = s.boundary(root);
        s.cost.visibility = budget - s.job.work.left - s.cost.build - s.cost.local;
        boundary?;
        s.scan(dims, |_, _, _, _| Ok(()))
    })();
    let used = budget - s.job.work.left;
    let c = &mut s.cost;
    if c.build == 0 {
        c.build = used;
    }
    let sweep = used - c.build - c.visibility - c.local - c.output;
    println!(
        "exposed gid={} dim={}x{} budget={budget} result={result:?} used={used} build={} visibility={} local={} sweep={sweep} green={} midpoint={} output={} sources={} removed={} edges={} hidden={} unknown={} active={} visits={} runs={} peak={}",
        glyph.gid,
        dims[0],
        dims[1],
        c.build,
        c.visibility,
        c.local,
        s.job.integral,
        s.job.refined,
        c.output,
        s.curves.len(),
        c.removed,
        s.edges.len(),
        c.hidden,
        c.unknown,
        c.active,
        c.visits,
        c.runs,
        pool.usage().peak
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    const LIMIT: usize = super::super::super::BUDGET;
    const CURVE: Cubic = [[0., 0.], [1., 0.], [2., 0.5], [3., 1.5]];
    const MAP: Matrix = Matrix([1., 0., 0., 0.25, 0.5, 1.25]);

    #[test]
    fn whole_mask() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut s = Sweep::new(&pool, &cancel, LIMIT, MAP, 0.125);
        s.source(0, "C", CURVE).expect("弧");
        let root = s.index().expect("索引");
        s.boundary(root).expect("外露邊");
        let mut mask = [[0; 6]; 3];
        s.scan([6, 3], |y, start, end, a| {
            mask[y][start..end].fill(a);
            Ok(())
        })
        .expect("整列");
        assert_eq!(mask, [[0; 6], [8, 17, 19, 11, 0, 0], [0; 6]]);
        println!(
            "visible_mask={mask:?} used={} output={} runs={} peak={}",
            LIMIT - s.job.work.left,
            s.cost.output,
            s.cost.runs,
            pool.usage().peak
        );
    }

    #[test]
    fn disjoint_prefix_and_reflection() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut s = Sweep::new(
            &pool,
            &cancel,
            LIMIT,
            Matrix([-1., 0., 1., 2., 6.25, 1.]),
            0.125,
        );
        for (id, x) in [0., 4.].into_iter().enumerate() {
            s.source(id, "L", [[x, 0.], [x, 0.], [x + 3., 0.], [x + 3., 0.]])
                .expect("線");
        }
        let root = s.index().expect("索引");
        s.boundary(root).expect("分離");
        let mut mask = [[0; 8]; 3];
        s.scan([8, 3], |y, start, end, a| {
            mask[y][start..end].fill(a);
            Ok(())
        })
        .expect("差分");
        assert_eq!(
            mask,
            [
                [64, 64, 12, 52, 64, 64, 12, 0],
                [64, 64, 20, 44, 64, 64, 20, 0],
                [0; 8]
            ]
        );
    }

    #[test]
    fn hidden_overlap_and_fold_block_output() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut s = Sweep::new(&pool, &cancel, LIMIT, ID, 1.);
        for (id, y) in [0., 0.5].into_iter().enumerate() {
            s.source(id, "L", [[0., y], [0., y], [2., y], [2., y]])
                .expect("重疊線");
        }
        s.source(
            2,
            "C",
            [
                [-0.25, 0.0625],
                [1. / 12., -5. / 48.],
                [5. / 12., 0.0625],
                [0.75, 0.5625],
            ],
        )
        .expect("折返");
        s.source(3, "C", [[1., 0.]; 4]).expect("常值段");
        let root = s.index().expect("索引");
        s.boundary(root).expect("分類");
        assert!(s.cost.unknown >= 2 && s.cost.hidden > 0);
        assert_eq!(
            s.scan([3, 3], |_, _, _, _| Err(Error::InvalidGeometry)),
            Err(Error::Unsupported)
        );
        assert_eq!(s.cost.output, 0);
    }

    #[test]
    fn stop_in_output() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut s = Sweep::new(&pool, &cancel, LIMIT, MAP, 0.125);
        s.source(0, "C", CURVE).expect("弧");
        let root = s.index().expect("索引");
        s.boundary(root).expect("外露邊");
        let mut start = None;
        let result = s.scan([6, 3], |_, _, _, _| {
            assert!(start.is_none(), "不得繼續輸出");
            start = Some(Instant::now());
            cancel.store(true, Ordering::Release);
            Ok(())
        });
        println!(
            "visible_cancel_ns={}",
            start.expect("已觸發取消").elapsed().as_nanos()
        );
        assert_eq!(result, Err(Error::Cancelled));
        drop(s);
        assert_eq!(pool.usage().live, 0);
    }
}
