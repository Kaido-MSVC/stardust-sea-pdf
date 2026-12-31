//! 找出每頁重複的頁首、頁尾與頁碼。

use std::collections::BTreeMap;

use super::blocks;
use super::flow;
use super::lines::{self, Line};
use super::tables;
use crate::model::{Block, Glyph, PageData, Paragraph, Rect, Run, RunKind};

/// 頁面上下邊緣的比例，只在此範圍內尋找。
const EDGE: f32 = 0.08;

/// 一頁的頁首與頁尾。
#[derive(Debug, Default)]
pub(crate) struct Running {
    pub header: Vec<Paragraph>,
    pub footer: Vec<Paragraph>,
    pub header_bottom: f32,
    pub footer_top: f32,
    pub number: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Edge {
    Top,
    Bottom,
}

/// 某一頁邊緣的一行文字。
struct Entry {
    page: usize,
    line: Line,
    /// 依序出現的阿拉伯數字，過長的數字不解析。
    numbers: Vec<Option<u32>>,
}

/// 取出重複的頁首與頁尾，並由頁面內容移除。
///
/// 只接受各頁內容相同、差異只有連續頁碼的文字。其他文字留在正文，不會捨棄。
pub(crate) fn extract(pages: &mut [PageData]) -> Vec<Running> {
    // 只有一頁時無從判斷是否重複。
    if pages.len() < 2 {
        return pages.iter().map(|_| Running::default()).collect();
    }
    let mut found: BTreeMap<(Edge, String), Vec<Entry>> = BTreeMap::new();
    for (page, data) in pages.iter().enumerate() {
        for (edge, line) in edges(data) {
            let text = line.text();
            let (key, numbers) = pattern(&text);
            if !key.is_empty() {
                found.entry((edge, key)).or_default().push(Entry {
                    page,
                    line,
                    numbers,
                });
            }
        }
    }
    let total = pages.len();
    let mut accepted: Vec<Vec<(Edge, Line)>> = (0..total).map(|_| Vec::new()).collect();
    let mut output: Vec<Running> = (0..total).map(|_| Running::default()).collect();
    for ((edge, _), entries) in found {
        let Some(counter) = accept(&entries, total) else {
            continue;
        };
        for Entry {
            page,
            mut line,
            numbers,
        } in entries
        {
            if let Counter::Page(position) = counter {
                if let Some(value) = numbers.get(position).copied().flatten() {
                    output[page].number = Some(value);
                    line.runs = with_field(&line.runs, position);
                }
            }
            accepted[page].push((edge, line));
        }
    }
    for edge in [Edge::Top, Edge::Bottom] {
        if intrudes(pages, &accepted, edge) {
            for (lines, running) in accepted.iter_mut().zip(&mut output) {
                lines.retain(|(side, _)| *side != edge);
                if lines.is_empty() {
                    running.number = None;
                }
            }
        }
    }
    for ((lines, data), running) in accepted.into_iter().zip(pages).zip(&mut output) {
        if lines.is_empty() {
            continue;
        }
        remove(data, &lines);
        finish(data, lines, running);
    }
    output
}

/// 頁首或頁尾旁還有各頁不同的文字。取出一部分會打亂同一行的內容。
fn intrudes(pages: &[PageData], accepted: &[Vec<(Edge, Line)>], edge: Edge) -> bool {
    let count = pages
        .iter()
        .zip(accepted)
        .filter(|(data, lines)| {
            let taken: Vec<Rect> = lines
                .iter()
                .filter(|(side, _)| *side == edge)
                .map(|(_, line)| line.bbox)
                .collect();
            let Some(area) = taken.iter().copied().reduce(|a, b| a.union(&b)) else {
                return false;
            };
            data.glyphs.iter().map(|g| g.bbox).any(|bbox| {
                let outward = match edge {
                    Edge::Top => bbox.cy() < area.y1,
                    Edge::Bottom => bbox.cy() > area.y0,
                };
                outward
                    && !taken
                        .iter()
                        .any(|line| line.contains_point(bbox.cx(), bbox.cy()))
            })
        })
        .count();
    count > pages.len() / 10
}

fn edges(data: &PageData) -> Vec<(Edge, Line)> {
    let limits = [data.height * EDGE, data.height * (1. - EDGE)];
    let page = Rect::new(0., 0., data.width, data.height);
    let texts: Vec<Rect> = data.glyphs.iter().map(|g| g.bbox).collect();
    let grids = tables::find(&data.rulings, &texts, page);
    let glyphs: Vec<&Glyph> = data
        .glyphs
        .iter()
        .filter(|g| g.bbox.cy() < limits[0] || g.bbox.cy() > limits[1])
        .filter(|g| {
            !grids
                .iter()
                .any(|grid| grid.bbox.contains_point(g.bbox.cx(), g.bbox.cy()))
        })
        .collect();
    lines::build_lines(&glyphs)
        .into_iter()
        .filter_map(|line| {
            if line.bbox.y1 < limits[0] {
                Some((Edge::Top, line))
            } else if line.bbox.y0 > limits[1] {
                Some((Edge::Bottom, line))
            } else {
                None
            }
        })
        .collect()
}

/// 以 `#` 取代每一段數字，並忽略空白。
fn pattern(text: &str) -> (String, Vec<Option<u32>>) {
    let (mut key, mut numbers, mut digits) = (String::new(), Vec::new(), String::new());
    for ch in text.chars().chain(['\0']) {
        if ch.is_ascii_digit() {
            digits.push(ch);
            continue;
        }
        if !digits.is_empty() {
            key.push('#');
            let value = (digits.len() <= 5).then(|| digits.parse().ok()).flatten();
            numbers.push(value);
            digits.clear();
        }
        if !ch.is_whitespace() && ch != '\0' {
            key.push(ch);
        }
    }
    (key, numbers)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counter {
    Constant,
    /// 頁碼是第幾段數字。
    Page(usize),
}

fn accept(entries: &[Entry], total: usize) -> Option<Counter> {
    // 同一頁出現兩次的文字不是頁首頁尾。
    if entries.windows(2).any(|pair| pair[0].page == pair[1].page) {
        return None;
    }
    let first = entries.first()?;
    let mut counter = Counter::Constant;
    for position in 0..first.numbers.len() {
        let value = |entry: &Entry| entry.numbers[position];
        let constant = entries.len() > 1 && entries.iter().all(|e| value(e) == value(first));
        // 單獨一頁的「1 / 1」只有第一個數字是頁碼。
        if constant || (entries.len() == 1 && counter != Counter::Constant) {
            continue;
        }
        let start = i64::from(value(first)?) - i64::try_from(first.page).ok()?;
        let counts = entries.iter().all(|entry| {
            value(entry).map(i64::from) == i64::try_from(entry.page).ok().map(|page| page + start)
        });
        // 只出現一次時，數字須等於頁次。
        if !counts || counter != Counter::Constant || (entries.len() == 1 && start != 1) {
            return None;
        }
        counter = Counter::Page(position);
    }
    if entries.len() == 1 {
        let numbered = counter != Counter::Constant && super::is_page_number(&first.line.text());
        return (total <= 2 && numbered).then_some(counter);
    }
    // 首頁常沒有頁首頁尾，其餘頁面只容許少數例外。
    let expected = total - usize::from(first.page > 0);
    (expected - entries.len() <= total / 10).then_some(counter)
}

/// 把指定的一段數字換成頁碼欄位。
fn with_field(runs: &[Run], position: usize) -> Vec<Run> {
    let mut output: Vec<Run> = Vec::new();
    let mut seen = 0;
    let mut inside = false;
    for run in runs {
        if run.kind != RunKind::Text {
            output.push(run.clone());
            continue;
        }
        for ch in run.text.chars() {
            let digit = ch.is_ascii_digit();
            if inside && !digit {
                seen += 1;
            }
            inside = digit;
            let field = digit && seen == position;
            let kind = if field {
                RunKind::PageNumber
            } else {
                RunKind::Text
            };
            match output.last_mut() {
                Some(last)
                    if last.kind == kind
                        && (field
                            || last.joins(&Run {
                                text: String::new(),
                                ..run.clone()
                            })) =>
                {
                    last.text.push(ch);
                }
                _ => output.push(Run {
                    kind,
                    text: ch.to_string(),
                    ..run.clone()
                }),
            }
        }
    }
    output
}

fn remove(data: &mut PageData, lines: &[(Edge, Line)]) {
    let (width, height) = (data.width, data.height);
    data.glyphs.retain(|g| {
        // 只移除位於邊緣的字元。
        let edge = g.bbox.cy() < height * EDGE || g.bbox.cy() > height * (1. - EDGE);
        !(edge
            && (0. ..=width).contains(&g.bbox.cx())
            && lines
                .iter()
                .any(|(_, line)| line.bbox.contains_point(g.bbox.cx(), g.bbox.cy())))
    });
}

fn finish(data: &PageData, lines: Vec<(Edge, Line)>, running: &mut Running) {
    let area = data
        .glyphs
        .iter()
        .map(|g| g.bbox)
        .chain(lines.iter().map(|(_, line)| line.bbox))
        .chain(data.rulings.iter().map(crate::model::Ruling::bbox))
        .reduce(|a, b| a.union(&b))
        .unwrap_or_default();
    let mut sides: [Vec<Line>; 2] = [Vec::new(), Vec::new()];
    for (edge, line) in lines {
        sides[usize::from(edge == Edge::Bottom)].push(line);
    }
    let [top, bottom] = sides.map(|mut lines| {
        lines.sort_by(|a, b| {
            a.baseline
                .total_cmp(&b.baseline)
                .then(a.bbox.x0.total_cmp(&b.bbox.x0))
        });
        lines
    });
    let bounds = |lines: &[Line]| lines.iter().map(|l| l.bbox).reduce(|a, b| a.union(&b));
    running.header_bottom = bounds(&top).map_or(0., |b| b.y1);
    running.footer_top = bounds(&bottom).map_or(data.height, |b| b.y0);
    let convert = |lines: &[Line]| -> Vec<Paragraph> {
        let mut paragraphs = blocks::paragraphs(lines, area, 0.);
        for paragraph in &mut paragraphs {
            paragraph.heading = None;
            paragraph.list = None;
        }
        let mut blocks: Vec<Block> = paragraphs.into_iter().map(Block::Paragraph).collect();
        if let Some(top) = flow::top(&blocks) {
            flow::arrange(&mut blocks, top, flow::Flow::Single);
        }
        blocks
            .into_iter()
            .filter_map(|block| match block {
                Block::Paragraph(paragraph) => Some(paragraph),
                _ => None,
            })
            .collect()
    };
    running.header = convert(&top);
    running.footer = convert(&bottom);
}
