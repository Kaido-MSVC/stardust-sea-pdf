//! C2 限定兩個軸對齊矩形，座標以四分之一像素表示。
use super::{
    blend::{self, Premul},
    coverage::Rational as Q,
    scan::Work,
};
use crate::{
    Error, Result,
    buffers::{BufferPool, ManagedVec},
    content::BlendMode,
};
use std::{rc::Rc, sync::atomic::AtomicBool};

#[derive(Clone, Copy)]
struct Paint {
    axes: [[usize; 2]; 2],
    color: [u8; 4],
    opacity: Q,
}

fn cuts(
    size: usize,
    events: &[Paint],
    axis: usize,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
) -> Result<ManagedVec<usize>> {
    let mut cuts = ManagedVec::new(pool);
    let count = events
        .len()
        .checked_mul(4)
        .and_then(|n| n.checked_add(2))
        .ok_or(Error::Limit)?;
    if count > 4096 {
        return Err(Error::Limit);
    }
    work.pay(count)?;
    cuts.reserve_total(count)?;
    cuts.push(0)?;
    cuts.push(size)?;
    for event in events {
        for edge in event.axes[axis] {
            cuts.push((edge / 4).min(size))?;
            cuts.push(edge.div_ceil(4).min(size))?;
        }
    }
    work.pay(count * count)?;
    cuts.sort_unstable();
    Ok(cuts)
}

fn composite(events: &[Paint], point: [usize; 2], work: &mut Work<'_>) -> Result<[u8; 4]> {
    let mut pixel = [0; 4];
    for paint in events {
        work.pay(1)?;
        let mut units = 1;
        for (index, [lo, hi]) in point.into_iter().zip(paint.axes) {
            units *= (index * 4 + 4).min(hi).saturating_sub((index * 4).max(lo));
        }
        if units == 0 {
            continue;
        }
        let coverage = if units == 16 {
            255
        } else {
            work.pay(1)?;
            Q::new(i128::try_from(units).map_err(|_| Error::Limit)?, 16)?.alpha()?
        };
        work.pay(1)?;
        blend::over(
            &mut pixel,
            Premul::rgba8(paint.color)?,
            coverage,
            paint.opacity,
            BlendMode::Normal,
        )?;
    }
    work.pay(1)?;
    blend::to_straight(pixel)
}

fn stream(
    size: usize,
    events: &[Paint],
    pool: &Rc<BufferPool>,
    paint: &mut Work<'_>,
    page: &mut Work<'_>,
    mut sink: impl FnMut(usize, &[[u8; 4]]) -> Result<()>,
) -> Result<usize> {
    if !(1..=4096).contains(&size) {
        return Err(Error::Limit);
    }
    let xs = cuts(size, events, 0, pool, paint)?;
    let ys = cuts(size, events, 1, pool, paint)?;
    let mut row = ManagedVec::new(pool);
    let mut runs = 0;
    page.pay(size)?;
    row.resize(size, [0; 4])?;
    for pair in ys.windows(2) {
        let [top, bottom] = [pair[0], pair[1]];
        paint.pay(1)?;
        if top == bottom {
            continue;
        }
        for pair in xs.windows(2) {
            paint.pay(1)?;
            let [left, right] = [pair[0], pair[1]];
            if left == right {
                continue;
            }
            let color = composite(events, [left, top], paint)?;
            page.pay(right - left)?;
            row[left..right].fill(color);
            runs += 1;
        }
        for y in top..bottom {
            page.pay(size)?;
            sink(y, &row)?;
        }
    }
    page.pay(0)?;
    Ok(runs)
}

#[test]
fn delayed_rows_match_quantized_layers() {
    let pool = BufferPool::new(1 << 20);
    let cancel = AtomicBool::new(false);
    for n in [128, 512, 2048, 4096] {
        let mut paint = Work {
            left: 196_608,
            cancel: &cancel,
            doubts: crate::render::scan::Doubts::default(),
        };
        let mut page = Work {
            left: 1_000_000_000,
            cancel: &cancel,
            doubts: crate::render::scan::Doubts::default(),
        };
        let events = [
            Paint {
                axes: [[0, n * 4]; 2],
                color: [255, 0, 0, 255],
                opacity: Q::HALF,
            },
            Paint {
                axes: [[1, n * 2 + 1]; 2],
                color: [0, 0, 255, 255],
                opacity: Q::HALF,
            },
        ];
        let mut rows = 0;
        let runs = stream(n, &events, &pool, &mut paint, &mut page, |y, row| {
            assert_eq!(rows, y);
            assert_eq!(row.len(), n);
            // 獨立整數參考，先將半透明紅色量化為 128，再疊藍色。
            let width = |i| {
                if i == 0 {
                    3u32
                } else if i < n / 2 {
                    4
                } else {
                    u32::from(i == n / 2)
                }
            };
            for (x, &pixel) in row.iter().enumerate() {
                let mask = (width(x) * width(y) * 255 + 8) / 16;
                let red = (128 * (510 - mask) + 255) / 510;
                let blue = mask.div_ceil(2);
                let alpha = (128 * 510 + 127 * mask + 255) / 510;
                let straight = |c: u32| (255 * c + alpha / 2) / alpha;
                assert_eq!(
                    pixel.map(u32::from),
                    [straight(red), 0, straight(blue), alpha]
                );
            }
            rows += 1;
            Ok(())
        })
        .expect("整頁直通輸出");
        assert_eq!((rows, runs), (n, 16));
        assert_eq!(1_000_000_000 - page.left, n * n + 5 * n);
        println!(
            "C2 side={n} runs={runs} paint={} page={} bytes={} peak={}",
            196_608 - paint.left,
            1_000_000_000 - page.left,
            n * n * 4,
            pool.usage().peak
        );
        assert_eq!(pool.usage().live, 0);
    }
}

#[test]
fn rejection_returns_storage() {
    let pool = BufferPool::new(4096);
    let cancel = AtomicBool::new(false);
    let mut page = Work {
        left: 1_000,
        cancel: &cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    let mut paint = Work {
        left: 196_608,
        cancel: &cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    assert!(matches!(
        stream(128, &[], &pool, &mut paint, &mut page, |_, _| Ok(())),
        Err(Error::Limit)
    ));
    assert_eq!(pool.usage().live, 0);
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(
        stream(128, &[], &pool, &mut paint, &mut page, |_, _| Ok(())),
        Err(Error::Cancelled)
    ));
    assert_eq!(pool.usage().live, 0);
}
