//! ADR-007 固定圖形實驗。座標單位為 1/16 px，限小畫布。
#![forbid(unsafe_code)]
use std::rc::Rc;
#[derive(Debug, PartialEq)]
enum Error {
    Limit,
    Cancel,
}
type Result<T> = std::result::Result<T, Error>;
#[allow(dead_code)]
mod pool;
use pool::{BufferPool, ManagedVec};

type Point = (i64, i64);
type Edge = (Point, Point);
struct Trial {
    pool: Rc<BufferPool>,
    calls: usize,
    checks: usize,
    cancel: usize,
    reject: usize,
}
impl Trial {
    fn check(&mut self) -> Result<()> {
        self.checks = self.checks.checked_add(1).ok_or(Error::Limit)?;
        if self.checks == self.cancel {
            Err(Error::Cancel)
        } else {
            Ok(())
        }
    }
    fn storage<T>(&mut self, n: usize) -> Result<ManagedVec<T>> {
        self.check()?;
        self.calls = self.calls.checked_add(1).ok_or(Error::Limit)?;
        let mut v = ManagedVec::new(&self.pool);
        if self.calls == self.reject {
            return Err(Error::Limit);
        }
        v.reserve_total(n)?;
        Ok(v)
    }
}
// 禁止隱式成長。容量由此實驗的深度、週期及輪廓邊數決定。
fn emit<T>(v: &mut ManagedVec<T>, x: T) -> Result<()> {
    if v.len() >= v.capacity() {
        return Err(Error::Limit);
    }
    v.push(x)
}
// 二次曲線只在精確二等分的測例使用。二階差分限制弦偏差。
fn mid(a: Point, b: Point) -> Point {
    ((a.0 + b.0) / 2, (a.1 + b.1) / 2)
}
fn flatten(
    t: &mut Trial,
    e: &mut ManagedVec<Edge>,
    [a, b, c]: [Point; 3],
    depth: u8,
) -> Result<()> {
    t.check()?;
    if (a.0 - 2 * b.0 + c.0).abs().max((a.1 - 2 * b.1 + c.1).abs()) <= 4 {
        return emit(e, (a, c));
    }
    let next = depth.checked_sub(1).ok_or(Error::Limit)?;
    let (l, r) = (mid(a, b), mid(b, c));
    let m = mid(l, r);
    flatten(t, e, [a, l, m], next)?;
    flatten(t, e, [m, r, c], next)
}
fn polygon(t: &mut Trial, e: &mut ManagedVec<Edge>, p: &[Point]) -> Result<()> {
    t.check()?;
    for (&a, &b) in p.iter().zip(p.iter().cycle().skip(1)) {
        emit(e, (a, b))?
    }
    Ok(())
}
// 向右射線，半開 y 範圍。所有端點與樣點在 0..=192，叉積絕對值至多 73728。
fn inside(e: &[Edge], (x, y): Point, odd: bool) -> bool {
    let mut winding = 0i32;
    for &((a, b), (c, d)) in e {
        let side = (c - a) * (y - b) - (d - b) * (x - a);
        if b <= y && y < d && side > 0 {
            winding += 1
        }
        if d <= y && y < b && side < 0 {
            winding -= 1
        }
    }
    if odd { winding % 2 != 0 } else { winding != 0 }
}
const W: usize = 12;
fn paint(t: &mut Trial, e: &[Edge], odd: bool) -> Result<ManagedVec<u8>> {
    let mut page = t.storage(W.checked_mul(6).ok_or(Error::Limit)?)?;
    for y in 0..6 {
        t.check()?;
        for x in 0..12 {
            let mut hits = 0u8;
            for j in 0..8 {
                for i in 0..8 {
                    hits += u8::from(inside(e, (16 * x + 2 * i + 1, 16 * y + 2 * j + 1), odd));
                }
            }
            emit(&mut page, hits)?;
        }
    }
    t.check()?;
    Ok(page)
}
fn sum(page: &[u8]) -> u32 {
    page.iter().copied().map(u32::from).sum()
}

// 等長開關、水平平頭或方帽。起點 (2,3)，半寬 1。
fn stroke(t: &mut Trial, on: usize, extension: i64) -> Result<ManagedVec<u8>> {
    let step = on.checked_mul(2).filter(|&n| n > 0).ok_or(Error::Limit)?;
    let count = 128usize.div_ceil(step);
    if count > 16 {
        return Err(Error::Limit);
    }
    let mut spans = t.storage(count)?;
    for offset in (0..128usize).step_by(step) {
        t.check()?;
        let end = offset.checked_add(on).ok_or(Error::Limit)?.min(128);
        emit(
            &mut spans,
            (
                32 + i64::try_from(offset).map_err(|_| Error::Limit)?,
                32 + i64::try_from(end).map_err(|_| Error::Limit)?,
            ),
        )?;
    }
    let mut edges = t.storage(count.checked_mul(4).ok_or(Error::Limit)?)?;
    for &(x, y) in spans.iter() {
        let (a, b) = (x - extension, y + extension);
        polygon(t, &mut edges, &[(a, 32), (b, 32), (b, 64), (a, 64)])?;
    }
    paint(t, &edges, false)
}
// 入射向右，出射向上或原路折返。外側偏移線交於 (96,64)。
fn corner(t: &mut Trial, turn: Point, limit: i64) -> Result<u32> {
    let mut e = t.storage(12)?;
    polygon(t, &mut e, &[(16, 32), (80, 32), (80, 64), (16, 64)])?;
    let (dx, dy) = turn;
    let cross = dy;
    if cross == 0 && dx < 0 {
        // 尖點採削角，回程矩形維持相同繞向，不得相消或重複加深。
        polygon(t, &mut e, &[(80, 64), (16, 64), (16, 32), (80, 32)])?;
    } else if turn == (0, -1) {
        polygon(t, &mut e, &[(64, 16), (96, 16), (96, 48), (64, 48)])?;
        let tip = (96, 64);
        if 2 <= limit * limit {
            polygon(t, &mut e, &[(80, 48), (96, 48), tip, (80, 64)])?;
        } else {
            polygon(t, &mut e, &[(80, 48), (96, 48), (80, 64)])?;
        }
    } else {
        return Err(Error::Limit);
    }
    Ok(sum(&paint(t, &e, false)?))
}

