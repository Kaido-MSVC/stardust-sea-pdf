//! 找出正文旁的側欄。側欄獨立分析後放在固定位置的文字框，不與正文交錯。
//!
//! 對齊的列、標籤與內容、表單與一般雙欄都可能在頁面一側有較窄的文字。
//! 沒有足夠依據時維持原本的版面。

use super::columns::{self, Item, ItemKind};
use super::{flow, lines, tables};
use crate::model::{Block, Figure, Glyph, PageData, PageLayout, Placement, Rect, Ruling};

/// 側欄與正文的最小間距（pt）。
const GUTTER: f32 = 8.;
/// 側欄寬度相對於全部文字的上限。
const MAX_WIDTH: f32 = 0.35;
/// 側欄可用的寬度相對於正文的上限，超過時視為一般雙欄。
const MAX_ROOM: f32 = 0.6;
/// 達正文寬度此比例的行視為寫滿。
const WIDE: f32 = 0.6;
/// 正文至少要有這個比例的行寫滿。
const MIN_WIDE: f32 = 0.4;
/// 側欄與旁邊的正文各至少要有的行數。
const MIN_LINES: usize = 3;
/// 一頁的行數超過此數量時不判斷。
const MAX_LINES: usize = 2000;
/// 兩行基線相差不到此倍數的字級視為同一列。
const LEVEL: f32 = 0.15;
/// 行距超過此倍數的字級視為不相連。
const APART: f32 = 1.6;

/// 側欄的位置。左右兩側以同一套規則判斷，左側先左右對調。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sidebar {
    /// 側欄在左側。
    left: bool,
    /// 與正文之間的分界。
    edge: f32,
    /// 側欄可延伸的上下範圍，以橫跨兩側的內容為界。
    room: [f32; 2],
    /// 與側欄並列的正文範圍。上方或下方有橫跨兩側的內容時，範圍外的正文另外分析。
    beside: [f32; 2],
}

impl Sidebar {
    fn contains(&self, rect: &Rect) -> bool {
        let beyond = if self.left {
            rect.cx() < self.edge
        } else {
            rect.cx() > self.edge
        };
        beyond && self.room[0] < rect.cy() && rect.cy() < self.room[1]
    }

    /// 0 至 2 為側欄上方、旁邊與下方的正文，3 為側欄。
    pub(crate) fn part(&self, rect: &Rect) -> usize {
        match rect.cy() {
            _ if self.contains(rect) => 3,
            y if y < self.beside[0] => 0,
            y if y > self.beside[1] => 2,
            _ => 1,
        }
    }
}

/// 一行文字的位置。
#[derive(Debug, Clone, Copy)]
struct Row {
    bbox: Rect,
    baseline: f32,
    size: f32,
    /// 含有兩個以上的文字，不只是數字或符號。
    words: bool,
}

/// 左右對調。
fn mirrored(rect: Rect, width: f32) -> Rect {
    Rect::new(width - rect.x1, rect.y0, width - rect.x0, rect.y1)
}

/// 分析有側欄的頁面。沒有側欄時為 `None`。
pub(super) fn analyze(page: &PageData, body_size: f32) -> Option<PageLayout> {
    let sidebar = find(page)?;
    let [above, beside, below, mut side] = divide(page, &sidebar);
    // 側欄的圖片固定在原位，文字框內只留文字與行內圖片。
    let (inline, pictures) = std::mem::take(&mut side.figures)
        .into_iter()
        .partition(|figure| figure.placement == Placement::Inline);
    side.figures = inline;
    let mut aside = super::flat(&side, body_size);
    for block in &mut aside.blocks {
        if let Block::Paragraph(paragraph) = block {
            // 與儲存格相同，不判斷標題與清單。
            paragraph.heading = None;
            paragraph.list = None;
        }
    }
    let mut layout = join([above, beside, below].map(|part| super::flat(&part, body_size)));
    // 底圖依原本的順序放在最前面。
    let fixed = page.figures.iter().filter(|figure| fixed(figure));
    layout.floats.splice(0..0, fixed.cloned());
    let pictures: Vec<Figure> = pictures;
    layout
        .floats
        .extend(pictures.into_iter().map(|figure| Figure {
            placement: Placement::Front,
            ..figure
        }));
    layout.floats.push(Figure {
        bbox: aside.content,
        placement: Placement::Front,
        blocks: aside.blocks,
        ..Figure::default()
    });
    Some(PageLayout {
        width: page.width,
        height: page.height,
        ..layout
    })
}

