//! ISO 32000-1 §7.4 的有界串流解碼。

use std::ops::Deref;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use flate2::{Decompress, FlushDecompress, Status};

use crate::buffers::{BufferPool, ManagedVec};
use crate::syntax::is_pdf_whitespace;
use crate::syntax::object::{Dict, ObjectRef, Value, cancelled, field, hex, push};
use crate::{Budget, Error, Result, ccitt, jbig2, lzw};

#[derive(Debug)]
pub(crate) enum Filter {
    Flate(Predictor),
    Lzw(Predictor, lzw::Growth),
    Hex,
    Ascii85,
    RunLength,
    Fax(ccitt::Params),
    Jbig2(Globals),
}

/// `JBIG2Globals`：多張圖片共用的區段。
#[derive(Debug)]
pub(crate) enum Globals {
    None,
    /// 尚未由物件載入處理讀取。
    Reference(ObjectRef),
    Loaded(ManagedVec<u8>),
}

/// 串流可以指名的加密方式。解密由物件載入處理，管線略過 `Crypt`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Crypt {
    /// 只接受不加密的 `Identity`。
    Identity,
    /// 已由加密字典處理。
    Named,
}

/// 第一個濾鏡是 `Crypt` 時，回傳指定的名稱，預設為 `Identity`。
pub(crate) fn crypt(
    dict: &Dict,
    mut resolve: impl FnMut(&Value) -> Result<Option<Rc<Value>>>,
) -> Result<Option<Vec<u8>>> {
    let mut first = |key: &[u8]| -> Result<Option<Value>> {
        let Some(value) = field(dict, key) else {
            return Ok(None);
        };
        let resolved = resolve(value)?;
        let value = match resolved.as_deref().unwrap_or(value) {
            Value::Array(items) => items.first(),
            value => Some(value),
        };
        let Some(value) = value else { return Ok(None) };
        let resolved = resolve(value)?;
        // 只需要名稱與小型字典。
        Ok(Some(resolved.as_deref().unwrap_or(value).clone()))
    };
    if !matches!(first(b"Filter")?, Some(Value::Name(name)) if name == b"Crypt") {
        return Ok(None);
    }
    let name = match first(b"DecodeParms")? {
        Some(Value::Dict(params)) => field(&params, b"Name")
            .map(|name| Ok(name.name()?.to_vec()))
            .transpose()?,
        _ => None,
    };
    Ok(Some(name.unwrap_or_else(|| b"Identity".to_vec())))
}

pub(crate) fn pipeline(
    dict: &Dict,
    allowed: Crypt,
    mut resolve: impl FnMut(&Value) -> Result<Option<Rc<Value>>>,
) -> Result<Vec<Filter>> {
    if field(dict, b"F").is_some() {
        return Err(Error::Unsupported);
    }
    let filter = field(dict, b"Filter");
    let params = field(dict, b"DecodeParms");
    let resolved_filter = filter.map(&mut resolve).transpose()?.flatten();
    let resolved_params = params.map(&mut resolve).transpose()?.flatten();
    let filter = resolved_filter.as_deref().or(filter);
    let params = resolved_params.as_deref().or(params);
    let (filters, params) = match (filter, params) {
        (None | Some(Value::Null), None | Some(Value::Null)) => {
            return Ok(Vec::new());
        }
        (Some(filter @ Value::Name(_)), None | Some(Value::Null)) => {
            (std::slice::from_ref(filter), &[][..])
        }
        (Some(filter @ Value::Name(_)), Some(params @ Value::Dict(_))) => {
            (std::slice::from_ref(filter), std::slice::from_ref(params))
        }
        (Some(Value::Array(filters)), None | Some(Value::Null)) => (filters.as_slice(), &[][..]),
        (Some(Value::Array(filters)), Some(Value::Array(params)))
            if filters.len() == params.len() =>
        {
            (filters.as_slice(), params.as_slice())
        }
        _ => return Err(Error::Malformed),
    };
    if filters.is_empty() {
        return Err(Error::Malformed);
    }
    if filters.len() > 16 {
        return Err(Error::Limit);
    }
    let mut pipeline = Vec::new();
    for (index, filter) in filters.iter().enumerate() {
        let name = resolve(filter)?;
        let name = name.as_deref().unwrap_or(filter).name()?;
        let params = params.get(index);
        let resolved = params.map(&mut resolve).transpose()?.flatten();
        let dict = match resolved.as_deref().or(params) {
            None | Some(Value::Null) => None,
            Some(params) => Some(params.dict()?),
        };
        let filter = match name {
            b"FlateDecode" => Filter::Flate(Predictor::read(dict, &mut resolve)?),
            b"LZWDecode" => {
                let growth = match dict.and_then(|dict| field(dict, b"EarlyChange")) {
                    None => 1,
                    Some(value) => resolve(value)?.as_deref().unwrap_or(value).unsigned()?,
                };
                let growth = match growth {
                    0 => lzw::Growth::Late,
                    1 => lzw::Growth::Early,
                    _ => return Err(Error::Malformed),
                };
                Filter::Lzw(Predictor::read(dict, &mut resolve)?, growth)
            }
            b"ASCIIHexDecode" => Filter::Hex,
            b"ASCII85Decode" => Filter::Ascii85,
            b"RunLengthDecode" => Filter::RunLength,
            b"CCITTFaxDecode" => Filter::Fax(fax(dict, &mut resolve)?),
            b"JBIG2Decode" => {
                Filter::Jbig2(match dict.and_then(|dict| field(dict, b"JBIG2Globals")) {
                    Some(Value::Ref(id)) => Globals::Reference(*id),
                    None | Some(Value::Null) => Globals::None,
                    Some(_) => return Err(Error::Malformed),
                })
            }
            b"Crypt" if index == 0 => {
                let name = dict.and_then(|dict| field(dict, b"Name"));
                let name = name.map(Value::name).transpose()?;
                if allowed == Crypt::Identity && name.is_some_and(|name| name != b"Identity") {
                    return Err(Error::Unsupported);
                }
                continue;
            }
            _ => return Err(Error::Unsupported),
        };
        push(&mut pipeline, filter)?;
    }
    Ok(pipeline)
}

