//! PDF 直接物件與間接物件的位元組語法。

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::is_pdf_whitespace;
use super::number::{Decimal, Number};
use crate::buffers::{BufferPool, Lease};
use crate::{Error, Result};

pub(crate) const MAX_TOKENS: usize = 1_000_000;
const MAX_SYNTAX_BYTES: usize = 128 << 20;
const MAX_STRING_BYTES: usize = 8 << 20;

/// 間接物件的編號與世代。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectRef {
    pub number: u32,
    pub generation: u16,
}

pub(crate) type Dict = HashMap<Vec<u8>, Value>;

#[derive(Debug, Clone)]
pub(crate) enum Value {
    Null,
    True,
    False,
    Int(i64),
    Real(Number),
    /// 位數較多、無法由 binary64 還原來源的實數。
    Long(Rc<Long>),
    Name(Vec<u8>),
    Bytes(Vec<u8>),
    Array(Vec<Value>),
    Dict(Rc<Dict>),
    Ref(ObjectRef),
}

/// 較長的實數及其原始十進位值。記憶體計入文件池，最後一份參照釋放時歸還。
#[derive(Debug)]
pub(crate) struct Long {
    value: f64,
    exact: Decimal,
    _lease: Lease,
}

impl Long {
    /// 配置前先預留，含 `Rc` 的兩個計數。
    fn new(value: f64, exact: Decimal, pool: &Rc<BufferPool>) -> Result<Rc<Self>> {
        let lease = Lease::reserve(pool, size_of::<Self>() + 2 * size_of::<usize>())?;
        Ok(Rc::new(Self {
            value,
            exact,
            _lease: lease,
        }))
    }
}

impl Value {
    pub(crate) fn dict(&self) -> Result<&Dict> {
        match self {
            Self::Dict(dict) => Ok(dict),
            _ => Err(Error::Malformed),
        }
    }

    pub(crate) fn reference(&self) -> Result<ObjectRef> {
        match self {
            Self::Ref(id) => Ok(*id),
            _ => Err(Error::Malformed),
        }
    }

    pub(crate) fn int(&self) -> Result<i64> {
        match self {
            Self::Int(n) => Ok(*n),
            _ => Err(Error::Malformed),
        }
    }

    pub(crate) fn unsigned(&self) -> Result<usize> {
        usize::try_from(self.int()?).map_err(|_| Error::Malformed)
    }

    pub(crate) fn name(&self) -> Result<&[u8]> {
        match self {
            Self::Name(name) => Ok(name),
            _ => Err(Error::Malformed),
        }
    }

    pub(crate) fn bytes(&self) -> Result<&[u8]> {
        match self {
            Self::Bytes(bytes) => Ok(bytes),
            _ => Err(Error::Malformed),
        }
    }

    pub(crate) fn array(&self) -> Result<&[Self]> {
        match self {
            Self::Array(items) => Ok(items),
            _ => Err(Error::Malformed),
        }
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "PDF 幾何依規格使用 f64"
    )]
    pub(crate) fn number(&self) -> Result<f64> {
        match self {
            Self::Real(n) => Ok(n.value()),
            Self::Long(long) => Ok(long.value),
            Self::Int(n) => Ok(*n as f64),
            _ => Err(Error::Malformed),
        }
    }

    /// 原始十進位值。字串過長時沒有來源。
    pub(crate) fn decimal(&self) -> Option<Decimal> {
        match self {
            Self::Real(n) => n.decimal(),
            Self::Long(long) => Some(long.exact),
            Self::Int(n) => Some(Decimal {
                coefficient: i128::from(*n),
                scale: 0,
            }),
            _ => None,
        }
    }

    /// 兩個值的內容完全相同。
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) | (Self::True, Self::True) | (Self::False, Self::False) => {
                true
            }
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Name(a), Self::Name(b)) | (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::Ref(a), Self::Ref(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same(b))
            }
            (Self::Dict(a), Self::Dict(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(key, a)| b.get(key).is_some_and(|b| a.same(b)))
            }
            (Self::Real(_) | Self::Long(_), Self::Real(_) | Self::Long(_)) => {
                match (self.number(), other.number()) {
                    (Ok(a), Ok(b)) => a.to_bits() == b.to_bits(),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// 固定大小的數值，供數量較多的度量表使用。位數較多時只保留 binary64。
    pub(crate) fn compact(&self) -> Result<Number> {
        match self {
            Self::Real(n) => Ok(*n),
            _ => self
                .number()
                .map(|value| Number::new(value, self.decimal())),
        }
    }
}

pub(crate) fn required<'a>(dict: &'a Dict, key: &[u8]) -> Result<&'a Value> {
    dict.get(key).ok_or(Error::Malformed)
}

