//! `CCITTFaxDecode`（ITU-T T.4 與 T.6）。支援 Group 3 一維、二維及 Group 4。

use crate::buffers::ManagedVec;
use crate::{Error, Result};

/// 每列像素上限。圖片另有更嚴格的像素限制。
const MAX_COLUMNS: usize = 1 << 20;
const EOL: usize = 12;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Params {
    /// 負值為 Group 4，零為一維，正值為混合二維。
    pub(crate) k: i64,
    pub(crate) columns: usize,
    /// 零表示未指定。
    pub(crate) rows: usize,
    pub(crate) byte_align: bool,
    pub(crate) end_of_block: bool,
    pub(crate) black_is_one: bool,
}

/// 依長度遞增排列：長度 0 至 63，之後為 64 的倍數。
const WHITE: &str = "00110101 000111 0111 1000 1011 1100 1110 1111 10011 10100 00111 01000 001000 \
    000011 110100 110101 101010 101011 0100111 0001100 0001000 0010111 0000011 0000100 0101000 \
    0101011 0010011 0100100 0011000 00000010 00000011 00011010 00011011 00010010 00010011 \
    00010100 00010101 00010110 00010111 00101000 00101001 00101010 00101011 00101100 00101101 \
    00000100 00000101 00001010 00001011 01010010 01010011 01010100 01010101 00100100 00100101 \
    01011000 01011001 01011010 01011011 01001010 01001011 00110010 00110011 00110100 \
    11011 10010 010111 0110111 00110110 00110111 01100100 01100101 01101000 01100111 011001100 \
    011001101 011010010 011010011 011010100 011010101 011010110 011010111 011011000 011011001 \
    011011010 011011011 010011000 010011001 010011010 011000 010011011";
const BLACK: &str = "0000110111 010 11 10 011 0011 0010 00011 000101 000100 0000100 0000101 \
    0000111 00000100 00000111 000011000 0000010111 0000011000 0000001000 00001100111 00001101000 \
    00001101100 00000110111 00000101000 00000010111 00000011000 000011001010 000011001011 \
    000011001100 000011001101 000001101000 000001101001 000001101010 000001101011 000011010010 \
    000011010011 000011010100 000011010101 000011010110 000011010111 000001101100 000001101101 \
    000011011010 000011011011 000001010100 000001010101 000001010110 000001010111 000001100100 \
    000001100101 000001010010 000001010011 000000100100 000000110111 000000111000 000000100111 \
    000000101000 000001011000 000001011001 000000101011 000000101100 000001011010 000001100110 \
    000001100111 \
    0000001111 000011001000 000011001001 000001011011 000000110011 000000110100 000000110101 \
    0000001101100 0000001101101 0000001001010 0000001001011 0000001001100 0000001001101 \
    0000001110010 0000001110011 0000001110100 0000001110101 0000001110110 0000001110111 \
    0000001010010 0000001010011 0000001010100 0000001010101 0000001011010 0000001011011 \
    0000001100100 0000001100101";
/// 兩色共用，長度 1792 起。
const EXTENDED: &str = "00000001000 00000001100 00000001101 000000010010 000000010011 \
    000000010100 000000010101 000000010110 000000010111 000000011100 000000011101 000000011110 \
    000000011111";
const LOOKUP: usize = 13;

/// 以 13 個位元直接查得長度與碼長。碼長零表示無效。
type Table = Vec<(u16, u8)>;

fn table(codes: &str) -> Result<Table> {
    let mut table = Vec::new();
    table
        .try_reserve_exact(1 << LOOKUP)
        .map_err(|_| Error::Limit)?;
    table.resize(1 << LOOKUP, (0, 0));
    for (index, code) in codes.split(' ').chain(EXTENDED.split(' ')).enumerate() {
        let index = u16::try_from(index).map_err(|_| Error::Limit)?;
        let run = if index < 64 { index } else { (index - 63) * 64 };
        let value = usize::from_str_radix(code, 2).map_err(|_| Error::Malformed)?;
        let spare = LOOKUP - code.len();
        let length = u8::try_from(code.len()).map_err(|_| Error::Limit)?;
        table[value << spare..(value + 1) << spare].fill((run, length));
    }
    Ok(table)
}

struct Bits<'a> {
    data: &'a [u8],
    position: usize,
}

impl Bits<'_> {
    /// 接下來的 `count` 個位元，資料結束後補零。
    fn peek(&self, count: usize) -> usize {
        let start = self.position / 8;
        let word = (0..4).fold(0_usize, |word, i| {
            word << 8 | usize::from(self.data.get(start + i).copied().unwrap_or(0))
        });
        word >> (32 - self.position % 8 - count) & ((1 << count) - 1)
    }

    fn skip(&mut self, count: usize) -> Result<()> {
        self.position += count;
        if self.position <= self.data.len() * 8 {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }

    fn is_empty(&self) -> bool {
        self.position >= self.data.len() * 8
    }

    /// 略過填充的零與行尾碼。沒有行尾碼時不移動。
    fn end_of_line(&mut self) -> bool {
        let mut at = self.position;
        let end = self.data.len() * 8;
        while at < end && self.data[at / 8] >> (7 - at % 8) & 1 == 0 {
            at += 1;
        }
        let found = at < end && at - self.position >= EOL - 1;
        if found {
            self.position = at + 1;
        }
        found
    }

    fn run(&mut self, table: &Table) -> Result<usize> {
        let mut total = 0;
        loop {
            let (run, length) = table[self.peek(LOOKUP)];
            if length == 0 {
                return Err(Error::Malformed);
            }
            self.skip(length.into())?;
            total += usize::from(run);
            if run < 64 {
                return Ok(total);
            }
            if total > MAX_COLUMNS {
                return Err(Error::Malformed);
            }
        }
    }
}