fn fax(
    dict: Option<&Dict>,
    resolve: &mut impl FnMut(&Value) -> Result<Option<Rc<Value>>>,
) -> Result<ccitt::Params> {
    let mut params = ccitt::Params {
        k: 0,
        columns: 1728,
        rows: 0,
        byte_align: false,
        end_of_block: true,
        black_is_one: false,
    };
    for (key, value) in dict.into_iter().flatten() {
        let resolved = resolve(value)?;
        let value = resolved.as_deref().unwrap_or(value);
        let flag = || match value {
            Value::True => Ok(true),
            Value::False => Ok(false),
            _ => Err(Error::Malformed),
        };
        match key.as_slice() {
            b"K" => params.k = value.int()?,
            b"Columns" => params.columns = value.unsigned()?,
            b"Rows" => params.rows = value.unsigned()?,
            b"EncodedByteAlign" => params.byte_align = flag()?,
            b"EndOfBlock" => params.end_of_block = flag()?,
            b"BlackIs1" => params.black_is_one = flag()?,
            // 行尾碼一律接受，損壞的列一律拒絕。
            _ => {}
        }
    }
    Ok(params)
}

/// 解碼結果。未經濾鏡時借用來源，否則持有計入受管預算的緩衝區。
#[derive(Debug)]
pub(crate) enum Decoded<'a> {
    Borrowed(&'a [u8]),
    Owned(ManagedVec<u8>),
}

impl Decoded<'_> {
    /// 計入受管預算的位元組數；借用來源時為 0。
    pub(crate) fn charged(&self) -> usize {
        match self {
            Self::Borrowed(_) => 0,
            Self::Owned(bytes) => bytes.charged(),
        }
    }
}

impl Deref for Decoded<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Borrowed(bytes) => bytes,
            Self::Owned(bytes) => bytes,
        }
    }
}

pub(crate) fn decode<'a>(
    bytes: &'a [u8],
    pipeline: &[Filter],
    budget: &mut Budget,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Decoded<'a>> {
    decode_bounded(bytes, pipeline, budget, pool, cancel, None)
}

/// 尋找應補回 CR 的位置。以文字模式複製檔案會把資料中的 CR LF 改成 LF。
///
/// 只有補回後整段可以解壓縮，且檢查碼相符時才回傳。`work` 是剩餘的工作量。
pub(crate) fn lost_return(
    input: &[u8],
    pipeline: &[Filter],
    work: &mut usize,
    cancel: &AtomicBool,
) -> Result<Option<usize>> {
    /// 解壓縮失敗的位置之前，最多嘗試的換行數。
    const TRIES: usize = 64;
    /// 解碼器回報失敗時可能已多讀的位元組數。
    const AHEAD: usize = 16;
    if !matches!(pipeline.first(), Some(Filter::Flate(_))) {
        return Ok(None);
    }
    let Err(failed) = inflate([input, b"", b""], work, cancel)? else {
        return Ok(None);
    };
    let before = &input[..input.len().min(failed.saturating_add(AHEAD))];
    let ends = before.iter().enumerate().rev();
    for (at, _) in ends.filter(|(_, byte)| **byte == b'\n').take(TRIES) {
        let (head, tail) = input.split_at(at);
        if *work == 0 {
            break;
        }
        if let Ok(end) = inflate([head, b"\r", tail], work, cancel)? {
            // `end` 含補回的一個位元組，因此不小於一。
            if only_line_end(input.get(end - 1..).unwrap_or(b"?")).is_ok() {
                return Ok(Some(at));
            }
        }
    }
    Ok(None)
}

