//! 曲邊掃描。弦用於活動邊積分，原曲線與弦之間的凸包誤差另行取界。
pub(in crate::render) mod simple;

use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::FillRule;
use crate::{Error, Result};

use super::coverage::Rational as Q;
use super::interval::{Interval as I, up};
use super::scan::{Doubt, Layer, Point, Sampling, Settings, Work};
use super::storage::{push, push_charged};
use super::stroke::section::fill;

const BITS: u32 = 27;
const UNIT: i64 = 1 << BITS;
const SCALE: f64 = 134_217_728.;
// 端點差至多 2^41。直線常數與另一線方向項相乘後仍可用 i128 表示。
const COORD_LIMIT: i64 = 1 << 40;
const DEPTH: u8 = 24;

#[derive(Clone, Copy)]
pub(super) struct Cubic {
    pub(super) end: usize,
    pub(super) inner: [Point; 2],
}

#[derive(Clone, Copy)]
pub(super) struct Shape<'a> {
    pub(super) layer: Layer<'a>,
    pub(super) curves: &'a [Cubic],
}

/// 呼叫端對輪廓關係的所知。只決定是否先嘗試單純輪廓的證明，不影響結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Topology {
    Unknown,
    Overlapping,
}

#[derive(Clone, Copy)]
struct Knot {
    lo: [i64; 2],
    hi: [i64; 2],
}

impl Knot {
    fn new(point: Point) -> Result<Self> {
        let [x, y] = [point[0].grid(BITS)?, point[1].grid(BITS)?];
        if x.into_iter()
            .chain(y)
            .any(|n| !(-COORD_LIMIT..=COORD_LIMIT).contains(&n))
        {
            return Err(Error::Limit);
        }
        Ok(Self {
            lo: [x[0], y[0]],
            hi: [x[1], y[1]],
        })
    }

    fn mid(self, other: Self) -> Self {
        Self {
            lo: std::array::from_fn(|i| (self.lo[i] + other.lo[i]).div_euclid(2)),
            hi: std::array::from_fn(|i| (self.hi[i] + other.hi[i] + 1).div_euclid(2)),
        }
    }
}

#[derive(Clone, Copy)]
struct Rect {
    lo: [i64; 2],
    hi: [i64; 2],
}

impl Rect {
    fn hull(points: &[Knot]) -> Self {
        let mut bounds = Self {
            lo: [i64::MAX; 2],
            hi: [i64::MIN; 2],
        };
        for point in points {
            for i in 0..2 {
                bounds.lo[i] = bounds.lo[i].min(point.lo[i]);
                bounds.hi[i] = bounds.hi[i].max(point.hi[i]);
            }
        }
        bounds
    }

    fn intersect(self, rhs: Self) -> Self {
        Self {
            lo: std::array::from_fn(|i| self.lo[i].max(rhs.lo[i])),
            hi: std::array::from_fn(|i| self.hi[i].min(rhs.hi[i])),
        }
    }

    fn pixels(self, axis: usize) -> std::ops::Range<usize> {
        // 呼叫端先與非負的畫布矩形相交。
        let lo = self.lo[axis].div_euclid(UNIT);
        let hi = (self.hi[axis] + UNIT - 1).div_euclid(UNIT).max(lo);
        usize::try_from(lo).unwrap_or(0)..usize::try_from(hi).unwrap_or(0)
    }
}

/// 用垂直於弦的線性式包住曲線及代理弦的凸包。以主軸作變數，
/// 凸包的每個橫截面寬度最多為這個線性式的全距除以弦的主軸長。
#[derive(Clone, Copy)]
struct Envelope {
    axis: usize,
    span: i128,
    major: i128,
    normal: [i128; 4],
}

fn envelope(points: &[Knot]) -> Envelope {
    let first = points[0].lo;
    let last = points[points.len() - 1].lo;
    let dx = i128::from(last[0] - first[0]);
    let dy = i128::from(last[1] - first[1]);
    let axis = usize::from(dx.abs() < dy.abs());
    let major = [dx.abs(), dy.abs()][axis];
    let (mut min, mut max) = (0, 0);
    let mut normal = [0; 4];
    for (i, point) in points.iter().enumerate() {
        for x in [point.lo[0], point.hi[0]] {
            for y in [point.lo[1], point.hi[1]] {
                let n = dx * i128::from(y - first[1]) - dy * i128::from(x - first[0]);
                min = min.min(n);
                max = max.max(n);
                normal[i] = normal[i].max(n.abs());
            }
        }
    }
    Envelope {
        axis,
        span: max - min,
        major,
        normal,
    }
}

impl Envelope {
    fn swept_area(&self, points: &[Knot]) -> I {
        let axis = self.axis;
        let degree = if points.len() == 4 { 3 } else { 1 };
        let max_step = points
            .windows(2)
            .map(|pair| {
                let [a, b] = [pair[0], pair[1]];
                (b.hi[axis] - a.lo[axis])
                    .abs()
                    .max((a.hi[axis] - b.lo[axis]).abs())
            })
            .max()
            .unwrap_or(0);
        // 沿主軸將曲線投影到弦所在直線。Bernstein 基底非負且各積分
        // 為 1/(n+1)，而主軸導數的絕對值最多 n 倍相鄰控制點跨度。
        // 即使投影折返，這個絕對掃掠面積也包住所有可能改變繞數的區域。
        let normal_sum: i128 = self.normal.iter().sum();
        let area = I::integer(normal_sum)
            .mul(I::integer(i128::from(max_step) * degree))
            .div_positive(I::integer(degree + 1));
        let last = points.len() - 1;
        let connectors = [0, last].map(|i| {
            I::integer(self.normal[i] * i128::from(points[i].hi[axis] - points[i].lo[axis]))
        });
        area.add(connectors[0])
            .add(connectors[1])
            .div_positive(I::integer(self.major))
    }
}

#[derive(Clone, Copy)]
struct Edge {
    low: [i64; 2],
    high: [i64; 2],
    dx: i128,
    dy: i128,
    bias: i128,
    direction: i32,
    layer: usize,
}

