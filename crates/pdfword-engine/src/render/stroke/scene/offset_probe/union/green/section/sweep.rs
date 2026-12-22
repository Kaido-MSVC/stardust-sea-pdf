//! 以線段端點高度切帶，只有左右次序可能反轉時再隔離。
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

// 依 binary64 的有序鍵穩定分桶，略過整批相同的位元組。
fn digit(e: Edge, k: usize) -> usize {
    let bits = e.start[1].to_bits();
    let key = if e.start[1].is_sign_negative() {
        !bits
    } else {
        bits ^ (1 << 63)
    };
    usize::from(key.to_le_bytes()[k])
}

impl Trial<'_> {
    fn sort(&mut self) -> Result<()> {
        let n = self.edges.len();
        if n < 2 {
            return Ok(());
        }
        self.meter.pay(SORT, n)?;
        let mut scratch = ManagedVec::new(self.pool);
        scratch.resize(n, self.edges[0])?;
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

    fn advance(&mut self, row: &mut Row, old_len: usize, y: f64, top: f64) -> Result<()> {
        if !self.stable(row, old_len, y, top)? {
            for i in 0..row.hits.len() {
                self.meter.pay(UNION, 1)?;
                self.flush(row, i, y)?;
            }
            return self.slab(row, y, top, 0);
        }
        let mut count = 0_i32;
        for i in 0..row.hits.len() {
            self.meter.pay(UNION, 1)?;
            let old = count;
            count += self.edges[row.hits[i].id].weight;
            let side = ((old == 0) != (count == 0)).then_some(count == 0);
            if row.hits[i].open.map(|(_, right)| right) != side {
                self.flush(row, i, y)?;
                row.hits[i].open = side.map(|right| (y, right));
            }
        }
        if count != 0 {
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
        let mut count = 0_i32;
        for hit in row.hits.iter() {
            self.meter.pay(UNION, 1)?;
            let old = count;
            count += self.edges[hit.id].weight;
            if (old == 0) == (count == 0) {
                continue;
            }
            let signed = if count == 0 { h } else { I::ZERO.sub(h) };
            self.integrate(&mut row.sum, &mut row.diff, hit.x, signed)?;
        }
        if count != 0 {
            return Err(Error::InvalidGeometry);
        }
        Ok(())
    }

    pub(super) fn scan(&mut self) -> Result<()> {
        self.sort()?;
        let mut row = Row {
            hits: ManagedVec::new(self.pool),
            sum: ManagedVec::new(self.pool),
            diff: ManagedVec::new(self.pool),
            error: 0.,
        };
        let w = self.grid.width();
        self.meter.pay(AREA, w * 2)?;
        row.sum.resize(w, I::ZERO)?;
        row.diff.resize(w, I::ZERO)?;
        let mut next = 0;
        for y in self.grid.lo[1]..self.grid.hi[1] {
            let mut bottom = coord(y)?.lo;
            let top = bottom + 1.;
            while bottom < top {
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
                bottom = boundary;
            }
            for i in 0..row.hits.len() {
                self.meter.pay(AREA, 1)?;
                self.flush(&mut row, i, top)?;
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
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiny_height_and_clipped_ramp() {
        let step = f64::from_bits(1);
        let e = Edge {
            start: [-1., 0.],
            end: [2., 2. * step],
            weight: 1,
        };
        let value = e.x(step);
        assert!(value.lo <= 0.5 && value.hi >= 0.5);
        for (a, b) in [(-1., 2.), (2., -1.), (0.5, 0.5)] {
            let area = ramp(I::at(a), I::at(b));
            assert!(area.lo <= 0.5 && area.hi >= 0.5 && area.hi - area.lo < 1e-12);
        }
    }
}
