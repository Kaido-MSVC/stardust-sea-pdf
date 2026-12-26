//! `JBIG2Decode`：PDF 內嵌的 JBIG2 位元流（ITU-T T.88 | ISO/IEC 14492）。
//!
//! 只依規格實作。範圍、上限與損壞資料的處理見 ADR-026。

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::{Budget, Error, Result};

mod arith;
mod bitmap;
mod generic;
mod halftone;
mod huffman;
mod symbol;
#[cfg(test)]
mod tests;

pub(crate) use arith::STATES;
use arith::{Arith, Ending};
use bitmap::{Bitmap, Fill, Operator};
use generic::{Prediction, Refinement, Template};
use symbol::Dictionary;

const MAX_SEGMENTS: usize = 1 << 16;
/// 尚未得知的長度或高度。
const UNKNOWN: u32 = u32::MAX;

/// 解碼期間共用的資源。
struct Env<'a> {
    pool: &'a Rc<BufferPool>,
    budget: &'a mut Budget,
    cancel: &'a AtomicBool,
}

impl Env<'_> {
    /// 扣除工作量，並檢查是否已取消。
    fn pay(&mut self, steps: usize) -> Result<()> {
        self.budget.step(steps, self.cancel)
    }
}

fn int(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// 依序讀取大端序欄位。
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (bytes, rest) = self.0.split_first_chunk().ok_or(Error::Malformed)?;
        self.0 = rest;
        Ok(*bytes)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_be_bytes)
    }

    fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_be_bytes)
    }

    fn i32(&mut self) -> Result<i64> {
        self.array().map(|bytes| i32::from_be_bytes(bytes).into())
    }

    fn size(&mut self) -> Result<usize> {
        usize::try_from(self.u32()?).map_err(|_| Error::Malformed)
    }
}

/// 解出的頁面。
pub(crate) struct Page {
    bitmap: Bitmap,
    fill: Fill,
    /// 頁面高度事先未知，條紋依序增加。
    is_open: bool,
    /// 已結束的條紋涵蓋的列數。
    ended: Option<usize>,
}

impl Page {
    /// 寬度換算的位元組數與高度。
    pub(crate) fn shape(&self) -> [usize; 2] {
        [self.bitmap.width.div_ceil(8), self.bitmap.height]
    }

    /// 寫出第 `y` 列，0 為黑色。超出頁面的部分為頁面的預設像素。
    pub(crate) fn write_row(&self, y: usize, target: &mut [u8]) {
        let blank = !self.fill.byte();
        target.fill(blank);
        if y >= self.bitmap.height {
            return;
        }
        for (target, source) in target.iter_mut().zip(self.bitmap.row(y)) {
            *target = !source;
        }
        let spare = self.bitmap.width % 8;
        if spare > 0 {
            if let Some(last) = target.get_mut(self.bitmap.width / 8) {
                let mask = 0xff >> spare;
                *last = *last & !mask | blank & mask;
            }
        }
    }
}

/// 可供後續區段引用的結果。
enum Kept {
    Symbols(Dictionary),
    Patterns(halftone::Patterns),
    Table(Rc<huffman::Table>),
    Region(Bitmap),
}

struct Segment<'a> {
    number: u32,
    kind: u8,
    refers: Vec<u32>,
    data: &'a [u8],
    ending: Ending,
    /// 長度未知時，資料之後另記的實際列數。
    rows: Option<usize>,
}

/// 區域資訊欄位（§7.4.1）。
struct Region {
    size: [usize; 2],
    at: [i64; 2],
    operator: Operator,
}

impl Region {
    fn read(fields: &mut Fields<'_>) -> Result<Self> {
        let size = [fields.size()?, fields.size()?];
        let at = [fields.i32()?, fields.i32()?];
        let flags = fields.u8()?;
        if flags & 8 != 0 {
            // 色彩延伸。
            return Err(Error::Unsupported);
        }
        Ok(Self {
            size,
            at,
            operator: Operator::new(flags & 7)?,
        })
    }
}

struct Decoder<'a> {
    env: Env<'a>,
    page: Option<Page>,
    kept: HashMap<u32, Kept>,
    segments: usize,
    /// 有區段損壞或遺漏。
    is_partial: bool,
    /// 至少有一個區域畫到頁面上。
    is_drawn: bool,
    is_done: bool,
}