/// 試解壓縮並捨棄輸出。成功時為 `Ok(讀取量)`，資料無效或超過工作量時為 `Err(讀取量)`。
fn inflate(
    parts: [&[u8]; 3],
    work: &mut usize,
    cancel: &AtomicBool,
) -> Result<std::result::Result<usize, usize>> {
    let mut decoder = Decompress::new(true);
    let mut block = [0; 8192];
    let mut total = 0;
    for mut part in parts {
        while !part.is_empty() {
            cancelled(cancel)?;
            let chunk = &part[..part.len().min(block.len())];
            let (read, written) = (decoder.total_in(), decoder.total_out());
            let status = decoder.decompress(chunk, &mut block, FlushDecompress::None);
            let read = usize::try_from(decoder.total_in() - read).map_err(|_| Error::Limit)?;
            let written =
                usize::try_from(decoder.total_out() - written).map_err(|_| Error::Limit)?;
            total += read;
            *work = work.saturating_sub(read + written);
            match status {
                Ok(Status::StreamEnd) => return Ok(Ok(total)),
                Ok(_) if *work > 0 && read + written > 0 => part = &part[read..],
                _ => return Ok(Err(total)),
            }
        }
    }
    Ok(Err(total))
}

pub(crate) fn decode_bounded<'a>(
    bytes: &'a [u8],
    pipeline: &[Filter],
    budget: &mut Budget,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
    expected: Option<(usize, usize)>,
) -> Result<Decoded<'a>> {
    if pipeline.is_empty() {
        budget.charge(&mut 0, bytes.len(), cancel)?;
    }
    let mut bytes = Decoded::Borrowed(bytes);
    for (index, filter) in pipeline.iter().enumerate() {
        budget.charge_encoded(bytes.len(), cancel)?;
        let limit = if index + 1 == pipeline.len() {
            expected
                .map(|(bytes, rows)| bytes.checked_add(rows).ok_or(Error::Limit))
                .transpose()?
        } else {
            None
        };
        let mut out = Output {
            bytes: ManagedVec::new(pool),
            budget,
            cancel,
            limit,
            is_full: false,
        };
        match filter {
            Filter::Flate(predictor) => {
                let end = flate_prefix(&bytes, &mut out)?;
                only_line_end(&bytes[end..])?;
                predictor.restore(&mut out.bytes, cancel)?;
            }
            Filter::Lzw(predictor, growth) => {
                let end = lzw::decode(&bytes, *growth, cancel, |block| out.append(block))?;
                only_line_end(&bytes[end..])?;
                predictor.restore(&mut out.bytes, cancel)?;
            }
            Filter::Hex => ascii_hex(&bytes, &mut out)?,
            Filter::Ascii85 => ascii85(&bytes, &mut out)?,
            Filter::RunLength => run_length(&bytes, &mut out)?,
            Filter::Fax(params) => {
                let stride = params.columns.div_ceil(8);
                // 期望值另含每列一個預測器位元組，傳真資料沒有這項。
                let rows = expected
                    .filter(|_| index + 1 == pipeline.len())
                    .map(|(bytes, _)| bytes / stride.max(1));
                let buffers = [ManagedVec::new(pool), ManagedVec::new(pool)];
                ccitt::decode(&bytes, *params, rows, buffers, |row| out.append(row))?;
            }
            Filter::Jbig2(globals) => {
                let expected = expected.filter(|_| index + 1 == pipeline.len());
                if jbig2(&bytes, globals, expected, &mut out)? {
                    return Err(Error::Malformed);
                }
            }
        }
        // 前一階段的輸入在此釋放並歸還受管預算。
        bytes = Decoded::Owned(out.bytes);
    }
    if expected.is_some_and(|(len, _)| bytes.len() != len) {
        return Err(Error::Malformed);
    }
    Ok(bytes)
}

pub(crate) fn decode_inline<'a>(
    input: &'a [u8],
    filters: &[Filter],
    expected: usize,
    rows: usize,
    budget: &mut Budget,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<(Decoded<'a>, usize)> {
    match filters {
        [] => {
            let bytes = input.get(..expected).ok_or(Error::Malformed)?;
            budget.charge(&mut 0, expected, cancel)?;
            Ok((Decoded::Borrowed(bytes), expected))
        }
        [filter @ (Filter::Flate(predictor) | Filter::Lzw(predictor, _))] => {
            let limit = expected.checked_add(rows).ok_or(Error::Limit)?;
            let input = &input[..input.len().min(budget.limits.stream)];
            let mut out = Output {
                bytes: ManagedVec::new(pool),
                budget,
                cancel,
                limit: Some(limit),
                is_full: false,
            };
            let consumed = match filter {
                Filter::Lzw(_, growth) => {
                    lzw::decode(input, *growth, cancel, |block| out.append(block))?
                }
                _ => flate_prefix(input, &mut out)?,
            };
            out.budget.charge_encoded(consumed, cancel)?;
            predictor.restore(&mut out.bytes, cancel)?;
            Ok((Decoded::Owned(out.bytes), consumed))
        }
        _ => Err(Error::Unsupported),
    }
}

struct Output<'a> {
    bytes: ManagedVec<u8>,
    budget: &'a mut Budget,
    cancel: &'a AtomicBool,
    limit: Option<usize>,
    /// 內容比需要的多，已保留到 `limit` 為止。
    is_full: bool,
}

