//! 頁面圖片輸出，使用候選渲染流程。JPG 是產品輸出，PNG 供驗收。

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use stardust_sea_pdf_engine::candidate::{Dpi, Image, Page};
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Error, InstalledFonts, Limits};

use crate::jpg::{self, Quality};
use crate::output;
use crate::png::Encoder;

/// 頁面處理結果的統計。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub pages: usize,
    pub failed: usize,
}

/// 頁面圖片的輸出設定。
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub dpi: Dpi,
    /// JPG 品質，PNG 不使用。
    pub quality: Quality,
    /// 未嵌入的字型改用已安裝的字型。預設不使用，遇到未嵌入的字型即回報錯誤。
    pub installed_fonts: Option<Arc<InstalledFonts>>,
}

/// 一頁無法寫出時的處理方式。
enum Stop {
    /// 只放棄這一頁。
    Page(String),
    /// 停止處理其餘頁面。
    All(String),
}

fn unwritable(error: &io::Error) -> String {
    format!("無法寫入（{}）", error.kind())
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
    options: &Options,
    cancel: &AtomicBool,
    report: impl Write,
) -> Result<Outcome, String> {
    each(
        bytes,
        folder,
        options,
        cancel,
        report,
        |image, number, _| {
            let write = |e: io::Error| Stop::All(unwritable(&e));
            let mut encoder = Encoder::new(image.size()).map_err(write)?;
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
                        .map_or_else(|| Stop::All(format!("輸出失敗（{code:?}）")), write)
                })?;
            let target = folder.join(format!("page-{number:04}.png"));
            output::commit(&target, cancel, |file| encoder.finish(file)).map_err(write)
        },
    )
}

/// 將每頁寫成「`stem`-頁碼.jpg」，並逐頁回報結果與耗時。
///
/// 頁碼至少三位數，依總頁數補零。無法渲染、目標已存在或寫入失敗的頁面只回報頁碼與原因，
/// 其餘頁面照常處理。
///
/// # Errors
///
/// 文件無法開啟、取消，或無法回報。單頁失敗計入 [`Outcome::failed`]。
pub fn export(
    bytes: &[u8],
    folder: &Path,
    stem: &OsStr,
    options: &Options,
    cancel: &AtomicBool,
    report: impl Write,
) -> Result<Outcome, String> {
    each(
        bytes,
        folder,
        options,
        cancel,
        report,
        |image, number, total| {
            output::commit(&folder.join(name(stem, number, total)), cancel, |file| {
                jpg::write(&image, options.dpi, options.quality, cancel, file)
            })
            .map_err(|error| match error.kind() {
                io::ErrorKind::Interrupted => Stop::All("已取消".into()),
                io::ErrorKind::AlreadyExists => Stop::Page("檔案已存在，未覆寫".into()),
                _ => Stop::Page(unwritable(&error)),
            })
        },
    )
}

/// 「檔名-頁碼.jpg」。頁碼至少三位數，依總頁數補零。
fn name(stem: &OsStr, number: usize, total: usize) -> OsString {
    let digits = total.to_string().len().max(3);
    let mut name = stem.to_owned();
    name.push(format!("-{number:0digits$}.jpg"));
    name
}

/// 依序解析並渲染每一頁，交給 `save` 寫出。`save` 另收到頁碼與總頁數。
fn each(
    bytes: &[u8],
    folder: &Path,
    options: &Options,
    cancel: &AtomicBool,
    mut report: impl Write,
    mut save: impl FnMut(Image, usize, usize) -> Result<(), Stop>,
) -> Result<Outcome, String> {
    let write = |e: io::Error| unwritable(&e);
    if !folder.is_dir() {
        return Err("輸出資料夾不存在".into());
    }
    let mut pdf = PdfDocument::open(bytes, Limits::default(), cancel).map_err(|e| e.to_string())?;
    if let Some(fonts) = &options.installed_fonts {
        pdf.use_installed_fonts(Arc::clone(fonts));
    }
    let mut outcome = Outcome {
        pages: pdf.pages().len(),
        failed: 0,
    };
    for index in 0..outcome.pages {
        let number = index + 1;
        let start = Instant::now();
        let page = Page::read(&mut pdf, index, options.dpi);
        let parsed = start.elapsed();
        let start = Instant::now();
        let image = page.and_then(|page| {
            let image = page.render(cancel)?;
            Ok((
                image,
                page.warnings().to_vec(),
                page.font_substitutions().to_vec(),
            ))
        });
        let rendered = start.elapsed();
        let (image, warnings, substitutions) = match image {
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
        match save(image, number, outcome.pages) {
            Ok(()) => {}
            Err(Stop::All(reason)) => return Err(reason),
            Err(Stop::Page(reason)) => {
                outcome.failed += 1;
                writeln!(report, "第 {number} 頁未輸出：{reason}").map_err(write)?;
                continue;
            }
        }
        writeln!(
            report,
            "第 {number} 頁 {width}×{height}，替代空白 {blanks}，工作量 {work}，\
             解析 {:.1} ms，渲染 {:.1} ms，寫出 {:.1} ms",
            parsed.as_secs_f64() * 1e3,
            rendered.as_secs_f64() * 1e3,
            start.elapsed().as_secs_f64() * 1e3,
        )
        .map_err(write)?;
        for used in substitutions {
            let (requested, installed) = (used.requested, used.installed);
            writeln!(report, "第 {number} 頁替代字型：{requested} → {installed}").map_err(write)?;
        }
        for warning in warnings {
            writeln!(report, "第 {number} 頁警告：{warning}").map_err(write)?;
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests;