/// 解出圖片。第二項表示有資料遺漏或損壞。
///
/// `rows` 是已知的圖片高度，只用來避免未知高度的頁面反覆成長。
pub(crate) fn decode(
    data: &[u8],
    globals: Option<&[u8]>,
    rows: Option<usize>,
    pool: &Rc<BufferPool>,
    budget: &mut Budget,
    cancel: &AtomicBool,
) -> Result<(Page, bool)> {
    let mut decoder = Decoder {
        env: Env {
            pool,
            budget,
            cancel,
        },
        page: None,
        kept: HashMap::new(),
        segments: 0,
        is_partial: false,
        is_drawn: false,
        is_done: false,
    };
    decoder.run(globals.unwrap_or_default(), rows)?;
    decoder.run(data, rows)?;
    let mut page = decoder.page.ok_or(Error::Malformed)?;
    if decoder.is_partial && !decoder.is_drawn {
        return Err(Error::Malformed);
    }
    if let Some(ended) = page.ended.filter(|_| page.is_open) {
        page.bitmap.height = page.bitmap.height.min(ended);
    }
    Ok((page, decoder.is_partial))
}

impl Decoder<'_> {
    fn run(&mut self, mut data: &[u8], rows: Option<usize>) -> Result<()> {
        while !data.is_empty() && !self.is_done {
            self.env.pay(64)?;
            self.segments += 1;
            let Some((segment, rest)) = segment(data).filter(|_| self.segments <= MAX_SEGMENTS)
            else {
                // 資料之後可能有換行或補齊的位元組。
                self.is_partial |= data.iter().any(|byte| !matches!(byte, 0 | b'\r' | b'\n'));
                break;
            };
            data = rest;
            self.is_partial |= segment.ending == Ending::Cut;
            match self.segment(&segment, rows) {
                Err(Error::Malformed) => self.is_partial = true,
                done => done?,
            }
        }
        Ok(())
    }

    fn segment(&mut self, segment: &Segment<'_>, rows: Option<usize>) -> Result<()> {
        let mut fields = Fields(segment.data);
        match segment.kind {
            0 => {
                let inputs = self.symbols(segment)?;
                let tables = self.tables(segment);
                let last =
                    segment
                        .refers
                        .iter()
                        .rev()
                        .find_map(|number| match self.kept.get(number) {
                            Some(Kept::Symbols(dictionary)) => Some(dictionary),
                            _ => None,
                        });
                let (data, ending) = (segment.data, segment.ending);
                let dictionary =
                    symbol::dictionary(data, ending, inputs, &tables, last, &mut self.env)?;
                self.kept.insert(segment.number, Kept::Symbols(dictionary));
            }
            16 => {
                let patterns = halftone::patterns(segment.data, segment.ending, &mut self.env)?;
                self.kept.insert(segment.number, Kept::Patterns(patterns));
            }
            53 => {
                let table = Rc::new(huffman::Table::custom(segment.data, &mut self.env)?);
                self.kept.insert(segment.number, Kept::Table(table));
            }
            4 | 6 | 7 | 20 | 22 | 23 | 36 | 38 | 39 | 40 | 42 | 43 => {
                return self.region(segment);
            }
            48 => return self.start(&mut fields, rows),
            49 | 51 => self.is_done = self.page.is_some(),
            50 => {
                let end = fields.size()?.checked_add(1).ok_or(Error::Malformed)?;
                let page = self.page.as_mut().ok_or(Error::Malformed)?;
                if page.is_open && end > page.bitmap.height {
                    page.bitmap.grow(end, page.fill, &mut self.env)?;
                }
                page.ended = page.ended.max(Some(end));
            }
            // 描述與註解。
            52 => {}
            62 if fields.u32()? >> 31 == 0 => {}
            // 必要的延伸，以及色彩延伸的調色盤。
            62 | 54 => return Err(Error::Unsupported),
            _ => return Err(Error::Malformed),
        }
        Ok(())
    }

    /// 頁面資訊（§7.4.8）。
    fn start(&mut self, fields: &mut Fields<'_>, rows: Option<usize>) -> Result<()> {
        if self.page.is_some() {
            // PDF 的每張圖片只有一頁。
            return Err(Error::Malformed);
        }
        let width = fields.size()?;
        let height = fields.u32()?;
        fields.array::<8>()?;
        let fill = Fill::new(fields.u8()?, 4);
        let stripe = usize::from(fields.u16()? & 0x7fff);
        let is_open = height == UNKNOWN;
        let height = if is_open {
            rows.unwrap_or(stripe)
        } else {
            usize::try_from(height).map_err(|_| Error::Malformed)?
        };
        if width == 0 {
            return Err(Error::Malformed);
        }
        self.page = Some(Page {
            bitmap: Bitmap::new(width, height, fill, &mut self.env)?,
            fill,
            is_open,
            ended: None,
        });
        Ok(())
    }

    /// 引用的各字典匯出的符號，依引用順序。
    fn symbols(&self, segment: &Segment<'_>) -> Result<symbol::Symbols> {
        let mut symbols = ManagedVec::new(self.env.pool);
        for number in &segment.refers {
            match self.kept.get(number) {
                Some(Kept::Symbols(dictionary)) => {
                    symbols.reserve_total(symbols.len() + dictionary.symbols.len())?;
                    for symbol in dictionary.symbols.iter() {
                        symbols.push(Rc::clone(symbol))?;
                    }
                }
                Some(Kept::Table(_)) => {}
                // 引用的字典損壞或不存在，編號無法對應。
                _ => return Err(Error::Malformed),
            }
        }
        Ok(symbols)
    }

    fn tables(&self, segment: &Segment<'_>) -> Vec<Rc<huffman::Table>> {
        let tables = segment.refers.iter().filter_map(|number| {
            if let Some(Kept::Table(table)) = self.kept.get(number) {
                Some(Rc::clone(table))
            } else {
                None
            }
        });
        // 文字區域至多使用八個自訂表格。
        tables.take(8).collect()
    }

    fn region(&mut self, segment: &Segment<'_>) -> Result<()> {
        let mut fields = Fields(segment.data);
        let region = Region::read(&mut fields)?;
        let page = self.page.as_ref().ok_or(Error::Malformed)?;
        if region.size.contains(&0) {
            return Ok(());
        }
        let ending = segment.ending;
        let (bitmap, done) = match segment.kind {
            4..=7 => {
                let symbols = self.symbols(segment)?;
                let tables = self.tables(segment);
                let data = fields.0;
                symbol::text_region(region.size, data, ending, &symbols, &tables, &mut self.env)?
            }
            20..=23 => {
                let patterns =
                    segment
                        .refers
                        .iter()
                        .find_map(|number| match self.kept.get(number) {
                            Some(Kept::Patterns(patterns)) => Some(patterns),
                            _ => None,
                        });
                let patterns = patterns.ok_or(Error::Malformed)?;
                halftone::region(region.size, fields.0, ending, patterns, &mut self.env)?
            }
            36..=39 => {
                let [width, height] = region.size;
                let height = segment.rows.map_or(height, |rows| rows.min(height));
                generic_region([width, height], fields.0, ending, &mut self.env)?
            }
            _ => {
                let flags = fields.u8()?;
                let reference = match segment.refers.first() {
                    // 中間區域只能引用一次。
                    Some(number) => match self.kept.remove(number) {
                        Some(Kept::Region(bitmap)) => bitmap,
                        _ => return Err(Error::Malformed),
                    },
                    None => page.bitmap.crop(region.at, region.size, &mut self.env)?,
                };
                let (template, data) = Refinement::read(flags & 1, fields.0)?;
                let mut arith = Arith::new(data, ending);
                let mut stats = Refinement::stats(&self.env)?;
                let mut out =
                    Bitmap::new(region.size[0], region.size[1], Fill::White, &mut self.env)?;
                let done = generic::refine(
                    &mut out,
                    &template,
                    Prediction::new(flags, 2),
                    (&reference, [0, 0]),
                    &mut arith,
                    &mut stats,
                    &mut self.env,
                );
                (out, done)
            }
        };
        if !matches!(done, Ok(()) | Err(Error::Malformed)) {
            return done;
        }
        if done.is_err() && bitmap.is_blank() {
            return done;
        }
        if matches!(segment.kind, 4 | 20 | 36 | 40) {
            self.kept.insert(segment.number, Kept::Region(bitmap));
            return done;
        }
        let page = self.page.as_mut().ok_or(Error::Malformed)?;
        let bottom = region.at[1].saturating_add(int(bitmap.height));
        if page.is_open && bottom > int(page.bitmap.height) {
            let bottom = usize::try_from(bottom).map_err(|_| Error::Malformed)?;
            page.bitmap.grow(bottom, page.fill, &mut self.env)?;
        }
        page.bitmap
            .draw(&bitmap, region.at, region.operator, &mut self.env)?;
        self.is_drawn = true;
        done
    }
}

