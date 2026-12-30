//! `ToUnicode` 對照表。
//!
//! 只採用能解讀的項目，其餘略過。宣告的項目數常與內容不符，因此由運算子決定區段的終點。

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use crate::syntax::is_pdf_whitespace;
use crate::syntax::object::{Meter, ObjectRef, Parser, Value, boundary, field, hex, push};
use crate::syntax::resolver::Resolver;
use crate::{Error, Result, tolerate};

/// 一份對照表的項目數上限，重複指定也計算在內。
const MAX_ENTRIES: usize = 65_536;
const MAX_PARENTS: usize = 16;
/// 小括號字串的長度上限。超過時不是字碼。
const MAX_LITERAL: usize = 1024;

#[derive(Debug, Default)]
pub(super) struct Cmap {
    assignments: usize,
    /// 字碼的位元組數與數值對應的文字。
    pub(super) values: HashMap<(usize, u32), String>,
}

/// 讀取對照表，以及它引用的上層對照表。
pub(super) fn load(
    resolver: &mut Resolver<'_>,
    id: ObjectRef,
    active: &mut Vec<ObjectRef>,
) -> Result<Cmap> {
    let depth = active.len();
    let object = resolver.dereference(id)?;
    if depth >= MAX_PARENTS || active.contains(&object.id) {
        return Err(Error::Malformed);
    }
    push(active, object.id)?;
    let mut map = match field(object.value.dict()?, b"UseCMap") {
        Some(Value::Ref(parent)) => tolerate(load(resolver, *parent, active))?.unwrap_or_default(),
        _ => Cmap::default(),
    };
    active.truncate(depth);
    if let Some(data) = tolerate(resolver.decode(&object))? {
        let parsed = parse(&data, resolver.cancel_flag(), &mut map);
        parsed.map_err(|error| match error {
            Error::Limit => resolver.exceed("字型的文字對照超過 65,536 項"),
            error => error,
        })?;
    }
    Ok(map)
}

pub(super) enum Token<'a> {
    Bytes(Vec<u8>),
    /// 內容無效的字串，仍占一個位置，之後的項目才不會錯位。
    Invalid,
    Open,
    Close,
    Word(&'a [u8]),
    /// 不含斜線的名稱。
    Name(&'a [u8]),
    Other,
    End,
}

pub(super) fn token<'a>(parser: &mut Parser<'a, '_, '_>, cancel: &AtomicBool) -> Result<Token<'a>> {
    parser.skip()?;
    let rest = parser.rest();
    let (length, token) = match rest.first() {
        None => (0, Token::End),
        Some(b'<') => hex_string(rest),
        Some(b'(') => {
            let mut meter = Meter::new(cancel, 1);
            let text = &rest[..rest.len().min(MAX_LITERAL)];
            let mut inner = Parser::new(text, 0, &mut meter);
            match tolerate(inner.value())? {
                Some(Value::Bytes(bytes)) => (inner.pos, Token::Bytes(bytes)),
                _ => (1, Token::Other),
            }
        }
        Some(b'[') => (1, Token::Open),
        Some(b']') => (1, Token::Close),
        Some(b'/') => {
            parser.advance(1)?;
            let named = parser.rest().first().is_some_and(|&byte| !boundary(byte));
            if named {
                (0, Token::Name(parser.word()?))
            } else {
                (0, Token::Other)
            }
        }
        Some(&byte) if boundary(byte) => (1, Token::Other),
        Some(_) => (0, Token::Word(parser.word()?)),
    };
    parser.advance(length)?;
    Ok(token)
}