/// 底圖與疊在文字上的圖片，不影響文字的排列。
fn fixed(figure: &Figure) -> bool {
    matches!(figure.placement, Placement::Behind | Placement::Front)
}

/// 分成側欄上方、旁邊與下方的正文，以及側欄。
fn divide(page: &PageData, sidebar: &Sidebar) -> [PageData; 4] {
    let mut parts: [PageData; 4] = std::array::from_fn(|_| PageData {
        width: page.width,
        height: page.height,
        ..PageData::default()
    });
    let part = |rect: Rect| sidebar.part(&rect);
    for glyph in &page.glyphs {
        parts[part(glyph.bbox)].glyphs.push(glyph.clone());
    }
    for figure in page.figures.iter().filter(|figure| !fixed(figure)) {
        parts[part(figure.bbox)].figures.push(figure.clone());
    }
    for ruling in &page.rulings {
        parts[part(ruling.bbox())].rulings.push(*ruling);
    }
    for ruling in &page.underlines {
        parts[part(ruling.bbox())].underlines.push(*ruling);
    }
    for ruling in &page.rules {
        parts[part(ruling.bbox())].rules.push(*ruling);
    }
    for fill in &page.fills {
        parts[part(fill.0)].fills.push(*fill);
    }
    parts
}

/// 由上往下接起分段分析的正文。各段落保留原本的左右邊界。
fn join(parts: [PageLayout; 3]) -> PageLayout {
    let mut output = PageLayout::default();
    let mut count = 0;
    for mut part in parts {
        output.floats.append(&mut part.floats);
        if part.blocks.is_empty() {
            continue;
        }
        output.content = if output.blocks.is_empty() {
            part.content
        } else {
            output.content.union(&part.content)
        };
        output.blocks.append(&mut part.blocks);
        output.slack = part.slack;
        count += 1;
    }
    // 只有一段時，間距已經決定。
    if count > 1 {
        flow::arrange(&mut output.blocks, output.content.y0, flow::Flow::Columns);
    }
    output
}

/// 找出側欄。沒有足夠依據時為 `None`。
pub(crate) fn find(page: &PageData) -> Option<Sidebar> {
    let texts: Vec<Rect> = page.glyphs.iter().map(|g| g.bbox).collect();
    let area = Rect::new(0., 0., page.width, page.height);
    let grids: Vec<Rect> = tables::find(&page.rulings, &texts, area)
        .iter()
        .map(|grid| grid.bbox)
        .collect();
    let inside = |g: &&Glyph| {
        !grids
            .iter()
            .any(|grid| grid.contains_point(g.bbox.cx(), g.bbox.cy()))
    };
    let free: Vec<&Glyph> = page.glyphs.iter().filter(inside).collect();
    let rows: Vec<Row> = lines::column_lines(&free)
        .iter()
        .map(|line| Row {
            bbox: line.bbox,
            baseline: line.baseline,
            size: line.size,
            words: line.text().chars().filter(|c| c.is_alphabetic()).count() >= 2,
        })
        .collect();
    if rows.len() < 2 * MIN_LINES || rows.len() > MAX_LINES {
        return None;
    }
    let items: Vec<Item> = rows
        .iter()
        .map(|row| Item {
            bbox: row.bbox,
            kind: ItemKind::Text,
        })
        .collect();
    let columns = columns::is_multi(&items);
    // 可能橫跨兩側的內容。
    let mut solid = grids;
    let figures = page.figures.iter();
    solid.extend(
        figures
            .filter(|figure| matches!(figure.placement, Placement::Flow | Placement::Beside))
            .map(|figure| figure.bbox),
    );
    solid.extend(page.rules.iter().map(Ruling::bbox));
    let panels: Vec<Rect> = page
        .figures
        .iter()
        .filter(|figure| figure.placement == Placement::Behind)
        .map(|figure| figure.bbox)
        .collect();
    [false, true]
        .into_iter()
        .filter_map(|left| {
            let turn = |rect: &Rect| {
                if left {
                    mirrored(*rect, page.width)
                } else {
                    *rect
                }
            };
            let side = Side {
                width: page.width,
                rows: rows
                    .iter()
                    .map(|row| Row {
                        bbox: turn(&row.bbox),
                        ..*row
                    })
                    .collect(),
                solid: solid.iter().map(turn).collect(),
                panels: panels.iter().map(turn).collect(),
                columns,
            };
            let (count, found) = side.find()?;
            let edge = if left {
                page.width - found.edge
            } else {
                found.edge
            };
            Some((
                count,
                Sidebar {
                    left,
                    edge,
                    ..found
                },
            ))
        })
        .max_by_key(|(count, _)| *count)
        .map(|(_, found)| found)
}