fn main() -> Result<()> {
    let pool = BufferPool::new(pool::MAX_MANAGED_BYTES);
    let mut held = ManagedVec::new(&pool);
    held.resize(4096, 7u8)?;
    let base = pool.usage().live;
    let trial = |reject, cancel| Trial {
        pool: Rc::clone(&pool),
        calls: 0,
        checks: 0,
        reject,
        cancel,
    };
    let mut t = trial(0, 0);
    let page = stroke(&mut t, 8, 0)?;
    for (i, &v) in page.iter().enumerate() {
        assert_eq!(
            v,
            if (2..4).contains(&(i / W)) && (2..10).contains(&(i % W)) {
                32
            } else {
                0
            }
        );
    }
    let peak = pool.usage().peak;
    drop(page);
    for n in 1..=t.calls {
        assert_eq!(stroke(&mut trial(n, 0), 8, 0).unwrap_err(), Error::Limit);
        assert_eq!(pool.usage().live, base);
    }
    for n in 1..=t.checks {
        assert_eq!(stroke(&mut trial(0, n), 8, 0).unwrap_err(), Error::Cancel);
        assert_eq!(pool.usage().live, base);
    }
    println!(
        "dash reject={} cancel={} base={base} peak={peak}",
        t.calls, t.checks
    );
    for limit in [peak - 1, peak] {
        let p = BufferPool::new(limit);
        let mut asset = ManagedVec::new(&p);
        asset.resize(base, 7u8)?;
        let mut job = Trial {
            pool: Rc::clone(&p),
            ..trial(0, 0)
        };
        let result = stroke(&mut job, 8, 0).map(|v| sum(&v));
        assert_eq!(
            result,
            if limit == peak {
                Ok(512)
            } else {
                Err(Error::Limit)
            }
        );
        assert_eq!(p.usage().live, base);
        drop(asset);
        assert_eq!(p.usage().live, 0);
    }
    for (on, cap, area) in [(128, 0, 16), (32, 0, 8), (8, 0, 8), (128, 16, 20)] {
        let page = stroke(&mut t, on, cap)?;
        assert_eq!(sum(&page), area * 64);
        let alpha: u32 = page.iter().map(|&n| (u32::from(n) * 255 + 32) / 64).sum();
        println!("on={on}/16 extension={cap}/16 area={area} alpha={alpha}");
    }
    for n in [0, 1, usize::MAX] {
        assert_eq!(stroke(&mut t, n, 0).unwrap_err(), Error::Limit)
    }
    assert_eq!(corner(&mut t, (-1, 0), 2)?, 8 * 64);
    assert_eq!(corner(&mut t, (0, -1), 2)?, 12 * 64);
    // 斜邊穿過八個樣點，依半開規則排除，解析面積為 11.5。
    assert_eq!(corner(&mut t, (0, -1), 1)?, 11 * 64 + 28);
    let mut e = t.storage(8)?;
    let q = [(0, 64), (64, 0), (128, 64)];
    assert_eq!(flatten(&mut t, &mut e, q, 2), Err(Error::Limit));
    e.truncate(0);
    flatten(&mut t, &mut e, q, 3)?;
    assert_eq!(e.len(), 8);
    for (i, &(a, b)) in (0i64..).zip(e.iter()) {
        let exact = |k: i64| (16 * k, 64 - 16 * k + 2 * k * k);
        assert_eq!((a, b), (exact(i), exact(i + 1)));
    }
    e.truncate(0);
    for (a, b) in [(16, 80), (32, 64)] {
        polygon(&mut t, &mut e, &[(a, a), (b, a), (b, b), (a, b)])?;
    }
    assert_eq!(sum(&paint(&mut t, &e, false)?), 16 * 64);
    assert_eq!(sum(&paint(&mut t, &e, true)?), 12 * 64);
    drop(e);
    assert_eq!(pool.usage().live, base);
    drop(held);
    assert_eq!(pool.usage().live, 0);
    println!("PASS-H quad=8 cusp=8 miter=12 bevel=732/64 winding=16 parity=12 live=0");
    Ok(())
}

#[test]
fn fixed_cases() -> Result<()> {
    main()
}
