//! 分析整份文件，產生 DOCX、ODT 與 Markdown 共用的版面。
//!
//! [`prepare`] 只需執行一次，結果可以寫成多種格式，見 [`output`](crate::output)。無法以可編輯內容表達的
//! 部分列在 [`Prepared::warnings`]，請顯示給使用者。
//!
//! # Examples
//!
//! 轉換後確認是否為沒有文字的掃描檔：
//!
//! ```
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::{Dpi, convert, output};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let pdf = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! let cancel = AtomicBool::new(false);
//! let options = convert::Options {
//!     picture_dpi: Dpi::D300,
//!     ..convert::Options::default()
//! };
//! let document = convert::prepare(pdf, &options, &cancel, |progress| {
//!     println!("{:.0}%", progress.fraction() * 100.);
//! })?;
//! if document.summaries().iter().all(|page| page.characters == 0) {
//!     println!("這份文件沒有可編輯的文字");
//! }
//! let docx = output::write_docx(&document, Vec::new(), &cancel)?;
//! # assert!(docx.starts_with(b"PK"));
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use stardust_sea_pdf_engine::candidate::Dpi;
use stardust_sea_pdf_engine::content::{self, Scene};
use stardust_sea_pdf_engine::{self as engine, InstalledFonts, Password, Request};

use crate::error::{Error, Progress, Result, open};
use crate::model::{Figure, PageData, PageLayout, Placement, Rect};
use crate::output::Picture;
use crate::pictures::{Forecast, MAX_TOTAL, Refusal, Source, Store};
use crate::raw_page::RawPage;
use crate::{extract, layout};

/// 無法對照文字的字形達到此數量，且多於可取出的文字時，整頁改為圖片。
const MIN_UNREADABLE: usize = 20;

mod summary;

pub use summary::PageSummary;

/// 轉換的選項。
#[derive(Debug, Clone)]
pub struct Options {
    /// 圖形轉為圖片時的解析度。獨立的點陣圖保留原本的像素。
    pub picture_dpi: Dpi,
    /// 圖形內未嵌入的字型，以同名的已安裝字型繪製。預設不使用。
    pub installed_fonts: Option<Arc<InstalledFonts>>,
    /// 開啟加密檔案的密碼，擁有者或使用者密碼皆可。沒有加密的檔案不使用。
    pub password: Option<Password>,
    /// 保留給日後的欄位，請勿使用。
    #[doc(hidden)]
    pub __more: (),
}

impl Default for Options {
    fn default() -> Self {
        Self {
            picture_dpi: Dpi::D200,
            installed_fonts: None,
            password: None,
            __more: (),
        }
    }
}

/// 一份文件的版面，可寫成 DOCX、ODT 與 Markdown。
#[derive(Debug)]
#[non_exhaustive]
pub struct Prepared {
    pub(crate) pages: Vec<PageLayout>,
    /// 文件主要字級。
    pub(crate) body_size: f32,
    /// 版面引用的圖片，相同內容只有一份。
    pub(crate) pictures: Vec<Picture>,
    /// 以圖片表達或沒有納入的內容，依頁碼排列。
    pub warnings: Vec<Warning>,
}

impl Prepared {
    /// 整頁改為圖片的頁碼，由 1 起算。
    pub fn picture_pages(&self) -> impl Iterator<Item = usize> + '_ {
        self.warnings
            .iter()
            .filter(|warning| warning.cause == WarningCause::PageAsPicture)
            .filter_map(|warning| warning.page)
    }
}

/// 一份文件可編輯文字的字數上限。版面分析需要同時保留所有頁面的文字。
const MAX_GLYPHS: usize = 3_000_000;

/// 沒有以可編輯內容表達的部分，或整份文件的問題。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Warning {
    /// 由 1 起算的頁碼。整份文件的警告為 `None`，並排在最前面。
    pub page: Option<usize>,
    /// 沒有以可編輯內容表達的原因。
    pub cause: WarningCause,
}

