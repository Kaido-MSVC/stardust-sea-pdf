//! 整頁掃描。活動邊在頂點與交叉點分段，直線覆蓋以精確面積積分。
use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::FillRule;
use crate::syntax::object::cancelled;
use crate::{Error, Result};

use super::coverage::{self, Area, Rational as Q};
use super::interval::Interval as I;

pub(super) type Point = [Q; 2];

#[derive(Clone, Copy)]
pub(super) struct Layer<'a> {
    pub(super) contours: &'a [&'a [Point]],
    pub(super) rule: FillRule,
}

#[derive(Clone, Copy)]
pub(super) enum Sampling {
    Center,
    Area,
}

#[derive(Clone, Copy)]
pub(super) struct Settings {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) edges: usize,
    pub(super) levels: usize,
    pub(super) work: usize,
    pub(super) sampling: Sampling,
    /// 座標偏差造成的單格面積誤差上界。零表示座標就是真值。
    pub(super) slack: f64,
    /// 座標與真值在任一軸的最大偏差，供單格重新取界。
    pub(super) drift: f64,
}

pub(super) struct Work<'a> {
    pub(super) left: usize,
    pub(super) cancel: &'a AtomicBool,
    pub(super) doubts: Doubts,
}

/// 座標偏差可能改變 A8 的像素。數量超過上限時改為整個事件重算。
#[derive(Clone, Copy, Default)]
pub(super) struct Doubts {
    cells: [Doubt; Self::MAX],
    len: usize,
}

/// 未決像素，以及 binary64 幾何在該格的面積範圍。
#[derive(Clone, Copy)]
pub(super) struct Doubt {
    pub(super) cell: [usize; 2],
    pub(super) area: I,
}

impl Default for Doubt {
    fn default() -> Self {
        Self {
            cell: [0; 2],
            area: I::ZERO,
        }
    }
}

impl Doubts {
    const MAX: usize = 16;

    pub(super) fn push(&mut self, doubt: Doubt) -> Result<()> {
        // 超過上限視為整個事件未決。
        *self
            .cells
            .get_mut(self.len)
            .ok_or(super::curve::UNDECIDED)? = doubt;
        self.len += 1;
        Ok(())
    }

    pub(super) fn cells(&self) -> &[Doubt] {
        &self.cells[..self.len]
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Work<'_> {
    pub(super) fn pay(&mut self, cost: usize) -> Result<()> {
        cancelled(self.cancel)?;
        if let Some(left) = self.left.checked_sub(cost) {
            self.left = left;
            Ok(())
        } else {
            self.left = 0;
            Err(Error::Limit)
        }
    }
}

#[derive(Clone, Copy)]
struct Edge {
    ymin: Q,
    ymax: Q,
    slope: Q,
    intercept: Q,
    winding: i32,
    layer: usize,
}

impl Edge {
    fn compare(self, other: Self) -> Ordering {
        self.ymin
            .compare(other.ymin)
            .then_with(|| self.ymax.compare(other.ymax))
            .then_with(|| self.layer.cmp(&other.layer))
            .then_with(|| self.slope.compare(other.slope))
            .then_with(|| self.intercept.compare(other.intercept))
    }

    fn line([a, b]: [Point; 2], layer: usize) -> Result<Option<Self>> {
        let (low, high, winding) = match a[1].compare(b[1]) {
            Ordering::Less => (a, b, 1),
            Ordering::Equal => return Ok(None),
            Ordering::Greater => (b, a, -1),
        };
        let slope = high[0].sub(low[0])?.div(high[1].sub(low[1])?)?;
        let intercept = low[0].sub(slope.mul(low[1])?)?;
        Ok(Some(Self {
            ymin: low[1],
            ymax: high[1],
            slope,
            intercept,
            winding,
            layer,
        }))
    }

    fn x(self, y: Q) -> Result<Q> {
        self.intercept.add(self.slope.mul(y)?)
    }

