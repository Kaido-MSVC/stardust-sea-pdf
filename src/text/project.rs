//! 由文字事件取得逐字的位置。

use stardust_sea_pdf_engine::content::{Event, Text};
use stardust_sea_pdf_engine::text::{Cell, TextScene};
use stardust_sea_pdf_engine::{Error, Geometry, Mapping, Request, Result};

use super::{Char, Invisible, Options, PageText, Quad, minus, order};
use crate::extract;
use crate::extract::rust::combining;
use crate::model::Glyph;
use crate::raw_page::RawPage;

/// 一個字碼在顯示座標中的字身。
#[derive(Clone, Copy)]
struct Placed {
    quad: Quad,
    origin: [f64; 2],
    direction: [f64; 2],
}

/// 將一頁的文字事件轉為依閱讀順序排列的字元。
pub(crate) fn project(scene: &TextScene, number: usize, options: &Options) -> Result<PageText> {
    let raw = extract::rust::project(&scene.scene, Request::Compatibility)?;
    let size = [f64::from(raw.width), f64::from(raw.height)];
    let mut unmapped = 0;
    let found = read(scene, &raw, options, &mut unmapped)?;
    // 排序時每個字另需一份版面用的資料，並複製到新的順序。
    let bytes = found
        .len()
        .saturating_mul(size_of::<Char>() + size_of::<Glyph>());
    let _reserved = scene.reserve(bytes)?;
    let (data, _) = extract::compatibility::project(raw);
    let (chars, lines) = order::arrange(&found, data);
    Ok(PageText {
        number,
        size,
        chars,
        lines,
        unmapped,
        warnings: scene.scene.warnings.clone(),
    })
}

/// 依內容順序列出所有字元。
fn read(
    scene: &TextScene,
    raw: &RawPage,
    options: &Options,
    unmapped: &mut usize,
) -> Result<Vec<Char>> {
    let events = &scene.scene.events;
    let geometry = scene.scene.geometry;
    let mut hidden = vec![false; events.len()];
    let mut skipped = vec![false; events.len()];
    for &event in &raw.concealed {
        hidden[event] = true;
    }
    for &event in &raw.repeated {
        skipped[event] = true;
    }
    let cells = scene.cells();
    let mut chars = Vec::new();
    let mut index = 0;
    while let Some(event) = events.get(index) {
        let current = index;
        index += 1;
        let text = match event {
            // 不顯示的圖層，或只供圖樣與遮罩引用的內容。
            Event::Hidden(end) => {
                index = index.max(*end);
                continue;
            }
            Event::Text(text) if !skipped[current] => text,
            _ => continue,
        };
        let visible = !hidden[current];
        if !visible && options.invisible == Invisible::Exclude {
            continue;
        }
        if text.cluster.mapping == Mapping::Unknown {
            *unmapped += 1;
            continue;
        }
        if text.cluster.text.is_empty() {
            continue;
        }
        let first = cells.partition_point(|cell| cell.event < current);
        let last = first + covered(events, cells.get(first..).unwrap_or_default(), text);
        let parts: Vec<Placed> = cells
            .get(first..last)
            .unwrap_or_default()
            .iter()
            .filter_map(|cell| place(geometry, cell))
            .collect();
        // 座標超出可表示的範圍時沒有位置可用。
        if !parts.is_empty() {
            let size = text.font_size * geometry.unit;
            let shown = Shown {
                text,
                size,
                visible,
            };
            spread(&shown, &parts, &mut chars, unmapped)?;
        }
    }
    Ok(chars)
}

/// 共用同一段文字的字身數。只有 `ActualText` 會取代多個字碼。
fn covered(events: &[Event], cells: &[Cell], text: &Text) -> usize {
    if text.cluster.mapping != Mapping::ActualText {
        return cells.len().min(1);
    }
    // 第一個字碼已接上所有被取代的字碼，其餘字碼的文字已清空。
    let mut left = text.cluster.code.len();
    let mut count = cells.len().min(1);
    let own = |code: usize, left: usize| code > 0 && code < left;
    for cell in cells.iter().skip(1) {
        let Some(Event::Text(next)) = events.get(cell.event) else {
            break;
        };
        let code = next.cluster.code.len();
        if next.cluster.mapping != Mapping::ActualText
            || !next.cluster.text.is_empty()
            || !own(code, left)
        {
            break;
        }
        left -= code;
        count += 1;
    }
    count
}

