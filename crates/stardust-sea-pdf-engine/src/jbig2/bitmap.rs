//! 一位元點陣圖與組合運算。

use super::{Env, int};
use crate::buffers::ManagedVec;
use crate::{Error, Result};

/// 寬與高的上限。高度級距的合併點陣圖可能很寬。
const MAX_EDGE: usize = 1 << 20;
/// 單一點陣圖的像素上限。
const MAX_AREA: usize = 1 << 26;

/// 組合運算（T.88 §7.4.1.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Operator {
    Or,
    And,
    Xor,
    Xnor,
    Replace,
}

impl Operator {
    pub(super) fn new(code: u8) -> Result<Self> {
        Ok(match code {
            0 => Self::Or,
            1 => Self::And,
            2 => Self::Xor,
            3 => Self::Xnor,
            4 => Self::Replace,
            _ => return Err(Error::Malformed),
        })
    }

    fn apply(self, old: u8, new: u8) -> u8 {
        match self {
            Self::Or => old | new,
            Self::And => old & new,
            Self::Xor => old ^ new,
            Self::Xnor => !(old ^ new),
            Self::Replace => new,
        }
    }
}

/// 用來填滿的像素。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fill {
    White,
    Black,
}

impl Fill {
    pub(super) fn new(flags: u8, bit: u8) -> Self {
        if flags & bit == 0 {
            Self::White
        } else {
            Self::Black
        }
    }

    pub(super) fn byte(self) -> u8 {
        match self {
            Self::White => 0,
            Self::Black => 0xff,
        }
    }
}

/// 每列以位元組對齊，最高位元在左。列尾多餘的位元沒有意義。
#[derive(Debug)]
pub(super) struct Bitmap {
    pub(super) width: usize,
    pub(super) height: usize,
    stride: usize,
    data: ManagedVec<u8>,
}

impl Bitmap {
    pub(super) fn new(width: usize, height: usize, fill: Fill, env: &mut Env<'_>) -> Result<Self> {
        let mut bitmap = Self {
            width,
            height: 0,
            stride: width.div_ceil(8),
            data: ManagedVec::new(env.pool),
        };
        bitmap.grow(height, fill, env)?;
        Ok(bitmap)
    }

    /// 增加列數，新的列以 `fill` 填滿。
    pub(super) fn grow(&mut self, height: usize, fill: Fill, env: &mut Env<'_>) -> Result<()> {
        let area = self.width.checked_mul(height).ok_or(Error::Malformed)?;
        if self.width > MAX_EDGE || height > MAX_EDGE || area > MAX_AREA {
            return Err(Error::Malformed);
        }
        let size = self.stride * height;
        env.pay(size.saturating_sub(self.data.len()) / 8 + 1)?;
        self.data.resize(size, fill.byte())?;
        self.height = height;
        Ok(())
    }

    /// 由每列以位元組對齊的樣本建立。
    pub(super) fn from_rows(
        width: usize,
        height: usize,
        rows: &[u8],
        env: &mut Env<'_>,
    ) -> Result<Self> {
        let mut bitmap = Self::new(width, height, Fill::White, env)?;
        if rows.len() != bitmap.data.len() {
            return Err(Error::Malformed);
        }
        bitmap.data.copy_from_slice(rows);
        Ok(bitmap)
    }

    pub(super) fn row(&self, y: usize) -> &[u8] {
        &self.data[y * self.stride..][..self.stride]
    }

    pub(super) fn row_mut(&mut self, y: usize) -> &mut [u8] {
        &mut self.data[y * self.stride..][..self.stride]
    }

    /// 清除 `from` 起的各列。
    pub(super) fn clear(&mut self, from: usize) {
        let start = (from * self.stride).min(self.data.len());
        self.data[start..].fill(0);
    }

    pub(super) fn is_blank(&self) -> bool {
        self.data.iter().all(|&byte| byte == 0)
    }

    /// 範圍外的像素為 0。
    pub(super) fn get(&self, x: i64, y: i64) -> u8 {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return 0;
        };
        if x < self.width && y < self.height {
            self.data[y * self.stride + x / 8] >> (7 - x % 8) & 1
        } else {
            0
        }
    }

    /// 把 `source` 的左上角放在 `at` 並組合，超出範圍的部分略過。
    pub(super) fn draw(
        &mut self,
        source: &Self,
        [left, top]: [i64; 2],
        operator: Operator,
        env: &mut Env<'_>,
    ) -> Result<()> {
        let range = |at: i64, length: usize, limit: usize| {
            let end = at.saturating_add(int(length)).clamp(0, int(limit));
            let start = at.clamp(0, int(limit));
            Some(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
        };
        let (Some(columns), Some(rows)) = (
            range(left, source.width, self.width),
            range(top, source.height, self.height),
        ) else {
            return Ok(());
        };
        if columns.is_empty() || rows.is_empty() {
            return env.pay(1);
        }
        let [first, last] = [columns.start / 8, (columns.end - 1) / 8];
        env.pay(rows.len().saturating_mul(last - first + 2))?;
        for y in rows {
            let from = usize::try_from(int(y) - top).map_err(|_| Error::Malformed)?;
            let from = source.row(from);
            let target = &mut self.data[y * self.stride..][first..=last];
            // 目標的第一個位元組在來源中的位元位置。
            let mut bit = int(first * 8) - left;
            for (index, old) in target.iter_mut().enumerate() {
                let mut mask = 0xff;
                if index == 0 {
                    mask &= 0xff >> (columns.start % 8);
                }
                if index == last - first {
                    mask &= 0xff_u8 << ((8 - columns.end % 8) % 8);
                }
                let new = operator.apply(*old, octet(from, bit));
                *old = *old & !mask | new & mask;
                bit += 8;
            }
        }
        Ok(())
    }

    /// 取出一塊。超出範圍的像素為 0。
    pub(super) fn crop(
        &self,
        [left, top]: [i64; 2],
        [width, height]: [usize; 2],
        env: &mut Env<'_>,
    ) -> Result<Self> {
        let mut part = Self::new(width, height, Fill::White, env)?;
        let at = [left.saturating_neg(), top.saturating_neg()];
        part.draw(self, at, Operator::Replace, env)?;
        Ok(part)
    }
}

/// 自第 `bit` 個位元起的八個位元，範圍外為 0。
fn octet(row: &[u8], bit: i64) -> u8 {
    let at = |index: i64| {
        let byte = usize::try_from(index).ok().and_then(|index| row.get(index));
        byte.copied().unwrap_or(0)
    };
    let index = bit.div_euclid(8);
    let word = u16::from_be_bytes([at(index), at(index + 1)]);
    let [_, byte] = (word >> (8 - bit.rem_euclid(8))).to_be_bytes();
    byte
}
