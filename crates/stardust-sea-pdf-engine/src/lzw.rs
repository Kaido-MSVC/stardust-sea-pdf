//! ISO 32000-1 §7.4.4 的 LZW 解碼。

use std::sync::atomic::AtomicBool;

use crate::syntax::object::cancelled;
use crate::{Error, Result};

const CLEAR: usize = 256;
const END: usize = 257;
/// 第一個可新增的代碼。
const FIRST: usize = 258;
const MAX_CODES: usize = 1 << 12;
const BLOCK: usize = 8192;

/// 代碼變長的時機，即 `EarlyChange`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Growth {
    /// 早一個代碼變長，為預設值。
    Early,
    Late,
}

/// 代碼表。每個項目是前一個代碼加上一個位元組。
struct Table {
    prefix: [u16; MAX_CODES],
    last: [u8; MAX_CODES],
    first: [u8; MAX_CODES],
    length: [u16; MAX_CODES],
    next: usize,
}

impl Table {
    fn new() -> Self {
        let mut table = Self {
            prefix: [0; MAX_CODES],
            last: [0; MAX_CODES],
            first: [0; MAX_CODES],
            length: [0; MAX_CODES],
            next: FIRST,
        };
        for (code, byte) in (0..=u8::MAX).enumerate() {
            table.last[code] = byte;
            table.first[code] = byte;
            table.length[code] = 1;
        }
        table
    }

    /// 新增「`prefix` 的內容加上 `last`」。代碼用完後不再新增。
    fn push(&mut self, prefix: usize, last: u8) -> Result<()> {
        if self.next < MAX_CODES {
            self.prefix[self.next] = u16::try_from(prefix).map_err(|_| Error::Malformed)?;
            self.last[self.next] = last;
            self.first[self.next] = self.first[prefix];
            self.length[self.next] = self.length[prefix] + 1;
            self.next += 1;
        }
        Ok(())
    }

    /// 由後往前寫出代碼的內容。`target` 的長度等於該代碼的長度。
    fn expand(&self, mut code: usize, target: &mut [u8]) {
        for byte in target.iter_mut().rev() {
            *byte = self.last[code];
            code = usize::from(self.prefix[code]);
        }
    }
}

/// 解碼到結束代碼，回傳讀取的位元組數。沒有結束代碼視為損壞，之前的內容仍會寫出。
pub(crate) fn decode(
    input: &[u8],
    growth: Growth,
    cancel: &AtomicBool,
    mut write: impl FnMut(&[u8]) -> Result<()>,
) -> Result<usize> {
    let mut block = [0; BLOCK];
    let mut used = 0;
    let result = expand_all(input, growth, cancel, &mut write, (&mut block, &mut used));
    if result == Err(Error::Malformed) {
        write(&block[..used])?;
    }
    result
}