/// 十六進位字串的長度與內容。同一行沒有結尾時只略過開頭的括號。
fn hex_string<'a>(rest: &[u8]) -> (usize, Token<'a>) {
    let body = &rest[1..];
    let valid = |byte: &u8| byte.is_ascii_hexdigit() || is_pdf_whitespace(*byte);
    let stop = body.iter().position(|byte| !valid(byte));
    let Some(stop) = stop else {
        return (1, Token::Other);
    };
    if body[stop] == b'>' {
        let digits: Vec<_> = body[..stop].iter().filter_map(|&byte| hex(byte)).collect();
        let bytes = digits.chunks(2);
        let bytes = bytes.map(|pair| (pair[0] << 4) | pair.get(1).copied().unwrap_or(0));
        return (stop + 2, Token::Bytes(bytes.collect()));
    }
    let line = body[stop..]
        .iter()
        .position(|byte| matches!(byte, b'<' | b'>' | b'\r' | b'\n'));
    match line.map(|at| stop + at) {
        Some(end) if body[end] == b'>' => (end + 2, Token::Invalid),
        _ => (1, Token::Other),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Characters,
    Ranges,
}

fn parse(data: &[u8], cancel: &AtomicBool, map: &mut Cmap) -> Result<()> {
    let mut meter = Meter::new(cancel, 1);
    let mut parser = Parser::new(data, 0, &mut meter);
    let mut word: Option<&[u8]> = None;
    loop {
        let section = match word {
            Some(b"beginbfchar") => Section::Characters,
            Some(b"beginbfrange") => Section::Ranges,
            _ => {
                word = match token(&mut parser, cancel)? {
                    Token::Word(word) => Some(word),
                    Token::End => return Ok(()),
                    _ => None,
                };
                continue;
            }
        };
        word = entries(&mut parser, section, cancel, map)?;
    }
}

/// 讀取一個區段，回傳結束區段的運算子。
fn entries<'a>(
    parser: &mut Parser<'a, '_, '_>,
    section: Section,
    cancel: &AtomicBool,
    map: &mut Cmap,
) -> Result<Option<&'a [u8]>> {
    // 已讀到的字串，內容無效時為 `None`。
    let mut row: Vec<Option<Vec<u8>>> = Vec::new();
    loop {
        match token(parser, cancel)? {
            Token::Bytes(bytes) => row.push(Some(bytes)),
            Token::Invalid => row.push(None),
            Token::Open if section == Section::Ranges && row.len() == 2 => {
                let mut values = Vec::new();
                let end = loop {
                    let value = match token(parser, cancel)? {
                        Token::Bytes(bytes) => Some(bytes),
                        Token::Invalid => None,
                        Token::Close => break None,
                        Token::Word(word) if delimits(word) => break Some(word),
                        Token::End => break Some(b"".as_slice()),
                        _ => continue,
                    };
                    if values.len() < MAX_ENTRIES {
                        push(&mut values, value)?;
                    }
                };
                if let [Some(first), Some(last)] = row.as_slice() {
                    if let Some((length, codes)) = range(first, last) {
                        for (code, value) in codes.zip(&values) {
                            if let Some(value) = value {
                                map.put(length, code, value)?;
                            }
                        }
                    }
                }
                if end.is_some() {
                    return Ok(end);
                }
                row.clear();
            }
            Token::Word(word) if delimits(word) => return Ok(Some(word)),
            Token::End => return Ok(None),
            Token::Open | Token::Close | Token::Word(_) | Token::Name(_) | Token::Other => {
                row.clear();
            }
        }
        match (section, row.as_slice()) {
            (Section::Characters, [code, text]) => {
                if let (Some(code), Some(text)) = (code, text) {
                    if let Some(value) = number(code) {
                        map.put(code.len(), value, text)?;
                    }
                }
                row.clear();
            }
            (Section::Ranges, [first, last, text]) => {
                if let (Some(first), Some(last), Some(text)) = (first, last, text) {
                    map.put_range(first, last, text.clone())?;
                }
                row.clear();
            }
            _ => {}
        }
    }
}

/// 區段到此結束。結尾的名稱可能不完整，也可能漏寫而直接開始下一個區段。
pub(super) fn delimits(word: &[u8]) -> bool {
    word.starts_with(b"end") || word.starts_with(b"begin")
}

/// 1 至 4 個位元組的字碼。
pub(super) fn number(bytes: &[u8]) -> Option<u32> {
    (1..=4).contains(&bytes.len()).then(|| {
        bytes
            .iter()
            .fold(0, |code, &byte| (code << 8) | u32::from(byte))
    })
}

/// 字碼的長度與範圍。依規格只有最後一個位元組可以不同，因此超過兩個位元組的範圍無效。
fn range(first: &[u8], last: &[u8]) -> Option<(usize, std::ops::RangeInclusive<u32>)> {
    let (start, end) = (number(first)?, number(last)?);
    let valid = first.len() == last.len() && start <= end && end - start < 65_536;
    valid.then_some((first.len(), start..=end))
}