/// 尋找右側的側欄。
struct Side {
    width: f32,
    rows: Vec<Row>,
    /// 表格、圖片與分隔線。
    solid: Vec<Rect>,
    /// 文字後方的底圖。
    panels: Vec<Rect>,
    /// 原本的規則已認定為多欄。
    columns: bool,
}

impl Side {
    /// 側欄的行數與位置，行數相同時取較寬的一組。
    fn find(&self) -> Option<(usize, Sidebar)> {
        let mut starts: Vec<f32> = self.rows.iter().map(|row| row.bbox.x0).collect();
        starts.sort_by(f32::total_cmp);
        starts.dedup_by(|a, b| *a - *b < 1.);
        let mut best: Option<(usize, Sidebar)> = None;
        for start in starts.into_iter().filter(|x| *x > 0.3 * self.width) {
            for found in self.from(start) {
                if best.as_ref().is_none_or(|(count, _)| found.0 > *count) {
                    best = Some(found);
                }
            }
        }
        best
    }

    /// 以 `start` 為左緣的側欄，以橫跨兩側的內容分開。
    fn from(&self, start: f32) -> Vec<(usize, Sidebar)> {
        let (mut inside, others): (Vec<Row>, Vec<Row>) =
            self.rows.iter().partition(|row| row.bbox.x0 >= start - 0.5);
        if inside.len() < MIN_LINES {
            return Vec::new();
        }
        let crossing = others
            .iter()
            .map(|row| row.bbox)
            .filter(|bbox| bbox.x1 > start - GUTTER)
            .chain(
                self.solid
                    .iter()
                    .copied()
                    .filter(|bbox| bbox.x0 < start - GUTTER && bbox.x1 > start),
            );
        let mut crossing: Vec<Rect> = crossing.collect();
        crossing.sort_by(|a, b| a.cy().total_cmp(&b.cy()));
        inside.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
        let level = |row: &Row| crossing.partition_point(|bbox| bbox.cy() < row.bbox.cy());
        inside
            .chunk_by(|a, b| level(a) == level(b))
            .filter_map(|side| {
                let index = level(&side[0]);
                let mut above = index.checked_sub(1).map(|i| crossing[i]);
                let mut side = side;
                // 緊接在橫跨整頁的文字之後，屬於同一段的末行。
                while let (Some(bbox), [first, next, ..]) = (above, side) {
                    let gap = first.bbox.y0 - bbox.y1;
                    if gap > (APART - 1.) * first.size || next.bbox.y0 - first.bbox.y1 <= gap + 1. {
                        break;
                    }
                    above = Some(first.bbox);
                    side = &side[1..];
                }
                let above = above.map(|bbox| bbox.cy());
                let below = crossing.get(index).map(Rect::cy);
                let room = [
                    above.unwrap_or(f32::NEG_INFINITY),
                    below.unwrap_or(f32::INFINITY),
                ];
                let found = self.judge(side, &others, room)?;
                Some((side.len(), found))
            })
            .collect()
    }

