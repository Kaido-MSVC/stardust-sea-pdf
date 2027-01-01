//! 純 Rust 的 PDF 轉換函式庫：逐頁輸出 JPG，或轉成可編輯的 DOCX、ODT 與 Markdown。
//!
//! 公開介面由 1.0.0 起固定，見[相容性](#相容性)。支援範圍與限制見專案的 README，由 0.16 升級見
//! `docs/upgrading-to-1.0.md`。
//!
//! | 用途 | 模組 |
//! |---|---|
//! | 逐頁輸出 JPG | [`pages`] |
//! | 轉成 DOCX、ODT 與 Markdown | [`convert`]，再以 [`output`] 寫出 |
//! | 文字、搜尋、選取、書籤、連結與附件 | [`reader`]，資料型別在 [`text`] 與 [`info`] |
//! | 合併、分割、刪除、重排與旋轉頁面 | [`edit`]，再以 [`output`] 寫出 |
//! | 輸出解密後的 PDF | [`output::commit_decrypted`] |
//!
//! 加密的檔案以 [`convert::Options::password`] 或 [`pages::Options::password`] 傳入 [`Password`]。
//!
//! # 共同的規則
//!
//! - **取消**：把傳入的 `cancel` 設為 `true`，函式會儘快回傳 [`Error::Cancelled`]。
//!   [`Reader`](reader::Reader) 與 [`Sources`](edit::Sources) 在開啟時傳入，之後的讀取都使用同一個。
//! - **進度**：耗時的函式以 [`Progress`] 回報，在呼叫的執行緒上執行。
//! - **頁碼**：由 1 起算，沒有頁碼的 `None` 代表整份文件。[`edit`] 的來源索引由 0 起算。
//! - **輸出**：`write_*` 寫到任何 [`Write`](std::io::Write)，失敗時可能已寫出一部分。`commit_*` 建立新檔案，不覆寫，
//!   失敗時不留下檔案。兩者都不會修改來源。
//! - **選項**：三個 `Options` 請以 `..Options::default()` 結尾，日後新增欄位時不必修改。
//! - **執行緒**：除了 [`Reader`](reader::Reader) 只能在同一個執行緒使用，其他型別都是 `Send` 與 `Sync`。
//!
//! # 相容性
//!
//! 由 1.0.0 起遵守語意化版本，1.x 不移除或改變已公開的項目。以下不在承諾範圍：
//!
//! - `stardust-sea-pdf-engine`，以及標示 `doc(hidden)` 的項目，包括 `Options` 的 `__more`。
//! - 錯誤、警告與 `Debug` 的文字。請以變體與欄位判斷。
//! - 輸出檔的位元組內容，以及版面、顏色與文字的判定結果。改善會列在版本說明。
//! - 資源上限的數值。只會在次版本調整。
//! - 命令列的輸出文字。選項的名稱與意義則會維持。
//! - 為修正安全問題或明顯違反規格的行為所做的改變。
//!
//! 標示 `non_exhaustive` 的型別與變體可能在次版本增加內容，比對時請保留 `_` 與 `..`。
//!
//! 最低版本是 Rust 1.85。修訂版本（1.x.y）不提高，次版本可以提高到已發布至少 6 個月的版本，並列在版本
//! 說明。提高最低版本不視為破壞性改動。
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
#![warn(missing_docs)]

pub mod convert;
pub mod edit;
mod error;
mod extract;
mod fonts;
pub mod info;
mod jpg;
mod layout;
mod model;
pub mod output;
pub mod pages;
mod pictures;
mod png;
mod raw_page;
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
