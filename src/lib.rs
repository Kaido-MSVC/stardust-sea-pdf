//! 純 Rust 的 PDF 轉換函式庫：逐頁輸出 JPG，或轉成可編輯的 DOCX、ODT 與 Markdown。
//!
//! 早期版本，介面仍可能變動。支援範圍與限制見專案的 README。
//!
//! 加密的檔案以 [`convert::Options::password`] 或 [`pages::Options::password`] 傳入 [`Password`]。
//! 要另存為沒有加密的 PDF，請用 [`output::commit_decrypted`]。
//!
//! 合併、分割、刪除、重排與旋轉頁面見 [`edit`]。
//!
//! # 範例
//!
//! 將每頁寫成「`photo-001.jpg`」等檔案：
//!
//! ```
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::Dpi;
//! use stardust_sea_pdf::pages::{self, Options, Quality};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let pdf = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! # let folder = std::env::temp_dir().join(format!("stardust-sea-pdf-doc-jpg-{}", std::process::id()));
//! # std::fs::create_dir_all(&folder)?;
//! let cancel = AtomicBool::new(false);
//! let options = Options {
//!     dpi: Dpi::D200,
//!     quality: Quality::new(90).ok_or("品質為 1 至 100")?,
//!     ..Options::default()
//! };
//! let pages = pages::export(pdf, &folder, "photo".as_ref(), &options, &cancel, |page, progress| {
//!     println!("{:.0}%", progress.fraction() * 100.);
//!     if let Err(error) = &page.result {
//!         eprintln!("第 {} 頁未輸出：{error}", page.number);
//!     }
//! })?;
//! assert_eq!(pages::failed(&pages), 0);
//! assert!(folder.join("photo-001.jpg").is_file());
//! # std::fs::remove_dir_all(&folder)?;
//! # Ok(())
//! # }
//! ```
//!
//! 轉成 DOCX、ODT 與 Markdown，版面只分析一次。Markdown 的圖片存到旁邊的 `out.files`，省略頁首、
//! 頁尾與頁碼：
//!
//! ```
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::{convert, output};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let pdf = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! # let folder = std::env::temp_dir().join(format!("stardust-sea-pdf-doc-docx-{}", std::process::id()));
//! # std::fs::create_dir_all(&folder)?;
//! # let target = folder.join("out.docx");
//! let cancel = AtomicBool::new(false);
//! let document = convert::prepare(pdf, &convert::Options::default(), &cancel, |_| {})?;
//! for warning in &document.warnings {
//!     match warning.page {
//!         None => eprintln!("整份文件：{warning}"),
//!         Some(page) => eprintln!("第 {page} 頁：{warning}"),
//!     }
//! }
//! output::commit_docx(&target, &document, &cancel)?;
//! output::commit_odt(&target.with_extension("odt"), &document, &cancel)?;
//! output::commit_markdown(&target.with_extension("md"), &document, &cancel)?;
//! assert!(target.is_file());
//! # std::fs::remove_dir_all(&folder)?;
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]

pub mod convert;
pub mod edit;
mod error;
mod fonts;
pub mod info;
mod jpg;
pub mod model;
pub mod output;
pub mod pages;
mod pictures;
mod png;
pub mod reader;
#[cfg(test)]
mod testing;
pub mod text;
mod writer;

pub use error::{Error, Problem, Progress, Result};
#[doc(inline)]
pub use stardust_sea_pdf_engine::candidate::Dpi;
#[doc(inline)]
pub use stardust_sea_pdf_engine::content::{
    AnnotationKind, Warning as PageWarning, WarningCause as PageWarningCause,
};
#[doc(inline)]
pub use stardust_sea_pdf_engine::{DecryptWarning, InstalledFonts, Password, PasswordTooLong};

/// 編譯 README 的範例。
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

// 轉換流程的內部階段，不屬於穩定介面。
#[doc(hidden)]
pub mod extract;
#[doc(hidden)]
pub mod layout;
#[doc(hidden)]
pub mod raw_page;
