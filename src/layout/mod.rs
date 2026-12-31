//! 版面分析：PageData（純資料）→ PageLayout（段落、表格、圖片的閱讀順序）。

pub(crate) mod blocks;
pub(crate) mod columns;
mod fields;
pub(crate) mod figures;
pub(crate) mod flow;
pub(crate) mod lines;
pub(crate) mod lists;
pub(crate) mod running;
pub(crate) mod sidebar;
pub(crate) mod tables;
pub(crate) mod underlines;

use crate::model::{
    Block, Borders, Cell, Figure, Glyph, PageData, PageLayout, Paragraph, Placement, Rect, Row,
    Ruling, Run, RunKind, Separator, Table, VMerge,
};
use columns::{Item, ItemKind};
use lines::Line;
use std::cmp::Reverse;
use std::collections::HashMap;

/// 全文件的本文字級：以字數加權的最常見字級
#[expect(clippy::as_conversions, reason = "沿用相容版面的小數與取樣換算")]
#[expect(
    clippy::cast_possible_truncation,
    reason = "版面格子座標及取樣索引依設計取整"
)]
#[expect(
    clippy::cast_precision_loss,
    reason = "取樣數量受相容頁面與字形上限約束，保留原版浮點度量"
)]
pub(crate) fn body_size<'a>(pages: impl IntoIterator<Item = &'a PageData>) -> f32 {
    let mut counts: HashMap<i32, usize> = HashMap::new();
    for p in pages {
        for g in &p.glyphs {
            let half_points = (g.size * 2.0).round();
            if !g.ch.is_whitespace() && (1.0..2_147_483_648.0).contains(&half_points) {
                *counts.entry(half_points as i32).or_default() += 1;
            }
        }
    }
    counts
        .into_iter()
        .max_by_key(|&(k, n)| (n, Reverse(k)))
        .map_or(11.0, |(k, _)| k as f32 / 2.0)
}

enum Content {
    Line(Line),
    Table(Table),
    Figure(Figure),
    Rule(Ruling),
}

/// 分析整份文件：取出頁首頁尾、逐頁分析、接續跨頁內容並建立清單。
pub(crate) fn document(pages: Vec<PageData>, body_size: f32) -> Vec<PageLayout> {
    let mut pages = pages;
    let running = running::extract(&mut pages);
    let mut output: Vec<PageLayout> = pages
        .iter()
        .zip(running)
        .map(|(page, running)| PageLayout {
            header: running.header,
            footer: running.footer,
            header_bottom: running.header_bottom,
            footer_top: running.footer_top,
            number: running.number,
            ..analyze(page, body_size)
        })
        .collect();
    flow::merge_across_pages(&mut output);
    lists::apply(&mut output);
    headings(&mut output);
    output
}

