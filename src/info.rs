//! 標題與作者等資訊、書籤、連結、頁面標籤與附件。
//!
//! 以 [`Reader::info`](crate::reader::Reader::info) 與
//! [`Reader::links`](crate::reader::Reader::links) 取得。所有內容都來自檔案，不可信任：
//! 顯示前請處理控制字元，附件的檔名不可直接當作路徑，位址不可直接開啟。
//!
//! 座標與 [`text`](crate::text) 相同，以頁面左上角為原點，單位為 pt。
//!
//! # Examples
//!
//! 列出最上層的書籤與附件，並讀取不超過 10 MiB 的附件：
//!
//! ```
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::info::Target;
//! use stardust_sea_pdf::reader::Reader;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let pdf = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! let cancel = AtomicBool::new(false);
//! let mut reader = Reader::open(pdf, None, &cancel)?;
//! let info = reader.info()?;
//! println!("{}", info.title.as_deref().unwrap_or("沒有標題"));
//! for bookmark in &info.bookmarks {
//!     if let Some(Target::Page(place)) = &bookmark.target {
//!         let title = bookmark.title.as_deref().unwrap_or("沒有標題");
//!         println!("{title:?} 在第 {} 頁", place.page);
//!     }
//! }
//! for file in &info.attachments {
//!     // 名稱只供顯示，不可直接當作路徑。
//!     let content = reader.read_attachment(file, 10 << 20)?;
//!     let name = file.name.as_deref().unwrap_or("沒有名稱");
//!     println!("{name:?}：{} 位元組", content.len());
//! }
//! # Ok(())
//! # }
//! ```

#[doc(inline)]
pub use stardust_sea_pdf_engine::info::{
    ActionKind, Attachment, Bookmark, Date, DateTime, Destination, InfoCause as WarningCause,
    InfoPart as WarningPart, InfoWarning as Warning, PageLink, PageLinks, Target, View,
};
use stardust_sea_pdf_engine::info::{DocumentInfo, Fields};

mod xmp;

/// 整份文件的資訊。
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Info {
    /// 標題。
    pub title: Option<String>,
    /// 作者。
    pub author: Option<String>,
    /// 主旨。
    pub subject: Option<String>,
    /// 關鍵字，原樣回傳。
    pub keywords: Option<String>,
    /// 建立原始文件的程式。
    pub creator: Option<String>,
    /// 產生 PDF 的程式。
    pub producer: Option<String>,
    /// 建立時間。
    pub created: Option<Date>,
    /// 修改時間。
    pub modified: Option<Date>,
    /// 最上層的書籤，依順序排列。
    pub bookmarks: Vec<Bookmark>,
    /// 每一頁的標籤，依頁碼排列。檔案沒有設定時是空的，請改用頁碼。
    pub page_labels: Vec<String>,
    /// 附件清單，內容另外讀取。
    pub attachments: Vec<Attachment>,
    /// 略過或只列出一部分的內容。
    pub warnings: Vec<Warning>,
}

impl Info {
    pub(crate) fn new(document: DocumentInfo) -> Self {
        let mut warnings = document.warnings;
        let mut xmp = Fields::default();
        if let Some(bytes) = document.xmp {
            let is_whole;
            (xmp, is_whole) = xmp::read(&bytes);
            if !is_whole {
                warnings.push(Warning::skipped(WarningPart::Xmp, 1));
            }
        }
        // PDF 2.0 之前，多數軟體修改標題時只更新文件資訊字典。
        let (first, second) = if document.prefers_xmp {
            (xmp, document.fields)
        } else {
            (document.fields, xmp)
        };
        let text = |first: Option<String>, second: Option<String>| {
            let is_filled = |text: &String| !text.trim().is_empty();
            first.filter(is_filled).or(second.filter(is_filled))
        };
        let date = |first: Option<Date>, second: Option<Date>| {
            let is_filled = |date: &Date| !date.raw.trim().is_empty();
            first.filter(is_filled).or(second.filter(is_filled))
        };
        Self {
            title: text(first.title, second.title),
            author: text(first.author, second.author),
            subject: text(first.subject, second.subject),
            keywords: text(first.keywords, second.keywords),
            creator: text(first.creator, second.creator),
            producer: text(first.producer, second.producer),
            created: date(first.created, second.created),
            modified: date(first.modified, second.modified),
            bookmarks: document.bookmarks,
            page_labels: document.page_labels,
            attachments: document.attachments,
            warnings,
        }
    }
}

#[cfg(test)]
mod tests;
