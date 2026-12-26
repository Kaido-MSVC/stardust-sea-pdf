//! 碼塊的係數位元建模與解碼（ISO/IEC 15444-1 附錄 D）。

use super::mq::{Cell, Mq, Raw};

/// 碼塊編碼樣式（表 A.19）。
pub(super) const BYPASS: u8 = 1;
pub(super) const RESET: u8 = 2;
pub(super) const TERMINATE: u8 = 4;
pub(super) const CAUSAL: u8 = 8;
pub(super) const SEGMENTATION: u8 = 32;

// 每個係數的旗標。低 8 位元是相鄰係數是否有效，接著是上下左右的正負號。
const WEST: u16 = 1;
const EAST: u16 = 1 << 1;
const NORTH: u16 = 1 << 2;
const SOUTH: u16 = 1 << 3;
const NORTH_WEST: u16 = 1 << 4;
const NORTH_EAST: u16 = 1 << 5;
const SOUTH_WEST: u16 = 1 << 6;
const SOUTH_EAST: u16 = 1 << 7;
const NEIGHBOURS: u16 = 0xff;
/// 正負號旗標與對應方向旗標的距離。
const SIGN: u32 = 8;
const SIGNIFICANT: u16 = 1 << 12;
/// 已在這個位元平面的重要性傳播階段處理。
const VISITED: u16 = 1 << 13;
const REFINED: u16 = 1 << 14;

/// 負值。其餘 31 位元是絕對值的兩倍，最低位元保留重建時的中點。
pub(super) const NEGATIVE: u32 = 1 << 31;
/// 絕對值可用的位元平面數。
pub(super) const MAX_PLANES: u32 = 30;

const SIGNS: usize = 9;
const MAGNITUDES: usize = 14;
const RUN: usize = 17;
const UNIFORM: usize = 18;
/// 表 D.7 的初值。
const INITIAL: [Cell; 19] = {
    let mut cells = [0; 19];
    cells[0] = 4 << 1;
    cells[RUN] = 3 << 1;
    cells[UNIFORM] = 46 << 1;
    cells
};

/// 子頻帶。數值為水平與垂直方向是否為高頻。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Ll,
    Hl,
    Lh,
    Hh,
}

/// 表 D.1，以相鄰旗標查出重要性的脈絡。依序為 LL 與 LH、HL、HH。
static SIGNIFICANCE: [[u8; 256]; 3] = [significance(0), significance(1), significance(2)];

const fn significance(kind: u8) -> [u8; 256] {
    let mut table = [0; 256];
    let mut at = 0;
    while at < table.len() {
        let sides = (at & 1) + (at >> 1 & 1);
        let ends = (at >> 2 & 1) + (at >> 3 & 1);
        let corners = (at >> 4 & 1) + (at >> 5 & 1) + (at >> 6 & 1) + (at >> 7 & 1);
        let (across, along) = if kind == 1 {
            (ends, sides)
        } else {
            (sides, ends)
        };
        table[at] = if kind == 2 {
            match (corners, sides + ends) {
                (0, 0) => 0,
                (0, 1) => 1,
                (0, _) => 2,
                (1, 0) => 3,
                (1, 1) => 4,
                (1, _) => 5,
                (2, 0) => 6,
                (2, _) => 7,
                _ => 8,
            }
        } else {
            match (across, along, corners) {
                (2, _, _) => 8,
                (1, 0, 0) => 5,
                (1, 0, _) => 6,
                (1, _, _) => 7,
                (_, 2, _) => 4,
                (_, 1, _) => 3,
                (_, _, 0) => 0,
                (_, _, 1) => 1,
                _ => 2,
            }
        };
        at += 1;
    }
    table
}

/// 表 D.2 與 D.3：低 4 位元是上下左右是否有效，高 4 位元是正負號。
/// 結果為脈絡乘以二，加上反轉的符號。
static SIGN_CONTEXTS: [u8; 256] = sign_contexts();

const fn sign_contexts() -> [u8; 256] {
    /// 兩側貢獻的總和，加 2 以避免負數。
    const fn total(at: usize, first: usize) -> usize {
        let mut sum = 2;
        let mut side = first;
        while side < first + 2 {
            if at >> side & 1 != 0 {
                sum = if at >> (side + 4) & 1 == 0 {
                    sum + 1
                } else {
                    sum - 1
                };
            }
            side += 1;
        }
        sum
    }
    let mut table = [0; 256];
    let mut at = 0;
    while at < table.len() {
        table[at] = match (total(at, 0), total(at, 2)) {
            (3.., 3..) => 13 << 1,
            (3.., 2) => 12 << 1,
            (3.., _) => 11 << 1,
            (2, 3..) => 10 << 1,
            (2, 2) => 9 << 1,
            (2, _) => 10 << 1 | 1,
            (_, 3..) => 11 << 1 | 1,
            (_, 2) => 12 << 1 | 1,
            _ => 13 << 1 | 1,
        };
        at += 1;
    }
    table
}