/// 依整份文件的標題字級，由大到小分為三級。
fn headings(pages: &mut [PageLayout]) {
    /// 與同級最大的字級相差不到此比例時視為同級。
    const SIMILAR: f32 = 0.95;
    let mut found: Vec<&mut Paragraph> = pages
        .iter_mut()
        .flat_map(|page| &mut page.blocks)
        .filter_map(|block| match block {
            Block::Paragraph(paragraph) if paragraph.heading.is_some() => Some(paragraph),
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| b.size.total_cmp(&a.size));
    let (mut level, mut largest) = (0, f32::INFINITY);
    for paragraph in found {
        if level == 0 || paragraph.size < SIMILAR * largest {
            level = (level + 1).min(3);
            largest = paragraph.size;
        }
        paragraph.heading = Some(level);
    }
}

/// 把行內圖片放入鄰近文字的同一行。
fn inline(index: usize, figure: &Figure, glyphs: &[Glyph]) -> Glyph {
    let bbox = figure.bbox;
    let gap = |g: &Glyph| (g.bbox.x0 - bbox.x1).max(bbox.x0 - g.bbox.x1).max(0.);
    let near = glyphs
        .iter()
        .filter(|g| g.bbox.y0 < bbox.cy() && bbox.cy() < g.bbox.y1)
        .min_by(|a, b| gap(a).total_cmp(&gap(b)));
    let (y, baseline, size) = near.map_or((bbox, bbox.y1, bbox.height().max(1.)), |g| {
        (g.bbox, g.baseline, g.size)
    });
    Glyph {
        ch: '\u{fffc}',
        bbox: Rect::new(bbox.x0, y.y0, bbox.x1, y.y1),
        baseline,
        size,
        raise: baseline - bbox.y1,
        figure: Some(index),
        ..Glyph::default()
    }
}

/// 以圖片組成的段落。
fn picture(figure: &Figure, col: Rect) -> Paragraph {
    let bbox = figure.bbox;
    Paragraph {
        runs: vec![Run {
            kind: RunKind::Figure(Box::new(figure.clone())),
            size: 1.,
            ..Run::default()
        }],
        indent_left: (bbox.x0 - col.x0).max(0.),
        size: 1.,
        baselines: [bbox.y0, bbox.y1],
        origin: col.x0,
        right: col.x1,
        ..Paragraph::default()
    }
}

/// 多欄內容改排成單欄，縮排與定位點改以整個內容區為準。
fn single_column(block: &mut Block, content: Rect) {
    match block {
        Block::Paragraph(p) => {
            let shift = content.x0 - p.origin;
            for run in &mut p.runs {
                if let RunKind::Tab(Some(x)) = &mut run.kind {
                    *x += shift;
                }
            }
            p.origin = content.x0;
            p.right = content.x1;
        }
        Block::Table(table) if table.bbox.width() < 0.6 * content.width() => {
            let width = table.bbox.width();
            table.bbox.x0 = content.x0;
            table.bbox.x1 = content.x0 + width;
        }
        Block::Separator(separator) => {
            let ruling = &mut separator.ruling;
            if ruling.x1 - ruling.x0 < 0.6 * content.width() {
                ruling.x1 += content.x0 - ruling.x0;
                ruling.x0 = content.x0;
            }
        }
        Block::Table(_) => {}
    }
}

/// 把行內圖片的編號換成圖片。
fn attach(lines: &mut [Line], figures: &[Figure]) {
    for line in lines {
        for run in &mut line.runs {
            if let RunKind::Inline(index) = run.kind {
                let figure = figures.get(index).cloned().unwrap_or_default();
                run.kind = RunKind::Figure(Box::new(figure));
            }
        }
    }
}

/// 與較高的圖片左右並列。只有最高的一張自成一段並保留高度，其餘固定在頁面座標。
fn accompanies(index: usize, figures: &[&Figure]) -> Option<Placement> {
    let bbox = figures[index].bbox;
    let flows = |figure: &Figure| figure.placement == Placement::Flow;
    let taller = figures.iter().enumerate().position(|(other, figure)| {
        let area = figure.bbox;
        flows(figure)
            && (area.height(), index) > (bbox.height(), other)
            && area.y1.min(bbox.y1) - area.y0.max(bbox.y0) > 1.
    });
    // 範圍重疊時維持原本的繪製順序。
    taller.filter(|_| flows(figures[index])).map(|other| {
        if other < index {
            Placement::Front
        } else {
            Placement::Behind
        }
    })
}

/// 分析一頁。側欄與正文分開處理。
pub(crate) fn analyze(page: &PageData, body_size: f32) -> PageLayout {
    sidebar::analyze(page, body_size).unwrap_or_else(|| flat(page, body_size))
}

#[expect(clippy::too_many_lines, reason = "保留已驗證的相容版面分析與分組次序")]
fn flat(page: &PageData, body_size: f32) -> PageLayout {
    let page_rect = Rect::new(0.0, 0.0, page.width, page.height);
    let texts: Vec<Rect> = page.glyphs.iter().map(|g| g.bbox).collect();
    let grids = tables::find(&page.rulings, &texts, page_rect);
    let owner = |x: f32, y: f32| grids.iter().position(|t| t.bbox.contains_point(x, y));

    let mut parts: Vec<Inside<'_>> = grids.iter().map(|_| Inside::default()).collect();
    let inlined: Vec<Glyph> = page
        .figures
        .iter()
        .enumerate()
        .filter(|(_, figure)| figure.placement == Placement::Inline)
        .map(|(index, figure)| inline(index, figure, &page.glyphs))
        .collect();
    // 字元分配到表格或一般文字
    let mut free: Vec<&Glyph> = Vec::new();
    for g in page.glyphs.iter().chain(&inlined) {
        match owner(g.bbox.cx(), g.bbox.cy()) {
            Some(i) => parts[i].glyphs.push(g),
            None => free.push(g),
        }
    }
    let mut loose = Vec::new();
    for ruling in &page.underlines {
        let bbox = ruling.bbox();
        match owner(bbox.cx(), bbox.cy()) {
            Some(i) => parts[i].underlines.push(*ruling),
            None => loose.push(*ruling),
        }
    }
    let mut floats: Vec<Figure> = Vec::new();
    let mut standing: Vec<&Figure> = Vec::new();
    for figure in &page.figures {
        let center = owner(figure.bbox.cx(), figure.bbox.cy());
        match (figure.placement, center) {
            (Placement::Inline, _) => {}
            (Placement::Behind | Placement::Front, _) => floats.push(figure.clone()),
            (Placement::Flow | Placement::Beside, Some(i)) => parts[i].figures.push(figure),
            (Placement::Flow | Placement::Beside, None) => standing.push(figure),
        }
    }
    let underlined = underlines::apply(&free, &loose);
    let free: Vec<&Glyph> = underlined.iter().collect();

    let mut contents: Vec<Content> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    let mut lines = lines::column_lines(&free);
    attach(&mut lines, &page.figures);
    for l in lines {
        items.push(Item {
            bbox: l.bbox,
            kind: ItemKind::Text,
        });
        contents.push(Content::Line(l));
    }
    let multi = columns::is_multi(&items);
    for (grid, inside) in grids.iter().zip(parts) {
        items.push(Item {
            bbox: grid.bbox,
            kind: ItemKind::Other,
        });
        contents.push(Content::Table(build_table(grid, &inside, page, body_size)));
    }
    for (index, figure) in standing.iter().copied().enumerate() {
        if let Some(placement) = accompanies(index, &standing).filter(|_| !multi) {
            floats.push(Figure {
                placement,
                ..figure.clone()
            });
            continue;
        }
        // 多欄頁面改為單欄後座標不再對應，圖片依閱讀順序放入。
        if figure.placement == Placement::Beside && !multi {
            floats.push(figure.clone());
            continue;
        }
        items.push(Item {
            bbox: figure.bbox,
            kind: ItemKind::Other,
        });
        contents.push(Content::Figure(figure.clone()));
    }
    for ruling in &page.rules {
        items.push(Item {
            bbox: ruling.bbox(),
            kind: ItemKind::Other,
        });
        contents.push(Content::Rule(*ruling));
    }

    let mut content = items
        .iter()
        .map(|i| i.bbox)
        .reduce(|a, b| a.union(&b))
        .unwrap_or(page_rect);
    // 同一基線的中英文字框頂端可能不同。只調整排序鍵，保留原始版面座標。
    let order = {
        let mut keys = items.clone();
        let mut previous = None;
        for (key, content) in keys.iter_mut().zip(&contents) {
            let Content::Line(line) = content else { break };
            let (baseline, top) = previous.get_or_insert((line.baseline, line.bbox.y0));
            if (*baseline - line.baseline).abs() < 0.01 {
                key.bbox.y0 = *top;
            } else {
                *baseline = line.baseline;
                *top = line.bbox.y0;
            }
        }
        // 夾在同列文字之間的單列格線，依水平位置讀取欄名、格值及結尾。
        for (i, item) in contents.iter().enumerate() {
            let Content::Table(table) = item else {
                continue;
            };
            if table.rows.len() != 1 {
                continue;
            }
            let rect = table.bbox;
            if let Some(pair) = keys[..i].windows(2).find(|pair| {
                let [a, b] = pair else { return false };
                a.kind == ItemKind::Text
                    && b.kind == ItemKind::Text
                    && a.bbox.x1 <= rect.x0
                    && b.bbox.x0 >= rect.x1
                    && (a.bbox.y0 - b.bbox.y0).abs() < 0.01
                    && (rect.y0..=rect.y1).contains(&a.bbox.cy())
            }) {
                keys[i].bbox.y0 = pair[0].bbox.y0;
            }
        }
        columns::reading_order(&keys)
    };

    // 每個群組的範圍（作為對齊與縮排的參考欄寬）
    let mut group_box: HashMap<usize, Rect> = HashMap::new();
    for &(i, g) in &order {
        if items[i].kind == ItemKind::Text {
            group_box
                .entry(g)
                .and_modify(|r| *r = r.union(&items[i].bbox))
                .or_insert(items[i].bbox);
        }
    }
    // 單欄頁面以整體內容寬為欄寬，避免短段落被誤判為置中
    let single = order.iter().all(|o| o.1 == order[0].1) || group_box.len() <= 1;

    // 橫跨多欄的標題以整個內容區為準。
    let column = |group: usize| {
        group_box
            .get(&group)
            .copied()
            .filter(|area| area.width() <= 0.6 * content.width())
            .unwrap_or(content)
    };

    let mut contents: Vec<Option<Content>> = contents.into_iter().map(Some).collect();
    let mut blocks = Vec::new();
    let mut pending: Vec<Line> = Vec::new();
    let mut pending_group = usize::MAX;

    let flush = |pending: &mut Vec<Line>, group: usize, blocks: &mut Vec<Block>| {
        if pending.is_empty() {
            return;
        }
        let col = if single { content } else { column(group) };
        let grouped = fields::group(pending, fields::COLUMN_LEADING);
        let ps = blocks::paragraphs(grouped.as_deref().unwrap_or(pending), col, body_size);
        blocks.extend(ps.into_iter().map(Block::Paragraph));
        pending.clear();
    };

    for (i, group) in order {
        let Some(next) = contents.get_mut(i).and_then(Option::take) else {
            continue;
        };
        match next {
            Content::Line(l) => {
                // 同一列右側的文字接在同一段，以定位點分開。
                let same_row = pending.last().is_some_and(|last| {
                    (last.baseline - l.baseline).abs() < 0.3 * last.size.max(l.size)
                        && l.bbox.x0 > last.bbox.x1
                });
                if group != pending_group && !same_row {
                    flush(&mut pending, pending_group, &mut blocks);
                    pending_group = group;
                }
                pending.push(l);
            }
            other => {
                flush(&mut pending, pending_group, &mut blocks);
                pending_group = usize::MAX;
                blocks.push(match other {
                    Content::Table(t) => Block::Table(t),
                    Content::Figure(figure) => {
                        let col = if single { content } else { column(group) };
                        Block::Paragraph(picture(&figure, col))
                    }
                    Content::Rule(ruling) => Block::Separator(Separator {
                        ruling,
                        space_before: 0.,
                    }),
                    Content::Line(_) => unreachable!(),
                });
            }
        }
    }
    flush(&mut pending, pending_group, &mut blocks);

    let slack = match blocks.last() {
        Some(Block::Paragraph(p)) if p.lines > 0 => slack(p, &items),
        _ => None,
    };
    if !single {
        for block in &mut blocks {
            single_column(block, content);
        }
    }
    if let Some(top) = flow::top(&blocks) {
        content.y0 = content.y0.min(top).max(0.);
        let flow = if single {
            flow::Flow::Single
        } else {
            flow::Flow::Columns
        };
        flow::arrange(&mut blocks, content.y0, flow);
    }
    PageLayout {
        width: page.width,
        height: page.height,
        content,
        blocks,
        floats,
        slack,
        ..PageLayout::default()
    }
}

/// 末行右側空出的寬度。只有一行的段落改與同欄上方的文字比較。
fn slack(p: &Paragraph, items: &[Item]) -> Option<f32> {
    let above = || {
        let same_column = |item: &&Item| {
            item.kind == ItemKind::Text
                && item.bbox.y1 < p.baselines[1]
                && item.bbox.x0 >= p.origin - 1.
                && item.bbox.x1 <= p.right + 1.
        };
        let texts = items.iter().filter(same_column);
        texts.map(|item| item.bbox.x1).reduce(f32::max)
    };
    let right = p.reach.others_right.or_else(above)?;
    // 末行明顯比其他文字長時，沒有依據判斷可用的寬度。
    (right >= p.reach.last_right - 2.5 * p.size).then_some(right - p.reach.last_right)
}

/// 「12」「- 12 -」「12 / 30」「第 12 頁」「Page 12 of 30」等頁碼樣式
pub(crate) fn is_page_number(text: &str) -> bool {
    let t: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    let t = t.trim_matches(|c| matches!(c, '-' | '–' | '—' | '[' | ']' | '(' | ')'));
    let digits = |s: &str| !s.is_empty() && s.len() <= 4 && s.chars().all(|c| c.is_ascii_digit());
    if digits(t) {
        return true;
    }
    if let Some((a, b)) = t.split_once('/') {
        return digits(a) && digits(b);
    }
    if let Some(rest) = t.strip_prefix('第') {
        if let Some((n, tail)) = rest.split_once('頁') {
            return digits(n)
                && (tail.is_empty() || tail.starts_with('共') || tail.starts_with('/'));
        }
    }
    if let Some(rest) = t.strip_prefix("page") {
        return match rest.split_once("of") {
            Some((a, b)) => digits(a) && digits(b),
            None => digits(rest),
        };
    }
    false
}

/// 位於表格範圍內的內容。
#[derive(Default)]
struct Inside<'a> {
    glyphs: Vec<&'a Glyph>,
    underlines: Vec<Ruling>,
    figures: Vec<&'a Figure>,
}

