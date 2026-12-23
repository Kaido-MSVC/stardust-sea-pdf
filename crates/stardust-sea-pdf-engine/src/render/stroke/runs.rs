//! 從有界中心線葉片建立描邊的連續區間，並處理閉合接點。
use std::ops::Range;
use std::rc::Rc;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::Matrix;
use crate::render::path::Piece;
use crate::render::storage::push_charged;
use crate::{Error, Result};

use super::Dash;
use super::arc::{ArcWork, Cut};
use super::outline::{self, Ends, Patch, Point, Run};

#[derive(Clone, Copy)]
struct SpanRun {
    start: usize,
    end: usize,
    item: usize,
    ends: Ends,
    contacts: Contacts,
}

#[derive(Clone, Copy, Default)]
struct Contacts {
    start: bool,
    end: bool,
}

struct Runs<'a> {
    scratch: &'a mut usize,
    points: ManagedVec<Point>,
    spans: ManagedVec<SpanRun>,
    pool: &'a Rc<BufferPool>,
}

impl Runs<'_> {
    fn append(
        &mut self,
        item: usize,
        first: Point,
        last: Point,
        dot: Option<Point>,
        contacts: Contacts,
    ) -> Result<()> {
        if dot.is_none()
            && self
                .spans
                .last()
                .is_some_and(|run| run.item == item && matches!(run.ends, Ends::Open))
        {
            push_charged(&mut self.points, last, self.pool, self.scratch)?;
            let run = self.spans.last_mut().ok_or(Error::InvalidGeometry)?;
            run.end = self.points.len();
            run.contacts.end = contacts.end;
            return Ok(());
        }
        let start = self.points.len();
        push_charged(&mut self.points, first, self.pool, self.scratch)?;
        if dot.is_none() {
            push_charged(&mut self.points, last, self.pool, self.scratch)?;
        }
        push_charged(
            &mut self.spans,
            SpanRun {
                start,
                end: self.points.len(),
                item,
                ends: dot.map_or(Ends::Open, Ends::Dot),
                contacts,
            },
            self.pool,
            self.scratch,
        )
    }

    fn seam(&mut self, origin: Point) -> Result<()> {
        *self.scratch = self
            .scratch
            .checked_sub(self.spans.len().checked_mul(2).ok_or(Error::Limit)?)
            .ok_or(Error::Limit)?;
        let Some(first) = self.spans.iter().position(|r| matches!(r.ends, Ends::Open)) else {
            return Ok(());
        };
        let last = self
            .spans
            .iter()
            .rposition(|r| matches!(r.ends, Ends::Open))
            .ok_or(Error::InvalidGeometry)?;
        let entry = self.spans[first];
        let exit = self.spans[last];
        if !entry.contacts.start || !exit.contacts.end {
            return Ok(());
        }
        if first == last {
            self.spans[first].ends = Ends::Closed;
            return Ok(());
        }
        self.spans[first].ends = Ends::StartJoined;
        self.spans[last].ends = Ends::EndJoined;
        let a = self.points[exit.end - 2];
        let b = self.points[entry.start + 1];
        let start = self.points.len();
        for p in [a, origin, b] {
            push_charged(&mut self.points, p, self.pool, self.scratch)?;
        }
        push_charged(
            &mut self.spans,
            SpanRun {
                start,
                end: self.points.len(),
                item: usize::MAX,
                ends: Ends::Seam,
                contacts: Contacts::default(),
            },
            self.pool,
            self.scratch,
        )
    }
}

#[derive(Clone, Copy)]
enum Segment {
    Line(Point, Point),
    Cubic([Point; 4], [f64; 2]),
}

#[derive(Clone, Copy)]
enum Endpoint {
    Start,
    End,
}

impl Segment {
    fn ends(self) -> [Point; 2] {
        match self {
            Self::Line(a, b) | Self::Cubic([a, _, _, b], _) => [a, b],
        }
    }

    fn interval(self) -> [f64; 2] {
        match self {
            Self::Line(a, b) => [(b[0] - a[0]).hypot(b[1] - a[1]); 2],
            Self::Cubic(controls, [a, b]) => {
                if let Some(exact) = axis_length(controls) {
                    return [exact; 2];
                }
                let scale = controls
                    .into_iter()
                    .flatten()
                    .fold(b, |m, v| m.max(v.abs()));
                let error = 32. * f64::EPSILON * scale;
                [(a - error).max(0.), b + error]
            }
        }
    }

    fn endpoint(self, endpoint: Endpoint) -> Cut {
        let at_end = matches!(endpoint, Endpoint::End);
        let [a, b] = self.ends();
        let tangent = if let Self::Cubic(points, _) = self {
            if at_end {
                points[..3]
                    .iter()
                    .rev()
                    .map(|p| [b[0] - p[0], b[1] - p[1]])
                    .find(|v| v[0].abs() > 0. || v[1].abs() > 0.)
            } else {
                points[1..]
                    .iter()
                    .map(|p| [p[0] - a[0], p[1] - a[1]])
                    .find(|v| v[0].abs() > 0. || v[1].abs() > 0.)
            }
        } else {
            None
        };
        Cut {
            point: if at_end { b } else { a },
            tangent: tangent.unwrap_or([b[0] - a[0], b[1] - a[1]]),
        }
    }

