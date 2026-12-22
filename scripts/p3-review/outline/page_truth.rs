//! 十頁整頁像素的獨立真值。
//!
//! 只用標準庫，不引用引擎的填色、描邊或合成程式。輸入是 page_truth.py 匯出的場景事件，
//! 曲線以密弦逼近並逐像素累計弦與曲線之間的面積上界。上界內可能跨越量化半階的像素列為
//! 未判定，不列入相符。合成依 ISO 32000 的 Normal 模式，每次繪製後量化為 8 位元。

use std::{collections::BTreeMap, env, fs, sync::Mutex, thread};

type P = [f64; 2];
type M = [f64; 6];
/// 浮點運算本身的餘裕。
const SLACK: f64 = 1e-9;

fn map(m: M, p: P) -> P {
    [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]]
}

/// 先套用 a 再套用 b。
fn then(a: M, b: M) -> M {
    let [x, y] = [map([b[0], b[1], b[2], b[3], 0., 0.], [a[0], a[1]]), map([b[0], b[1], b[2], b[3], 0., 0.], [a[2], a[3]])];
    let o = map(b, [a[4], a[5]]);
    [x[0], x[1], y[0], y[1], o[0], o[1]]
}

fn invert(m: M) -> M {
    let d = m[0] * m[3] - m[1] * m[2];
    let n = [m[3] / d, -m[1] / d, -m[2] / d, m[0] / d, 0., 0.];
    let o = map(n, [m[4], m[5]]);
    [n[0], n[1], n[2], n[3], -o[0], -o[1]]
}

#[derive(Clone, Copy)]
enum Seg {
    Move(P),
    Line(P),
    Cubic([P; 3]),
    Close,
}

#[derive(Clone)]
struct Stroke {
    color: [f64; 3],
    width: f64,
    cap: u8,
    join: u8,
    miter: f64,
    ctm: M,
}

struct Event {
    clip: Option<[f64; 4]>,
    fill: Option<([f64; 3], bool)>,
    stroke: Option<Stroke>,
    segs: Vec<Seg>,
}

struct Page {
    name: String,
    view: [f64; 4],
    events: Vec<Event>,
}

/// 線段與其兩側可能的偏差。
struct Edge {
    a: P,
    b: P,
    sign: i32,
    off: f64,
}

#[derive(Default)]
struct Shape {
    edges: Vec<Edge>,
}

impl Shape {
    fn line(&mut self, a: P, b: P, off: f64) {
        if a[1] < b[1] {
            self.edges.push(Edge { a, b, sign: 1, off });
        } else {
            self.edges.push(Edge { a: b, b: a, sign: -1, off });
        }
    }
    /// 凸多邊形，一律取同一方向，讓非零規則等於聯集。
    fn convex(&mut self, points: &[P], off: f64) {
        let n = points.len();
        let area: f64 = (0..n).map(|i| cross(points[i], points[(i + 1) % n])).sum();
        for i in 0..n {
            let (a, b) = (points[i], points[(i + 1) % n]);
            if area >= 0. { self.line(a, b, off) } else { self.line(b, a, off) }
        }
    }
}

fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

/// 弦數與偏差上界。三次曲線與等分弦的距離不超過 6·max|二階差分|/(8n²)。
fn chords(p: [P; 4], tol: f64) -> (usize, f64) {
    let second = |i: usize| {
        let d: P = std::array::from_fn(|k| p[i][k] - 2. * p[i + 1][k] + p[i + 2][k]);
        d[0].hypot(d[1])
    };
    let size = 0.75 * second(0).max(second(1));
    let n = (size / tol).sqrt().ceil().max(1.);
    (n as usize, size / (n * n))
}

fn at(p: [P; 4], t: f64) -> P {
    let u = 1. - t;
    let w = [u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t];
    std::array::from_fn(|k| (0..4).map(|i| w[i] * p[i][k]).sum())
}

