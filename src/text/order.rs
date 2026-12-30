//! 閱讀順序與補上的空白。沿用版面分析的行、欄、表格與側欄規則。

use stardust_sea_pdf_engine::Mapping;

use super::{Char, Quad, dot, minus};
use crate::layout::columns::{self, Item, ItemKind};
use crate::layout::lines::{self, is_cjk};
use crate::layout::{sidebar, tables};
use crate::model::{Glyph, PageData, Rect, Ruling};

/// 方向相差約 1 度以內視為平行。
pub(super) const PARALLEL: f64 = 0.9998;
/// 兩列基線相差不到此倍數的字級時視為同一列。
const LEVEL: f32 = 0.3;
/// 空白與相鄰文字的基線差異上限，與行切分相同。
const SAME_LINE: f32 = 0.35;
/// 版面分析略過不到此字級的文字，改依內容順序排列。
const TINY: f64 = 0.5;

/// 書寫方向的四個主要角度，順時針排列。其他角度為 `None`。
type Turn = Option<u8>;

fn turn(char: &Char) -> Turn {
    let [x, y] = char.direction;
    if char.size <= TINY {
        return None;
    }
    [x, y, -x, -y]
        .into_iter()
        .zip(0..)
        .find_map(|(along, turn)| (along > PARALLEL).then_some(turn))
}

/// 轉到書寫方向朝右的座標。
fn turned([x, y]: [f64; 2], [width, height]: [f64; 2], turn: u8) -> [f64; 2] {
    match turn {
        1 => [y, width - x],
        2 => [width - x, height - y],
        3 => [height - y, x],
        _ => [x, y],
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    Yes,
    No,
}

/// 一個行片段。
struct Row {
    /// 不含空白的字元。
    chars: Vec<usize>,
    turn: Turn,
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "座標已限制在 f32 的範圍，只供版面比較"
)]
fn narrow(value: f64) -> f32 {
    value as f32
}

struct Page<'a> {
    chars: &'a [Char],
    /// 與 `chars` 對應，已轉到各自的書寫方向。
    glyphs: Vec<Glyph>,
    turns: Vec<Turn>,
}

/// 依閱讀順序排列，並補上空白與換行。`data` 提供表格線與分隔線。
///
/// 回傳字元與各字元所在的行片段。
pub(super) fn arrange(chars: &[Char], data: PageData) -> (Vec<Char>, Vec<usize>) {
    let size = [f64::from(data.width), f64::from(data.height)];
    let turns: Vec<Turn> = chars.iter().map(turn).collect();
    let glyphs = chars.iter().zip(&turns).map(|(char, turn)| {
        let place = |point| turned(point, size, turn.unwrap_or(0));
        let corners = char.quad.0;
        let [start, baseline] = place(char.origin);
        let along = minus(corners[1], corners[0]);
        let end = start + along[0].hypot(along[1]);
        let across = corners.map(|corner| place(corner)[1]);
        let top = across.into_iter().fold(f64::INFINITY, f64::min);
        let bottom = across.into_iter().fold(f64::NEG_INFINITY, f64::max);
        Glyph {
            ch: char.ch,
            bbox: Rect::new(narrow(start), narrow(top), narrow(end), narrow(bottom)),
            baseline: narrow(baseline),
            size: narrow(char.size),
            ..Glyph::default()
        }
    });
    let page = Page {
        chars,
        glyphs: glyphs.collect(),
        turns,
    };
    let mut rows = Vec::new();
    let mut data = Some(data);
    // 看不見的文字通常疊在頁面內容上，分開排列才不會交錯。
    for shown in [Shown::Yes, Shown::No] {
        for turn in 0..4 {
            let picked = page.pick(shown, Some(turn));
            if picked.is_empty() {
                continue;
            }
            let area = if turn % 2 == 0 {
                size
            } else {
                [size[1], size[0]]
            };
            let sheet = data.take_if(|_| turn == 0 && shown == Shown::Yes);
            let sheet = sheet.unwrap_or_else(|| PageData {
                width: narrow(area[0]),
                height: narrow(area[1]),
                ..PageData::default()
            });
            let found = page.level_rows(&picked, sheet);
            rows.extend(found.into_iter().map(|chars| Row {
                chars,
                turn: Some(turn),
            }));
        }
        let picked = page.pick(shown, None);
        rows.extend(page.slanted_rows(&picked));
    }
    page.emit(&rows)
}

