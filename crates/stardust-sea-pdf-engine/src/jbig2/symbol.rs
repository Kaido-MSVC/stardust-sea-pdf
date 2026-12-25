//! 符號字典與文字區域（T.88 §6.4、§6.5、§7.4.2、§7.4.3）。

use std::rc::Rc;

use super::arith::{Arith, Ending, Number, Numbers, Stats, copy};
use super::bitmap::{Bitmap, Fill, Operator};
use super::generic::{self, Offset, Prediction, Refinement, Template};
use super::huffman::{Bits, Codes, Table};
use super::{Env, Fields, int};
use crate::buffers::ManagedVec;
use crate::{Error, Result};

/// 一個字典或區域可用的符號數上限。
const MAX_SYMBOLS: usize = 1 << 17;

pub(super) type Symbols = ManagedVec<Rc<Bitmap>>;

/// 供下一個字典沿用的統計。
struct Retained {
    generic: Option<Stats>,
    refine: Option<Stats>,
}

pub(super) struct Dictionary {
    pub(super) symbols: Symbols,
    retained: Option<Retained>,
}

/// 表示 `count` 個編號所需的位元數。
pub(super) fn width_of(count: usize) -> u32 {
    count.next_power_of_two().trailing_zeros()
}

fn size(value: i64) -> Result<usize> {
    usize::try_from(value).map_err(|_| Error::Malformed)
}

/// 不應出現 OOB 的數值。
fn known(value: Option<i64>) -> Result<i64> {
    value.ok_or(Error::Malformed)
}

/// 依區段旗標選擇標準表格，或依序取用引用的自訂表格。
struct Tables<'a, 'b> {
    custom: std::slice::Iter<'a, Rc<Table>>,
    env: &'a mut Env<'b>,
}

impl Tables<'_, '_> {
    /// `standard` 是 `choice` 為 0、1、2 時的表格編號，0 表示不允許。
    fn pick(&mut self, choice: u16, standard: &[usize]) -> Result<Rc<Table>> {
        match standard.get(usize::from(choice)) {
            Some(0) => Err(Error::Malformed),
            Some(&number) => Ok(Rc::new(Table::standard(number, self.env)?)),
            None => self.custom.next().cloned().ok_or(Error::Malformed),
        }
    }
}

/// 文字區域使用的霍夫曼表格。
struct TextTables {
    first_s: Rc<Table>,
    delta_s: Rc<Table>,
    delta_t: Rc<Table>,
    /// 精修的寬、高、X、Y 與資料大小。
    refine: [Rc<Table>; 5],
}

/// 符號編號的編碼。
enum Names {
    Fixed(u32),
    Coded(Box<Codes>),
}

enum Coder<'c, 'd> {
    Arithmetic(&'c mut Arith<'d>, &'c mut Numbers),
    Huffman(&'c mut Bits<'d>, &'c TextTables, &'c Names),
}

impl Coder<'_, '_> {
    fn delta_t(&mut self, env: &mut Env<'_>) -> Result<i64> {
        known(match self {
            Self::Arithmetic(arith, numbers) => numbers.read(Number::DeltaT, arith, env)?,
            Self::Huffman(bits, tables, _) => tables.delta_t.read(bits, env)?,
        })
    }

    fn first_s(&mut self, env: &mut Env<'_>) -> Result<i64> {
        known(match self {
            Self::Arithmetic(arith, numbers) => numbers.read(Number::FirstS, arith, env)?,
            Self::Huffman(bits, tables, _) => tables.first_s.read(bits, env)?,
        })
    }

    fn delta_s(&mut self, env: &mut Env<'_>) -> Result<Option<i64>> {
        match self {
            Self::Arithmetic(arith, numbers) => numbers.read(Number::DeltaS, arith, env),
            Self::Huffman(bits, tables, _) => tables.delta_s.read(bits, env),
        }
    }

