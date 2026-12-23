//! 一批同繞向輪廓，後續以非零填色做聯集並只合成一次。
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::Matrix;
use crate::syntax::object::cancelled;
use crate::{Error, Result};

pub(super) type Point = [f64; 2];
pub(super) type Triangle = [Point; 3];

/// 一塊凸的裝置空間覆蓋。全部同向，聯集由非零掃描取得。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::render) enum Patch {
    Triangle(Triangle),
    /// 不超過四分之一圓的扇形。弧邊為三次曲線，第二點起依序是起點、兩個控制點、終點。
    Sector {
        center: Point,
        arc: [Point; 4],
    },
}

#[cfg(test)]
impl Patch {
    /// 弦表示只輸出三角形。
    pub(super) fn corners(&self) -> &Triangle {
        let Self::Triangle(points) = self else {
            panic!("弦表示不產生曲邊扇形")
        };
        points
    }
}

/// 圓弧的表示方式。兩者共用相同的裝置距離誤差上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Arcs {
    /// 弦扇形。供平順曲線的細小接角使用。
    Chords,
    /// 三次曲線扇形。供折線的圓接角及圓端帽使用。
    Cubics,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Join {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Copy)]
pub(super) struct Style {
    pub(super) width: f64,
    pub(super) cap: Cap,
    pub(super) join: Join,
    pub(super) miter_limit: f64,
}

#[derive(Clone, Copy)]
pub(super) enum Ends {
    Open,
    Closed,
    /// 虛線跨過閉合接點時，首尾分段只各有一個自由端。
    StartJoined,
    EndJoined,
    Seam,
    /// 有方向的零長虛線。
    Dot(Point),
}

#[derive(Clone, Copy)]
pub(super) struct Run<'a> {
    pub(super) vertices: &'a [Point],
    pub(super) ends: Ends,
}

#[derive(Clone, Copy)]
pub(super) struct Settings {
    pub(super) work: usize,
    pub(super) triangles: usize,
    pub(super) tolerance: f64,
    pub(super) arcs: Arcs,
}

struct Outline<'a, F> {
    style: Style,
    map: Matrix,
    radius: f64,
    local_tolerance: f64,
    settings: Settings,
    cancel: &'a AtomicBool,
    emit: F,
}

fn add(a: Point, b: Point) -> Point {
    [a[0] + b[0], a[1] + b[1]]
}
fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}
fn scale(p: Point, s: f64) -> Point {
    [p[0] * s, p[1] * s]
}
fn normal(p: Point) -> Point {
    [-p[1], p[0]]
}
fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
fn cross(a: Point, b: Point) -> f64 {
    dot(normal(a), b)
}
fn unit(p: Point) -> Result<Option<Point>> {
    let length = p[0].hypot(p[1]);
    if !length.is_finite() {
        return Err(Error::InvalidGeometry);
    }
    Ok((length > 0.).then(|| [p[0] / length, p[1] / length]))
}