fn fill_shape(segs: &[Seg], m: M, tol: f64) -> Shape {
    let mut shape = Shape::default();
    let (mut start, mut here) = ([0.; 2], [0.; 2]);
    for seg in segs {
        match *seg {
            Seg::Move(p) => {
                shape.line(here, start, 0.);
                start = map(m, p);
                here = start;
            }
            Seg::Line(p) => {
                let p = map(m, p);
                shape.line(here, p, 0.);
                here = p;
            }
            Seg::Cubic(c) => {
                let p = [here, map(m, c[0]), map(m, c[1]), map(m, c[2])];
                let (n, off) = chords(p, tol);
                for i in 1..=n {
                    let q = if i == n { p[3] } else { at(p, i as f64 / n as f64) };
                    shape.line(here, q, off);
                    here = q;
                }
            }
            Seg::Close => {
                shape.line(here, start, 0.);
                here = start;
            }
        }
    }
    shape.line(here, start, 0.);
    shape
}

/// 使用者空間中的描邊路徑。直線以控制點在三等分處的三次曲線表示。
struct Track {
    parts: Vec<([P; 4], bool)>,
    closed: bool,
}

fn tracks(segs: &[Seg], m: M) -> Vec<Track> {
    let mut all: Vec<(Track, P, P)> = Vec::new();
    for seg in segs {
        if let Seg::Move(p) = *seg {
            let p = map(m, p);
            all.push((Track { parts: Vec::new(), closed: false }, p, p));
            continue;
        }
        let (track, start, here) = all.last_mut().expect("先有起點");
        assert!(!track.closed, "封閉後未重新移動");
        let (points, curved) = match *seg {
            Seg::Cubic(c) => ([*here, map(m, c[0]), map(m, c[1]), map(m, c[2])], true),
            Seg::Line(p) => ([*here, *here, map(m, p), map(m, p)], false),
            _ => {
                track.closed = true;
                ([*here, *here, *start, *start], false)
            }
        };
        *here = points[3];
        if points.iter().any(|p| *p != points[0]) {
            track.parts.push((points, curved));
        }
    }
    all.into_iter().map(|t| t.0).collect()
}

fn unit(d: P) -> P {
    let l = d[0].hypot(d[1]);
    [d[0] / l, d[1] / l]
}

/// 單位切線。端點控制點重合時取下一個相異控制點。
fn tangent(p: [P; 4], t: f64) -> P {
    if t == 0. {
        return unit(sub(*p[1..].iter().find(|q| **q != p[0]).expect("非零長度"), p[0]));
    }
    if t == 1. {
        return unit(sub(p[3], *p[..3].iter().rev().find(|q| **q != p[3]).expect("非零長度")));
    }
    let u = 1. - t;
    let w = [u * u, 2. * u * t, t * t];
    unit(std::array::from_fn(|k| (0..3).map(|i| w[i] * (p[i + 1][k] - p[i][k])).sum()))
}

fn push(p: P, d: P, by: f64) -> P {
    [p[0] - d[1] * by, p[1] + d[0] * by]
}

