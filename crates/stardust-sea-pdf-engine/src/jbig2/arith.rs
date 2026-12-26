//! 算術解碼（T.88 附錄 E）與整數解碼（附錄 A）。

use super::Env;
use crate::buffers::ManagedVec;
use crate::{Error, Result};

/// 資料結束後最多再讀入的位元組數。編碼器可以省略結尾連續的 1，因此不能立即視為錯誤。
const MAX_VIRTUAL: usize = 4096;
/// 資料已知不完整時的上限。
const MAX_VIRTUAL_CUT: usize = 4;

/// 表 E.1：Qe、NMPS、NLPS、SWITCH。
pub(crate) const STATES: [(u32, u8, u8, u8); 47] = [
    (0x5601, 1, 1, 1),
    (0x3401, 2, 6, 0),
    (0x1801, 3, 9, 0),
    (0x0ac1, 4, 12, 0),
    (0x0521, 5, 29, 0),
    (0x0221, 38, 33, 0),
    (0x5601, 7, 6, 1),
    (0x5401, 8, 14, 0),
    (0x4801, 9, 14, 0),
    (0x3801, 10, 14, 0),
    (0x3001, 11, 17, 0),
    (0x2401, 12, 18, 0),
    (0x1c01, 13, 20, 0),
    (0x1601, 29, 21, 0),
    (0x5601, 15, 14, 1),
    (0x5401, 16, 14, 0),
    (0x5101, 17, 15, 0),
    (0x4801, 18, 16, 0),
    (0x3801, 19, 17, 0),
    (0x3401, 20, 18, 0),
    (0x3001, 21, 19, 0),
    (0x2801, 22, 19, 0),
    (0x2401, 23, 20, 0),
    (0x2201, 24, 21, 0),
    (0x1c01, 25, 22, 0),
    (0x1801, 26, 23, 0),
    (0x1601, 27, 24, 0),
    (0x1401, 28, 25, 0),
    (0x1201, 29, 26, 0),
    (0x1101, 30, 27, 0),
    (0x0ac1, 31, 28, 0),
    (0x09c1, 32, 29, 0),
    (0x08a1, 33, 30, 0),
    (0x0521, 34, 31, 0),
    (0x0441, 35, 32, 0),
    (0x02a1, 36, 33, 0),
    (0x0221, 37, 34, 0),
    (0x0141, 38, 35, 0),
    (0x0111, 39, 36, 0),
    (0x0085, 40, 37, 0),
    (0x0049, 41, 38, 0),
    (0x0025, 42, 39, 0),
    (0x0015, 43, 40, 0),
    (0x0009, 44, 41, 0),
    (0x0005, 45, 42, 0),
    (0x0001, 45, 43, 0),
    (0x5601, 46, 46, 0),
];

/// 各脈絡的估計值：狀態索引乘以二，加上目前的 MPS。
pub(super) type Stats = ManagedVec<u8>;

pub(super) fn stats(count: usize, env: &Env<'_>) -> Result<Stats> {
    let mut stats = ManagedVec::new(env.pool);
    stats.resize(count, 0)?;
    Ok(stats)
}

pub(super) fn copy(stats: &Stats) -> Result<Stats> {
    let mut copy = ManagedVec::new(stats.pool());
    copy.extend_from_slice(stats)?;
    Ok(copy)
}

/// 區段資料的結尾。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    Whole,
    /// 比宣告的長度短。
    Cut,
}

/// 圖 E.14 至 E.20 的解碼器。
pub(super) struct Arith<'a> {
    data: &'a [u8],
    at: usize,
    code: u32,
    interval: u32,
    count: u32,
    /// 資料結束後讀入的位元組數。
    pub(super) beyond: usize,
    allowed: usize,
}

impl<'a> Arith<'a> {
    pub(super) fn new(data: &'a [u8], ending: Ending) -> Self {
        let mut arith = Self {
            data,
            at: 0,
            code: 0,
            interval: 0x8000,
            count: 0,
            beyond: 0,
            allowed: match ending {
                Ending::Whole => MAX_VIRTUAL,
                Ending::Cut => MAX_VIRTUAL_CUT,
            },
        };
        arith.code = u32::from(arith.byte(0)) << 16;
        arith.fill();
        arith.code <<= 7;
        arith.count -= 7;
        arith
    }

    fn byte(&self, index: usize) -> u8 {
        self.data.get(index).copied().unwrap_or(0xff)
    }

    /// BYTEIN。遇到標記或資料結束時持續供給 1。
    fn fill(&mut self) {
        let next = self.byte(self.at + 1);
        self.count = 8;
        if self.byte(self.at) != 0xff {
            self.at += 1;
            self.code += u32::from(next) << 8;
        } else if next > 0x8f {
            self.beyond += 1;
            self.code += 0xff00;
        } else {
            self.at += 1;
            self.code += u32::from(next) << 9;
            self.count = 7;
        }
    }

    pub(super) fn decode(&mut self, cell: &mut u8) -> u8 {
        let (estimate, next, lower, switch) = STATES[usize::from(*cell >> 1)];
        let likely = *cell & 1;
        self.interval -= estimate;
        let is_low = self.code >> 16 < estimate;
        if !is_low {
            self.code -= estimate << 16;
            if self.interval & 0x8000 != 0 {
                return likely;
            }
        }
        // 兩個子區間大小相反時，MPS 與 LPS 交換。
        let is_likely = is_low == (self.interval < estimate);
        if is_low {
            self.interval = estimate;
        }
        let bit = if is_likely {
            *cell = next << 1 | likely;
            likely
        } else {
            *cell = lower << 1 | likely ^ switch;
            likely ^ 1
        };
        while self.interval & 0x8000 == 0 {
            if self.count == 0 {
                self.fill();
            }
            self.interval <<= 1;
            self.code <<= 1;
            self.count -= 1;
        }
        bit
    }

