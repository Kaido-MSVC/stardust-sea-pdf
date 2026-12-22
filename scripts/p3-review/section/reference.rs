//! 獨立參考器。輸入限本機測試腳本轉出的有限座標，半徑正規化為 1。
#![forbid(unsafe_code)]
use std::{
    io::{self, Read},
    ops::{Add, Mul, Sub},
    time::Instant,
};

#[derive(Clone, Copy, Default, Debug)]
struct P(f64, f64);
impl Add for P {
    type Output = P;
    fn add(self, b: P) -> P {
        P(self.0 + b.0, self.1 + b.1)
    }
}
impl Sub for P {
    type Output = P;
    fn sub(self, b: P) -> P {
        P(self.0 - b.0, self.1 - b.1)
    }
}
impl Mul<f64> for P {
    type Output = P;
    fn mul(self, t: f64) -> P {
        P(self.0 * t, self.1 * t)
    }
}
impl P {
    fn dot(self, b: P) -> f64 {
        self.0 * b.0 + self.1 * b.1
    }
    fn sq(self) -> f64 {
        self.dot(self)
    }
    fn perp(self) -> P {
        P(-self.1, self.0)
    }
}
type Curve = [P; 4];
const PAD: f64 = 2e-10;
// 解讀為座標絕對誤差乘以局部尺度，避免把固定容差套用至遠距離內積。
fn guard(scale: f64) -> f64 {
    2e-10 * (1. + scale)
}

// 距離平方的六次 Bernstein 係數下界，兩端點提供可行上界。
fn search([a, b, c, d]: Curve, tol: f64, best: &mut P, depth: u8) -> f64 {
    if a.sq() < best.sq() {
        *best = a
    }
    if d.sq() < best.sq() {
        *best = d
    }
    let goal = best.sq() - tol;
    if goal <= 0. {
        return 0.;
    }
    let lower = a
        .sq()
        .min(d.sq())
        .min(a.dot(b))
        .min(c.dot(d))
        .min(0.4 * a.dot(c) + 0.6 * b.sq())
        .min(0.4 * b.dot(d) + 0.6 * c.sq())
        .min(0.1 * a.dot(d) + 0.9 * b.dot(c));
    if lower >= goal {
        let scale = a.sq().max(b.sq()).max(c.sq()).max(d.sq()).sqrt();
        return (lower - guard(scale)).max(0.);
    }
    assert!(depth < 36);
    let e = (a + b) * 0.5;
    let f = (b + c) * 0.5;
    let g = (c + d) * 0.5;
    let i = (e + f) * 0.5;
    let j = (f + g) * 0.5;
    let mid = (i + j) * 0.5;
    let mut halves = [[a, e, i, mid], [mid, j, g, d]];
    if a.sq() > d.sq() {
        halves.reverse()
    }
    search(halves[0], tol, best, depth + 1).min(search(halves[1], tol, best, depth + 1))
}
fn nearest(p: P, curves: &[Curve], tol: f64) -> (P, f64) {
    let mut best = P(1e9, 0.);
    let mut lower = f64::INFINITY;
    for q in curves {
        lower = lower.min(search(q.map(|b| p - b), tol, &mut best, 0));
    }
    (best, lower)
}
// 向外取一個相鄰值，零包含兩個符號。拒絕超出證明範圍的運算。
fn up(x: f64) -> f64 {
    assert!(x.is_finite() && x.abs() < f64::MAX);
    if x == 0. {
        f64::from_bits(1)
    } else if x > 0. {
        f64::from_bits(x.to_bits() + 1)
    } else {
        f64::from_bits(x.to_bits() - 1)
    }
}
fn down(x: f64) -> f64 {
    -up(-x)
}