enum Mode {
    Pass,
    Horizontal,
    Vertical(isize),
}

fn mode(bits: &mut Bits<'_>) -> Result<Mode> {
    let (mode, length) = match bits.peek(7) {
        64.. => (Mode::Vertical(0), 1),
        48..=63 => (Mode::Vertical(1), 3),
        32..=47 => (Mode::Vertical(-1), 3),
        16..=31 => (Mode::Horizontal, 3),
        8..=15 => (Mode::Pass, 4),
        6 | 7 => (Mode::Vertical(2), 6),
        4 | 5 => (Mode::Vertical(-2), 6),
        3 => (Mode::Vertical(3), 7),
        2 => (Mode::Vertical(-3), 7),
        _ => return Err(Error::Malformed),
    };
    bits.skip(length)?;
    Ok(mode)
}

/// 一列的變色位置，偶數索引由白轉黑，奇數索引由黑轉白。
type Changes = ManagedVec<usize>;

struct Decoder<'a> {
    bits: Bits<'a>,
    columns: usize,
    tables: [Table; 2],
}

impl Decoder<'_> {
    fn one_dimensional(&mut self, line: &mut Changes) -> Result<()> {
        let mut at = 0;
        let mut black = 0;
        while at < self.columns {
            at += self.bits.run(&self.tables[black])?;
            self.change(line, at)?;
            black ^= 1;
        }
        Ok(())
    }

    fn change(&self, line: &mut Changes, at: usize) -> Result<()> {
        if at > self.columns {
            return Err(Error::Malformed);
        }
        line.push(at)
    }

    fn two_dimensional(&mut self, reference: &Changes, line: &mut Changes) -> Result<()> {
        let old = |index: usize| reference.get(index).copied().unwrap_or(self.columns);
        // `at` 為 a0。列首的虛擬起點在第一個像素之前。
        let mut at = 0;
        let mut first = true;
        let mut black = 0;
        let mut index = 0;
        while at < self.columns {
            // b1 是參考列在 a0 右側、與目前顏色相反的第一個變色點。
            index = index - index % 2 + black;
            while index >= 2 && old(index - 2) > at {
                index -= 2;
            }
            while index < reference.len() && (old(index) < at || (old(index) == at && !first)) {
                index += 2;
            }
            let next = old(index);
            match mode(&mut self.bits)? {
                Mode::Pass => at = old(index + 1),
                Mode::Horizontal => {
                    for color in [black, black ^ 1] {
                        at += self.bits.run(&self.tables[color])?;
                        if at > self.columns {
                            return Err(Error::Malformed);
                        }
                        line.push(at)?;
                    }
                }
                Mode::Vertical(shift) => {
                    let target = next.checked_add_signed(shift).ok_or(Error::Malformed)?;
                    if target < at || target > self.columns {
                        return Err(Error::Malformed);
                    }
                    at = target;
                    line.push(at)?;
                    black ^= 1;
                }
            }
            first = false;
        }
        Ok(())
    }
}

/// 逐列解碼，每列以位元組對齊交給 `emit`。`limit` 是最多輸出的列數。
///
/// 回傳讀取的位元組數，包含 Group 4 緊接在後的結束標記。
pub(crate) fn decode(
    data: &[u8],
    params: Params,
    limit: Option<usize>,
    buffers: [ManagedVec<usize>; 2],
    mut emit: impl FnMut(&[u8]) -> Result<()>,
) -> Result<usize> {
    /// 連續兩個行尾碼。
    const END: usize = 0x00_1001;
    if params.columns == 0 {
        return Err(Error::Malformed);
    }
    if params.columns > MAX_COLUMNS {
        return Err(Error::Limit);
    }
    let [mut reference, mut line] = buffers;
    let mut decoder = Decoder {
        bits: Bits { data, position: 0 },
        columns: params.columns,
        tables: [table(WHITE)?, table(BLACK)?],
    };
    let white = if params.black_is_one { 0 } else { 0xff };
    let mut packed = Vec::new();
    packed
        .try_reserve_exact(params.columns.div_ceil(8))
        .map_err(|_| Error::Limit)?;
    let rows = match (params.rows, limit) {
        (0, limit) => limit,
        (rows, limit) => Some(limit.map_or(rows, |limit| limit.min(rows))),
    };
    let mut count = 0;
    while rows.is_none_or(|rows| count < rows) && !decoder.bits.is_empty() {
        if params.byte_align {
            decoder.bits.position = decoder.bits.position.next_multiple_of(8);
        }
        let mut flat = params.k == 0;
        if params.k < 0 {
            if params.end_of_block && decoder.bits.peek(EOL) == 1 {
                break;
            }
        } else {
            let marked = decoder.bits.end_of_line();
            if params.k > 0 {
                // 混合模式以行尾碼後的位元指出下一列的編碼方式。
                flat = decoder.bits.peek(1) == 1;
                if marked || !decoder.bits.is_empty() {
                    decoder.bits.skip(1)?;
                }
            }
            // 連續的行尾碼表示結束。
            if marked && decoder.bits.peek(EOL) == 1 || decoder.bits.is_empty() {
                break;
            }
        }
        line.truncate(0);
        if flat {
            decoder.one_dimensional(&mut line)?;
        } else {
            decoder.two_dimensional(&reference, &mut line)?;
        }
        packed.clear();
        packed.resize(params.columns.div_ceil(8), white);
        for span in line.chunks(2) {
            let end = span.get(1).copied().unwrap_or(params.columns);
            invert(&mut packed, span[0], end);
        }
        emit(&packed)?;
        std::mem::swap(&mut reference, &mut line);
        count += 1;
    }
    if params.k < 0 && decoder.bits.peek(2 * EOL) == END {
        decoder.bits.position += 2 * EOL;
    }
    Ok(decoder.bits.position.div_ceil(8).min(data.len()))
}