impl Output<'_> {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        if let Some(limit) = self.limit {
            let left = limit.saturating_sub(self.bytes.len());
            if bytes.len() > left {
                self.is_full = true;
                self.write(&bytes[..left])?;
                return Err(Error::Malformed);
            }
        }
        self.write(bytes)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let mut used = self.bytes.len();
        self.budget.charge(&mut used, bytes.len(), self.cancel)?;
        // 依實際產出倍增，不超過單串流上限；受管預算不足時改用剛好的容量。
        let preferred = self
            .bytes
            .capacity()
            .saturating_mul(2)
            .min(self.limit.unwrap_or(self.budget.limits.stream))
            .min(self.budget.limits.stream);
        self.bytes.grow_to(used, preferred)?;
        self.bytes.extend_from_slice(bytes)
    }
}

/// 解出一位元樣本，0 為黑色。回傳是否有資料遺漏。
///
/// `expected` 是需要的位元組數與列數，尺寸不同時裁切或以頁面的預設像素補齊。
fn jbig2(
    bytes: &[u8],
    globals: &Globals,
    expected: Option<(usize, usize)>,
    out: &mut Output<'_>,
) -> Result<bool> {
    let globals = match globals {
        Globals::Loaded(bytes) => Some(&**bytes),
        Globals::None | Globals::Reference(_) => None,
    };
    let rows = expected.map(|(_, rows)| rows);
    let pool = Rc::clone(out.bytes.pool());
    let (page, partial) = jbig2::decode(bytes, globals, rows, &pool, out.budget, out.cancel)?;
    let [stride, rows] = match expected {
        Some((bytes, rows)) => [bytes / rows.max(1), rows],
        None => page.shape(),
    };
    let mut row = ManagedVec::new(&pool);
    row.resize(stride, 0)?;
    for y in 0..rows {
        page.write_row(y, &mut row);
        out.append(&row)?;
    }
    Ok(partial)
}

/// 嚴格解碼失敗後，盡量取出能解讀的內容。
///
/// 第二項表示有資料遺漏。只缺檢查碼、結束標記，或結尾有多餘資料時內容仍完整。
/// 上限與嚴格解碼相同，重新解碼的用量另外計入。
pub(crate) fn salvage<'a>(
    bytes: &'a [u8],
    pipeline: &[Filter],
    budget: &mut Budget,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
    expected: Option<(usize, usize)>,
) -> Result<(Decoded<'a>, bool)> {
    let mut partial = false;
    let mut bytes = Decoded::Borrowed(bytes);
    for (index, filter) in pipeline.iter().enumerate() {
        budget.charge_encoded(bytes.len(), cancel)?;
        let expected = expected.filter(|_| index + 1 == pipeline.len());
        let limit = expected
            .map(|(bytes, rows)| bytes.checked_add(rows).ok_or(Error::Limit))
            .transpose()?;
        let mut out = Output {
            bytes: ManagedVec::new(pool),
            budget,
            cancel,
            limit,
            is_full: false,
        };
        let done = match filter {
            Filter::Flate(_) => raw_flate(&bytes, &mut out),
            Filter::Lzw(_, growth) => {
                lzw::decode(&bytes, *growth, cancel, |block| out.append(block)).map(drop)
            }
            Filter::Hex => {
                terminated(&bytes, b">", pool).and_then(|bytes| ascii_hex(&bytes, &mut out))
            }
            Filter::Ascii85 => {
                terminated(&bytes, b"~>", pool).and_then(|bytes| ascii85(&bytes, &mut out))
            }
            Filter::RunLength => {
                terminated(&bytes, &[128], pool).and_then(|bytes| run_length(&bytes, &mut out))
            }
            Filter::Fax(params) => {
                let stride = params.columns.div_ceil(8);
                let rows = expected.map(|(bytes, _)| bytes / stride.max(1));
                let buffers = [ManagedVec::new(pool), ManagedVec::new(pool)];
                ccitt::decode(&bytes, *params, rows, buffers, |row| out.append(row)).map(drop)
            }
            Filter::Jbig2(globals) => {
                partial |= jbig2(&bytes, globals, expected, &mut out)?;
                Ok(())
            }
        };
        match done {
            Err(Error::Malformed) => partial |= !out.is_full,
            done => done?,
        }
        if let Filter::Flate(predictor) | Filter::Lzw(predictor, _) = filter {
            partial |= predictor.trim(&mut out.bytes);
            predictor.restore(&mut out.bytes, cancel)?;
        }
        bytes = Decoded::Owned(out.bytes);
    }
    if let Some((len, _)) = expected {
        partial |= bytes.len() < len;
        match &mut bytes {
            Decoded::Borrowed(bytes) => *bytes = &bytes[..bytes.len().min(len)],
            Decoded::Owned(bytes) => bytes.truncate(len),
        }
    }
    Ok((bytes, partial))
}

