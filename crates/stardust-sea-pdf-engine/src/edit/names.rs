//! 名稱的唯一化、名稱樹，以及比較兩個來源的資源是否相同。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;

use super::{Assembler, FANOUT, dictionary, link};
use crate::Result;
use crate::crypto::md5;
use crate::syntax::is_pdf_whitespace;
use crate::syntax::object::{Dict, Value, push};
use crate::syntax::resolver::{Presence, Resolver};
use crate::tolerate;
use crate::writer::{Found, Outcome, write_name, write_value};

/// 比較內容時的參照深度與數量。
const MAX_DEPTH: usize = 16;
const MAX_VALUES: usize = 1 << 16;

/// 已使用的名稱。
#[derive(Debug, Default)]
pub(super) struct Unique {
    used: HashSet<Vec<u8>>,
    /// 每個名稱下一個要嘗試的編號，避免大量同名時反覆從頭嘗試。
    next: HashMap<Vec<u8>, usize>,
}

impl Unique {
    /// 取得沒有使用過的名稱。已使用時加上 `-2`、`-3`，並回傳 `true`。
    pub(super) fn claim(&mut self, name: &[u8]) -> (Vec<u8>, bool) {
        self.claim_by(name, <[u8]>::to_vec)
    }

    /// 與 [`Self::claim`] 相同，以 `key` 的結果判斷是否同名。
    pub(super) fn claim_by(
        &mut self,
        name: &[u8],
        key: impl Fn(&[u8]) -> Vec<u8>,
    ) -> (Vec<u8>, bool) {
        let original = key(name);
        if self.used.insert(original.clone()) {
            return (name.to_vec(), false);
        }
        let next = self.next.entry(original).or_insert(2);
        loop {
            let candidate = suffixed(name, *next);
            *next += 1;
            if self.used.insert(key(&candidate)) {
                return (candidate, true);
            }
        }
    }
}

/// 在文字字串的結尾加上編號，依字串原本的編碼。
fn suffixed(name: &[u8], number: usize) -> Vec<u8> {
    let suffix = format!("-{number}");
    let unit = match name {
        [0xfe, 0xff, ..] => u16::to_be_bytes,
        [0xff, 0xfe, ..] => u16::to_le_bytes,
        _ => return [name, suffix.as_bytes()].concat(),
    };
    // 落單的位元組會使後面的編碼錯位。
    let mut output = name[..name.len() / 2 * 2].to_vec();
    output.extend(suffix.encode_utf16().flat_map(unit));
    output
}

/// `DA` 內的資源名稱依 `renames` 替換，其餘保持原樣。
pub(super) fn rename_resources(text: &[u8], renames: &HashMap<Vec<u8>, Vec<u8>>) -> Vec<u8> {
    let ends = |byte: u8| is_pdf_whitespace(byte) || b"()<>[]{}/%".contains(&byte);
    let mut output = Vec::new();
    let mut at = 0;
    // 字串內的斜線不是名稱。
    let mut depth = 0_usize;
    while let Some(&byte) = text.get(at) {
        let mut length = 1;
        match byte {
            b'\\' if depth > 0 => length = 2,
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'/' if depth == 0 => {
                let rest = &text[at + 1..];
                let end = rest.iter().position(|&byte| ends(byte));
                let raw = &rest[..end.unwrap_or(rest.len())];
                if let Some(name) = renames.get(&unescaped(raw)) {
                    // 寫入 `Vec` 不會失敗。
                    let _ = write_name(&mut output, name);
                    at += 1 + raw.len();
                    continue;
                }
                length += raw.len();
            }
            _ => {}
        }
        let end = text.len().min(at + length);
        output.extend_from_slice(&text[at..end]);
        at = end;
    }
    output
}

/// 還原名稱內的 `#xx`。
fn unescaped(name: &[u8]) -> Vec<u8> {
    let digit = |byte: Option<&u8>| char::from(*byte?).to_digit(16);
    let mut output = Vec::new();
    let mut at = 0;
    while let Some(&byte) = name.get(at) {
        let pair = digit(name.get(at + 1)).zip(digit(name.get(at + 2)));
        let value = pair.and_then(|(high, low)| u8::try_from(high * 16 + low).ok());
        if let Some(value) = value.filter(|_| byte == b'#') {
            output.push(value);
            at += 3;
        } else {
            output.push(byte);
            at += 1;
        }
    }
    output
}

/// `value` 與它參照的所有內容的雜湊值。過於複雜、循環或無法讀取時為 `None`。
pub(super) fn fingerprint(resolver: &mut Resolver<'_>, value: &Value) -> Result<Option<[u8; 16]>> {
    let mut text = Vec::new();
    let mut left = MAX_VALUES;
    let read = describe(resolver, value, 0, &mut left, &mut text);
    Ok(tolerate(read)?
        .filter(|&is_complete| is_complete)
        .map(|_| md5(&[&text])))
}