/// 一般區域區段中，區域資訊之後的部分（§7.4.6）。
fn generic_region(
    [width, height]: [usize; 2],
    data: &[u8],
    ending: Ending,
    env: &mut Env<'_>,
) -> Result<(Bitmap, Result<()>)> {
    let mut fields = Fields(data);
    let flags = fields.u8()?;
    let mut out = Bitmap::new(width, height, Fill::White, env)?;
    let done = if flags & 1 != 0 {
        generic::decode_mmr(&mut out, fields.0, env).map(drop)
    } else if flags & 0x10 != 0 {
        // 十二個 AT 像素的延伸範本。
        return Err(Error::Unsupported);
    } else {
        let (template, data) = Template::read(flags >> 1 & 3, fields.0)?;
        let mut arith = Arith::new(data, ending);
        let mut stats = template.stats(env)?;
        let prediction = Prediction::new(flags, 8);
        generic::decode(
            &mut out, &template, prediction, None, &mut arith, &mut stats, env,
        )
    };
    Ok((out, done))
}

/// 讀取一個區段（§7.2），回傳區段與其後的資料。標頭無效時為 `None`。
fn segment(data: &[u8]) -> Option<(Segment<'_>, &[u8])> {
    let mut fields = Fields(data);
    let number = fields.u32().ok()?;
    let flags = fields.u8().ok()?;
    let short = fields.u8().ok()?;
    let count = match short >> 5 {
        count @ 0..=4 => usize::from(count),
        7 => {
            let [a, b, c] = fields.array().ok()?;
            let count = u32::from_be_bytes([short & 0x1f, a, b, c]);
            let count = usize::try_from(count).ok()?;
            fields.0 = fields.0.get((count + 8) / 8..)?;
            count
        }
        _ => return None,
    };
    let width = match number {
        0..=256 => 1,
        257..=65536 => 2,
        _ => 4,
    };
    let (refers, rest) = fields.0.split_at_checked(count.checked_mul(width)?)?;
    fields.0 = rest;
    let refers = refers.chunks_exact(width).map(|bytes| {
        bytes
            .iter()
            .fold(0, |number, &byte| number << 8 | u32::from(byte))
    });
    // 頁面編號。PDF 的圖片只有一頁，因此不使用。
    if flags & 0x40 != 0 {
        fields.u32().ok()?;
    } else {
        fields.u8().ok()?;
    }
    let length = fields.u32().ok()?;
    let kind = flags & 0x3f;
    let mut rows = None;
    let split = if length == UNKNOWN {
        unknown_length(fields.0).and_then(|(data, rest)| {
            let mut fields = Fields(rest);
            rows = Some(fields.size().ok()?);
            Some((data, fields.0))
        })
    } else {
        fields.0.split_at_checked(usize::try_from(length).ok()?)
    };
    let ending = match split {
        Some(_) => Ending::Whole,
        None => Ending::Cut,
    };
    let (data, rest) = split.unwrap_or((fields.0, &[]));
    let segment = Segment {
        number,
        kind,
        refers: refers.collect(),
        data,
        ending,
        rows,
    };
    Some((segment, rest))
}

/// 長度未知的一般區域：以結尾的標記判斷（§7.2.7），之後是實際的列數。
fn unknown_length(data: &[u8]) -> Option<(&[u8], &[u8])> {
    /// 旗標之前的區域資訊。
    const HEAD: usize = 17;
    let is_mmr = data.get(HEAD).is_some_and(|flags| flags & 1 != 0);
    let mark = if is_mmr { [0, 0] } else { [0xff, 0xac] };
    let start = HEAD + 1;
    let found = data
        .get(start..)?
        .windows(2)
        .position(|bytes| bytes == mark)?;
    data.split_at_checked(start + found + 2)
}