impl Edge {
    fn new(start: [i64; 2], end: [i64; 2], layer: usize) -> Option<Self> {
        let (low, high, direction) = match start[1].cmp(&end[1]) {
            Ordering::Less => (start, end, 1),
            Ordering::Greater => (end, start, -1),
            Ordering::Equal => return None,
        };
        let dx = i128::from(high[0] - low[0]);
        let dy = i128::from(high[1] - low[1]);
        let bias = i128::from(low[0]) * dy - i128::from(low[1]) * dx;
        Some(Self {
            low,
            high,
            dx,
            dy,
            bias,
            direction,
            layer,
        })
    }

    fn difference(self, rhs: Self) -> (i128, i128) {
        (
            self.dx * rhs.dy - rhs.dx * self.dy,
            self.bias * rhs.dy - rhs.bias * self.dy,
        )
    }

    fn order(self, rhs: Self, y: Q) -> Result<Ordering> {
        let (slope, constant) = self.difference(rhs);
        let direction = slope.cmp(&0);
        if direction == Ordering::Equal {
            return Ok(constant.cmp(&0));
        }
        let crossing = Q::new(-constant, slope)?;
        let order = y.compare(crossing);
        Ok(match (order, direction) {
            (Ordering::Equal, _) => direction,
            (_, Ordering::Less) => order.reverse(),
            _ => order,
        })
    }

    fn crossing(self, rhs: Self, from: Q, to: Q) -> Result<Option<Q>> {
        let (slope, constant) = self.difference(rhs);
        if slope <= 0 {
            return Ok(None);
        }
        let y = Q::new(-constant, slope)?;
        Ok((y.compare(from).is_gt() && !y.compare(to).is_gt()).then_some(y))
    }

    fn x(self, y: I) -> I {
        let delta = y.sub(I::integer(i128::from(self.low[1])));
        let offset = delta
            .mul(I::integer(self.dx))
            .div_positive(I::integer(self.dy));
        I::integer(i128::from(self.low[0]))
            .add(offset)
            .mul(I::at(1. / SCALE))
    }
}

struct Grid<'a> {
    bounds: Rect,
    cols: std::ops::Range<usize>,
    rows: std::ops::Range<usize>,
    error: ManagedVec<f64>,
    edges: ManagedVec<Edge>,
    pool: &'a Rc<BufferPool>,
    limits: Settings,
    pending: ManagedVec<u8>,
    tolerance: i128,
}

