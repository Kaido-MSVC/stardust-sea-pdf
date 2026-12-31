//! 開啟一次，逐頁讀取文字、連結與文件資訊。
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

use std::io::Write;
use std::sync::atomic::AtomicBool;

use stardust_sea_pdf_engine::Password;
use stardust_sea_pdf_engine::document::PdfDocument;

use crate::PageWarning;
use crate::error::{Error, Result, open};
use crate::info::{Attachment, Info, PageLinks};
use crate::text::{self, PageText};

/// 已開啟的 PDF。回傳的資料都不借用它。
#[derive(Debug)]
pub struct Reader<'a> {
    pdf: PdfDocument<'a>,
    cancel: &'a AtomicBool,
}

impl<'a> Reader<'a> {
    /// 附件內容的上限，128 MiB。
    pub const MAX_ATTACHMENT_BYTES: usize = 128 << 20;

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
        let pdf = open(input, password, cancel)?;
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
    pub fn warnings(&self) -> &[PageWarning] {
        self.pdf.warnings()
    }

    /// 讀取一頁的文字。`page` 由 1 起算。
    ///
    /// 可以反覆讀取同一頁，不會耗用整份文件的解碼總量。每次呼叫都重新讀取，需要時請保留結果。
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
        let scene = self.pdf.read_text_scene(index).map_err(Error::read)?;
        text::project(&scene, page, options).map_err(|code| Error::projection(code, page))
    }

    /// 讀取標題、作者、書籤、頁面標籤與附件清單。
    ///
    /// 損壞的部分略過，並列於 [`Info::warnings`]。權限設定禁止複製時仍可取得。每次呼叫都重新讀取，
    /// 請保留結果。
    ///
    /// # Errors
    ///
    /// 已取消。
    pub fn info(&mut self) -> Result<Info> {
        self.pdf.info().map(Info::new).map_err(Error::read)
    }

    /// 讀取一頁的所有連結，包含文件內的目的地。`page` 由 1 起算。
    ///
    /// 權限設定禁止複製時仍可取得。
    ///
    /// # Errors
    ///
    /// 沒有這一頁，或已取消。
    pub fn links(&mut self, page: usize) -> Result<PageLinks> {
        let index = self.index(page)?;
        self.pdf.links(index).map_err(Error::read)
    }

    /// 將附件的內容讀到記憶體，最多 `limit` 個位元組，且不超過 [`Self::MAX_ATTACHMENT_BYTES`]。
    ///
    /// `attachment` 須來自同一份文件的 [`Self::info`]。
    ///
    /// # Errors
    ///
    /// 權限設定禁止複製（[`Error::CopyingProhibited`]）、超過上限（[`Error::LimitExceeded`]）、內容
    /// 損壞或不完整、使用未支援的功能或已取消。
    pub fn read_attachment(&mut self, attachment: &Attachment, limit: usize) -> Result<Vec<u8>> {
        if !self.pdf.allows_copying() {
            return Err(Error::CopyingProhibited);
        }
        let limit = limit.min(Self::MAX_ATTACHMENT_BYTES);
        let content = self.pdf.read_attachment(attachment, limit);
        content.map_err(Error::read)
    }

    /// 將附件的內容寫入 `out`，說明同 [`Self::read_attachment`]。內容完整時才開始寫入。
    ///
    /// # Errors
    ///
    /// 與 [`Self::read_attachment`] 相同，或寫入失敗。寫入失敗時，[`Error::Write`] 沒有路徑。
    pub fn write_attachment(
        &mut self,
        attachment: &Attachment,
        mut out: impl Write,
        limit: usize,
    ) -> Result<()> {
        let bytes = self.read_attachment(attachment, limit)?;
        let written = out.write_all(&bytes);
        written.map_err(|error| Error::write(None, error))
    }

    pub(crate) fn cancel(&self) -> &'a AtomicBool {
        self.cancel
    }

    /// 無法讀取的頁面以空白頁代替時所附的警告。`page` 由 1 起算。
    ///
    /// 逐頁輸出時，[`Self::page_text`] 對某一頁回傳 [`Error::Damaged`] 或 [`Error::Unsupported`] 後，
    /// 可以略過該頁，並以這裡的警告告知使用者。[`output::write_text`](crate::output::write_text)
    /// 也採用這個做法。可以讀取的頁面不需要呼叫。
    ///
    /// # Errors
    ///
    /// 沒有這一頁，或超過資源上限。
    pub fn unread_page_warnings(&self, page: usize) -> Result<Vec<PageWarning>> {
        let blank = self.pdf.blank_scene(self.index(page)?);
        blank.map(|scene| scene.warnings).map_err(Error::read)
    }

    fn index(&self, page: usize) -> Result<usize> {
        page.checked_sub(1)
            .filter(|&index| index < self.page_count())
            .ok_or(Error::NoSuchPage(page))
    }
}
