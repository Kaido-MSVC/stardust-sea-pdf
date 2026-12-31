//! 每頁內容的統計。

use super::Prepared;
use crate::model::{Block, Figure, PageLayout, Run, RunKind};

/// 一頁有多少內容。可用來判斷檔案是否幾乎沒有文字，例如掃描檔。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PageSummary {
    /// 由 1 起算的頁碼。
    pub page: usize,
    /// 可編輯的非空白字元數，包含頁首、頁尾、表格、文字框與圖片上的文字，不含清單標記。
    pub characters: usize,
    /// 圖片數，包含無法解碼而留白的圖片。同一張圖片出現幾次就算幾次。
    pub pictures: usize,
}

impl Prepared {
    /// 每頁的字數與圖片數，依頁碼排列。長度就是頁數。
    #[must_use]
    pub fn summaries(&self) -> Vec<PageSummary> {
        let pages = self.pages.iter().zip(1..);
        pages
            .map(|(layout, page)| PageSummary {
                page,
                characters: total(layout, run_characters, figure_characters),
                pictures: total(layout, run_pictures, figure_pictures),
            })
            .collect()
    }
}

/// 內文、頁首、頁尾與固定位置的圖片合計。
fn total(page: &PageLayout, run: fn(&Run) -> usize, figure: fn(&Figure) -> usize) -> usize {
    let edges = page.header.iter().chain(&page.footer);
    let runs = block_runs(&page.blocks).chain(edges.flat_map(|paragraph| &paragraph.runs));
    runs.map(run).sum::<usize>() + page.floats.iter().map(figure).sum::<usize>()
}

/// 段落與表格儲存格中的文字與行內圖片。
fn block_runs(blocks: &[Block]) -> impl Iterator<Item = &Run> {
    let paragraphs = blocks.iter().flat_map(|block| match block {
        Block::Paragraph(paragraph) => vec![paragraph],
        Block::Table(table) => {
            let cells = table.rows.iter().flat_map(|row| &row.cells);
            cells.flat_map(|cell| &cell.paragraphs).collect()
        }
        Block::Separator(_) => Vec::new(),
    });
    paragraphs.flat_map(|paragraph| &paragraph.runs)
}

fn run_characters(run: &Run) -> usize {
    match &run.kind {
        RunKind::Figure(figure) => figure_characters(figure),
        _ => run.text.chars().filter(|c| !c.is_whitespace()).count(),
    }
}

/// 圖片標籤與文字框的字元數。
fn figure_characters(figure: &Figure) -> usize {
    let labels = figure.labels.iter().flat_map(|label| &label.runs);
    let runs = labels.chain(block_runs(&figure.blocks));
    runs.map(run_characters).sum()
}

fn run_pictures(run: &Run) -> usize {
    match &run.kind {
        RunKind::Figure(figure) => figure_pictures(figure),
        _ => 0,
    }
}

fn figure_pictures(figure: &Figure) -> usize {
    let inner = block_runs(&figure.blocks).map(run_pictures);
    usize::from(figure.picture.is_some()) + inner.sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cell, Label, Paragraph, Rect, Row, Table};

    fn text(text: &str) -> Run {
        Run {
            text: text.into(),
            ..Run::default()
        }
    }

    fn picture() -> Run {
        Run {
            kind: RunKind::Figure(Box::new(Figure {
                picture: Some(0),
                ..Figure::default()
            })),
            ..Run::default()
        }
    }

    fn paragraph(runs: Vec<Run>) -> Paragraph {
        Paragraph {
            runs,
            ..Paragraph::default()
        }
    }

    fn table(paragraph: Paragraph) -> Block {
        Block::Table(Table {
            rows: vec![Row {
                cells: vec![Cell {
                    paragraphs: vec![paragraph],
                    ..Cell::default()
                }],
                ..Row::default()
            }],
            ..Table::default()
        })
    }

    fn counts(pages: Vec<PageLayout>) -> Vec<(usize, usize, usize)> {
        let document = Prepared {
            pages,
            body_size: 12.,
            pictures: Vec::new(),
            warnings: Vec::new(),
        };
        let summaries = document.summaries().into_iter();
        summaries
            .map(|found| (found.page, found.characters, found.pictures))
            .collect()
    }

    #[test]
    fn text_and_pictures_in_boxes_are_counted() {
        let boxed = PageLayout {
            floats: vec![Figure {
                blocks: vec![
                    Block::Paragraph(paragraph(vec![text("側欄 段落的文字")])),
                    table(paragraph(vec![text("表格 文字"), picture()])),
                ],
                ..Figure::default()
            }],
            ..PageLayout::default()
        };
        assert_eq!(
            counts(vec![PageLayout::default(), boxed]),
            [(1, 0, 0), (2, 11, 1)]
        );
    }

    #[test]
    fn body_edges_and_labels_are_counted() {
        let page = PageLayout {
            blocks: vec![
                Block::Paragraph(paragraph(vec![text("內 文"), picture()])),
                table(paragraph(vec![text("格")])),
            ],
            header: vec![paragraph(vec![text("頁首")])],
            footer: vec![paragraph(vec![text("1\t/ 2")])],
            floats: vec![Figure {
                picture: Some(1),
                labels: vec![Label {
                    bbox: Rect::default(),
                    angle: 0.,
                    runs: vec![text("標籤")],
                }],
                ..Figure::default()
            }],
            ..PageLayout::default()
        };
        assert_eq!(counts(vec![page]), [(1, 10, 2)]);
    }
}