impl Grid<'_> {
    fn index(&self, x: usize, y: usize) -> usize {
        (y - self.rows.start) * self.cols.len() + x - self.cols.start
    }

    fn record(
        &mut self,
        points: &[Knot],
        bound: Envelope,
        layer: usize,
        work: &mut Work<'_>,
    ) -> Result<()> {
        let raw = Rect::hull(points);
        if raw.hi[1] <= self.bounds.lo[1] || raw.lo[1] >= self.bounds.hi[1] {
            return Ok(());
        }
        let hull = raw.intersect(self.bounds);
        let Envelope {
            axis, span, major, ..
        } = bound;
        if hull.lo[0] < hull.hi[0] && hull.lo[1] < hull.hi[1] && (span != 0 || major == 0) {
            let swept = if major == 0 {
                f64::INFINITY
            } else {
                bound.swept_area(points).hi
            };
            for y in hull.pixels(1) {
                for x in hull.pixels(0) {
                    work.pay(1)?;
                    let index = self.index(x, y);
                    if self.pending[index] == 0 {
                        continue;
                    }
                    let lo = [unit(x)?, unit(y)?];
                    let fragment = hull.intersect(Rect {
                        lo,
                        hi: lo.map(|n| n + UNIT),
                    });
                    let length = std::array::from_fn::<_, 2, _>(|i| {
                        i128::from(fragment.hi[i] - fragment.lo[i])
                    });
                    let rectangle = I::integer(length[0] * length[1]);
                    let area = if major == 0 {
                        rectangle
                    } else {
                        let strip = I::integer(span * length[axis]).div_positive(I::integer(major));
                        I::at(rectangle.hi.min(strip.hi))
                    };
                    self.error[index] =
                        up(self.error[index] + area.hi.min(swept) / (SCALE * SCALE));
                }
            }
        }
        let mut start = points[0].lo;
        let mut end = points[points.len() - 1].lo;
        if raw.hi[0] <= self.bounds.lo[0] {
            start[0] = self.bounds.lo[0];
            end[0] = start[0];
        } else if raw.lo[0] >= self.bounds.hi[0] {
            start[0] = self.bounds.hi[0];
            end[0] = start[0];
        }
        if let Some(edge) = Edge::new(start, end, layer) {
            if let Some(previous) = self.edges.last_mut() {
                let forward = previous.direction > 0;
                let connected = if forward {
                    previous.high == edge.low
                } else {
                    previous.low == edge.high
                };
                if connected
                    && previous.layer == layer
                    && previous.direction == edge.direction
                    && previous.difference(edge) == (0, 0)
                {
                    let (low, high) = if forward {
                        (previous.low, edge.high)
                    } else {
                        (edge.low, previous.high)
                    };
                    *previous = Edge::new(low, high, layer).ok_or(Error::InvalidGeometry)?;
                    previous.direction = edge.direction;
                    return Ok(());
                }
            }
            if self.edges.len() == self.limits.edges {
                return Err(Error::Limit);
            }
            push_charged(&mut self.edges, edge, self.pool, &mut work.left)?;
        }
        Ok(())
    }

    fn cubic(
        &mut self,
        points: [Knot; 4],
        layer: usize,
        depth: u8,
        work: &mut Work<'_>,
    ) -> Result<()> {
        work.pay(1)?;
        let hull = Rect::hull(&points);
        if hull.hi[1] <= self.bounds.lo[1] || hull.lo[1] >= self.bounds.hi[1] {
            return Ok(());
        }
        let bound = envelope(&points);
        let Envelope { span, major, .. } = bound;
        let flat = |tolerance| {
            (major != 0 && span <= tolerance * major)
                || (0..2).all(|i| i128::from(hull.hi[i] - hull.lo[i]) <= tolerance)
        };
        if flat(self.tolerance)
            || hull.hi[0] <= self.bounds.lo[0]
            || hull.lo[0] >= self.bounds.hi[0]
            || (flat(i128::from(UNIT) >> 8) && !self.needs_resolution(hull, work)?)
        {
            return self.record(&points, bound, layer, work);
        }
        if depth == DEPTH {
            return Err(Error::Limit);
        }
        let [a, b, c, d] = points;
        let ab = a.mid(b);
        let bc = b.mid(c);
        let cd = c.mid(d);
        let left = ab.mid(bc);
        let right = bc.mid(cd);
        let middle = left.mid(right);
        self.cubic([a, ab, left, middle], layer, depth + 1, work)?;
        self.cubic([middle, right, cd, d], layer, depth + 1, work)
    }

    fn needs_resolution(&self, hull: Rect, work: &mut Work<'_>) -> Result<bool> {
        let hull = hull.intersect(self.bounds);
        if hull.lo[0] < hull.hi[0] && hull.lo[1] < hull.hi[1] {
            for y in hull.pixels(1) {
                for x in hull.pixels(0) {
                    work.pay(1)?;
                    if self.pending[self.index(x, y)] != 0 {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn shape(&mut self, shape: Shape<'_>, layer: usize, work: &mut Work<'_>) -> Result<()> {
        let mut offset = 0;
        let mut curves = shape.curves.iter().peekable();
        for contour in shape.layer.contours {
            if let Some(&first) = contour.first() {
                let first = Knot::new(first)?;
                let mut last = first;
                for (index, &point) in contour.iter().enumerate().skip(1) {
                    work.pay(1)?;
                    let end = Knot::new(point)?;
                    if curves
                        .peek()
                        .is_some_and(|curve| curve.end == offset + index)
                    {
                        let curve = curves.next().ok_or(Error::InvalidGeometry)?;
                        let [a, b] = curve.inner;
                        self.cubic([last, Knot::new(a)?, Knot::new(b)?, end], layer, 0, work)?;
                    } else {
                        self.record(&[last, end], envelope(&[last, end]), layer, work)?;
                    }
                    last = end;
                }
                work.pay(1)?;
                self.record(&[last, first], envelope(&[last, first]), layer, work)?;
            }
            offset += contour.len();
        }
        if curves.next().is_some() {
            return Err(Error::InvalidGeometry);
        }
        Ok(())
    }

    fn order_edges(&mut self, work: &mut Work<'_>) -> Result<()> {
        let key = |edge: Edge| {
            (
                edge.low[1],
                edge.high[1],
                edge.low[0],
                edge.high[0],
                edge.layer,
            )
        };
        sort_charged(&mut self.edges, key, work)?;
        let (mut read, mut write) = (0, 0);
        while let Some(&first) = self.edges.get(read) {
            work.pay(1)?;
            let mut edge = first;
            read += 1;
            while let Some(&next) = self.edges.get(read) {
                work.pay(1)?;
                if key(first) != key(next) {
                    break;
                }
                edge.direction = edge
                    .direction
                    .checked_add(next.direction)
                    .ok_or(Error::Limit)?;
                read += 1;
            }
            if edge.direction != 0 {
                self.edges[write] = edge;
                write += 1;
            }
        }
        self.edges.truncate(write);
        Ok(())
    }
}

// 原地堆積排序。每次比較前扣款，額度不足或取消時直接捨棄暫存。
fn sort_charged<T: Copy, K: Ord>(
    items: &mut [T],
    key: impl Fn(T) -> K,
    work: &mut Work<'_>,
) -> Result<()> {
    let mut sift = |items: &mut [T], mut root: usize| -> Result<()> {
        while root < items.len() / 2 {
            let mut child = 2 * root + 1;
            if child + 1 < items.len() {
                work.pay(1)?;
                if key(items[child]) < key(items[child + 1]) {
                    child += 1;
                }
            }
            work.pay(1)?;
            if key(items[root]) >= key(items[child]) {
                break;
            }
            items.swap(root, child);
            root = child;
        }
        Ok(())
    };
    for root in (0..items.len() / 2).rev() {
        sift(items, root)?;
    }
    for end in (1..items.len()).rev() {
        items.swap(0, end);
        sift(&mut items[..end], 0)?;
    }
    Ok(())
}

fn unit(pixel: usize) -> Result<i64> {
    i64::try_from(pixel)
        .ok()
        .and_then(|n| n.checked_mul(UNIT))
        .ok_or(Error::Limit)
}

fn pending_bounds(
    rows: std::ops::Range<usize>,
    cols: std::ops::Range<usize>,
    pending: &[u8],
) -> Result<Rect> {
    let mut bounds = Rect::hull(&[]);
    for (y, row) in rows.zip(pending.chunks_exact(cols.len())) {
        let start = row.iter().position(|&cell| cell != 0);
        let end = start.map(|first| {
            row[first + 1..]
                .iter()
                .rposition(|&cell| cell != 0)
                .map_or(first, |i| first + 1 + i)
        });
        if let (Some(start), Some(end)) = (start, end) {
            bounds.lo[0] = bounds.lo[0].min(unit(cols.start + start)?);
            bounds.hi[0] = bounds.hi[0].max(unit(cols.start + end + 1)?);
            bounds.lo[1] = bounds.lo[1].min(unit(y)?);
            bounds.hi[1] = bounds.hi[1].max(unit(y + 1)?);
        }
    }
    Ok(bounds)
}

fn q(value: i64) -> Result<Q> {
    Q::new(i128::from(value), 1)
}

fn positive(a: I, b: I) -> I {
    // 正部積分對兩端點各自單調；先分別求兩個包絡的積分。
    fn integrate(a: f64, b: f64) -> I {
        let top = a.max(b);
        let bottom = a.min(b);
        if top <= 0. {
            I::ZERO
        } else if bottom >= 0. {
            I::at(top).add(I::at(bottom)).mul(I::at(0.5))
        } else {
            let top = I::at(top);
            let slope = top.sub(I::at(bottom));
            if slope.lo <= 0. {
                I { lo: 0., hi: top.hi }
            } else {
                top.div_positive(slope).mul(top).mul(I::at(0.5))
            }
        }
    }
    I {
        lo: integrate(a.lo, b.lo).lo,
        hi: integrate(a.hi, b.hi).hi,
    }
}

fn clamped([a, b]: [I; 2]) -> I {
    if a.lo >= 1. && b.lo >= 1. {
        I::ONE
    } else if a.hi <= 0. && b.hi <= 0. {
        I::ZERO
    } else {
        positive(a, b)
            .sub(positive(a.sub(I::ONE), b.sub(I::ONE)))
            .unit()
    }
}

struct Sweep<'a> {
    edges: &'a [Edge],
    active: ManagedVec<Edge>,
    counts: ManagedVec<i32>,
    next: usize,
    shapes: &'a [Shape<'a>],
    inside: usize,
}

#[derive(Clone, Copy)]
enum EdgeOrder {
    AlreadySorted,
    Recheck,
}

impl Sweep<'_> {
    fn update(&mut self, y: Q, order: EdgeOrder, work: &mut Work<'_>) -> Result<()> {
        let mut retained = 0;
        for i in 0..self.active.len() {
            work.pay(1)?;
            let edge = self.active[i];
            if q(edge.high[1])?.compare(y).is_gt() {
                self.active[retained] = edge;
                retained += 1;
            }
        }
        self.active.truncate(retained);
        if matches!(order, EdgeOrder::Recheck) {
            for i in 1..self.active.len() {
                let edge = self.active[i];
                let mut place = i;
                while place > 0 {
                    work.pay(1)?;
                    if !edge.order(self.active[place - 1], y)?.is_lt() {
                        break;
                    }
                    self.active[place] = self.active[place - 1];
                    place -= 1;
                }
                self.active[place] = edge;
            }
        }
        while let Some(&edge) = self.edges.get(self.next) {
            work.pay(1)?;
            if q(edge.low[1])?.compare(y).is_gt() {
                break;
            }
            self.next += 1;
            if q(edge.high[1])?.compare(y).is_gt() {
                let (mut lo, mut hi) = (0, self.active.len());
                while lo < hi {
                    work.pay(1)?;
                    let mid = lo + (hi - lo) / 2;
                    if edge.order(self.active[mid], y)?.is_lt() {
                        hi = mid;
                    } else {
                        lo = mid + 1;
                    }
                }
                work.pay(self.active.len() - lo)?;
                self.active.push(edge)?;
                self.active[lo..].rotate_right(1);
            }
        }
        Ok(())
    }

    fn end(&self, from: Q, mut next: Q, work: &mut Work<'_>) -> Result<(Q, bool)> {
        if let Some(edge) = self.edges.get(self.next) {
            let start = q(edge.low[1])?;
            if start.compare(next).is_lt() {
                next = start;
            }
        }
        let mut crossed = false;
        let mut previous = None::<Edge>;
        for &edge in self.active.iter() {
            work.pay(1)?;
            let end = q(edge.high[1])?;
            if end.compare(next).is_lt() {
                next = end;
                crossed = false;
            }
            // 下一次順序改變前，第一個交點必定發生於相鄰邊。
            if let Some(left) = previous {
                if let Some(crossing) = left.crossing(edge, from, next)? {
                    next = crossing;
                    crossed = true;
                }
            }
            previous = Some(edge);
        }
        if !next.compare(from).is_gt() {
            return Err(Error::InvalidGeometry);
        }
        Ok((next, crossed))
    }

    fn accumulate(
        &mut self,
        row: &mut [I],
        pending: &[u8],
        x0: usize,
        from: Q,
        to: Q,
        work: &mut Work<'_>,
    ) -> Result<()> {
        let ends = [I::rational(from), I::rational(to)];
        let height = ends[1].sub(ends[0]).mul(I::at(1. / SCALE)).unit();
        let mut left: Option<Edge> = None;
        for &edge in self.active.iter() {
            work.pay(1)?;
            let count = &mut self.counts[edge.layer];
            let enabled = |n: i32| match self.shapes[edge.layer].layer.rule {
                FillRule::NonZero => n != 0,
                FillRule::EvenOdd => n % 2 != 0,
            };
            let previous = self.inside == self.shapes.len();
            let was = enabled(*count);
            *count = count.checked_add(edge.direction).ok_or(Error::Limit)?;
            match (was, enabled(*count)) {
                (false, true) => self.inside += 1,
                (true, false) => self.inside -= 1,
                _ => {}
            }
            match (previous, self.inside == self.shapes.len()) {
                (false, true) => left = Some(edge),
                (true, false) => {
                    let left = left.take().ok_or(Error::InvalidGeometry)?;
                    if left.difference(edge) != (0, 0) {
                        integrate_span(
                            row,
                            pending,
                            x0,
                            ends.map(|y| left.x(y)),
                            ends.map(|y| edge.x(y)),
                            height,
                            work,
                        )?;
                    }
                }
                _ => {}
            }
        }
        if self.inside != 0 || self.counts.iter().any(|&n| n != 0) {
            return Err(Error::InvalidGeometry);
        }
        Ok(())
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::as_conversions,
    reason = "先把索引夾在 0 到畫布長邊 4096"
)]
fn pixel_index(value: f64) -> usize {
    value.clamp(0., 4096.) as usize
}

fn integrate_span(
    row: &mut [I],
    pending: &[u8],
    x0: usize,
    left: [I; 2],
    right: [I; 2],
    height: I,
    work: &mut Work<'_>,
) -> Result<()> {
    let first = pixel_index(left[0].lo.min(left[1].lo).floor()).max(x0);
    let last = pixel_index(right[0].hi.max(right[1].hi).ceil()).min(x0 + row.len());
    for x in first..last {
        work.pay(1)?;
        if pending[x - x0] == 0 {
            continue;
        }
        let origin = I::at(f64::from(u32::try_from(x).map_err(|_| Error::Limit)?));
        let start = clamped(left.map(|n| n.sub(origin)));
        let end = clamped(right.map(|n| n.sub(origin)));
        row[x - x0] = row[x - x0].add(end.sub(start).unit().mul(height));
    }
    Ok(())
}

/// `area` 只涵蓋 binary64 幾何，`slack` 是座標偏差的面積上界。
/// 偏差可能改變結果時記入 `work`，由遮罩入口逐格重算。
fn alpha(area: I, slack: f64, cell: [usize; 2], work: &mut Work<'_>) -> Result<Option<u8>> {
    let byte = quantize(area.unit())?;
    if byte.is_some() && !confirmed(area, slack)? {
        work.doubts.push(Doubt { cell, area })?;
    }
    Ok(byte)
}

/// 座標偏差是否不會改變 A8。
pub(super) fn confirmed(area: I, slack: f64) -> Result<bool> {
    if slack == 0. {
        return Ok(true);
    }
    let widened = area.add(I {
        lo: -slack,
        hi: slack,
    });
    Ok(quantize(widened.unit())?.is_some())
}

/// 只在 `Settings::slack` 大於零時出現，由遮罩入口轉為未決結果。
pub(super) const UNDECIDED: Error = Error::Unsupported;

pub(super) fn quantize(bounds: I) -> Result<Option<u8>> {
    if bounds.lo > bounds.hi {
        return Err(Error::InvalidGeometry);
    }
    // 小於此值的下界一定量化為零，也避免將浮點次正規數轉為 i128 有理數。
    let quantize = |v: f64| {
        if v < 1. / 1024. {
            Ok(0)
        } else {
            Q::from_f64(v)?.alpha()
        }
    };
    let low = quantize(bounds.lo)?;
    let high = quantize(bounds.hi)?;
    Ok((low == high).then_some(low))
}

fn sweep(
    grid: &mut Grid<'_>,
    shapes: &[Shape<'_>],
    output: &mut Surface,
    proofs: &mut [I],
    work: &mut Work<'_>,
) -> Result<bool> {
    let (mut active, mut counts) = (ManagedVec::new(grid.pool), ManagedVec::new(grid.pool));
    active.reserve_total(grid.edges.len())?;
    work.pay(shapes.len())?;
    counts.resize(shapes.len(), 0)?;
    let mut sweep = Sweep {
        edges: &grid.edges,
        active,
        counts,
        next: 0,
        shapes,
        inside: 0,
    };
    let mut area = ManagedVec::new(grid.pool);
    work.pay(grid.cols.len())?;
    area.resize(grid.cols.len(), I::ZERO)?;

    let mut stable = true;
    for y in grid.rows.clone() {
        work.pay(grid.cols.len().max(1))?;
        let index = grid.index(grid.cols.start, y);
        let row_pending = &mut grid.pending[index..index + grid.cols.len()];
        if row_pending.iter().all(|&pending| pending == 0) {
            continue;
        }
        work.pay(grid.cols.len())?;
        area.fill(I::ZERO);
        let mut from = q(unit(y)?)?;
        let end = q(unit(y + 1)?)?;
        let mut crossings = grid.limits.levels;
        let mut order = EdgeOrder::Recheck;
        while from.compare(end).is_lt() {
            work.pay(1)?;
            sweep.update(from, order, work)?;
            let (to, crossed) = sweep.end(from, end, work)?;
            if crossed {
                crossings = crossings.checked_sub(1).ok_or(Error::Limit)?;
            }
            sweep.accumulate(&mut area, row_pending, grid.cols.start, from, to, work)?;
            from = to;
            order = if crossed {
                EdgeOrder::Recheck
            } else {
                EdgeOrder::AlreadySorted
            };
        }
        work.pay(grid.cols.len())?;
        for (i, (&value, pending)) in area.iter().zip(row_pending.iter_mut()).enumerate() {
            if *pending == 0 {
                continue;
            }
            let error = grid.error[index + i];
            let proof = value
                .add(I {
                    lo: -error,
                    hi: error,
                })
                .unit();
            let known = &mut proofs[index + i];
            known.lo = known.lo.max(proof.lo);
            known.hi = known.hi.min(proof.hi);
            match alpha(*known, grid.limits.slack, [grid.cols.start + i, y], work)? {
                Some(byte) => {
                    output.put(grid.cols.start + i, y, byte)?;
                    *pending = 0;
                }
                None => stable = false,
            }
        }
    }
    Ok(stable)
}

fn paint_bounds(shape: Shape<'_>, limits: Settings, work: &mut Work<'_>) -> Result<Rect> {
    let viewport = Rect {
        lo: [0; 2],
        hi: [unit(limits.width)?, unit(limits.height)?],
    };
    let mut hull = Rect::hull(&[]);
    for &coordinate in shape
        .layer
        .contours
        .iter()
        .flat_map(|slice| slice.iter())
        .chain(shape.curves.iter().flat_map(|curve| curve.inner.iter()))
    {
        work.pay(1)?;
        let knot = Knot::new(coordinate)?;
        for axis in 0..2 {
            hull.lo[axis] = hull.lo[axis].min(knot.lo[axis]);
            hull.hi[axis] = hull.hi[axis].max(knot.hi[axis]);
        }
    }
    Ok(hull.intersect(viewport))
}

pub(super) fn masked(
    shapes: &[Shape<'_>],
    limits: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<u8>> {
    let mut work = Work {
        left: limits.work,
        cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    validate_source(shapes, limits, &mut work)?;
    let bounds = paint_bounds(
        *shapes.first().ok_or(Error::InvalidGeometry)?,
        limits,
        &mut work,
    )?;
    certify_pixels(shapes, bounds, limits, pool, &mut work)
}

fn validate_source(shapes: &[Shape<'_>], limits: Settings, work: &mut Work<'_>) -> Result<()> {
    if !matches!(limits.sampling, Sampling::Area) {
        return Err(Error::Unsupported);
    }
    if !(1..=4096).contains(&limits.width) || !(1..=4096).contains(&limits.height) {
        return Err(Error::Limit);
    }
    let mut point_count = 0usize;
    for shape in shapes {
        for contour in shape.layer.contours {
            work.pay(1)?;
            point_count = point_count.checked_add(contour.len()).ok_or(Error::Limit)?;
            if point_count > limits.edges {
                return Err(Error::Limit);
            }
        }
    }
    Ok(())
}

/// 曲線精化可重寫未決格，僅保留交集內的暫存，完成後輸出常值區間。
pub(super) fn runs(
    shapes: &[Shape<'_>],
    topology: Topology,
    limits: Settings,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<ManagedVec<super::scan::Run>> {
    validate_source(shapes, limits, work)?;
    let (first, rest) = shapes.split_first().ok_or(Error::InvalidGeometry)?;
    let mut bounds = paint_bounds(*first, limits, work)?;
    for shape in rest {
        bounds = bounds.intersect(paint_bounds(*shape, limits, work)?);
    }
    let mut runs = ManagedVec::new(pool);
    if (0..2).any(|i| bounds.lo[i] >= bounds.hi[i]) {
        return Ok(runs);
    }
    let origin = std::array::from_fn(|i| bounds.pixels(i).start);
    let extent = std::array::from_fn(|i| bounds.pixels(i).len());
    let mut surface = Surface::new(origin, extent, pool, work)?;
    surface.indexed = true;
    let result = match topology {
        Topology::Unknown => render_into(shapes, bounds, limits, pool, work, &mut surface),
        Topology::Overlapping => refine_into(shapes, bounds, limits, pool, work, &mut surface),
    };
    #[cfg(test)]
    if result.is_err() {
        eprintln!("failed curve extent={extent:?} remaining={}", work.left);
    }
    result?;
    for (y, row) in surface.bytes.chunks_exact(surface.stride).enumerate() {
        work.pay(row.len())?;
        let mut start = 0;
        while start < row.len() {
            let alpha = row[start];
            let mut end = start + 1;
            while end < row.len() && row[end] == alpha {
                end += 1;
            }
            if alpha != 0 {
                if runs.len() == runs.capacity() {
                    work.pay(runs.len())?;
                }
                push(
                    &mut runs,
                    super::scan::Run {
                        y: origin[1] + y,
                        start: origin[0] + start,
                        end: origin[0] + end,
                        alpha,
                    },
                    pool,
                )?;
            }
            start = end;
        }
    }
    Ok(runs)
}

fn certify_pixels(
    shapes: &[Shape<'_>],
    bounds: Rect,
    limits: Settings,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<ManagedVec<u8>> {
    let mut output = Surface::new([0, 0], [limits.width, limits.height], pool, work)?;
    render_into(shapes, bounds, limits, pool, work, &mut output)?;
    Ok(output.bytes)
}

struct Surface {
    indexed: bool,
    origin: [usize; 2],
    extent: [usize; 2],
    stride: usize,
    bytes: ManagedVec<u8>,
}

impl Surface {
    fn new(
        origin: [usize; 2],
        extent: [usize; 2],
        pool: &Rc<BufferPool>,
        work: &mut Work<'_>,
    ) -> Result<Self> {
        let pixels = extent[0].checked_mul(extent[1]).ok_or(Error::Limit)?;
        work.pay(pixels)?;
        let mut bytes = ManagedVec::new(pool);
        bytes.resize(pixels, 0)?;
        Ok(Self {
            origin,
            extent,
            indexed: false,
            stride: extent[0],
            bytes,
        })
    }

    fn put(&mut self, x: usize, y: usize, value: u8) -> Result<()> {
        let col = x
            .checked_sub(self.origin[0])
            .ok_or(Error::InvalidGeometry)?;
        let row = y
            .checked_sub(self.origin[1])
            .ok_or(Error::InvalidGeometry)?;
        if col >= self.extent[0] || row >= self.extent[1] {
            return Err(Error::InvalidGeometry);
        }
        self.bytes[row * self.stride + col] = value;
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod local;

fn render_into(
    shapes: &[Shape<'_>],
    bounds: Rect,
    limits: Settings,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
    output: &mut Surface,
) -> Result<()> {
    if bounds.lo[0] >= bounds.hi[0] || bounds.lo[1] >= bounds.hi[1] {
        return Ok(());
    }
    let allotted = work.left;

    let mut simple_work = Work {
        left: allotted,
        cancel: work.cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    let simple = simple::render(shapes, bounds, limits, output, pool, &mut simple_work);

    work.pay(allotted - simple_work.left)?;
    #[cfg(test)]
    if !matches!(simple, Ok(true)) && std::env::var_os("P3_CURVE_TRACE").is_some() {
        eprintln!("simple={simple:?} left={}", work.left);
    }
    match simple {
        Ok(true) => {
            work.doubts = simple_work.doubts;
            return Ok(());
        }
        Ok(false) | Err(Error::Limit) => {}
        Err(error) => return Err(error),
    }
    // 重疊、自交或反向的輪廓改用截面核心，額度沿用同一份餘額。
    let cells = [bounds.pixels(0), bounds.pixels(1)];
    if fill::render(shapes, cells, limits, pool, work, |x, y, v| {
        output.put(x, y, v)
    })? {
        return Ok(());
    }
    refine_into(shapes, bounds, limits, pool, work, output)
}

/// 不假設輪廓關係的逐層精化。呼叫端已確認範圍非空。
fn refine_into(
    shapes: &[Shape<'_>],
    bounds: Rect,
    limits: Settings,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
    output: &mut Surface,
) -> Result<()> {
    let (cols, rows) = (bounds.pixels(0), bounds.pixels(1));
    let size = cols.len().checked_mul(rows.len()).ok_or(Error::Limit)?;
    work.pay(size.checked_mul(2).ok_or(Error::Limit)?)?;
    let mut pending = ManagedVec::new(pool);
    pending.resize(size, 1u8)?;
    let mut proofs = ManagedVec::new(pool);
    proofs.resize(size, I { lo: 0., hi: 1. })?;
    #[cfg(test)]
    let trace = std::env::var_os("P3_CURVE_TRACE").is_some();
    // 重試時保留同一工作額度。格位只用於包絡；任何不確定像素都拒絕交付。
    for bits in [9, 12, 15, 18, 21, 23] {
        work.pay(size)?;
        let mut error = ManagedVec::new(pool);
        error.resize(size, 0.)?;
        work.pay(size)?; // 另計未決範圍掃描，與誤差初始化分開。
        let bounds = pending_bounds(rows.clone(), cols.clone(), &pending)?;
        let mut grid = Grid {
            bounds,
            cols: cols.clone(),
            rows: rows.clone(),
            error,
            edges: ManagedVec::new(pool),
            pool,
            limits,
            pending,
            tolerance: 1 << (BITS - bits),
        };
        for (layer, &shape) in shapes.iter().enumerate() {
            let built = grid.shape(shape, layer, work);
            #[cfg(test)]
            if trace && built.is_err() {
                eprintln!(
                    "curve build bits={bits} edges={} remaining={} {built:?}",
                    grid.edges.len(),
                    work.left
                );
            }
            built?;
        }
        grid.order_edges(work)?;
        let converged = sweep(&mut grid, shapes, output, &mut proofs, work);
        #[cfg(test)]
        if trace {
            eprintln!(
                "curve sweep bits={bits} edges={} remaining={} {converged:?}",
                grid.edges.len(),
                work.left
            );
        }
        if converged? {
            work.pay(0)?;
            return Ok(());
        }
        pending = grid.pending;
    }
    Err(Error::Limit)
}

#[cfg(test)]
mod tests {
    use super::{
        AtomicBool, BufferPool, Cubic, Error, FillRule, Layer, Point, Q, Sampling, Settings, Shape,
        masked,
    };
    use std::sync::atomic::Ordering;

    #[test]
    fn charged_sort_stops_before_comparison() {
        let cancel = AtomicBool::new(false);
        let mut work = super::Work {
            left: 0,
            cancel: &cancel,
            doubts: crate::render::scan::Doubts::default(),
        };
        let mut items = [2, 1, 1, 3];
        let calls = std::cell::Cell::new(0);
        assert_eq!(
            super::sort_charged(
                &mut items,
                |n| {
                    calls.set(calls.get() + 1);
                    n
                },
                &mut work
            ),
            Err(Error::Limit)
        );
        assert_eq!(calls.get(), 0);
        work.left = 50;
        super::sort_charged(&mut items, |n| n, &mut work).expect("排序");
        assert_eq!(items, [1, 1, 2, 3]);
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            super::sort_charged(&mut items, |n| n, &mut work),
            Err(Error::Cancelled)
        );
    }

    fn p(x: i128, y: i128, denom: i128) -> Point {
        [
            Q::new(x, denom).expect("精確 x"),
            Q::new(y, denom).expect("精確 y"),
        ]
    }

    fn settings() -> Settings {
        Settings {
            width: 1,
            height: 1,
            edges: 4096,
            levels: 128,
            work: 196_608,
            sampling: Sampling::Area,
            slack: 0.,
            drift: 0.,
        }
    }

    #[test]
    fn integrates_quadratic_curve_and_intersects_two_kinds_of_boundary() {
        let arch = [p(0, 0, 1), p(1, 0, 1)];
        let cubic = [Cubic {
            end: 1,
            inner: [p(1, 4, 3), p(2, 4, 3)],
        }];
        let line = [p(0, 0, 1), p(1, 1, 1), p(1, 0, 1)];
        let bowl = [p(0, 1, 1), p(1, 0, 1), p(0, 0, 1)];
        let second = [Cubic {
            end: 1,
            inner: [p(1, 1, 3), p(2, 0, 3)],
        }];
        let arch_contours = [&arch[..]];
        let line_contours = [&line[..]];
        let bowl_contours = [&bowl[..]];
        let arch = Shape {
            layer: Layer {
                contours: &arch_contours,
                rule: FillRule::NonZero,
            },
            curves: &cubic,
        };
        let line = Shape {
            layer: Layer {
                contours: &line_contours,
                rule: FillRule::EvenOdd,
            },
            curves: &[],
        };
        let bowl = Shape {
            layer: Layer {
                contours: &bowl_contours,
                rule: FillRule::NonZero,
            },
            curves: &second,
        };
        let paint = [arch];
        let line_clip = [arch, line, line];
        let curve_clip = [arch, bowl, bowl];
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        // 參考為 2/3、37/96、6/25。重複裁切須維持冪等。
        for (layers, expected) in [
            (&paint[..], 170),
            (&line_clip[..], 98),
            (&curve_clip[..], 61),
        ] {
            let result = masked(layers, settings(), &pool, &cancel).expect("曲線積分");
            assert_eq!(&result[..], &[expected]);
            drop(result);
            assert_eq!(pool.usage().live, 0);
        }
    }

    #[test]
    fn crossing_rings_use_local_winding_and_preserve_empty_contour_offsets() {
        let a = [p(0, 0, 4), p(3, 0, 4), p(3, 3, 4), p(0, 3, 4)];
        let b = [p(1, 1, 4), p(4, 1, 4), p(4, 4, 4), p(1, 4, 4)];
        let empty = [p(1, 1, 4)];
        let opposite = [b[0], b[3], b[2], b[1]];
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        // 各 9/16，重疊 4/16。聯集 14/16，對稱差 10/16。
        for (other, rule, expected) in [
            (b, FillRule::NonZero, 223),
            (b, FillRule::EvenOdd, 159),
            (opposite, FillRule::NonZero, 159),
        ] {
            let contours = [&empty[..], &a[..], &other[..]];
            let curves = [Cubic {
                end: 3,
                inner: [p(3, 1, 4), p(3, 2, 4)],
            }];
            let shapes = [Shape {
                layer: Layer {
                    contours: &contours,
                    rule,
                },
                curves: &curves,
            }];
            let mut work = super::Work {
                left: settings().work,
                cancel: &cancel,
                doubts: crate::render::scan::Doubts::default(),
            };
            let bounds = super::paint_bounds(shapes[0], settings(), &mut work).expect("範圍");
            let mut output = super::Surface::new([0; 2], [1; 2], &pool, &mut work).expect("一格");
            assert!(
                super::simple::render(&shapes, bounds, settings(), &mut output, &pool, &mut work)
                    .expect("局部積分")
            );
            assert_eq!(&output.bytes[..], &[expected]);
            // 以相同幾何另測 C1；每次完整繪製都從固定預算開始。
            let mut indexed_work = super::Work {
                left: settings().work,
                cancel: &cancel,
                doubts: crate::render::scan::Doubts::default(),
            };
            let mut indexed =
                super::Surface::new([0; 2], [1; 2], &pool, &mut indexed_work).expect("新畫布");
            indexed.indexed = true;
            assert!(
                super::simple::render(
                    &shapes,
                    bounds,
                    settings(),
                    &mut indexed,
                    &pool,
                    &mut indexed_work
                )
                .expect("索引積分")
            );
            assert_eq!(&indexed.bytes[..], &output.bytes[..]);
            drop(indexed);
            drop(output);
            assert_eq!(pool.usage().live, 0);
        }
    }

    #[test]
    fn shared_boundary_and_partial_rectangle_clip_preserve_area() {
        let a = [p(0, 0, 2), p(1, 0, 2), p(1, 2, 2), p(0, 2, 2)];
        let b = [p(1, 0, 2), p(2, 0, 2), p(2, 2, 2), p(1, 2, 2)];
        let c = [p(1, 1, 4), p(4, 1, 4), p(4, 3, 4), p(1, 3, 4)];
        let contours = [&a[..], &b[..]];
        let clip = [&c[..]];
        let shapes = [
            Shape {
                layer: Layer {
                    contours: &contours,
                    rule: FillRule::NonZero,
                },
                curves: &[],
            },
            Shape {
                layer: Layer {
                    contours: &clip,
                    rule: FillRule::EvenOdd,
                },
                curves: &[],
            },
        ];
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let mut work = super::Work {
            left: settings().work,
            cancel: &cancel,
            doubts: crate::render::scan::Doubts::default(),
        };
        let bounds = super::paint_bounds(shapes[0], settings(), &mut work).expect("範圍");
        let mut output = super::Surface::new([0; 2], [1; 2], &pool, &mut work).expect("一格");
        assert!(
            super::simple::render(&shapes, bounds, settings(), &mut output, &pool, &mut work)
                .expect("共邊積分")
        );
        assert_eq!(&output.bytes[..], &[96]);
        // 以相同幾何另測 C1；每次完整繪製都從固定預算開始。
        let mut indexed_work = super::Work {
            left: settings().work,
            cancel: &cancel,
            doubts: crate::render::scan::Doubts::default(),
        };
        let mut indexed =
            super::Surface::new([0; 2], [1; 2], &pool, &mut indexed_work).expect("新畫布");
        indexed.indexed = true;
        assert!(
            super::simple::render(
                &shapes,
                bounds,
                settings(),
                &mut indexed,
                &pool,
                &mut indexed_work
            )
            .expect("索引積分")
        );
        assert_eq!(&indexed.bytes[..], &output.bytes[..]);
        drop(indexed);
        drop(output); // 3/4 × 1/2
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn cubic_handles_foldback_hole_and_overlapping_fill_rules() {
        let half = [p(0, 0, 1), p(0, 1, 1)];
        let curve = Cubic {
            end: 1,
            inner: [p(1, 0, 1), p(1, 1, 1)],
        };
        let overlap = [&half[..], &half[..]];
        let repeated = [curve, Cubic { end: 3, ..curve }];
        let layer = Layer {
            contours: &overlap,
            rule: FillRule::NonZero,
        };
        let outside = [p(0, 0, 1), p(0, 1, 1), p(1, 1, 1), p(1, 0, 1)];
        let hole = [&outside[..], &half[..]];
        let hole_curve = [Cubic { end: 5, ..curve }];
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        for (shape, expected) in [
            (
                Shape {
                    layer,
                    curves: &repeated,
                },
                153,
            ),
            (
                Shape {
                    layer: Layer {
                        rule: FillRule::EvenOdd,
                        ..layer
                    },
                    curves: &repeated,
                },
                0,
            ),
            (
                Shape {
                    layer: Layer {
                        contours: &hole,
                        rule: FillRule::NonZero,
                    },
                    curves: &hole_curve,
                },
                102,
            ),
        ] {
            let result = masked(&[shape], settings(), &pool, &cancel).expect("非單調曲邊");
            assert_eq!(&result[..], &[expected]);
        }
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn self_crossing_and_curved_contours_share_one_sweep() {
        let crossed = [p(0, 0, 1), p(1, 1, 2), p(0, 1, 2), p(1, 0, 2)];
        let arc = [p(1, 0, 2), p(1, 0, 1)];
        let contours = [&crossed[..], &arc[..]];
        let curves = [Cubic {
            end: 5,
            inner: [p(4, 3, 6), p(5, 3, 6)],
        }];
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        for rule in [FillRule::NonZero, FillRule::EvenOdd] {
            let shape = Shape {
                layer: Layer {
                    contours: &contours,
                    rule,
                },
                curves: &curves,
            };
            // 交叉四邊形的兩葉各 1/16，曲弧下面積 1/8。
            let result = masked(&[shape], settings(), &pool, &cancel).expect("交叉與曲邊");
            assert_eq!(&result[..], &[64]);
        }
    }

    #[test]
    fn rejected_curve_work_pool_and_cancellation_release_allocations() {
        let arch = [p(0, 0, 1), p(1, 0, 1)];
        let contours = [&arch[..]];
        let curves = [Cubic {
            end: 1,
            inner: [p(1, 4, 3), p(2, 4, 3)],
        }];
        let shape = [Shape {
            layer: Layer {
                contours: &contours,
                rule: FillRule::NonZero,
            },
            curves: &curves,
        }];
        let cancel = AtomicBool::new(false);
        let tiny = BufferPool::new(100);
        assert!(matches!(
            masked(&shape, settings(), &tiny, &cancel),
            Err(Error::Limit)
        ));
        assert_eq!(tiny.usage().live, 0);
        let pool = BufferPool::new(1 << 20);
        assert!(matches!(
            masked(
                &shape,
                Settings {
                    work: 64,
                    ..settings()
                },
                &pool,
                &cancel
            ),
            Err(Error::Limit)
        ));
        assert_eq!(pool.usage().live, 0);
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            masked(&shape, settings(), &pool, &cancel),
            Err(Error::Cancelled)
        ));
        assert_eq!(pool.usage().live, 0);
        cancel.store(false, Ordering::Relaxed);
        let result = masked(&shape, settings(), &pool, &cancel).expect("同池重試");
        assert_eq!(&result[..], &[170]);
        drop(result);
        assert_eq!(pool.usage().live, 0);
    }
}