/// `block` 的前 `used` 個位元組是尚未寫出的內容。
fn expand_all(
    input: &[u8],
    growth: Growth,
    cancel: &AtomicBool,
    write: &mut impl FnMut(&[u8]) -> Result<()>,
    (block, used): (&mut [u8; BLOCK], &mut usize),
) -> Result<usize> {
    let early = match growth {
        Growth::Early => 1,
        Growth::Late => 0,
    };
    let mut table = Table::new();
    let mut previous = None;
    let (mut width, mut bits, mut held) = (9, 0_u32, 0_u32);
    let mut position = 0;
    let mut steps = 0_u32;
    loop {
        if steps % 4096 == 0 {
            cancelled(cancel)?;
        }
        steps = steps.wrapping_add(1);
        while held < width {
            let byte = *input.get(position).ok_or(Error::Malformed)?;
            bits = (bits << 8) | u32::from(byte);
            held += 8;
            position += 1;
        }
        held -= width;
        let code = usize::try_from(bits >> held).map_err(|_| Error::Malformed)?;
        bits &= (1 << held) - 1;
        if code == CLEAR {
            table.next = FIRST;
            width = 9;
            previous = None;
            continue;
        }
        if code == END {
            write(&block[..*used])?;
            return Ok(position);
        }
        if let Some(previous) = previous {
            // 代碼可能正是這一步要新增的項目，此時結尾等於自己的開頭。
            let source = if code == table.next { previous } else { code };
            if source >= table.next {
                return Err(Error::Malformed);
            }
            let last = table.first[source];
            table.push(previous, last)?;
        }
        if code >= table.next || (previous.is_none() && code > CLEAR) {
            return Err(Error::Malformed);
        }
        let length = usize::from(table.length[code]);
        if *used + length > BLOCK {
            write(&block[..*used])?;
            *used = 0;
        }
        table.expand(code, &mut block[*used..*used + length]);
        *used += length;
        previous = Some(code);
        if width < 12 && table.next + early >= 1 << width {
            width += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// 獨立於解碼器的簡單編碼器。
    fn encode(data: &[u8], growth: Growth) -> Vec<u8> {
        let early = usize::from(growth == Growth::Early);
        let mut output = Vec::new();
        let (mut bits, mut held) = (0_usize, 0);
        let mut width = 9;
        let mut emit = |code: usize, width: usize| {
            bits = (bits << width) | code;
            held += width;
            while held >= 8 {
                held -= 8;
                output.push(u8::try_from(bits >> held).expect("位元組"));
                bits &= (1 << held) - 1;
            }
        };
        let mut table: HashMap<Vec<u8>, usize> = HashMap::new();
        let code_of = |table: &HashMap<Vec<u8>, usize>, text: &[u8]| match text {
            [byte] => usize::from(*byte),
            text => table[text],
        };
        emit(CLEAR, width);
        let mut text: Vec<u8> = Vec::new();
        for &byte in data {
            let mut longer = text.clone();
            longer.push(byte);
            if longer.len() == 1 || table.contains_key(&longer) {
                text = longer;
                continue;
            }
            emit(code_of(&table, &text), width);
            table.insert(longer, FIRST + table.len());
            // 解碼端落後一個項目。
            let decoder = FIRST + table.len() - 1;
            if decoder + early >= 1 << width && width < 12 {
                width += 1;
            }
            if decoder >= MAX_CODES - 2 {
                emit(CLEAR, width);
                table.clear();
                width = 9;
            }
            text = vec![byte];
        }
        if !text.is_empty() {
            emit(code_of(&table, &text), width);
            if FIRST + table.len() + early >= 1 << width && width < 12 {
                width += 1;
            }
        }
        emit(END, width);
        emit(0, 7);
        output
    }

    fn run(input: &[u8], growth: Growth) -> Result<(Vec<u8>, usize)> {
        let mut output = Vec::new();
        let cancel = AtomicBool::new(false);
        let used = decode(input, growth, &cancel, |block| {
            output.extend_from_slice(block);
            Ok(())
        })?;
        Ok((output, used))
    }

    #[test]
    fn the_example_in_the_specification_decodes() {
        let input = [0x80, 0x0b, 0x60, 0x50, 0x22, 0x0c, 0x0c, 0x85, 0x01];
        let expected = vec![45, 45, 45, 45, 45, 65, 45, 45, 45, 66];
        assert_eq!(run(&input, Growth::Early), Ok((expected, 9)));
    }

    #[test]
    fn every_code_width_round_trips_with_both_growth_rules() {
        let mut state = 1_u32;
        let mut noise = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            state.to_be_bytes()[1]
        };
        let random: Vec<u8> = (0..40_000).map(|_| noise()).collect();
        let few: Vec<u8> = random.iter().map(|byte| byte & 3).collect();
        for data in [vec![], vec![7], vec![0; 100_000], random, few] {
            for growth in [Growth::Early, Growth::Late] {
                let input = encode(&data, growth);
                let (output, used) = run(&input, growth).expect("有效資料");
                assert!(output == data, "{growth:?} {}", data.len());
                assert!(input.len() - used <= 1);
            }
        }
    }

    #[test]
    fn damaged_data_is_rejected() {
        // 沒有結束代碼、第一個代碼不存在、跳過尚未新增的代碼。
        for input in [
            &[0x80, 0x0b, 0x60][..],
            &[],
            &[0x80, 0x40, 0x80, 0x80],
            &[0x80, 0x0b, 0x7f, 0xff, 0xff],
        ] {
            assert_eq!(run(input, Growth::Early), Err(Error::Malformed));
        }
        let cancel = AtomicBool::new(true);
        let result = decode(&[0x80], Growth::Early, &cancel, |_| Ok(()));
        assert_eq!(result, Err(Error::Cancelled));
    }
}
