//! 接收 Scene 的描邊狀態與既有字形輪廓。
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{Matrix, Path, PathSegment, Text};
use crate::render::coverage::Rational as Q;
use crate::render::path::{self, Piece};
use crate::syntax::object::cancelled;
use crate::{Error, Result};

use super::outline::{self, Arcs, Cap, Ends, Join, Patch, Run, Style};
use super::runs::dashed;
use super::{Dash, normal};
#[cfg(test)]
use crate::render::storage::push;
use crate::render::storage::push_charged;

pub(in crate::render) struct Settings {
    pub(in crate::render) path: path::Limits,
    pub(in crate::render) work_per_subpath: usize,
    pub(in crate::render) max_subpaths: usize,
    pub(in crate::render) triangles: usize,
    pub(in crate::render) tolerance: f64,
}

#[derive(Clone, Copy)]
struct StyleInput<'a> {
    width: f64,
    cap: u8,
    join: u8,
    miter: f64,
    pattern: &'a [f64],
    phase: f64,
}

impl StyleInput<'_> {
    fn length_use(self) -> path::LengthUse {
        if self.pattern.is_empty() {
            path::LengthUse::SolidOutline
        } else {
            path::LengthUse::DashPhase
        }
    }

    /// 折線只有真正的轉角與端點需要圓弧，曲線展開後的細小接角維持弦扇形。
    fn arcs(self, segments: &[PathSegment], work: &mut usize) -> Result<Arcs> {
        if self.join != 1 && self.cap != 1 {
            return Ok(Arcs::Chords);
        }
        *work = work.checked_sub(segments.len()).ok_or(Error::Limit)?;
        let curved = segments
            .iter()
            .any(|segment| matches!(segment, PathSegment::Cubic(_)));
        Ok(if curved { Arcs::Chords } else { Arcs::Cubics })
    }

    fn outline(self) -> Result<Style> {
        let cap = match self.cap {
            0 => Cap::Butt,
            1 => Cap::Round,
            2 => Cap::Square,
            _ => return Err(Error::InvalidGeometry),
        };
        let join = match self.join {
            0 => Join::Miter,
            1 => Join::Round,
            2 => Join::Bevel,
            _ => return Err(Error::InvalidGeometry),
        };
        Ok(Style {
            width: self.width,
            cap,
            join,
            miter_limit: self.miter,
        })
    }
}

fn composition(outer: Matrix, inner: Matrix) -> Result<Matrix> {
    let [a, b, c, d, ..] = outer.0;
    let [xx, xy, yx, yy, ox, oy] = inner.0;
    let [tx, ty] = outer.point([ox, oy])?;
    let values = [
        a * xx + c * xy,
        b * xx + d * xy,
        a * yx + c * yy,
        b * yx + d * yy,
        tx,
        ty,
    ];
    if values.iter().all(|n| n.is_finite()) {
        Ok(Matrix(values))
    } else {
        Err(Error::InvalidGeometry)
    }
}

#[expect(clippy::many_single_char_names, reason = "沿用 PDF 仿射係數記號")]
fn inverse(matrix: Matrix) -> Result<Matrix> {
    let [a, b, c, d, x, y] = matrix.0;
    let det = a * d - b * c;
    if det == 0. || !det.is_finite() {
        return Err(Error::InvalidGeometry);
    }
    let [a, b, c, d] = [d / det, -b / det, -c / det, a / det];
    Ok(Matrix([a, b, c, d, -(a * x + c * y), -(b * x + d * y)]))
}

struct Build<'a> {
    map: Matrix,
    style: StyleInput<'a>,
    limits: outline::Settings,
    pool: &'a Rc<BufferPool>,
    cancel: &'a AtomicBool,
}

impl Build<'_> {
    fn subpath(
        &self,
        subpath: &[Piece],
        scratch: &mut usize,
    ) -> Result<(ManagedVec<Patch>, usize)> {
        let style = self.style.outline()?;
        if !self.style.pattern.is_empty() {
            let dash = Dash::new(
                self.style.pattern,
                self.style.phase,
                self.limits.work,
                self.cancel,
            )?;
            return dashed(
                subpath,
                dash,
                self.map,
                (style, self.limits),
                self.pool,
                scratch,
            );
        }
        let mut vertices = ManagedVec::new(self.pool);
        vertices.reserve_total(subpath.len())?;
        let mut ends = Ends::Open;
        for command in subpath {
            cancelled(self.cancel)?;
            match *command {
                Piece::Move(p)
                | Piece::Line(p)
                | Piece::CurveLeaf {
                    controls: [_, _, _, p],
                    ..
                } => {
                    vertices.push(p)?;
                }
                Piece::Close => ends = Ends::Closed,
            }
        }
        outline::counted(
            &[Run {
                vertices: &vertices,
                ends,
            }],
            style,
            self.map,
            self.limits,
            self.pool,
            self.cancel,
        )
    }
}

#[derive(Clone, Copy)]
struct Coordinates {
    source_to_user: Matrix,
    user_to_device: Matrix,
}

