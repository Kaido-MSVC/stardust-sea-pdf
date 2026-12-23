//! 以線段端點高度切帶，只有左右次序可能反轉時再隔離。
use super::fill::Winding;
use super::{
    AREA, CUT, Edge, Error, I, ManagedVec, Result, SORT, Trial, UNION, center, coord, hull, span,
    up,
};
use crate::render::curve::simple::indexed::prefix;

impl Edge {
    #[expect(clippy::float_cmp, reason = "精確共用頂點不需要內插")]
    fn x(self, y: f64) -> I {
        let [x0, y0] = self.start;
        let [x1, y1] = self.end;
        if y == y0 {
            return I::at(x0);
        }
        if y == y1 {
            return I::at(x1);
        }
        let dy = I::at(y1).sub(I::at(y0));
        // 次正規高度的倒數可能溢位。此時只使用線段的凸包。
        if dy.lo < f64::MIN_POSITIVE {
            return hull(I::at(x0), I::at(x1));
        }
        let t = I::at(y).sub(I::at(y0)).div_positive(dy).unit();
        I::at(x0).add(t.mul(I::at(x1).sub(I::at(x0))))
    }
}

/// 起點高度的 binary64 有序鍵。
fn key(e: Edge) -> u64 {
    let bits = e.start[1].to_bits();
    if e.start[1].is_sign_negative() {
        !bits
    } else {
        bits ^ (1 << 63)
    }
}

// 依有序鍵穩定分桶，略過整批相同的位元組。
fn digit(e: Edge, k: usize) -> usize {
    usize::from(key(e).to_le_bytes()[k])
}