/// 補上缺少的結束標記。
fn terminated<'a>(bytes: &'a [u8], end: &[u8], pool: &Rc<BufferPool>) -> Result<Decoded<'a>> {
    if end != [128] && bytes.windows(end.len()).any(|found| found == end) {
        return Ok(Decoded::Borrowed(bytes));
    }
    let mut copy = ManagedVec::new(pool);
    copy.reserve_total(bytes.len().checked_add(end.len()).ok_or(Error::Limit)?)?;
    copy.extend_from_slice(bytes)?;
    copy.extend_from_slice(end)?;
    Ok(Decoded::Owned(copy))
}

/// 解壓縮到最後一個區塊為止，不核對檢查碼。
fn raw_flate(input: &[u8], out: &mut Output<'_>) -> Result<()> {
    // 解碼器一次最多產出整個視窗。緩衝區較小時，資料無效前的內容會留在解碼器內。
    const WINDOW: usize = 1 << 15;
    let has_header = input.first().is_some_and(|byte| byte & 15 == 8);
    let input = &input[if has_header { input.len().min(2) } else { 0 }..];
    let mut decoder = Decompress::new(false);
    let mut block = ManagedVec::new(out.bytes.pool());
    block.resize(WINDOW, 0_u8)?;
    let mut offset = 0_usize;
    loop {
        cancelled(out.cancel)?;
        let end = offset.saturating_add(WINDOW).min(input.len());
        let before = decoder.total_out();
        let status = decoder.decompress(&input[offset..end], &mut block, FlushDecompress::None);
        let next = usize::try_from(decoder.total_in()).map_err(|_| Error::Limit)?;
        let written = usize::try_from(decoder.total_out() - before).map_err(|_| Error::Limit)?;
        out.append(block.get(..written).ok_or(Error::Malformed)?)?;
        match status {
            Ok(Status::StreamEnd) => return Ok(()),
            Ok(_) if next > offset || written > 0 => offset = next,
            _ => return Err(Error::Malformed),
        }
    }
}

fn flate_prefix(input: &[u8], out: &mut Output<'_>) -> Result<usize> {
    let mut decoder = Decompress::new(true);
    let mut block = [0; 8192];
    let mut offset: usize = 0;
    loop {
        cancelled(out.cancel)?;
        let end = offset.saturating_add(block.len()).min(input.len());
        let before = decoder.total_out();
        let status = decoder
            .decompress(&input[offset..end], &mut block, FlushDecompress::None)
            .map_err(|_| Error::Malformed)?;
        let next = usize::try_from(decoder.total_in()).map_err(|_| Error::Malformed)?;
        let written = usize::try_from(decoder.total_out() - before).map_err(|_| Error::Limit)?;
        out.append(block.get(..written).ok_or(Error::Malformed)?)?;
        if status == Status::StreamEnd {
            return Ok(next);
        }
        if next == offset && written == 0 {
            return Err(Error::Malformed);
        }
        offset = next;
    }
}

/// `Length` 可能把資料後的換行也算進去。
fn only_line_end(rest: &[u8]) -> Result<()> {
    match rest {
        b"" | b"\n" | b"\r" | b"\r\n" => Ok(()),
        _ => Err(Error::Malformed),
    }
}

fn only_whitespace(input: &[u8], out: &Output<'_>) -> Result<()> {
    for chunk in input.chunks(4096) {
        cancelled(out.cancel)?;
        if !chunk.iter().copied().all(is_pdf_whitespace) {
            return Err(Error::Malformed);
        }
    }
    Ok(())
}

fn ascii_hex(input: &[u8], out: &mut Output<'_>) -> Result<()> {
    let mut high = None;
    for (index, &byte) in input.iter().enumerate() {
        if index % 4096 == 0 {
            cancelled(out.cancel)?;
        }
        if is_pdf_whitespace(byte) {
            continue;
        }
        if byte == b'>' {
            if let Some(high) = high {
                out.append(&[high << 4])?;
            }
            return only_whitespace(&input[index + 1..], out);
        }
        let digit = hex(byte).ok_or(Error::Malformed)?;
        if let Some(high) = high.take() {
            out.append(&[(high << 4) | digit])?;
        } else {
            high = Some(digit);
        }
    }
    Err(Error::Malformed)
}

fn ascii85(input: &[u8], out: &mut Output<'_>) -> Result<()> {
    let mut number = 0_u64;
    let mut count = 0;
    for (index, &byte) in input.iter().enumerate() {
        if index % 4096 == 0 {
            cancelled(out.cancel)?;
        }
        match byte {
            byte if is_pdf_whitespace(byte) => {}
            b'z' if count == 0 => out.append(&[0; 4])?,
            b'!'..=b'u' => {
                number = number * 85 + u64::from(byte - b'!');
                count += 1;
                if count == 5 {
                    out.append(&ascii85_word(number)?)?;
                    (number, count) = (0, 0);
                }
            }
            b'~' if input.get(index + 1) == Some(&b'>') && count != 1 => {
                if count > 1 {
                    for _ in count..5 {
                        number = number * 85 + 84;
                    }
                    out.append(&ascii85_word(number)?[..count - 1])?;
                }
                return only_whitespace(&input[index + 2..], out);
            }
            _ => return Err(Error::Malformed),
        }
    }
    Err(Error::Malformed)
}