/// 段落在頁面上的高度，供同一儲存格的文字與圖片排序。
fn position(block: &Block) -> f32 {
    match block {
        Block::Paragraph(paragraph) => paragraph.baselines[0],
        _ => 0.,
    }
}

/// 儲存格內的段落，以及內容是否垂直置中。
fn cell_content(
    rect: Rect,
    inside: &Inside<'_>,
    page: &PageData,
    body_size: f32,
) -> (Vec<Paragraph>, bool) {
    let glyphs: Vec<&Glyph> = inside
        .glyphs
        .iter()
        .copied()
        .filter(|g| rect.contains_point(g.bbox.cx(), g.bbox.cy()))
        .collect();
    let rulings: Vec<Ruling> = inside
        .underlines
        .iter()
        .filter(|r| rect.contains_point(r.bbox().cx(), r.y0))
        .copied()
        .collect();
    let glyphs = underlines::apply(&glyphs, &rulings);
    let mut lines = lines::cell_lines(&glyphs.iter().collect::<Vec<_>>());
    attach(&mut lines, &page.figures);
    let pad = Rect::new(rect.x0 + 2.0, rect.y0, rect.x1 - 2.0, rect.y1);
    let mut content: Vec<Block> = blocks::paragraphs(&lines, pad, body_size)
        .into_iter()
        .map(|mut p| {
            p.heading = None;
            p.list = None;
            Block::Paragraph(p)
        })
        .collect();
    for figure in &inside.figures {
        if rect.contains_point(figure.bbox.cx(), figure.bbox.cy()) {
            content.push(Block::Paragraph(picture(figure, pad)));
        }
    }
    content.sort_by(|a, b| position(a).total_cmp(&position(b)));
    // 文字明顯離開頂端且大致置中 → 垂直置中
    let valign_center = match lines.iter().map(|l| l.bbox).reduce(|a, b| a.union(&b)) {
        Some(tb) => tb.y0 - rect.y0 > 4.0 && (tb.cy() - rect.cy()).abs() < rect.height() * 0.15,
        None => false,
    };
    let start = if valign_center {
        flow::top(&content).unwrap_or(rect.y0)
    } else {
        rect.y0
    };
    flow::arrange(&mut content, start, flow::Flow::Single);
    let paragraphs = content
        .into_iter()
        .filter_map(|block| match block {
            Block::Paragraph(paragraph) => Some(paragraph),
            _ => None,
        })
        .collect();
    (paragraphs, valign_center)
}

