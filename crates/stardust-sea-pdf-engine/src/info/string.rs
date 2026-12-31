//! 文字字串與日期。

use crate::{Error, Result};

/// `PDFDocEncoding` 的 0x18 至 0x1F。
const ACCENTS: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
/// `PDFDocEncoding` 的 0x80 至 0x9E。
const SPECIAL: [char; 31] = [
    '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚', '™',
    'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž',
];

fn documented(byte: u8) -> char {
    let pick = |table: &[char], first: u8| table.get(usize::from(byte - first)).copied();
    let found = match byte {
        0x18..=0x1f => pick(&ACCENTS, 0x18),
        0x80..=0x9e => pick(&SPECIAL, 0x80),
        0xa0 => Some('€'),
        0x7f | 0x9f | 0xad => None,
        _ => Some(char::from(byte)),
    };
    found.unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// 解讀文字字串，最多 `limit` 個字元。第二個值表示已截斷。無效的部分改為 U+FFFD。
pub(crate) fn text(bytes: &[u8], limit: usize) -> (String, bool) {
    if let Some(units) = bytes.strip_prefix(b"\xfe\xff") {
        return utf16(units, u16::from_be_bytes, limit);
    }
    if let Some(units) = bytes.strip_prefix(b"\xff\xfe") {
        return utf16(units, u16::from_le_bytes, limit);
    }
    if let Some(text) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        // 一個字元最多四個位元組，不必轉換後面的內容。
        let most = limit.saturating_add(1).saturating_mul(4);
        let head = &text[..text.len().min(most)];
        return cut(String::from_utf8_lossy(head).chars(), limit);
    }
    cut(bytes.iter().map(|&byte| documented(byte)), limit)
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16, limit: usize) -> (String, bool) {
    // 落單的位元組無法組成字元。
    let units = bytes.chunks_exact(2).map(|pair| unit([pair[0], pair[1]]));
    let mut is_language = false;
    let chars = char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .filter(move |&ch| {
            // 兩個 ESC 之間是語言代碼。
            let is_mark = ch == '\u{1b}';
            is_language ^= is_mark;
            !is_mark && !is_language
        });
    cut(chars, limit)
}

fn cut(mut chars: impl Iterator<Item = char>, limit: usize) -> (String, bool) {
    let text = chars.by_ref().take(limit).collect();
    (text, chars.next().is_some())
}

/// 檔案記錄的日期。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Date {
    /// 檔案中的原字串。
    pub raw: String,
    /// 字串不符合格式時為 `None`。
    pub parsed: Option<DateTime>,
}

/// 日期與時間。檔案沒有寫出的部分為 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DateTime {
    /// 西元年。
    pub year: u16,
    /// 1 至 12。
    pub month: Option<u8>,
    /// 1 至 31。
    pub day: Option<u8>,
    /// 0 至 23。
    pub hour: Option<u8>,
    /// 0 至 59。
    pub minute: Option<u8>,
    /// 0 至 59。
    pub second: Option<u8>,
    /// 與世界協調時間相差的分鐘數，東方為正。
    pub offset: Option<i16>,
}

impl Date {
    /// 解析 PDF 的 `D:20261230120000+08'00'`，或 XMP 的 `2026-12-30T12:00:00+08:00`。
    #[doc(hidden)]
    #[must_use]
    pub fn new(raw: String) -> Self {
        let text = raw.trim();
        let parsed = match text.strip_prefix("D:") {
            Some(text) => parse(text, ["", "", "", "", ""]),
            None => {
                parse(text, ["", "", "", "", ""]).or_else(|| parse(text, ["-", "-", "T", ":", ":"]))
            }
        };
        Self { raw, parsed }
    }
}

/// `separators` 依序是月、日、時、分、秒之前的符號。
fn parse(text: &str, separators: [&str; 5]) -> Option<DateTime> {
    let mut rest = text.as_bytes();
    let year = u16::from(digits(&mut rest)?) * 100 + u16::from(digits(&mut rest)?);
    let mut parts = [None; 5];
    for (part, separator) in parts.iter_mut().zip(separators) {
        let Some(mut next) = rest.strip_prefix(separator.as_bytes()) else {
            break;
        };
        if separator.is_empty() && !next.first().is_some_and(u8::is_ascii_digit) {
            break;
        }
        *part = Some(digits(&mut next)?);
        rest = next;
    }
    let [month, day, hour, minute, second] = parts;
    // XMP 的秒可以有小數。
    if second.is_some() && !separators[4].is_empty() {
        if let Some(next) = rest.strip_prefix(b".") {
            let count = next.iter().take_while(|byte| byte.is_ascii_digit()).count();
            rest = &next[count..];
        }
    }
    let within = |value: Option<u8>, low: u8, high: u8| {
        value.is_none_or(|value| (low..=high).contains(&value))
    };
    let days = match month {
        Some(4 | 6 | 9 | 11) => 30,
        Some(2) if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        Some(2) => 28,
        _ => 31,
    };
    let valid = within(month, 1, 12)
        && within(day, 1, days)
        && within(hour, 0, 23)
        && within(minute, 0, 59)
        && within(second, 0, 59);
    let offset = offset(rest).ok()?;
    // 沒有時間就不會有時區，其餘內容是另一種格式。
    let valid = valid && (offset.is_none() || hour.is_some());
    valid.then_some(DateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        offset,
    })
}