// 中心對稱矩形與半平面交集比例。a、b 是已由 k 保護量補償的二進位數。
fn fraction(n: P, h: P, k: f64, upper: bool) -> f64 {
    let x = n.0.abs() * h.0;
    let y = n.1.abs() * h.1;
    let a = x.max(y);
    let b = x.min(y);
    let total = up(a + b);
    if k >= total {
        return 1.;
    }
    if k <= -total {
        return 0.;
    }
    if a == 0. {
        return if k >= 0. { 1. } else { 0. };
    }
    let round = if upper { up } else { down };
    let linear = |v: f64| round(0.5 + round(0.5 * round(v / a))).clamp(0., 1.);
    if k.abs() <= down(a - b) {
        return linear(k);
    }
    // 近座標軸或分支無法分離，捨去短軸並向所求方向補償投影。
    if b < 1e-100 || k.abs() <= up(a - b) {
        return linear(round(if upper { k + b } else { k - b }));
    }
    let tail_upper = upper == (k < 0.);
    let (out, opp) = if tail_upper {
        (up as fn(f64) -> f64, down as fn(f64) -> f64)
    } else {
        (down as fn(f64) -> f64, up as fn(f64) -> f64)
    };
    let d = out(out(a + b) - k.abs()).max(0.);
    let t = out(out(d * d) / opp(8. * a * b));
    if k < 0. { t } else { round(1. - t) }.clamp(0., 1.)
}

// 直接用 binary64 尾數與整數做半階比較。小於 2^-10 時必為零。
fn alpha(value: f64) -> u8 {
    assert!((0.0..=1.0).contains(&value));
    if value < 1. / 1024. {
        return 0;
    }
    let bits = value.to_bits();
    let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
    let shift = 1075 - (bits >> 52);
    u8::try_from((255 * mantissa + (1_u64 << (shift - 1))) >> shift).unwrap()
}
fn offsets(h: P) -> [P; 4] {
    [h, P(-h.0, h.1), h * (-1.), P(h.0, -h.1)]
}

struct Tile<'a> {
    curves: &'a [Curve],
    joins: &'a [Curve],
    nodes: u64,
    start: Instant,
}
impl Tile<'_> {
    fn area(&mut self, p: P, h: P, depth: u8) -> (f64, f64) {
        self.nodes += 1;
        if self.nodes % 65536 == 0 {
            assert!(self.nodes <= 200_000_000 && self.start.elapsed().as_secs() < 180)
        }
        let rho = h.sq();
        let tol = rho * 0.125 + PAD;
        let (n, lower) = nearest(p, self.curves, tol);
        let mut lo = 0.;
        let mut hi = 0.;
        let margin = guard(n.sq().sqrt() + rho.sqrt());
        if lower <= (1. + rho.sqrt()).powi(2) + margin {
            lo = fraction(n, h, 0.5 * (1. - n.sq() - rho) - margin, false);
            if lo == 1. {
                return (1., 1.);
            }
            let mut k = f64::NEG_INFINITY;
            for c in offsets(h) {
                let (_, bound) = nearest(p + c, self.curves, tol);
                k = k.max(0.5 * (1. - bound + rho) + n.dot(c) + margin)
            }
            hi = fraction(n, h, k, true);
        }
        for q in self.joins {
            let mut inner: f64 = 1.;
            let mut outer: f64 = 1.;
            for i in 0..4 {
                let edge = (q[i] - q[(i + 1) % 4]).perp();
                let k = edge.dot(q[i] - p);
                let margin = guard(edge.sq().sqrt() + (q[i] - p).sq().sqrt() + rho.sqrt());
                inner = down(inner - up(1. - fraction(edge, h, k - margin, false)));
                outer = outer.min(fraction(edge, h, k + margin, true));
                if outer == 0. {
                    break;
                }
            }
            lo = lo.max(inner);
            hi = up(hi + outer).min(1.);
            if lo == 1. {
                return (1., 1.);
            }
        }
        assert!(hi >= lo);
        if depth == 0 || hi - lo < 1e-10 {
            return (lo, hi);
        }
        let mut sum = (0., 0.);
        for c in offsets(h * 0.5) {
            let (a, b) = self.area(p + c, h * 0.5, depth - 1);
            sum.0 = down(sum.0 + down(a * 0.25)).max(0.);
            sum.1 = up(sum.1 + up(b * 0.25)).min(1.);
        }
        sum
    }
}
fn nearby(q: &Curve, p: P, h: P, r: f64) -> bool {
    let mut outside = 15;
    for b in q {
        let P(x, y) = *b - p;
        outside &= i32::from(x > h.0 + r)
            + 2 * i32::from(x < -h.0 - r)
            + 4 * i32::from(y > h.1 + r)
            + 8 * i32::from(y < -h.1 - r)
    }
    outside == 0
}