#[expect(
    clippy::needless_range_loop,
    reason = "列欄數值也代表同一表格的格位索引"
)]
fn build_table(
    grid: &tables::TableGrid,
    inside: &Inside<'_>,
    page: &PageData,
    body_size: f32,
) -> Table {
    let mut rows: Vec<Row> = (0..grid.rows())
        .map(|r| Row {
            height: grid.ys[r + 1] - grid.ys[r],
            cells: Vec::new(),
        })
        .collect();
    // (列, 欄) → 儲存格，之後依欄排序
    let mut placed: Vec<Vec<(usize, Cell)>> = vec![Vec::new(); grid.rows()];
    for gc in &grid.cells {
        let rect = gc.rect(grid);
        let (paragraphs, valign_center) = cell_content(rect, inside, page, body_size);
        let vmerge = if gc.row_span > 1 {
            VMerge::Restart
        } else {
            VMerge::None
        };
        // 網底：完整涵蓋儲存格的最小填色矩形
        let shading = page
            .fills
            .iter()
            .filter(|(f, _)| {
                f.x0 <= rect.x0 + 2.0
                    && f.y0 <= rect.y0 + 2.0
                    && f.x1 >= rect.x1 - 2.0
                    && f.y1 >= rect.y1 - 2.0
            })
            .min_by(|a, b| a.0.area().total_cmp(&b.0.area()))
            .map(|f| f.1);
        let borders = tables::borders(&page.rulings, grid, gc);
        let last = gc.row + gc.row_span - 1;
        placed[gc.row].push((
            gc.col,
            Cell {
                col_span: gc.col_span,
                vmerge,
                shading,
                valign_center,
                borders: Borders {
                    bottom: borders.bottom.filter(|_| last == gc.row),
                    ..borders
                },
                paragraphs,
            },
        ));
        for r in gc.row + 1..gc.row + gc.row_span {
            let cont = Cell {
                col_span: gc.col_span,
                vmerge: VMerge::Continue,
                shading,
                valign_center,
                borders: Borders {
                    top: None,
                    bottom: borders.bottom.filter(|_| last == r),
                    ..borders
                },
                paragraphs: Vec::new(),
            };
            placed[r].push((gc.col, cont));
        }
    }
    for (r, mut cells) in placed.into_iter().enumerate() {
        cells.sort_by_key(|c| c.0);
        rows[r].cells = cells.into_iter().map(|c| c.1).collect();
    }
    Table {
        bbox: grid.bbox,
        col_widths: grid.xs.windows(2).map(|w| w[1] - w[0]).collect(),
        rows,
        ..Table::default()
    }
}