    fn crossing(self, other: Self, lo: Q, hi: Q) -> Result<Option<Q>> {
        let lower = [self.ymin, other.ymin]
            .into_iter()
            .fold(lo, |a, b| if above(a, b) { a } else { b });
        let upper = [self.ymax, other.ymax]
            .into_iter()
            .fold(hi, |a, b| if above(a, b) { b } else { a });
        if !above(upper, lower) || self.slope == other.slope {
            return Ok(None);
        }
        let intersection = || {
            other
                .intercept
                .sub(self.intercept)?
                .div(self.slope.sub(other.slope)?)
        };
        match intersection() {
            Ok(y) => Ok((above(y, lower) && above(upper, y)).then_some(y)),
            Err(Error::Limit) => {
                // 線性差值只會在端點順序相反時於共同開區間內有交點。
                // 若可證明交點在區間外，無須表示該交點的有理數。
                let first = self.x(lower)?.compare(other.x(lower)?);
                let last = self.x(upper)?.compare(other.x(upper)?);
                if first == Ordering::Equal || last != first.reverse() {
                    Ok(None)
                } else {
                    Err(Error::Limit)
                }
            }
            Err(error) => Err(error),
        }
    }
}

fn above(a: Q, b: Q) -> bool {
    a.compare(b) == Ordering::Greater
}

#[derive(Clone, Copy)]
enum EqualKey {
    Keep,
    Skip,
}

/// 插入至明確預扣的緩衝區。比較可失敗，移動成本也扣工作額度。
fn insert<T: Copy>(
    values: &mut ManagedVec<T>,
    item: T,
    compare: impl Fn(T, T) -> Ordering,
    equal: EqualKey,
    work: &mut Work<'_>,
) -> Result<()> {
    let mut lo = 0;
    let mut hi = values.len();
    while lo < hi {
        work.pay(1)?;
        let middle = lo + (hi - lo) / 2;
        match compare(values[middle], item) {
            Ordering::Less => lo = middle + 1,
            Ordering::Equal if matches!(equal, EqualKey::Skip) => return Ok(()),
            _ => hi = middle,
        }
    }
    if values.len() >= values.capacity() {
        return Err(Error::Limit);
    }
    let shift = values.len() - lo;
    work.pay(shift.checked_add(1).ok_or(Error::Limit)?)?;
    values.push(item)?;
    values[lo..].rotate_right(1);
    Ok(())
}

fn enabled(rule: FillRule, winding: i32) -> bool {
    match rule {
        FillRule::NonZero => winding != 0,
        FillRule::EvenOdd => winding % 2 != 0,
    }
}

struct Winding<'a> {
    layers: &'a [Layer<'a>],
    counts: ManagedVec<i32>,
    inside: usize,
}

impl Winding<'_> {
    fn apply(&mut self, edge: Edge) -> Result<bool> {
        let count = self
            .counts
            .get_mut(edge.layer)
            .ok_or(Error::InvalidGeometry)?;
        let rule = self.layers[edge.layer].rule;
        let was = enabled(rule, *count);
        *count = count.checked_add(edge.winding).ok_or(Error::Limit)?;
        match (was, enabled(rule, *count)) {
            (false, true) => self.inside = self.inside.checked_add(1).ok_or(Error::Limit)?,
            (true, false) => {
                self.inside = self.inside.checked_sub(1).ok_or(Error::InvalidGeometry)?;
            }
            _ => {}
        }
        Ok(self.all())
    }

    fn all(&self) -> bool {
        self.inside == self.layers.len()
    }

    fn finish(&self, work: &mut Work<'_>) -> Result<()> {
        for &count in self.counts.iter() {
            work.pay(1)?;
            if count != 0 {
                return Err(Error::InvalidGeometry);
            }
        }
        Ok(())
    }
}

struct Table {
    edges: ManagedVec<Edge>,
    active: ManagedVec<Edge>,
    ordered: ManagedVec<(Q, Edge)>,
    levels: ManagedVec<Q>,
    next: usize,
}