fn ascii85_word(number: u64) -> Result<[u8; 4]> {
    Ok(u32::try_from(number)
        .map_err(|_| Error::Malformed)?
        .to_be_bytes())
}

fn run_length(mut input: &[u8], out: &mut Output<'_>) -> Result<()> {
    while let Some((&control, rest)) = input.split_first() {
        match control {
            0..=127 => {
                let count = usize::from(control) + 1;
                let (literal, remaining) = rest.split_at_checked(count).ok_or(Error::Malformed)?;
                out.append(literal)?;
                input = remaining;
            }
            128 if rest.is_empty() => return cancelled(out.cancel),
            128 => return Err(Error::Malformed),
            _ => {
                let (&byte, remaining) = rest.split_first().ok_or(Error::Malformed)?;
                let repeat = [byte; 128];
                out.append(&repeat[..257 - usize::from(control)])?;
                input = remaining;
            }
        }
    }
    Err(Error::Malformed)
}

#[derive(Debug)]
pub(crate) struct Predictor {
    mode: usize,
    colors: usize,
    bits: usize,
    samples: usize,
    row: usize,
}

impl Predictor {
    fn read(
        dict: Option<&Dict>,
        resolve: &mut impl FnMut(&Value) -> Result<Option<Rc<Value>>>,
    ) -> Result<Self> {
        let mut get = |key, default| {
            let Some(value) = dict.and_then(|d| field(d, key)) else {
                return Ok(default);
            };
            resolve(value)?.as_deref().unwrap_or(value).unsigned()
        };
        let mode = get(b"Predictor".as_slice(), 1)?;
        let colors = get(b"Colors", 1)?;
        let bits = get(b"BitsPerComponent", 8)?;
        let columns = get(b"Columns", 1)?;
        if !matches!(mode, 1 | 2 | 10..=15)
            || colors == 0
            || columns == 0
            || !matches!(bits, 1 | 2 | 4 | 8 | 16)
        {
            return Err(Error::Malformed);
        }
        let samples = colors.checked_mul(columns).ok_or(Error::Malformed)?;
        let row = samples
            .checked_mul(bits)
            .ok_or(Error::Malformed)?
            .div_ceil(8);
        Ok(Self {
            mode,
            colors,
            bits,
            samples,
            row,
        })
    }

    /// 去除不完整的最後一列，並將無效的列型視為沒有預測。有無效的列型時回傳 `true`。
    fn trim(&self, bytes: &mut ManagedVec<u8>) -> bool {
        let stride = match self.mode {
            1 => return false,
            2 => self.row,
            _ => self.row.saturating_add(1),
        };
        bytes.truncate(bytes.len() / stride * stride);
        let mut damaged = false;
        if self.mode >= 10 {
            for kind in bytes.iter_mut().step_by(stride).filter(|kind| **kind > 4) {
                *kind = 0;
                damaged = true;
            }
        }
        damaged
    }

    fn restore(&self, bytes: &mut ManagedVec<u8>, cancel: &AtomicBool) -> Result<()> {
        match self.mode {
            1 => Ok(()),
            2 => self.tiff(bytes, cancel),
            _ => self.png(bytes, cancel),
        }
    }

    fn tiff(&self, bytes: &mut [u8], cancel: &AtomicBool) -> Result<()> {
        if bytes.len() % self.row != 0 {
            return Err(Error::Malformed);
        }
        let mask = (1_u16 << (self.bits - 1)) | ((1_u16 << (self.bits - 1)) - 1);
        for row in bytes.chunks_exact_mut(self.row) {
            cancelled(cancel)?;
            for index in self.colors..self.samples {
                if index % 4096 == 0 {
                    cancelled(cancel)?;
                }
                let value = self
                    .sample(row, index)
                    .wrapping_add(self.sample(row, index - self.colors))
                    & mask;
                self.set_sample(row, index, value, mask);
            }
        }
        Ok(())
    }

    fn sample(&self, row: &[u8], index: usize) -> u16 {
        let bit = index * self.bits;
        let start = bit / 8;
        if self.bits == 16 {
            u16::from_be_bytes([row[start], row[start + 1]])
        } else {
            let shift = 8 - bit % 8 - self.bits;
            (u16::from(row[start]) >> shift) & ((1 << self.bits) - 1)
        }
    }

    fn set_sample(&self, row: &mut [u8], index: usize, value: u16, mask: u16) {
        let bit = index * self.bits;
        let start = bit / 8;
        if self.bits == 16 {
            row[start..start + 2].copy_from_slice(&value.to_be_bytes());
        } else {
            let shift = 8 - bit % 8 - self.bits;
            let mask = (mask << shift).to_le_bytes()[0];
            row[start] = (row[start] & !mask) | (value << shift).to_le_bytes()[0];
        }
    }

