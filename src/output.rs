//! 同目錄暫存與無覆寫提交。

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::Error;
use crate::model::PageLayout;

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

/// 先完整寫出再以硬連結提交。既有目標與來源受到保護。
///
/// # Errors
///
/// 取消、目標已存在、檔案系統不支援、版面無法表示或寫入失敗。
pub fn commit_docx(
    target: &Path,
    pages: &[PageLayout],
    size: f32,
    cancel: &AtomicBool,
) -> crate::Result<()> {
    if target
        .extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("docx"))
    {
        let error = io::Error::new(io::ErrorKind::InvalidInput, "輸出副檔名須為 .docx");
        return Err(Error::write(target, error));
    }
    commit(target, cancel, |file| {
        crate::writer::write_docx(pages, size, file, cancel).map(drop)
    })
    .map_err(|error| Error::write(target, error))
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
    use crate::model::{Align, Block, Paragraph, Rect, Run};

    #[test]
    fn output_is_transactional_on_conflict_bad_xml_and_cancel() {
        let base = std::env::temp_dir().join(format!(
            "stardust-sea-pdf-tests-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base).expect("可建立獨立測試目錄");
        let target = base.join("output.docx");
        let cancel = AtomicBool::new(false);
        let rect = Rect::new(40., 40., 500., 750.);
        let mut page = PageLayout {
            width: 595.,
            height: 842.,
            content: rect,
            blocks: vec![Block::Paragraph(Paragraph {
                runs: vec![Run {
                    text: "稅額 & <A>".into(),
                    font: "Test".into(),
                    size: 12.,
                    bold: false,
                    italic: false,
                    underline: false,
                    color: [0; 3],
                    tab: false,
                }],
                align: Align::Left,
                heading: None,
                indent_left: 0.,
                indent_first: 0.,
                space_before: 0.,
                size: 12.,
            })],
        };
        commit_docx(&target, std::slice::from_ref(&page), 12., &cancel).expect("可建立文件");
        let previous = fs::read(&target).expect("可讀輸出");
        assert_eq!(&previous[..4], b"PK\x03\x04");
        let conflict =
            commit_docx(&target, std::slice::from_ref(&page), 12., &cancel).expect_err("不可覆寫");
        assert!(matches!(conflict, Error::AlreadyExists(path) if path == target));
        assert_eq!(fs::read(&target).expect("讀回原檔"), previous);
        let invalid = base.join("bad.docx");
        let Block::Paragraph(p) = &mut page.blocks[0] else {
            panic!("測例為段落");
        };
        p.runs[0].text.push('\0');
        let error = commit_docx(&invalid, std::slice::from_ref(&page), 12., &cancel)
            .expect_err("無效 XML 不提交");
        assert!(matches!(error, Error::Unsupported(_)));
        cancel.store(true, Ordering::Relaxed);
        let error = commit_docx(&invalid, &[page], 12., &cancel).expect_err("已取消不提交");
        assert!(matches!(error, Error::Cancelled));
        assert_eq!(fs::read_dir(&base).expect("可列出測例目錄").count(), 1);
        fs::remove_file(target).expect("移除測例輸出");
        fs::remove_dir(base).expect("移除空測例目錄");
    }
}