#[cfg(test)]
mod tests {
    use super::lines::tests::glyphs_at;
    use super::*;
    use crate::model::Ruling;

    #[test]
    fn body_size_ignores_invalid_font_sizes() {
        let mut page = PageData {
            glyphs: glyphs_at("abcd", 0.0, 20.0, 12.0),
            ..Default::default()
        };
        page.glyphs[0].size = f32::NEG_INFINITY;
        page.glyphs[1].size = f32::MAX;
        page.glyphs[2].size = f32::NAN;
        assert_eq!(body_size([&page]), 12.0);
    }

    #[test]
    fn running_header_and_page_number_become_native() {
        let pages: Vec<PageData> = (1..=3)
            .map(|n| {
                let mut p = PageData {
                    width: 600.0,
                    height: 800.0,
                    ..Default::default()
                };
                p.glyphs
                    .extend(glyphs_at("Annual Report 2026", 50.0, 30.0, 9.0));
                p.glyphs
                    .extend(glyphs_at(&format!("Page {n} of 3"), 50.0, 780.0, 9.0));
                p.glyphs
                    .extend(glyphs_at(&format!("Body text {n}."), 50.0, 300.0, 10.0));
                p
            })
            .collect();
        let layouts = document(pages, 10.0);
        for (index, layout) in layouts.iter().enumerate() {
            assert_eq!(layout.blocks.len(), 1);
            assert_eq!(layout.number, u32::try_from(index + 1).ok());
            assert_eq!(layout.header[0].text(), "Annual Report 2026");
            let kinds: Vec<_> = layout.footer[0].runs.iter().map(|r| &r.kind).collect();
            assert_eq!(
                kinds,
                [&RunKind::Text, &RunKind::PageNumber, &RunKind::Text]
            );
        }
    }