    fn offset_t(&mut self, strip_bits: u32, env: &mut Env<'_>) -> Result<i64> {
        if strip_bits == 0 {
            return Ok(0);
        }
        match self {
            Self::Arithmetic(arith, numbers) => known(numbers.read(Number::OffsetT, arith, env)?),
            Self::Huffman(bits, ..) => bits.read(strip_bits),
        }
    }

    fn symbol(&mut self, env: &mut Env<'_>) -> Result<usize> {
        match self {
            Self::Arithmetic(arith, numbers) => numbers.symbol(arith, env),
            Self::Huffman(bits, _, Names::Fixed(count)) => size(bits.read(*count)?),
            Self::Huffman(bits, _, Names::Coded(codes)) => codes.read(bits),
        }
    }

    fn is_refined(&mut self, env: &mut Env<'_>) -> Result<bool> {
        match self {
            Self::Arithmetic(arith, numbers) => {
                Ok(known(numbers.read(Number::Refined, arith, env)?)? != 0)
            }
            Self::Huffman(bits, ..) => Ok(bits.bit()? == 1),
        }
    }

    /// 精修的數值，`index` 依序為寬、高、X、Y。
    fn refinement(&mut self, index: usize, env: &mut Env<'_>) -> Result<i64> {
        const NUMBERS: [Number; 4] = [
            Number::RefineWidth,
            Number::RefineHeight,
            Number::RefineX,
            Number::RefineY,
        ];
        known(match self {
            Self::Arithmetic(arith, numbers) => numbers.read(NUMBERS[index], arith, env)?,
            Self::Huffman(bits, tables, _) => tables.refine[index].read(bits, env)?,
        })
    }

    /// 解出精修後的點陣圖。霍夫曼編碼時，精修資料是另一段算術編碼。
    fn refine(
        &mut self,
        [width, height]: [i64; 2],
        reference: (&Bitmap, Offset),
        (template, stats): (&Refinement, &mut Stats),
        env: &mut Env<'_>,
    ) -> Result<Bitmap> {
        let mut out = Bitmap::new(size(width)?, size(height)?, Fill::White, env)?;
        match self {
            Self::Arithmetic(arith, _) => {
                generic::refine(
                    &mut out,
                    template,
                    Prediction::Off,
                    reference,
                    arith,
                    stats,
                    env,
                )?;
            }
            Self::Huffman(bits, tables, _) => {
                let length = size(known(tables.refine[4].read(bits, env)?)?)?;
                let mut arith = Arith::new(bits.take(length)?, Ending::Whole);
                generic::refine(
                    &mut out,
                    template,
                    Prediction::Off,
                    reference,
                    &mut arith,
                    stats,
                    env,
                )?;
            }
        }
        Ok(out)
    }
}

/// 文字區域的參數（表 9）。
struct Text<'a> {
    instances: usize,
    strip_bits: u32,
    symbols: &'a [Rc<Bitmap>],
    operator: Operator,
    is_transposed: bool,
    is_right: bool,
    is_bottom: bool,
    spacing: i64,
    template: Option<&'a Refinement>,
}

impl Text<'_> {
    /// §6.4.5。`out` 必須已填入預設像素。
    fn decode(
        &self,
        out: &mut Bitmap,
        coder: &mut Coder<'_, '_>,
        stats: &mut Stats,
        env: &mut Env<'_>,
    ) -> Result<()> {
        let strip = 1_i64 << self.strip_bits;
        let mut strip_t = -coder.delta_t(env)? * strip;
        let mut first_s = 0_i64;
        let mut count = 0;
        while count < self.instances {
            strip_t = strip_t.saturating_add(coder.delta_t(env)? * strip);
            first_s = first_s.saturating_add(coder.first_s(env)?);
            let mut s = first_s;
            loop {
                let t = strip_t.saturating_add(coder.offset_t(self.strip_bits, env)?);
                let symbol = self.symbols.get(coder.symbol(env)?);
                let symbol = symbol.ok_or(Error::Malformed)?;
                let refined = match self.template {
                    Some(template) if coder.is_refined(env)? => {
                        Some(refine_instance(symbol, coder, (template, stats), env)?)
                    }
                    _ => None,
                };
                let bitmap = refined.as_ref().unwrap_or(symbol);
                let [width, height] = [bitmap.width, bitmap.height].map(|n| int(n) - 1);
                let (length, is_before) = if self.is_transposed {
                    (height, self.is_bottom)
                } else {
                    (width, self.is_right)
                };
                if is_before {
                    s = s.saturating_add(length);
                }
                let [x, y] = if self.is_transposed { [t, s] } else { [s, t] };
                let left = if self.is_right {
                    x.saturating_sub(width)
                } else {
                    x
                };
                let top = if self.is_bottom {
                    y.saturating_sub(height)
                } else {
                    y
                };
                out.draw(bitmap, [left, top], self.operator, env)?;
                if !is_before {
                    s = s.saturating_add(length);
                }
                count += 1;
                // 條帶以 OOB 結束。
                let Some(delta) = coder.delta_s(env)? else {
                    break;
                };
                if count >= self.instances {
                    break;
                }
                s = s.saturating_add(delta).saturating_add(self.spacing);
            }
        }
        Ok(())
    }
}