fn main() {
    let mut input = String::new();
    io::stdin()
        .take(16 << 20)
        .read_to_string(&mut input)
        .unwrap();
    let mut words = input.split_whitespace();
    let mut num = || words.next().unwrap().parse::<f64>().unwrap();
    let n = num() as usize;
    let m = num() as usize;
    let h = P(num(), num());
    assert!(n > 0 && m <= 1024 && h.0 > 0. && h.1 > 0. && h.sq() < 48. * 48.);
    let all: Vec<Curve> = (0..n + m)
        .map(|_| std::array::from_fn(|_| P(num(), num())))
        .collect();
    assert!(all.iter().flatten().all(|p| p.sq() < 301. * 301.));
    let start = Instant::now();
    let mut tile = Tile {
        curves: &[],
        joins: &[],
        nodes: 0,
        start,
    };
    let mut worst: f64 = 0.;
    let mut count = 0;
    let mut max_depth = 0;
    let mut curves = Vec::new();
    let mut joins = Vec::new();
    for row in input.lines().skip(n + m + 1) {
        let fields: Vec<f64> = row.split_whitespace().map(|s| s.parse().unwrap()).collect();
        let p = P(fields[0], fields[1]);
        assert!(p.0.abs() < 4096. && p.1.abs() < 4096.);
        curves.clear();
        joins.clear();
        curves.extend(
            all[..n]
                .iter()
                .filter(|q| nearby(q, p, h, 1. + PAD))
                .copied(),
        );
        joins.extend(all[n..].iter().filter(|q| nearby(q, p, h, PAD)).copied());
        if curves.is_empty() && joins.is_empty() {
            assert_eq!(fields[2], 0.);
            continue;
        }
        assert!(p.sq() < 400.0_f64.powi(2) && h.sq() < 48.0_f64.powi(2));
        let mut local = Tile {
            curves: &curves,
            joins: &joins,
            ..tile
        };
        for depth in [0, 4, 7, 9, 11, 13, 15, 17, 19] {
            let (a, b) = local.area(p, h, depth);
            let low = down(a - PAD).max(0.);
            let high = up(b + PAD).min(1.);
            let l = f64::from(alpha(low));
            let u = f64::from(alpha(high));
            assert!(
                l <= fields[2] && fields[2] <= u,
                "mismatch {row} {low}..{high}"
            );
            if l == u && up(high - low) <= 1. / 4096. {
                worst = worst.max(high - low);
                max_depth = max_depth.max(depth);
                count += 1;
                break;
            }
            assert!(depth < 19, "unresolved {row} {low}..{high}");
        }
        tile.nodes = local.nodes;
    }
    println!(
        "checked={count} nodes={} depth={max_depth} widest={worst:.9}",
        tile.nodes
    );
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_half_steps() {
        assert_eq!(alpha(0.), 0);
        assert_eq!(alpha(1.), 255);
        for k in 0..255_u8 {
            let numerator = 2 * u64::from(k) + 1;
            let center = numerator as f64 / 510.;
            for x in [down(center), center, up(center)] {
                // 直接以 x 的精確 2^-62 格點和 510x 比較，涵蓋正好 1/2 的中點。
                let scaled = (x * ((1_u64 << 62) as f64)) as u128;
                let expected = k + u8::from(510 * scaled >= (u128::from(numerator) << 62));
                assert_eq!(alpha(x), expected);
            }
        }
    }

    #[test]
    fn axis_and_corner() {
        for (n, h, k, expected) in [
            (P(1., 0.), P(1., 1.), 0., 0.5),
            (P(1., 1.), P(1., 1.), -1., 0.125),
            (P(1., 1.), P(1., 1.), 1., 0.875),
            (P(1., 1e-125), P(1., 1.), 1., 1.),
            (P(0., 0.), P(1., 1.), 0., 1.),
        ] {
            let lo = fraction(n, h, k, false);
            let hi = fraction(n, h, k, true);
            assert!(lo <= expected && expected <= hi && hi - lo <= 1e-12);
        }
    }
}
