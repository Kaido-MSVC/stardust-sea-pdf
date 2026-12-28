//! 依 ISO 32000-1 §7.5.2、§7.5.5 與 §7.5.8 定位檔案結構。

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Limits, MAX_INPUT_BYTES};

pub(crate) mod number;
pub(crate) mod object;
mod rebuild;
pub(crate) mod resolver;
pub(crate) mod security;
pub(crate) mod xref;

pub use object::ObjectRef;

/// 標頭之前最多容許的位元組數。
const MAX_LEAD: usize = 1024;

const MIB: usize = 1 << 20;

/// 標頭版本與最後一筆 `startxref` 宣告的位移。版本無效時為 `[0, 0]`。結尾損壞而由物件重建時，位移為 0。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStructure {
    pub version: [u8; 2],
    pub startxref: usize,
}

/// 檔案標頭或結尾的錯誤。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructureError {
    Cancelled,
    InputLimit { limit: usize, observed: usize },
    Header,
    EndMarker,
    StartXref,
    XrefOffset,
}

impl fmt::Display for StructureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("已取消"),
            Self::InputLimit { limit, .. } if limit % MIB == 0 => {
                write!(f, "PDF 檔案超過 {} MiB 的上限", limit / MIB)
            }
            Self::InputLimit { limit, observed } => {
                write!(f, "PDF 檔案為 {observed} 位元組，超過 {limit} 位元組的上限")
            }
            Self::Header => f.write_str("PDF 標頭格式無效"),
            Self::EndMarker => f.write_str("找不到有效的 PDF 結尾標記"),
            Self::StartXref => f.write_str("PDF 結尾的 startxref 格式無效"),
            Self::XrefOffset => f.write_str("startxref 位移超出有效範圍"),
        }
    }
}

impl std::error::Error for StructureError {}

/// 讀取標頭與最後一筆交叉引用位移。交叉引用內容由後續解析階段驗證。
///
/// # Errors
///
/// 已取消、輸入超限、標頭或檔案結尾無效，或宣告的位移越界。
pub fn inspect(
    input: &[u8],
    limits: Limits,
    cancel: &AtomicBool,
) -> Result<FileStructure, StructureError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(StructureError::Cancelled);
    }
    let limit = limits.input.min(MAX_INPUT_BYTES);
    if input.len() > limit {
        return Err(StructureError::InputLimit {
            limit,
            observed: input.len(),
        });
    }

    let (_, version) = header(input).ok_or(StructureError::Header)?;
    let startxref = start(input)?;
    Ok(FileStructure { version, startxref })
}

/// 標頭的位置與版本。標頭之前可以有少量多餘的位元組。
pub(crate) fn header(input: &[u8]) -> Option<(usize, [u8; 2])> {
    let head = &input[..input.len().min(MAX_LEAD + 8)];
    let valid = head
        .windows(8)
        .enumerate()
        .find_map(|(at, window)| match window {
            [b'%', b'P', b'D', b'F', b'-', major, b'.', minor]
                if major.is_ascii_digit() && minor.is_ascii_digit() =>
            {
                Some((at, [major - b'0', minor - b'0']))
            }
            _ => None,
        });
    valid.or_else(|| {
        let start = head.windows(5).position(|window| window == b"%PDF-");
        start.map(|at| (at, [0, 0]))
    })
}

/// 由 [`StructureError`] 判斷能否略過檔案結尾，改由物件標頭重建。
pub(crate) fn rebuildable(input: &[u8], error: StructureError) -> Option<FileStructure> {
    let damaged = matches!(
        error,
        StructureError::EndMarker | StructureError::StartXref | StructureError::XrefOffset
    );
    let (_, version) = header(input)?;
    damaged.then_some(FileStructure {
        version,
        startxref: 0,
    })
}