/// 曲線兩側各偏移 h 的帶狀區域，兩側分開處理。
///
/// 映射 (s, t) → p(s) + t·n(s) 的 Jacobian 為正時，多邊形的繞數等於原像數，非零規則即為聯集。
/// 曲率半徑小於 h 的區段在內側會反向，沿相鄰法線的交點切成正負兩個多邊形，並將負的一側
/// 反轉為相同方向。兩側共用的中心線方向相反，恰好抵銷，因此不加入。
fn band(shape: &mut Shape, p: [P; 4], h: f64, device: M, scale: f64, tol: f64) {
    let turn: f64 = p
        .windows(3)
        .map(|w| {
            let (a, b) = (sub(w[1], w[0]), sub(w[2], w[1]));
            cross(a, b).atan2(a[0] * b[0] + a[1] * b[1]).abs()
        })
        .sum();
    let n = chords(p, tol).0.max((turn * (h / tol / 8.).sqrt()).ceil() as usize);
    let nodes: Vec<(P, P)> = (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            (if i == n { p[3] } else { at(p, t) }, tangent(p, t))
        })
        .collect();
    let positive = device[0] * device[3] - device[1] * device[2] > 0.;
    for s in [h, -h] {
        let flip = (s > 0.) != positive;
        let mut path = |points: &[P], offs: &[f64]| {
            for (w, off) in points.windows(2).zip(offs) {
                let (a, b) = (map(device, w[0]), map(device, w[1]));
                if flip { shape.line(b, a, *off) } else { shape.line(a, b, *off) }
            }
        };
        let far = |i: usize| push(nodes[i].0, nodes[i].1, s);
        // 偏移弦沿中心弦方向的長度；負值表示反向。
        let along = |i: usize| {
            let d = sub(nodes[i + 1].0, nodes[i].0);
            let l = d[0].hypot(d[1]);
            if l == 0. {
                return (0., 0.);
            }
            let e = sub(far(i + 1), far(i));
            (l, (e[0] * d[0] + e[1] * d[1]) / l)
        };
        // 弦長乘轉角的四分之一涵蓋轉向一致時的弓高。
        let bow = |i: usize| {
            let (u, v) = (nodes[i].1, nodes[i + 1].1);
            let angle = cross(u, v).atan2(u[0] * v[0] + u[1] * v[1]).abs();
            let d = sub(far(i + 1), far(i));
            ((d[0].hypot(d[1]) + along(i).0) * angle / 4. + h * angle * angle / 8.) * scale
        };
        let mut i = 0;
        while i < n {
            let (from, back) = (i, along(i).1 < 0.);
            while i < n && (along(i).1 < 0.) == back {
                i += 1;
            }
            let rim: Vec<P> = (from..=i).rev().map(far).collect();
            let offs: Vec<f64> = (from..i).rev().map(bow).collect();
            if !back {
                path(&rim, &offs);
                path(&[nodes[i].0, rim[0]], &[0.]);
                path(&[rim[rim.len() - 1], nodes[from].0], &[0.]);
                continue;
            }
            let folds: Vec<P> = (from..i)
                .rev()
                .map(|k| {
                    let (l, m) = along(k);
                    let t = l / (l - m);
                    std::array::from_fn(|j| {
                        ((nodes[k].0[j] + nodes[k + 1].0[j]) * (1. - t) + (far(k)[j] + far(k + 1)[j]) * t) / 2.
                    })
                })
                .collect();
            let mut near = vec![nodes[i].0];
            near.extend(&folds);
            near.push(nodes[from].0);
            let mut edge = vec![0.];
            edge.extend(&offs);
            path(&near, &edge);
            let mut beyond = vec![folds[folds.len() - 1]];
            beyond.extend(rim.iter().rev());
            beyond.extend(&folds);
            let mut edge = vec![0.];
            edge.extend(offs.iter().rev());
            edge.push(0.);
            edge.extend(&offs);
            path(&beyond, &edge);
        }
    }
}