/// 一段碼字，含 [`Block::decode`] 需要的階段數。
pub(super) struct Segment<'a> {
    pub(super) data: &'a [u8],
    pub(super) passes: u32,
    /// 資料在檔案中就不完整。用盡後停止，不解讀補上的位元。
    pub(super) is_cut: bool,
}

/// 由第 `pass` 個階段開始的碼字涵蓋的階段數（表 D.8、D.9）。
pub(super) fn span(pass: u32, style: u8) -> u32 {
    if style & TERMINATE != 0 {
        1
    } else if style & BYPASS == 0 {
        u32::MAX
    } else if pass < 10 {
        10 - pass
    } else if pass % 3 == 1 {
        2
    } else {
        1
    }
}

/// 可重複使用的碼塊解碼器。
#[derive(Default)]
pub(super) struct Block {
    width: usize,
    height: usize,
    /// 逐列排列的絕對值與正負號，見 [`NEGATIVE`]。
    pub(super) values: Vec<u32>,
    /// 四周各多一格。
    flags: Vec<u16>,
    cells: [Cell; 19],
    pass: u32,
}

impl Block {
    /// 開始新的碼塊。邊長不超過 1,024，面積不超過 4,096。
    pub(super) fn start(&mut self, [width, height]: [usize; 2]) {
        (self.width, self.height) = (width, height);
        self.values.clear();
        self.values.resize(width * height, 0);
        self.flags.clear();
        self.flags.resize((width + 2) * (height + 2), 0);
        self.cells = INITIAL;
        self.pass = 0;
    }

    /// 解出一段碼字。`planes` 是碼塊的位元平面數。回傳階段是否全部解出。
    pub(super) fn decode(
        &mut self,
        segment: &Segment<'_>,
        kind: Kind,
        style: u8,
        planes: u32,
    ) -> Completion {
        let table = &SIGNIFICANCE[match kind {
            Kind::Ll | Kind::Lh => 0,
            Kind::Hl => 1,
            Kind::Hh => 2,
        }];
        let raw = style & BYPASS != 0 && self.pass >= 10 && self.pass % 3 != 0;
        let mut coder = if raw {
            Coder::Raw(Raw::new(segment.data))
        } else {
            Coder::Mq(Mq::new(segment.data))
        };
        if segment.is_cut && segment.data.is_empty() {
            return Completion::Cut;
        }
        for _ in 0..segment.passes {
            // 第一個階段是最高位元平面的清除階段，之後每個平面三個階段。
            let plane = self.pass.div_ceil(3);
            if plane >= planes || (segment.is_cut && coder.is_exhausted()) {
                return Completion::Cut;
            }
            let half = 1 << (planes - 1 - plane);
            match (&mut coder, self.pass % 3) {
                (Coder::Mq(mq), 0) => self.cleanup(mq, table, half, style),
                (Coder::Mq(mq), 1) => self.propagate(half, style, |cells, flags| {
                    let cell = usize::from(table[usize::from(flags & NEIGHBOURS)]);
                    (mq.decode(&mut cells[cell]) != 0).then(|| sign(mq, cells, flags))
                }),
                (Coder::Mq(mq), _) => self.refine(half, |cells, flags| {
                    let cell = if flags & REFINED != 0 {
                        MAGNITUDES + 2
                    } else {
                        MAGNITUDES + usize::from(flags & NEIGHBOURS != 0)
                    };
                    mq.decode(&mut cells[cell])
                }),
                (Coder::Raw(raw), 1) => self.propagate(half, style, |_, _| {
                    (raw.bit() != 0).then(|| raw.bit() * NEGATIVE)
                }),
                (Coder::Raw(raw), _) => self.refine(half, |_, _| raw.bit()),
            }
            self.pass += 1;
            if style & RESET != 0 {
                self.cells = INITIAL;
            }
        }
        Completion::Whole
    }

    /// 依條紋、欄、列的順序走訪。`each` 收到係數的位置、旗標的位置與條紋內的列。
    fn scan(&mut self, mut each: impl FnMut(&mut Self, usize, usize, usize)) {
        let stride = self.width + 2;
        for top in (0..self.height).step_by(4) {
            let rows = 4.min(self.height - top);
            for x in 0..self.width {
                for row in 0..rows {
                    let y = top + row;
                    each(self, y * self.width + x, (y + 1) * stride + x + 1, row);
                }
            }
        }
    }