    fn png(&self, bytes: &mut ManagedVec<u8>, cancel: &AtomicBool) -> Result<()> {
        let stride = self.row.checked_add(1).ok_or(Error::Limit)?;
        if bytes.len() % stride != 0 {
            return Err(Error::Malformed);
        }
        let pixel = self
            .colors
            .checked_mul(self.bits)
            .ok_or(Error::Limit)?
            .div_ceil(8);
        let rows = bytes.len() / stride;
        for row in 0..rows {
            cancelled(cancel)?;
            let input = row * stride;
            let output = row * self.row;
            let kind = bytes[input];
            if kind > 4 {
                return Err(Error::Malformed);
            }
            for offset in 0..self.row {
                if offset % 4096 == 0 {
                    cancelled(cancel)?;
                }
                let left = if offset >= pixel {
                    bytes[output + offset - pixel]
                } else {
                    0
                };
                let up = if row > 0 {
                    bytes[output - self.row + offset]
                } else {
                    0
                };
                let corner = if row > 0 && offset >= pixel {
                    bytes[output - self.row + offset - pixel]
                } else {
                    0
                };
                let prediction = match kind {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => left.midpoint(up),
                    _ => paeth(left, up, corner),
                };
                bytes[output + offset] = bytes[input + 1 + offset].wrapping_add(prediction);
            }
        }
        bytes.truncate(rows * self.row);
        Ok(())
    }
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let a = i16::from(left);
    let b = i16::from(up);
    let c = i16::from(corner);
    let pa = (b - c).abs();
    let pb = (a - c).abs();
    let pc = (a + b - 2 * c).abs();
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        corner
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;
    use crate::Limits;
    use crate::syntax::object::{Meter, Parser};

    fn dict_with(syntax: &[u8], bytes: &[u8], limits: Limits) -> Result<Vec<u8>> {
        let flag = AtomicBool::new(false);
        let mut meter = Meter::new(&flag, limits.ref_depth);
        let value = Parser::new(syntax, 0, &mut meter).value()?;
        let pipeline = pipeline(value.dict()?, Crypt::Identity, |_| Ok(None))?;
        let pool = BufferPool::new(limits.buffers);
        let decoded =
            decode(bytes, &pipeline, &mut Budget::new(limits), &pool, &flag).map(|d| d.to_vec());
        assert_released(&pool);
        decoded
    }

    fn assert_released(pool: &BufferPool) {
        assert_eq!(pool.usage().live, 0, "成功或失敗後都應歸還受管預算");
    }