    /// 左右並列的圖片不可上下排成兩段。
    #[test]
    fn figures_in_one_row_keep_their_height() {
        let figure = |x: f32, y: f32, height: f32| Figure {
            bbox: Rect::new(x, y, x + 100., y + height),
            ..Figure::default()
        };
        let mut page = PageData {
            width: 600.,
            height: 800.,
            figures: vec![
                figure(50., 120., 60.),
                figure(200., 100., 200.),
                figure(350., 100., 200.),
                figure(50., 310., 50.),
            ],
            ..PageData::default()
        };
        page.glyphs.extend(glyphs_at("Text below.", 50., 400., 10.));
        let layout = analyze(&page, 10.);
        assert_eq!(layout.blocks.len(), 3);
        let floats: Vec<_> = layout.floats.iter().map(|float| float.bbox.x0).collect();
        assert_eq!(floats, [50., 350.]);
    }

    #[test]
    fn paragraph_continues_on_next_page() {
        let full = "x".repeat(80);
        let mut a = PageData {
            width: 600.0,
            height: 800.0,
            ..Default::default()
        };
        a.glyphs.extend(glyphs_at(&full, 50.0, 700.0, 10.0));
        a.glyphs.extend(glyphs_at(&full, 50.0, 712.0, 10.0));
        let mut b = PageData {
            width: 600.0,
            height: 800.0,
            ..Default::default()
        };
        b.glyphs
            .extend(glyphs_at("end of sentence.", 50.0, 100.0, 10.0));
        b.glyphs
            .extend(glyphs_at("New paragraph.", 50.0, 140.0, 10.0));
        let mut layouts = vec![analyze(&a, 10.0), analyze(&b, 10.0)];
        flow::merge_across_pages(&mut layouts);
        let Block::Paragraph(p) = &layouts[0].blocks[0] else {
            panic!()
        };
        assert!(p.text().ends_with("x end of sentence."));
        assert_eq!(layouts[1].blocks.len(), 1);
    }