impl Table {
    fn combine_coincident_edges(&mut self, work: &mut Work<'_>) -> Result<()> {
        let mut write = 0;
        let mut index = 0;
        while let Some(&edge) = self.edges.get(index) {
            work.pay(1)?;
            let mut winding = edge.winding;
            index += 1;
            while let Some(&next) = self.edges.get(index) {
                work.pay(1)?;
                if edge.compare(next) != Ordering::Equal {
                    break;
                }
                winding = winding.checked_add(next.winding).ok_or(Error::Limit)?;
                index += 1;
            }
            // 同層、同區間、同一直線的交點繞數須同時更新。相反
            // 的內邊完全相消，避免描邊三角化引入額外有理數積分。
            if winding != 0 {
                self.edges[write] = Edge { winding, ..edge };
                write += 1;
            }
        }
        self.edges.truncate(write);
        Ok(())
    }

    fn update(&mut self, lo: Q, hi: Q, work: &mut Work<'_>) -> Result<()> {
        let mut retained = 0;
        for i in 0..self.active.len() {
            work.pay(1)?;
            let edge = self.active[i];
            if above(edge.ymax, lo) {
                self.active[retained] = edge;
                retained += 1;
            }
        }
        self.active.truncate(retained);
        while let Some(&edge) = self.edges.get(self.next) {
            work.pay(1)?;
            if !above(hi, edge.ymin) {
                break;
            }
            if above(edge.ymax, lo) {
                self.active.push(edge)?;
            }
            self.next += 1;
        }
        Ok(())
    }

    fn sort_at(&mut self, y: Q, work: &mut Work<'_>) -> Result<()> {
        self.ordered.truncate(0);
        for &edge in self.active.iter() {
            work.pay(1)?;
            if !above(edge.ymin, y) && above(edge.ymax, y) {
                let x = edge.x(y)?;
                insert(
                    &mut self.ordered,
                    (x, edge),
                    |left, right| left.0.compare(right.0),
                    EqualKey::Keep,
                    work,
                )?;
            }
        }
        Ok(())
    }