/// 內容沒有以可編輯內容表達的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WarningCause {
    /// 整份文件的問題，例如交叉引用損壞而由物件重建，或與權限設定有關。
    Document(content::Warning),
    /// 註解或表單欄位的外觀缺少、過時或無法解譯。
    Appearance(content::Warning),
    /// 檔案的瑕疵影響了這一頁，例如資料損壞、資源不存在或圖片無法解碼。
    Content(content::Warning),
    /// 圖形已轉成圖片，放在原本的位置。獨立的點陣圖不計入。
    #[non_exhaustive]
    Redrawn {
        /// 數量。
        count: usize,
    },
    /// 沒有 Unicode 對照的字形已轉成圖片。
    #[non_exhaustive]
    GlyphsAsPicture {
        /// 數量。
        count: usize,
    },
    /// 字形的形狀不像對應的文字，例如做成字型的標誌，已轉成圖片。
    #[non_exhaustive]
    ShapesAsPicture {
        /// 數量。
        count: usize,
    },
    /// 整頁改為圖片，沒有可編輯的文字。
    PageAsPicture,
    /// 圖形含有無法繪製的內容，沒有納入。
    #[non_exhaustive]
    NotDrawn {
        /// 數量。
        count: usize,
    },
    /// 頁面上看不見的文字，沒有納入。
    #[non_exhaustive]
    HiddenText {
        /// 數量。
        count: usize,
    },
    /// 沒有 Unicode 對照也沒有字形的文字，沒有納入。
    #[non_exhaustive]
    MissingText {
        /// 數量。
        count: usize,
    },
    /// 輸出純文字時，沒有 Unicode 對照的字沒有納入。
    #[non_exhaustive]
    UnmappedText {
        /// 數量。
        count: usize,
    },
}

impl WarningCause {
    /// 解譯一頁時的警告。
    pub(crate) fn of_page(warning: content::Warning) -> Self {
        if warning.cause.is_annotation() {
            Self::Appearance(warning)
        } else {
            Self::Content(warning)
        }
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.cause {
            WarningCause::Document(warning)
            | WarningCause::Appearance(warning)
            | WarningCause::Content(warning) => warning.fmt(f),
            WarningCause::Redrawn { count } => write!(f, "{count} 處圖形以圖片表達"),
            WarningCause::GlyphsAsPicture { count } => {
                write!(f, "{count} 個字形沒有對應的文字，以圖片表達")
            }
            WarningCause::ShapesAsPicture { count } => {
                write!(f, "{count} 個字形的形狀不像對應的文字，以圖片表達")
            }
            WarningCause::PageAsPicture => f.write_str("無法重建為可編輯內容，整頁以圖片表達"),
            WarningCause::NotDrawn { count } => write!(f, "{count} 處圖形無法繪製，未納入"),
            WarningCause::HiddenText { count } => write!(f, "{count} 個看不見的文字未納入"),
            WarningCause::MissingText { count } => {
                write!(f, "{count} 個字元缺少文字對照與字形，未納入")
            }
            WarningCause::UnmappedText { count } => {
                write!(f, "{count} 個字元沒有對應的文字，未納入")
            }
        }
    }
}