impl<F: FnMut(Patch) -> Result<()>> Outline<'_, F> {
    fn tick(&mut self) -> Result<()> {
        cancelled(self.cancel)?;
        self.settings.work = self.settings.work.checked_sub(1).ok_or(Error::Limit)?;
        Ok(())
    }

    fn triangle(&mut self, vertices: Triangle) -> Result<()> {
        self.tick()?;
        let [first, second, third] = vertices;
        let a = self.map.point(first)?;
        let b = self.map.point(second)?;
        let c = self.map.point(third)?;
        let winding = cross(sub(b, a), sub(c, a));
        if !winding.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        if winding == 0. {
            return Ok(());
        }
        self.settings.triangles = self.settings.triangles.checked_sub(1).ok_or(Error::Limit)?;
        (self.emit)(Patch::Triangle(if winding > 0. {
            [a, b, c]
        } else {
            [a, c, b]
        }))
    }

    fn sector(&mut self, center: Point, arc: [Point; 4]) -> Result<()> {
        self.tick()?;
        let center = self.map.point(center)?;
        let [a, b, c, d] = arc.map(|p| self.map.point(p));
        let [a, b, c, d] = [a?, b?, c?, d?];
        let winding = cross(sub(a, center), sub(d, center));
        if !winding.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        if winding == 0. {
            return Ok(());
        }
        self.settings.triangles = self.settings.triangles.checked_sub(1).ok_or(Error::Limit)?;
        let arc = if winding > 0. {
            [a, b, c, d]
        } else {
            [d, c, b, a]
        };
        (self.emit)(Patch::Sector { center, arc })
    }

    /// 以等角三次曲線表示圓弧。令 h 為每段圓心角的四分之一，控制長度取
    /// 4/3·tan(h)，則 ρ²−1 = 16 sin⁶h/cos²h · t²(1−t)²(1−2t)²。
    /// 右側多項式的最大值為 1/108，且 ρ≥1，故徑向誤差不超過
    /// 半徑乘 2/27·sin⁶h/cos²h。推導見 ADR-016。
    fn cubics(&mut self, center: Point, start: Point, sweep: f64, end: Point) -> Result<()> {
        const MOST: u32 = 64;
        let mut pieces = 1_u32;
        let mut step = sweep;
        loop {
            self.tick()?;
            let (sin, cos) = (step / 4.).abs().sin_cos();
            if step.abs() <= FRAC_PI_2 * (1. + f64::EPSILON)
                && self.radius * sin.powi(6) / (cos * cos) * 2. / 27. <= self.local_tolerance / 2.
            {
                break;
            }
            if pieces == MOST {
                return Err(Error::Limit);
            }
            pieces += 1;
            step = sweep / f64::from(pieces);
        }
        let reach = (step / 4.).tan() * 4. / 3.;
        let mut from = start;
        for index in 1..=pieces {
            // 每點都由起始半徑直接旋轉，不累積前段誤差，末端沿用接合處的原值。
            let to = if index == pieces {
                end
            } else {
                let (sin, cos) = (step * f64::from(index)).sin_cos();
                add(scale(start, cos), scale(normal(start), sin))
            };
            let first = add(from, scale(normal(from), reach));
            let second = sub(to, scale(normal(to), reach));
            self.sector(center, [from, first, second, to].map(|p| add(center, p)))?;
            from = to;
        }
        Ok(())
    }

    fn strip(&mut self, a: Point, b: Point, direction: Point) -> Result<()> {
        let offset = scale(normal(direction), self.radius);
        let [al, ar, bl, br] = [
            add(a, offset),
            sub(a, offset),
            add(b, offset),
            sub(b, offset),
        ];
        self.triangle([al, ar, br])?;
        self.triangle([al, br, bl])
    }

    fn arc(&mut self, center: Point, start: Point, sweep: f64, end: Point) -> Result<()> {
        if self.settings.arcs == Arcs::Cubics {
            return self.cubics(center, start, sweep, end);
        }
        // R*(1-cos(theta/2)) <= R*theta²/8。每次二分保持原端點，
        // 避免用重新計算的三角函數端點與直線條帶拼接。
        self.tick()?;
        if sweep.abs() <= FRAC_PI_2 && self.radius * sweep * sweep / 8. <= self.local_tolerance {
            return self.triangle([center, add(center, start), add(center, end)]);
        }
        let half = sweep * 0.5;
        if half == 0. {
            return Err(Error::InvalidGeometry);
        }
        let (sin, cos) = half.sin_cos();
        let middle = add(scale(start, cos), scale(normal(start), sin));
        self.arc(center, start, half, middle)?;
        self.arc(center, middle, half, end)
    }

    fn cap(&mut self, p: Point, outward: Point) -> Result<()> {
        match self.style.cap {
            Cap::Butt => Ok(()),
            Cap::Square => self.strip(p, add(p, scale(outward, self.radius)), outward),
            Cap::Round => {
                let a = scale(normal(outward), self.radius);
                self.arc(p, a, -PI, scale(a, -1.))
            }
        }
    }

    fn join(&mut self, at: Point, before: Point, after: Point) -> Result<()> {
        let turn = cross(before, after);
        let cosine = dot(before, after);
        if turn == 0. {
            if cosine < 0. && self.style.join == Join::Round {
                let a = scale(normal(before), self.radius);
                return self.arc(at, a, -PI, scale(a, -1.));
            }
            return Ok(());
        }
        let side = -self.radius.copysign(turn);
        let a = scale(normal(before), side);
        let b = scale(normal(after), side);
        if self.style.join == Join::Round {
            return self.arc(at, a, turn.atan2(cosine), b);
        }
        self.triangle([at, add(at, a), add(at, b)])?;
        if self.style.join == Join::Miter {
            let sum = add(a, b);
            let length = sum[0].hypot(sum[1]);
            if length > 0. {
                let ratio = (2. * self.radius) / length;
                if ratio <= self.style.miter_limit {
                    let tip = add(at, scale(sum, self.radius * ratio / length));
                    self.triangle([add(at, a), tip, add(at, b)])?;
                }
            }
        }
        Ok(())
    }

    fn run(&mut self, run: Run<'_>, center_map: Matrix) -> Result<()> {
        let Some(&first) = run.vertices.first() else {
            return Ok(());
        };
        let start = center_map.point(first)?;
        if matches!(run.ends, Ends::Seam) {
            let &[_, at, after] = run.vertices else {
                return Err(Error::InvalidGeometry);
            };
            let at = center_map.point(at)?;
            let after = center_map.point(after)?;
            if let (Some(incoming), Some(outgoing)) = (unit(sub(at, start))?, unit(sub(after, at))?)
            {
                self.join(at, incoming, outgoing)?;
            }
            return Ok(());
        }
        if let Ends::Dot(direction) = run.ends {
            let ahead = center_map.point(add(first, direction))?;
            let dir = unit(sub(ahead, start))?.ok_or(Error::InvalidGeometry)?;
            self.cap(start, scale(dir, -1.))?;
            return self.cap(start, dir);
        }
        let mut at = start;
        let mut before = None;
        let mut first_tangent = None;
        let close = matches!(run.ends, Ends::Closed).then_some(first);
        for &vertex in run.vertices[1..].iter().chain(close.iter()) {
            self.tick()?;
            let next = center_map.point(vertex)?;
            let Some(direction) = unit(sub(next, at))? else {
                continue;
            };
            if let Some(previous) = before {
                self.join(at, previous, direction)?;
            } else {
                first_tangent = Some(direction);
            }
            self.strip(at, next, direction)?;
            at = next;
            before = Some(direction);
        }
        if let (Some(first), Some(last)) = (first_tangent, before) {
            if matches!(run.ends, Ends::Closed) {
                return self.join(start, last, first);
            }
            if !matches!(run.ends, Ends::StartJoined) {
                self.cap(start, scale(first, -1.))?;
            }
            if !matches!(run.ends, Ends::EndJoined) {
                self.cap(at, last)?;
            }
        } else if self.style.cap == Cap::Round
            && (run.vertices.len() > 1 || matches!(run.ends, Ends::Closed))
        {
            let offset = [self.radius, 0.];
            self.arc(start, offset, TAU, offset)?;
        }
        Ok(())
    }
}