pub(crate) fn field<'a>(dict: &'a Dict, key: &[u8]) -> Option<&'a Value> {
    dict.get(key).filter(|value| !matches!(value, Value::Null))
}

pub(crate) fn push<T>(items: &mut Vec<T>, item: T) -> Result<()> {
    items.try_reserve(1).map_err(|_| Error::Limit)?;
    items.push(item);
    Ok(())
}

pub(crate) fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Meter<'a> {
    pub(crate) cancel: &'a AtomicBool,
    bytes: usize,
    tokens: usize,
    depth: usize,
    /// 同一個字典有重複的項目而且值不同時，採用最後一個，而不是視為損壞。
    pub(crate) takes_last: bool,
    /// 長實數來源計入的文件池。沒有時不保留來源。
    pool: Option<Rc<BufferPool>>,
}

impl<'a> Meter<'a> {
    pub(crate) fn new(cancel: &'a AtomicBool, depth: usize) -> Self {
        Self {
            cancel,
            bytes: 0,
            tokens: 0,
            depth: depth.min(64),
            takes_last: false,
            pool: None,
        }
    }

    /// 保留長實數的原始十進位值，記憶體計入 `pool`。
    pub(crate) fn retaining(mut self, pool: &Rc<BufferPool>) -> Self {
        self.pool = Some(Rc::clone(pool));
        self
    }

    /// 重新計算用量。
    pub(crate) fn renew(&mut self) {
        self.resume([0, 0]);
    }

    /// 已讀取的位元組與語法單位。
    pub(crate) fn usage(&self) -> [usize; 2] {
        [self.bytes, self.tokens]
    }

    /// 改回先前的用量。
    pub(crate) fn resume(&mut self, [bytes, tokens]: [usize; 2]) {
        self.bytes = bytes;
        self.tokens = tokens;
    }

    /// 占上限的比例較高者，以語法單位表示。
    pub(crate) fn spent(&self) -> usize {
        self.tokens
            .max(self.bytes / (MAX_SYNTAX_BYTES / MAX_TOKENS))
    }