impl Page<'_> {
    fn pick(&self, shown: Shown, turn: Turn) -> Vec<usize> {
        let all = self.chars.iter().zip(&self.turns).enumerate();
        all.filter(|(_, (char, found))| {
            char.visible == (shown == Shown::Yes) && **found == turn && !char.ch.is_whitespace()
        })
        .map(|(index, _)| index)
        .collect()
    }

    /// 與主要角度平行的文字。
    fn level_rows(&self, picked: &[usize], mut sheet: PageData) -> Vec<Vec<usize>> {
        let glyphs: Vec<Glyph> = picked.iter().map(|&at| self.glyphs[at].clone()).collect();
        let area = Rect::new(0., 0., sheet.width, sheet.height);
        sheet.glyphs = glyphs;
        let sidebar = sidebar::find(&sheet);
        let glyphs = &sheet.glyphs;
        let part = |rect: &Rect| sidebar.as_ref().map_or(0, |sidebar| sidebar.part(rect));
        let mut rows = Vec::new();
        for index in 0..4 {
            let inside: Vec<&Glyph> = glyphs
                .iter()
                .filter(|glyph| part(&glyph.bbox) == index)
                .collect();
            let rulings: Vec<Ruling> = sheet
                .rulings
                .iter()
                .filter(|ruling| part(&ruling.bbox()) == index)
                .copied()
                .collect();
            for row in flat(&inside, &rulings, area) {
                let row = row.into_iter();
                rows.push(row.map(|glyph| picked[position(glyphs, glyph)]).collect());
            }
        }
        rows
    }

    /// 其他角度與沿曲線排列的文字，維持內容順序。
    fn slanted_rows(&self, picked: &[usize]) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::new();
        for &index in picked {
            let next = &self.chars[index];
            let joined = rows.last_mut().filter(|row| {
                row.chars.last().is_some_and(|&last| {
                    let last = &self.chars[last];
                    let gap = minus(next.origin, end(last));
                    gap[0].hypot(gap[1]) < 1.8 * last.size.max(next.size)
                        && dot(last.direction, next.direction) > 0.85
                })
            });
            match joined {
                Some(row) => row.chars.push(index),
                None => rows.push(Row {
                    chars: vec![index],
                    turn: None,
                }),
            }
        }
        rows
    }

    /// 檔案原有的空白放在前一個字之後，沒有時放在後一個字之前。
    fn blanks(&self) -> [Vec<Vec<usize>>; 2] {
        let mut after = vec![Vec::new(); self.chars.len()];
        let mut before = after.clone();
        let mut previous: Option<usize> = None;
        let mut waiting = Vec::new();
        for (index, char) in self.chars.iter().enumerate() {
            if !char.ch.is_whitespace() {
                for blank in std::mem::take(&mut waiting) {
                    if self.adjoins(blank, index) {
                        before[index].push(blank);
                    }
                }
                previous = Some(index);
            } else if let Some(previous) = previous.filter(|&found| self.adjoins(found, index)) {
                after[previous].push(index);
            } else {
                waiting.push(index);
            }
        }
        [before, after]
    }

    /// `next` 與 `first` 在同一行，而且在它之後。
    fn adjoins(&self, first: usize, next: usize) -> bool {
        let (a, b) = (&self.chars[first], &self.chars[next]);
        if a.visible != b.visible || self.turns[first] != self.turns[next] {
            return false;
        }
        if self.turns[first].is_none() {
            let gap = minus(b.origin, end(a));
            return gap[0].hypot(gap[1]) < 1.8 * a.size.max(b.size);
        }
        let (a, b) = (&self.glyphs[first], &self.glyphs[next]);
        (a.baseline - b.baseline).abs() <= SAME_LINE * a.size.max(b.size) && a.bbox.x0 <= b.bbox.x0
    }

    fn emit(&self, rows: &[Row]) -> (Vec<Char>, Vec<usize>) {
        let [before, after] = self.blanks();
        let mut output: Vec<Char> = Vec::new();
        let mut places: Vec<usize> = Vec::new();
        let mut last: Option<(&Row, usize)> = None;
        for (number, row) in rows.iter().enumerate() {
            for (place, &index) in row.chars.iter().enumerate() {
                let is_blank = output.last().is_some_and(|char| char.ch.is_whitespace())
                    || !before[index].is_empty();
                let gap = match last {
                    None => None,
                    Some((_, previous)) if place > 0 => {
                        (!is_blank && self.is_apart(previous, index)).then_some(' ')
                    }
                    Some((above, previous)) if self.is_level(above, previous, row, index) => {
                        (!is_blank).then_some(' ')
                    }
                    Some(_) => Some('\n'),
                };
                if let (Some(ch), Some((_, previous))) = (gap, last) {
                    let line = if place > 0 { number } else { number - 1 };
                    output.push(self.generated(ch, previous, index));
                    places.push(line);
                }
                let found = before[index].iter().chain([&index]).chain(&after[index]);
                for &index in found {
                    output.push(self.chars[index]);
                    places.push(number);
                }
                last = Some((row, index));
            }
        }
        (output, places)
    }

    /// 同一行的兩個字之間需要補空白。
    fn is_apart(&self, previous: usize, next: usize) -> bool {
        if self.turns[next].is_some() {
            return lines::needs_space(&self.glyphs[previous], &self.glyphs[next]);
        }
        let (a, b) = (&self.chars[previous], &self.chars[next]);
        let gap = dot(minus(b.origin, end(a)), a.direction);
        let wide = if is_cjk(a.ch) || is_cjk(b.ch) {
            1.
        } else {
            0.15
        };
        gap > wide * a.size.max(b.size)
    }

    /// 兩個片段在同一列，後者在右側。
    fn is_level(&self, above: &Row, previous: usize, row: &Row, next: usize) -> bool {
        let (a, b) = (&self.glyphs[previous], &self.glyphs[next]);
        above.turn.is_some()
            && above.turn == row.turn
            && self.chars[previous].visible == self.chars[next].visible
            && (a.baseline - b.baseline).abs() < LEVEL * a.size.max(b.size)
            && b.bbox.x0 >= a.bbox.x1
    }

    /// 補上的空白填滿兩字之間，換行沒有寬度。
    fn generated(&self, ch: char, previous: usize, next: usize) -> Char {
        let (a, b) = (&self.chars[previous], &self.chars[next]);
        let [_, top, bottom, _] = a.quad.0;
        let (far, near) = if ch == '\n' {
            (top, bottom)
        } else {
            (b.quad.0[0], b.quad.0[3])
        };
        Char {
            ch,
            quad: Quad([top, far, near, bottom]),
            origin: end(a),
            direction: a.direction,
            size: a.size,
            source: Mapping::Generated,
            visible: a.visible,
        }
    }
}

