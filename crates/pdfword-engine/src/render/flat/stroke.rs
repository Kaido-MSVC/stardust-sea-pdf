//! 實線描邊展開，契約見 ADR-019。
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
pub(in crate::render) enum Join {
    Miter,
    Round,
    Bevel,
}

/// 筆在使用者空間中是圓形，再由 `device` 映射到裝置。
#[derive(Clone, Copy)]
pub(in crate::render) struct Pen {
    /// 路徑座標到使用者空間。
    pub(in crate::render) to_user: Matrix,
    pub(in crate::render) device: Matrix,
    pub(in crate::render) width: f64,
    pub(in crate::render) join: Join,
    pub(in crate::render) miter: f64,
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

struct Contour {
    start: Point,
    last: Point,
    /// 第一段起點與最後一段終點的法向。
    ends: Option<[Point; 2]>,
}

struct Stroker<'r, 'a> {
    raster: &'r mut Raster<'a>,
    pen: Pen,
    radius: f64,
    /// 相鄰法向允許的最大轉角與其餘弦。
    angle: f64,
    cosine: f64,
}

/// 將描邊加入點陣器目前的層。開放子路徑的端點都是平端。
pub(in crate::render) fn outline(
    raster: &mut Raster<'_>,
    pen: Pen,
    segments: &[PathSegment],
) -> Result<()> {
    let radius = pen.width * 0.5;
    let [a, b, c, d, ..] = pen.device.0;
    let reach = radius * (a.hypot(b).hypot(c.hypot(d)));
    // NaN 不落在任何範圍內。
    if radius <= 0.
        || !(0. ..=MAX_COORDINATE).contains(&reach)
        || pen.miter < 1.
        || pen.miter.is_nan()
    {
        return Err(Error::InvalidGeometry);
    }
    // 半徑 reach 的圓弧每轉 angle，弦高至多為 TOLERANCE。
    let half = (1. - (TOLERANCE / reach.max(TOLERANCE))).acos();
    let angle = (2. * half).clamp(1e-6, std::f64::consts::FRAC_PI_4);
    let mut stroker = Stroker {
        raster,
        pen,
        radius,
        angle,
        cosine: angle.cos(),
    };
    stroker.path(segments)
}

impl Stroker<'_, '_> {
    fn path(&mut self, segments: &[PathSegment]) -> Result<()> {
        let mut contour: Option<Contour> = None;
        for segment in segments {
            self.raster.meter.pay(1)?;
            if let PathSegment::Move(p) = *segment {
                let start = self.pen.to_user.point(p)?;
                contour = Some(Contour {
                    start,
                    last: start,
                    ends: None,
                });
                continue;
            }
            let contour = contour.as_mut().ok_or(Error::InvalidGeometry)?;
            match *segment {
                PathSegment::Move(_) => {}
                PathSegment::Line(p) => {
                    let p = self.pen.to_user.point(p)?;
                    self.line(contour, p)?;
                }
                PathSegment::Cubic([b, c, d]) => {
                    let map = self.pen.to_user;
                    let points = [contour.last, map.point(b)?, map.point(c)?, map.point(d)?];
                    self.cubic(contour, points)?;
                }
                PathSegment::Close => {
                    self.line(contour, contour.start)?;
                    if let Some([first, last]) = contour.ends.take() {
                        self.join(contour.start, last, first)?;
                    }
                    contour.last = contour.start;
                }
            }
        }
        Ok(())
    }

    /// 只略過數值雜訊等級的線段。其餘極短線段仍有方向，也會影響接角。
    fn line(&mut self, contour: &mut Contour, p: Point) -> Result<()> {
        let size = p[0].abs().max(p[1].abs());
        let Some(n) = normal(sub(p, contour.last), 1e-12 * size) else {
            return Ok(());
        };
        let ends = [contour.last, p].map(|p| Frame { p, n });
        self.connect(contour, ends)?;
        self.cap(ends[0], 1)?;
        self.step(ends[0], ends[1])?;
        self.cap(ends[1], -1)
    }

    fn cubic(&mut self, contour: &mut Contour, points: [Point; 4]) -> Result<()> {
        let [a, b, c, d] = points;
        let size = points
            .iter()
            .flatten()
            .fold(0_f64, |size, v| size.max(v.abs()));
        let floor = 1e-12 * size;
        // 控制點與端點重合時，切線由下一個不重合的控制點決定。
        let first = [b, c, d].iter().find_map(|&p| normal(sub(p, a), floor));
        let last = [c, b, a].iter().find_map(|&p| normal(sub(d, p), floor));
        let (Some(first), Some(last)) = (first, last) else {
            return Ok(());
        };
        let ends = [Frame { p: a, n: first }, Frame { p: d, n: last }];
        self.connect(contour, ends)?;
        self.cap(ends[0], 1)?;
        let [u, v, w, x, ..] = self.pen.device.0;
        let mapped = points.map(|[x0, y0]| [u * x0 + w * y0, v * x0 + x * y0]);
        let n = pieces(mapped, TOLERANCE * 0.5)?.max(4);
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
        self.cap(ends[1], -1)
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
    fn cap(&mut self, f: Frame, weight: i32) -> Result<()> {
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
        let s = cross(sub(b.p, a.p), b.n) / cross(a.n, b.n);
        let s = if s.is_finite() { s.clamp(-r, r) } else { 0. };
        let x = self.device(along(a.p, a.n, s))?;
        if ahead {
            self.edge(ra, x, 2)?;
            self.edge(x, rb, 2)
        } else {
            self.edge(x, la, 2)?;
            self.edge(lb, x, 2)
        }
    }

    /// 接角外側的區域。同向與正好反向時沒有面積。
    fn join(&mut self, p: Point, before: Point, after: Point) -> Result<()> {
        let (turn, cosine) = (cross(before, after), dot(before, after));
        if turn == 0. {
            return Ok(());
        }
        let (weight, side) = if turn > 0. {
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