    fn judge(&self, side: &[Row], others: &[Row], room: [f32; 2]) -> Option<Sidebar> {
        let area = union(side.iter().map(|row| row.bbox))?;
        let mut main: Vec<Row> = others
            .iter()
            .filter(|row| (area.y0..=area.y1).contains(&row.bbox.cy()))
            .copied()
            .collect();
        main.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
        let body = union(main.iter().map(|row| row.bbox))?;
        let whole = union(self.rows.iter().map(|row| row.bbox))?;
        let wide = main
            .iter()
            .filter(|row| row.bbox.width() >= WIDE * body.width())
            .count();
        let words = side.iter().filter(|row| row.words).count();
        // 假設頁面左右的空白相同，側欄最多可用的寬度。
        let available = self.width - body.x0 - area.x0;
        let shaped = side.len() >= MIN_LINES
            && wide >= MIN_LINES
            && fraction(wide, main.len()) >= MIN_WIDE
            && fraction(words, side.len()) > 0.5
            && area.width() <= MAX_WIDTH * whole.width()
            && available.max(area.width()) <= MAX_ROOM * body.width();
        if !shaped || paired(side, &main) {
            return None;
        }
        let level = side
            .iter()
            .filter(|a| {
                main.iter()
                    .any(|b| (a.baseline - b.baseline).abs() < LEVEL * a.size.max(b.size))
            })
            .count();
        let panel = self.panels.iter().any(|panel| {
            panel.contains(&area, 2.)
                && panel.x0 >= body.x1 - 2.
                && panel.width() < 0.5 * self.width
        });
        if 2 * level > side.len() && !panel && !self.columns {
            return None;
        }
        let edge = f32::midpoint(body.x1, area.x0);
        Some(Sidebar {
            left: false,
            edge,
            room,
            beside: beside(others, body, room),
        })
    }
}

/// 由 `body` 向上下延伸到相連的各行，以 `room` 為界。沒有界線的一側不分段。
fn beside(others: &[Row], body: Rect, [above, below]: [f32; 2]) -> [f32; 2] {
    let mut rows: Vec<&Row> = others
        .iter()
        .filter(|row| above < row.bbox.cy() && row.bbox.cy() < below)
        .collect();
    rows.sort_by(|a, b| a.bbox.y0.total_cmp(&b.bbox.y0));
    let near = |gap: f32, row: &Row| gap <= (APART - 1.) * row.size;
    let (mut top, mut bottom) = (body.y0, body.y1);
    for row in rows.iter().rev().filter(|row| row.bbox.y0 < body.y0) {
        if near(top - row.bbox.y1, row) {
            top = top.min(row.bbox.y0);
        }
    }
    for row in rows.iter().filter(|row| row.bbox.y1 > body.y1) {
        if near(row.bbox.y0 - bottom, row) {
            bottom = bottom.max(row.bbox.y1);
        }
    }
    [
        if above.is_infinite() { above } else { top },
        if below.is_infinite() { below } else { bottom },
    ]
}

fn union(areas: impl Iterator<Item = Rect>) -> Option<Rect> {
    areas.reduce(|a, b| a.union(&b))
}

fn fraction(part: usize, whole: usize) -> f32 {
    let value = |count: usize| f32::from(u16::try_from(count).unwrap_or(u16::MAX));
    value(part) / value(whole).max(1.)
}

/// 側欄的各項分別對應正文的一組，也就是標籤與內容。兩者都依基線排序。
fn paired(side: &[Row], main: &[Row]) -> bool {
    let mut steps: Vec<f32> = main
        .windows(2)
        .map(|pair| pair[1].baseline - pair[0].baseline)
        .filter(|step| *step > 1.)
        .collect();
    steps.sort_by(f32::total_cmp);
    // 段落間距較大，取偏小的值作為行距。
    let Some(&pitch) = steps.get(steps.len() / 4) else {
        return false;
    };
    let apart: Vec<&[Row]> = side
        .windows(2)
        .filter(|pair| pair[1].baseline - pair[0].baseline > APART * pair[0].size)
        .collect();
    // 多數行緊接上一行時，間隔與正文行距成整數倍可能是巧合。
    let loose = 2 * apart.len() >= side.len() - 1;
    let matched = apart
        .iter()
        .filter(|pair| {
            let (from, to) = (pair[0].baseline, pair[1].baseline);
            let breaks = main.windows(2).any(|lines| {
                let (a, b) = (lines[0].baseline, lines[1].baseline);
                b - a > 1.25 * pitch && (from..to).contains(&f32::midpoint(a, b))
            });
            let count = (to - from) / pitch;
            breaks || (loose && count > 1.5 && (count - count.round()).abs() < 0.08)
        })
        .count();
    !apart.is_empty() && fraction(matched, apart.len()) >= 0.6
}

#[cfg(test)]
mod tests;