    fn cut(
        self,
        offset: f64,
        length: f64,
        error: f64,
        tol: f64,
        arc: &mut ArcWork<'_>,
    ) -> Result<Cut> {
        let [a, b] = self.ends();
        if offset <= 0. {
            return Ok(self.endpoint(Endpoint::Start));
        }
        if offset >= length {
            return Ok(self.endpoint(Endpoint::End));
        }
        match self {
            Self::Line(..) => {
                if error > tol {
                    return Err(Error::Limit);
                }
                let t = offset / length;
                Ok(Cut {
                    point: [a[0] * (1. - t) + b[0] * t, a[1] * (1. - t) + b[1] * t],
                    tangent: [b[0] - a[0], b[1] - a[1]],
                })
            }
            Self::Cubic(controls, _) => {
                arc.locate(controls, [(offset - error).max(0.), offset + error], tol)
            }
        }
    }
}

fn axis_length(controls: [Point; 4]) -> Option<f64> {
    for axis in 0..2 {
        let perpendicular = 1 - axis;
        let coords = controls.map(|p| p[axis]);
        let orthogonal = controls.map(|p| p[perpendicular]);
        if orthogonal.windows(2).all(|p| (p[1] - p[0]).abs() <= 0.)
            && (coords.windows(2).all(|p| p[0] <= p[1]) || coords.windows(2).all(|p| p[1] <= p[0]))
        {
            return Some((coords[3] - coords[0]).abs());
        }
    }
    None
}

struct Dashes<'a> {
    dash: Dash<'a>,
    arc: ArcWork<'a>,
    runs: Runs<'a>,
    error: f64,
    tolerance: f64,
    last_direction: Option<Point>,
}

impl Dashes<'_> {
    #[expect(clippy::float_cmp, reason = "區分數值位置完全相同的退化結果")]
    fn segment(&mut self, segment: Segment) -> Result<()> {
        self.arc.tick()?;
        let [lo, hi] = segment.interval();
        if !hi.is_finite() || lo > hi {
            return Err(Error::InvalidGeometry);
        }
        if hi == 0. {
            return Ok(());
        }
        let at_start = self.last_direction.is_none();
        self.last_direction = Some(segment.endpoint(Endpoint::End).tangent);
        if let Some(last) = self.runs.spans.last_mut() {
            last.contacts.end = false;
        }
        let estimate = lo * 0.5 + hi * 0.5;
        let error = self.error + (hi - lo) * 0.5;
        if error > self.tolerance * 0.25 {
            return Err(Error::Limit);
        }
        self.error = error;
        self.dash.walk(estimate, |item, Range { start, end }| {
            let a = segment.cut(start, estimate, error, self.tolerance, &mut self.arc)?;
            let b = segment.cut(end, estimate, error, self.tolerance, &mut self.arc)?;
            // 虛線切點不同但落在相同可表示座標時明確失敗。
            if end > start && a.point == b.point {
                return Err(Error::Limit);
            }
            let dot = (end <= start).then_some(a.tangent);
            self.runs.append(
                item,
                a.point,
                b.point,
                dot,
                Contacts {
                    start: at_start && start <= 0.,
                    end: end >= estimate,
                },
            )
        })
    }
}

