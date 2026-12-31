//! 將每頁輸出成 JPG。
//!
//! 某一頁失敗時會繼續處理其他頁面，請檢查每頁的 [`PageReport::result`]。
//!
//! # Examples
//!
//! 未嵌入的字型以電腦上的字型繪製，並列出替代的字型：
//!
//! ```
//! use std::sync::Arc;
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::InstalledFonts;
//! use stardust_sea_pdf::pages::{self, Options};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let pdf = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! # let folder = std::env::temp_dir().join(format!("stardust-sea-pdf-doc-pages-{}", std::process::id()));
//! # std::fs::create_dir_all(&folder)?;
//! // 處理多份文件時共用同一個，只會搜尋一次。
//! let fonts = Arc::new(InstalledFonts::system());
//! let options = Options {
//!     installed_fonts: Some(Arc::clone(&fonts)),
//!     ..Options::default()
//! };
//! let cancel = AtomicBool::new(false);
//! let reports = pages::export(pdf, &folder, "page".as_ref(), &options, &cancel, |_, _| {})?;
//! for report in &reports {
//!     match &report.result {
//!         Ok(written) => println!("{}", written.path.display()),
//!         Err(error) => eprintln!("第 {} 頁未輸出：{error}", report.number),
//!     }
//!     for font in &report.substitutions {
//!         println!("{} 以 {} 代替", font.requested, font.installed);
//!     }
//! }
//! # assert_eq!(pages::failed(&reports), 0);
//! # std::fs::remove_dir_all(&folder)?;
//! # Ok(())
//! # }
//! ```

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

#[doc(inline)]
pub use stardust_sea_pdf_engine::FontSubstitution;
use stardust_sea_pdf_engine::candidate::{Dpi, Failure, Image, Page};
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{self as engine, InstalledFonts, Password};

pub use crate::jpg::Quality;

use crate::PageWarning;
use crate::error::{Error, Progress, Result, open};
use crate::jpg;
use crate::output;
use crate::png::Encoder;

/// 一頁的處理結果。
#[derive(Debug)]
#[non_exhaustive]
pub struct PageReport {
    /// 由 1 起算的頁碼。
    pub number: usize,
    /// 寫出的圖片，或沒有寫出的原因。
    pub result: Result<Written>,
    /// 檔案的瑕疵、沒有畫出或可能與預期不同的內容，以及 [`export`] 因頁面太大而降低的解析度。
    ///
    /// 整份文件的警告列在第一頁，以 [`PageWarningCause::is_document_wide`] 分辨，
    /// 例如檔案經過重建，或檔案設有使用限制。
    ///
    /// [`PageWarningCause::is_document_wide`]: crate::PageWarningCause::is_document_wide
    pub warnings: Vec<PageWarning>,
    /// 以已安裝字型替代的未嵌入字型。
    pub substitutions: Vec<FontSubstitution>,
}

/// 已寫出的頁面圖片。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Written {
    /// 寫出的檔案。
    pub path: PathBuf,
    /// 寬與高，單位為像素。
    pub size: [usize; 2],
    /// 以空白取代的不可見字形數。
    #[doc(hidden)]
    pub blanks: usize,
    /// 渲染所用的工作量。
    #[doc(hidden)]
    pub work: usize,
    #[doc(hidden)]
    pub parse_time: Duration,
    #[doc(hidden)]
    pub render_time: Duration,
    #[doc(hidden)]
    pub write_time: Duration,
}

/// 沒有寫出的頁數。
#[must_use]
pub fn failed(reports: &[PageReport]) -> usize {
    reports
        .iter()
        .filter(|report| report.result.is_err())
        .count()
}

/// 頁面圖片的輸出設定。
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// 輸出的解析度，預設 144 DPI。
    pub dpi: Dpi,
    /// JPG 品質，PNG 不使用。
    pub quality: Quality,
    /// 未嵌入的字型改用已安裝的字型。預設不使用，遇到未嵌入的字型即回報錯誤。
    pub installed_fonts: Option<Arc<InstalledFonts>>,
    /// 開啟加密檔案的密碼，擁有者或使用者密碼皆可。沒有加密的檔案不使用。
    pub password: Option<Password>,
    /// 保留給日後的欄位，請勿使用。
    #[doc(hidden)]
    pub __more: (),
}

/// 將每頁寫成 `page-0001.png` 等檔案。只供命令列驗收，不屬於穩定介面。
///
/// 結果、回呼與取消方式和 [`export`] 相同，但不降低解析度，太大的頁面回報錯誤。
///
/// # Errors
///
/// 與 [`export`] 相同。
#[doc(hidden)]
pub fn render(
    bytes: &[u8],
    folder: &Path,
    options: &Options,
    cancel: &AtomicBool,
    on_page: impl FnMut(&PageReport, Progress),
) -> Result<Vec<PageReport>> {
    let save = |image: Image, number, _| {
        let target = folder.join(format!("page-{number:04}.png"));
        match save_png(image, &target, cancel) {
            Ok(()) => Ok(target),
            Err(error) => Err(Error::write(Some(&target), error)),
        }
    };
    each(bytes, folder, options, cancel, on_page, (Page::read, save))
}

fn save_png(image: Image, target: &Path, cancel: &AtomicBool) -> io::Result<()> {
    let mut encoder = Encoder::new(image.size())?;
    let mut failure = None;
    image
        .rows(cancel, |row| {
            encoder.row(row).map_err(|error| {
                failure = Some(error);
                engine::Error::Render
            })
        })
        .map_err(|code| {
            failure.take().unwrap_or_else(|| match code {
                engine::Error::Cancelled => io::ErrorKind::Interrupted.into(),
                code => io::Error::other(format!("{code:?}")),
            })
        })?;
    output::commit(target, cancel, |file| encoder.finish(file))
}

