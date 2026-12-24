//! 同目錄暫存與無覆寫提交。

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::Error;
use crate::convert::Prepared;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempFile(PathBuf);

impl TempFile {
    fn create(parent: &Path) -> io::Result<(Self, File)> {
        for _ in 0..64 {
            let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                ".stardust-sea-pdf-{}-{serial}.tmp",
                std::process::id()
            ));
            match OpenOptions::new().create_new(true).write(true).open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other("無法取得唯一暫存檔"))
    }
}
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// 將 DOCX 寫入 `out`。失敗時 `out` 可能已有部分內容，寫入檔案請用 [`commit_docx`]。
///
/// # Errors
///
/// 取消、版面無法表示、超過大小上限或寫入失敗。
pub fn write_docx<W: Write>(document: &Prepared, out: W, cancel: &AtomicBool) -> io::Result<W> {
    crate::writer::docx::write(document, out, cancel)
}

/// 將 ODT 寫入 `out`，說明同 [`write_docx`]。
///
/// # Errors
///
/// 取消、版面無法表示、超過大小上限或寫入失敗。
pub fn write_odt<W: Write>(document: &Prepared, out: W, cancel: &AtomicBool) -> io::Result<W> {
    crate::writer::odt::write(document, out, cancel)
}

/// 寫出 DOCX。先完整寫出再以硬連結提交，既有目標與來源受到保護。
///
/// # Errors
///
/// 副檔名不是 `.docx`、取消、目標已存在、檔案系統不支援、版面無法表示或寫入失敗。
pub fn commit_docx(target: &Path, document: &Prepared, cancel: &AtomicBool) -> crate::Result<()> {
    commit_as(target, "docx", cancel, |file| {
        write_docx(document, file, cancel).map(drop)
    })
}

/// 寫出 ODT。內容與 [`commit_docx`] 相同，提交方式也相同。
///
/// # Errors
///
/// 副檔名不是 `.odt`、取消、目標已存在、檔案系統不支援、版面無法表示或寫入失敗。
pub fn commit_odt(target: &Path, document: &Prepared, cancel: &AtomicBool) -> crate::Result<()> {
    commit_as(target, "odt", cancel, |file| {
        write_odt(document, file, cancel).map(drop)
    })
}

fn commit_as(
    target: &Path,
    extension: &str,
    cancel: &AtomicBool,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> crate::Result<()> {
    if target
        .extension()
        .and_then(|found| found.to_str())
        .is_none_or(|found| !found.eq_ignore_ascii_case(extension))
    {
        let message = format!("輸出副檔名須為 .{extension}");
        let error = io::Error::new(io::ErrorKind::InvalidInput, message);
        return Err(Error::write(target, error));
    }
    commit(target, cancel, write).map_err(|error| Error::write(target, error))
}

/// 將 `write` 的輸出寫入同目錄暫存檔，完成後才提交。不覆寫既有目標。
///
/// # Errors
///
/// 取消、目標已存在、檔案系統不支援或寫入失敗。
pub fn commit(
    target: &Path,
    cancel: &AtomicBool,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "已取消"));
    }
    let parent = target
        .parent()
        .filter(|part| !part.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let (temp, file) = TempFile::create(parent)?;
    let mut out = BufWriter::new(file);
    write(&mut out)?;
    let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
    file.sync_all()?;
    drop(file);
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "已取消"));
    }
    fs::hard_link(&temp.0, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Block, PageLayout, Paragraph, Rect, Run};

    fn document(text: &str) -> Prepared {
        let rect = Rect::new(40., 40., 500., 750.);
        Prepared {
            pages: vec![PageLayout {
                width: 595.,
                height: 842.,
                content: rect,
                blocks: vec![Block::Paragraph(Paragraph {
                    runs: vec![Run {
                        text: text.into(),
                        font: "Test".into(),
                        size: 12.,
                        ..Run::default()
                    }],
                    size: 12.,
                    ..Paragraph::default()
                })],
                ..PageLayout::default()
            }],
            body_size: 12.,
            pictures: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn output_is_transactional_on_conflict_bad_xml_and_cancel() {
        type Commit = fn(&Path, &Prepared, &AtomicBool) -> crate::Result<()>;
        let base = std::env::temp_dir().join(format!(
            "stardust-sea-pdf-tests-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base).expect("可建立獨立測試目錄");
        let formats: [(&str, Commit); 2] = [("docx", commit_docx), ("odt", commit_odt)];
        for (extension, commit) in formats {
            let cancel = AtomicBool::new(false);
            let target = base.join(format!("output.{extension}"));
            let page = document("稅額 & <A>");
            commit(&target, &page, &cancel).expect("可建立文件");
            let previous = fs::read(&target).expect("可讀輸出");
            assert_eq!(&previous[..4], b"PK\x03\x04");
            let conflict = commit(&target, &page, &cancel).expect_err("不可覆寫");
            assert!(matches!(conflict, Error::AlreadyExists(path) if path == target));
            assert_eq!(fs::read(&target).expect("讀回原檔"), previous);
            let wrong = commit(&base.join("a.pdf"), &page, &cancel).expect_err("副檔名");
            assert!(matches!(wrong, Error::Write { .. }));
            let other = base.join(format!("bad.{extension}"));
            let error = commit(&other, &document("a\0"), &cancel).expect_err("無效 XML 不提交");
            assert!(matches!(error, Error::Unsupported(_)));
            cancel.store(true, Ordering::Relaxed);
            let error = commit(&other, &page, &cancel).expect_err("已取消不提交");
            assert!(matches!(error, Error::Cancelled));
            assert_eq!(fs::read_dir(&base).expect("可列出測例目錄").count(), 1);
            fs::remove_file(target).expect("移除測例輸出");
        }
        fs::remove_dir(base).expect("移除空測例目錄");
    }
}
