//! 依 PDF 座標決定區塊的垂直間距，並接續跨頁的段落與表格。

use super::blocks;
use crate::model::{Align, Block, Cell, PageLayout, Paragraph, Row, RunKind, Table, VMerge};

/// 固定行高中基線以上的比例。Word 與 `LibreOffice` 相同。
const ASCENT: f32 = 0.8;

/// 沒有固定行高時的估計行高。
fn line_height(paragraph: &Paragraph) -> f32 {
    paragraph.line_height.unwrap_or(1.2 * paragraph.size)
}

/// 區塊的頂端與高度。
pub(crate) fn extent(block: &Block) -> (f32, f32) {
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
pub(crate) fn top(blocks: &[Block]) -> Option<f32> {
    blocks.first().map(|block| extent(block).0)
}

/// 頁首或頁尾段落的上下緣。
pub(crate) fn span(paragraphs: &[Paragraph]) -> Option<(f32, f32)> {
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
pub(crate) enum Flow {
    Single,
    /// 多欄依序接成單欄，後一欄會回到上方。
    Columns,
}

/// 由 `start` 起依序決定段前距與段後距，使區塊落在原本的高度。
pub(crate) fn arrange(blocks: &mut [Block], start: f32, flow: Flow) {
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
pub(crate) fn merge_across_pages(pages: &mut [PageLayout]) {
    let mut target = 0;
    let mut endings: Vec<Option<f32>> = pages.iter().map(ending).collect();
    let mut tails: Vec<Vec<bool>> = (0..pages.len())
        .map(|index| tail(&pages[index], pages.get(index + 1)))
        .collect();
    for i in 1..pages.len() {
        let (before, after) = pages.split_at_mut(i);
        let (previous, next) = (&mut before[target], &mut after[0]);
        // 固定位置的圖片必須留在原本的頁面。
        if next.floats.is_empty()
            && (join_paragraph(previous, next, endings[target])
                || join_table(previous, next, &tails[target]))
        {
            next.continues = true;
            // 整頁都屬於同一段或同一表格時，由這一頁的結尾決定是否繼續。
            endings[target] = endings[i];
            tails[target] = std::mem::take(&mut tails[i]);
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
    let flows = |p: &Paragraph| {
        p.heading.is_none() && p.lines > 0 && matches!(p.align, Align::Left | Align::Justify)
    };
    let continues = flows(prev)
        && flows(first)
        && first.list.is_none()
        && !blocks::ends_sentence(&prev.runs)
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
    append(prev, &first);
    true
}

/// 把下一頁開頭的文字接到段落後面。
fn append(prev: &mut Paragraph, first: &Paragraph) {
    blocks::append_runs(&mut prev.runs, &first.runs);
    prev.align = first.align;
    prev.lines += first.lines;
    prev.reach = first.reach;
}

/// 頁面最後的表格到達內文區底部時，末列各格的文字是否可能在下一頁繼續。
/// 沒有任何依據時為空。
fn tail(page: &PageLayout, next: Option<&PageLayout>) -> Vec<bool> {
    let (Some(Block::Table(table)), Some(next)) = (page.blocks.last(), next) else {
        return Vec::new();
    };
    let Some(row) = table.rows.last() else {
        return Vec::new();
    };
    let lowest = page.content.y1.max(next.content.y1);
    let open = |p: &Paragraph| {
        let bottom = table.bbox.y1 + 2. * line_height(p);
        p.lines >= 2
            && bottom >= lowest
            && p.baselines[1] + 2. * line_height(p) >= table.bbox.y1
            && p.right - p.origin >= 8. * p.size
            && p.reach.last_width >= 0.8 * p.reach.widest
            && !blocks::ends_sentence(&p.runs)
            && plain(p)
    };
    if table.bbox.y1 < level(page, 0.85) {
        return Vec::new();
    }
    let cells = row.cells.iter();
    cells
        .map(|cell| cell.paragraphs.last().is_some_and(open))
        .collect()
}

/// 靠左或左右對齊的文字，沒有定位點與圖片，而且不只有數字與符號。
fn plain(p: &Paragraph) -> bool {
    matches!(p.align, Align::Left | Align::Justify)
        && p.runs.iter().all(|run| run.kind == RunKind::Text)
        && p.text().chars().any(char::is_alphabetic)
}

/// 下一頁首列接續上一頁末列時，接上各格的文字並回傳 `true`。規則見 ADR-030。
/// `top` 是首列的上緣，`open` 見 [`tail`]。
fn join_row(last: &mut Row, first: &mut Row, top: f32, open: &[bool]) -> bool {
    let blank = |cell: &Cell| cell.paragraphs.iter().all(Paragraph::is_blank);
    let continues = |(a, b): (&Cell, &Cell), open: bool| {
        let (Some(prev), Some(first)) = (a.paragraphs.last(), b.paragraphs.first()) else {
            return false;
        };
        let text = first.text();
        let left = first.indent_left + first.indent_first;
        let word = first.reach.first_word + 0.5 * first.size;
        open && plain(first)
            && (prev.size - first.size).abs() < 0.5
            && (left - prev.indent_left).abs() <= 2.
            && first.baselines[0] <= top + 2. * line_height(first)
            && prev.right - prev.reach.last_right < word
            && blocks::opens_with_text(&text)
            && !text.starts_with(|c: char| c.is_ascii_uppercase())
    };
    let same = last.cells.len() == first.cells.len()
        && open.len() == last.cells.len()
        && last.cells.iter().zip(&first.cells).all(|(a, b)| {
            a.col_span == b.col_span
                && a.shading == b.shading
                && a.vmerge == VMerge::None
                && b.vmerge == VMerge::None
        });
    let mut cells = last.cells.iter().zip(&first.cells).zip(open);
    let joins = same
        && !first.cells.iter().all(blank)
        && cells.all(|(pair, &open)| blank(pair.1) || (!blank(pair.0) && continues(pair, open)));
    if !joins {
        return false;
    }
    for (a, b) in last.cells.iter_mut().zip(&mut first.cells) {
        a.borders.bottom = b.borders.bottom;
        if blank(b) {
            continue;
        }
        let mut rest = b.paragraphs.drain(..);
        if let (Some(prev), Some(first)) = (a.paragraphs.last_mut(), rest.next()) {
            append(prev, &first);
        }
        a.paragraphs.extend(rest);
    }
    // 列高由文字決定。有最小列高時，Word 會把整列移到下一頁，或在最後一頁留下空白。
    last.height = 0.;
    true
}

/// `open` 見 [`tail`]。
fn join_table(previous: &mut PageLayout, next: &mut PageLayout, open: &[bool]) -> bool {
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
    let mut top = rest.bbox.y0;
    if same_header(table, &rest) {
        table.header_rows = 1;
        top += rest.rows.remove(0).height;
    }
    if table.rows.len() > table.header_rows {
        if let (Some(last), Some(first)) = (table.rows.last_mut(), rest.rows.first_mut()) {
            if join_row(last, first, top, open) {
                rest.rows.remove(0);
            }
        }
    }
    table.rows.append(&mut rest.rows);
    true
}

/// 兩頁的第一列內容相同，視為重複的標題列。
fn same_header(table: &Table, rest: &Table) -> bool {
    let (Some(a), Some(b)) = (table.rows.first(), rest.rows.first()) else {
        return false;
    };
    let words = |cell: &Cell| -> String { cell.paragraphs.iter().map(Paragraph::text).collect() };
    table.rows.len() > 1
        && rest.rows.len() > 1
        && a.cells.len() == b.cells.len()
        && a.cells.iter().any(|cell| !words(cell).trim().is_empty())
        && a.cells.iter().zip(&b.cells).all(|(a, b)| {
            a.col_span == b.col_span
                && a.vmerge == VMerge::None
                && b.vmerge == VMerge::None
                && words(a) == words(b)
        })
}

#[cfg(test)]
mod tests {
    use super::super::lines::tests::glyphs_at;
    use super::*;
    use crate::model::{PageData, Rect, Ruling};

    /// 儲存格的左右框線。中間一欄剛好放得下 [`OPEN`] 的各行。
    const XS: [f32; 4] = [50., 110., 296., 400.];
    /// 剛好寫滿中間一欄的兩行，句子未完。
    const OPEN: &[&str] = &[
        "the first line of the cell fills it all",
        "and the second one has no room for more",
    ];

    type Texts<'a> = [&'a [&'a str]; 3];

    /// 以 `top` 為上緣的表格，每列依行數決定高度，文字由格子頂端排起。
    fn page(top: f32, rows: &[Texts<'_>]) -> PageData {
        let mut page = PageData {
            width: 450.,
            height: 800.,
            ..PageData::default()
        };
        let mut y = top;
        page.rulings.push(Ruling::horizontal(y, XS[0], XS[3]));
        for row in rows {
            let count = row.iter().map(|cell| cell.len()).max().unwrap_or(0).max(1);
            for (cell, x) in row.iter().zip(XS) {
                let mut baseline = y;
                for line in *cell {
                    baseline += 12.;
                    page.glyphs.extend(glyphs_at(line, x + 2., baseline, 10.));
                }
            }
            y += 12. * f32::from(u8::try_from(count).expect("行數")) + 4.;
            page.rulings.push(Ruling::horizontal(y, XS[0], XS[3]));
        }
        for x in XS {
            page.rulings.push(Ruling::vertical(x, top, y));
        }
        page
    }

    /// 上緣使表格剛好到達內文區底部。
    fn bottom(rows: &[Texts<'_>]) -> PageData {
        let end = page(0., rows)
            .rulings
            .iter()
            .map(|r| r.y1)
            .fold(0., f32::max);
        page(750. - end, rows)
    }

    /// 各列的文字，格子以 `|`、段落以 `/` 分開。
    fn joined(pages: Vec<PageData>) -> Vec<String> {
        let layouts = super::super::document(pages, 10.);
        let Block::Table(table) = &layouts[0].blocks[0] else {
            panic!("表格");
        };
        assert!(layouts[1..].iter().all(|page| page.continues));
        let text = |cell: &Cell| -> String {
            let paragraphs: Vec<_> = cell.paragraphs.iter().map(Paragraph::text).collect();
            paragraphs.join("/")
        };
        let row = |row: &Row| row.cells.iter().map(text).collect::<Vec<_>>().join("|");
        table.rows.iter().map(row).collect()
    }

    const FIRST: Texts<'_> = [&["A-1"], &["opening."], &["100"]];

    #[test]
    fn a_cell_split_by_the_page_becomes_one_row() {
        let whole = "the first line of the cell fills it all and the second one has no room \
                     for more words on the next page.";
        let rest: Texts<'_> = [&[], &["words on the next page."], &[]];
        let next: Texts<'_> = [&["A-3"], &["closing."], &["300"]];
        let first = bottom(&[FIRST, [&["A-2"], OPEN, &["200"]]]);
        let rows = joined(vec![first.clone(), page(50., &[rest, next])]);
        let expected = [
            "A-1|opening.|100".to_owned(),
            format!("A-2|{whole}|200"),
            "A-3|closing.|300".to_owned(),
        ];
        assert_eq!(rows, expected);

        // 重複的標題列先移除。
        let title: Texts<'_> = [&["No."], &["Text"], &["Sum"]];
        let start = bottom(&[title, FIRST, [&["A-2"], OPEN, &["200"]]]);
        let rows = joined(vec![start, page(50., &[title, rest, next])]);
        assert_eq!(rows[1..], expected);

        // 一列跨三頁。
        let lines: Vec<&str> = (0..58).map(|index| OPEN[index % 2]).collect();
        let middle: Texts<'_> = [&[], &lines, &[]];
        let layouts = super::super::document(
            vec![first, page(50., &[middle]), page(50., &[rest, next])],
            10.,
        );
        let Block::Table(table) = &layouts[0].blocks[0] else {
            panic!("表格");
        };
        assert_eq!(table.rows.len(), 3);
        let cell = &table.rows[1].cells[1];
        assert_eq!(cell.paragraphs.len(), 1);
        assert_eq!(cell.paragraphs[0].text().matches("fills").count(), 30);
        assert!(cell.paragraphs[0].text().ends_with("the next page."));
        assert!(table.rows[1].height.abs() < 0.1, "列高由文字決定");
    }

    #[test]
    fn records_are_never_merged() {
        let rest: Texts<'_> = [&[], &["words on the next page."], &[]];
        let open: Texts<'_> = [&["A-2"], OPEN, &["200"]];
        let count =
            |first: PageData, next: &[Texts<'_>]| joined(vec![first, page(50., next)]).len();
        assert_eq!(count(bottom(&[FIRST, open]), &[rest]), 2, "對照組");
        // 編號或金額也有值時是另一筆資料。
        for next in [
            [&["A-3"][..], &["words on the next page."], &["300"]],
            [&["A-3"], &["words on the next page."], &[]],
            [&[], &["words on the next page."], &["300"]],
        ] {
            assert_eq!(count(bottom(&[FIRST, open]), &[next]), 3, "{next:?}");
        }
        // 句子已結束、末行沒有寫滿、只有一行，或上一頁的同一格沒有內容。
        let ended = [
            "the first line of the cell fills it all",
            "and the second one has room for no more.",
        ];
        let short = ["the first line of the cell fills it all", "and ends early"];
        for text in [&ended[..], &short, &OPEN[..1]] {
            assert_eq!(
                count(bottom(&[FIRST, [&["A-2"], text, &["200"]]]), &[rest]),
                3
            );
        }
        let extra: Texts<'_> = [&["x"], &["words on the next page."], &[]];
        assert_eq!(count(bottom(&[FIRST, [&[], OPEN, &["200"]]]), &[extra]), 3);
        // 下一頁是新的項目或句子。
        for text in [
            "1. words on the page",
            "(2) words",
            "Words on the next page",
        ] {
            assert_eq!(
                count(bottom(&[FIRST, open]), &[[&[], &[text], &[]]]),
                3,
                "{text}"
            );
        }
        // 只有數字的欄位，即使寫滿也不接續。
        let digits = [
            "1234567890 1234567890 1234567890 123456",
            "1234567890 1234567890 1234567890 123456",
        ];
        let amounts: Texts<'_> = [&[], &["1234567890"], &[]];
        assert_eq!(
            count(bottom(&[FIRST, [&["A-2"], &digits, &["200"]]]), &[amounts]),
            3
        );
        // 全部沒有內容。
        assert_eq!(count(bottom(&[FIRST, open]), &[[&[], &[], &[]], FIRST]), 4);
        // 表格沒有到達內文區底部，或下一頁的內容更低。
        assert_eq!(count(page(600., &[FIRST, open]), &[rest]), 3);
        let long: Vec<&str> = (0..58).map(|_| "words").collect();
        let next: Texts<'_> = [&[], &long, &[]];
        assert_eq!(count(page(660., &[FIRST, open]), &[next]), 3);
    }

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
