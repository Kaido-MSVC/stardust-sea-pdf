//! 依 PDF 座標決定區塊的垂直間距，並接續跨頁的段落與表格。

use super::blocks;
use crate::model::{Align, Block, PageLayout, Paragraph, Table, VMerge};

/// 固定行高中基線以上的比例。Word 與 `LibreOffice` 相同。
const ASCENT: f32 = 0.8;

/// 沒有固定行高時的估計行高。
fn line_height(paragraph: &Paragraph) -> f32 {
    paragraph.line_height.unwrap_or(1.2 * paragraph.size)
}

/// 區塊的頂端與高度。
pub fn extent(block: &Block) -> (f32, f32) {
    match block {
        // 圖片段落以上下緣記錄位置。
        Block::Paragraph(p) if p.lines == 0 => (p.baselines[0], p.baselines[1] - p.baselines[0]),
        Block::Paragraph(p) => {
            let height = line_height(p);
            let lines = f32::from(u16::try_from(p.lines).unwrap_or(u16::MAX));
            let span = p.baselines[1] - p.baselines[0] + height;
            // 行內圖片下方仍有一般文字的下緣。
            let pictures = p.line_height.is_none();
            let descent = if pictures { (1. - ASCENT) * height } else { 0. };
            (
                p.baselines[0] - ASCENT * height,
                (lines * height).max(span.min(lines * height * 2.)) + descent,
            )
        }
        Block::Table(table) => (table.bbox.y0, table.bbox.height() + growth(table)),
        Block::Separator(separator) => {
            let width = separator.ruling.line.width.max(1.);
            (separator.ruling.y0 - width / 2., width)
        }
    }
}

/// 內容比列高長時，表格會撐高的距離。後面的區塊縮短段前距，維持原本的位置。
fn growth(table: &Table) -> f32 {
    let height = |p: &Paragraph| {
        let lines = f32::from(u16::try_from(p.lines).unwrap_or(u16::MAX));
        let line = p.line_height.filter(|_| p.lines > 0)?;
        Some(p.space_before + lines * line + p.space_after)
    };
    let rows = table.rows.iter().map(|row| {
        // 合併多列的儲存格與沒有固定行高的內容無法估計。
        let cells = row.cells.iter().filter(|cell| cell.vmerge == VMerge::None);
        let heights = cells.filter_map(|cell| cell.paragraphs.iter().map(height).sum());
        (heights.fold(0_f32, f32::max) - row.height).max(0.)
    });
    rows.sum()
}

/// 第一個區塊的頂端。
pub fn top(blocks: &[Block]) -> Option<f32> {
    blocks.first().map(|block| extent(block).0)
}

/// 頁首或頁尾段落的上下緣。
pub fn span(paragraphs: &[Paragraph]) -> Option<(f32, f32)> {
    paragraphs
        .iter()
        .map(|p| {
            let height = line_height(p);
            (
                p.baselines[0] - ASCENT * height,
                p.baselines[1] + (1. - ASCENT) * height,
            )
        })
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

/// 內容的排列方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Single,
    /// 多欄依序接成單欄，後一欄會回到上方。
    Columns,
}

/// 由 `start` 起依序決定段前距與段後距，使區塊落在原本的高度。
pub fn arrange(blocks: &mut [Block], start: f32, flow: Flow) {
    let mut cursor = start;
    for index in 0..blocks.len() {
        let (mut top, mut height) = extent(&blocks[index]);
        let mut gap = top - cursor;
        let mut before = gap.max(0.);
        if let Block::Paragraph(p) = &mut blocks[index] {
            if flow == Flow::Columns && gap < -2. * line_height(p) {
                // 換到下一欄的上方，改用一般段距。
                before = 0.5 * p.size;
                cursor = top - before;
            } else if gap < 0. && (p.lines == 1 || gap < -3.) {
                // 緊鄰的段落縮小行高，避免累積誤差。
                if let Some(value) = p.line_height {
                    p.line_height = Some((value + gap / ASCENT).max(p.size));
                    (top, height) = extent(&blocks[index]);
                    gap = top - cursor;
                    before = gap.max(0.);
                }
            }
        } else if flow == Flow::Columns && gap < -20. {
            before = 6.;
            cursor = top - before;
        }
        let (previous, rest) = blocks.split_at_mut(index);
        match &mut rest[0] {
            Block::Paragraph(p) => p.space_before = before,
            Block::Separator(separator) => separator.space_before = before,
            Block::Table(table) => {
                if let Some(Block::Paragraph(p)) = previous.last_mut() {
                    p.space_after = before;
                    table.space_before = 0.;
                } else {
                    table.space_before = before;
                }
            }
        }
        cursor += before + height;
    }
}

/// 段落或表格跨頁時，把下一頁開頭的延續部分接回上一頁。
pub fn merge_across_pages(pages: &mut [PageLayout]) {
    let mut target = 0;
    let mut endings: Vec<Option<f32>> = pages.iter().map(ending).collect();
    for i in 1..pages.len() {
        let (before, after) = pages.split_at_mut(i);
        let (previous, next) = (&mut before[target], &mut after[0]);
        // 固定位置的圖片必須留在原本的頁面。
        if next.floats.is_empty()
            && (join_paragraph(previous, next, endings[target]) || join_table(previous, next))
        {
            next.continues = true;
            // 整頁都屬於同一段時，由這一頁的結尾決定是否繼續。
            endings[target] = endings[i];
        }
        if !next.blocks.is_empty() || !next.continues {
            target = i;
        }
    }
}