    /// 資料早已用盡時回報錯誤。
    pub(super) fn check(&self) -> Result<()> {
        if self.beyond > self.allowed {
            return Err(Error::Malformed);
        }
        Ok(())
    }
}

/// 附錄 A 的整數解碼程序，各自使用獨立的統計。
#[derive(Clone, Copy)]
pub(super) enum Number {
    Instances,
    ClassHeight,
    DeltaS,
    DeltaT,
    DeltaWidth,
    Export,
    FirstS,
    OffsetT,
    RefineHeight,
    RefineWidth,
    RefineX,
    RefineY,
    Refined,
}

impl Number {
    fn base(self) -> usize {
        512 * match self {
            Self::Instances => 0,
            Self::ClassHeight => 1,
            Self::DeltaS => 2,
            Self::DeltaT => 3,
            Self::DeltaWidth => 4,
            Self::Export => 5,
            Self::FirstS => 6,
            Self::OffsetT => 7,
            Self::RefineHeight => 8,
            Self::RefineWidth => 9,
            Self::RefineX => 10,
            Self::RefineY => 11,
            Self::Refined => 12,
        }
    }
}

pub(super) struct Numbers {
    stats: Stats,
    /// 符號編號（IAID）。
    symbols: Stats,
    symbol_bits: u32,
}

impl Numbers {
    pub(super) fn new(symbol_bits: u32, env: &Env<'_>) -> Result<Self> {
        Ok(Self {
            stats: stats(512 * 13, env)?,
            symbols: stats(1 << symbol_bits, env)?,
            symbol_bits,
        })
    }

    /// `None` 為 OOB。
    pub(super) fn read(
        &mut self,
        number: Number,
        arith: &mut Arith<'_>,
        env: &mut Env<'_>,
    ) -> Result<Option<i64>> {
        /// 後續的位元數與起始值。
        const RANGES: [(u32, i64); 6] = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436)];
        env.pay(8)?;
        let cells = &mut self.stats[number.base()..][..512];
        let mut previous = 1;
        let mut bit = || {
            let bit = arith.decode(&mut cells[previous]);
            previous = previous << 1 | usize::from(bit);
            if previous >= 512 {
                previous = previous & 511 | 256;
            }
            bit
        };
        let is_negative = bit() == 1;
        let mut range = 0;
        while range < RANGES.len() - 1 && bit() == 1 {
            range += 1;
        }
        let (bits, start) = RANGES[range];
        let value = (0..bits).fold(0, |value, _| value << 1 | i64::from(bit())) + start;
        arith.check()?;
        Ok(match (is_negative, value) {
            (true, 0) => None,
            (true, value) => Some(-value),
            (false, value) => Some(value),
        })
    }

    pub(super) fn symbol(&mut self, arith: &mut Arith<'_>, env: &mut Env<'_>) -> Result<usize> {
        env.pay(8)?;
        let mut previous = 1;
        for _ in 0..self.symbol_bits {
            previous = previous << 1 | usize::from(arith.decode(&mut self.symbols[previous]));
        }
        arith.check()?;
        Ok(previous - (1 << self.symbol_bits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 由 `generate.py` 的編碼器產生，只用一個脈絡。
    #[test]
    fn decoder_restores_an_encoded_sequence() {
        let coded = [
            0x18, 0xde, 0x9a, 0x7c, 0x34, 0x9c, 0xe7, 0xf4, 0x0d, 0x98, 0xf1, 0xc5, 0xd3, 0xcb,
            0x93, 0x47, 0x43, 0x08, 0xfa, 0x6f, 0x88, 0x05, 0xfc, 0x6e, 0xca, 0x7f, 0x48, 0xbc,
            0xdf, 0xff, 0xac,
        ];
        let expected = [
            0x53, 0x74, 0x61, 0x72, 0x64, 0x75, 0x73, 0x74, 0x20, 0x53, 0x65, 0x61, 0x20, 0x00,
            0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xaa, 0x55, 0x20, 0x4a, 0x42, 0x49,
            0x47, 0x32, 0x20, 0x01, 0x80,
        ];
        assert_eq!(decode_bytes(&coded, expected.len()), expected);
    }

    /// 附錄 H.2 的測試序列：32 個位元組編碼成 30 個位元組。
    #[test]
    #[ignore = "需要自行取得的 T.88 附錄 H 資料"]
    fn decoder_reproduces_the_annex_h_sequence() {
        let data = super::super::tests::annex("h2.bin");
        let (coded, expected) = data.split_at(30);
        assert_eq!(decode_bytes(coded, expected.len()), expected);
    }

    fn decode_bytes(coded: &[u8], count: usize) -> Vec<u8> {
        let mut arith = Arith::new(coded, Ending::Whole);
        let mut cell = 0;
        let bytes = (0..count)
            .map(|_| (0..8).fold(0, |byte, _| byte << 1 | arith.decode(&mut cell)))
            .collect();
        assert_eq!(arith.check(), Ok(()));
        bytes
    }

    #[test]
    fn running_far_past_the_end_is_malformed() {
        for (ending, allowed) in [(Ending::Cut, MAX_VIRTUAL_CUT), (Ending::Whole, MAX_VIRTUAL)] {
            let mut arith = Arith::new(&[], ending);
            while arith.beyond <= allowed {
                assert_eq!(arith.check(), Ok(()));
                // 狀態 46 固定消耗一個位元。
                arith.decode(&mut (46 << 1));
            }
            assert_eq!(arith.check(), Err(Error::Malformed));
        }
    }
}