    /// 係數首次有效：記下數值，並更新相鄰係數的旗標。
    #[inline]
    fn mark(&mut self, [at, flag, row]: [usize; 3], half: u32, sign: u32, style: u8) {
        self.values[at] = half << 1 | half | sign;
        let sign = u16::from(sign != 0) << SIGN;
        let stride = self.width + 2;
        let (west, east) = (EAST | (EAST * sign), WEST | (WEST * sign));
        // 垂直因果時，上一個條紋看不到這個條紋的係數。
        if row > 0 || style & CAUSAL == 0 {
            let above = &mut self.flags[flag - stride - 1..][..3];
            above[0] |= SOUTH_EAST;
            above[1] |= SOUTH | (SOUTH * sign);
            above[2] |= SOUTH_WEST;
        }
        let beside = &mut self.flags[flag - 1..][..3];
        beside[0] |= west;
        beside[1] |= SIGNIFICANT;
        beside[2] |= east;
        let below = &mut self.flags[flag + stride - 1..][..3];
        below[0] |= NORTH_EAST;
        below[1] |= NORTH | (NORTH * sign);
        below[2] |= NORTH_WEST;
    }

    /// 重要性傳播階段（D.3.1）。
    fn propagate(
        &mut self,
        half: u32,
        style: u8,
        mut read: impl FnMut(&mut [Cell; 19], u16) -> Option<u32>,
    ) {
        self.scan(|block, at, flag, row| {
            let flags = block.flags[flag];
            if flags & SIGNIFICANT != 0 || flags & NEIGHBOURS == 0 {
                return;
            }
            if let Some(sign) = read(&mut block.cells, flags) {
                block.mark([at, flag, row], half, sign, style);
            }
            block.flags[flag] |= VISITED;
        });
    }

    /// 絕對值精修階段（D.3.3）。
    fn refine(&mut self, half: u32, mut read: impl FnMut(&mut [Cell; 19], u16) -> u32) {
        self.scan(|block, at, flag, _| {
            let flags = block.flags[flag];
            if flags & (SIGNIFICANT | VISITED) != SIGNIFICANT {
                return;
            }
            // 原本的中點就是這個平面的位元，換成實際的位元與新的中點。
            let value = &mut block.values[at];
            if read(&mut block.cells, flags) != 0 {
                *value += half;
            } else {
                *value -= half;
            }
            block.flags[flag] |= REFINED;
        });
    }

    /// 清除階段（D.3.4）。
    fn cleanup(&mut self, mq: &mut Mq<'_>, table: &[u8; 256], half: u32, style: u8) {
        const QUIET: u16 = SIGNIFICANT | VISITED | NEIGHBOURS;
        let (width, stride) = (self.width, self.width + 2);
        for top in (0..self.height).step_by(4) {
            let rows = 4.min(self.height - top);
            for x in 0..width {
                let (at, flag) = (top * width + x, (top + 1) * stride + x + 1);
                let mut row = 0;
                let is_quiet =
                    rows == 4 && (0..4).all(|row| self.flags[flag + row * stride] & QUIET == 0);
                if is_quiet {
                    if mq.decode(&mut self.cells[RUN]) == 0 {
                        continue;
                    }
                    let high = mq.decode(&mut self.cells[UNIFORM]) != 0;
                    let low = mq.decode(&mut self.cells[UNIFORM]) != 0;
                    row = 2 * usize::from(high) + usize::from(low);
                    let place = [at + row * width, flag + row * stride, row];
                    let sign = sign(mq, &mut self.cells, self.flags[place[1]]);
                    self.mark(place, half, sign, style);
                    row += 1;
                }
                for row in row..rows {
                    let place = [at + row * width, flag + row * stride, row];
                    let flags = self.flags[place[1]];
                    if flags & (SIGNIFICANT | VISITED) == 0 {
                        let cell = usize::from(table[usize::from(flags & NEIGHBOURS)]);
                        if mq.decode(&mut self.cells[cell]) != 0 {
                            let sign = sign(mq, &mut self.cells, flags);
                            self.mark(place, half, sign, style);
                        }
                    }
                    self.flags[place[1]] &= !VISITED;
                }
            }
        }
        if style & SEGMENTATION != 0 {
            // 分段符號只用來偵測錯誤，讀過即可。
            for _ in 0..4 {
                mq.decode(&mut self.cells[UNIFORM]);
            }
        }
    }
}

/// 解出正負號（D.3.2）：0 或 [`NEGATIVE`]。
fn sign(mq: &mut Mq<'_>, cells: &mut [Cell; 19], flags: u16) -> u32 {
    let index = flags & 15 | flags >> (SIGN - 4) & 0xf0;
    let context = SIGN_CONTEXTS[usize::from(index)];
    let cell = usize::from(context >> 1);
    debug_assert!(cell >= SIGNS, "正負號的脈絡為 9 至 13");
    (mq.decode(&mut cells[cell]) ^ u32::from(context & 1)) * NEGATIVE
}

enum Coder<'a> {
    Mq(Mq<'a>),
    Raw(Raw<'a>),
}

impl Coder<'_> {
    fn is_exhausted(&self) -> bool {
        match self {
            Self::Mq(mq) => mq.is_exhausted(),
            Self::Raw(raw) => raw.is_exhausted(),
        }
    }
}

/// 碼字的階段是否全部解出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Completion {
    Whole,
    Cut,
}