fn describe(
    resolver: &mut Resolver<'_>,
    value: &Value,
    depth: usize,
    left: &mut usize,
    out: &mut Vec<u8>,
) -> Result<bool> {
    let (true, Some(rest)) = (depth <= MAX_DEPTH, left.checked_sub(1)) else {
        return Ok(false);
    };
    *left = rest;
    match value {
        Value::Ref(id) if resolver.presence(*id) != Presence::Listed => push(out, b'n')?,
        Value::Ref(id) => {
            let object = resolver.dereference(*id)?;
            if !object.has_stream() {
                return describe(resolver, &object.value, depth + 1, left, out);
            }
            let mut dict = object.value.dict()?.clone();
            dict.remove(b"Length".as_slice());
            let data = resolver.data(&object)?;
            out.extend(md5(&[&data]));
            drop(data);
            return entries(resolver, &dict, depth, left, out);
        }
        Value::Array(items) => {
            push(out, b'[')?;
            for item in items {
                if !describe(resolver, item, depth, left, out)? {
                    return Ok(false);
                }
            }
            push(out, b']')?;
        }
        Value::Dict(dict) => return entries(resolver, dict, depth, left, out),
        value => {
            // 寫入 `Vec` 不會失敗。
            let _ = write_value(out, value, &mut Found::default());
            push(out, b' ')?;
        }
    }
    Ok(true)
}

fn entries(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    depth: usize,
    left: &mut usize,
    out: &mut Vec<u8>,
) -> Result<bool> {
    push(out, b'<')?;
    for (key, value) in sorted(dict) {
        let _ = write_name(out, key);
        push(out, b' ')?;
        if !describe(resolver, value, depth, left, out)? {
            return Ok(false);
        }
    }
    push(out, b'>')?;
    Ok(true)
}

/// 依鍵排序，使編號與名稱的順序固定。
pub(super) fn sorted(dict: &Dict) -> Vec<(&Vec<u8>, &Value)> {
    let mut entries: Vec<_> = dict.iter().collect();
    entries.sort_unstable_by_key(|(key, _)| *key);
    entries
}

impl<W: Write> Assembler<W> {
    /// 寫出名稱樹，回傳最上層的編號。`entries` 不可是空的。
    pub(super) fn name_tree(&mut self, entries: BTreeMap<Vec<u8>, Value>) -> Outcome<u32> {
        let entries: Vec<_> = entries.into_iter().collect();
        let limits = |first: &[u8], last: &[u8]| {
            Value::Array(vec![
                Value::Bytes(first.to_vec()),
                Value::Bytes(last.to_vec()),
            ])
        };
        // 每一層的節點：編號與名稱的範圍。
        let mut level = Vec::new();
        for part in entries.chunks(FANOUT) {
            let (Some((first, _)), Some((last, _))) = (part.first(), part.last()) else {
                continue;
            };
            let pairs = part
                .iter()
                .flat_map(|(key, value)| [Value::Bytes(key.clone()), value.clone()]);
            let names = Value::Array(pairs.collect());
            let node = if entries.len() <= FANOUT {
                // 最上層沒有 `Limits`。
                dictionary([(b"Names", names)])
            } else {
                dictionary([(b"Names", names), (b"Limits", limits(first, last))])
            };
            level.push((self.write(&node)?, first, last));
        }
        while level.len() > 1 {
            let is_top = level.len() <= FANOUT;
            let mut above = Vec::new();
            for part in level.chunks(FANOUT) {
                let (Some((_, first, _)), Some((_, _, last))) = (part.first(), part.last()) else {
                    continue;
                };
                let kids = part.iter().map(|(number, ..)| link(*number)).collect();
                let kids = Value::Array(kids);
                let node = if is_top {
                    dictionary([(b"Kids", kids)])
                } else {
                    dictionary([(b"Kids", kids), (b"Limits", limits(first, last))])
                };
                above.push((self.write(&node)?, *first, *last));
            }
            level = above;
        }
        Ok(level.first().map_or(0, |(number, ..)| *number))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_names_get_numbers_in_their_encoding() {
        let mut names = Unique::default();
        assert_eq!(names.claim(b"a"), (b"a".to_vec(), false));
        assert_eq!(names.claim(b"a"), (b"a-2".to_vec(), true));
        assert_eq!(names.claim(b"a-2"), (b"a-2-2".to_vec(), true));
        assert_eq!(names.claim(b"a"), (b"a-3".to_vec(), true));
        let wide = b"\xfe\xff\x4e\x2d";
        assert_eq!(names.claim(wide).0, wide);
        assert_eq!(names.claim(wide).0, b"\xfe\xff\x4e\x2d\0-\x002");
        let little = b"\xff\xfe\x2d\x4e!";
        assert_eq!(names.claim(little).0, little);
        assert_eq!(names.claim(little).0, b"\xff\xfe\x2d\x4e-\x002\0");
    }

    #[test]
    fn default_appearances_use_the_new_font_names() {
        let renames = HashMap::from([(b"He v".to_vec(), b"He v-2".to_vec())]);
        for (text, expected) in [
            ("/He#20v 12 Tf 0 g", "/He#20v-2 12 Tf 0 g"),
            ("0 g/He#20v 0 Tf", "0 g/He#20v-2 0 Tf"),
            ("/Other 12 Tf", "/Other 12 Tf"),
            (r"(/He#20v \) /He#20v) Tj", r"(/He#20v \) /He#20v) Tj"),
            (r"(\", r"(\"),
            ("/", "/"),
        ] {
            let found = rename_resources(text.as_bytes(), &renames);
            assert_eq!(String::from_utf8_lossy(&found), expected);
        }
    }
}
