//! 圖樣字典與半色調區域（T.88 §6.6、§6.7、附錄 C）。

use super::arith::{Arith, Ending};
use super::bitmap::{Bitmap, Fill, Operator};
use super::generic::{self, Prediction, Template};
use super::symbol::width_of;
use super::{Env, Fields, int};
use crate::buffers::ManagedVec;
use crate::{Error, Result};

const MAX_PATTERNS: usize = 1 << 16;

pub(super) type Patterns = ManagedVec<Bitmap>;

pub(super) fn patterns(data: &[u8], ending: Ending, env: &mut Env<'_>) -> Result<Patterns> {
    let mut fields = Fields(data);
    let flags = fields.u8()?;
    let [width, height] = [fields.u8()?, fields.u8()?].map(usize::from);
    let count = fields.size()?.checked_add(1).ok_or(Error::Malformed)?;
    if width == 0 || height == 0 || count > MAX_PATTERNS {
        return Err(Error::Malformed);
    }
    let mut all = Bitmap::new(width * count, height, Fill::White, env)?;
    if flags & 1 != 0 {
        generic::decode_mmr(&mut all, fields.0, env)?;
    } else {
        let at = [[-int(width), 0], [-3, -1], [2, -2], [-2, -2]];
        let template = Template::new(flags >> 1 & 3, &at)?;
        let mut arith = Arith::new(fields.0, ending);
        let mut stats = template.stats(env)?;
        generic::decode(
            &mut all,
            &template,
            Prediction::Off,
            None,
            &mut arith,
            &mut stats,
            env,
        )?;
    }
    let mut patterns = ManagedVec::new(env.pool);
    for index in 0..count {
        patterns.push(all.crop([int(index * width), 0], [width, height], env)?)?;
    }
    Ok(patterns)
}

/// 格線的位置與方向，皆為 256 倍。
struct Grid {
    origin: [i64; 2],
    vector: [i64; 2],
}

impl Grid {
    fn at(&self, column: usize, row: usize) -> [i64; 2] {
        let [column, row] = [column, row].map(int);
        let [x, y] = self.origin;
        let [rx, ry] = self.vector;
        [x + row * ry + column * rx, y + row * rx - column * ry].map(|value| value >> 8)
    }
}

/// 半色調區域區段中，區域資訊之後的部分。
pub(super) fn region(
    [width, height]: [usize; 2],
    data: &[u8],
    ending: Ending,
    patterns: &Patterns,
    env: &mut Env<'_>,
) -> Result<(Bitmap, Result<()>)> {
    let mut fields = Fields(data);
    let flags = fields.u8()?;
    let [columns, rows] = [fields.size()?, fields.size()?];
    let grid = Grid {
        origin: [fields.i32()?, fields.i32()?],
        vector: [i64::from(fields.u16()?), i64::from(fields.u16()?)],
    };
    let operator = Operator::new(flags >> 4 & 7)?;
    let pattern = patterns.first().ok_or(Error::Malformed)?;
    let mut out = Bitmap::new(width, height, Fill::new(flags, 0x80), env)?;
    let is_mmr = flags & 1 != 0;
    let mut skip = None;
    if flags & 8 != 0 && !is_mmr {
        let mut mask = Bitmap::new(columns, rows, Fill::White, env)?;
        for row in 0..rows {
            env.pay(columns)?;
            for column in 0..columns {
                let [x, y] = grid.at(column, row);
                let is_outside = x + int(pattern.width) <= 0
                    || x >= int(width)
                    || y + int(pattern.height) <= 0
                    || y >= int(height);
                mask.row_mut(row)[column / 8] |= u8::from(is_outside) << (7 - column % 8);
            }
        }
        skip = Some(mask);
    }
    // 位元平面由高至低，各以前一平面還原格雷碼。
    let template = Template::new(flags >> 1 & 3, &[])?;
    let mut arith = Arith::new(fields.0, ending);
    let mut stats = template.stats(env)?;
    let mut planes = ManagedVec::<Bitmap>::new(env.pool);
    let mut done = Ok(());
    for _ in 0..width_of(patterns.len()) {
        let mut plane = Bitmap::new(columns, rows, Fill::White, env)?;
        done = if is_mmr {
            generic::decode_mmr(&mut plane, fields.0, env)
                .map(|used| fields.0 = fields.0.get(used..).unwrap_or_default())
        } else {
            let skip = skip.as_ref();
            generic::decode(
                &mut plane,
                &template,
                Prediction::Off,
                skip,
                &mut arith,
                &mut stats,
                env,
            )
        };
        if done.is_err() {
            // 缺少低位平面時數值沒有意義。
            return Ok((out, done));
        }
        planes.push(plane)?;
    }
    for row in 0..rows {
        for column in 0..columns {
            env.pay(planes.len() + 1)?;
            let mut last = 0;
            let mut value = 0;
            for plane in planes.iter() {
                last ^= plane.get(int(column), int(row));
                value = value << 1 | usize::from(last);
            }
            let pattern = patterns.get(value).unwrap_or(&patterns[patterns.len() - 1]);
            out.draw(pattern, grid.at(column, row), operator, env)?;
        }
    }
    Ok((out, done))
}