fn stroke_shape(segs: &[Seg], stroke: &Stroke, page: M, tol: f64) -> Shape {
    let device = then(stroke.ctm, page);
    let scale = device[0].hypot(device[1]).max(device[2].hypot(device[3])) * 2f64.sqrt();
    let (h, fine) = (stroke.width / 2., tol / scale);
    let mut shape = Shape::default();
    for track in tracks(segs, invert(stroke.ctm)) {
        let n = track.parts.len();
        if n == 0 {
            // ISO 32000：單點子路徑只有圓端點才會繪製。
            assert!(stroke.cap != 1, "單點圓端點不在核對範圍");
            continue;
        }
        for (p, curved) in &track.parts {
            if *curved {
                band(&mut shape, *p, h, device, scale, fine);
            } else {
                let (a, b, u) = (p[0], p[3], tangent(*p, 0.));
                shape.convex(&[push(a, u, h), push(b, u, h), push(b, u, -h), push(a, u, -h)].map(|p| map(device, p)), 0.);
            }
        }
        let mut put = |points: &[P], off: f64| shape.convex(&points.iter().map(|p| map(device, *p)).collect::<Vec<_>>(), off);
        for i in 0..n {
            if !track.closed && i + 1 == n {
                break;
            }
            let (p, q) = (track.parts[i].0, track.parts[(i + 1) % n].0);
            let (b, u, w) = (p[3], tangent(p, 1.), tangent(q, 0.));
            let (turn, dot) = (cross(u, w), u[0] * w[0] + u[1] * w[1]);
            // 外側在轉彎的反方向。
            let s = if turn > 0. { -h } else { h };
            let (from, to) = (push(b, u, s), push(b, w, s));
            if stroke.join == 1 {
                pie(&mut put, b, from, to, turn, dot, fine, tol);
                continue;
            }
            put(&[b, from, to], 0.);
            // 斜接長度比為 1/cos(轉角/2)。
            let half = ((1. + dot) / 2.).sqrt();
            if stroke.join == 0 && half > 0. && 1. / half <= stroke.miter {
                let k = 1. / (2. * half * half);
                let tip = std::array::from_fn(|i| b[i] + (from[i] - b[i] + to[i] - b[i]) * k);
                put(&[b, from, tip, to], 0.);
            }
        }
        if !track.closed && stroke.cap != 0 {
            let (first, last) = (track.parts[0].0, track.parts[n - 1].0);
            let back = tangent(first, 0.);
            for (p, u) in [(first[0], [-back[0], -back[1]]), (last[3], tangent(last, 1.))] {
                let (a, b) = (push(p, u, -h), push(p, u, h));
                if stroke.cap == 1 {
                    pie(&mut put, p, a, b, 1., -1., fine, tol);
                } else {
                    let ahead = |q: P| [q[0] + u[0] * h, q[1] + u[1] * h];
                    put(&[a, ahead(a), ahead(b), b], 0.);
                }
            }
        }
    }
    shape
}

/// 從 from 到 to 的扇形，以密弦逼近。
#[expect(clippy::too_many_arguments, reason = "獨立核對工具")]
fn pie(put: &mut impl FnMut(&[P], f64), c: P, from: P, to: P, turn: f64, dot: f64, tol: f64, off: f64) {
    let angle = turn.abs().atan2(dot).abs();
    let angle = if dot == -1. { std::f64::consts::PI } else { angle } * if turn >= 0. { 1. } else { -1. };
    let r = (from[0] - c[0]).hypot(from[1] - c[1]);
    let n = (angle.abs() * (r / (8. * tol)).sqrt()).ceil().max(1.) as usize;
    let mut points = vec![c, from];
    for i in 1..n {
        let (s, k) = (angle * i as f64 / n as f64).sin_cos();
        let d = sub(from, c);
        points.push([c[0] + d[0] * k - d[1] * s, c[1] + d[0] * s + d[1] * k]);
    }
    points.push(to);
    put(&points, off);
}

/// ∫ clamp(x, 0, 1) 在 x 由 a 線性變到 b 時的平均值。
fn mean(a: f64, b: f64) -> f64 {
    let (a, b) = if a < b { (a, b) } else { (b, a) };
    if b <= 0. {
        0.
    } else if a >= 1. {
        1.
    } else if a >= 0. && b <= 1. {
        (a + b) / 2.
    } else {
        let (l, r) = (a.max(0.), b.min(1.));
        ((r - l) * (l + r) / 2. + (b - r)) / (b - a)
    }
}