    fn consume(&mut self, count: usize) -> Result<()> {
        let old = self.bytes;
        self.bytes = old.checked_add(count).ok_or(Error::Limit)?;
        if self.bytes > MAX_SYNTAX_BYTES {
            return Err(Error::Limit);
        }
        if old / 4096 != self.bytes / 4096 {
            cancelled(self.cancel)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Parser<'a, 'm, 'c> {
    data: &'a [u8],
    pub(crate) pos: usize,
    scanned: usize,
    meter: &'m mut Meter<'c>,
    references: bool,
    /// 盡量還原無效的數字、名稱與十六進位字串。
    lenient: bool,
}

impl<'a, 'm, 'c> Parser<'a, 'm, 'c> {
    pub(crate) fn new(data: &'a [u8], pos: usize, meter: &'m mut Meter<'c>) -> Self {
        Self {
            data,
            pos,
            scanned: pos,
            meter,
            references: true,
            lenient: false,
        }
    }

    /// 用於內容串流：沒有間接參照，且盡量還原無效的運算元。
    pub(crate) fn lenient(mut self) -> Self {
        self.references = false;
        self.lenient = true;
        self
    }

    pub(crate) fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// 尚未讀取的內容。
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.data.get(self.pos..).unwrap_or_default()
    }

    fn take(&mut self) -> Result<u8> {
        let byte = self.peek().ok_or(Error::Malformed)?;
        self.advance(1)?;
        Ok(byte)
    }

    pub(crate) fn advance(&mut self, count: usize) -> Result<()> {
        let end = self
            .pos
            .checked_add(count)
            .filter(|&end| end <= self.data.len())
            .ok_or(Error::Malformed)?;
        if end > self.scanned {
            self.meter.consume(end - self.scanned)?;
            self.scanned = end;
        }
        self.pos = end;
        Ok(())
    }

    pub(crate) fn skip(&mut self) -> Result<()> {
        while let Some(byte) = self.peek() {
            if is_pdf_whitespace(byte) {
                self.take()?;
            } else if byte == b'%' {
                while self.peek().is_some_and(|b| !matches!(b, b'\r' | b'\n')) {
                    self.take()?;
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn finish(&mut self) -> Result<()> {
        self.skip()?;
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }

    fn at_keyword(&self, keyword: &[u8]) -> bool {
        self.data.get(self.pos..).is_some_and(|rest| {
            rest.strip_prefix(keyword)
                .is_some_and(|after| after.first().is_none_or(|b| boundary(*b)))
        })
    }

    pub(crate) fn keyword(&mut self, keyword: &[u8]) -> Result<bool> {
        self.skip()?;
        if !self.at_keyword(keyword) {
            return Ok(false);
        }
        self.advance(keyword.len())?;
        Ok(true)
    }

    pub(crate) fn expect(&mut self, keyword: &[u8]) -> Result<()> {
        if self.keyword(keyword)? {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }

    pub(crate) fn word(&mut self) -> Result<&'a [u8]> {
        self.skip()?;
        let start = self.pos;
        while self.peek().is_some_and(|b| !boundary(b)) {
            self.take()?;
        }
        if self.pos == start {
            return Err(Error::Malformed);
        }
        Ok(&self.data[start..self.pos])
    }

    pub(crate) fn unsigned(&mut self) -> Result<usize> {
        digits(self.word()?)
    }

    pub(crate) fn indirect(&mut self) -> Result<(ObjectRef, Value, Option<usize>)> {
        // 允許標頭前單一換行，再核對物件編號與世代。
        match self.peek() {
            Some(b'\r') => {
                self.take()?;
                self.optional_lf()?;
            }
            Some(b'\n') => {
                self.take()?;
            }
            _ => {}
        }
        if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return Err(Error::Malformed);
        }
        let id = reference(self.unsigned()?, self.unsigned()?)?;
        self.expect(b"obj")?;
        let value = self.value()?;
        if self.keyword(b"stream")? {
            value.dict()?;
            // stream 後應為 LF 或 CRLF。只有 CR 時也視為換行。
            match self.take()? {
                b'\n' => {}
                b'\r' => self.optional_lf()?,
                _ => return Err(Error::Malformed),
            }
            Ok((id, value, Some(self.pos)))
        } else {
            self.expect(b"endobj")?;
            Ok((id, value, None))
        }
    }

    pub(crate) fn value(&mut self) -> Result<Value> {
        self.nested(0)
    }

    fn nested(&mut self, depth: usize) -> Result<Value> {
        if depth > self.meter.depth || self.meter.tokens >= MAX_TOKENS {
            return Err(Error::Limit);
        }
        self.meter.tokens += 1;
        self.skip()?;
        match self.peek() {
            Some(b'/') => self.name().map(Value::Name),
            Some(b'(') => self.literal().map(Value::Bytes),
            Some(b'<') if self.data.get(self.pos + 1) == Some(&b'<') => self.dictionary(depth),
            Some(b'<') => self.hex_string().map(Value::Bytes),
            Some(b'[') => self.array(depth),
            Some(b't') if self.keyword(b"true")? => Ok(Value::True),
            Some(b'f') if self.keyword(b"false")? => Ok(Value::False),
            Some(b'n') if self.keyword(b"null")? => Ok(Value::Null),
            Some(b'+' | b'-' | b'.' | b'0'..=b'9') => self.numeric(),
            _ => Err(Error::Malformed),
        }
    }

    fn numeric(&mut self) -> Result<Value> {
        let word = self.word()?;
        let text = std::str::from_utf8(word).map_err(|_| Error::Malformed)?;
        let body = text.strip_prefix(['+', '-']).unwrap_or(text);
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return self.salvaged(text);
        }
        if body.contains('.') {
            let value = text.parse::<f64>().ok().filter(|n| n.is_finite());
            let Some(value) = value else {
                return self.salvaged(text);
            };
            let exact = Decimal::parse(word);
            let number = Number::new(value, exact);
            return Ok(match exact {
                // 沒有文件池或額度不足時不保留來源。值仍正確，
                // 需要原始十進位的流程會因缺少來源而明確拒絕。
                Some(exact) if !number.is_complete() => self
                    .meter
                    .pool
                    .as_ref()
                    .and_then(|pool| Long::new(value, exact, pool).ok())
                    .map_or(Value::Real(number), Value::Long),
                _ => Value::Real(number),
            });
        }
        let Ok(integer) = text.parse::<i64>() else {
            return self.salvaged(text);
        };
        if self.references && word.iter().all(u8::is_ascii_digit) {
            let end = self.pos;
            self.skip()?;
            if self.peek().is_some_and(|b| b.is_ascii_digit()) {
                let generation = self.word()?;
                if generation.iter().all(u8::is_ascii_digit) && self.keyword(b"R")? {
                    return Ok(Value::Ref(reference(digits(word)?, digits(generation)?)?));
                }
            }
            self.pos = end;
        }
        Ok(Value::Int(integer))
    }

    /// 寬鬆模式下取開頭有意義的部分：`1.2.3` 為 1.2，`--5` 為 -5，沒有數字為 0。
    fn salvaged(&self, text: &str) -> Result<Value> {
        if !self.lenient {
            return Err(Error::Malformed);
        }
        let body = text.trim_start_matches(['+', '-']);
        let mut seen = false;
        let end = body
            .find(|ch: char| {
                !(ch.is_ascii_digit() || (ch == '.' && !std::mem::replace(&mut seen, true)))
            })
            .unwrap_or(body.len());
        let value = body[..end].parse::<f64>().unwrap_or(0.);
        if !value.is_finite() {
            return Err(Error::Malformed);
        }
        let value = if text.starts_with('-') { -value } else { value };
        Ok(Value::Real(Number::new(value, None)))
    }

    fn name(&mut self) -> Result<Vec<u8>> {
        self.take()?;
        let mut out = Vec::new();
        while self.peek().is_some_and(|b| !boundary(b)) {
            let byte = match self.take()? {
                b'#' if self.lenient && !self.at_hex_pair() => b'#',
                b'#' => {
                    (hex(self.take()?).ok_or(Error::Malformed)? << 4)
                        | hex(self.take()?).ok_or(Error::Malformed)?
                }
                b => b,
            };
            if byte == 0 {
                return Err(Error::Malformed);
            }
            string_byte(&mut out, byte)?;
        }
        Ok(out)
    }

    fn at_hex_pair(&self) -> bool {
        let pair = self.data.get(self.pos..).unwrap_or_default();
        pair.len() >= 2 && pair[..2].iter().all(u8::is_ascii_hexdigit)
    }

    fn literal(&mut self) -> Result<Vec<u8>> {
        self.take()?;
        let mut out = Vec::new();
        let mut depth = 1_usize;
        // 找不到結尾的字串是格式錯誤，因此讀到結尾才判斷是否過長。
        let mut is_long = false;
        loop {
            let byte = match self.take()? {
                b'\\' => match self.escaped()? {
                    Some(byte) => byte,
                    None => continue,
                },
                b'(' => {
                    depth += 1;
                    b'('
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return if is_long { Err(Error::Limit) } else { Ok(out) };
                    }
                    b')'
                }
                b'\r' => {
                    self.optional_lf()?;
                    b'\n'
                }
                byte => byte,
            };
            is_long |= out.len() >= MAX_STRING_BYTES;
            if !is_long {
                push(&mut out, byte)?;
            }
        }
    }

    fn optional_lf(&mut self) -> Result<()> {
        if self.peek() == Some(b'\n') {
            self.take()?;
        }
        Ok(())
    }

    fn escaped(&mut self) -> Result<Option<u8>> {
        let byte = match self.take()? {
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'b' => 8,
            b'f' => 12,
            b'\r' => {
                self.optional_lf()?;
                return Ok(None);
            }
            b'\n' => return Ok(None),
            first @ b'0'..=b'7' => {
                let mut byte = first - b'0';
                for _ in 0..2 {
                    if !matches!(self.peek(), Some(b'0'..=b'7')) {
                        break;
                    }
                    byte = (byte << 3) | (self.take()? - b'0');
                }
                byte
            }
            byte => byte,
        };
        Ok(Some(byte))
    }

    fn hex_string(&mut self) -> Result<Vec<u8>> {
        self.take()?;
        let mut out = Vec::new();
        let mut high = None;
        loop {
            let byte = self.take()?;
            if byte == b'>' {
                if let Some(high) = high {
                    string_byte(&mut out, high << 4)?;
                }
                return Ok(out);
            }
            if is_pdf_whitespace(byte) {
                continue;
            }
            let digit = match hex(byte) {
                None if self.lenient => continue,
                digit => digit.ok_or(Error::Malformed)?,
            };
            if let Some(high) = high.take() {
                string_byte(&mut out, (high << 4) | digit)?;
            } else {
                high = Some(digit);
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value> {
        self.take()?;
        let mut items = Vec::new();
        loop {
            self.skip()?;
            if self.peek() == Some(b']') {
                self.take()?;
                return Ok(Value::Array(items));
            }
            push(&mut items, self.nested(depth + 1)?)?;
        }
    }

    fn dictionary(&mut self, depth: usize) -> Result<Value> {
        self.take()?;
        self.take()?;
        let mut dict = Dict::new();
        loop {
            self.skip()?;
            if self.peek() == Some(b'>') {
                self.take()?;
                if self.take()? != b'>' {
                    return Err(Error::Malformed);
                }
                return Ok(Value::Dict(Rc::new(dict)));
            }
            if self.peek() != Some(b'/') {
                return Err(Error::Malformed);
            }
            let key = self.name()?;
            let value = self.nested(depth + 1)?;
            dict.try_reserve(1).map_err(|_| Error::Limit)?;
            match dict.entry(key) {
                Entry::Vacant(slot) => {
                    slot.insert(value);
                }
                // 有些產生器會重複寫出同一個項目。值不同時無從判斷以何者為準。
                Entry::Occupied(slot) if slot.get().same(&value) => {}
                Entry::Occupied(mut slot) if self.meter.takes_last => {
                    slot.insert(value);
                }
                Entry::Occupied(_) => return Err(Error::Malformed),
            }
        }
    }
}

pub(crate) fn stream_bytes<'a>(
    data: &'a [u8],
    start: usize,
    length: usize,
    meter: &mut Meter<'_>,
) -> Result<&'a [u8]> {
    let end = start.checked_add(length).ok_or(Error::Malformed)?;
    let bytes = data.get(start..end).ok_or(Error::Malformed)?;
    // Length 已包含結尾換行的產生器也可直接接 endstream。
    let tail = data.get(end..).ok_or(Error::Malformed)?;
    let eol = [b"\r\n".as_slice(), b"\n", b"\r"]
        .into_iter()
        .find(|marker| tail.starts_with(marker))
        .map_or(0, <[u8]>::len);
    let mut parser = Parser::new(data, end + eol, meter);
    if !parser.at_keyword(b"endstream") {
        return Err(Error::Malformed);
    }
    parser.expect(b"endstream")?;
    parser.expect(b"endobj")?;
    Ok(bytes)
}

pub(crate) fn digits(text: &[u8]) -> Result<usize> {
    if text.is_empty() || !text.iter().all(u8::is_ascii_digit) {
        return Err(Error::Malformed);
    }
    text.iter()
        .try_fold(0_usize, |n, b| {
            n.checked_mul(10)?.checked_add(usize::from(b - b'0'))
        })
        .ok_or(Error::Malformed)
}

fn reference(number: usize, generation: usize) -> Result<ObjectRef> {
    let number = u32::try_from(number).map_err(|_| Error::Malformed)?;
    if number == 0 {
        return Err(Error::Malformed);
    }
    Ok(ObjectRef {
        number,
        generation: u16::try_from(generation).map_err(|_| Error::Malformed)?,
    })
}

pub(crate) fn boundary(byte: u8) -> bool {
    is_pdf_whitespace(byte) || b"()<>[]{}/%".contains(&byte)
}

pub(crate) fn hex(byte: u8) -> Option<u8> {
    u8::try_from(char::from(byte).to_digit(16)?).ok()
}

fn string_byte(out: &mut Vec<u8>, byte: u8) -> Result<()> {
    if out.len() >= MAX_STRING_BYTES {
        return Err(Error::Limit);
    }
    push(out, byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_lookahead_counts_each_scanned_byte_once() {
        let input = b"[12 % comment\n 4 5 R 20 30.5]";
        let cancel = AtomicBool::new(false);
        let mut meter = Meter::new(&cancel, 64);
        let mut parser = Parser::new(input, 0, &mut meter);
        let value = parser.value().expect("有效數字陣列");
        let values = value.array().expect("數字與參照");
        assert!(matches!(
            values,
            [
                Value::Int(12),
                Value::Ref(_),
                Value::Int(20),
                Value::Real(_)
            ]
        ));
        parser.finish().expect("已讀到陣列結尾");
        assert_eq!(meter.bytes, input.len());
    }

    #[test]
    fn direct_values_preserve_name_and_byte_string_syntax() {
        let flag = AtomicBool::new(false);
        let mut meter = Meter::new(&flag, 64);
        let mut parser = Parser::new(b"[% comment\r\n /Na#6de (a(b)\\r\\053\\\r\nc\r\nd\\)\\777) <61 2> true false null +36 -.5 9 1 R]", 0, &mut meter);
        let result = parser.value().expect("應解析直接陣列");
        let [name, literal, hex, yes, no, null, int, real, reference] =
            result.array().expect("應取得陣列")
        else {
            panic!("合成陣列應有九項");
        };
        assert_eq!(name.name(), Ok(b"Name".as_slice()));
        assert_eq!(literal.bytes(), Ok(b"a(b)\r+c\nd)\xff".as_slice()));
        assert_eq!(hex.bytes(), Ok(b"a ".as_slice()));
        assert!(matches!(yes, Value::True));
        assert!(matches!(no, Value::False));
        assert!(matches!(null, Value::Null));
        assert_eq!(int.int(), Ok(36));
        assert_eq!(real.number(), Ok(-0.5));
        assert_eq!(
            reference.reference(),
            Ok(ObjectRef {
                number: 9,
                generation: 1
            })
        );
        assert!(parser.finish().is_ok());
    }

    #[test]
    fn invalid_tokens_and_nested_values_fail_without_recovery_scan() {
        let flag = AtomicBool::new(false);
        for syntax in [
            b"/A#x9".as_slice(),
            b"(x\\",
            b"<1g>",
            b"<< /A 0 /A 1 >>",
            b"9223372036854775808",
            b"1e3",
            b"1..2",
            b"1 65536 R",
            b"0 0 R",
        ] {
            let mut meter = Meter::new(&flag, 64);
            assert!(matches!(
                Parser::new(syntax, 0, &mut meter).value(),
                Err(Error::Malformed)
            ));
        }
        let mut meter = Meter::new(&flag, 2);
        assert!(matches!(
            Parser::new(b"[[[0]]]", 0, &mut meter).value(),
            Err(Error::Limit)
        ));
    }

    #[test]
    fn only_complete_strings_can_be_too_long() {
        let cancel = AtomicBool::new(false);
        let mut text = vec![b'x'; MAX_STRING_BYTES + 2];
        text[0] = b'(';
        for (last, expected) in [(b'x', Error::Malformed), (b')', Error::Limit)] {
            text.push(last);
            let mut meter = Meter::new(&cancel, 1);
            let value = Parser::new(&text, 0, &mut meter).value();
            assert_eq!(value.err(), Some(expected));
        }
    }

    #[test]
    fn long_decimals_are_charged_until_the_last_reference() {
        let cancel = AtomicBool::new(false);
        let each = size_of::<super::Long>() + 2 * size_of::<usize>();
        let pool = BufferPool::new(2 * each);
        let mut meter = Meter::new(&cancel, 8).retaining(&pool);
        let parse = |text: &[u8], meter: &mut Meter<'_>| {
            Parser::new(text, 0, meter).value().expect("實數陣列")
        };
        // 短實數不需要額外配置。
        drop(parse(b"[.5 1.25 3]", &mut meter));
        assert_eq!(pool.usage().peak, 0);

        let value = parse(
            b"[.12345678901234567 .5 .22345678901234567 .32345678901234567]",
            &mut meter,
        );
        assert_eq!(pool.usage().live, 2 * each);
        let items = value.array().expect("陣列");
        // 額度用完後仍有正確的 binary64 值，但沒有原始十進位來源。
        let kept = items.iter().map(|item| item.decimal().is_some());
        assert!(kept.eq([true, true, true, false]));
        assert_eq!(items[3].number(), Ok(0.323_456_789_012_345_67));

        let super::Value::Long(first) = &items[0] else {
            panic!("保留來源的長實數")
        };
        let shared = std::rc::Rc::clone(first);
        drop(value);
        assert_eq!(pool.usage().live, each);
        drop(shared);
        assert_eq!(pool.usage().live, 0);

        // 沒有文件池的剖析用途不保留來源。
        let mut plain = Meter::new(&cancel, 8);
        let value = parse(b"[.12345678901234567]", &mut plain);
        assert_eq!(value.array().expect("陣列")[0].decimal(), None);
    }
}