/// 先計數再配置，兩趟走訪共用工作額度。輪廓始終在單一文件池。
#[cfg(test)]
pub(super) fn expand(
    runs: &[Run<'_>],
    style: Style,
    to_device: Matrix,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<Triangle>> {
    let (patches, _) = counted(runs, style, to_device, settings, pool, cancel)?;
    let mut triangles = ManagedVec::new(pool);
    for patch in patches.iter() {
        match *patch {
            Patch::Triangle(t) => triangles.push(t)?,
            Patch::Sector { .. } => return Err(Error::Unsupported),
        }
    }
    Ok(triangles)
}

pub(super) fn counted(
    runs: &[Run<'_>],
    style: Style,
    to_device: Matrix,
    mut settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<(ManagedVec<Patch>, usize)> {
    let initial = settings.work;
    let identity = Matrix([1., 0., 0., 1., 0., 0.]);
    let [a, b, c, d, ..] = to_device.0;
    let matrix_bound = a.hypot(b).hypot(c.hypot(d));
    if ![
        style.width,
        style.miter_limit,
        settings.tolerance,
        matrix_bound,
    ]
    .into_iter()
    .all(f64::is_finite)
        || style.width < 0.
        || style.miter_limit < 0.
        || settings.tolerance <= 0.
    {
        return Err(Error::InvalidGeometry);
    }
    let (center_map, map, radius, local_tolerance) = if style.width == 0. {
        (to_device, identity, 0.5, settings.tolerance)
    } else {
        let radius = style.width * 0.5;
        let local = settings.tolerance / matrix_bound;
        if radius == 0. || !local.is_finite() || local <= 0. {
            return Err(Error::InvalidGeometry);
        }
        (identity, to_device, radius, local)
    };
    // 極小容許誤差會使弧角的二分耗盡。先限制數值尺度，
    // 確保每趟遞迴只需要有限且很淺的呼叫堆疊。
    if local_tolerance < radius * f64::EPSILON {
        return Err(Error::InvalidGeometry);
    }
    let generate = |settings, emit: &mut dyn FnMut(Patch) -> Result<()>| {
        let mut outline = Outline {
            style,
            map,
            radius,
            local_tolerance,
            settings,
            cancel,
            emit,
        };
        for &run in runs {
            outline.tick()?;
            outline.run(run, center_map)?;
        }
        cancelled(cancel)?;
        Ok(outline.settings.work)
    };

    let mut size = 0usize;
    settings.work = generate(settings, &mut |_| {
        size = size.checked_add(1).ok_or(Error::Limit)?;
        Ok(())
    })?;
    let mut result = ManagedVec::new(pool);
    cancelled(cancel)?;
    result.reserve_total(size)?;
    let left = generate(settings, &mut |patch| {
        if result.len() >= size {
            return Err(Error::Limit);
        }
        result.push(patch)
    })?;
    if result.len() != size {
        return Err(Error::InvalidGeometry);
    }
    Ok((result, initial - left))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: Matrix = Matrix([1., 0., 0., 1., 0., 0.]);
    const LIMITS: Settings = Settings {
        work: 32_768,
        triangles: 4096,
        tolerance: 1. / 4096.,
        arcs: Arcs::Chords,
    };

    fn style(cap: Cap, join: Join) -> Style {
        Style {
            width: 2.,
            cap,
            join,
            miter_limit: 10.,
        }
    }

    fn area(triangles: &[Triangle]) -> f64 {
        triangles
            .iter()
            .map(|&[a, b, c]| cross(sub(b, a), sub(c, a)) * 0.5)
            .sum()
    }

    #[test]
    fn cap_areas_and_zero_length_pdf_semantics() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let points = [[2., 3.], [10., 3.]];
        let run = [Run {
            vertices: &points,
            ends: Ends::Open,
        }];
        for (cap, expected, max_error) in [
            (Cap::Butt, 16., 0.),
            (Cap::Square, 20., 0.),
            (Cap::Round, 16. + PI, 0.002),
        ] {
            let out = expand(
                &run,
                style(cap, Join::Bevel),
                IDENTITY,
                LIMITS,
                &pool,
                &cancel,
            )
            .expect("輪廓可在預算內生成");
            assert!((area(&out) - expected).abs() <= max_error);
        }
        let repeated = [[1., 1.]; 2];
        for (cap, ends, expected) in [
            (Cap::Round, Ends::Open, PI),
            (Cap::Square, Ends::Open, 0.),
            (Cap::Square, Ends::Dot([0., 1.]), 4.),
        ] {
            let run = [Run {
                vertices: &repeated,
                ends,
            }];
            let out = expand(
                &run,
                style(cap, Join::Bevel),
                IDENTITY,
                LIMITS,
                &pool,
                &cancel,
            )
            .expect("零長輪廓");
            assert!((area(&out) - expected).abs() <= 0.002);
        }
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn corners_and_closed_seam_have_outer_wedges() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let points = [[0., 0.], [4., 0.], [4., 4.], [0., 4.]];
        let closed = [Run {
            vertices: &points,
            ends: Ends::Closed,
        }];
        let miter = style(Cap::Square, Join::Miter);
        let bevel = Style {
            join: Join::Bevel,
            ..miter
        };
        let round = Style {
            join: Join::Round,
            ..miter
        };
        let limited = Style {
            miter_limit: 1.,
            ..miter
        };
        for (style, expected, error) in [
            (miter, 36., 0.),
            (bevel, 34., 0.),
            (limited, 34., 0.),
            (round, 32. + PI, 0.002),
        ] {
            let out = expand(&closed, style, IDENTITY, LIMITS, &pool, &cancel).expect("閉合描邊");
            // 面積含四個內側的重疊方格，後續由非零掃描取聯集。
            assert!((area(&out) - expected).abs() <= error);
        }
        let cusp = [Run {
            vertices: &[[0., 0.], [4., 0.], [0., 0.]],
            ends: Ends::Open,
        }];
        let out = expand(
            &cusp,
            style(Cap::Butt, Join::Round),
            IDENTITY,
            LIMITS,
            &pool,
            &cancel,
        )
        .expect("折返圓角");
        assert!((area(&out) - (16. + PI * 0.5)).abs() <= 0.002);
    }

    #[test]
    fn mapped_stroke_and_hairline_differ_under_nonuniform_scale() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let points = [[0., 0.], [4., 0.]];
        let run = [Run {
            vertices: &points,
            ends: Ends::Open,
        }];
        let style = style(Cap::Butt, Join::Bevel);
        let transform = Matrix([-2., 0., 0., 3., 5., 6.]);
        for (style, expected) in [(style, 48.), (Style { width: 0., ..style }, 8.)] {
            let out =
                expand(&run, style, transform, LIMITS, &pool, &cancel).expect("非等比及鏡射輪廓");
            assert!((area(&out) - expected).abs() < 1e-12);
            assert!(out.iter().all(|t| area(&[*t]) > 0.));
        }
    }

    #[test]
    fn no_partial_outline_on_limit_or_cancel() {
        let pool = BufferPool::new(3 * std::mem::size_of::<Triangle>());
        let mut held = ManagedVec::new(&pool);
        held.resize(2, [[0.; 2]; 3]).expect("其他共存緩衝區");
        let baseline = pool.usage().live;
        let cancel = AtomicBool::new(false);
        let run = [Run {
            vertices: &[[0., 0.], [4., 0.]],
            ends: Ends::Open,
        }];
        let style = style(Cap::Butt, Join::Bevel);
        let result = expand(&run, style, IDENTITY, LIMITS, &pool, &cancel);
        assert!(matches!(result, Err(Error::Limit)));
        assert_eq!(pool.usage().live, baseline);
        drop(held);
        for bound in [
            Settings { work: 6, ..LIMITS },
            Settings {
                triangles: 1,
                ..LIMITS
            },
        ] {
            assert!(matches!(
                expand(&run, style, IDENTITY, bound, &pool, &cancel),
                Err(Error::Limit)
            ));
            assert_eq!(pool.usage().live, 0);
        }
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            expand(&run, style, IDENTITY, LIMITS, &pool, &cancel),
            Err(Error::Cancelled)
        ));
        assert_eq!(pool.usage().live, 0);
    }
}
