//! 開啟一次，逐頁讀取文字。
//!
//! ```
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::reader::Reader;
//! use stardust_sea_pdf::text::{Options, Query};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let pdf = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! let cancel = AtomicBool::new(false);
//! let mut reader = Reader::open(pdf, None, &cancel)?;
//! let page = reader.page_text(1, &Options::default())?;
//! println!("{}", page.text());
//! for found in page.find(&Query::new("pdf")?) {
//!     for quad in &found.quads {
//!         // 換算成 1200 × 1600 像素的頁面圖片。
//!         let corners = quad.0.map(|corner| page.to_pixels(corner, [1200, 1600]));
//!         println!("{corners:?}");
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::sync::atomic::AtomicBool;

use stardust_sea_pdf_engine::content::Warning;
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Limits, Password};

use crate::error::{Error, Result};
use crate::text::{self, PageText};

/// 已開啟的 PDF。回傳的資料都不借用它。
#[derive(Debug)]
pub struct Reader<'a> {
    pdf: PdfDocument<'a>,
    cancel: &'a AtomicBool,
}

impl<'a> Reader<'a> {
    /// 開啟 `input`。沒有加密的檔案不使用 `password`。
    ///
    /// `cancel` 可由其他執行緒設定。取消後改回 `false` 即可繼續使用。
    ///
    /// # Errors
    ///
    /// 檔案損壞、需要密碼、密碼不符、加密方式未支援、超過資源上限或取消。
    pub fn open(
        input: &'a [u8],
        password: Option<&Password>,
        cancel: &'a AtomicBool,
    ) -> Result<Self> {
        let pdf = PdfDocument::open_with_password(input, Limits::default(), cancel, password)?;
        Ok(Self { pdf, cancel })
    }

    /// 頁數。
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pdf.pages().len()
    }

    /// 可以取出文字與附件的內容。
    #[must_use]
    pub fn allows_copying(&self) -> bool {
        self.pdf.allows_copying()
    }

    /// 整份文件的警告，例如檔案經過重建，或設有使用限制。
    #[must_use]
    pub fn warnings(&self) -> &[Warning] {
        self.pdf.warnings()
    }

    /// 讀取一頁的文字。`page` 由 1 起算。
    ///
    /// 不需要字形，因此未嵌入的字型不必啟用已安裝字型。沒有 Unicode 對照的字不列出，
    /// 數量見 [`PageText::unmapped`]。
    ///
    /// # Errors
    ///
    /// 權限設定禁止複製（[`Error::CopyingProhibited`]）、沒有這一頁、整頁無法讀取、
    /// 超過資源上限或取消。
    pub fn page_text(&mut self, page: usize, options: &text::Options) -> Result<PageText> {
        if !self.pdf.allows_copying() {
            return Err(Error::CopyingProhibited);
        }
        let index = self.index(page)?;
        let scene = self.pdf.read_text_scene(index)?;
        text::project(&scene, page, options).map_err(|code| Error::projection(code, page))
    }

    pub(crate) fn cancel(&self) -> &'a AtomicBool {
        self.cancel
    }

    /// 無法讀取的頁面所附的警告。
    pub(crate) fn blank_warnings(&self, page: usize) -> Result<Vec<Warning>> {
        Ok(self.pdf.blank_scene(self.index(page)?)?.warnings)
    }

    fn index(&self, page: usize) -> Result<usize> {
        page.checked_sub(1)
            .filter(|&index| index < self.page_count())
            .ok_or(Error::NoSuchPage(page))
    }
}
