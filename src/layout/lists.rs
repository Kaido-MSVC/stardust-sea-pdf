//! 把連續的項目轉為原生清單。

use crate::model::{Block, Marker, PageLayout, Paragraph, Run, RunKind};

/// 同一清單的項目左緣容許的差距（pt）。
const ALIGNED: f32 = 2.;

/// 至少兩個連續、縮排相同且編號遞增的項目才視為清單，其餘保留原文。
pub(crate) fn apply(pages: &mut [PageLayout]) {
    let mut paragraphs: Vec<Option<&mut Paragraph>> = Vec::new();
    for block in pages.iter_mut().flat_map(|page| &mut page.blocks) {
        paragraphs.push(match block {
            Block::Paragraph(paragraph) => Some(paragraph),
            _ => None,
        });
    }
    let mut lists = 0;
    let mut start = 0;
    while start < paragraphs.len() {
        let mut end = start + 1;
        while end < paragraphs.len()
            && follows(paragraphs[end - 1].as_deref(), paragraphs[end].as_deref())
        {
            end += 1;
        }
        let items = &mut paragraphs[start..end];
        if items.len() >= 2 {
            for paragraph in items.iter_mut().flatten() {
                native(paragraph, lists);
            }
            lists += 1;
        } else {
            for paragraph in items.iter_mut().flatten() {
                paragraph.list = None;
            }
        }
        start = end;
    }
}

fn left(paragraph: &Paragraph) -> f32 {
    paragraph.origin + paragraph.indent_left + paragraph.indent_first
}

fn follows(previous: Option<&Paragraph>, next: Option<&Paragraph>) -> bool {
    let (Some(previous), Some(next)) = (previous, next) else {
        return false;
    };
    let (Some(a), Some(b)) = (previous.list, next.list) else {
        return false;
    };
    let continues = match (a.marker, b.marker) {
        (Marker::Bullet(a), Marker::Bullet(b)) => a == b,
        (
            Marker::Number { value, suffix },
            Marker::Number {
                value: next,
                suffix: other,
            },
        ) => suffix == other && value + 1 == next,
        _ => false,
    };
    continues && (left(previous) - left(next)).abs() <= ALIGNED
}

/// 移除文字中的標記，改以凸排表示。
fn native(paragraph: &mut Paragraph, list: usize) {
    let Some(item) = &mut paragraph.list else {
        return;
    };
    item.list = list;
    let marker_x = paragraph.origin + paragraph.indent_left + paragraph.indent_first;
    // 單行項目沒有續行可參考，以標記後的文字為準。
    let text_x = if paragraph.lines > 1 && paragraph.indent_first < -1. {
        paragraph.origin + paragraph.indent_left
    } else {
        item.text_x.unwrap_or(marker_x)
    };
    if paragraph.lines == 1 || paragraph.indent_first < -1. {
        paragraph.indent_left = (text_x - paragraph.origin).max(0.);
        paragraph.indent_first = (marker_x - text_x).min(0.);
    }
    let mut left = item.chars;
    // 標記與內容之間的定位點由凸排取代。
    let after = paragraph.runs.iter().position(Run::is_tab);
    if let Some(tab) = after {
        let before = paragraph.runs[..tab].iter();
        if before
            .map(|run| run.text.trim_end().chars().count())
            .sum::<usize>()
            == left
        {
            paragraph.runs.remove(tab);
        }
    }
    for run in &mut paragraph.runs {
        if run.kind != RunKind::Text {
            break;
        }
        let kept: String = run.text.chars().skip(left).collect();
        left = left.saturating_sub(run.text.chars().count());
        run.text = kept;
        if left == 0 {
            let trimmed = run.text.trim_start();
            if !trimmed.is_empty() {
                run.text = trimmed.to_owned();
                break;
            }
            run.text.clear();
        }
    }
    paragraph
        .runs
        .retain(|run| run.kind != RunKind::Text || !run.text.is_empty());
}