/// 分析整份文件。文字、表格與線條盡量保留為可編輯內容，其餘轉成圖片並列出警告。
///
/// 每讀取一頁呼叫一次 `on_progress`。`cancel` 可由其他執行緒設定。
///
/// 檔案的小瑕疵只影響該處，並列於 [`Prepared::warnings`]。無法讀取的頁面以空白頁保留位置。
/// 所有頁面都無法讀取，或任何一頁超過資源上限時，不產生版面。錯誤附有頁碼。
///
/// # Errors
///
/// 解析失敗、所有頁面都無法讀取、超過資源上限或取消。需要密碼時為
/// [`Error::PasswordRequired`]，密碼不符時為 [`Error::IncorrectPassword`]。不需密碼就能開啟，
/// 但權限設定禁止複製內容時為 [`Error::CopyingProhibited`]。
pub fn prepare(
    bytes: &[u8],
    options: &Options,
    cancel: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> Result<Prepared> {
    prepare_within(MAX_TOTAL, bytes, options, cancel, on_progress)
}

/// 與 [`prepare`] 相同，圖片檔合計以 `limit` 位元組為限。
pub(crate) fn prepare_within(
    limit: usize,
    bytes: &[u8],
    options: &Options,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(Progress),
) -> Result<Prepared> {
    let mut pdf = open(bytes, options.password.as_ref(), cancel)?;
    if !pdf.allows_copying() {
        return Err(Error::CopyingProhibited);
    }
    if let Some(fonts) = &options.installed_fonts {
        pdf.use_installed_fonts(Arc::clone(fonts));
    }
    let mut pages = Vec::new();
    let document = pdf.warnings().iter().cloned();
    let mut warnings: Vec<_> = document
        .map(|warning| Warning {
            page: None,
            cause: WarningCause::Document(warning),
        })
        .collect();
    let mut store = Store::new(limit);
    let mut forecast = Forecast::new(limit);
    let mut count = 0_usize;
    let total = pdf.pages().len();
    pages
        .try_reserve_exact(total)
        .map_err(|_| Error::limit("記憶體不足，無法處理這麼多頁"))?;
    let mut unread = Vec::new();
    for page in 1..=total {
        let scene = match pdf.read_scene(page - 1) {
            Err(error) if error.code.is_recoverable() => {
                unread.push(error);
                pdf.blank_scene(page - 1).map_err(Error::read)?
            }
            scene => scene.map_err(Error::read)?,
        };
        let source = Source {
            pdf: &pdf,
            input: bytes,
            scene: &scene,
            dpi: f64::from(options.picture_dpi.value()),
        };
        let (data, causes) = read_page(&source, page, &mut store)?;
        warnings.extend(causes.into_iter().map(|cause| Warning {
            page: Some(page),
            cause,
        }));
        count = count
            .checked_add(data.glyphs.len())
            .filter(|&count| count <= MAX_GLYPHS)
            .ok_or_else(|| Error::limit("整份文件的文字超過 3,000,000 字"))?;
        pages.push(data);
        drop(scene);
        let [copied, used] = store.sizes();
        if forecast.exceeds(&mut pdf, copied, used) {
            return Err(Error::limit(&format!(
                "依前 {page} 頁估計，整份文件（共 {total} 頁）的圖片合計會超過 512 MiB 的上限。\
                 請將 PDF 分割成頁數較少的檔案，再分別轉換"
            )));
        }
        on_progress(Progress::new(page, total));
    }
    if unread.len() == total {
        if let Some(error) = unread.into_iter().next() {
            return Err(Error::read(error));
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let body_size = layout::body_size(&pages);
    let pages = layout::document(pages, body_size);
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    Ok(Prepared {
        pages,
        body_size,
        pictures: store.finish(),
        warnings,
    })
}

fn refused(refusal: &Refusal) -> Option<Error> {
    match refusal {
        Refusal::Cancelled => Some(Error::Cancelled),
        Refusal::Full => Some(Error::limit(
            "文件的圖片合計超過 512 MiB 的上限。請將 PDF 分割成頁數較少的檔案，再分別轉換",
        )),
        Refusal::Unsupported => None,
    }
}

/// 讀取一頁並產生圖片。
fn read_page(
    source: &Source<'_, '_>,
    page: usize,
    store: &mut Store,
) -> Result<(PageData, Vec<WarningCause>)> {
    let mut causes: Vec<_> = source
        .scene
        .warnings
        .iter()
        .cloned()
        .map(WarningCause::of_page)
        .collect();
    let raw = match extract::rust::project(source.scene, Request::Compatibility) {
        Ok(raw) if readable(&raw) => raw,
        Err(code @ (engine::Error::Cancelled | engine::Error::Limit)) => {
            return Err(Error::projection(code, page));
        }
        outcome => {
            if let Some(data) = whole_page(source, store)? {
                causes.push(WarningCause::PageAsPicture);
                let count = store.take_skipped();
                causes.extend((count > 0).then_some(WarningCause::NotDrawn { count }));
                return Ok((data, causes));
            }
            outcome.map_err(|code| Error::projection(code, page))?
        }
    };
    let (hidden, unmapped, lost) = (raw.hidden, raw.unmapped, raw.lost);
    let emblems = raw.emblems;
    let (mut data, regions) = extract::compatibility::project(raw);
    let (mut redrawn, mut missing) = (0, 0);
    for region in regions {
        let glyphs = region.glyphs;
        match source.region(&region, store) {
            Ok((pictures, drawn)) => {
                redrawn += usize::from(drawn && !glyphs && !pictures.is_empty());
                let placement = region.placement;
                // 有標籤的區域不裁切，一定只有一張圖片。
                let mut labels = region.labels;
                let figures = pictures.into_iter().map(|(picture, bbox)| Figure {
                    bbox,
                    picture: Some(picture),
                    labels: std::mem::take(&mut labels),
                    placement,
                    blocks: Vec::new(),
                });
                data.figures.extend(figures);
            }
            Err(refusal) => {
                if let Some(error) = refused(&refusal) {
                    return Err(error);
                }
                missing += 1;
                if !region.labels.is_empty() {
                    // 圖形無法繪製時仍保留其中的文字。
                    data.figures.push(Figure {
                        bbox: region.bounds,
                        picture: None,
                        labels: region.labels,
                        placement: region.placement,
                        blocks: Vec::new(),
                    });
                }
            }
        }
    }
    missing += store.take_skipped();
    causes.extend(
        [
            (redrawn, WarningCause::Redrawn { count: redrawn }),
            (unmapped, WarningCause::GlyphsAsPicture { count: unmapped }),
            (emblems, WarningCause::ShapesAsPicture { count: emblems }),
            (missing, WarningCause::NotDrawn { count: missing }),
            (hidden, WarningCause::HiddenText { count: hidden }),
            (lost, WarningCause::MissingText { count: lost }),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(_, cause)| cause),
    );
    Ok((data, causes))
}

/// 可取出的文字不少於無法對照的字形。
fn readable(raw: &RawPage) -> bool {
    let unreadable = raw.unmapped + raw.lost;
    unreadable < MIN_UNREADABLE || unreadable <= raw.glyphs.len()
}

/// 整頁轉成圖片。無法繪製時為 `None`。
fn whole_page(source: &Source<'_, '_>, store: &mut Store) -> Result<Option<PageData>> {
    let Some([width, height]) = page_size(source.scene) else {
        return Ok(None);
    };
    match source.page(Rect::new(0., 0., width, height), store) {
        Ok((picture, bbox)) => Ok(Some(PageData {
            width,
            height,
            figures: vec![Figure {
                bbox,
                picture: Some(picture),
                labels: Vec::new(),
                placement: Placement::Behind,
                blocks: Vec::new(),
            }],
            ..PageData::default()
        })),
        Err(refusal) => refused(&refusal).map_or(Ok(None), Err),
    }
}

/// 套用旋轉後的頁面尺寸（pt）。
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "先驗證尺寸為有限的正數"
)]
fn page_size(scene: &Scene) -> Option<[f32; 2]> {
    let geometry = scene.geometry;
    let [left, bottom, right, top] = geometry.visible;
    let [x0, y0] = geometry.display([left, bottom]).ok()?;
    let [x1, y1] = geometry.display([right, top]).ok()?;
    let size = [(x1 - x0).abs(), (y1 - y0).abs()];
    size.iter()
        .all(|side| (1. ..=1e6).contains(side))
        .then(|| size.map(|side| side as f32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Block;
    use crate::testing::{assemble, stream};
    use stardust_sea_pdf_engine::Limits;
    use stardust_sea_pdf_engine::content::Event;
    use stardust_sea_pdf_engine::document::PdfDocument;
    use std::fmt::Write as _;

    fn words(pages: &[PageLayout]) -> String {
        let blocks = pages.iter().flat_map(|page| &page.blocks);
        let paragraphs = blocks.filter_map(|block| match block {
            Block::Paragraph(paragraph) => Some(paragraph),
            _ => None,
        });
        let runs = paragraphs.flat_map(|paragraph| &paragraph.runs);
        runs.flat_map(|run| run.text.chars())
            .filter(|ch| !ch.is_whitespace())
            .collect()
    }

    /// 只含一個字形的 TrueType 字型，對應字元「O」。字形由並排的鋸齒形輪廓組成。
    fn emblem_font(contours: u16, points: u16, width: u16) -> Vec<u8> {
        let words = |values: &[u16]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_be_bytes())
                .collect()
        };
        let step = width / contours;
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for contour in 0..contours {
            for point in 0..points {
                // 上緣往右、下緣往左，逐點高低交錯。
                let half = points / 2;
                let along = point.min(points - 1 - point) * (step - 10) / half;
                xs.push(contour * step + along);
                ys.push(if point < half { 600 } else { 0 } + point % 2 * 20);
            }
        }
        let deltas = |values: &[u16]| {
            let previous = std::iter::once(&0).chain(values);
            let pairs = values.iter().zip(previous);
            words(&pairs.map(|(a, b)| a.wrapping_sub(*b)).collect::<Vec<_>>())
        };
        let ends: Vec<_> = (1..=contours).map(|index| index * points - 1).collect();
        let mut glyph = words(&[contours, 0, 0, width, 620]);
        glyph.extend(words(&ends));
        glyph.extend([0, 0]);
        glyph.extend(vec![1; xs.len()]);
        glyph.extend(deltas(&xs));
        glyph.extend(deltas(&ys));
        glyph.resize(glyph.len().next_multiple_of(4), 0);
        let size = u16::try_from(glyph.len()).expect("字形大小");
        let mut head = words(&[1, 0, 1, 0, 0, 0, 0x5f0f, 0x3cf5, 0, 1000]);
        head.resize(54, 0);
        head[51] = 1;
        let mut hhea = words(&[1, 0, 800, 0, 0, width]);
        hhea.resize(36, 0);
        hhea[35] = 1;
        let mut maxp = words(&[1, 0, 2, contours * points, contours]);
        maxp.resize(32, 0);
        // 格式 4，只有「O」一個字元。
        let mut cmap = words(&[0, 1, 3, 1, 0, 12, 4, 32, 0, 4, 4, 1, 0]);
        cmap.extend(words(&[0x4f, 0xffff, 0, 0x4f, 0xffff, 0xffb2, 1, 0, 0]));
        let tables = [
            (b"cmap", cmap),
            (b"glyf", glyph),
            (b"head", head),
            (b"hhea", hhea),
            (b"hmtx", words(&[width, 0, 0])),
            (b"loca", words(&[0, 0, 0, 0, 0, size])),
            (b"maxp", maxp),
        ];
        let mut font = words(&[1, 0, 7, 64, 2, 48]);
        let mut data = Vec::new();
        for (tag, table) in tables {
            let offset = u32::try_from(12 + 16 * 7 + data.len()).expect("位移");
            let length = u32::try_from(table.len()).expect("長度");
            font.extend(tag);
            font.extend([0; 4]);
            font.extend(offset.to_be_bytes());
            font.extend(length.to_be_bytes());
            data.extend(table);
            data.resize(data.len().next_multiple_of(4), 0);
        }
        font.extend(data);
        font
    }

    /// 整個標誌做成一個字形時保留為圖片。一般字形與裝飾性文字不受影響。
    #[test]
    fn emblems_drawn_as_one_letter_become_pictures() {
        let run = |contours, points, width: u16| {
            let font = emblem_font(contours, points, width);
            let entries = format!("/Length1 {}", font.len());
            let pdf = assemble(&[
                b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
                  /Resources << /Font << /F 5 0 R >> >> >>"
                    .to_vec(),
                stream("", b"BT /F 20 Tf 20 100 Td (O) Tj ET"),
                format!(
                    "<< /Type /Font /Subtype /TrueType /BaseFont /Emblem /FirstChar 79 \
                     /LastChar 79 /Widths [{width}] /Encoding /WinAnsiEncoding /FontDescriptor \
                     << /Type /FontDescriptor /FontName /Emblem /Flags 32 /Ascent 800 \
                     /Descent 0 /FontFile2 6 0 R >> >>"
                )
                .into_bytes(),
                stream(&entries, &font),
            ]);
            let cancel = AtomicBool::new(false);
            let document = prepare(&pdf, &Options::default(), &cancel, |_| {}).expect("版面");
            let causes = document.warnings.into_iter().map(|warning| warning.cause);
            let shown = (words(&document.pages), document.pictures.len());
            (shown, causes.collect::<Vec<_>>())
        };
        let emblem = WarningCause::ShapesAsPicture { count: 1 };
        assert_eq!(run(10, 20, 4000), ((String::new(), 1), vec![emblem]));
        // 寬度與一般字母相近、輪廓很少，或輪廓很簡單。
        for (contours, points, width) in [(10, 20, 1000), (3, 64, 4000), (10, 4, 4000)] {
            let text = (("O".to_owned(), 0), Vec::new());
            assert_eq!(
                run(contours, points, width),
                text,
                "{contours} {points} {width}"
            );
        }
    }

    /// 註解與表單的文字保留，圖形轉成圖片，無法產生外觀的欄位列為警告。
    #[test]
    fn form_text_is_included_and_the_rest_is_reported() {
        const FONT: &str = "/Resources << /Font << /F 5 0 R >> >>";
        let form = |content: &str| {
            let entries = format!("/Subtype /Form /BBox [0 0 100 20] {FONT}");
            stream(&entries, content.as_bytes())
        };
        let text = "BT /F 10 Tf 2 5 Td";
        let annotation = |entries: &str, y: u16, object: u8| {
            format!(
                "<< {entries} /Rect [20 {y} 120 {}] /AP << /N {object} 0 R >> >> ",
                y + 20
            )
        };
        let annots = [
            annotation("/Subtype /Widget /FT /Tx /V (Name)", 150, 6),
            annotation("/Subtype /Highlight", 120, 7),
            annotation("/Subtype /Stamp", 90, 8),
            annotation("/Subtype /FreeText", 60, 9),
            // 沒有外觀的欄位由值產生，密碼只有遮罩符號。
            "<< /Subtype /Widget /FT /Tx /Ff 8192 /V (secret) /Rect [20 30 120 50] >>".to_owned(),
            "<< /Subtype /Widget /FT /Btn /Ff 65536 /MK << /CA (Push) >> /Rect [20 5 120 25] >>"
                .to_owned(),
        ];
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R {FONT} \
             /Annots [{}] >>",
            annots.concat()
        );
        let pdf = assemble(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
            page.into_bytes(),
            stream("", b"BT /F 10 Tf 20 180 Td (Page) Tj ET"),
            b"<< /Type /Font /Subtype /TrueType /BaseFont /Synthetic /FirstChar 0 /LastChar 0 \
              /Widths [0] /Encoding /WinAnsiEncoding /FontDescriptor << /Type /FontDescriptor \
              /FontName /Synthetic /Flags 32 /Ascent 800 /Descent -200 /MissingWidth 500 >> >>"
                .to_vec(),
            form(&format!(
                "0 0 100 20 re S /Tx BMC q {text} (Name) Tj ET Q EMC"
            )),
            form("1 1 0 rg 0 0 100 20 re f"),
            form(&format!("0 0 m 50 20 l 100 0 l h W n {text} (Clip) Tj ET")),
            form(&format!("1 0 0 rg {text} (Memo) Tj ET")),
        ]);
        let document =
            prepare(&pdf, &Options::default(), &AtomicBool::new(false), |_| {}).expect("版面");
        assert_eq!(words(&document.pages), "PageNameClipMemo******");
        let texts = document.warnings.iter().map(|warning| {
            assert_eq!(warning.page, Some(1));
            warning.to_string()
        });
        assert_eq!(
            texts.collect::<Vec<_>>(),
            [
                "1 個按鈕、核取或單選欄位有可見內容但檔案沒有提供外觀，未畫出",
                "2 處圖形以圖片表達",
            ]
        );
    }

    /// 預設隱藏的圖層不進入 DOCX，其餘照常納入。
    #[test]
    fn hidden_layers_are_left_out() {
        let content = b"BT /F 10 Tf 20 180 Td (Page) Tj ET \
            /OC /Off BDC 0 0 9 9 re f BT /F 10 Tf 20 150 Td (Draft) Tj ET EMC \
            /OC /On BDC BT /F 10 Tf 20 120 Td (Shown) Tj ET EMC";
        let pdf = assemble(&[
            b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R 7 0 R] \
              /D << /OFF [7 0 R] >> >> >>"
                .to_vec(),
            b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << \
              /Font << /F 5 0 R >> /Properties << /On 6 0 R /Off 7 0 R >> >> >>"
                .to_vec(),
            stream("", content),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
            b"<< /Type /OCG /Name (On) >>".to_vec(),
            b"<< /Type /OCG /Name (Off) >>".to_vec(),
        ]);
        let mut seen = Vec::new();
        let cancel = AtomicBool::new(false);
        let document = prepare(&pdf, &Options::default(), &cancel, |progress| {
            seen.push(progress);
        })
        .expect("版面");
        assert_eq!(words(&document.pages), "PageShown");
        assert_eq!(document.warnings, []);
        assert_eq!(seen, [Progress::new(1, 1)]);
    }

    /// 遮罩與圖樣磚的內容放在頁面之外，由使用者引用，畫區域時不可略過。
    #[test]
    fn redrawn_areas_match_the_page() {
        let form = |entries: &str, content: &str| {
            let entries = format!("/Subtype /Form /BBox [0 0 100 100] {entries}");
            stream(&entries, content.as_bytes())
        };
        let group = "/Group << /S /Transparency /CS /DeviceGray >>";
        let masked = "0 0 1 rg 0 0 100 100 re f /M gs /White Do";
        let tiled = "0 0 1 rg 0 0 100 100 re f /Pattern cs /Tile scn 20 20 60 60 re f";
        for (content, kind) in [
            (masked, "Luminosity"),
            (masked, "Alpha"),
            (tiled, "Luminosity"),
        ] {
            let pdf = assemble(&[
                b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R \
                  /Resources << /XObject << /White 5 0 R >> /Pattern << /Tile 8 0 R >> \
                  /ExtGState << /M 7 0 R >> >> >>"
                    .to_vec(),
                stream("", content.as_bytes()),
                form(group, "1 g 10 45 m 90 60 l 90 70 l 10 55 l f"),
                form(group, "1 g 30 20 50 60 re f"),
                format!("<< /SMask << /S /{kind} /G 6 0 R >> >>").into_bytes(),
                stream(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                     /XStep 10 /YStep 10 /Resources << >>",
                    b"1 0 0 rg 2 2 5 5 re f",
                ),
            ]);
            let cancel = AtomicBool::new(false);
            let mut document =
                PdfDocument::open(&pdf, Limits::default(), &cancel).expect("合成 PDF");
            let scene = document.read_scene(0).expect("場景");
            let raw = extract::rust::project(&scene, Request::Compatibility).expect("投影");
            let (_, regions) = extract::compatibility::project(raw);
            let source = Source {
                pdf: &document,
                input: &pdf,
                scene: &scene,
                dpi: 144.,
            };
            let mut store = Store::new(MAX_TOTAL);
            assert_eq!(regions.len(), 1);
            let (parts, _) = source.region(&regions[0], &mut store).expect("區域");
            let [(part, bounds)] = parts[..] else {
                panic!("{content} {kind}：應為一張圖片");
            };
            let (page, _) = source.page(bounds, &mut store).expect("頁面");
            assert_eq!(part, page, "{content} {kind}：像素相同時只保留一份");
        }
    }

    /// 還原逐列濾鏡後的寬、高與 RGBA8。
    fn decode(png: &[u8]) -> ([usize; 2], Vec<u8>) {
        let number = |at: usize| -> usize {
            let bytes = png[at..at + 4].try_into().expect("邊長");
            u32::from_be_bytes(bytes).try_into().expect("邊長")
        };
        let size = [number(16), number(20)];
        let start = png
            .windows(4)
            .position(|part| part == b"IDAT")
            .expect("資料")
            + 4;
        let mut raw = Vec::new();
        let mut decoder = flate2::read::ZlibDecoder::new(&png[start..]);
        std::io::Read::read_to_end(&mut decoder, &mut raw).expect("解壓");
        let stride = size[0] * 4;
        let mut pixels: Vec<u8> = Vec::new();
        for (y, row) in raw.chunks_exact(stride + 1).enumerate() {
            for (x, value) in row[1..].iter().enumerate() {
                let at = |dx: usize, dy: usize| match (x.checked_sub(dx), y.checked_sub(dy)) {
                    (Some(x), Some(y)) => i32::from(pixels[y * stride + x]),
                    _ => 0,
                };
                let (left, up, corner) = (at(4, 0), at(0, 1), at(4, 1));
                let predicted = match row[0] {
                    1 => left,
                    2 => up,
                    4 => {
                        let near = |value: i32| (left + up - corner - value).abs();
                        [left, up, corner]
                            .into_iter()
                            .min_by_key(|value| near(*value))
                            .expect("三個候選")
                    }
                    _ => 0,
                };
                pixels.push(value.wrapping_add(u8::try_from(predicted).expect("位元組")));
            }
        }
        (size, pixels)
    }

    /// 分開輸出的圖片合成到白底後，與整張繪製的像素相同，空白處不輸出。
    #[test]
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "測試座標為小的正數"
    )]
    fn distant_shapes_are_split_without_changing_pixels() {
        let mut content = String::from("BT /F 10 Tf 200 350 Td (Text) Tj ET /G gs\n");
        for row in 0..65_u32 {
            for (column, x) in [20_u32, 27, 370, 377].into_iter().enumerate() {
                let y = 20 + row * 10 + row / 40 * 60;
                let red = f64::from(row) / 65.;
                let step = f64::from(u32::try_from(column).expect("欄")) / 4.;
                writeln!(
                    content,
                    "{red:.2} {step} 0.5 rg {x} {y} m {} {y} l {x} {} l f",
                    x + 3,
                    y + 3
                )
                .expect("字串");
            }
        }
        let pdf = assemble(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 760] /Contents 4 0 R /Resources \
              << /ExtGState << /G << /ca 0.6 >> >> /Font << /F 5 0 R >> >> >>"
                .to_vec(),
            stream("", content.as_bytes()),
            b"<< /Type /Font /Subtype /TrueType /BaseFont /Synthetic /FirstChar 0 /LastChar 0 \
              /Widths [0] /Encoding /WinAnsiEncoding /FontDescriptor << /Type /FontDescriptor \
              /FontName /Synthetic /Flags 32 /Ascent 800 /Descent -200 /MissingWidth 500 >> >>"
                .to_vec(),
        ]);
        let cancel = AtomicBool::new(false);
        let mut document = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("合成 PDF");
        let scene = document.read_scene(0).expect("場景");
        let raw = extract::rust::project(&scene, Request::Compatibility).expect("投影");
        let (_, regions) = extract::compatibility::project(raw);
        assert_eq!(regions.len(), 1);
        let source = Source {
            pdf: &document,
            input: &pdf,
            scene: &scene,
            dpi: 144.,
        };
        let mut store = Store::new(MAX_TOTAL);
        let (parts, _) = source.region(&regions[0], &mut store).expect("區域");
        assert_eq!(parts.len(), 4, "左右兩欄，各有一段較大的間距");

        let texts: Vec<_> = (scene.events.iter())
            .map(|event| matches!(event, Event::Text(_)))
            .collect();
        let area = engine::candidate::Area {
            bounds: [0., 0., 400., 760.],
            dpi: 144.,
            skip: &texts,
        };
        let (whole, _) = document.render_area(&scene, &area).expect("整頁");
        let [width, height] = whole.size();
        let mut merged = vec![[255_u8; 3]; width * height];
        let pictures = store.finish();
        let mut covered = 0;
        for (index, bbox) in parts {
            let ([w, h], pixels) = decode(&pictures[index].data);
            covered += w * h;
            let (left, top) = (
                (bbox.x0 * 2.).round() as usize,
                (bbox.y0 * 2.).round() as usize,
            );
            for (at, pixel) in pixels.chunks_exact(4).enumerate() {
                let alpha = u32::from(pixel[3]);
                let target = &mut merged[(top + at / w) * width + left + at % w];
                for (channel, value) in target.iter_mut().zip(pixel) {
                    let mixed = (u32::from(*value) * alpha + 255 * (255 - alpha) + 127) / 255;
                    *channel = u8::try_from(mixed).expect("位元組");
                }
            }
            assert!(h < height);
        }
        assert!(covered * 8 < width * height, "{covered}");
        for (y, row) in merged.chunks_exact(width).enumerate() {
            for (x, (got, want)) in row.iter().zip(whole.over_white(y).expect("列")).enumerate() {
                // 直通 alpha 還原時最多差一階。
                let same = got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1);
                assert!(same, "{x},{y}：{got:?} {want:?}");
            }
        }
    }

    #[test]
    fn identity_v_survives_scene_projection_layout_and_docx() {
        let pdf =
            include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
        let cancel = AtomicBool::new(false);
        let scene = PdfDocument::open(pdf, Limits::default(), &cancel)
            .expect("合成垂直 PDF")
            .read_scene(0)
            .expect("垂直文字 Scene");
        for (event, y) in scene.events.iter().zip([192., 181., 171.]) {
            let Event::Text(text) = event else {
                panic!("預期垂直字形")
            };
            assert_eq!(text.cluster.code, [0, 42]);
            assert_eq!(text.cluster.cid, Some(42));
            assert_eq!(text.outline.as_ref().expect("CFF 輪廓").gid, 1);
            assert_eq!(text.origin, [96., y]);
            assert_eq!(text.cluster.text, "漢");
            assert!((text.cluster.advance_pt - 10.).abs() < 1e-9);
        }
        assert_eq!(scene.events.len(), 3);
        let raw = extract::rust::project(&scene, Request::Compatibility).expect("相容投影");
        assert_eq!(raw.glyphs.len(), 3);
        let document = prepare(pdf, &Options::default(), &cancel, |_| {}).expect("產品相容入口");
        assert_eq!(words(&document.pages), "漢漢漢");
        let docx =
            crate::writer::docx::write(&document, Vec::new(), &cancel).expect("垂直文字輸出 DOCX");
        assert!(docx.starts_with(b"PK\x03\x04"));
    }

    /// 公開的空白與範例表格，確認頁數與表格數。
    #[test]
    #[ignore = "以 STARDUST_BASELINE 指定六份基準檔的資料夾"]
    fn baseline_forms_keep_their_tables() {
        let root = std::env::var_os("STARDUST_BASELINE").expect("STARDUST_BASELINE");
        for (name, pages, tables) in [
            ("填表範例(贈與稅).pdf", 1, 1),
            ("減免房屋稅申報書(填寫範例).pdf", 2, 3),
            ("減免房屋稅申報書(空白書表).pdf", 2, 3),
            ("空白書表(中英並列).pdf", 1, 1),
            // 第 3 頁的表格接續第 2 頁，合併成一張。
            ("遺產稅延期申報申請書(中英文併列).pdf", 3, 2),
            ("遺產稅案件委任書(中英併列).pdf", 1, 0),
        ] {
            let bytes = std::fs::read(std::path::Path::new(&root).join(name)).expect("基準檔");
            let cancel = AtomicBool::new(false);
            let document = prepare(&bytes, &Options::default(), &cancel, |_| {}).expect("版面");
            let blocks = document.pages.iter().flat_map(|page| &page.blocks);
            let count = blocks
                .filter(|block| matches!(block, Block::Table(_)))
                .count();
            assert_eq!((document.pages.len(), count), (pages, tables), "{name}");
        }
    }
}
