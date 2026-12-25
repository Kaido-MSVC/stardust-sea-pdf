//! 霍夫曼解碼（T.88 附錄 B）。

use super::{Env, Fields};
use crate::buffers::ManagedVec;
use crate::{Error, Result};

/// 前置碼長度上限。
const MAX_PREFIX: usize = 32;
/// 自訂表格的列數上限。
const MAX_LINES: usize = 1 << 16;

pub(super) struct Bits<'a> {
    data: &'a [u8],
    /// 以位元計的位置。
    at: usize,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub(super) fn bit(&mut self) -> Result<u8> {
        let byte = self.data.get(self.at / 8).ok_or(Error::Malformed)?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Ok(bit)
    }

    pub(super) fn read(&mut self, count: u32) -> Result<i64> {
        (0..count).try_fold(0, |value, _| Ok(value << 1 | i64::from(self.bit()?)))
    }

    pub(super) fn align(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }

    /// 尚未讀取的位元組。位置必須已對齊。
    pub(super) fn rest(&self) -> &'a [u8] {
        self.data.get(self.at / 8..).unwrap_or_default()
    }

    /// 對齊後取出 `count` 個位元組。
    pub(super) fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        self.align();
        let bytes = self.rest().get(..count).ok_or(Error::Malformed)?;
        self.at += count * 8;
        Ok(bytes)
    }
}

#[derive(Debug, Clone, Copy)]
enum Line {
    /// 起始值加上指定位元數的位移。
    Up(i64, u8),
    /// 起始值減去 32 位元的位移。
    Down(i64),
    OutOfBand,
}

/// 依長度排列的前置碼。同長度的編碼依列的順序遞增。
#[derive(Debug)]
pub(super) struct Codes {
    /// 各長度的第一個編碼與數量。
    lengths: [(u64, usize); MAX_PREFIX + 1],
    /// 依長度與順序排列的列號。
    order: ManagedVec<u32>,
}

impl Codes {
    /// §B.3：由長度指定編碼，長度 0 表示不使用。
    pub(super) fn new(prefixes: &[u8], env: &mut Env<'_>) -> Result<Self> {
        env.pay(prefixes.len().saturating_mul(2))?;
        let mut lengths = [(0, 0); MAX_PREFIX + 1];
        for &length in prefixes {
            let slot = lengths.get_mut(usize::from(length));
            slot.ok_or(Error::Malformed)?.1 += 1;
        }
        lengths[0].1 = 0;
        let mut starts = [0; MAX_PREFIX + 1];
        let mut used = 0;
        let mut code = 0_u64;
        for (length, slot) in lengths.iter_mut().enumerate().skip(1) {
            code <<= 1;
            slot.0 = code;
            code += u64::try_from(slot.1).map_err(|_| Error::Malformed)?;
            if code > 1 << length {
                return Err(Error::Malformed);
            }
            starts[length] = used;
            used += slot.1;
        }
        let mut order = ManagedVec::new(env.pool);
        order.resize(used, 0)?;
        for (line, &length) in prefixes
            .iter()
            .enumerate()
            .filter(|(_, length)| **length > 0)
        {
            let start = &mut starts[usize::from(length)];
            order[*start] = u32::try_from(line).map_err(|_| Error::Malformed)?;
            *start += 1;
        }
        Ok(Self { lengths, order })
    }

    /// 讀取一個前置碼，回傳列號。
    pub(super) fn read(&self, bits: &mut Bits<'_>) -> Result<usize> {
        let mut code = 0_u64;
        let mut before = 0;
        for &(first, count) in &self.lengths[1..] {
            code = code << 1 | u64::from(bits.bit()?);
            let index = code
                .checked_sub(first)
                .and_then(|index| usize::try_from(index).ok())
                .filter(|index| *index < count);
            if let Some(index) = index {
                return usize::try_from(self.order[before + index]).map_err(|_| Error::Malformed);
            }
            before += count;
        }
        Err(Error::Malformed)
    }
}

#[derive(Debug)]
pub(super) struct Table {
    codes: Codes,
    lines: ManagedVec<Line>,
}

impl Table {
    fn new(prefixes: &[u8], lines: ManagedVec<Line>, env: &mut Env<'_>) -> Result<Self> {
        Ok(Self {
            codes: Codes::new(prefixes, env)?,
            lines,
        })
    }

