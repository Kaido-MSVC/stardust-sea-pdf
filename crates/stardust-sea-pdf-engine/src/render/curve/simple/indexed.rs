//! C1。將有向面積的常數部分放在區間終點，從右向左累加。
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
pub(in crate::render) struct Entry {
    pub(in crate::render) id: usize,
    pub(in crate::render) next: Option<usize>,
}

pub(in crate::render) fn activate(
    id: usize,
    active: std::ops::Range<usize>,
    heads: &mut [Option<usize>],
    entries: &mut ManagedVec<Entry>,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<()> {
    for row in active {
        work.pay(1)?;
        if entries.len() >= 4096 {
            return Err(Error::Limit);
        }
        let next = heads[row];
        heads[row] = Some(entries.len());
        super::super::push_charged(entries, Entry { id, next }, pool, &mut work.left)?;
    }
    Ok(())
}

pub(in crate::render) fn prefix(delta: &mut [I], start: usize, tail: I) {
    if start > 0 {
        delta[start - 1] = delta[start - 1].add(tail);
    }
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
    prefix(delta, columns.start, tail);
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
    (clip, slack): (Window, f64),
    output: &mut Surface,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<bool> {
    let cols = bounds.pixels(0);
    let rows = bounds.pixels(1);
    // 只有被矩形裁切線穿過的邊界格需要非單位積分。
    let mut interior = [cols.clone(), rows.clone()];
    for (axis, range) in interior.iter_mut().enumerate() {
        let [lo, hi] = clip[axis];
        let first = lo.pixel_bounds()?[1].max(0);
        let end = hi.pixel_bounds()?[0].max(0);
        range.start = range
            .start
            .max(usize::try_from(first).map_err(|_| Error::Limit)?);
        range.end = range
            .end
            .min(usize::try_from(end).map_err(|_| Error::Limit)?);
    }
    let mut heads = ManagedVec::new(pool);
    let mut entries = ManagedVec::new(pool);
    work.pay(rows.len())?;
    heads.resize(rows.len(), None)?;
    for (id, piece) in pieces.iter().enumerate() {
        work.pay(1)?;
        activate(
            id,
            span(hull(piece.points, 1), rows.start, rows.len()),
            &mut heads,
            &mut entries,
            pool,
            work,
        )?;
    }
    #[cfg(test)]
    if std::env::var_os("P3_OFFSET_DIR").is_some() {
        print!("active={} ", entries.len());
    }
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
            let resolved = if interior[0].contains(&(cols.start + x))
                && interior[1].contains(&y)
                && value.hi - value.lo <= 1. / 4096.
            {
                alpha(value, slack, [cols.start + x, y], work)?
            } else {
                None
            };
            if let Some(byte) = resolved {
                output.put(cols.start + x, y, byte)?;
            } else {
                // 單格未決時沿用同一份餘額，換軸重新證明。
                use super::super::unit;
                let col = cols.start + x;
                let cell = Rect {
                    lo: [unit(col)?, unit(y)?],
                    hi: [unit(col + 1)?, unit(y + 1)?],
                };
                if !super::paint(pieces, cell, (clip, slack), output, work)? {
                    if !interior[0].contains(&col) || !interior[1].contains(&y) {
                        return Ok(false);
                    }
                    let Some(byte) = centered(pieces, [col, y], slack, work)? else {
                        return Ok(false);
                    };
                    output.put(col, y, byte)?;
                }
            }
            area[x] = I::ZERO;
            delta[x] = I::ZERO;
        }
    }
    Ok(true)
}

// 閉合邊界上 ∮dF(y)=0。把每個橫帶的常數斜率從 x 扣掉，
// 讓交會處的未知權重只需支付局部水平殘差乘垂直總變差。
fn centered(
    pieces: &[Piece],
    cell: [usize; 2],
    slack: f64,
    work: &mut Work<'_>,
) -> Result<Option<u8>> {
    let origin = [coordinate(cell[0])?, coordinate(cell[1])?];
    let mut slope = [0.; 8];
    let band = |y: f64| (1..8).take_while(|i| y >= f64::from(*i) / 8.).count();
    let local = |piece: &Piece| {
        piece
            .points
            .map(|p| [p[0].sub(origin[0]), p[1].sub(origin[1])])
    };
    for piece in pieces {
        work.pay(1)?;
        if piece.weight.is_none() {
            let p = local(piece);
            let y = hull(p, 1);
            if y.hi > 0. && y.lo < 1. {
                slope[band(y.lo)] = hull(p, 0).unit().lo;
            }
        }
    }
    work.pay(slope.len())?;
    let mut prefix = [I::ZERO; 9];
    for (i, &m) in slope.iter().enumerate() {
        prefix[i + 1] = prefix[i].add(I::at(m).mul(I::at(0.125)));
    }
    // 各段斜率非負，跨帶端點區間也能直接由兩端取界。
    let potential = |y: I| {
        let at = |v: f64| -> Result<I> {
            let j = band(v);
            let start = coordinate(j)?.mul(I::at(0.125));
            Ok(prefix[j].add(I::at(v).sub(start).mul(I::at(slope[j]))))
        };
        let v = y.unit();
        Ok::<I, Error>(I {
            lo: at(v.lo)?.lo,
            hi: at(v.hi)?.hi,
        })
    };
    let mut value = I::ZERO;
    for piece in pieces {
        work.pay(1)?;
        let p = local(piece);
        let y = hull(p, 1);
        if y.hi <= 0. || y.lo >= 1. {
            continue;
        }
        let part = if let Some(weight) = piece.weight {
            let base = potential(p[3][1])?.sub(potential(p[0][1])?);
            contribution(p, 24, work)?
                .sub(base)
                .mul(I::at(f64::from(weight)))
        } else {
            let j = band(y.lo);
            let residual = if j == band(y.hi) {
                hull(p, 0).unit().sub(I::at(slope[j]))
            } else {
                I { lo: -1., hi: 1. }
            };
            variation(p).mul(residual)
        };
        value = value.add(part);
    }
    let value = value.unit();
    if value.hi - value.lo > 1. / 4096. {
        return Ok(None);
    }
    alpha(value, slack, cell, work)
}

#[test]
fn closed_boundary_handles_uncertain_vertical_piece() {
    use std::sync::atomic::AtomicBool;
    let cancel = AtomicBool::new(false);
    let mut work = Work {
        left: 1024,
        cancel: &cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    let edge = |x: f64, a: f64, b: f64, weight| {
        let point = |y| [I::at(x), I::at(y)];
        Piece {
            points: [point(a), point(a), point(b), point(b)],
            weight,
        }
    };
    // 寬 3/8、高 1 的矩形。水平邊的 dy 為零，故只列垂直邊。
    let mut pieces = [
        edge(0., 1., 0., Some(1)),
        edge(0.375, 0., 0.3, Some(1)),
        edge(0.375, 0.3, 0.35, None),
        edge(0.375, 0.35, 1., Some(1)),
    ];
    assert_eq!(centered(&pieces, [0; 2], 0., &mut work), Ok(Some(96)));
    // 跨帶時須保留未決面積，不可沿用首帶的斜率。
    pieces[2] = edge(0.375, 0.3, 0.45, None);
    pieces[3] = edge(0.375, 0.45, 1., Some(1));
    assert_eq!(centered(&pieces, [0; 2], 0., &mut work), Ok(None));
    work.left = 1;
    assert_eq!(centered(&pieces, [0; 2], 0., &mut work), Err(Error::Limit));
}
