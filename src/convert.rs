//! 以相容模式分析整份文件。

use std::sync::atomic::{AtomicBool, Ordering};

use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Limits, Request};

use crate::model::PageLayout;
use crate::{extract, layout};

/// 產生相容頁面版面與文件主要字級。
///
/// # Errors
///
/// 視覺內容無法可靠投影、解析失敗、超限或取消。
pub fn prepare(bytes: &[u8], cancel: &AtomicBool) -> Result<(Vec<PageLayout>, f32), String> {
    let mut pdf = PdfDocument::open(bytes, Limits::default(), cancel).map_err(|e| e.to_string())?;
    let mut pages = Vec::new();
    let mut count = 0_usize;
    pages
        .try_reserve_exact(pdf.pages().len())
        .map_err(|_| "無法配置頁面空間")?;
    for index in 0..pdf.pages().len() {
        let error = |code| format!("第 {} 頁相容投影失敗（{code:?}）", index + 1);
        let scene = pdf.read_scene(index).map_err(|e| e.to_string())?;
        let raw = extract::rust::project(&scene, Request::Compatibility).map_err(error)?;
        drop(scene);
        let data = extract::compatibility::project(raw).map_err(error)?;
        count = count
            .checked_add(data.glyphs.len())
            .filter(|&count| count <= 1_000_000)
            .ok_or("文件字形超出上限")?;
        pages.push(data);
    }
    let body_size = layout::body_size(&pages);
    let running = layout::running_lines(&pages);
    let mut result = Vec::new();
    result
        .try_reserve_exact(pages.len())
        .map_err(|_| "無法配置版面空間")?;
    for page in pages {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消".into());
        }
        result.push(layout::analyze_with(&page, body_size, &running));
    }
    layout::merge_across_pages(&mut result);
    Ok((result, body_size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stardust_sea_pdf_engine::content::Event;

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
        let (pages, size) = prepare(pdf, &cancel).expect("產品相容入口");
        let chars: String = pages[0]
            .blocks
            .iter()
            .flat_map(|block| match block {
                crate::model::Block::Paragraph(paragraph) => paragraph.runs.as_slice(),
                _ => &[],
            })
            .flat_map(|run| run.text.chars())
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert_eq!(chars, "漢漢漢");
        let docx = crate::writer::write_docx(&pages, size, Vec::new(), &cancel)
            .expect("垂直文字輸出 DOCX");
        assert!(docx.starts_with(b"PK\x03\x04"));
    }
}