fn normal_limits(
    matrix: Matrix,
    tolerance: f64,
    width: f64,
    limits: &mut path::Limits,
) -> Result<(Q, Q)> {
    let mut scale = Q::ZERO;
    for coefficient in &matrix.0[..4] {
        scale = scale.add(Q::from_f64(coefficient.abs())?)?;
    }
    let conservative = matrix.0[..4].iter().fold(0_f64, |a, b| a.max(b.abs())) * 4.;
    if !conservative.is_finite() || conservative <= 0. {
        return Err(Error::InvalidGeometry);
    }
    limits.tolerance = limits.tolerance.min(tolerance / conservative / 2.);
    let allowance = Q::from_f64(tolerance)?.mul(Q::HALF)?;
    let radius = Q::from_f64(width)?.mul(Q::HALF)?.mul(scale)?;
    Ok((allowance, radius))
}

#[cfg(test)]
fn trace_vertices(vertices: usize, work: usize) {
    if std::env::var_os("P3_CURVE_TRACE").is_some() {
        eprintln!("solid stroke vertices={vertices} work={work}");
    }
}

fn render(
    segments: &[PathSegment],
    coordinates: Coordinates,
    style: StyleInput<'_>,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<(ManagedVec<Patch>, usize)> {
    let mut subpath = ManagedVec::new(pool);
    let mut patches = ManagedVec::new(pool);
    // 第五份額先支付子路徑、頂點與三角形搬移，餘額再交掃描。
    let scratch_limit = settings.path.work;
    let mut scratch = scratch_limit;
    let arcs = style.arcs(segments, &mut scratch)?;
    let mut used = 0usize;
    let mut remaining = settings.max_subpaths;
    let mut origin = None;
    let mut flush = |subpath: &mut ManagedVec<Piece>, scratch: &mut usize| {
        if !subpath.is_empty() {
            remaining = remaining.checked_sub(1).ok_or(Error::Limit)?;
            let limits = outline::Settings {
                work: settings.work_per_subpath,
                triangles: settings
                    .triangles
                    .checked_sub(patches.len())
                    .ok_or(Error::Limit)?,
                tolerance: settings.tolerance,
                arcs,
            };
            let job = Build {
                style,
                map: coordinates.user_to_device,
                limits,
                pool,
                cancel,
            };
            if style.pattern.is_empty() {
                *scratch = scratch.checked_sub(subpath.len()).ok_or(Error::Limit)?;
            }
            let (layer, cost) = job.subpath(subpath, scratch)?;
            *scratch = scratch.checked_sub(layer.len()).ok_or(Error::Limit)?;
            used = used.checked_add(cost).ok_or(Error::Limit)?;
            for &patch in layer.iter() {
                cancelled(cancel)?;
                push_charged(&mut patches, patch, pool, scratch)?;
            }
            subpath.truncate(0);
        }
        Ok(())
    };

    let mut limits = settings.path;
    let matrix = coordinates.user_to_device;
    let (allowance, radius) = normal_limits(matrix, settings.tolerance, style.width, &mut limits)?;
    let length_use = style.length_use();
    let path_cost = path::flatten_with(
        segments,
        limits,
        length_use,
        cancel,
        |p| coordinates.source_to_user.point(p),
        |points| {
            if style.width == 0. {
                let [start, first, second, end] = points.map(|point| matrix.point(point));
                normal::within([start?, first?, second?, end?], Q::HALF, allowance)
            } else {
                normal::within(points, radius, allowance)
            }
        },
        |piece| {
            if let Piece::Move(p) = piece {
                flush(&mut subpath, &mut scratch)?;
                origin = Some(p);
            } else if subpath.is_empty() {
                push_charged(
                    &mut subpath,
                    Piece::Move(origin.ok_or(Error::InvalidGeometry)?),
                    pool,
                    &mut scratch,
                )?;
            }
            // 實線輪廓至少逐點計數及逐點生成各一次。即使每一段都
            // 退化為零長度，也無法在既有額度內處理超過一半的頂點。
            if matches!(length_use, path::LengthUse::SolidOutline)
                && piece != Piece::Close
                && subpath.len() >= settings.work_per_subpath / 2
            {
                #[cfg(test)]
                trace_vertices(subpath.len(), settings.work_per_subpath);
                return Err(Error::Limit);
            }
            push_charged(&mut subpath, piece, pool, &mut scratch)?;
            if piece == Piece::Close {
                flush(&mut subpath, &mut scratch)?;
            }
            Ok(())
        },
    )?;
    flush(&mut subpath, &mut scratch)?;
    cancelled(cancel)?;
    let moved = scratch_limit.checked_sub(scratch).ok_or(Error::Limit)?;
    Ok((
        patches,
        used.checked_add(path_cost)
            .and_then(|n| n.checked_add(moved))
            .ok_or(Error::Limit)?,
    ))
}