/// 目的文字為 UTF-16BE。
fn is_text(data: &[u8]) -> bool {
    !data.is_empty() && data.len() % 2 == 0 && data.len() <= 256
}

impl Cmap {
    fn put_range(&mut self, first: &[u8], last: &[u8], mut text: Vec<u8>) -> Result<()> {
        let Some((length, codes)) = range(first, last).filter(|_| is_text(&text)) else {
            return Ok(());
        };
        for code in codes {
            self.put(length, code, &text)?;
            let carried = text.iter_mut().rev().all(|byte| {
                *byte = byte.wrapping_add(1);
                *byte == 0
            });
            // 文字已到最大值，之後的字碼沒有對應。
            if carried {
                break;
            }
        }
        Ok(())
    }

    fn put(&mut self, length: usize, code: u32, data: &[u8]) -> Result<()> {
        if !is_text(data) {
            return Ok(());
        }
        if self.assignments >= MAX_ENTRIES {
            return Err(Error::Limit);
        }
        self.assignments += 1;
        let units = data.chunks_exact(2);
        let units = units.map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
        let text: std::result::Result<String, _> = char::decode_utf16(units).collect();
        if let Ok(text) = text {
            self.values.try_reserve(1).map_err(|_| Error::Limit)?;
            self.values.insert((length, code), text);
        } else {
            // 不成對的代理碼不是文字，視同沒有這一項對照，不影響其他字碼。
            self.values.remove(&(length, code));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Mapped = Vec<(u32, String)>;

    fn read(data: &[u8]) -> Result<Mapped> {
        let mut map = Cmap::default();
        parse(data, &AtomicBool::new(false), &mut map)?;
        let mut values: Vec<_> = map
            .values
            .into_iter()
            .map(|((_, code), text)| (code, text))
            .collect();
        values.sort();
        Ok(values)
    }

    #[test]
    fn unreadable_entries_do_not_affect_the_others() {
        let a = |code| (code, "A".to_owned());
        let cases: [(&[u8], Mapped); 12] = [
            (b"beginbfchar <41> <<< endbf garbage", vec![]),
            (b"1 beginbfchar <41> <0041> endbfchar", vec![a(0x41)]),
            // 宣告的項目數與實際不符。
            (b"9999999 beginbfchar <41> <0041> endbfchar", vec![a(0x41)]),
            (
                b"1 beginbfchar <41> <0041> <42> <0041> endbfchar",
                vec![a(0x41), a(0x42)],
            ),
            // 無效的項目不使後面錯位。
            (
                b"2 beginbfchar <41> <zz> <42> <0041> endbfchar",
                vec![a(0x42)],
            ),
            (
                b"beginbfchar <41> <<< endbf x 1 beginbfchar <42> <0041> endbfchar",
                vec![a(0x42)],
            ),
            (b"beginbfchar <41> <004 1> <42", vec![a(0x41)]),
            (
                b"2 beginbfrange <42> <41> <0041> <01> <02> [<0041> <0041>] endbfrange",
                vec![a(1), a(2)],
            ),
            (
                b"beginbfrange <00000000> <FFFFFFFF> <0041> <01> <01> <0041> endbfrange",
                vec![a(1)],
            ),
            (b"beginbfrange <01> <03> [<0041> <1> endbfrange", vec![a(1)]),
            (
                b"/Base usecmap [(x) beginbfchar <41> <0041> endbfchar",
                vec![a(0x41)],
            ),
            (
                b"beginbfchar (A) <0041> (((( <42> <0041>",
                vec![a(0x41), a(0x42)],
            ),
        ];
        for (data, expected) in cases {
            let name = String::from_utf8_lossy(data);
            assert_eq!(read(data), Ok(expected), "{name}");
        }
    }

    #[test]
    fn only_real_entries_count_towards_the_limit() {
        let full = b"beginbfrange <0000> <FFFF> <0000> endbfrange".as_slice();
        assert!(read(full).is_ok());
        let over = [full, b" beginbfchar <41> <0041> endbfchar"].concat();
        assert_eq!(read(&over), Err(Error::Limit));
    }
}
