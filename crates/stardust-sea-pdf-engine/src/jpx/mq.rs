//! 算術解碼（ISO/IEC 15444-1 附錄 C），以及略過算術編碼時的原始位元（D.6）。

use crate::jbig2::STATES;

/// 一個脈絡的狀態：機率狀態乘以二，加上目前的 MPS。
pub(super) type Cell = u8;

#[derive(Clone, Copy)]
struct Step {
    estimate: u32,
    likely: Cell,
    unlikely: Cell,
}

/// 表 C.2，依 [`Cell`] 展開。JBIG2 使用同一組機率狀態。長度取二的次方以省去邊界檢查。
static STEPS: [Step; 128] = steps();

const fn steps() -> [Step; 128] {
    let mut output = [Step {
        estimate: 0x5601,
        likely: 0,
        unlikely: 0,
    }; 128];
    let mut at = 0;
    while at < STATES.len() {
        let (estimate, next, lower, switch) = STATES[at];
        output[2 * at] = Step {
            estimate,
            likely: next << 1,
            unlikely: lower << 1 | switch,
        };
        output[2 * at + 1] = Step {
            estimate,
            likely: next << 1 | 1,
            unlikely: lower << 1 | (1 ^ switch),
        };
        at += 1;
    }
    output
}

/// 圖 C.14 至 C.20 的解碼器。資料結束後持續供給 1。
pub(super) struct Mq<'a> {
    data: &'a [u8],
    at: usize,
    code: u32,
    interval: u32,
    count: u32,
    /// 資料結束後讀入的位元組數。
    beyond: usize,
}

impl<'a> Mq<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        let mut mq = Self {
            data,
            at: 0,
            code: 0,
            interval: 0x8000,
            count: 0,
            beyond: 0,
        };
        mq.code = u32::from(mq.byte(0)) << 16;
        mq.fill();
        mq.code <<= 7;
        mq.count -= 7;
        mq
    }

    fn byte(&self, index: usize) -> u8 {
        self.data.get(index).copied().unwrap_or(0xff)
    }

    /// BYTEIN。遇到標記或資料結束時不再前進。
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

    #[inline]
    pub(super) fn decode(&mut self, cell: &mut Cell) -> u32 {
        let step = &STEPS[usize::from(*cell & 127)];
        let symbol = u32::from(*cell & 1);
        self.interval -= step.estimate;
        let is_low = self.code >> 16 < step.estimate;
        if !is_low {
            self.code -= step.estimate << 16;
            if self.interval & 0x8000 != 0 {
                return symbol;
            }
        }
        // 兩個子區間大小相反時，MPS 與 LPS 交換。
        let is_likely = is_low == (self.interval < step.estimate);
        if is_low {
            self.interval = step.estimate;
        }
        *cell = if is_likely {
            step.likely
        } else {
            step.unlikely
        };
        self.normalize();
        symbol ^ u32::from(!is_likely)
    }

    fn normalize(&mut self) {
        // 區間的高 16 位元一律為零，因此移動量為 1 至 15。
        let mut left = self.interval.leading_zeros() - 16;
        self.interval <<= left;
        while left > 0 {
            if self.count == 0 {
                self.fill();
            }
            let shift = left.min(self.count);
            self.code <<= shift;
            self.count -= shift;
            left -= shift;
        }
    }

    /// 早已用盡資料，之後的符號沒有意義。
    pub(super) fn is_exhausted(&self) -> bool {
        self.beyond > 2
    }
}

/// 略過算術編碼的位元，高位在前。0xff 之後的位元組只有 7 個有效位元。
pub(super) struct Raw<'a> {
    data: &'a [u8],
    at: usize,
    byte: u8,
    left: u32,
}

impl<'a> Raw<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            byte: 0,
            left: 0,
        }
    }

    /// 資料結束後供給 0，不會產生新的有效係數。
    pub(super) fn bit(&mut self) -> u32 {
        if self.left == 0 {
            self.left = if self.byte == 0xff { 7 } else { 8 };
            self.byte = self.data.get(self.at).copied().unwrap_or(0);
            self.at += 1;
        }
        self.left -= 1;
        u32::from(self.byte >> self.left & 1)
    }

    pub(super) fn is_exhausted(&self) -> bool {
        self.at > self.data.len() + 1
    }
}