pub(in crate::render) fn vector(
    path: &Path,
    page_to_device: Matrix,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<(ManagedVec<Patch>, usize)> {
    cancelled(cancel)?;
    if path.stroke.is_none() {
        return Ok((ManagedVec::new(pool), 0));
    }
    let coordinates = Coordinates {
        source_to_user: inverse(path.stroke_ctm)?,
        user_to_device: composition(page_to_device, path.stroke_ctm)?,
    };
    render(
        &path.segments,
        coordinates,
        StyleInput {
            width: path.line_width,
            cap: path.line_cap,
            join: path.line_join,
            miter: path.miter_limit,
            pattern: &path.dash,
            phase: path.dash_phase,
        },
        settings,
        pool,
        cancel,
    )
}

pub(in crate::render) fn glyph(
    text: &Text,
    page_to_device: Matrix,
    settings: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<(ManagedVec<Patch>, usize)> {
    cancelled(cancel)?;
    if !matches!(text.mode, 1 | 2 | 5 | 6) {
        return Ok((ManagedVec::new(pool), 0));
    }
    let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
    let style = &text.stroke_style;
    let coordinates = Coordinates {
        source_to_user: composition(inverse(style.ctm)?, text.glyph_transform)?,
        user_to_device: composition(page_to_device, style.ctm)?,
    };
    render(
        outline.segments(),
        coordinates,
        StyleInput {
            width: style.width,
            cap: style.cap,
            join: style.join,
            miter: style.miter,
            pattern: &style.dash,
            phase: style.phase,
        },
        settings,
        pool,
        cancel,
    )
}

#[cfg(test)]
pub(crate) mod offset_probe;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{BlendMode, DashPattern, GlyphOutline, TextStroke};
    use crate::{Cluster, Mapping, Source};

    const MAP: Matrix = Matrix([1., 0., 0., 1., 0., 0.]);
    const STROKE: Matrix = Matrix([2., 0., 0., 3., 5., 6.]);

    fn settings() -> Settings {
        Settings {
            path: path::Limits {
                tolerance: 1. / 4096.,
                length_tolerance: 1. / 65536.,
                work: 4096,
                depth: 24,
            },
            work_per_subpath: 8192,
            max_subpaths: 8,
            triangles: 1024,
            tolerance: 1. / 1024.,
        }
    }

    #[test]
    fn vector_and_text_share_pen_transform() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let local = [PathSegment::Move([0., 0.]), PathSegment::Line([1., 0.])];
        let source = Source {
            page: 0,
            object: 1,
            generation: 0,
            invocation: 0,
            op: 0,
            offset: 0,
        };
        let path = Path {
            source,
            stroke_ctm: STROKE,
            blend_mode: BlendMode::Normal,
            glyph_path: false,
            segments: vec![PathSegment::Move([5., 6.]), PathSegment::Line([7., 6.])],
            stroke: Some([0.; 3]),
            fill: None,
            line_width: 2.,
            line_cap: 0,
            line_join: 0,
            miter_limit: 10.,
            dash: DashPattern::default(),
            dash_phase: 0.,
            clip: None,
            clip_id: None,
            fill_alpha: 1.,
            stroke_alpha: 1.,
        };
        let mut segments = ManagedVec::new(&pool);
        segments.extend_from_slice(&local).expect("字形素材");
        let text = Text {
            char_proc: false,
            glyph_events: 0,
            stroke_style: TextStroke {
                ctm: STROKE,
                width: 2.,
                ..TextStroke::default()
            },
            blend_mode: BlendMode::Normal,
            cluster: Cluster {
                source: Some(source),
                code: vec![1],
                cid: None,
                text: "A".into(),
                mapping: Mapping::ToUnicode,
                advance_pt: 2.,
            },
            outline: Some(Rc::new(GlyphOutline {
                gid: 1,
                units_per_em: 1.,
                advance: Some(1.),
                error: 0.,
                lattice: false,
                segments,
            })),
            synthetic_blank: None,
            style: crate::content::FontStyle::default(),
            family: None,
            glyph_transform: STROKE,
            font: Rc::from(b"Test".as_slice()),
            transform: MAP,
            font_size: 1.,
            bounds: None,
            origin: [5., 6.],
            mode: 1,
            fill: [0.; 3],
            stroke: [0.; 3],
            clip: None,
            clip_id: None,
            fill_alpha: 1.,
            stroke_alpha: 1.,
        };
        let base = pool.usage().live;
        let (a, _) = vector(&path, MAP, settings(), &pool, &cancel).expect("頁面描邊");
        let (b, _) = glyph(&text, MAP, settings(), &pool, &cancel).expect("字形描邊");
        assert_eq!(a.len(), 2);
        for (actual, expected) in a
            .iter()
            .flat_map(Patch::corners)
            .flatten()
            .zip(b.iter().flat_map(Patch::corners).flatten())
        {
            assert!((actual - expected).abs() < 1e-12);
        }
        assert!(
            a.iter()
                .flat_map(Patch::corners)
                .any(|p| (p[1] - 9.).abs() < 1e-12)
        );
        assert!(
            a.iter()
                .flat_map(Patch::corners)
                .any(|p| (p[1] - 3.).abs() < 1e-12)
        );
        drop((a, b));
        assert_eq!(pool.usage().live, base);
    }
}