/// 逐像素的面積與誤差。鍵為 (y, x)。
fn cover(shape: &Shape, even: bool, clip: [f64; 4], size: [usize; 2], rows: Option<&[usize]>) -> BTreeMap<(usize, usize), (f64, f64)> {
    let mut out: BTreeMap<(usize, usize), (f64, f64)> = BTreeMap::new();
    let mut edges: Vec<&Edge> = shape.edges.iter().filter(|e| e.b[1] > e.a[1]).collect();
    edges.sort_by(|a, b| a.a[1].total_cmp(&b.a[1]));
    let Some(low) = edges.first().map(|e| e.a[1].max(clip[1])) else { return out };
    let high = edges.iter().fold(f64::MIN, |v, e| v.max(e.b[1])).min(clip[3]);
    if low >= high {
        return out;
    }
    let mut live: Vec<&Edge> = Vec::new();
    let mut next = 0;
    let mut cuts = Vec::new();
    for y in (low.floor().max(0.) as usize)..(high.ceil() as usize).min(size[1]) {
        let (top, bottom) = ((y as f64).max(low), (y as f64 + 1.).min(high));
        while next < edges.len() && edges[next].a[1] < bottom {
            live.push(edges[next]);
            next += 1;
        }
        live.retain(|e| e.b[1] > top);
        if rows.is_some_and(|r| r.binary_search(&y).is_err()) {
            continue;
        }
        cuts.clear();
        cuts.extend([top, bottom]);
        cuts.extend(live.iter().flat_map(|e| [e.a[1], e.b[1]]).filter(|v| *v > top && *v < bottom));
        cuts.sort_by(f64::total_cmp);
        cuts.dedup();
        // live 依上端排序，因此每個細帶只需補進新開始的邊。
        let (mut open, mut from): (Vec<&Edge>, usize) = (Vec::new(), 0);
        for i in 1..cuts.len() {
            open.retain(|e| e.b[1] >= cuts[i]);
            while from < live.len() && live[from].a[1] <= cuts[i - 1] {
                if live[from].b[1] >= cuts[i] {
                    open.push(live[from]);
                }
                from += 1;
            }
            slab(&open, cuts[i - 1], cuts[i], even, clip, size[0], y, &mut out, 0);
        }
        // 弦的偏差只影響所在像素及其鄰接像素。
        for e in &live {
            if e.off == 0. {
                continue;
            }
            let (t, b) = (e.a[1].max(top), e.b[1].min(bottom));
            if t >= b {
                continue;
            }
            let (l, r) = (x_at(e, t), x_at(e, b));
            let length = (r - l).hypot(b - t) + 2. * e.off;
            let (l, r) = (l.min(r).max(clip[0]) - e.off, l.max(r).min(clip[2]) + e.off);
            for x in (l.floor().max(0.) as usize)..=(r.floor().max(0.) as usize).min(size[0] - 1) {
                out.entry((y, x)).or_default().1 += e.off * length;
                if t - e.off < y as f64 && y > 0 && rows.is_none_or(|r| r.binary_search(&(y - 1)).is_ok()) {
                    out.entry((y - 1, x)).or_default().1 += e.off * length;
                }
                if b + e.off > y as f64 + 1. && y + 1 < size[1] && rows.is_none_or(|r| r.binary_search(&(y + 1)).is_ok()) {
                    out.entry((y + 1, x)).or_default().1 += e.off * length;
                }
            }
        }
    }
    out
}

fn x_at(e: &Edge, y: f64) -> f64 {
    if y <= e.a[1] {
        e.a[0]
    } else if y >= e.b[1] {
        e.b[0]
    } else {
        e.a[0] + (y - e.a[1]) / (e.b[1] - e.a[1]) * (e.b[0] - e.a[0])
    }
}