    #[test]
    fn page_number_patterns() {
        for t in [
            "12",
            "- 3 -",
            "4 / 20",
            "第 5 頁",
            "第5頁共9頁",
            "Page 2 of 9",
            "page 7",
        ] {
            assert!(is_page_number(t), "{t}");
        }
        for t in ["第一章", "12 apples", "Pages", "12345"] {
            assert!(!is_page_number(t), "{t}");
        }
    }

    #[test]
    fn inline_grid_follows_label_before_closing_bracket() {
        let mut page = PageData {
            width: 600.,
            height: 800.,
            ..Default::default()
        };
        for x in [100., 120., 140.] {
            page.rulings.push(Ruling::vertical(x, 80., 100.));
        }
        for y in [80., 100.] {
            page.rulings.push(Ruling::horizontal(y, 100., 140.));
        }
        page.glyphs.extend(glyphs_at("編號（", 60., 94., 10.));
        page.glyphs.extend(glyphs_at("）", 145., 94., 10.));
        let layout = analyze(&page, 10.);
        assert!(matches!(layout.blocks.as_slice(),
            [Block::Paragraph(a), Block::Table(_), Block::Paragraph(b)]
            if a.text()=="編號（" && b.text()=="）"));
    }

    #[test]
    fn mixed_font_label_follows_baseline() {
        let mut page = PageData {
            width: 600.,
            height: 800.,
            ..Default::default()
        };
        page.glyphs.extend(glyphs_at("地", 50., 100., 10.));
        page.glyphs.extend(glyphs_at("址 Address", 110., 100., 12.));
        let layout = analyze(&page, 10.);
        let Block::Paragraph(label) = &layout.blocks[0] else {
            panic!("預期欄名")
        };
        assert_eq!(
            label.text().split_whitespace().collect::<String>(),
            "地址Address"
        );
    }

    #[test]
    fn page_with_text_and_table() {
        let mut page = PageData {
            width: 600.0,
            height: 800.0,
            ..Default::default()
        };
        page.glyphs.extend(glyphs_at("Report", 260.0, 60.0, 20.0));
        let body = "x".repeat(80);
        page.glyphs.extend(glyphs_at(&body, 50.0, 100.0, 10.0));
        // 2x2 表格 y 150..190
        for y in [150.0, 170.0, 190.0] {
            page.rulings.push(Ruling::horizontal(y, 50.0, 450.0));
        }
        for x in [50.0, 250.0, 450.0] {
            page.rulings.push(Ruling::vertical(x, 150.0, 190.0));
        }
        page.glyphs.extend(glyphs_at("A1", 55.0, 164.0, 10.0));
        page.glyphs.extend(glyphs_at("B1", 255.0, 164.0, 10.0));
        page.glyphs.extend(glyphs_at("A2", 55.0, 184.0, 10.0));
        page.glyphs.extend(glyphs_at("After", 50.0, 220.0, 10.0));

        let layout = analyze(&page, body_size([&page]));
        let kinds: Vec<&str> = layout
            .blocks
            .iter()
            .map(|b| match b {
                Block::Paragraph(_) => "p",
                Block::Table(_) => "t",
                Block::Separator(_) => "s",
            })
            .collect();
        assert_eq!(kinds, vec!["p", "p", "t", "p"]);
        let Block::Paragraph(title) = &layout.blocks[0] else {
            panic!()
        };
        assert_eq!(title.heading, Some(1));
        let Block::Table(t) = &layout.blocks[2] else {
            panic!()
        };
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[0].cells[1].paragraphs[0].text(), "B1");
        assert_eq!(t.rows[1].cells[1].paragraphs.len(), 0);
    }
}