/// 字身在基線上的終點。
fn end(char: &Char) -> [f64; 2] {
    let along = minus(char.quad.0[1], char.quad.0[0]);
    [char.origin[0] + along[0], char.origin[1] + along[1]]
}

/// `glyph` 在 `glyphs` 的索引。
fn position(glyphs: &[Glyph], glyph: &Glyph) -> usize {
    let start = glyphs.as_ptr().addr();
    let offset = std::ptr::from_ref(glyph).addr().saturating_sub(start);
    offset / size_of::<Glyph>()
}

/// 沒有側欄的範圍：表格逐格讀取，其餘依欄排序。
fn flat<'g>(glyphs: &[&'g Glyph], rulings: &[Ruling], area: Rect) -> Vec<Vec<&'g Glyph>> {
    let texts: Vec<Rect> = glyphs.iter().map(|glyph| glyph.bbox).collect();
    let grids = tables::find(rulings, &texts, area);
    let mut inside: Vec<Vec<&Glyph>> = vec![Vec::new(); grids.len()];
    let mut free = Vec::new();
    for &glyph in glyphs {
        let (x, y) = (glyph.bbox.cx(), glyph.bbox.cy());
        match grids.iter().position(|grid| grid.bbox.contains_point(x, y)) {
            Some(index) => inside[index].push(glyph),
            None => free.push(glyph),
        }
    }
    let mut items = Vec::new();
    let mut contents: Vec<Vec<Vec<&Glyph>>> = Vec::new();
    let mut level: Option<(f32, f32)> = None;
    for piece in lines::column_pieces(&free) {
        let Some((first, rest)) = piece.split_first() else {
            continue;
        };
        let mut bbox = rest
            .iter()
            .fold(first.bbox, |all, next| all.union(&next.bbox));
        // 同一基線的文字高度可能不同，以第一個片段的上緣排序。
        match level {
            Some((baseline, top)) if (baseline - first.baseline).abs() < 0.01 => bbox.y0 = top,
            _ => level = Some((first.baseline, bbox.y0)),
        }
        items.push(Item {
            bbox,
            kind: ItemKind::Text,
        });
        contents.push(vec![piece]);
    }
    for (grid, glyphs) in grids.iter().zip(inside) {
        items.push(Item {
            bbox: grid.bbox,
            kind: ItemKind::Other,
        });
        contents.push(cells(grid, glyphs));
    }
    let order = columns::reading_order(&items);
    let order = order.into_iter();
    order
        .flat_map(|(index, _)| std::mem::take(&mut contents[index]))
        .collect()
}

/// 表格內的文字，由上而下、由左到右逐格排列。
fn cells<'g>(grid: &tables::TableGrid, mut glyphs: Vec<&'g Glyph>) -> Vec<Vec<&'g Glyph>> {
    let mut order: Vec<&tables::GridCell> = grid.cells.iter().collect();
    order.sort_by_key(|cell| (cell.row, cell.col));
    let mut rows = Vec::new();
    for cell in order {
        let rect = cell.rect(grid);
        let (within, others): (Vec<_>, Vec<_>) = glyphs
            .into_iter()
            .partition(|glyph| rect.contains_point(glyph.bbox.cx(), glyph.bbox.cy()));
        rows.extend(lines::plain_pieces(&within));
        glyphs = others;
    }
    rows.extend(lines::plain_pieces(&glyphs));
    rows
}