#[expect(clippy::too_many_arguments, reason = "獨立核對工具")]
fn slab(live: &[&Edge], top: f64, bottom: f64, even: bool, clip: [f64; 4], width: usize, y: usize, out: &mut BTreeMap<(usize, usize), (f64, f64)>, depth: usize) {
    let mut row: Vec<(f64, f64, i32)> = live
        .iter()
        .filter(|e| e.a[1] <= top && e.b[1] >= bottom)
        .map(|e| (x_at(e, top), x_at(e, bottom), e.sign))
        .collect();
    row.sort_by(|a, b| (a.0 + a.1).total_cmp(&(b.0 + b.1)));
    // 端點順序與中點順序不同代表列內有交點，由交點切開。
    if depth < 60 {
        let mut split = None;
        for w in row.windows(2) {
            let (p, q) = (w[0], w[1]);
            let (d0, d1) = (q.0 - p.0, q.1 - p.1);
            if d0 * d1 < 0. && d0.abs().min(d1.abs()) > 1e-13 {
                let v = top + (bottom - top) * d0 / (d0 - d1);
                if v > top && v < bottom {
                    split = Some(v);
                    break;
                }
            }
        }
        if let Some(v) = split {
            slab(live, top, v, even, clip, width, y, out, depth + 1);
            slab(live, v, bottom, even, clip, width, y, out, depth + 1);
            return;
        }
    }
    let height = bottom - top;
    let mut count = 0;
    let mut open = None;
    for (a, b, sign) in row {
        let before = if even { count & 1 != 0 } else { count != 0 };
        count += sign;
        let after = if even { count & 1 != 0 } else { count != 0 };
        if !before && after {
            open = Some((a, b));
        } else if before && !after {
            let (l0, l1) = open.take().expect("成對");
            span([l0, l1], [a, b], height, clip, width, y, out);
        }
    }
    assert!(count == 0 && open.is_none(), "輪廓未封閉");
}

fn span(left: P, right: P, height: f64, clip: [f64; 4], width: usize, y: usize, out: &mut BTreeMap<(usize, usize), (f64, f64)>) {
    let from = left[0].min(left[1]).max(clip[0]).max(0.);
    let to = right[0].max(right[1]).min(clip[2]).min(width as f64);
    if from >= to {
        return;
    }
    for x in from.floor() as usize..(to.ceil() as usize).min(width) {
        // 裁切後的像素範圍。
        let (l, r) = (clip[0].max(x as f64), clip[2].min(x as f64 + 1.));
        if l >= r {
            continue;
        }
        let part = |e: P| mean((e[0] - l) / (r - l), (e[1] - l) / (r - l));
        let area = (part(right) - part(left)) * (r - l) * height;
        if area > 0. {
            out.entry((y, x)).or_default().0 += area;
        }
    }
}

fn level(v: f64) -> i32 {
    (255. * v + 0.5).floor() as i32
}

/// 量化後的覆蓋率；None 為未判定。
type Mask = Vec<((usize, usize), Option<i32>)>;

fn quantize(cells: BTreeMap<(usize, usize), (f64, f64)>) -> Mask {
    cells
        .into_iter()
        .filter_map(|(k, (a, e))| {
            let e = e + SLACK;
            let (l, h) = (level((a - e).clamp(0., 1.)), level((a + e).clamp(0., 1.)));
            (h > 0).then_some((k, (l == h).then_some(l)))
        })
        .collect()
}

fn mask(make: &dyn Fn(f64) -> Shape, even: bool, clip: [f64; 4], size: [usize; 2]) -> Mask {
    let mut best = quantize(cover(&make(1e-4), even, clip, size, None));
    for tol in [1e-5, 1e-6, 1e-7] {
        let mut rows: Vec<usize> = best.iter().filter(|(_, v)| v.is_none()).map(|((y, _), _)| *y).collect();
        rows.dedup();
        if rows.is_empty() {
            break;
        }
        let fine = quantize(cover(&make(tol), even, clip, size, Some(&rows)));
        best.retain(|((y, _), _)| rows.binary_search(y).is_err());
        best.extend(fine);
    }
    best
}

type Layer = ([f64; 3], Mask);

fn draw(event: &Event, page: M, size: [usize; 2]) -> Vec<Layer> {
    let full = [0., 0., size[0] as f64, size[1] as f64];
    let clip = event.clip.map_or(full, |c| {
        let (a, b) = (map(page, [c[0], c[1]]), map(page, [c[2], c[3]]));
        [a[0].min(b[0]).max(0.), a[1].min(b[1]).max(0.), a[0].max(b[0]).min(full[2]), a[1].max(b[1]).min(full[3])]
    });
    let mut out = Vec::new();
    if let Some((color, even)) = event.fill {
        out.push((color, mask(&|tol| fill_shape(&event.segs, page, tol), even, clip, size)));
    }
    if let Some(s) = &event.stroke {
        if !event.segs.is_empty() {
            out.push((s.color, mask(&|tol| stroke_shape(&event.segs, s, page, tol.max(1e-6)), false, clip, size)));
        }
    }
    out
}