/// 頁首與頁尾之間的高度，`part` 為由上往下的比例。
fn level(page: &PageLayout, part: f32) -> f32 {
    let bottom = if page.footer_top > 0. {
        page.footer_top
    } else {
        page.height
    };
    page.header_bottom + part * (bottom - page.header_bottom)
}

/// 最後一段接近內文區底部時，末行右側空出的寬度。
fn ending(page: &PageLayout) -> Option<f32> {
    match page.blocks.last() {
        Some(Block::Paragraph(p)) if p.baselines[1] >= level(page, 0.75) => page.slack,
        _ => None,
    }
}

/// 末行寫滿可用的寬度，而且兩頁的行寬相近。
fn filled(slack: f32, prev: &Paragraph, first: &Paragraph) -> bool {
    let (last, next) = (prev.reach, first.reach);
    // 不齊右的文字，以放不下下一個詞為準。
    let word = next.first_word + 0.3 * first.size;
    let full = slack <= 2.5 * prev.size || (slack < word && slack <= 0.3 * last.last_width);
    full && last.last_width >= 0.6 * next.widest
}

/// `slack` 見 [`ending`]。位置或寬度沒有依據時不接續。
fn join_paragraph(previous: &mut PageLayout, next: &mut PageLayout, slack: Option<f32>) -> bool {
    let Some(slack) = slack else { return false };
    let opening = level(next, 0.25);
    let start = next.content.y0;
    let (Some(Block::Paragraph(prev)), Some(Block::Paragraph(first))) =
        (previous.blocks.last_mut(), next.blocks.first())
    else {
        return false;
    };
    let ends_sentence = prev
        .runs
        .iter()
        .rev()
        .find_map(|r| r.text.trim_end().chars().last())
        .is_none_or(|c| "。．.！!？?：:；;」』）)".contains(c));
    let flows = |p: &Paragraph| {
        p.heading.is_none() && p.lines > 0 && matches!(p.align, Align::Left | Align::Justify)
    };
    let continues = flows(prev)
        && flows(first)
        && first.list.is_none()
        && !ends_sentence
        && (prev.size - first.size).abs() < 0.5
        && first.indent_first <= 1.0
        && first.baselines[0] <= opening
        && first.baselines[0] - start <= 2. * line_height(first)
        && filled(slack, prev, first);
    if !continues {
        return false;
    }
    let Block::Paragraph(first) = next.blocks.remove(0) else {
        return false;
    };
    blocks::append_runs(&mut prev.runs, &first.runs);
    prev.align = first.align;
    prev.lines += first.lines;
    prev.reach = first.reach;
    true
}

fn join_table(previous: &mut PageLayout, next: &mut PageLayout) -> bool {
    let (bottom, top) = (0.75 * previous.height, 0.25 * next.height);
    let (Some(Block::Table(table)), Some(Block::Table(rest))) =
        (previous.blocks.last_mut(), next.blocks.first())
    else {
        return false;
    };
    let same_grid = table.col_widths.len() == rest.col_widths.len()
        && (table.bbox.x0 - rest.bbox.x0).abs() < 3.
        && table
            .col_widths
            .iter()
            .zip(&rest.col_widths)
            .all(|(a, b)| (a - b).abs() < 2.);
    if !same_grid || table.bbox.y1 < bottom || rest.bbox.y0 > top {
        return false;
    }
    let Block::Table(mut rest) = next.blocks.remove(0) else {
        return false;
    };
    if same_header(table, &rest) {
        table.header_rows = 1;
        rest.rows.remove(0);
    }
    table.rows.append(&mut rest.rows);
    true
}

/// 兩頁的第一列內容相同，視為重複的標題列。
fn same_header(table: &Table, rest: &Table) -> bool {
    let (Some(a), Some(b)) = (table.rows.first(), rest.rows.first()) else {
        return false;
    };
    let words = |cell: &crate::model::Cell| -> String {
        cell.paragraphs.iter().map(Paragraph::text).collect()
    };
    table.rows.len() > 1
        && rest.rows.len() > 1
        && a.cells.len() == b.cells.len()
        && a.cells.iter().any(|cell| !words(cell).trim().is_empty())
        && a.cells.iter().zip(&b.cells).all(|(a, b)| {
            a.col_span == b.col_span
                && a.vmerge == crate::model::VMerge::None
                && b.vmerge == crate::model::VMerge::None
                && words(a) == words(b)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cell, Rect, Row};

    /// 儲存格的內容撐高表格時，下一段仍落在原本的高度。
    #[test]
    fn text_after_a_grown_table_keeps_its_place() {
        let line = |baseline: f32| Paragraph {
            lines: 1,
            size: 10.,
            line_height: Some(10.),
            baselines: [baseline; 2],
            ..Paragraph::default()
        };
        let place = |count: u8| {
            let cell = Cell {
                paragraphs: (0..count).map(|index| line(f32::from(index))).collect(),
                ..Cell::default()
            };
            let table = Table {
                bbox: Rect::new(0., 100., 200., 140.),
                rows: vec![Row {
                    height: 40.,
                    cells: vec![cell],
                }],
                ..Table::default()
            };
            let mut blocks = [Block::Table(table), Block::Paragraph(line(168.))];
            arrange(&mut blocks, 100., Flow::Single);
            let Block::Paragraph(next) = &blocks[1] else {
                panic!("段落");
            };
            next.space_before
        };
        for (count, expected) in [(4, 20.), (5, 10.), (6, 0.)] {
            assert!((place(count) - expected).abs() < 0.01, "{count} 行");
        }
    }
}
