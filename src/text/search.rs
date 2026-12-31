//! 頁內搜尋。規則見 ADR-033 第 4 節。

use std::fmt;
use std::ops::Range;

use super::Char;
use crate::extract::rust::combining;
use crate::layout::lines::is_cjk;

/// 搜尋的文字與比對方式。預設不區分大小寫，也不要求全字匹配。
///
/// - 連續的空白符合任意長度的空白與換行。
/// - 換行處有中日韓文字或連字號時，可以略過換行，因此能找到跨行的文字。
/// - 全形與半形、異體字、簡繁與組合形式視為不同的字元。
#[derive(Debug, Clone)]
pub struct Query {
    /// 連續空白已合併。
    text: Vec<char>,
    folded: Vec<char>,
    case_sensitive: bool,
    whole_words: bool,
}

/// 查詢超過 [`Query::MAX_CHARS`] 個字元。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueryTooLong;

impl fmt::Display for QueryTooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "搜尋的文字太長，最多 {} 個字元", Query::MAX_CHARS)
    }
}

impl std::error::Error for QueryTooLong {}

impl Query {
    /// 字元數的上限。
    pub const MAX_CHARS: usize = 512;

    /// 建立查詢。空白或只含空白的查詢沒有任何結果。
    ///
    /// # Errors
    ///
    /// 超過 [`Self::MAX_CHARS`]。
    pub fn new(text: &str) -> Result<Self, QueryTooLong> {
        if text.chars().take(Self::MAX_CHARS + 1).count() > Self::MAX_CHARS {
            return Err(QueryTooLong);
        }
        let mut found: Vec<char> = Vec::new();
        for ch in text.chars() {
            if !ch.is_whitespace() {
                found.push(ch);
            } else if found.last() != Some(&' ') {
                found.push(' ');
            }
        }
        Ok(Self {
            folded: found.iter().copied().flat_map(fold).collect(),
            text: found,
            case_sensitive: false,
            whole_words: false,
        })
    }

    /// 區分大小寫。
    #[must_use]
    pub fn case_sensitive(self) -> Self {
        Self {
            case_sensitive: true,
            ..self
        }
    }

    /// 前後不能緊接其他字母、數字或底線。
    ///
    /// 中日韓文字沒有詞界，不受此限制，也不會阻擋旁邊的文字：「PDF」符合「使用PDF檔」，
    /// 不符合「PDFs」，而「中文」符合「繁體中文字型」。
    #[must_use]
    pub fn whole_words(self) -> Self {
        Self {
            whole_words: true,
            ..self
        }
    }

    pub(super) fn matches<'t>(
        &'t self,
        chars: &'t [Char],
    ) -> impl Iterator<Item = Range<usize>> + 't {
        let blank = self.text.iter().all(|ch| *ch == ' ');
        let mut next = if blank { chars.len() } else { 0 };
        std::iter::from_fn(move || {
            while next < chars.len() {
                let start = next;
                next += 1;
                // 由同一段空白的中間開始，結果與由開頭開始相同。
                let is_blank = |at: usize| chars[at].ch.is_whitespace();
                if start > 0 && is_blank(start) && is_blank(start - 1) {
                    continue;
                }
                if let Some(end) = self.end(chars, start) {
                    if !self.whole_words || whole(chars, start, end) {
                        next = end;
                        return Some(start..end);
                    }
                }
            }
            None
        })
    }

    /// 由 `start` 開始符合時的終點。
    fn end(&self, chars: &[Char], start: usize) -> Option<usize> {
        let pattern = if self.case_sensitive {
            &self.text
        } else {
            &self.folded
        };
        let mut rest = pattern.as_slice();
        let mut at = start;
        while let Some(&wanted) = rest.first() {
            let ch = chars.get(at)?.ch;
            if ch.is_whitespace() {
                if at == start && wanted != ' ' {
                    return None;
                }
                let end = blank_end(chars, at);
                if wanted == ' ' {
                    rest = &rest[1..];
                } else if !wraps(chars, at, end) {
                    return None;
                }
                at = end;
                continue;
            }
            // 斷字用的連字號不屬於原本的詞。
            if ch != wanted && at > start && is_hyphen(ch) && is_break(chars, at + 1) {
                at = blank_end(chars, at + 1);
                continue;
            }
            if self.case_sensitive {
                rest = rest.strip_prefix(&[ch])?;
            } else {
                for ch in fold(ch) {
                    rest = rest.strip_prefix(&[ch])?;
                }
            }
            at += 1;
        }
        Some(at)
    }
}

/// 不區分大小寫時比對的形式。
fn fold(ch: char) -> impl Iterator<Item = char> {
    // 沒有大小寫的文字不必查表。沒有點的 ı 不是 i 的大小寫。
    let is_plain = ch.is_ascii() || is_cjk(ch) || ch == 'ı';
    let folded = (!is_plain).then(|| ch.to_uppercase().flat_map(char::to_lowercase));
    let plain = is_plain.then(|| ch.to_ascii_lowercase());
    plain.into_iter().chain(folded.into_iter().flatten())
}

/// 由 `at` 起連續空白的終點。
fn blank_end(chars: &[Char], at: usize) -> usize {
    let rest = chars.get(at..).unwrap_or_default();
    let length = rest.iter().take_while(|found| found.ch.is_whitespace());
    at + length.count()
}

fn is_break(chars: &[Char], at: usize) -> bool {
    let blank = &chars[at.min(chars.len())..blank_end(chars, at)];
    blank.iter().any(|found| found.ch == '\n')
}

/// `at..end` 是換行，而且兩側的文字原本相連。
fn wraps(chars: &[Char], at: usize, end: usize) -> bool {
    let before = at.checked_sub(1).and_then(|index| chars.get(index));
    let after = chars.get(end);
    is_break(chars, at)
        && (before.is_some_and(|found| is_cjk(found.ch) || is_hyphen(found.ch))
            || after.is_some_and(|found| is_cjk(found.ch)))
}

fn is_hyphen(ch: char) -> bool {
    matches!(ch, '-' | '\u{ad}' | '\u{2010}')
}

/// 前後都不緊接同一個詞的其他字元。
fn whole(chars: &[Char], start: usize, end: usize) -> bool {
    let word = |index: usize| {
        chars.get(index).is_some_and(|found| {
            let ch = found.ch;
            (ch.is_alphanumeric() || ch == '_' || combining(ch)) && !is_cjk(ch)
        })
    };
    let open = start.checked_sub(1).is_some_and(word) && word(start);
    let close = word(end) && end.checked_sub(1).is_some_and(word);
    !open && !close
}