/// §6.4.11：以精修資料修改符號。
fn refine_instance(
    symbol: &Bitmap,
    coder: &mut Coder<'_, '_>,
    template: (&Refinement, &mut Stats),
    env: &mut Env<'_>,
) -> Result<Bitmap> {
    let mut deltas = [0; 4];
    for (index, delta) in deltas.iter_mut().enumerate() {
        *delta = coder.refinement(index, env)?;
    }
    let [width, height, x, y] = deltas;
    coder.refine(
        [int(symbol.width) + width, int(symbol.height) + height],
        (symbol, [(width >> 1) + x, (height >> 1) + y]),
        template,
        env,
    )
}

/// 文字區域區段中，區域資訊之後的部分。`size` 為區域的寬與高。
pub(super) fn text_region(
    size: [usize; 2],
    data: &[u8],
    ending: Ending,
    symbols: &[Rc<Bitmap>],
    custom: &[Rc<Table>],
    env: &mut Env<'_>,
) -> Result<(Bitmap, Result<()>)> {
    let mut fields = Fields(data);
    let flags = fields.u16()?;
    let is_huffman = flags & 1 != 0;
    let choices = if is_huffman { fields.u16()? } else { 0 };
    let mut template = None;
    if flags & 2 != 0 {
        let (read, rest) = Refinement::read(u8::from(flags >> 15 != 0), fields.0)?;
        fields.0 = rest;
        template = Some(read);
    }
    let instances = fields.size()?;
    if symbols.len() > MAX_SYMBOLS {
        return Err(Error::Malformed);
    }
    let [_, low] = (flags >> 7 & 3).to_be_bytes();
    let spacing = i64::from(flags >> 10 & 31);
    let corner = flags >> 4 & 3;
    let [high, _] = flags.to_be_bytes();
    let fill = Fill::new(high, 2);
    let text = Text {
        instances,
        strip_bits: u32::from(flags >> 2 & 3),
        symbols,
        operator: Operator::new(low)?,
        is_transposed: flags & 0x40 != 0,
        is_right: corner >= 2,
        is_bottom: corner % 2 == 0,
        spacing: if spacing >= 16 { spacing - 32 } else { spacing },
        template: template.as_ref(),
    };
    let mut out = Bitmap::new(size[0], size[1], fill, env)?;
    let mut stats = Refinement::stats(env)?;
    let done = if is_huffman {
        let mut tables = Tables {
            custom: custom.iter(),
            env,
        };
        let tables = TextTables {
            first_s: tables.pick(choices & 3, &[6, 7, 0])?,
            delta_s: tables.pick(choices >> 2 & 3, &[8, 9, 10])?,
            delta_t: tables.pick(choices >> 4 & 3, &[11, 12, 13])?,
            refine: [
                tables.pick(choices >> 6 & 3, &[14, 15, 0])?,
                tables.pick(choices >> 8 & 3, &[14, 15, 0])?,
                tables.pick(choices >> 10 & 3, &[14, 15, 0])?,
                tables.pick(choices >> 12 & 3, &[14, 15, 0])?,
                tables.pick(choices >> 14 & 1, &[1])?,
            ],
        };
        let mut bits = Bits::new(fields.0);
        let names = Names::Coded(Box::new(symbol_codes(&mut bits, symbols.len(), env)?));
        let mut coder = Coder::Huffman(&mut bits, &tables, &names);
        text.decode(&mut out, &mut coder, &mut stats, env)
    } else {
        let mut arith = Arith::new(fields.0, ending);
        let mut numbers = Numbers::new(width_of(symbols.len()), env)?;
        let mut coder = Coder::Arithmetic(&mut arith, &mut numbers);
        text.decode(&mut out, &mut coder, &mut stats, env)
    };
    Ok((out, done))
}

