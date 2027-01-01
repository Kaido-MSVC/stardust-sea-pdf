//! 描邊展開，含端點、接角與虛線，契約見 ADR-019。
//!
//! 描邊是所有法向線段與接角的聯集。每一小段是兩條法向線段圍成的四邊形，
//! 相鄰四邊形共用的邊互相抵消，因此平滑處只留下左右兩條偏移線。
//! 每個部分都化為同一方向，再以 Nonzero 填色，折返與自交不會互相抵消。
#![expect(
    clippy::many_single_char_names,
    reason = "沿用控制點與仿射矩陣的數學記號"
)]
use super::{MAX_COORDINATE, Point, Raster, TOLERANCE, evaluate, pieces};
use crate::content::{Matrix, PathSegment};
use crate::{Error, Result};

/// 每條曲線細分的深度上限。到達時剩餘的轉向以原地旋轉補足。
const MAX_DEPTH: u8 = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::render) enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::render) enum Join {
    Miter,
    Round,
    Bevel,
}

/// 筆在筆空間中是圓形，再由 `device` 映射到裝置。
/// 筆空間通常是使用者空間，裝置髮絲線則直接使用裝置空間。
#[derive(Clone, Copy)]
pub(in crate::render) struct Pen {
    /// 路徑座標到筆空間。
    pub(in crate::render) source: Matrix,
    pub(in crate::render) device: Matrix,
    pub(in crate::render) width: f64,
    pub(in crate::render) cap: Cap,
    pub(in crate::render) join: Join,
    pub(in crate::render) miter: f64,
}

/// 虛線間隔與相位，單位為使用者空間。間隔為空表示實線。
#[derive(Clone, Copy)]
pub(in crate::render) struct Dash<'a> {
    pub(in crate::render) lengths: &'a [f64],
    pub(in crate::render) phase: f64,
    /// 筆空間到使用者空間，只用來量長度。
    pub(in crate::render) measure: Matrix,
}

/// 虛線樣式目前走到的位置。
#[derive(Clone, Copy)]
struct Phase {
    index: usize,
    /// 目前間隔剩餘的長度。實線為無限大。
    left: f64,
    on: bool,
}

impl Phase {
    /// 目前間隔是否在接下來的 `rest` 內結束。
    ///
    /// 分界與線段端點只差捨入誤差 `near` 時視為落在端點：實段在此結束，
    /// 下一個實段則從下一段路徑開始，才有正確的方向。
    fn ends(&self, rest: f64, near: f64) -> bool {
        self.left < rest - near || self.on && self.left <= rest + near
    }
}

impl Dash<'_> {
    /// 一個完整週期的長度。間隔數為奇數時，實段與空段交換後才重複。
    fn period(&self) -> f64 {
        let sum: f64 = self.lengths.iter().sum();
        if self.lengths.len() % 2 == 0 {
            sum
        } else {
            2. * sum
        }
    }

    /// 子路徑起點的樣式位置。
    fn begin(&self) -> Result<Phase> {
        let mut at = Phase {
            index: 0,
            left: f64::INFINITY,
            on: true,
        };
        if self.lengths.is_empty() {
            return Ok(at);
        }
        let period = self.period();
        let valid = period > 0. && period.is_finite() && self.phase.is_finite();
        if !valid || !self.lengths.iter().all(|&v| v >= 0.) {
            return Err(Error::InvalidGeometry);
        }
        let mut rest = self.phase.rem_euclid(period);
        at.left = self.lengths[0];
        // 相位恰為零時停在第一個間隔，即使它的長度是零。
        while rest > 0. && rest >= at.left {
            rest -= at.left;
            self.advance(&mut at);
        }
        at.left -= rest;
        Ok(at)
    }

    fn advance(&self, at: &mut Phase) {
        at.index = (at.index + 1) % self.lengths.len();
        at.left = self.lengths[at.index];
        at.on = !at.on;
    }

    fn length(&self, from: Point, to: Point) -> f64 {
        let [a, b, c, d, ..] = self.measure.0;
        let [x, y] = sub(to, from);
        (a * x + c * y).hypot(b * x + d * y)
    }
}