    fn subdivide(&mut self, lo: Q, hi: Q, work: &mut Work<'_>) -> Result<()> {
        self.levels.truncate(0);
        let level = |y, levels: &mut ManagedVec<Q>, work: &mut Work<'_>| {
            work.pay(1)?;
            if above(y, lo) && above(hi, y) {
                insert(levels, y, Q::compare, EqualKey::Skip, work)?;
            }
            Ok(())
        };
        for (i, &edge) in self.active.iter().enumerate() {
            level(edge.ymin, &mut self.levels, work)?;
            level(edge.ymax, &mut self.levels, work)?;
            for &other in &self.active[..i] {
                work.pay(1)?;
                if let Some(y) = edge.crossing(other, lo, hi)? {
                    level(y, &mut self.levels, work)?;
                }
            }
        }
        Ok(())
    }

    fn accumulate(
        &mut self,
        width: usize,
        mut span: impl FnMut(usize, usize, Q, &mut Work<'_>) -> Result<()>,
        winding: &mut Winding<'_>,
        lo: Q,
        hi: Q,
        work: &mut Work<'_>,
    ) -> Result<()> {
        self.subdivide(lo, hi, work)?;
        let mut from = lo;
        for i in 0..=self.levels.len() {
            work.pay(1)?;
            let to = self.levels.get(i).copied().unwrap_or(hi);
            let height = to.sub(from)?;
            self.sort_at(from.midpoint(to)?, work)?;
            let mut entry = None;
            for &(_, edge) in self.ordered.iter() {
                work.pay(1)?;
                let previous = winding.all();
                let next = winding.apply(edge)?;
                match (previous, next) {
                    (false, true) => entry = Some(edge),
                    (true, false) => {
                        let left = entry.take().ok_or(Error::InvalidGeometry)?;
                        let left = [left.x(from)?, left.x(to)?];
                        let right = [edge.x(from)?, edge.x(to)?];
                        let [left_a, left_b] = [left[0].pixel_bounds()?, left[1].pixel_bounds()?];
                        let [right_a, right_b] =
                            [right[0].pixel_bounds()?, right[1].pixel_bounds()?];
                        let width = i128::try_from(width).map_err(|_| Error::Limit)?;
                        let clamp =
                            |x: i128| usize::try_from(x.clamp(0, width)).map_err(|_| Error::Limit);
                        let first = clamp(left_a[0].min(left_b[0]))?;
                        let last = clamp(right_a[1].max(right_b[1]))?;
                        let full_from = clamp(left_a[1].max(left_b[1]))?;
                        let full_until = clamp(right_a[0].min(right_b[0]))?;
                        let mut x = first;
                        while x < last {
                            work.pay(1)?;
                            if (full_from..full_until).contains(&x) {
                                span(x, full_until, height, work)?;
                                x = full_until;
                            } else {
                                span(
                                    x,
                                    x + 1,
                                    coverage::pixel(left, right, Q::from_usize(x)?, height)?,
                                    work,
                                )?;
                                x += 1;
                            }
                        }
                    }
                    _ => {}
                }
            }
            winding.finish(work)?;
            from = to;
        }
        Ok(())
    }

    fn centers(
        &mut self,
        row: &mut [u8],
        winding: &mut Winding<'_>,
        y: Q,
        work: &mut Work<'_>,
    ) -> Result<()> {
        self.sort_at(y, work)?;
        let mut edges = self.ordered.iter().peekable();
        for (x, byte) in row.iter_mut().enumerate() {
            work.pay(1)?;
            let x = Q::from_usize(x)?.add(Q::HALF)?;
            while let Some(&&(crossing, edge)) = edges.peek() {
                work.pay(1)?;
                if above(crossing, x) {
                    break;
                }
                winding.apply(edge)?;
                edges.next();
            }
            // 封閉輪廓的左右射線繞數符號相反，內外判定一致。
            *byte = if winding.all() { 255 } else { 0 };
        }
        for &(_, edge) in edges {
            work.pay(1)?;
            winding.apply(edge)?;
        }
        winding.finish(work)
    }
}

fn prepare<'a>(
    layers: &'a [Layer<'a>],
    edges: usize,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<(Table, Winding<'a>)> {
    let mut table = Table {
        edges: ManagedVec::new(pool),
        active: ManagedVec::new(pool),
        ordered: ManagedVec::new(pool),
        levels: ManagedVec::new(pool),
        next: 0,
    };
    let mut point_count = 0usize;
    for layer in layers {
        work.pay(1)?;
        for contour in layer.contours {
            work.pay(1)?;
            point_count = point_count.checked_add(contour.len()).ok_or(Error::Limit)?;
            if point_count > edges {
                return Err(Error::Limit);
            }
        }
    }
    table.edges.reserve_total(point_count)?;
    for (index, layer) in layers.iter().enumerate() {
        for contour in layer.contours {
            for (&a, &b) in contour.iter().zip(contour.iter().cycle().skip(1)) {
                work.pay(1)?;
                if let Some(edge) = Edge::line([a, b], index)? {
                    insert(&mut table.edges, edge, Edge::compare, EqualKey::Keep, work)?;
                }
            }
        }
    }
    table.combine_coincident_edges(work)?;
    let mut winding = Winding {
        layers,
        counts: ManagedVec::new(pool),
        inside: 0,
    };
    work.pay(layers.len())?;
    winding.counts.resize(layers.len(), 0)?;
    table.active.reserve_total(table.edges.len())?;
    table.ordered.reserve_total(table.edges.len())?;
    Ok((table, winding))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Run {
    pub(super) y: usize,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) alpha: u8,
}