fn invert(row: &mut [u8], start: usize, end: usize) {
    let mut at = start;
    while at < end {
        let stop = end.min((at / 8 + 1) * 8);
        let mask = (0xff_u8 >> (at % 8)) & (0xff_u8 << ((8 - stop % 8) % 8));
        row[at / 8] ^= mask;
        at = stop;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffers::BufferPool;

    const COLUMNS: usize = 5200;
    const ROWS: usize = 103;
    /// 由 libtiff 編碼。列內容涵蓋兩色的每一個長度碼，見 `expected`。
    const FILES: [(&[u8], i64); 3] = [
        (include_bytes!("../tests/fixtures/ccitt/g4.bin"), -1),
        (include_bytes!("../tests/fixtures/ccitt/g31d.bin"), 0),
        (include_bytes!("../tests/fixtures/ccitt/g32d.bin"), 4),
    ];

    fn params(k: i64) -> Params {
        Params {
            k,
            columns: COLUMNS,
            rows: 0,
            byte_align: false,
            end_of_block: true,
            black_is_one: true,
        }
    }

    #[expect(clippy::panic_in_result_fn, reason = "測試輔助函式順帶檢查資源歸還")]
    fn run(data: &[u8], params: Params, limit: Option<usize>) -> Result<Vec<Vec<u8>>> {
        let pool = BufferPool::new(1 << 20);
        let mut rows = Vec::new();
        let buffers = [ManagedVec::new(&pool), ManagedVec::new(&pool)];
        decode(data, params, limit, buffers, |row| {
            rows.push(row.to_vec());
            Ok(())
        })?;
        assert_eq!(pool.usage().live, 0);
        Ok(rows)
    }

    /// 第 `y` 列除了 `n` 至 `2n` 與最後 `y % 3` 個像素之外都是 1。
    fn expected(y: usize) -> Vec<u8> {
        let n = if y < 63 { y + 1 } else { (y - 62) * 64 };
        let mut row = vec![0; COLUMNS / 8];
        for x in (0..COLUMNS - y % 3).filter(|x| !(n..2 * n).contains(x)) {
            row[x / 8] |= 0x80 >> (x % 8);
        }
        row
    }

    #[test]
    fn every_run_length_matches_libtiff() {
        for (data, k) in FILES {
            let rows = run(data, params(k), Some(ROWS)).expect("有效的傳真資料");
            assert_eq!(rows.len(), ROWS, "K {k}");
            for (y, row) in rows.iter().enumerate() {
                assert!(*row == expected(y), "K {k} 第 {y} 列");
            }
            let inverted = Params {
                black_is_one: false,
                rows: 2,
                ..params(k)
            };
            let rows = run(data, inverted, None).expect("指定列數");
            assert_eq!(rows.len(), 2);
            assert!(rows[0].iter().zip(expected(0)).all(|(a, b)| *a == !b));
        }
    }

    #[test]
    fn end_marks_stop_without_a_row_count() {
        // 兩列全白後接 EOFB。
        let data = [0b1100_0000, 0b0000_0100, 0b0000_0000, 0b0100_0000];
        assert_eq!(run(&data, params(-1), None).expect("EOFB").len(), 2);
    }

    #[test]
    fn corrupt_data_is_rejected_without_panicking() {
        for (data, k) in FILES {
            for at in 0..data.len() {
                let mut broken = data.to_vec();
                broken[at] ^= 0x3c;
                drop(run(&broken, params(k), Some(ROWS)));
                drop(run(&data[..at], params(k), None));
            }
        }
        let wide = Params {
            columns: MAX_COLUMNS + 1,
            ..params(-1)
        };
        assert_eq!(run(&[0x80], wide, None), Err(Error::Limit));
    }
}