fn place(geometry: Geometry, cell: &Cell) -> Option<Placed> {
    let point = |at| geometry.display(at).ok();
    let [a, b, c, d] = cell.corners;
    let origin = point(cell.origin)?;
    let ahead = minus(point(cell.toward)?, origin);
    let length = ahead[0].hypot(ahead[1]);
    let direction = if length > 0. && length.is_finite() {
        ahead.map(|value| value / length)
    } else {
        [1., 0.]
    };
    Some(Placed {
        quad: Quad([point(a)?, point(b)?, point(c)?, point(d)?]),
        origin,
        direction,
    })
}

/// 一個文字事件與它的外觀。
struct Shown<'a> {
    text: &'a Text,
    size: f64,
    visible: bool,
}

/// 把文字平均分配到 `parts` 依序接成的長度。
fn spread(
    shown: &Shown<'_>,
    parts: &[Placed],
    chars: &mut Vec<Char>,
    unmapped: &mut usize,
) -> Result<()> {
    let count = |value: usize| u32::try_from(value).map(f64::from);
    let cluster = &shown.text.cluster;
    let content = &cluster.text;
    let bases = content.chars().filter(|&ch| !combining(ch)).count().max(1);
    let share = count(bases).map_err(|_| Error::Limit)?.recip();
    let lengths: Vec<f64> = parts.iter().map(|part| length(&part.quad)).collect();
    let total: f64 = lengths.iter().sum();
    // 完全沒有寬度時，各字身視為等長。
    let even = count(parts.len()).map_err(|_| Error::Limit)?.recip();
    let weight = |index: usize| {
        if total > 0. {
            lengths[index] / total
        } else {
            even
        }
    };
    let (mut index, mut passed) = (0, 0.);
    let mut position = 0.;
    let mut previous: Option<Placed> = None;
    for ch in content.chars() {
        let placed = if let Some(base) = previous.filter(|_| combining(ch)) {
            base
        } else {
            let (from, to) = (position, position + share);
            position = to;
            let middle = f64::midpoint(from, to);
            while index + 1 < parts.len() && passed + weight(index) < middle {
                passed += weight(index);
                index += 1;
            }
            let within = |value: f64| match weight(index) {
                weight if weight > 0. => ((value - passed) / weight).clamp(0., 1.),
                _ => 0.,
            };
            slice(&parts[index], within(from), within(to))
        };
        previous = Some(placed);
        let ch = match ch {
            // 與補上的換行區分。
            '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => ' ',
            '\u{fffd}'..='\u{ffff}' => {
                *unmapped += 1;
                continue;
            }
            ch if ch.is_control() => {
                *unmapped += 1;
                continue;
            }
            ch => ch,
        };
        chars.try_reserve(1).map_err(|_| Error::Limit)?;
        chars.push(Char {
            ch,
            quad: placed.quad,
            origin: placed.origin,
            direction: placed.direction,
            size: shown.size,
            source: cluster.mapping,
            visible: shown.visible,
        });
    }
    Ok(())
}

fn length(quad: &Quad) -> f64 {
    let along = minus(quad.0[1], quad.0[0]);
    along[0].hypot(along[1])
}

/// 字身沿書寫方向的一部分。
fn slice(part: &Placed, from: f64, to: f64) -> Placed {
    // 整個字身維持原本的座標，不受捨入影響。
    if from <= 0. && to >= 1. {
        return *part;
    }
    let [a, b, c, d] = part.quad.0;
    let mix = |start: [f64; 2], end: [f64; 2], at: f64| {
        [0, 1].map(|axis| start[axis] + (end[axis] - start[axis]) * at)
    };
    let shift = mix(a, b, from);
    Placed {
        quad: Quad([shift, mix(a, b, to), mix(d, c, to), mix(d, c, from)]),
        origin: [0, 1].map(|axis| part.origin[axis] + shift[axis] - a[axis]),
        direction: part.direction,
    }
}