impl Trial<'_> {
    fn sort(&mut self) -> Result<()> {
        let n = self.edges.len();
        if n < 2 {
            return Ok(());
        }
        self.meter.pay(SORT, n)?;
        let mut scratch = ManagedVec::new(self.pool);
        self.meter.initialize(&mut scratch, n, self.edges[0])?;
        if self.merge(&mut scratch)? {
            return Ok(());
        }
        for k in 0..8 {
            self.meter.pay(SORT, 256)?;
            let mut bins = [0_usize; 256];
            for &e in self.edges.iter() {
                self.meter.pay(SORT, 1)?;
                bins[digit(e, k)] += 1;
            }
            if bins[digit(self.edges[0], k)] == n {
                continue;
            }
            self.meter.pay(SORT, 256)?;
            let mut prefix_len = 0;
            for bin in &mut bins {
                let size = *bin;
                *bin = prefix_len;
                prefix_len += size;
            }
            for &e in self.edges.iter() {
                self.meter.pay(SORT, 1)?;
                let index = &mut bins[digit(e, k)];
                scratch[*index] = e;
                *index += 1;
            }
            std::mem::swap(&mut self.edges, &mut scratch);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Hit {
    id: usize,
    x: [I; 2],
    mid: f64,
    // 左鄰在兩邊剩餘共同定義域內皆不越過本邊。
    certified: Option<usize>,
    open: Option<(f64, bool)>,
}
struct Row {
    hits: ManagedVec<Hit>,
    sum: ManagedVec<I>,
    diff: ManagedVec<I>,
    error: f64,
    // 退場最小堆只存活動槽號。整批重排後重新建立。
    expiry: ManagedVec<usize>,
    valid: bool,
    watch: ManagedVec<usize>,
}

fn ramp(a: I, b: I) -> I {
    if a.lo >= 0. && b.lo >= 0. && a.hi <= 1. && b.hi <= 1. {
        return a.add(b).mul(I::at(0.5));
    }
    let (l, r) = if a.lo <= b.lo { (a, b) } else { (b, a) };
    let dx = r.sub(l);
    if dx.lo <= 1e-9 {
        return hull(a, b).unit();
    }
    // 截斷線性函數的梯形積分，跨過 1 時加上常數段。
    let u = l.unit();
    let v = r.unit();
    let flat = I {
        lo: (r.lo - 1.).max(0.),
        hi: (r.hi - 1.).max(0.),
    };
    let tail = if r.lo >= 1. {
        r.sub(I::ONE)
    } else if r.hi <= 1. {
        I::ZERO
    } else {
        I {
            lo: 0.,
            hi: up(flat.hi),
        }
    };
    if l.lo >= 1. {
        return I::ONE;
    }
    if l.hi > 1. {
        return hull(a, b).unit();
    }
    v.sub(u)
        .mul(u.add(v))
        .mul(I::at(0.5))
        .add(tail)
        .div_positive(dx)
        .unit()
}

impl Trial<'_> {
    fn integrate(&mut self, sum: &mut [I], diff: &mut [I], ends: [I; 2], signed: I) -> Result<()> {
        let start = self.grid.lo[0];
        let [a, b] = ends;
        let range = span(hull(a, b), self.grid.hi[0]);
        prefix(diff, range.start.saturating_sub(start), signed);
        for x in range.start.max(start)..range.end {
            self.meter.pay(AREA, 1)?;
            let origin = coord(x)?;
            let area = ramp(a.sub(origin), b.sub(origin));
            sum[x - start] = sum[x - start].add(signed.mul(area));
        }
        Ok(())
    }

    fn flush(&mut self, row: &mut Row, i: usize, y: f64) -> Result<()> {
        if let Some((begin, right)) = row.hits[i].open.take() {
            self.meter.pay(AREA, 1)?;
            let edge = self.edges[row.hits[i].id];
            let h = I::at(y).sub(I::at(begin));
            self.integrate(
                &mut row.sum,
                &mut row.diff,
                [edge.x(begin), edge.x(y)],
                if right { h } else { I::ZERO.sub(h) },
            )?;
        }
        Ok(())
    }

    // 線性差值的最小值在端點。新邊依帶內位置插入，猜錯順序交給 slab。
    fn stable(&mut self, row: &mut Row, old_len: usize, y: f64, top: f64) -> Result<bool> {
        let hits = &mut row.hits;
        let mid = y + (top - y) * 0.5;
        for i in old_len..hits.len() {
            let item = hits[i];
            let value = center(self.edges[item.id].x(mid));
            let mut k = i;
            while k > 0 {
                self.meter.pay(SORT, 1)?;
                if center(self.edges[hits[k - 1].id].x(mid)) <= value {
                    break;
                }
                hits[k] = hits[k - 1];
                k -= 1;
            }
            hits[k] = item;
        }
        let mut i = 1;
        let mut gap = 0.;
        while i < hits.len() {
            self.meter.pay(CUT, 1)?;
            let left = hits[i - 1].id;
            if hits[i].certified != Some(left) {
                let a = self.edges[left];
                let b = self.edges[hits[i].id];
                self.meter.pay(CUT, 2)?;
                let last = a.end[1].min(b.end[1]);
                if a.start[0].max(a.end[0]) > b.start[0].min(b.end[0])
                    && (a.x(y).hi > b.x(y).lo || a.x(last).hi > b.x(last).lo)
                {
                    self.meter.pay(SORT, 3)?;
                    if center(a.x(mid)) > center(b.x(mid)) {
                        hits.swap(i - 1, i);
                        i = i.saturating_sub(1).max(1);
                        continue;
                    }
                    let d = (a.x(y).hi - b.x(y).lo).max(a.x(top).hi - b.x(top).lo);
                    if d > 0. {
                        gap = up(gap + up(d));
                        if gap > 1e-8 {
                            return Ok(false);
                        }
                    }
                } else {
                    hits[i].certified = Some(left);
                }
            }
            i += 1;
        }
        if gap > 0. {
            let count = f64::from(u32::try_from(hits.len()).map_err(|_| Error::Limit)?);
            let h = I::at(top).sub(I::at(y));
            row.error = up(row.error + I::at(gap).mul(h).mul(I::at(2. * count)).hi);
        }
        Ok(true)
    }

    fn expiry_down(&mut self, row: &mut Row, mut i: usize) -> Result<()> {
        let ends = |slot: usize| self.edges[row.hits[slot].id].end[1];
        let heap = &mut row.expiry;
        let root = heap[i];
        while i < heap.len() / 2 {
            self.meter.pay(CUT, 2)?;
            let mut child = i * 2 + 1;
            if child + 1 < heap.len() && ends(heap[child + 1]) < ends(heap[child]) {
                child += 1;
            }
            if ends(root) <= ends(heap[child]) {
                break;
            }
            self.meter.pay(CUT, 1)?;
            heap[i] = heap[child];
            i = child;
        }
        self.meter.pay(CUT, 1)?;
        heap[i] = root;
        Ok(())
    }

    fn schedule(&mut self, row: &mut Row) -> Result<()> {
        row.expiry.truncate(0);
        if row.valid {
            for i in 0..row.hits.len() {
                self.meter.push(CUT, &mut row.expiry, i, self.pool)?;
            }
            for i in (0..row.hits.len() / 2).rev() {
                self.expiry_down(row, i)?;
            }
        }
        Ok(())
    }

    // 只有單一退場、單一進場且權重相等時，才可保留整列的覆蓋轉換。
    #[expect(clippy::float_cmp, reason = "只接受完全相同的弦端點")]
    fn continue_edge(
        &mut self,
        row: &mut Row,
        next: usize,
        y: f64,
        top: f64,
    ) -> Result<Option<f64>> {
        if !row.valid || row.expiry.is_empty() || next >= self.edges.len() {
            return Ok(None);
        }
        self.meter.pay(CUT, 2)?;
        let i = row.expiry[0];
        let old = self.edges[row.hits[i].id];
        let edge = self.edges[next];
        if old.end[1] != y
            || old.end != edge.start
            || (old.weight, old.layer) != (edge.weight, edge.layer)
        {
            return Ok(None);
        }
        let mut later = self
            .edges
            .get(next + 1)
            .map_or(top, |e| e.start[1].min(top));
        if later <= y {
            return Ok(None);
        }
        for &child in row.expiry.iter().skip(1).take(2) {
            self.meter.pay(CUT, 1)?;
            later = later.min(self.edges[row.hits[child].id].end[1]);
            if later <= y {
                return Ok(None);
            }
        }
        later = later.min(edge.end[1]);
        let mut gap = 0.;
        for &j in row.watch.iter() {
            self.meter.pay(CUT, 2)?;
            if j == i || j == i + 1 {
                return Ok(None);
            }
            let a = self.edges[row.hits[j - 1].id];
            let b = self.edges[row.hits[j].id];
            let d = (a.x(y).hi - b.x(y).lo).max(a.x(later).hi - b.x(later).lo);
            if d > 0. {
                gap = up(gap + up(d));
                if gap > 1e-8 {
                    return Ok(None);
                }
            }
        }
        // 舊證明已包含共同頂點，只須檢查新共同區間的另一端。
        for (l, r) in [
            (i.checked_sub(1), false),
            ((i + 1 < row.hits.len()).then_some(i + 1), true),
        ] {
            if let Some(j) = l {
                self.meter.pay(CUT, 1)?;
                let other = self.edges[row.hits[j].id];
                let end = edge.end[1].min(other.end[1]);
                let (a, b) = if r { (edge, other) } else { (other, edge) };
                if a.start[0].max(a.end[0]) > b.start[0].min(b.end[0]) {
                    self.meter.pay(CUT, 1)?;
                    if a.x(end).hi > b.x(end).lo {
                        return Ok(None);
                    }
                }
            }
        }
        self.meter.pay(UNION, 1)?;
        if gap > 0. {
            let count = f64::from(u32::try_from(row.hits.len()).map_err(|_| Error::Limit)?);
            let h = I::at(later).sub(I::at(y));
            row.error = up(row.error + I::at(gap).mul(h).mul(I::at(2. * count)).hi);
        }
        let role = row.hits[i].open.map(|(_, right)| (y, right));
        self.flush(row, i, y)?;
        row.hits[i].open = role;
        row.hits[i].id = next;
        row.hits[i].certified = i.checked_sub(1).map(|j| row.hits[j].id);
        if i + 1 < row.hits.len() {
            row.hits[i + 1].certified = Some(next);
        }
        self.expiry_down(row, 0)?;
        Ok(Some(later))
    }

    fn advance(&mut self, row: &mut Row, old_len: usize, y: f64, top: f64) -> Result<()> {
        if !self.stable(row, old_len, y, top)? {
            row.valid = false;
            for i in 0..row.hits.len() {
                self.meter.pay(UNION, 1)?;
                self.flush(row, i, y)?;
            }
            return self.slab(row, y, top, 0);
        }
        row.watch.truncate(0);
        row.valid = true;
        let mut winding = Winding::default();
        let mut inside = false;
        for i in 0..row.hits.len() {
            self.meter.pay(UNION, 1)?;
            if i > 0 && row.hits[i].certified != Some(row.hits[i - 1].id) {
                self.meter.push(CUT, &mut row.watch, i, self.pool)?;
            }
            let old = inside;
            inside = winding.cross(self.edges[row.hits[i].id], &self.rules);
            let side = (old != inside).then_some(old);
            if row.hits[i].open.map(|(_, right)| right) != side {
                self.flush(row, i, y)?;
                row.hits[i].open = side.map(|right| (y, right));
            }
        }
        if !winding.is_closed() {
            return Err(Error::InvalidGeometry);
        }
        Ok(())
    }

    fn slab(&mut self, row: &mut Row, y0: f64, y1: f64, depth: u8) -> Result<()> {
        let h = I::at(y1).sub(I::at(y0));
        let mut end = [f64::NEG_INFINITY; 2];
        let mut correction = 0.;
        let mut split = None;
        for i in 0..row.hits.len() {
            self.meter.pay(SORT, 1)?;
            let mut hit = row.hits[i];
            let edge = self.edges[hit.id];
            hit.x = [edge.x(y0), edge.x(y1)];
            hit.mid = center(hit.x[0]) + center(hit.x[1]);
            let mut k = i;
            while k > 0 {
                self.meter.pay(SORT, 1)?;
                if row.hits[k - 1].mid <= hit.mid {
                    break;
                }
                row.hits[k] = row.hits[k - 1];
                k -= 1;
            }
            row.hits[k] = hit;
        }
        for (i, hit) in row.hits.iter().enumerate() {
            self.meter.pay(CUT, 1)?;
            for (limit, x) in end.iter_mut().zip(hit.x) {
                if *limit > x.lo {
                    correction = up(correction + up(*limit - x.lo));
                }
                *limit = limit.max(x.hi);
            }
            if correction > 1e-8 && i > 0 {
                let prev = row.hits[i - 1];
                let [a, b] = [0, 1].map(|k| center(hit.x[k]) - center(prev.x[k]));
                let f = a / (a - b);
                if f > 0. && f < 1. {
                    split = Some(y0 + (y1 - y0) * f);
                }
                break;
            }
        }
        if correction > 1e-8 {
            if h.hi <= 1e-11 || depth == 48 {
                row.error = up(row.error + h.hi);
                return Ok(());
            }
            let mut y = split.unwrap_or(y0 + (y1 - y0) * 0.5);
            if y <= y0 || y >= y1 {
                y = y0 + (y1 - y0) * 0.5;
            }
            if y <= y0 || y >= y1 {
                row.error = up(row.error + h.hi);
                return Ok(());
            }
            self.slab(row, y0, y, depth + 1)?;
            return self.slab(row, y, y1, depth + 1);
        }
        row.error = up(row.error + I::at(correction).mul(h).mul(I::at(2.)).hi);
        let mut winding = Winding::default();
        let mut inside = false;
        for hit in row.hits.iter() {
            self.meter.pay(UNION, 1)?;
            let old = inside;
            inside = winding.cross(self.edges[hit.id], &self.rules);
            if old == inside {
                continue;
            }
            let signed = if old { h } else { I::ZERO.sub(h) };
            self.integrate(&mut row.sum, &mut row.diff, hit.x, signed)?;
        }
        if !winding.is_closed() {
            return Err(Error::InvalidGeometry);
        }
        Ok(())
    }

    /// 合併輸入中已排序的連續段。段數多到不划算時回傳 `false`。
    ///
    /// 兩種排序都穩定，結果相同。邊沿著輪廓依序加入，單調段通常很長；
    /// 逐位元組計數則有較高的固定成本。
    fn merge(&mut self, scratch: &mut ManagedVec<Edge>) -> Result<bool> {
        let n = self.edges.len();
        let mut runs = ManagedVec::new(self.pool);
        let mut end = 0;
        self.meter.push(SORT, &mut runs, end, self.pool)?;
        while end < n {
            let start = end;
            end += 1;
            let falls = |t: &Self, i: usize| i < n && key(t.edges[i]) < key(t.edges[i - 1]);
            let descending = falls(self, end);
            while end < n && falls(self, end) == descending {
                self.meter.pay(SORT, 1)?;
                end += 1;
            }
            self.meter.pay(SORT, 1)?;
            if descending {
                self.meter.pay(SORT, (end - start) / 2)?;
                self.edges[start..end].reverse();
            }
            self.meter.push(SORT, &mut runs, end, self.pool)?;
        }
        let levels = usize::try_from((runs.len() - 1).next_power_of_two().trailing_zeros())
            .map_err(|_| Error::Limit)?;
        if n * levels > 8 * (512 + 2 * n) {
            return Ok(false);
        }
        while runs.len() > 2 {
            let mut kept = 1;
            let mut i = 0;
            while i + 1 < runs.len() {
                let start = runs[i];
                let middle = runs[i + 1];
                let end = runs.get(i + 2).copied().unwrap_or(middle);
                let (mut left, mut right) = (start, middle);
                for target in start..end {
                    self.meter.pay(SORT, 1)?;
                    let first = right == end
                        || (left < middle && key(self.edges[left]) <= key(self.edges[right]));
                    let from = if first { &mut left } else { &mut right };
                    scratch[target] = self.edges[*from];
                    *from += 1;
                }
                runs[kept] = end;
                kept += 1;
                i += 2;
            }
            runs.truncate(kept);
            std::mem::swap(&mut self.edges, scratch);
        }
        Ok(true)
    }

    /// 這一列是否仍有未決像素。
    fn is_wanted(&self, y: usize) -> bool {
        let i = y - self.grid.lo[1];
        self.wanted.is_empty() || self.wanted[i] != self.wanted[i + 1]
    }

    pub(super) fn scan(&mut self) -> Result<()> {
        #[cfg(test)]
        let start = std::time::Instant::now();
        self.sort()?;
        #[cfg(test)]
        {
            self.meter.stats.sort_us += start.elapsed().as_micros();
        }
        let mut row = Row {
            hits: ManagedVec::new(self.pool),
            sum: ManagedVec::new(self.pool),
            diff: ManagedVec::new(self.pool),
            error: 0.,
            expiry: ManagedVec::new(self.pool),
            valid: false,
            watch: ManagedVec::new(self.pool),
        };
        let w = self.grid.width();
        self.meter.pay(AREA, w * 2)?;
        row.sum.resize(w, I::ZERO)?;
        row.diff.resize(w, I::ZERO)?;
        let mut next = 0;
        for y in self.grid.lo[1]..self.grid.hi[1] {
            if !self.is_wanted(y) {
                continue;
            }
            let mut bottom = coord(y)?.lo;
            let top = bottom + 1.;
            row.valid = false;
            while bottom < top {
                if let Some(boundary) = self.continue_edge(&mut row, next, bottom, top)? {
                    bottom = boundary;
                    next += 1;
                    continue;
                }
                self.meter.pay(CUT, 1)?;
                let mut boundary = top;
                let mut n = 0;
                for i in 0..row.hits.len() {
                    self.meter.pay(CUT, 1)?;
                    let hit = row.hits[i];
                    let end = self.edges[hit.id].end[1];
                    if end > bottom {
                        if n != i {
                            row.hits[n] = hit;
                        }
                        n += 1;
                        boundary = boundary.min(end);
                    } else {
                        self.flush(&mut row, i, bottom)?;
                    }
                }
                row.hits.truncate(n);
                while next < self.edges.len() {
                    self.meter.pay(CUT, 1)?;
                    let e = self.edges[next];
                    if e.start[1] > bottom {
                        boundary = boundary.min(e.start[1]);
                        break;
                    }
                    if e.end[1] > bottom {
                        self.meter.push(
                            CUT,
                            &mut row.hits,
                            Hit {
                                id: next,
                                x: [I::ZERO; 2],
                                mid: 0.,
                                certified: None,
                                open: None,
                            },
                            self.pool,
                        )?;
                        boundary = boundary.min(e.end[1]);
                    }
                    next += 1;
                }
                if boundary <= bottom {
                    return Err(Error::InvalidGeometry);
                }
                self.advance(&mut row, n, bottom, boundary)?;
                if boundary < top {
                    self.schedule(&mut row)?;
                }
                bottom = boundary;
            }
            self.settle(&mut row, y, top)?;
        }
        Ok(())
    }

    /// 結算一列：交付未積分的邊，再由右至左累加差分。
    fn settle(&mut self, row: &mut Row, y: usize, top: f64) -> Result<()> {
        let w = self.grid.width();
        for i in 0..row.hits.len() {
            self.meter.pay(AREA, 1)?;
            self.flush(row, i, top)?;
        }
        self.meter.pay(AREA, w)?;
        let mut sum = I::ZERO;
        for i in (0..w).rev() {
            let index = self.grid.id(self.grid.lo[0] + i, y);
            sum = sum.add(row.diff[i]);
            self.grid.area[index] = sum.add(row.sum[i]).add(I {
                lo: -row.error,
                hi: row.error,
            });
            row.diff[i] = I::ZERO;
            row.sum[i] = I::ZERO;
        }
        row.error = 0.;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuation_stops_at_next_expiry() {
        use super::super::{Affine, AtomicBool, BufferPool, Grid, ID, MAX_EDGES, Meter, Rules};
        let pool = BufferPool::new(256 << 20);
        let cancel = AtomicBool::new(false);
        let mut meter = Meter::new(&cancel);
        let grid = Grid::new(&pool, &mut meter, [0, 0], [1, 1]).unwrap();
        let mut t = Trial {
            meter,
            grid,
            pool: &pool,
            map: Affine::new(ID).unwrap(),
            r: 0.25,
            det: I::ONE,
            edges: ManagedVec::new(&pool),
            tol: 1e-5,
            passes: 1,
            rules: Rules::STROKE,
            max_edges: MAX_EDGES,
            wanted: ManagedVec::new(&pool),
        };
        for (x, lo, hi, w) in [
            (0.125, 0., 0.25, -1),
            (0.875, 0., 0.75, 1),
            (0.125, 0.25, 1., -1),
            (0.875, 0.75, 1., 1),
        ] {
            t.line([I::at(x), I::at(lo)], [I::at(x), I::at(hi)], w, 0., 0.)
                .unwrap();
        }
        t.scan().unwrap();
        assert_eq!(t.finish().unwrap(), 0);
        assert_eq!(t.grid.bytes[0], 191);
        drop(t);
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn tiny_height_and_clipped_ramp() {
        let step = f64::from_bits(1);
        let e = Edge {
            start: [-1., 0.],
            end: [2., 2. * step],
            weight: 1,
            layer: 0,
        };
        let value = e.x(step);
        assert!(value.lo <= 0.5 && value.hi >= 0.5);
        for (a, b) in [(-1., 2.), (2., -1.), (0.5, 0.5)] {
            let area = ramp(I::at(a), I::at(b));
            assert!(area.lo <= 0.5 && area.hi >= 0.5 && area.hi - area.lo < 1e-12);
        }
    }
}