/// 最後一筆 `startxref` 宣告的位移。
fn start(input: &[u8]) -> Result<usize, StructureError> {
    let (before_eof, eof) = last_line(input).ok_or(StructureError::EndMarker)?;
    if eof != b"%%EOF" {
        return Err(StructureError::EndMarker);
    }
    let (before_offset, offset) = last_line(before_eof).ok_or(StructureError::StartXref)?;
    let (before_keyword, keyword) = last_line(before_offset).ok_or(StructureError::StartXref)?;
    if keyword != b"startxref" || offset.is_empty() || !offset.iter().all(u8::is_ascii_digit) {
        return Err(StructureError::StartXref);
    }

    let startxref = offset.iter().try_fold(0_usize, |value, digit| {
        value
            .checked_mul(10)?
            .checked_add(usize::from(digit - b'0'))
    });
    startxref
        .filter(|value| (9..before_keyword.len()).contains(value))
        .ok_or(StructureError::XrefOffset)
}

fn last_line(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let input = trim_pdf_whitespace_end(input);
    let separator = input
        .iter()
        .rposition(|byte| matches!(byte, b'\r' | b'\n'))?;
    let (before, line) = input.split_at(separator);
    let line = line.get(1..)?;
    let start = line.iter().position(|byte| !is_pdf_whitespace(*byte))?;
    Some((before, line.get(start..)?))
}

fn trim_pdf_whitespace_end(input: &[u8]) -> &[u8] {
    let end = input
        .iter()
        .rposition(|byte| !is_pdf_whitespace(*byte))
        .map_or(0, |index| index + 1);
    &input[..end]
}

pub(crate) fn is_pdf_whitespace(byte: u8) -> bool {
    matches!(byte, b'\0' | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

#[cfg(test)]
mod tests {
    use super::{FileStructure, StructureError, inspect};
    use crate::Limits;
    use std::sync::atomic::AtomicBool;

    const CLASSIC: &[u8] = b"%PDF-1.7\nxref\nstartxref\n9\n%%EOF\n";
    const REVISED: &[u8] = b"%PDF-1.6\rxref\rstartxref\r9\r%%EOF\r3 0 obj\rstartxref\r32\r%%EOF\r";

    fn probe(input: &[u8]) -> Result<FileStructure, StructureError> {
        inspect(input, Limits::default(), &AtomicBool::new(false))
    }

    #[test]
    fn finds_latest_offset_for_table_or_stream() {
        assert_eq!(
            probe(CLASSIC),
            Ok(FileStructure {
                version: [1, 7],
                startxref: 9
            })
        );
        assert_eq!(
            probe(REVISED),
            Ok(FileStructure {
                version: [1, 6],
                startxref: 32
            })
        );
        assert_eq!(
            probe(b"%PDF-1.7\r\nxref\r\nstartxref\r\n10\r\n%%EOF"),
            Ok(FileStructure {
                version: [1, 7],
                startxref: 10
            })
        );
    }

    #[test]
    fn rejects_bad_header_and_incomplete_latest_revision() {
        assert_eq!(probe(b"garbage"), Err(StructureError::Header));
        assert_eq!(
            probe(b"%PDF-1.7\nxref\nstartxref\n9\n%%EOF\nxref"),
            Err(StructureError::EndMarker)
        );
        assert_eq!(
            probe(b"%PDF-1.7\nxref\nstartxref\n-9\n%%EOF"),
            Err(StructureError::StartXref)
        );
    }

    #[test]
    fn rejects_bad_offsets() {
        for offset in ["0", "14", "99999999999999999999999999999"] {
            let input = format!("%PDF-1.7\nxref\nstartxref\n{offset}\n%%EOF");
            assert_eq!(probe(input.as_bytes()), Err(StructureError::XrefOffset));
        }
    }

    #[test]
    fn enforces_input_limit_and_cancellation() {
        let limits = Limits {
            input: 8,
            ..Limits::default()
        };
        assert_eq!(
            inspect(CLASSIC, limits, &AtomicBool::new(false)),
            Err(StructureError::InputLimit {
                limit: 8,
                observed: CLASSIC.len()
            })
        );
        assert_eq!(
            inspect(CLASSIC, limits, &AtomicBool::new(true)),
            Err(StructureError::Cancelled)
        );
    }
}