    /// 表 B.1 至 B.15，`number` 由 1 起算。
    pub(super) fn standard(number: usize, env: &mut Env<'_>) -> Result<Self> {
        let (ranges, down, up, out_of_band) = STANDARD[number - 1];
        let mut prefixes = ManagedVec::new(env.pool);
        let mut lines = ManagedVec::new(env.pool);
        for &(low, prefix, bits) in ranges {
            prefixes.push(prefix)?;
            lines.push(Line::Up(low, bits))?;
        }
        let ends = [
            (down.1, Line::Down(down.0)),
            (up.1, Line::Up(up.0, 32)),
            (out_of_band, Line::OutOfBand),
        ];
        for (prefix, line) in ends {
            prefixes.push(prefix)?;
            lines.push(line)?;
        }
        Self::new(&prefixes, lines, env)
    }

    /// 表格區段（§B.2）。
    pub(super) fn custom(data: &[u8], env: &mut Env<'_>) -> Result<Self> {
        let mut fields = Fields(data);
        let flags = fields.u8()?;
        let [low, high] = [fields.i32()?, fields.i32()?];
        let prefix_bits = u32::from(flags >> 1 & 7) + 1;
        let range_bits = u32::from(flags >> 4 & 7) + 1;
        let mut bits = Bits::new(fields.0);
        let mut prefixes = ManagedVec::new(env.pool);
        let mut lines = ManagedVec::new(env.pool);
        let mut add = |prefix: i64, line| {
            prefixes.push(u8::try_from(prefix).map_err(|_| Error::Malformed)?)?;
            lines.push(line)?;
            if lines.len() > MAX_LINES {
                return Err(Error::Malformed);
            }
            Ok(())
        };
        let mut start = low;
        loop {
            let prefix = bits.read(prefix_bits)?;
            let range = bits.read(range_bits)?;
            let range = u8::try_from(range).map_err(|_| Error::Malformed)?;
            if range > 32 {
                return Err(Error::Malformed);
            }
            add(prefix, Line::Up(start, range))?;
            start += 1 << range;
            if start >= high {
                break;
            }
        }
        add(bits.read(prefix_bits)?, Line::Down(low - 1))?;
        add(bits.read(prefix_bits)?, Line::Up(high, 32))?;
        if flags & 1 == 1 {
            add(bits.read(prefix_bits)?, Line::OutOfBand)?;
        }
        Self::new(&prefixes, lines, env)
    }

    /// `None` 為 OOB。
    pub(super) fn read(&self, bits: &mut Bits<'_>, env: &mut Env<'_>) -> Result<Option<i64>> {
        env.pay(4)?;
        Ok(match self.lines[self.codes.read(bits)?] {
            Line::Up(low, count) => Some(low + bits.read(count.into())?),
            Line::Down(high) => Some(high - bits.read(32)?),
            Line::OutOfBand => None,
        })
    }
}

