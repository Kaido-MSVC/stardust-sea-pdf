//! 明確選用的頁面圖片輸出，使用候選渲染流程。

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use pdfword_engine::candidate::{Dpi, Page};
use pdfword_engine::document::PdfDocument;
use pdfword_engine::{Error, Limits};

use crate::output;
use crate::png::Encoder;

/// 頁面處理結果的統計。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub pages: usize,
    pub failed: usize,
}

/// 將每頁寫成 `page-0001.png` 等檔案，並逐頁回報結果與耗時。
///
/// 失敗的頁面只回報頁碼與原因，不輸出圖片，也不改用其他流程。其餘頁面照常處理。
///
/// # Errors
///
/// 文件無法開啟、取消，或回報與輸出無法寫入。單頁失敗計入 [`Outcome::failed`]。
pub fn render(
    bytes: &[u8],
    folder: &Path,
    dpi: Dpi,
    cancel: &AtomicBool,
    mut report: impl Write,
) -> Result<Outcome, String> {
    let write = |e: io::Error| format!("無法寫入（{}）", e.kind());
    if !folder.is_dir() {
        return Err("輸出資料夾不存在".into());
    }
    let mut pdf = PdfDocument::open(bytes, Limits::default(), cancel).map_err(|e| e.to_string())?;
    let mut outcome = Outcome {
        pages: pdf.pages().len(),
        failed: 0,
    };
    for index in 0..outcome.pages {
        let number = index + 1;
        let start = Instant::now();
        let page = Page::read(&mut pdf, index, dpi);
        let parsed = start.elapsed();
        let start = Instant::now();
        let image = page.and_then(|page| page.render(cancel));
        let rendered = start.elapsed();
        let image = match image {
            Ok(image) => image,
            Err(error) if error.is_cancelled() => return Err("已取消".into()),
            Err(error) => {
                outcome.failed += 1;
                writeln!(report, "第 {number} 頁未輸出：{error}").map_err(write)?;
                continue;
            }
        };
        let start = Instant::now();
        let ([width, height], blanks, work) = (image.size(), image.substitutions(), image.work());
        let mut encoder = Encoder::new([width, height]).map_err(write)?;
        let mut failure = None;
        image
            .rows(cancel, |row| {
                encoder.row(row).map_err(|e| {
                    failure = Some(e);
                    Error::Render
                })
            })
            .map_err(|code| {
                failure
                    .take()
                    .map_or_else(|| format!("輸出失敗（{code:?}）"), write)
            })?;
        let target = folder.join(format!("page-{number:04}.png"));
        output::commit(&target, cancel, |file| encoder.finish(file)).map_err(write)?;
        writeln!(
            report,
            "第 {number} 頁 {width}×{height}，替代空白 {blanks}，工作量 {work}，\
             解析 {:.1} ms，渲染 {:.1} ms，寫出 {:.1} ms",
            parsed.as_secs_f64() * 1e3,
            rendered.as_secs_f64() * 1e3,
            start.elapsed().as_secs_f64() * 1e3,
        )
        .map_err(write)?;
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Folder(std::path::PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("pdfword-{name}-{}", std::process::id()));
            fs::create_dir(&path).expect("測試資料夾");
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const TEXT: &[u8] =
        include_bytes!("../crates/pdfword-engine/tests/fixtures/p3-font/vertical.pdf");

    #[test]
    fn pages_are_written_once_and_never_overwritten() {
        let folder = Folder::new("pages");
        let cancel = AtomicBool::new(false);
        let mut log = Vec::new();
        let outcome = render(TEXT, &folder.0, Dpi::D144, &cancel, &mut log).expect("輸出");
        assert_eq!(
            (outcome.pages, outcome.failed),
            (1, 0),
            "{}",
            String::from_utf8_lossy(&log)
        );
        let target = folder.0.join("page-0001.png");
        let first = fs::read(&target).expect("PNG");
        assert!(first.starts_with(b"\x89PNG"));
        assert!(render(TEXT, &folder.0, Dpi::D144, &cancel, &mut log).is_err());
        assert_eq!(fs::read(&target).expect("PNG"), first);
        assert_eq!(fs::read_dir(&folder.0).expect("資料夾").count(), 1);
    }

    #[test]
    fn cancellation_and_missing_folders_write_nothing() {
        let folder = Folder::new("cancelled");
        let cancel = AtomicBool::new(true);
        assert!(render(TEXT, &folder.0, Dpi::D144, &cancel, Vec::new()).is_err());
        assert_eq!(fs::read_dir(&folder.0).expect("資料夾").count(), 0);
        cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(render(TEXT, &folder.0.join("none"), Dpi::D144, &cancel, Vec::new()).is_err());
    }
}
