//! 以相容模式分析整份文件。

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use stardust_sea_pdf_engine::content::{self, AnnotationKind};
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Limits, Request};

use crate::error::{Error, Progress, Result};
use crate::model::PageLayout;
use crate::{extract, layout};

/// 一份文件的版面。
#[derive(Debug)]
#[non_exhaustive]
pub struct Prepared {
    pub pages: Vec<PageLayout>,
    /// 文件主要字級。
    pub body_size: f32,
    /// 沒有納入的註解與表單欄位，依頁碼排列。
    pub warnings: Vec<Warning>,
}

/// 一頁內沒有完整納入的內容。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Warning {
    /// 由 1 起算的頁碼。
    pub page: usize,
    pub cause: WarningCause,
}

/// 內容沒有完整納入的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WarningCause {
    /// 註解或表單欄位的外觀缺少、過時或無法解譯。
    Appearance(content::Warning),
    /// 內容無法以文字表達，例如圖形。
    NotText { kind: AnnotationKind, count: usize },
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.cause {
            WarningCause::Appearance(warning) => warning.fmt(f),
            WarningCause::NotText { kind, count } => {
                write!(f, "{count} 個{kind}的內容無法以文字表達，未納入 DOCX")
            }
        }
    }
}

/// 產生相容頁面版面與文件主要字級。註解與表單欄位只納入文字。
///
/// 每讀取一頁呼叫一次 `on_progress`。`cancel` 可由其他執行緒設定。
///
/// 任何一頁失敗時不產生版面，以免輸出缺頁的文件。錯誤附有頁碼。
///
/// # Errors
///
/// 視覺內容無法可靠投影、解析失敗、超限或取消。
pub fn prepare(
    bytes: &[u8],
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(Progress),
) -> Result<Prepared> {
    let mut pdf = PdfDocument::open(bytes, Limits::default(), cancel)?;
    let mut pages = Vec::new();
    let mut warnings = Vec::new();
    let mut count = 0_usize;
    let total = pdf.pages().len();
    pages
        .try_reserve_exact(total)
        .map_err(|_| Error::limit("無法配置頁面空間"))?;
    for page in 1..=total {
        let error = |code| Error::projection(code, page);
        let scene = pdf.read_scene(page - 1)?;
        let mut raw = extract::rust::project(&scene, Request::Compatibility).map_err(error)?;
        let omitted =
            extract::rust::annotations(&scene, Request::Compatibility, &mut raw).map_err(error)?;
        let appearances = scene.warnings.iter().cloned().map(WarningCause::Appearance);
        let omitted = omitted
            .into_iter()
            .map(|(kind, count)| WarningCause::NotText { kind, count });
        warnings.extend(
            appearances
                .chain(omitted)
                .map(|cause| Warning { page, cause }),
        );
        drop(scene);
        let data = extract::compatibility::project(raw).map_err(error)?;
        count = count
            .checked_add(data.glyphs.len())
            .filter(|&count| count <= 1_000_000)
            .ok_or_else(|| Error::limit("文件字形超出上限"))?;
        pages.push(data);
        on_progress(Progress::new(page, total));
    }
    let body_size = layout::body_size(&pages);
    let running = layout::running_lines(&pages);
    let mut result = Vec::new();
    result
        .try_reserve_exact(pages.len())
        .map_err(|_| Error::limit("無法配置版面空間"))?;
    for page in pages {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        result.push(layout::analyze_with(&page, body_size, &running));
    }
    layout::merge_across_pages(&mut result);
    Ok(Prepared {
        pages: result,
        body_size,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Block;
    use crate::testing::{assemble, stream};
    use stardust_sea_pdf_engine::content::Event;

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

    /// 表單文字納入 DOCX，只有圖形、裁切不明與沒有外觀的註解列為警告。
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
            "<< /Subtype /Widget /FT /Tx /V (secret) /Rect [20 30 120 50] >>".to_owned(),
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
        let document = prepare(&pdf, &AtomicBool::new(false), |_| {}).expect("版面");
        assert_eq!(words(&document.pages), "PageNameMemo");
        let texts = document.warnings.iter().map(|warning| {
            assert_eq!(warning.page, 1);
            warning.to_string()
        });
        assert_eq!(
            texts.collect::<Vec<_>>(),
            [
                "1 個文字欄位有可見內容但檔案沒有提供外觀，未畫出",
                "1 個螢光筆（Highlight）的內容無法以文字表達，未納入 DOCX",
                "1 個印章（Stamp）的內容無法以文字表達，未納入 DOCX",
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
        let document = prepare(&pdf, &cancel, |progress| seen.push(progress)).expect("版面");
        assert_eq!(words(&document.pages), "PageShown");
        assert_eq!(document.warnings, []);
        assert_eq!(seen, [Progress::new(1, 1)]);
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
        let Prepared {
            pages, body_size, ..
        } = prepare(pdf, &cancel, |_| {}).expect("產品相容入口");
        assert_eq!(words(&pages), "漢漢漢");
        let docx = crate::writer::write_docx(&pages, body_size, Vec::new(), &cancel)
            .expect("垂直文字輸出 DOCX");
        assert!(docx.starts_with(b"PK\x03\x04"));
    }
}
