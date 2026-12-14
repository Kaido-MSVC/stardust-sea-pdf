//! 以相容模式分析整份文件。

use std::sync::atomic::{AtomicBool, Ordering};

use pdfword_engine::document::PdfDocument;
use pdfword_engine::{Limits, Request};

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