/// 將每頁寫成「`stem`-頁碼.jpg」。頁碼至少三位數，依總頁數補零。
///
/// 長邊超過 4,096 像素的頁面改用可輸出的最大 DPI，並列在該頁的警告。
///
/// 內容的小瑕疵只影響該處，並列於 [`PageReport::warnings`]。其他頁面可以讀取時，
/// 無法讀取的頁面輸出為空白並附上警告。
///
/// 單頁失敗不影響其他頁面，原因記在該頁的 [`PageReport::result`]。既有檔案不會被覆寫。
///
/// 每處理完一頁呼叫一次 `on_page`，可用於更新進度。`cancel` 可由其他執行緒設定。
///
/// # Errors
///
/// 文件無法開啟、輸出資料夾不存在或取消。取消前已寫出的頁面會保留，並已交給 `on_page`。
pub fn export(
    bytes: &[u8],
    folder: &Path,
    stem: &OsStr,
    options: &Options,
    cancel: &AtomicBool,
    on_page: impl FnMut(&PageReport, Progress),
) -> Result<Vec<PageReport>> {
    let save = |image, number, total| {
        let target = folder.join(name(stem, number, total));
        let saved = output::commit(&target, cancel, |file| {
            jpg::write(&image, options.dpi, options.quality, cancel, file)
        });
        match saved {
            Ok(()) => Ok(target),
            Err(error) => Err(Error::write(Some(&target), error)),
        }
    };
    let read = Page::read_to_fit;
    each(bytes, folder, options, cancel, on_page, (read, save))
}

/// 「檔名-頁碼.jpg」。頁碼至少三位數，依總頁數補零。
fn name(stem: &OsStr, number: usize, total: usize) -> OsString {
    let digits = total.to_string().len().max(3);
    let mut name = stem.to_owned();
    name.push(format!("-{number:0digits$}.jpg"));
    name
}

/// 解析一頁並決定輸出尺寸。
type Read = fn(&mut PdfDocument<'_>, usize, Dpi) -> std::result::Result<Page, Failure>;

/// 依序以 `read` 解析並渲染每一頁，交給 `save` 寫出。`save` 另收到頁碼與總頁數，回傳寫出的路徑。
fn each(
    bytes: &[u8],
    folder: &Path,
    options: &Options,
    cancel: &AtomicBool,
    mut on_page: impl FnMut(&PageReport, Progress),
    (read, mut save): (Read, impl FnMut(Image, usize, usize) -> Result<PathBuf>),
) -> Result<Vec<PageReport>> {
    if !folder.is_dir() {
        let missing = io::ErrorKind::NotFound.into();
        return Err(Error::write(Some(folder), missing));
    }
    let mut pdf = open(bytes, options.password.as_ref(), cancel)?;
    if let Some(fonts) = &options.installed_fonts {
        pdf.use_installed_fonts(Arc::clone(fonts));
    }
    let total = pdf.pages().len();
    let mut document = pdf.warnings().to_vec();
    let mut reports = Vec::new();
    reports
        .try_reserve_exact(total)
        .map_err(|_| Error::limit("記憶體不足，無法處理這麼多頁"))?;
    // 是否有頁面可以讀取。所有頁面都無法讀取時回報錯誤，不輸出整份空白。
    let mut readable = None;
    for number in 1..=total {
        let start = Instant::now();
        let mut page = read(&mut pdf, number - 1, options.dpi);
        match &page {
            Err(Failure::Scene(error)) if error.code.is_recoverable() => {
                let mut rest = number..total;
                if *readable.get_or_insert_with(|| rest.any(|index| pdf.read_scene(index).is_ok()))
                {
                    page = Page::blank(&pdf, number - 1, options.dpi);
                }
            }
            page => readable = readable.or_else(|| page.is_ok().then_some(true)),
        }
        let parse_time = start.elapsed();
        let mut warnings = std::mem::take(&mut document);
        let (drawn, substitutions) = page.as_ref().map_or_else(
            |_| (Vec::new(), Vec::new()),
            |page| (page.warnings().to_vec(), page.font_substitutions().to_vec()),
        );
        warnings.extend(drawn);
        let start = Instant::now();
        let image = page.and_then(|page| page.render(cancel));
        let render_time = start.elapsed();
        if let Ok(image) = &image {
            let known: Vec<_> = warnings
                .iter()
                .map(|warning| warning.cause.clone())
                .collect();
            let found = image.warnings().into_iter();
            warnings.extend(found.filter(|warning| !known.contains(&warning.cause)));
        }
        let start = Instant::now();
        let result = image
            .map_err(|failure: Failure| Error::render(&failure, number))
            .and_then(|image| {
                let (size, blanks, work) = (image.size(), image.substitutions(), image.work());
                Ok(Written {
                    path: save(image, number, total)?,
                    size,
                    blanks,
                    work,
                    parse_time,
                    render_time,
                    write_time: start.elapsed(),
                })
            });
        if matches!(result, Err(Error::Cancelled)) {
            return Err(Error::Cancelled);
        }
        let report = PageReport {
            number,
            result,
            warnings,
            substitutions,
        };
        on_page(&report, Progress::new(number, total));
        reports.push(report);
    }
    Ok(reports)
}

#[cfg(test)]
mod tests;