/// §7.4.3.1.7：符號編號的霍夫曼表格。
fn symbol_codes(bits: &mut Bits<'_>, count: usize, env: &mut Env<'_>) -> Result<Codes> {
    let mut runs = [0; 35];
    for run in &mut runs {
        *run = u8::try_from(bits.read(4)?).map_err(|_| Error::Malformed)?;
    }
    let runs = Codes::new(&runs, env)?;
    let mut lengths = ManagedVec::new(env.pool);
    while lengths.len() < count {
        let (length, repeat) = match runs.read(bits)? {
            32 => (*lengths.last().ok_or(Error::Malformed)?, bits.read(2)? + 3),
            33 => (0, bits.read(3)? + 3),
            34 => (0, bits.read(7)? + 11),
            code => (u8::try_from(code).map_err(|_| Error::Malformed)?, 1),
        };
        for _ in 0..repeat {
            lengths.push(length)?;
        }
    }
    if lengths.len() > count {
        return Err(Error::Malformed);
    }
    bits.align();
    Codes::new(&lengths, env)
}

/// 符號字典的參數與狀態（表 13、15）。
struct Builder<'a> {
    /// 輸入的符號，接著是已解出的新符號。
    symbols: Symbols,
    /// 輸入與所有新符號的總數。
    total: usize,
    /// 只在算術編碼時使用。
    template: Option<&'a Template>,
    refinement: Option<&'a Refinement>,
    generic: Stats,
    refine: Stats,
}

/// 符號字典區段。`inputs` 是引用的各字典匯出的符號。
pub(super) fn dictionary(
    data: &[u8],
    ending: Ending,
    inputs: Symbols,
    custom: &[Rc<Table>],
    previous: Option<&Dictionary>,
    env: &mut Env<'_>,
) -> Result<Dictionary> {
    let mut fields = Fields(data);
    let flags = fields.u16()?;
    let is_huffman = flags & 1 != 0;
    let [_, number] = (flags >> 10 & 3).to_be_bytes();
    let mut template = None;
    if !is_huffman {
        let (read, rest) = Template::read(number, fields.0)?;
        fields.0 = rest;
        template = Some(read);
    }
    let mut refinement = None;
    if flags & 2 != 0 {
        let (read, rest) = Refinement::read(u8::from(flags & 0x1000 != 0), fields.0)?;
        fields.0 = rest;
        refinement = Some(read);
    }
    let exported = fields.size()?;
    let added = fields.size()?;
    let inputs_len = inputs.len();
    let total = inputs_len.checked_add(added).ok_or(Error::Malformed)?;
    if total > MAX_SYMBOLS {
        return Err(Error::Malformed);
    }
    let mut generic = match &template {
        Some(template) => template.stats(env)?,
        None => ManagedVec::new(env.pool),
    };
    let mut refine = match &refinement {
        Some(_) => Refinement::stats(env)?,
        None => ManagedVec::new(env.pool),
    };
    if flags & 0x100 != 0 {
        let retained = previous.and_then(|previous| previous.retained.as_ref());
        let retained = retained.ok_or(Error::Malformed)?;
        for (stats, kept) in [
            (&mut generic, &retained.generic),
            (&mut refine, &retained.refine),
        ] {
            if let Some(kept) = kept.as_ref().filter(|_| !stats.is_empty()) {
                if kept.len() != stats.len() {
                    return Err(Error::Malformed);
                }
                stats.copy_from_slice(kept);
            }
        }
    }
    let mut builder = Builder {
        symbols: inputs,
        total,
        template: template.as_ref(),
        refinement: refinement.as_ref(),
        generic,
        refine,
    };
    let kept = if is_huffman {
        builder.huffman(flags, fields.0, custom, env)?
    } else {
        builder.arithmetic(&mut Arith::new(fields.0, ending), env)?
    };
    if kept.iter().filter(|kept| **kept).count() != exported {
        return Err(Error::Malformed);
    }
    let mut symbols = ManagedVec::new(env.pool);
    for (symbol, _) in builder
        .symbols
        .iter()
        .zip(kept.iter())
        .filter(|(_, kept)| **kept)
    {
        symbols.push(Rc::clone(symbol))?;
    }
    let retained = (flags & 0x200 != 0)
        .then(|| {
            let some = |stats: &Stats| (!stats.is_empty()).then(|| copy(stats)).transpose();
            Ok(Retained {
                generic: some(&builder.generic)?,
                refine: some(&builder.refine)?,
            })
        })
        .transpose()?;
    Ok(Dictionary { symbols, retained })
}