/// 逐事件合成。None 代表受未判定覆蓋率影響的像素。
fn paint(layers: &[Layer], size: [usize; 2]) -> Vec<Option<[u8; 4]>> {
    let mut canvas = vec![Some([0i32; 4]); size[0] * size[1]];
    for (color, mask) in layers {
        for ((y, x), value) in mask {
            let cell = &mut canvas[y * size[0] + x];
            let (Some(back), Some(alpha)) = (*cell, *value) else {
                *cell = None;
                continue;
            };
            let mut next = [0; 4];
            for k in 0..4 {
                let source = if k == 3 { 1. } else { color[k] };
                let v = source * f64::from(alpha) + f64::from(back[k] * (255 - alpha)) / 255. + 0.5;
                // 非整數色彩離量化界線太近時不作判定。
                if source != 0. && source != 1. && (v - v.round()).abs() < SLACK {
                    *cell = None;
                    break;
                }
                next[k] = v.floor() as i32;
            }
            if cell.is_some() {
                *cell = Some(next);
            }
        }
    }
    canvas
        .into_iter()
        .map(|c| {
            c.map(|[r, g, b, a]| {
                if a == 0 {
                    return [0; 4];
                }
                // 還原為直通色彩，以整數作四捨五入。
                let v = |c: i32| ((2 * 255 * c + a) / (2 * a)).min(255) as u8;
                [v(r), v(g), v(b), a as u8]
            })
        })
        .collect()
}

fn parse(text: &str) -> Vec<Page> {
    let mut pages: Vec<Page> = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let num = |w: &mut dyn Iterator<Item = &str>| w.next().expect("數值").parse::<f64>().expect("數值");
        match words.next() {
            Some("page") => {
                let name = words.next().expect("名稱").to_owned();
                let view = std::array::from_fn(|_| num(&mut words));
                pages.push(Page { name, view, events: Vec::new() });
            }
            Some("event") => pages.last_mut().expect("頁").events.push(Event { clip: None, fill: None, stroke: None, segs: Vec::new() }),
            Some(kind) => {
                let Some(event) = pages.last_mut().and_then(|p| p.events.last_mut()) else { continue };
                match kind {
                    "clip" => event.clip = Some(std::array::from_fn(|_| num(&mut words))),
                    "fill" => event.fill = Some((std::array::from_fn(|_| num(&mut words)), num(&mut words) != 0.)),
                    "stroke" => {
                        event.stroke = Some(Stroke {
                            color: std::array::from_fn(|_| num(&mut words)),
                            width: num(&mut words),
                            cap: num(&mut words) as u8,
                            join: num(&mut words) as u8,
                            miter: num(&mut words),
                            ctm: std::array::from_fn(|_| num(&mut words)),
                        });
                    }
                    "m" => event.segs.push(Seg::Move(std::array::from_fn(|_| num(&mut words)))),
                    "l" => event.segs.push(Seg::Line(std::array::from_fn(|_| num(&mut words)))),
                    "c" => event.segs.push(Seg::Cubic(std::array::from_fn(|_| std::array::from_fn(|_| num(&mut words))))),
                    "h" => event.segs.push(Seg::Close),
                    _ => {}
                }
            }
            None => {}
        }
    }
    pages
}