/// 時區。沒有時為 `None`。
fn offset(text: &[u8]) -> Result<Option<i16>> {
    let Some((&sign, mut rest)) = text.split_first() else {
        return Ok(None);
    };
    if sign == b'Z' && matches!(rest, b"" | b"'") {
        return Ok(Some(0));
    }
    let hour = digits(&mut rest).ok_or(Error::Malformed)?;
    let mut minute = 0;
    if let Some(next) = rest.strip_prefix(b"'").or(rest.strip_prefix(b":")) {
        rest = next;
    }
    if !rest.is_empty() {
        minute = digits(&mut rest).ok_or(Error::Malformed)?;
    }
    if !matches!(rest, b"" | b"'") || hour > 23 || minute > 59 {
        return Err(Error::Malformed);
    }
    let total = i16::from(hour) * 60 + i16::from(minute);
    match sign {
        b'+' => Ok(Some(total)),
        b'-' => Ok(Some(-total)),
        b'Z' if total == 0 => Ok(Some(0)),
        _ => Err(Error::Malformed),
    }
}

/// 讀取兩位數字。
fn digits(rest: &mut &[u8]) -> Option<u8> {
    let (pair, next) = rest.split_at_checked(2)?;
    if !pair.iter().all(u8::is_ascii_digit) {
        return None;
    }
    *rest = next;
    Some((pair[0] - b'0') * 10 + pair[1] - b'0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_accept_every_encoding() {
        let read = |bytes: &[u8]| text(bytes, 99).0;
        assert_eq!(read(b"A\x18\x80\x93\xa0\xe9\x7f"), "A˘•ﬁ€é\u{fffd}");
        assert_eq!(
            read(b"\xfe\xff\x4e\x2d\xd8\x42\xdf\xb7\xd8\x42\x00"),
            "中𠮷\u{fffd}"
        );
        assert_eq!(read(b"\xff\xfe\x2d\x4e"), "中");
        assert_eq!(read("\u{feff}中文".as_bytes()), "中文");
        // 語言代碼不屬於文字。
        assert_eq!(read(b"\xfe\xff\0\x1b\0z\0h\0\x1b\0A"), "A");
        assert_eq!(text(b"abc", 3), ("abc".into(), false));
        assert_eq!(text(b"abcd", 3), ("abc".into(), true));
        assert_eq!(text("\u{feff}中文字".as_bytes(), 2), ("中文".into(), true));
    }

    #[test]
    fn dates_keep_the_original_text() {
        let read = |text: &str| {
            let date = Date::new(text.into());
            assert_eq!(date.raw, text);
            date.parsed.map(|date| {
                let parts = [date.month, date.day, date.hour, date.minute, date.second];
                let parts = parts.into_iter().flatten().collect::<Vec<_>>();
                (date.year, parts, date.offset)
            })
        };
        let whole = |offset| Some((2026, vec![12, 30, 9, 5, 7], offset));
        assert_eq!(read("D:20261230090507+08'00'"), whole(Some(480)));
        assert_eq!(read("D:20261230090507-03'30"), whole(Some(-210)));
        assert_eq!(read("D:20261230090507Z00'00'"), whole(Some(0)));
        assert_eq!(read("D:20261230090507Z'"), whole(Some(0)));
        assert_eq!(read("20261230090507"), whole(None));
        assert_eq!(read("2026-12-30T09:05:07.25+08:00"), whole(Some(480)));
        assert_eq!(read("2026-12-30T09:05:07Z"), whole(Some(0)));
        assert_eq!(read("D:2026"), Some((2026, vec![], None)));
        assert_eq!(read("2026-12"), Some((2026, vec![12], None)));
        assert_eq!(read("D:20240229"), Some((2024, vec![2, 29], None)));
        for bad in [
            "",
            "D:",
            "D:20260229",
            "D:20261330",
            "D:202612300",
            "昨天",
            "D:20261230250000",
            "2026/12/30",
            "D:20261230090507+99'00'",
            "D:20261230090507+08'00'x",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
