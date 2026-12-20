//! C1 測試。將有向面積的常數部分放在區間終點，從右向左累加。
use super::super::Surface;
use super::{
    BufferPool, Control, Error, I, ManagedVec, Piece, Rc, Rect, Result, Window, Work, alpha,
    integral, split, variation,
};

fn hull(points: [Control; 4], axis: usize) -> I {
    points.iter().fold(points[0][axis], |acc, p| I {
        lo: acc.lo.min(p[axis].lo),
        hi: acc.hi.max(p[axis].hi),
    })
}

#[expect(
    clippy::as_conversions,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    reason = "只轉換裁在 0 到 4096 的整數格界"
)]
fn span(value: I, origin: usize, len: usize) -> std::ops::Range<usize> {
    let local = |v: f64| {
        (v.clamp(0., 4096.) as usize)
            .saturating_sub(origin)
            .min(len)
    };
    local(value.lo.floor())..local(value.hi.ceil())
}

fn contribution(points: [Control; 4], depth: u8, work: &mut Work<'_>) -> Result<I> {
    work.pay(1)?;
    let x = hull(points, 0);
    let y = hull(points, 1);
    if x.hi <= 0. || y.hi <= 0. || y.lo >= 1. {
        return Ok(I::ZERO);
    }
    if x.lo >= 0. && x.hi <= 1. && y.lo >= 0. && y.hi <= 1. {
        return Ok(integral(points));
    }
    // ∫ clamp(x) d clamp(y) 的常數項可直接用兩端相減。
    // 剩餘項以 x 範圍乘 y 總變差包住，亦涵蓋折返。
    let range = x.unit();
    let residual = variation(points).mul(I::at(range.hi).sub(I::at(range.lo)));
    if residual.hi < 1e-10 || depth == 0 {
        let delta = points[3][1].unit().sub(points[0][1].unit());
        return Ok(delta.mul(I::at(range.lo)).add(residual));
    }
    let [a, b] = split(points, |a, b| {
        std::array::from_fn(|i| a[i].add(b[i]).mul(I::at(0.5)))
    });
    Ok(contribution(a, depth - 1, work)?.add(contribution(b, depth - 1, work)?))
}

fn coordinate(n: usize) -> Result<I> {
    Ok(I::integer(i128::try_from(n).map_err(|_| Error::Limit)?))
}

#[derive(Clone, Copy)]
struct Entry {
    id: usize,
    next: Option<usize>,
}

fn row_piece(
    piece: Piece,
    y: usize,
    x0: usize,
    area: &mut [I],
    delta: &mut [I],
    work: &mut Work<'_>,
) -> Result<()> {
    work.pay(1)?;
    let mut points = piece.points;
    let origin = coordinate(y)?;
    for p in &mut points {
        p[1] = p[1].sub(origin);
    }
    let columns = span(hull(points, 0), x0, area.len());
    let tail = if let Some(weight) = piece.weight {
        points[3][1]
            .unit()
            .sub(points[0][1].unit())
            .mul(I::at(f64::from(weight)))
    } else {
        variation(points)
    };
    if columns.start > 0 {
        delta[columns.start - 1] = delta[columns.start - 1].add(tail);
    }
    for x in columns {
        let left = coordinate(x0 + x)?;
        let shifted = points.map(|p| [p[0].sub(left), p[1]]);
        let part = if let Some(weight) = piece.weight {
            contribution(shifted, 24, work)?.mul(I::at(f64::from(weight)))
        } else {
            work.pay(1)?;
            variation(shifted).mul(hull(shifted, 0).unit())
        };
        area[x] = area[x].add(part);
    }
    Ok(())
}

pub(super) fn paint(
    pieces: &[Piece],
    bounds: Rect,
    clip: Window,
    output: &mut Surface,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<bool> {
    let cols = bounds.pixels(0);
    let rows = bounds.pixels(1);
    for (axis, range) in [cols.clone(), rows.clone()].into_iter().enumerate() {
        let [lo, hi] = clip[axis];
        if lo
            .compare(super::super::Q::from_usize(range.start)?)
            .is_gt()
            || hi.compare(super::super::Q::from_usize(range.end)?).is_lt()
        {
            return super::paint(pieces, bounds, clip, output, work);
        }
    }
    let mut heads = ManagedVec::new(pool);
    let mut entries = ManagedVec::new(pool);
    work.pay(rows.len())?;
    heads.resize(rows.len(), None)?;
    for (id, piece) in pieces.iter().enumerate() {
        work.pay(1)?;
        for row in span(hull(piece.points, 1), rows.start, rows.len()) {
            work.pay(1)?;
            if entries.len() >= 4096 {
                return Err(Error::Limit);
            }
            let next = heads[row];
            heads[row] = Some(entries.len());
            super::super::push(&mut entries, Entry { id, next }, pool)?;
        }
    }
    print!("active={} ", entries.len());
    let mut area = ManagedVec::new(pool);
    let mut delta = ManagedVec::new(pool);
    work.pay(2 * cols.len())?;
    area.resize(cols.len(), I::ZERO)?;
    delta.resize(cols.len(), I::ZERO)?;
    for (index, y) in rows.enumerate() {
        let mut head = heads[index];
        while let Some(i) = head {
            let entry = entries[i];
            row_piece(pieces[entry.id], y, cols.start, &mut area, &mut delta, work)?;
            head = entry.next;
        }
        work.pay(cols.len())?;
        let mut sum = I::ZERO;
        for x in (0..cols.len()).rev() {
            sum = sum.add(delta[x]);
            let value = sum.add(area[x]).unit();
            if value.hi - value.lo > 1. / 4096. {
                return Ok(false);
            }
            let Some(byte) = alpha(value, 0.)? else {
                return Ok(false);
            };
            output.put(cols.start + x, y, byte)?;
            area[x] = I::ZERO;
            delta[x] = I::ZERO;
        }
    }
    Ok(true)
}