impl Builder<'_> {
    fn arithmetic(&mut self, arith: &mut Arith<'_>, env: &mut Env<'_>) -> Result<ManagedVec<bool>> {
        let mut numbers = Numbers::new(width_of(self.total), env)?;
        let mut height = 0;
        while self.symbols.len() < self.total {
            height += known(numbers.read(Number::ClassHeight, arith, env)?)?;
            let mut width = 0;
            while let Some(delta) = numbers.read(Number::DeltaWidth, arith, env)? {
                if self.symbols.len() >= self.total {
                    return Err(Error::Malformed);
                }
                width += delta;
                let symbol = if self.refinement.is_some() {
                    let count = known(numbers.read(Number::Instances, arith, env)?)?;
                    let mut coder = Coder::Arithmetic(&mut *arith, &mut numbers);
                    self.aggregate([width, height], count, &mut coder, env)?
                } else {
                    let mut symbol = Bitmap::new(size(width)?, size(height)?, Fill::White, env)?;
                    let template = self.template.ok_or(Error::Malformed)?;
                    let stats = &mut self.generic;
                    generic::decode(
                        &mut symbol,
                        template,
                        Prediction::Off,
                        None,
                        arith,
                        stats,
                        env,
                    )?;
                    symbol
                };
                self.symbols.push(Rc::new(symbol))?;
            }
        }
        self.exports(env, |env| {
            known(numbers.read(Number::Export, arith, env)?)
        })
    }

    fn huffman(
        &mut self,
        flags: u16,
        data: &[u8],
        custom: &[Rc<Table>],
        env: &mut Env<'_>,
    ) -> Result<ManagedVec<bool>> {
        let mut tables = Tables {
            custom: custom.iter(),
            env: &mut *env,
        };
        let heights = tables.pick(flags >> 2 & 3, &[4, 5, 0])?;
        let widths = tables.pick(flags >> 4 & 3, &[2, 3, 0])?;
        let sizes = tables.pick(flags >> 6 & 1, &[1])?;
        let counts = tables.pick(flags >> 7 & 1, &[1])?;
        // 表 17 指定彙整時使用的表格。
        let offsets = tables.pick(0, &[15])?;
        let plain = tables.pick(0, &[1])?;
        let text = TextTables {
            first_s: tables.pick(0, &[6])?,
            delta_s: tables.pick(0, &[8])?,
            delta_t: tables.pick(0, &[11])?,
            refine: [
                Rc::clone(&offsets),
                Rc::clone(&offsets),
                Rc::clone(&offsets),
                offsets,
                Rc::clone(&plain),
            ],
        };
        let names = Names::Fixed(width_of(self.total).max(1));
        let mut bits = Bits::new(data);
        let mut height = 0;
        while self.symbols.len() < self.total {
            height += known(heights.read(&mut bits, env)?)?;
            let mut width = 0;
            let mut class = ManagedVec::new(env.pool);
            while let Some(delta) = widths.read(&mut bits, env)? {
                if self.symbols.len() + class.len() >= self.total {
                    return Err(Error::Malformed);
                }
                width += delta;
                if self.refinement.is_some() {
                    let count = known(counts.read(&mut bits, env)?)?;
                    let mut coder = Coder::Huffman(&mut bits, &text, &names);
                    let symbol = self.aggregate([width, height], count, &mut coder, env)?;
                    self.symbols.push(Rc::new(symbol))?;
                } else {
                    class.push(size(width)?)?;
                }
            }
            if self.refinement.is_none() {
                let length = size(known(sizes.read(&mut bits, env)?)?)?;
                self.collective(&class, size(height)?, length, &mut bits, env)?;
            }
        }
        self.exports(env, |env| known(plain.read(&mut bits, env)?))
    }

    /// §6.5.9：同一高度的符號合併為一張點陣圖。
    fn collective(
        &mut self,
        widths: &[usize],
        height: usize,
        length: usize,
        bits: &mut Bits<'_>,
        env: &mut Env<'_>,
    ) -> Result<()> {
        let width = widths
            .iter()
            .try_fold(0_usize, |sum, &width| sum.checked_add(width));
        let width = width.ok_or(Error::Malformed)?;
        let all = if length == 0 {
            let length = width
                .div_ceil(8)
                .checked_mul(height)
                .ok_or(Error::Malformed)?;
            Bitmap::from_rows(width, height, bits.take(length)?, env)?
        } else {
            let mut all = Bitmap::new(width, height, Fill::White, env)?;
            generic::decode_mmr(&mut all, bits.take(length)?, env)?;
            all
        };
        let mut left = 0;
        for &width in widths {
            let symbol = all.crop([int(left), 0], [width, height], env)?;
            self.symbols.push(Rc::new(symbol))?;
            left += width;
        }
        Ok(())
    }

    /// §6.5.8.2：由先前的符號精修或彙整。
    fn aggregate(
        &mut self,
        [width, height]: [i64; 2],
        count: i64,
        coder: &mut Coder<'_, '_>,
        env: &mut Env<'_>,
    ) -> Result<Bitmap> {
        let template = self.refinement.ok_or(Error::Malformed)?;
        if count == 1 {
            let symbol = self
                .symbols
                .get(coder.symbol(env)?)
                .ok_or(Error::Malformed)?;
            let offset = [coder.refinement(2, env)?, coder.refinement(3, env)?];
            return coder.refine(
                [width, height],
                (symbol, offset),
                (template, &mut self.refine),
                env,
            );
        }
        let text = Text {
            instances: size(count)?,
            strip_bits: 0,
            symbols: &self.symbols,
            operator: Operator::Or,
            is_transposed: false,
            is_right: false,
            is_bottom: false,
            spacing: 0,
            template: Some(template),
        };
        let mut out = Bitmap::new(size(width)?, size(height)?, Fill::White, env)?;
        text.decode(&mut out, coder, &mut self.refine, env)?;
        Ok(out)
    }

    /// §6.5.10：以交替的長度標示匯出的符號。
    fn exports(
        &self,
        env: &mut Env<'_>,
        mut read: impl FnMut(&mut Env<'_>) -> Result<i64>,
    ) -> Result<ManagedVec<bool>> {
        let mut kept = ManagedVec::new(env.pool);
        let mut is_kept = false;
        let mut empty = 0;
        while kept.len() < self.total {
            let length = size(read(env)?)?;
            empty = if length == 0 { empty + 1 } else { 0 };
            let end = kept.len().checked_add(length);
            let end = end.filter(|&end| end <= self.total && empty < 4);
            kept.resize(end.ok_or(Error::Malformed)?, is_kept)?;
            is_kept = !is_kept;
        }
        Ok(kept)
    }
}