/// 線上的一點與其左側單位法向量。
#[derive(Clone, Copy)]
struct Frame {
    p: Point,
    n: Point,
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

fn along(p: Point, n: Point, s: f64) -> Point {
    [p[0] + s * n[0], p[1] + s * n[1]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

/// 方向的左側單位法向量。長度不超過 `floor` 時沒有可靠的方向。
fn normal(d: Point, floor: f64) -> Option<Point> {
    let length = d[0].hypot(d[1]);
    (length > floor).then(|| [-d[1] / length, d[0] / length])
}

fn turned([x, y]: Point, angle: f64) -> Point {
    let (sin, cos) = angle.sin_cos();
    [x * cos - y * sin, x * sin + y * cos]
}

/// 連續畫出的一段：整個子路徑，或虛線的一個實段。
struct Contour {
    start: Point,
    last: Point,
    /// 第一段起點與最後一段終點的法向。
    ends: Option<[Point; 2]>,
    /// 由子路徑起點開始。起點的端點形狀要等子路徑結束才能決定。
    leading: bool,
}

struct Subpath {
    start: Point,
    last: Point,
    phase: Phase,
    /// 目前正在畫的一段。
    dash: Option<Contour>,
    /// 由子路徑起點開始且已結束的實段，其起點法向。
    first: Option<Point>,
    /// 有 `Move` 以外的運算子。
    drawn: bool,
    /// 起點落在實段，而且還沒有畫出任何部分。
    fresh: bool,
    /// 有方向可循的線段。
    moved: bool,
}

/// 直線或曲線，位置以參數 0 至 1 表示。
#[derive(Clone, Copy)]
enum Shape {
    Line { ends: [Point; 2], n: Point },
    Cubic { points: [Point; 4], floor: f64 },
}

impl Shape {
    fn at(&self, t: f64) -> Point {
        match *self {
            Self::Line { ends: [a, b], .. } if t < 1. => along(a, sub(b, a), t),
            Self::Line { ends: [_, b], .. } => b,
            Self::Cubic { points, .. } => evaluate(points, t),
        }
    }

    fn normal(&self, t: f64) -> Point {
        match *self {
            Self::Line { n, .. } => n,
            Self::Cubic { points, floor } => frame(points, t, floor, [0., 1.]).n,
        }
    }

    /// 參數 `from` 至 `to` 的部分。
    fn part(self, from: f64, to: f64) -> Self {
        if from <= 0. && to >= 1. {
            return self;
        }
        match self {
            Self::Line { n, .. } => Self::Line {
                ends: [self.at(from), self.at(to)],
                n,
            },
            Self::Cubic { points, floor } => {
                let tail = split(points, from)[1];
                let points = split(tail, (to - from) / (1. - from))[0];
                Self::Cubic { points, floor }
            }
        }
    }
}

/// 在 `t` 將三次曲線分為兩段。
fn split([a, b, c, d]: [Point; 4], t: f64) -> [[Point; 4]; 2] {
    let mix = |p: Point, q: Point| along(p, sub(q, p), t);
    let (ab, bc, cd) = (mix(a, b), mix(b, c), mix(c, d));
    let (abc, bcd) = (mix(ab, bc), mix(bc, cd));
    let middle = mix(abc, bcd);
    [[a, ab, abc, middle], [middle, bcd, cd, d]]
}

struct Stroker<'r, 'a> {
    raster: &'r mut Raster<'a>,
    pen: Pen,
    dash: Dash<'r>,
    radius: f64,
    /// 相鄰法向允許的最大轉角與其餘弦。
    angle: f64,
    cosine: f64,
    /// 是否合併相鄰兩段在法向線段上往返的邊。形狀相同，但捨入可能不同，
    /// 因此只在本頁已有事件改用取樣時合併，見 ADR-038。
    merge: bool,
    /// 等待合併的邊：起點、終點與繞數。
    tail: Option<(Point, Point, i32)>,
}

/// 將描邊加入點陣器目前的層。虛線在每個子路徑重新開始。
pub(in crate::render) fn outline(
    raster: &mut Raster<'_>,
    pen: Pen,
    dash: Dash<'_>,
    segments: &[PathSegment],
) -> Result<()> {
    let radius = pen.width * 0.5;
    let [a, b, c, d, ..] = pen.device.0;
    let reach = radius * (a.hypot(b).hypot(c.hypot(d)));
    // NaN 不落在任何範圍內。
    if radius <= 0. || !(0. ..=MAX_COORDINATE).contains(&reach) || pen.miter.is_nan() {
        return Err(Error::InvalidGeometry);
    }
    // 半徑 reach 的圓弧每轉 angle，弦高至多為 TOLERANCE。
    let half = (1. - (TOLERANCE / reach.max(TOLERANCE))).acos();
    let angle = (2. * half).clamp(1e-6, std::f64::consts::FRAC_PI_4);
    let merge = raster.meter.sampling();
    let mut stroker = Stroker {
        raster,
        pen,
        dash,
        radius,
        angle,
        cosine: angle.cos(),
        merge,
        tail: None,
    };
    stroker.path(segments)?;
    stroker.settle()
}

impl Stroker<'_, '_> {
    fn path(&mut self, segments: &[PathSegment]) -> Result<()> {
        let phase = self.dash.begin()?;
        let begin = |p| Subpath {
            start: p,
            last: p,
            phase,
            dash: None,
            first: None,
            fresh: phase.on,
            drawn: false,
            moved: false,
        };
        let map = self.pen.source;
        let mut current: Option<Subpath> = None;
        for segment in segments {
            self.raster.meter.pay(1)?;
            if let PathSegment::Move(p) = *segment {
                if let Some(path) = current.replace(begin(map.point(p)?)) {
                    self.open(path)?;
                }
                continue;
            }
            let path = current.as_mut().ok_or(Error::InvalidGeometry)?;
            path.drawn = true;
            match *segment {
                PathSegment::Move(_) => {}
                PathSegment::Line(p) => self.line(path, map.point(p)?)?,
                PathSegment::Cubic([b, c, d]) => {
                    let points = [path.last, map.point(b)?, map.point(c)?, map.point(d)?];
                    self.cubic(path, points)?;
                }
                PathSegment::Close => {
                    self.line(path, path.start)?;
                    let next = begin(path.start);
                    self.close(std::mem::replace(path, next))?;
                }
            }
        }
        current.map_or(Ok(()), |path| self.open(path))
    }

    /// 只略過數值雜訊等級的線段。其餘極短線段仍有方向，也會影響接角。
    fn line(&mut self, path: &mut Subpath, p: Point) -> Result<()> {
        let size = p[0].abs().max(p[1].abs());
        let Some(n) = normal(sub(p, path.last), 1e-12 * size) else {
            return Ok(());
        };
        let ends = [path.last, p];
        path.last = p;
        self.travel(path, Shape::Line { ends, n })
    }

    fn cubic(&mut self, path: &mut Subpath, points: [Point; 4]) -> Result<()> {
        let size = points
            .iter()
            .flatten()
            .fold(0_f64, |size, v| size.max(v.abs()));
        let floor = 1e-12 * size;
        if tangents(points, floor).is_none() {
            return Ok(());
        }
        path.last = points[3];
        self.travel(path, Shape::Cubic { points, floor })
    }

    /// 沿著一段路徑前進，畫出落在實段內的部分。
    fn travel(&mut self, path: &mut Subpath, shape: Shape) -> Result<()> {
        path.moved = true;
        if path.phase.left == f64::INFINITY {
            return self.draw(path, shape, [0., 1.]);
        }
        let count = match shape {
            Shape::Line { .. } => 1,
            Shape::Cubic { points, .. } => self.pieces(points)?,
        };
        let near = 1e-9 * self.dash.period();
        let mut mark = 0.;
        let mut before = (0., shape.at(0.));
        for i in 1..=count {
            self.raster.meter.pay(1)?;
            let t = f64::from(i) / f64::from(count);
            let p = shape.at(t);
            let length = self.dash.length(before.1, p);
            if !length.is_finite() {
                return Err(Error::InvalidGeometry);
            }
            let mut passed = 0.;
            while length > 0. && path.phase.ends(length - passed, near) {
                let Phase { left, on, .. } = path.phase;
                self.raster.meter.pay(1)?;
                passed = (passed + left).min(length);
                let cut = before.0 + (t - before.0) * (passed / length);
                if on {
                    self.draw(path, shape, [mark, cut])?;
                    self.finish(path)?;
                }
                mark = cut;
                self.dash.advance(&mut path.phase);
            }
            path.phase.left = (path.phase.left - (length - passed)).max(0.);
            before = (t, p);
        }
        if path.phase.on {
            self.draw(path, shape, [mark, 1.])?;
        }
        Ok(())
    }

    /// 將路徑的一部分接到目前的實段。
    fn draw(&mut self, path: &mut Subpath, shape: Shape, [from, to]: [f64; 2]) -> Result<()> {
        let part = shape.part(from, to);
        let start = part.at(0.);
        let empty = path.dash.is_none();
        let contour = path.dash.get_or_insert(Contour {
            start,
            last: start,
            ends: None,
            leading: path.fresh,
        });
        path.fresh = false;
        let normals = match part {
            Shape::Line { n, .. } => (to > from).then_some([n, n]),
            Shape::Cubic { points, floor } => tangents(points, floor),
        };
        let Some([a, b]) = normals else {
            // 零長度的實段沒有面積，只記下方向供端點使用。
            if empty {
                let n = shape.normal(from);
                contour.ends = Some([n, n]);
            }
            return Ok(());
        };
        let ends = [
            Frame { p: start, n: a },
            Frame {
                p: part.at(1.),
                n: b,
            },
        ];
        self.connect(contour, ends)?;
        match part {
            Shape::Line { .. } => self.quad(ends[0], ends[1]),
            Shape::Cubic { points, floor } => self.curve(points, floor, ends),
        }
    }

    /// 結束目前的實段並加上端點。
    fn finish(&mut self, path: &mut Subpath) -> Result<()> {
        let Some(contour) = path.dash.take() else {
            return Ok(());
        };
        let Some([a, b]) = contour.ends else {
            return Ok(());
        };
        if contour.leading {
            path.first = Some(a);
        } else {
            self.cap(contour.start, a.map(|v| -v))?;
        }
        self.cap(contour.last, b)
    }

    fn open(&mut self, mut path: Subpath) -> Result<()> {
        self.finish(&mut path)?;
        match path.first {
            Some(n) => self.cap(path.start, n.map(|v| -v)),
            None => self.dot(&path),
        }
    }

    /// 閉合處兩側都是實段時以接角相連，否則各自保留端點。
    fn close(&mut self, mut path: Subpath) -> Result<()> {
        let ends = path.dash.as_ref().and_then(|c| Some((c.leading, c.ends?)));
        match (ends, path.first) {
            (Some((true, [first, last])), _) => self.join(path.start, last, first),
            (Some((false, [first, last])), Some(next)) => {
                let start = path.dash.map_or(path.start, |c| c.start);
                self.cap(start, first.map(|v| -v))?;
                self.join(path.start, last, next)
            }
            _ => {
                self.finish(&mut path)?;
                match path.first {
                    Some(n) => self.cap(path.start, n.map(|v| -v)),
                    None => self.dot(&path),
                }
            }
        }
    }

    /// 退化成一點的子路徑沒有方向，只有圓端會畫出圓點。
    fn dot(&mut self, path: &Subpath) -> Result<()> {
        if path.moved || !path.drawn || !path.phase.on || self.pen.cap != Cap::Round {
            return Ok(());
        }
        self.cap(path.start, [1., 0.])?;
        self.cap(path.start, [-1., 0.])
    }

    /// 端點外側的區域。`n` 是面向外側時的左法向。
    fn cap(&mut self, p: Point, n: Point) -> Result<()> {
        match self.pen.cap {
            Cap::Butt => Ok(()),
            Cap::Square => {
                let outer = along(p, [n[1], -n[0]], self.radius);
                self.quad(Frame { p, n }, Frame { p: outer, n })
            }
            Cap::Round => {
                let left = self.device(along(p, n, self.radius))?;
                let back = n.map(|v| -v);
                let mut last = self.device(along(p, back, self.radius))?;
                self.edge(left, last, 1)?;
                let count = (std::f64::consts::PI / self.angle).ceil();
                let mut i = 1.;
                while i < count {
                    let n = turned(back, std::f64::consts::PI * i / count);
                    let next = self.device(along(p, n, self.radius))?;
                    self.edge(last, next, 1)?;
                    last = next;
                    i += 1.;
                }
                self.edge(last, left, 1)
            }
        }
    }

    /// 兩條法向線段圍成的完整區域。
    fn quad(&mut self, a: Frame, b: Frame) -> Result<()> {
        self.rib(a, 1)?;
        self.step(a, b)?;
        self.rib(b, -1)
    }

    /// 曲線在裝置上的誤差夠小所需的等分數。
    fn pieces(&self, points: [Point; 4]) -> Result<u32> {
        let [u, v, w, x, ..] = self.pen.device.0;
        let mapped = points.map(|[x0, y0]| [u * x0 + w * y0, v * x0 + x * y0]);
        Ok(pieces(mapped, TOLERANCE * 0.5)?.max(4))
    }

    fn curve(&mut self, points: [Point; 4], floor: f64, ends: [Frame; 2]) -> Result<()> {
        self.rib(ends[0], 1)?;
        let n = self.pieces(points)?;
        let mut from = (0., ends[0]);
        for i in 1..=n {
            let to = if i == n {
                (1., ends[1])
            } else {
                let t = f64::from(i) / f64::from(n);
                (t, frame(points, t, floor, from.1.n))
            };
            self.span(points, floor, from, to, 0)?;
            from = to;
        }
        self.rib(ends[1], -1)
    }

    /// 與前一段接合，並記錄這一段的兩端。
    fn connect(&mut self, contour: &mut Contour, [start, end]: [Frame; 2]) -> Result<()> {
        let first = match contour.ends {
            Some([first, last]) => {
                self.join(contour.last, last, start.n)?;
                first
            }
            None => start.n,
        };
        contour.ends = Some([first, end.n]);
        contour.last = end.p;
        Ok(())
    }

    /// 細分到兩端法向的轉角夠小。尖點附近轉向集中，細分會自動集中到該處。
    fn span(
        &mut self,
        points: [Point; 4],
        floor: f64,
        from: (f64, Frame),
        to: (f64, Frame),
        depth: u8,
    ) -> Result<()> {
        if dot(from.1.n, to.1.n) >= self.cosine {
            return self.step(from.1, to.1);
        }
        if depth >= MAX_DEPTH {
            return self.pivot(from.1, to.1);
        }
        self.raster.meter.pay(1)?;
        let t = from.0.midpoint(to.0);
        let middle = (t, frame(points, t, floor, from.1.n));
        self.span(points, floor, from, middle, depth + 1)?;
        self.span(points, floor, middle, to, depth + 1)
    }

    /// 尖點處位置幾乎不變而方向反轉，法向線段原地掃過整個轉角。
    fn pivot(&mut self, from: Frame, to: Frame) -> Result<()> {
        let mut last = from;
        self.fan(from.n, to.n, |stroker, n| {
            let next = Frame { p: from.p, n };
            stroker.step(last, next)?;
            last = next;
            Ok(())
        })?;
        self.step(last, to)
    }

    /// 由 `a` 轉到 `b`，依序交付中間與最後的方向。
    fn fan(
        &mut self,
        a: Point,
        b: Point,
        mut visit: impl FnMut(&mut Self, Point) -> Result<()>,
    ) -> Result<()> {
        let angle = cross(a, b).atan2(dot(a, b));
        let count = (angle.abs() / self.angle).ceil().max(1.);
        let mut i = 1.;
        while i < count {
            self.raster.meter.pay(1)?;
            visit(self, turned(a, angle * i / count))?;
            i += 1.;
        }
        visit(self, b)
    }

    fn device(&self, p: Point) -> Result<Point> {
        self.pen.device.point(p)
    }

    fn edge(&mut self, a: Point, b: Point, weight: i32) -> Result<()> {
        self.raster.edge(a, b, weight)
    }

    /// 整條法向線段。`weight` 為 1 時由左至右。
    fn rib(&mut self, f: Frame, weight: i32) -> Result<()> {
        let left = self.device(along(f.p, f.n, self.radius))?;
        let right = self.device(along(f.p, f.n, -self.radius))?;
        self.edge(left, right, weight)
    }

    /// 兩條法向線段之間的區域，不含兩條法向線段本身。
    ///
    /// 一側後退表示兩條線段相交，區域是交點兩側的三角形，後退的一側方向相反。
    fn step(&mut self, a: Frame, b: Frame) -> Result<()> {
        let r = self.radius;
        let tangent = [a.n[1] + b.n[1], -a.n[0] - b.n[0]];
        let (left, right) = (
            [along(a.p, a.n, r), along(b.p, b.n, r)],
            [along(a.p, a.n, -r), along(b.p, b.n, -r)],
        );
        let forward = |[from, to]: [Point; 2]| dot(sub(to, from), tangent) >= 0.;
        let (ahead, astern) = (forward(left), forward(right));
        let [la, lb] = [self.device(left[0])?, self.device(left[1])?];
        let [ra, rb] = [self.device(right[0])?, self.device(right[1])?];
        self.edge(lb, la, if ahead { 1 } else { -1 })?;
        self.edge(ra, rb, if astern { 1 } else { -1 })?;
        if ahead && astern {
            return Ok(());
        }
        if !ahead && !astern {
            self.edge(ra, la, 2)?;
            return self.edge(lb, rb, 2);
        }
        // 交點只影響形狀，任何位置都仍是封閉輪廓。
        let crossing = cross(sub(b.p, a.p), b.n) / cross(a.n, b.n);
        let s = if crossing.is_finite() {
            crossing.clamp(-r, r)
        } else {
            0.
        };
        let x = self.device(along(a.p, a.n, s))?;
        let (weight, start, end) = if ahead { (2, ra, rb) } else { (-2, la, lb) };
        if !self.merge {
            self.edge(start, x, weight)?;
            return self.edge(x, end, weight);
        }
        // 前一段的終點就是這一段的起點時，兩條邊在同一條法向線段上往返，只留下差距。
        let from = match self.tail.take() {
            Some((tail, last, sign)) if sign == weight && same(last, start) => tail,
            other => {
                self.tail = other;
                self.settle()?;
                start
            }
        };
        self.edge(from, x, weight)?;
        // 交點超出線段時不在 `b` 的法向線段上，這條邊不能與下一段合併。
        if crossing.abs() <= r {
            self.tail = Some((x, end, weight));
            Ok(())
        } else {
            self.edge(x, end, weight)
        }
    }

    /// 補上等待合併的邊。
    fn settle(&mut self) -> Result<()> {
        match self.tail.take() {
            Some((from, to, weight)) => self.edge(from, to, weight),
            None => Ok(()),
        }
    }

    /// 接角外側的區域。同向時沒有面積，正好反向時只有圓角有面積。
    fn join(&mut self, p: Point, before: Point, after: Point) -> Result<()> {
        let (turn, cosine) = (cross(before, after), dot(before, after));
        if turn == 0. && (cosine > 0. || self.pen.join != Join::Round) {
            return Ok(());
        }
        // 正好反向時，`fan` 的旋轉方向由零的正負號決定。
        let (weight, side) = if turn.is_sign_positive() {
            (1, -self.radius)
        } else {
            (-1, self.radius)
        };
        let center = self.device(p)?;
        let mut last = self.device(along(p, before, side))?;
        self.edge(center, last, weight)?;
        let limit = self.pen.miter;
        if self.pen.join == Join::Round {
            self.fan(before, after, |stroker, n| {
                let next = stroker.device(along(p, n, side))?;
                stroker.edge(last, next, weight)?;
                last = next;
                Ok(())
            })?;
            return self.edge(last, center, weight);
        }
        // 斜接長度與線寬之比的平方為 2 / (1 + cos)。
        if self.pen.join == Join::Miter && (1. + cosine) * limit * limit >= 2. {
            let sum = [before[0] + after[0], before[1] + after[1]];
            let tip = self.device(along(p, sum, side / (1. + cosine)))?;
            self.edge(last, tip, weight)?;
            last = tip;
        }
        let end = self.device(along(p, after, side))?;
        self.edge(last, end, weight)?;
        self.edge(end, center, weight)
    }
}

/// 由相同的輸入算出同一個點。
fn same(a: Point, b: Point) -> bool {
    a.map(f64::to_bits) == b.map(f64::to_bits)
}

/// 曲線兩端的法向。控制點與端點重合時，由下一個不重合的控制點決定。
fn tangents([a, b, c, d]: [Point; 4], floor: f64) -> Option<[Point; 2]> {
    let first = [b, c, d].iter().find_map(|&p| normal(sub(p, a), floor))?;
    let last = [c, b, a].iter().find_map(|&p| normal(sub(d, p), floor))?;
    Some([first, last])
}

/// 曲線在 `t` 的位置與法向。速度為零時依序採用加速度與前一個法向。
fn frame(points: [Point; 4], t: f64, floor: f64, previous: Point) -> Frame {
    let [a, b, c, d] = points;
    let u = 1. - t;
    let (p, q, r) = (sub(b, a), sub(c, b), sub(d, c));
    let velocity = std::array::from_fn(|k| u * u * p[k] + 2. * u * t * q[k] + t * t * r[k]);
    let turn = std::array::from_fn(|k| u * (q[k] - p[k]) + t * (r[k] - q[k]));
    Frame {
        p: evaluate(points, t),
        n: normal(velocity, floor)
            .or_else(|| normal(turn, floor))
            .unwrap_or(previous),
    }
}
