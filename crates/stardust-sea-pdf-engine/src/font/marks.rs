//! 核取方塊與單選按鈕的符號，見 ADR-035。
//!
//! 產生表單外觀時使用，不需要已安裝 `ZapfDingbats`。輪廓為自行繪製，字身 1000 單位，字寬
//! 與標準 14 字型的規格相同。

use std::rc::Rc;

use crate::Result;
use crate::appearance::{ARC, Mark};
use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{GlyphOutline, PathSegment};

const CHECK: &[[f64; 2]] = &[
    [40., 290.],
    [150., 350.],
    [285., 165.],
    [700., 705.],
    [806., 660.],
    [325., -14.],
    [235., -14.],
];
const CROSS: &[[f64; 2]] = &[
    [35., 95.],
    [230., 345.],
    [45., 600.],
    [155., 700.],
    [338., 450.],
    [525., 700.],
    [635., 600.],
    [448., 345.],
    [642., 95.],
    [530., -10.],
    [338., 240.],
    [145., -10.],
];
const DIAMOND: &[[f64; 2]] = &[[394., 705.], [753., 345.], [394., -14.], [35., 345.]];
const SQUARE: &[[f64; 2]] = &[[35., 692.], [726., 692.], [726., 0.], [35., 0.]];

/// 五角星。
fn star() -> Vec<[f64; 2]> {
    (0..10)
        .map(|corner: u32| {
            let radius = if corner % 2 == 0 { 385. } else { 147. };
            let angle = std::f64::consts::PI * (0.5 + f64::from(corner) / 5.);
            [408. + radius * angle.cos(), 320. + radius * angle.sin()]
        })
        .collect()
}

pub(super) fn outline(code: u32, pool: &Rc<BufferPool>) -> Result<Option<Rc<GlyphOutline>>> {
    let Some(mark) = Mark::from_code(code) else {
        return Ok(None);
    };
    let mut segments = ManagedVec::new(pool);
    let star = star();
    let points = match mark {
        Mark::Check => CHECK,
        Mark::Cross => CROSS,
        Mark::Diamond => DIAMOND,
        Mark::Square => SQUARE,
        Mark::Star => &star,
        Mark::Circle => {
            let at = |x: f64, y: f64| [396. + 361. * x, 345. + 361. * y];
            segments.push(PathSegment::Move(at(1., 0.)))?;
            for [cos, sin] in [[1., 0.], [0., 1.], [-1., 0.], [0., -1.]] {
                segments.push(PathSegment::Cubic([
                    at(cos - ARC * sin, sin + ARC * cos),
                    at(ARC * cos - sin, ARC * sin + cos),
                    at(-sin, cos),
                ]))?;
            }
            &[]
        }
    };
    for (index, &point) in points.iter().enumerate() {
        segments.push(if index == 0 {
            PathSegment::Move(point)
        } else {
            PathSegment::Line(point)
        })?;
    }
    segments.push(PathSegment::Close)?;
    Ok(Some(Rc::new(GlyphOutline {
        gid: code,
        units_per_em: 1000.,
        advance: None,
        error: f64::INFINITY,
        lattice: false,
        segments,
    })))
}
