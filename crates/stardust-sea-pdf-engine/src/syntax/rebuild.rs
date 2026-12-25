//! 交叉引用損壞時，依物件標頭 `n g obj` 重建索引。
//!
//! 只在正常解析失敗後使用一次。加密的檔案一律拒絕，以 [`Error::Password`] 通知呼叫端。

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use super::is_pdf_whitespace;
use super::object::{Meter, ObjectRef, Parser, Value, boundary, cancelled, digits, field, push};
use super::xref::{Entry, MAX_ENTRIES};
use crate::{Error, Result};

/// 檢查取消旗標的間隔，單位為位元組。
const INTERVAL: usize = 1 << 16;
/// 編號與世代之間空白的位元組數上限。
const MAX_GAP: usize = 32;

/// 由檔案內容找到的物件。
#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) entries: HashMap<u32, Entry>,
    /// 物件標頭位移與其串流資料的終點，也就是 `endstream` 的位置。
    pub(super) ends: HashMap<usize, usize>,
    /// 物件串流的位移與編號，依檔案順序排列。
    pub(super) containers: Vec<(usize, u32)>,
    /// 可能的根物件，最可信的在最後。
    pub(super) roots: Vec<ObjectRef>,
}

/// 掃描整個檔案。串流的內容不列入，同編號的物件以最後一個為準。
pub(super) fn scan(data: &[u8], meter: &mut Meter<'_>) -> Result<Found> {
    let mut found = Found::default();
    let mut catalog = None;
    let mut current: Option<(usize, ObjectRef)> = None;
    let mut count = 0_usize;
    let mut checked = 0;
    let mut at = 0;
    // 之後已沒有 endstream 時不再尋找。
    let mut streams = true;
    while let Some(&byte) = data.get(at) {
        if at >= checked {
            cancelled(meter.cancel)?;
            checked = at + INTERVAL;
        }
        let rest = &data[at..];
        match byte {
            b'o' if word(rest, b"obj") => {
                if let Some((start, id)) = header(data, at) {
                    count += 1;
                    if count > MAX_ENTRIES {
                        return Err(Error::Limit);
                    }
                    found.entries.try_reserve(1).map_err(|_| Error::Limit)?;
                    let entry = Entry::Direct {
                        offset: start,
                        generation: id.generation,
                    };
                    found.entries.insert(id.number, entry);
                    current = Some((start, id));
                }
                at += 3;
            }
            b's' if streams && opens_stream(data, at) => {
                let Some(end) = find(data, at + 6, b"endstream", meter.cancel)? else {
                    streams = false;
                    continue;
                };
                if let Some((start, _)) = current.take() {
                    found.ends.try_reserve(1).map_err(|_| Error::Limit)?;
                    found.ends.insert(start, end);
                }
                at = end + 9;
            }
            b't' if word(rest, b"trailer") => {
                // 無法解析的 trailer 不提供根物件。
                if let Some(value) = parsed(Parser::new(data, at + 7, meter).value())? {
                    root(&value, &mut found.roots)?;
                }
                at += 7;
            }
            b'/' => {
                if encrypted(rest) {
                    return Err(Error::Password);
                }
                if let Some((start, id)) = current {
                    if word(rest, b"/ObjStm") {
                        push(&mut found.containers, (start, id.number))?;
                    } else if word(rest, b"/XRef") {
                        let object = Parser::new(data, start, meter).indirect();
                        if let Some((_, value, _)) = parsed(object)? {
                            root(&value, &mut found.roots)?;
                        }
                    } else if word(rest, b"/Catalog") {
                        catalog = Some(id);
                    }
                }
                at += 1;
            }
            _ => at += 1,
        }
    }
    if let Some(id) = catalog {
        found.roots.try_reserve(1).map_err(|_| Error::Limit)?;
        found.roots.insert(0, id);
    }
    Ok(found)
}

/// 語法錯誤視為沒有內容，取消與超限仍須回報。
fn parsed<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(code @ (Error::Cancelled | Error::Limit)) => Err(code),
        Err(_) => Ok(None),
    }
}

fn root(trailer: &Value, roots: &mut Vec<ObjectRef>) -> Result<()> {
    let Ok(dict) = trailer.dict() else {
        return Ok(());
    };
    if field(dict, b"Encrypt").is_some() {
        return Err(Error::Password);
    }
    match field(dict, b"Root") {
        Some(Value::Ref(id)) => push(roots, *id),
        _ => Ok(()),
    }
}

/// 以 `text` 開頭，且其後不是同一個字。
fn word(data: &[u8], text: &[u8]) -> bool {
    data.strip_prefix(text)
        .is_some_and(|rest| rest.first().is_none_or(|&byte| boundary(byte)))
}

/// 加密字典或引用加密字典的項目。trailer 損壞時只能由此得知檔案已加密。
fn encrypted(data: &[u8]) -> bool {
    [b"/Encrypt".as_slice(), b"/EncryptMetadata", b"/StmF"]
        .iter()
        .any(|name| word(data, name))
        || data.strip_prefix(b"/Filter").is_some_and(|rest| {
            let gap = rest.iter().take(MAX_GAP);
            let gap = gap.take_while(|&&byte| is_pdf_whitespace(byte)).count();
            word(&rest[gap..], b"/Standard")
        })
}

/// 由 `obj` 往前讀取世代與編號，回傳標頭的位移。
fn header(data: &[u8], keyword: usize) -> Option<(usize, ObjectRef)> {
    let number = |end: usize| {
        let before = data.get(..end)?;
        let spaces = before.iter().rev().take(MAX_GAP);
        let spaces = spaces.take_while(|&&byte| is_pdf_whitespace(byte)).count();
        let before = &before[..end - spaces];
        // 比 u32 能表示的位數多一位，過長的數字會在換算時拒絕。
        let length = before.iter().rev().take(11);
        let length = length.take_while(|byte| byte.is_ascii_digit()).count();
        let start = before.len() - length;
        (spaces > 0).then_some(())?;
        Some((start, digits(&before[start..]).ok()?))
    };
    let (middle, generation) = number(keyword)?;
    let (start, number) = number(middle)?;
    let id = ObjectRef {
        number: u32::try_from(number).ok().filter(|&number| number > 0)?,
        generation: u16::try_from(generation).ok()?,
    };
    Some((start, id))
}

fn opens_stream(data: &[u8], at: usize) -> bool {
    data[at..]
        .strip_prefix(b"stream")
        .is_some_and(|rest| matches!(rest.first(), Some(b'\r' | b'\n')))
        && at
            .checked_sub(1)
            .is_some_and(|before| boundary(data[before]))
}

pub(super) fn find(
    data: &[u8],
    start: usize,
    text: &[u8],
    cancel: &AtomicBool,
) -> Result<Option<usize>> {
    let mut at = start;
    while at < data.len() {
        cancelled(cancel)?;
        let end = data.len().min(at + INTERVAL + text.len() - 1);
        let mut windows = data[at..end].windows(text.len());
        if let Some(offset) = windows.position(|part| part == text) {
            return Ok(Some(at + offset));
        }
        at += INTERVAL;
    }
    Ok(None)
}