/// 輸入為 path 輸出的單一子路徑。每個子路徑獨立重設相位。
#[expect(clippy::float_cmp, reason = "細分重用原始端點，接縫必須完全一致")]
pub(super) fn dashed(
    pieces: &[Piece],
    dash: Dash<'_>,
    to_device: Matrix,
    (style, settings): (outline::Style, outline::Settings),
    pool: &Rc<BufferPool>,
    scratch: &mut usize,
) -> Result<(ManagedVec<Patch>, usize)> {
    let Some((Piece::Move(origin), tail)) = pieces.split_first() else {
        return Err(Error::InvalidGeometry);
    };
    let arc = ArcWork {
        remaining: settings.work,
        cancel: dash.cancel,
    };
    let runs = Runs {
        scratch,
        points: ManagedVec::new(pool),
        spans: ManagedVec::new(pool),
        pool,
    };
    let [a, b, c, d, ..] = to_device.0;
    let scale = a.hypot(b).hypot(c.hypot(d));
    let tolerance = settings.tolerance / scale;
    if !tolerance.is_finite() || tolerance <= 0. {
        return Err(Error::InvalidGeometry);
    }
    let mut state = Dashes {
        dash,
        arc,
        runs,
        error: 0.,
        tolerance,
        last_direction: None,
    };
    let mut at = *origin;
    let mut closed = false;
    for &piece in tail {
        if closed {
            return Err(Error::InvalidGeometry);
        }
        match piece {
            Piece::Line(next) => {
                state.segment(Segment::Line(at, next))?;
                at = next;
            }
            Piece::CurveLeaf { controls, length } => {
                if controls[0] != at {
                    return Err(Error::InvalidGeometry);
                }
                state.segment(Segment::Cubic(controls, length))?;
                at = controls[3];
            }
            Piece::Close => {
                state.segment(Segment::Line(at, *origin))?;
                closed = true;
            }
            Piece::Move(_) => return Err(Error::InvalidGeometry),
        }
    }
    if state.last_direction.is_some() && state.error > 0. {
        let to_next = state.dash.remaining;
        let from_last = state.dash.pattern[state.dash.index % state.dash.pattern.len()] - to_next;
        if to_next.min(from_last) <= state.error {
            return Err(Error::Limit);
        }
    }
    if closed {
        state.runs.seam(*origin)?;
    } else if let Some(direction) = state.last_direction {
        state.dash.finish(|| {
            state
                .runs
                .append(usize::MAX, at, at, Some(direction), Contacts::default())
        })?;
    }
    let mut runs = ManagedVec::new(pool);
    runs.reserve_total(state.runs.spans.len())?;
    for run in state.runs.spans.iter() {
        state.arc.tick()?;
        runs.push(Run {
            vertices: &state.runs.points[run.start..run.end],
            ends: run.ends,
        })?;
    }
    let (patches, outline) =
        outline::counted(&runs, style, to_device, settings, pool, state.arc.cancel)?;
    let arc = settings.work - state.arc.remaining;
    let dash = settings
        .work
        .checked_sub(state.dash.work)
        .ok_or(Error::Limit)?;
    Ok((
        patches,
        outline
            .checked_add(arc)
            .and_then(|n| n.checked_add(dash))
            .ok_or(Error::Limit)?,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::{Dash, Piece, dashed, outline};
    use crate::buffers::BufferPool;
    use crate::content::Matrix;
    use crate::content::PathSegment;
    use crate::render::path::{Limits, flatten};

    const MAP: Matrix = Matrix([1., 0., 0., 1., 0., 0.]);
    const STYLE: outline::Style = outline::Style {
        width: 2.,
        cap: outline::Cap::Butt,
        join: outline::Join::Miter,
        miter_limit: 10.,
    };
    const LIMITS: outline::Settings = outline::Settings {
        work: 65_536,
        triangles: 4096,
        tolerance: 1. / 1024.,
        arcs: outline::Arcs::Chords,
    };

    fn area(patches: &[outline::Patch]) -> f64 {
        patches
            .iter()
            .map(|patch| {
                let [[ax, ay], [bx, by], [cx, cy]] = patch.corners();
                ((bx - ax) * (cy - ay) - (by - ay) * (cx - ax)) * 0.5
            })
            .sum()
    }

    #[test]
    fn short_dash_crosses_curve_to_line_without_merging_gaps() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let input = [
            PathSegment::Move([2., 3.]),
            PathSegment::Cubic([[2., 3.], [2., 3.], [5.75, 3.]]),
            PathSegment::Line([10., 3.]),
        ];
        let mut pieces = Vec::new();
        flatten(
            &input,
            Limits {
                tolerance: 1. / 4096.,
                length_tolerance: 1. / 65_536.,
                work: 8192,
                depth: 24,
            },
            &cancel,
            Ok,
            |piece| {
                pieces.push(piece);
                Ok(())
            },
        )
        .expect("非均速曲線");
        let dash = Dash::new(&[0.5, 0.5], 0., 65_536, &cancel).expect("短虛線");
        let mut scratch = LIMITS.work;
        let (out, _) = dashed(&pieces, dash, MAP, (STYLE, LIMITS), &pool, &mut scratch)
            .expect("曲線和直線共用相位");
        assert!((area(&out) - 8.).abs() < 0.02);
        for gap in 0..8 {
            let center = 2. + f64::from(gap) + 0.75;
            assert!(out.iter().all(|triangle| {
                triangle.corners().iter().all(|p| p[0] < center)
                    || triangle.corners().iter().all(|p| p[0] > center)
            }));
        }
        drop(out);
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn wrapped_dash_adds_join_instead_of_end_caps() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        // 周長 16，[8,4] 的相位 1 令起點與終點皆在開區間。
        let path = [
            Piece::Move([0., 0.]),
            Piece::Line([4., 0.]),
            Piece::Line([4., 4.]),
            Piece::Line([0., 4.]),
            Piece::Close,
        ];
        let dash = Dash::new(&[8., 4.], 1., 128, &cancel).expect("跨縫虛線");
        let mut scratch = LIMITS.work;
        let (out, _) =
            dashed(&path, dash, MAP, (STYLE, LIMITS), &pool, &mut scratch).expect("閉合虛線");
        assert!(
            out.iter()
                .flat_map(outline::Patch::corners)
                .any(|p| (p[0] + 1.).abs() < 1e-12 && (p[1] + 1.).abs() < 1e-12)
        );
    }
}