    fn deflate(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).expect("可壓縮合成資料");
        encoder.finish().expect("可結束壓縮")
    }

    #[test]
    fn aligned_filter_pipeline_keeps_declared_order_and_counts_each_stage() {
        let syntax = b"<< /Filter [/ASCIIHexDecode /FlateDecode] /DecodeParms [null << /Predictor 2 /Columns 3 >>] >>";
        let compressed = deflate(&[10, 5, 250]);
        let mut hex = Vec::new();
        for byte in &compressed {
            write!(hex, "{byte:02x}").expect("可寫入合成資料");
        }
        hex.push(b'>');
        let limits = Limits {
            expanded: compressed.len() + 3,
            ..Limits::default()
        };
        assert_eq!(dict_with(syntax, &hex, limits), Ok(vec![10, 15, 9]));
        let short = Limits {
            expanded: limits.expanded - 1,
            ..limits
        };
        assert_eq!(dict_with(syntax, &hex, short), Err(Error::Limit));
        let misaligned = b"<< /Filter [/ASCIIHexDecode /FlateDecode] /DecodeParms [null] >>";
        assert_eq!(dict_with(misaligned, &hex, limits), Err(Error::Malformed));
    }

    #[test]
    fn ascii_hex_handles_whitespace_and_odd_nibble_and_requires_marker() {
        let syntax = b"<< /Filter /ASCIIHexDecode >>";
        let limits = Limits::default();
        assert_eq!(
            dict_with(syntax, b" 6\t1 f  >\r", limits),
            Ok(vec![b'a', 0xf0])
        );
        for invalid in [&b"6"[..], &b"G0>"[..], &b"61>x"[..]] {
            assert_eq!(dict_with(syntax, invalid, limits), Err(Error::Malformed));
        }
    }

    #[test]
    fn ascii85_handles_full_and_partial_groups_and_checks_overflow() {
        let syntax = b"<< /Filter /ASCII85Decode >>";
        let limits = Limits::default();
        assert_eq!(
            dict_with(syntax, b"z 87cURDZ~>\n", limits),
            Ok(b"\0\0\0\0Hello".to_vec())
        );
        for invalid in [&b"u~>"[..], &b"uuuuu~>"[..], &b"!z~>"[..], &b"z~"[..]] {
            assert_eq!(dict_with(syntax, invalid, limits), Err(Error::Malformed));
        }
    }

    #[test]
    fn run_length_verifies_end_marker_payload_and_repeat_limit() {
        let syntax = b"<< /Filter /RunLengthDecode >>";
        let mut expected = vec![b'R'; 128];
        expected.extend_from_slice(b"abcRR");
        assert_eq!(
            dict_with(
                syntax,
                &[129, b'R', 2, b'a', b'b', b'c', 255, b'R', 128],
                Limits::default()
            ),
            Ok(expected)
        );
        for invalid in [&[2, 1, 128][..], &[255][..], &[128, 128][..]] {
            assert_eq!(
                dict_with(syntax, invalid, Limits::default()),
                Err(Error::Malformed)
            );
        }
    }

    /// 內容為 `[0, 10, 1, 5, 2, 1]`，即兩個位元組一列、共三列的 PNG 預測資料。
    #[test]
    fn lzw_supports_predictors_and_both_growth_rules() {
        // 9 位元代碼依序為 256、六個位元組、257。
        let mut bits = 0_u128;
        for code in [256_u128, 0, 10, 1, 5, 2, 1, 257] {
            bits = (bits << 9) | code;
        }
        let encoded = &bits.to_be_bytes()[7..];
        let mut wrapped = encoded.to_vec();
        wrapped.push(b'\n');
        for early in ["", "/EarlyChange 0", "/EarlyChange 1"] {
            let syntax = format!(
                "<< /Filter /LZWDecode /DecodeParms << /Predictor 12 /Columns 1 {early} >> >>"
            );
            for input in [encoded, &wrapped] {
                let decoded = dict_with(syntax.as_bytes(), input, Limits::default());
                assert_eq!(decoded, Ok(vec![10, 5, 6]));
            }
        }
        let plain = b"<< /Filter /LZWDecode >>";
        assert_eq!(
            dict_with(plain, encoded, Limits::default()),
            Ok(vec![0, 10, 1, 5, 2, 1])
        );
        let invalid = b"<< /Filter /LZWDecode /DecodeParms << /EarlyChange 2 >> >>";
        assert_eq!(
            dict_with(invalid, encoded, Limits::default()),
            Err(Error::Malformed)
        );
        let short = Limits {
            stream: 5,
            ..Limits::default()
        };
        assert_eq!(dict_with(plain, encoded, short), Err(Error::Limit));
    }

    #[test]
    fn png_predictors_use_prior_reconstructed_bytes_and_reject_bad_rows() {
        let syntax = b"<< /Filter /FlateDecode /DecodeParms << /Predictor 15 /Columns 3 >> >>";
        let encoded = deflate(&[
            0, 10, 20, 30, 1, 8, 3, 4, 2, 2, 3, 4, 3, 5, 8, 5, 4, 1, 2, 3,
        ]);
        assert_eq!(
            dict_with(syntax, &encoded, Limits::default()),
            Ok(vec![
                10, 20, 30, 8, 11, 15, 10, 14, 19, 10, 20, 24, 11, 22, 27,
            ])
        );
        for invalid in [&[5, 0, 0, 0][..], &[0, 0][..]] {
            assert_eq!(
                dict_with(syntax, &deflate(invalid), Limits::default()),
                Err(Error::Malformed)
            );
        }
    }

    #[test]
    fn tiff_predictor_handles_packed_and_sixteen_bit_components() {
        let packed = b"<< /Filter /FlateDecode /DecodeParms << /Predictor 2 /BitsPerComponent 2 /Columns 4 >> >>";
        let rgb = b"<< /Filter /FlateDecode /DecodeParms << /Predictor 2 /BitsPerComponent 16 /Colors 2 /Columns 2 >> >>";
        assert_eq!(
            dict_with(packed, &deflate(&[0x55]), Limits::default()),
            Ok(vec![0x6c])
        );
        assert_eq!(
            dict_with(
                rgb,
                &deflate(&[255, 255, 1, 0, 0, 2, 255, 255]),
                Limits::default()
            ),
            Ok(vec![255, 255, 1, 0, 0, 1, 0, 255])
        );
        let bad_bits =
            b"<< /Filter /FlateDecode /DecodeParms << /Predictor 2 /BitsPerComponent 3 >> >>";
        assert_eq!(
            dict_with(bad_bits, &deflate(&[]), Limits::default()),
            Err(Error::Malformed)
        );
        let big_row = b"<< /Filter /FlateDecode /DecodeParms << /Predictor 2 /Colors 65536 /Columns 9223372036854775807 >> >>";
        assert_eq!(
            dict_with(big_row, &deflate(&[]), Limits::default()),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn flate_rejects_bad_checksum_and_trailing_bytes() {
        let syntax = b"<< /Filter /FlateDecode >>";
        let mut payload = deflate(b"q Q");
        // `Length` 多算了資料後的單一換行。
        for (tail, valid) in [
            (b"\n".as_slice(), true),
            (b"\r", true),
            (b"\r\n", true),
            (b"\0", false),
            (b" ", false),
            (b"\n\n", false),
            (b"\nq", false),
        ] {
            let bytes = [&payload, tail].concat();
            let expected = if valid {
                Ok(b"q Q".to_vec())
            } else {
                Err(Error::Malformed)
            };
            assert_eq!(dict_with(syntax, &bytes, Limits::default()), expected);
        }
        let last = payload.last_mut().expect("zlib 尾端含校驗值");
        *last ^= 1;
        assert_eq!(
            dict_with(syntax, &payload, Limits::default()),
            Err(Error::Malformed)
        );
    }
}