fn add_span(
    cuts: &mut ManagedVec<(usize, Q)>,
    x: usize,
    end: usize,
    value: Q,
    budget: &mut Work<'_>,
) -> Result<()> {
    for change in [(x, value), (end, Q::ZERO.sub(value)?)] {
        let mut low = 0;
        let mut high = cuts.len();
        while low < high {
            budget.pay(1)?;
            let mid = low + (high - low) / 2;
            if cuts[mid].0 < change.0 {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        budget.pay(1)?;
        if low < cuts.len() && cuts[low].0 == change.0 {
            cuts[low].1 = cuts[low].1.add(change.1)?;
        } else {
            budget.pay(cuts.len() - low)?;
            cuts.push(change)?;
            cuts[low..].rotate_right(1);
        }
    }
    Ok(())
}

/// 同一列的所有子列先加總有理數差分，再做一次 A8 量化。透明間隙不配置。
pub(super) fn runs(
    layers: &[Layer<'_>],
    settings: Settings,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<ManagedVec<Run>> {
    let (mut table, mut winding) = prepare(layers, settings.edges, pool, work)?;
    let mut output = ManagedVec::new(pool);
    let mut cuts = ManagedVec::<(usize, Q)>::new(pool);
    table.levels.reserve_total(settings.levels)?;
    cuts.reserve_total(settings.width + 1)?;
    let Some(edge) = table.edges.first() else {
        return Ok(output);
    };
    let start = usize::try_from(edge.ymin.pixel_bounds()?[0].max(0)).map_err(|_| Error::Limit)?;
    let mut reuse_until = start;
    for y in start..settings.height {
        work.pay(1)?;
        if y >= reuse_until {
            let lo = Q::from_usize(y)?;
            let hi = lo.add(Q::ONE)?;
            table.update(lo, hi, work)?;
            if table.active.is_empty() {
                if table.next == table.edges.len() {
                    break;
                }
                continue;
            }
            // 所有活動邊皆垂直且完整穿越這一列時，直到下一個端點才可能改變。
            let mut until = table
                .edges
                .get(table.next)
                .map_or(Ok(settings.height), |edge| {
                    usize::try_from(edge.ymin.pixel_bounds()?[0]).map_err(|_| Error::Limit)
                })?;
            for edge in table.active.iter() {
                work.pay(1)?;
                if edge.slope != Q::ZERO || above(edge.ymin, lo) {
                    until = y;
                    break;
                }
                until = until
                    .min(usize::try_from(edge.ymax.pixel_bounds()?[0]).map_err(|_| Error::Limit)?);
            }
            reuse_until = until;
            cuts.truncate(0);
            table.accumulate(
                settings.width,
                |x, end, value, budget| add_span(&mut cuts, x, end, value, budget),
                &mut winding,
                lo,
                hi,
                work,
            )?;
        }
        let mut sum = Q::ZERO;
        let mut start = 0;
        for &(end, delta) in cuts.iter() {
            work.pay(1)?;
            let alpha = sum.alpha()?;
            work.pay(usize::from(settings.slack > 0.))?;
            if !super::curve::confirmed(I::rational(sum), settings.slack)? {
                return Err(super::curve::UNDECIDED);
            }
            if alpha != 0 {
                if output.len() == output.capacity() {
                    work.pay(output.len())?;
                }
                super::storage::push(
                    &mut output,
                    Run {
                        y,
                        start,
                        end,
                        alpha,
                    },
                    pool,
                )?;
            }
            sum = sum.add(delta)?;
            start = end;
        }
        if sum != Q::ZERO {
            return Err(Error::InvalidGeometry);
        }
    }
    Ok(output)
}

/// 閉合輪廓輸入。使用半開 y 區間，水平邊不納入繞數。
/// 結果只在整頁掃描及量化完成後交付。
pub(super) fn raster(
    contours: &[&[Point]],
    rule: FillRule,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<u8>> {
    masked(&[Layer { contours, rule }], settings, pool, cancel)
}

/// 每組路徑各自取填色區域，再求交。邊界在同一子列共同分段。
pub(super) fn masked<'a>(
    layers: &'a [Layer<'a>],
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<u8>> {
    let mut work = Work {
        left: settings.work,
        cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    masked_work(layers, settings, pool, &mut work)
}

pub(super) fn masked_work<'a>(
    layers: &'a [Layer<'a>],
    settings: Settings,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<ManagedVec<u8>> {
    if layers.is_empty() {
        return Err(Error::InvalidGeometry);
    }
    let Settings {
        width,
        height,
        edges,
        levels,
        sampling,
        ..
    } = settings;
    if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        return Err(Error::Limit);
    }
    let capacity = width.checked_mul(height).ok_or(Error::Limit)?;
    work.pay(capacity)?;
    let (mut table, mut winding) = prepare(layers, edges, pool, work)?;
    let mut area = ManagedVec::new(pool);
    if matches!(sampling, Sampling::Area) {
        table.levels.reserve_total(levels)?;
        area.resize(width, Area::ZERO)?;
    }
    let mut canvas = ManagedVec::new(pool);
    canvas.resize(capacity, 0)?;
    for (y, row) in canvas.chunks_exact_mut(width).enumerate() {
        work.pay(1)?;
        let lo = Q::from_usize(y)?;
        let hi = lo.add(Q::ONE)?;
        table.update(lo, hi, work)?;
        if table.active.is_empty() {
            // 沒有穿過這一列的輪廓。初始化的透明列已是精確結果。
            continue;
        }
        match sampling {
            Sampling::Center => table.centers(row, &mut winding, lo.add(Q::HALF)?, work)?,
            Sampling::Area => {
                work.pay(width)?;
                area.fill(Area::ZERO);
                table.accumulate(
                    width,
                    |x, end, value, budget| {
                        budget.pay(end - x - 1)?;
                        for cell in &mut area[x..end] {
                            cell.add(value)?;
                        }
                        Ok(())
                    },
                    &mut winding,
                    lo,
                    hi,
                    work,
                )?;
                for (byte, &coverage) in row.iter_mut().zip(area.iter()) {
                    work.pay(1)?;
                    *byte = coverage.alpha()?;
                }
            }
        }
    }
    cancelled(work.cancel)?;
    Ok(canvas)
}

/// 描邊三角形以共同繞向交付，覆蓋聯集維持單次混合。
pub(super) fn triangles(
    triangles: &[[[f64; 2]; 3]],
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<u8>> {
    let points = triangles.len().checked_mul(3).ok_or(Error::Limit)?;
    if points > settings.edges {
        return Err(Error::Limit);
    }
    let mut work = Work {
        left: settings.work,
        cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    let mut stored = ManagedVec::new(pool);
    stored.reserve_total(triangles.len())?;
    for &[a, b, c] in triangles {
        work.pay(1)?;
        let coordinate =
            |[x, y]: [f64; 2]| -> Result<Point> { Ok([Q::from_f64(x)?, Q::from_f64(y)?]) };
        stored.push([coordinate(a)?, coordinate(b)?, coordinate(c)?])?;
    }
    let mut contours = ManagedVec::<&[Point]>::new(pool);
    contours.reserve_total(stored.len())?;
    for triangle in stored.iter() {
        work.pay(1)?;
        contours.push(&triangle[..])?;
    }
    raster(
        &contours,
        FillRule::NonZero,
        Settings {
            work: work.left,
            ..settings
        },
        pool,
        cancel,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering as AtomicOrdering;

    use super::{
        AtomicBool, BufferPool, Error, FillRule, Layer, Point, Q, Run, Sampling, Settings, Work,
        masked, raster, runs, triangles,
    };
    use crate::buffers::ManagedVec;

    fn p(x: i128, y: i128) -> Point {
        [Q::new(x, 1).expect("整數 x"), Q::new(y, 1).expect("整數 y")]
    }

    fn settings(width: usize, height: usize, sampling: Sampling) -> Settings {
        Settings {
            width,
            height,
            sampling,
            slack: 0.,
            drift: 0.,
            edges: 64,
            levels: 64,
            work: 24_000,
        }
    }

    #[test]
    fn sparse_area_matches_dense_crossings_and_large_rectangles() {
        let pool = BufferPool::new(1 << 23);
        let cancel = AtomicBool::new(false);
        let bow = [p(-1, 0), p(9, 7), p(0, 7), p(8, 0)];
        let box_path = [p(1, 2), p(7, 2), p(7, 6), p(1, 6)];
        for rule in [FillRule::EvenOdd, FillRule::NonZero] {
            let layers = [Layer {
                contours: &[&bow, &box_path],
                rule,
            }];
            let limits = settings(9, 8, Sampling::Area);
            let dense = masked(&layers, limits, &pool, &cancel).expect("逐格面積");
            let mut actual = [0u8; 72];
            for run in runs(
                &layers,
                limits,
                &pool,
                &mut Work {
                    left: 196_608,
                    cancel: &cancel,
                    doubts: crate::render::scan::Doubts::default(),
                },
            )
            .expect("差分面積")
            .iter()
            {
                actual[9 * run.y + run.start..9 * run.y + run.end].fill(run.alpha);
            }
            assert_eq!(&actual, &dense[..]);
        }
        for size in [512, 2048, 4096] {
            let side = i128::try_from(size).expect("頁寬");
            let rect = [p(0, 0), p(side, 0), p(side, side), p(0, side)];
            let layers = [Layer {
                contours: &[&rect],
                rule: FillRule::NonZero,
            }];
            let mut work = Work {
                left: 196_608,
                cancel: &cancel,
                doubts: crate::render::scan::Doubts::default(),
            };
            let output = runs(
                &layers,
                settings(size, size, Sampling::Area),
                &pool,
                &mut work,
            )
            .expect("整頁常值");
            assert_eq!(output.len(), size);
            for (y, run) in output.iter().enumerate() {
                assert_eq!(
                    *run,
                    Run {
                        y,
                        start: 0,
                        end: size,
                        alpha: 255
                    }
                );
            }
            println!(
                "runs size={size} geometry={} peak={}",
                196_608 - work.left,
                pool.usage().peak
            );
        }
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn nested_contours_respect_both_fill_rules() {
        let pool = BufferPool::new(1 << 18);
        let cancel = AtomicBool::new(false);
        let outer = [p(0, 0), p(4, 0), p(4, 4), p(0, 4)];
        let mut inner = [p(1, 1), p(3, 1), p(3, 3), p(1, 3)];
        for sample in [Sampling::Area, Sampling::Center] {
            for (rule, count) in [(FillRule::NonZero, 16), (FillRule::EvenOdd, 12)] {
                let out = raster(
                    &[&outer, &inner],
                    rule,
                    settings(4, 4, sample),
                    &pool,
                    &cancel,
                )
                .expect("兩個同向閉合輪廓");
                assert_eq!(
                    out.iter().map(|&alpha| usize::from(alpha)).sum::<usize>(),
                    255 * count
                );
            }
        }
        inner.reverse();
        let out = raster(
            &[&outer, &inner],
            FillRule::NonZero,
            settings(4, 4, Sampling::Area),
            &pool,
            &cancel,
        )
        .expect("反向內輪廓");
        assert_eq!(
            &out[..],
            &[
                255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255
            ]
        );
    }

    #[test]
    fn crossings_and_exact_quantization_are_integrated() {
        let pool = BufferPool::new(1 << 18);
        let cancel = AtomicBool::new(false);
        let bow = [p(0, 0), p(1, 1), p(0, 1), p(1, 0)];
        let triangle = [p(0, 0), p(3, 1), p(0, 1)];
        for (contour, alpha) in [(&bow[..], 128), (&triangle[..], 213)] {
            for rule in [FillRule::EvenOdd, FillRule::NonZero] {
                let out = raster(
                    &[contour],
                    rule,
                    settings(1, 1, Sampling::Area),
                    &pool,
                    &cancel,
                )
                .expect("解析直邊面積");
                assert_eq!(&out[..], &[alpha]);
            }
        }
    }

    #[test]
    fn overlapping_positive_triangles_only_contribute_once() {
        let pool = BufferPool::new(1 << 18);
        let cancel = AtomicBool::new(false);
        let a = [[0., 0.], [1., 0.], [0., 1.]];
        let b = [[1., 0.], [1., 1.], [0., 1.]];
        let out = triangles(&[a, b, a], settings(1, 1, Sampling::Area), &pool, &cancel)
            .expect("重疊同繞向三角形");
        assert_eq!(&out[..], &[255]);
    }

    #[test]
    fn narrow_triangulated_strip_does_not_integrate_its_internal_diagonal() {
        let pool = BufferPool::new(1 << 18);
        let cancel = AtomicBool::new(false);
        let a = [0.123_456_789_012_345, 0.789_123_456_789_123];
        let b = [1.876_543_210_987_654, a[1]];
        let c = [b[0], 0.862_345_678_901_234];
        let d = [a[0], c[1]];
        // 每格覆蓋其寬與高的乘積，兩格皆落在 alpha 16 的量化區間。
        let out = triangles(
            &[[a, b, c], [a, c, d]],
            settings(2, 1, Sampling::Area),
            &pool,
            &cancel,
        )
        .expect("內部共邊不改變矩形覆蓋");
        assert_eq!(&out[..], &[16, 16]);
    }

    #[test]
    fn representative_straight_edge_page_has_bounded_residency() {
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let polygon = [p(0, 0), p(128, 128), p(0, 128)];
        let start = std::time::Instant::now();
        let result = raster(
            &[&polygon],
            FillRule::NonZero,
            Settings {
                work: 200_000,
                levels: 8,
                ..settings(128, 128, Sampling::Area)
            },
            &pool,
            &cancel,
        )
        .expect("解析三角形");
        let elapsed = start.elapsed();
        let opaque = 255 * (128 * 127 / 2);
        let partial = 128 * 128;
        assert_eq!(
            result.iter().map(|&v| usize::from(v)).sum::<usize>(),
            opaque + partial
        );
        assert_eq!(pool.usage().live, 128 * 128);
        let peak = pool.usage().peak;
        drop(result);
        assert_eq!(pool.usage().live, 0);
        println!(
            "128x128 triangle peak={peak} elapsed_us={}",
            elapsed.as_micros()
        );
    }

    #[test]
    fn pool_work_and_cancel_do_not_commit_canvas() {
        let pool = BufferPool::new(1024);
        let cancel = AtomicBool::new(false);
        let mut held = ManagedVec::new(&pool);
        held.resize(512, 7u8).expect("其他存活緩衝區");
        let rectangle = [p(0, 0), p(2, 0), p(2, 2), p(0, 2)];
        let limits = settings(2, 2, Sampling::Area);
        assert!(matches!(
            raster(&[&rectangle], FillRule::NonZero, limits, &pool, &cancel),
            Err(Error::Limit)
        ));
        assert_eq!(pool.usage().live, 512);
        assert!(held.iter().all(|&n| n == 7));
        drop(held);
        assert_eq!(pool.usage().live, 0);
        let pool = BufferPool::new(1 << 18);
        assert!(matches!(
            raster(
                &[&rectangle],
                FillRule::NonZero,
                Settings { work: 12, ..limits },
                &pool,
                &cancel
            ),
            Err(Error::Limit)
        ));
        assert_eq!(pool.usage().live, 0);
        cancel.store(true, AtomicOrdering::Relaxed);
        assert!(matches!(
            raster(&[&rectangle], FillRule::NonZero, limits, &pool, &cancel),
            Err(Error::Cancelled)
        ));
        assert_eq!(pool.usage().live, 0);
    }
}
