//! 已安裝字型沒有斜體時的合成斜體，見 ADR-035。
//!
//! 以基線為軸水平剪切輪廓，字寬與基線上的位置不變。

use std::sync::atomic::AtomicBool;

use crate::Result;
use crate::content::PathSegment;
use crate::syntax::object::cancelled;

/// 每單位高度的水平位移，即 tan 12°，與 `PDFium` 相同。
const SKEW: f64 = 0.212_556_561_670_022_1;

pub(super) fn slant(path: &mut [PathSegment], cancel: &AtomicBool) -> Result<()> {
    let shift = |[x, y]: &mut [f64; 2]| *x += *y * SKEW;
    for chunk in path.chunks_mut(4096) {
        cancelled(cancel)?;
        for segment in chunk {
            match segment {
                PathSegment::Move(point) | PathSegment::Line(point) => shift(point),
                PathSegment::Cubic(points) => points.iter_mut().for_each(shift),
                PathSegment::Close => {}
            }
        }
    }
    Ok(())
}