/// 該頁指定事件的描邊遮罩。逐像素比對引擎匯出的 A8，外側像素也必須為零。
fn stroke(args: &[String]) {
    let pages = parse(&fs::read_to_string(&args[2]).expect("場景"));
    let page = pages.iter().find(|p| p.name == args[3]).expect("頁");
    let mut event = page.events.get(args[4].parse::<usize>().expect("事件")).expect("事件");
    let only = Event { clip: event.clip, fill: None, stroke: event.stroke.clone(), segs: event.segs.clone() };
    event = &only;
    let size: [usize; 2] = [args[6].parse().expect("寬"), args[7].parse().expect("高")];
    let layers = draw(event, device(page, size), size);
    let mut actual = BTreeMap::new();
    for line in fs::read_to_string(&args[5]).expect("引擎遮罩").lines().skip(1) {
        let v: Vec<usize> = line.split(' ').take(3).map(|v| v.parse().expect("數值")).collect();
        assert!(actual.insert((v[1], v[0]), v[2] as i32).is_none(), "像素重複");
    }
    let (mut ink, mut edge, mut wrong, mut open) = (0, 0, 0, 0);
    for (cell, truth) in &layers[0].1 {
        let found = actual.remove(cell).unwrap_or(0);
        let Some(truth) = truth else {
            open += 1;
            continue;
        };
        ink += usize::from(*truth > 0);
        edge += usize::from(*truth > 0 && *truth < 255);
        if *truth != found {
            wrong += 1;
            if wrong <= 3 {
                eprintln!("{} {cell:?} truth={truth} actual={found}", args[5]);
            }
        }
    }
    let extra = actual.values().filter(|v| **v != 0).count();
    println!("{},{},{},{},{ink},{edge},{wrong},{extra},{open}", args[3], args[4], size[0], size[1]);
    std::process::exit(i32::from(wrong + extra > 0));
}

fn device(page: &Page, size: [usize; 2]) -> M {
    let [l, b, r, t] = page.view;
    let (sx, sy) = (size[0] as f64 / (r - l), size[1] as f64 / (t - b));
    [sx, 0., 0., -sy, -l * sx, t * sy]
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args[1] == "stroke" {
        return stroke(&args);
    }
    let pages = parse(&fs::read_to_string(&args[1]).expect("場景"));
    let size: [usize; 2] = [args[3].parse().expect("寬"), args[4].parse().expect("高")];
    println!("page,width,height,events,ink,edge,wrong,undecided,max_error");
    let mut failed = pages.is_empty();
    for page in &pages {
        let device = device(page, size);
        let next = Mutex::new(0);
        let done = Mutex::new(vec![Vec::new(); page.events.len()]);
        thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| loop {
                    let i = {
                        let mut n = next.lock().expect("鎖");
                        *n += 1;
                        *n - 1
                    };
                    let Some(event) = page.events.get(i) else { break };
                    let layers = draw(event, device, size);
                    done.lock().expect("鎖")[i] = layers;
                });
            }
        });
        let layers: Vec<Layer> = done.into_inner().expect("鎖").into_iter().flatten().collect();
        let truth = paint(&layers, size);
        let raw = fs::read(format!("{}/{}.rgba", args[2], page.name)).expect("引擎輸出");
        assert_eq!(raw.len(), truth.len() * 4, "輸出尺寸");
        let (mut ink, mut edge, mut wrong, mut open, mut worst) = (0, 0, 0, 0, 0);
        for (i, (truth, actual)) in truth.iter().zip(raw.chunks_exact(4)).enumerate() {
            let Some(truth) = truth else {
                open += 1;
                continue;
            };
            ink += usize::from(truth[3] > 0);
            edge += usize::from(truth[3] > 0 && truth[3] < 255);
            if truth != actual {
                wrong += 1;
                worst = truth.iter().zip(actual).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0).max(worst);
                if wrong <= 3 {
                    eprintln!("{} x={} y={} truth={truth:?} actual={actual:?}", page.name, i % size[0], i / size[0]);
                }
            }
        }
        failed |= wrong > 0;
        println!("{},{},{},{},{ink},{edge},{wrong},{open},{worst}", page.name, size[0], size[1], page.events.len());
    }
    std::process::exit(i32::from(failed));
}