/// 起始值、前置碼長度、位移的位元數。
type Range = (i64, u8, u8);
/// 各區間、下限以下、上限以上，以及 OOB 的前置碼長度。長度 0 表示沒有該列。
type Standard = (&'static [Range], (i64, u8), (i64, u8), u8);

const STANDARD: [Standard; 15] = [
    (
        &[(0, 1, 4), (16, 2, 8), (272, 3, 16)],
        (0, 0),
        (65808, 3),
        0,
    ),
    (
        &[(0, 1, 0), (1, 2, 0), (2, 3, 0), (3, 4, 3), (11, 5, 6)],
        (0, 0),
        (75, 6),
        6,
    ),
    (
        &[
            (-256, 8, 8),
            (0, 1, 0),
            (1, 2, 0),
            (2, 3, 0),
            (3, 4, 3),
            (11, 5, 6),
        ],
        (-257, 8),
        (75, 7),
        6,
    ),
    (
        &[(1, 1, 0), (2, 2, 0), (3, 3, 0), (4, 4, 3), (12, 5, 6)],
        (0, 0),
        (76, 5),
        0,
    ),
    (
        &[
            (-255, 7, 8),
            (1, 1, 0),
            (2, 2, 0),
            (3, 3, 0),
            (4, 4, 3),
            (12, 5, 6),
        ],
        (-256, 7),
        (76, 6),
        0,
    ),
    (
        &[
            (-2048, 5, 10),
            (-1024, 4, 9),
            (-512, 4, 8),
            (-256, 4, 7),
            (-128, 5, 6),
            (-64, 5, 5),
            (-32, 4, 5),
            (0, 2, 7),
            (128, 3, 7),
            (256, 3, 8),
            (512, 4, 9),
            (1024, 4, 10),
        ],
        (-2049, 6),
        (2048, 6),
        0,
    ),
    (
        &[
            (-1024, 4, 9),
            (-512, 3, 8),
            (-256, 4, 7),
            (-128, 5, 6),
            (-64, 5, 5),
            (-32, 4, 5),
            (0, 4, 5),
            (32, 5, 5),
            (64, 5, 6),
            (128, 4, 7),
            (256, 3, 8),
            (512, 3, 9),
            (1024, 3, 10),
        ],
        (-1025, 5),
        (2048, 5),
        0,
    ),
    (
        &[
            (-15, 8, 3),
            (-7, 9, 1),
            (-5, 8, 1),
            (-3, 9, 0),
            (-2, 7, 0),
            (-1, 4, 0),
            (0, 2, 1),
            (2, 5, 0),
            (3, 6, 0),
            (4, 3, 4),
            (20, 6, 1),
            (22, 4, 4),
            (38, 4, 5),
            (70, 5, 6),
            (134, 5, 7),
            (262, 6, 7),
            (390, 7, 8),
            (646, 6, 10),
        ],
        (-16, 9),
        (1670, 9),
        2,
    ),
    (
        &[
            (-31, 8, 4),
            (-15, 9, 2),
            (-11, 8, 2),
            (-7, 9, 1),
            (-5, 7, 1),
            (-3, 4, 1),
            (-1, 3, 1),
            (1, 3, 1),
            (3, 5, 1),
            (5, 6, 1),
            (7, 3, 5),
            (39, 6, 2),
            (43, 4, 5),
            (75, 4, 6),
            (139, 5, 7),
            (267, 5, 8),
            (523, 6, 8),
            (779, 7, 9),
            (1291, 6, 11),
        ],
        (-32, 9),
        (3339, 9),
        2,
    ),
    (
        &[
            (-21, 7, 4),
            (-5, 8, 0),
            (-4, 7, 0),
            (-3, 5, 0),
            (-2, 2, 2),
            (2, 5, 0),
            (3, 6, 0),
            (4, 7, 0),
            (5, 8, 0),
            (6, 2, 6),
            (70, 5, 5),
            (102, 6, 5),
            (134, 6, 6),
            (198, 6, 7),
            (326, 6, 8),
            (582, 6, 9),
            (1094, 6, 10),
            (2118, 7, 11),
        ],
        (-22, 8),
        (4166, 8),
        2,
    ),
    (
        &[
            (1, 1, 0),
            (2, 2, 1),
            (4, 4, 0),
            (5, 4, 1),
            (7, 5, 1),
            (9, 5, 2),
            (13, 6, 2),
            (17, 7, 2),
            (21, 7, 3),
            (29, 7, 4),
            (45, 7, 5),
            (77, 7, 6),
        ],
        (0, 0),
        (141, 7),
        0,
    ),
    (
        &[
            (1, 1, 0),
            (2, 2, 0),
            (3, 3, 1),
            (5, 5, 0),
            (6, 5, 1),
            (8, 6, 1),
            (10, 7, 0),
            (11, 7, 1),
            (13, 7, 2),
            (17, 7, 3),
            (25, 7, 4),
            (41, 8, 5),
        ],
        (0, 0),
        (73, 8),
        0,
    ),
    (
        &[
            (1, 1, 0),
            (2, 3, 0),
            (3, 4, 0),
            (4, 5, 0),
            (5, 4, 1),
            (7, 3, 3),
            (15, 6, 1),
            (17, 6, 2),
            (21, 6, 3),
            (29, 6, 4),
            (45, 6, 5),
            (77, 7, 6),
        ],
        (0, 0),
        (141, 7),
        0,
    ),
    (
        &[(-2, 3, 0), (-1, 3, 0), (0, 1, 0), (1, 3, 0), (2, 3, 0)],
        (0, 0),
        (0, 0),
        0,
    ),
    (
        &[
            (-24, 7, 4),
            (-8, 6, 2),
            (-4, 5, 1),
            (-2, 4, 0),
            (-1, 3, 0),
            (0, 1, 0),
            (1, 3, 0),
            (2, 4, 0),
            (3, 5, 1),
            (5, 6, 2),
            (9, 7, 4),
        ],
        (-25, 7),
        (25, 7),
        0,
    ),
];

/// 區間必須相連，前置碼必須用盡所有編碼。
#[cfg(test)]
pub(super) fn check_standard(number: usize) {
    let (ranges, down, up, out_of_band) = STANDARD[number - 1];
    for pair in ranges.windows(2) {
        assert_eq!(pair[0].0 + (1 << pair[0].2), pair[1].0, "表 B.{number}");
    }
    let last = ranges[ranges.len() - 1];
    if up.1 > 0 {
        assert_eq!(last.0 + (1 << last.2), up.0, "表 B.{number}");
    }
    if down.1 > 0 {
        assert_eq!(ranges[0].0 - 1, down.0, "表 B.{number}");
    }
    let lengths = ranges.iter().map(|range| range.1);
    let used: u64 = lengths
        .chain([down.1, up.1, out_of_band])
        .filter(|length| *length > 0)
        .map(|length| 1 << (32 - length))
        .sum();
    assert_eq!(used, 1 << 32, "表 B.{number}");
}
