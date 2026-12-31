//! 決定每個圖形以何種方式表達：表格框線、底色、底線、分隔線，或轉成圖片。

use std::ops::Range;

use super::lines::{self, is_cjk};
use super::tables::{self, TableGrid};
use crate::model::{Figure, Glyph, Label, PageData, Placement, Rect, Ruling, Run};
use crate::raw_page::RawPictureKind;

/// 超過此數量時不逐一分群，整頁圖形合為一張圖片。
const MAX_MARKS: usize = 5000;
/// 單頁分開輸出的圖片數上限，超過時合為一張。
const MAX_REGIONS: usize = 200;
/// 圖表內的文字超過此數量時，文字留在正文，圖形作為背景。
const MAX_LABEL_GLYPHS: usize = 600;

/// 字形與其基線方向。
#[derive(Debug, Clone)]
pub(crate) struct Placed {
    pub glyph: Glyph,
    pub event: usize,
    /// 基線起點。
    pub origin: (f32, f32),
    /// 順時針角度。
    pub angle: f32,
    pub advance: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MarkKind {
    Line(Ruling),
    /// 水平與垂直邊圍成的填色。
    Fill([u8; 3]),
    /// 螢光筆註解。
    Highlight([u8; 3]),
    /// 可能是項目符號的小圓點。
    Dot([u8; 3]),
    /// 白色填色，只在遮住其他圖形時有作用。
    White,
    Shape,
    Picture(RawPictureKind),
}

/// 一個圖形，或圖形中的一條線。
#[derive(Debug, Clone)]
pub(crate) struct Mark {
    /// 來源事件。
    pub events: Range<usize>,
    pub bbox: Rect,
    pub kind: MarkKind,
}

/// 尚未決定歸屬的頁面。
#[derive(Debug, Default)]
pub(crate) struct Sheet {
    pub width: f32,
    pub height: f32,
    pub glyphs: Vec<Placed>,
    pub marks: Vec<Mark>,
}

/// 需要轉成圖片的範圍。
#[derive(Debug)]
pub(crate) struct Region {
    pub bounds: Rect,
    pub events: Vec<Range<usize>>,
    /// 只含一張點陣圖，可直接取用像素。
    pub bitmap: bool,
    /// 只含沒有 Unicode 對照的字形。
    pub glyphs: bool,
    pub placement: Placement,
    pub labels: Vec<Label>,
}

/// 決定所有圖形的歸屬。沒有以原生格式表達的都列為區域。
pub(crate) fn assign(sheet: Sheet) -> (PageData, Vec<Region>) {
    let Sheet {
        width,
        height,
        mut glyphs,
        mut marks,
    } = sheet;
    let page = Rect::new(0., 0., width, height);
    dots(&mut marks, &mut glyphs);
    let mut data = PageData {
        width,
        height,
        ..PageData::default()
    };
    let grids = grids(&marks, &glyphs, page);
    let mut claimed: Vec<bool> = marks
        .iter()
        .map(|mark| mark.kind == MarkKind::White)
        .collect();
    let mut underlines = Vec::new();
    for (index, mark) in marks.iter().enumerate() {
        claimed[index] |= match mark.kind {
            MarkKind::Line(ruling) => {
                if grids.iter().any(|grid| on_grid(grid, &ruling)) {
                    data.rulings.push(ruling);
                    true
                } else if ruling.is_horizontal()
                    && marks.len() <= MAX_MARKS
                    && !divides(&ruling, &glyphs, width)
                {
                    let native = decorate(&ruling, &mut glyphs);
                    if native == Some(Decoration::Underline) {
                        underlines.push((index, ruling));
                    }
                    native.is_some()
                } else {
                    false
                }
            }
            MarkKind::Fill(color) => {
                if joint(mark, &marks) {
                    true
                } else if grids.iter().any(|grid| shades_cell(grid, &mark.bbox)) {
                    data.fills.push((mark.bbox, color));
                    true
                } else {
                    shade(mark, color, &mut glyphs, Fit::Tight)
                }
            }
            MarkKind::Highlight(color) => shade(mark, color, &mut glyphs, Fit::Loose),
            _ => false,
        };
    }
    let mut regions = clusters(&marks, &claimed);
    nest(&mut regions, &marks, page);
    // 圖表內的線段貼近標籤時不是底線。
    underlines.retain(|(index, ruling)| {
        let owner = regions
            .iter_mut()
            .find(|region| region.shapes >= 3 && region.bounds.contains(&ruling.bbox(), 0.5));
        if let Some(owner) = owner {
            owner.marks.push(*index);
            return false;
        }
        true
    });
    data.underlines
        .extend(underlines.into_iter().map(|(_, ruling)| ruling));
    regions.retain(|region| {
        let separate = region.marks.iter().all(|&index| {
            matches!(marks[index].kind, MarkKind::Line(ruling)
                if ruling.is_horizontal() && ruling.x1 - ruling.x0 >= 20.)
        });
        let inside = grids.iter().any(|grid| {
            grid.bbox
                .contains_point(region.bounds.cx(), region.bounds.cy())
        });
        if separate && !inside {
            data.rules
                .extend(region.marks.iter().filter_map(|&i| match marks[i].kind {
                    MarkKind::Line(ruling) => Some(ruling),
                    _ => None,
                }));
            return false;
        }
        true
    });
    let words = words(&glyphs, &grids);
    let mut output = Vec::new();
    for cluster in regions {
        let Some(mut region) = region(&cluster, &marks, page) else {
            continue;
        };
        let axis = include_axis(&mut region, &cluster, &words, page);
        let shapes = if axis { usize::MAX } else { cluster.shapes };
        place(&mut region, shapes, &mut glyphs, &grids, page);
        output.push(region);
    }
    rotated(&mut glyphs, &mut data.figures);
    data.glyphs = glyphs.into_iter().map(|placed| placed.glyph).collect();
    (data, output)
}

/// 群組的範圍與需要繪製的事件，包含遮在上方的白色圖形。
fn region(cluster: &Cluster, marks: &[Mark], page: Rect) -> Option<Region> {
    let whites = covering(marks, cluster);
    let bounds = clipped(cluster, marks, page)?;
    let mut kinds = cluster.marks.iter().map(|&index| marks[index].kind);
    let bitmap = cluster.marks.len() == 1
        && whites.is_empty()
        && kinds.next() == Some(MarkKind::Picture(RawPictureKind::Bitmap));
    let only_glyphs = cluster
        .marks
        .iter()
        .all(|&index| marks[index].kind == MarkKind::Picture(RawPictureKind::Glyph));
    let mut events: Vec<_> = cluster
        .marks
        .iter()
        .chain(&whites)
        .map(|&index| marks[index].events.clone())
        .collect();
    events.sort_by_key(|range| range.start);
    events.dedup();
    Some(Region {
        bounds,
        events,
        bitmap,
        glyphs: only_glyphs,
        placement: Placement::Flow,
        labels: Vec::new(),
    })
}

/// 文字左側的小圓點轉為項目符號，其他的視為一般圖形。
fn dots(marks: &mut Vec<Mark>, glyphs: &mut Vec<Placed>) {
    let texts = glyphs.len();
    marks.retain_mut(|mark| {
        let MarkKind::Dot(color) = mark.kind else {
            return true;
        };
        let bbox = mark.bbox;
        let leads = glyphs[..texts].iter().any(|placed| {
            let g = &placed.glyph;
            (0. ..=4. * g.size).contains(&(g.bbox.x0 - bbox.x1))
                && (g.bbox.y0..=g.bbox.y1).contains(&bbox.cy())
        }) && !glyphs[..texts].iter().any(|placed| {
            let g = &placed.glyph;
            (0. ..=1.5 * g.size).contains(&(bbox.x0 - g.bbox.x1))
                && (g.bbox.y0..=g.bbox.y1).contains(&bbox.cy())
        });
        if !leads {
            mark.kind = MarkKind::Shape;
            return true;
        }
        let size = bbox.height() * 2.5;
        let baseline = bbox.cy() + 0.3 * size;
        glyphs.push(Placed {
            event: mark.events.start,
            origin: (bbox.x0, baseline),
            angle: 0.,
            advance: bbox.width(),
            glyph: Glyph {
                ch: '•',
                bbox,
                baseline,
                size,
                color,
                ..Glyph::default()
            },
        });
        false
    });
}

/// 偵測表格，排除圖表的座標格線。
fn grids(marks: &[Mark], glyphs: &[Placed], page: Rect) -> Vec<TableGrid> {
    let rulings: Vec<Ruling> = marks
        .iter()
        .filter_map(|mark| match mark.kind {
            MarkKind::Line(ruling) if ruling.x1 - ruling.x0 + ruling.y1 - ruling.y0 > 3. => {
                Some(ruling)
            }
            _ => None,
        })
        .collect();
    let texts: Vec<Rect> = glyphs.iter().map(|placed| placed.glyph.bbox).collect();
    let mut grids = tables::find(&rulings, &texts, page);
    grids.retain(|grid| {
        let within = |rect: &Rect| grid.bbox.contains_point(rect.cx(), rect.cy());
        let drawn = |mark: &&Mark| {
            matches!(
                mark.kind,
                MarkKind::Shape | MarkKind::Picture(RawPictureKind::Drawing)
            )
        };
        let shapes = marks
            .iter()
            .filter(drawn)
            .filter(|mark| within(&mark.bbox))
            .count();
        let texts = glyphs
            .iter()
            .filter(|placed| within(&placed.glyph.bbox))
            .count();
        // 沒有文字又與曲線交錯的格線是圖案。
        let crossed = texts == 0
            && marks.iter().filter(drawn).any(|mark| {
                mark.bbox.intersects(&grid.bbox, 0.)
                    && !grid
                        .cells
                        .iter()
                        .any(|cell| cell.rect(grid).contains(&mark.bbox, 1.))
            });
        !crossed && (shapes < 3 || texts >= 4 * shapes)
    });
    grids
}

fn on_grid(grid: &TableGrid, ruling: &Ruling) -> bool {
    let near = |values: &[f32], at: f32| values.iter().any(|value| (value - at).abs() <= 3.6);
    grid.bbox.contains(&ruling.bbox(), 3.6)
        && if ruling.is_horizontal() {
            near(&grid.ys, ruling.y0)
        } else {
            near(&grid.xs, ruling.x0)
        }
}

/// 補在線條交點的小方塊。
fn joint(mark: &Mark, marks: &[Mark]) -> bool {
    const SIDE: f32 = 5.;
    mark.bbox.width() <= SIDE
        && mark.bbox.height() <= SIDE
        && marks.iter().any(|other| {
            matches!(other.kind, MarkKind::Line(ruling)
                if ruling.line.width + 0.6 >= mark.bbox.width().min(mark.bbox.height()))
                && other.bbox.intersects(&mark.bbox, 0.3)
        })
}

/// 填色完整涵蓋至少一個儲存格，且不超出表格。
fn shades_cell(grid: &TableGrid, fill: &Rect) -> bool {
    grid.bbox.contains(fill, 4.)
        && grid
            .cells
            .iter()
            .any(|cell| fill.contains(&cell.rect(grid), 2.))
}

#[derive(Clone, Copy, PartialEq)]
enum Fit {
    /// 填色須緊貼文字。
    Tight,
    Loose,
}

/// 填色範圍只有一行文字時改為文字底色。
fn shade(mark: &Mark, color: [u8; 3], glyphs: &mut [Placed], fit: Fit) -> bool {
    let area = mark.bbox;
    let inside: Vec<usize> = glyphs
        .iter()
        .enumerate()
        .filter(|(_, placed)| {
            let bbox = placed.glyph.bbox;
            placed.angle.abs() < 1. && area.contains_point(bbox.cx(), bbox.cy())
        })
        .map(|(index, _)| index)
        .collect();
    let Some(&first) = inside.first() else {
        return false;
    };
    if fit == Fit::Tight {
        let size = glyphs[first].glyph.size;
        let mut bounds = glyphs[first].glyph.bbox;
        for &index in &inside {
            let placed = &glyphs[index];
            bounds = bounds.union(&placed.glyph.bbox);
            if placed.event < mark.events.start || (placed.glyph.size - size).abs() > 0.3 * size {
                return false;
            }
        }
        if !(0.6 * size..=2.4 * size).contains(&area.height())
            || bounds.x0 - area.x0 > 1.5 * size
            || area.x1 - bounds.x1 > 1.5 * size
        {
            return false;
        }
    }
    for index in inside {
        glyphs[index].glyph.shade = Some(color);
    }
    true
}

/// 橫跨頁面且兩側都超出文字的線是分隔線。
fn divides(ruling: &Ruling, glyphs: &[Placed], width: f32) -> bool {
    if ruling.x1 - ruling.x0 < 0.6 * width {
        return false;
    }
    let near = glyphs
        .iter()
        .map(|placed| &placed.glyph)
        .filter(|g| super::underlines::below(ruling, g));
    let (mut left, mut right, mut size) = (f32::MAX, f32::MIN, 0_f32);
    for g in near {
        left = left.min(g.bbox.x0);
        right = right.max(g.bbox.x1);
        size = size.max(g.size);
    }
    left - ruling.x0 > 2. * size && ruling.x1 - right > 2. * size
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decoration {
    Underline,
    Strike,
}

/// 判斷水平線是文字的底線或刪除線。刪除線直接標記在文字上。
fn decorate(ruling: &Ruling, glyphs: &mut [Placed]) -> Option<Decoration> {
    let y = ruling.y0;
    let length = ruling.x1 - ruling.x0;
    let level = |placed: &Placed| placed.angle.abs() < 1.;
    let struck: Vec<usize> = glyphs
        .iter()
        .enumerate()
        .filter(|(_, placed)| {
            let g = &placed.glyph;
            level(placed)
                && (-0.6 * g.size..=-0.15 * g.size).contains(&(y - g.baseline))
                && (ruling.x0..=ruling.x1).contains(&g.bbox.cx())
        })
        .map(|(index, _)| index)
        .collect();
    let covered: f32 = struck
        .iter()
        .map(|&index| glyphs[index].glyph.bbox.width())
        .sum();
    if covered > 0.6 * length {
        for index in struck {
            glyphs[index].glyph.strike = true;
        }
        return Some(Decoration::Strike);
    }
    glyphs
        .iter()
        .any(|placed| {
            let g = &placed.glyph;
            level(placed)
                && super::underlines::below(ruling, g)
                && g.bbox.x1 >= ruling.x0 - 2. * g.size
                && g.bbox.x0 <= ruling.x1 + 2. * g.size
        })
        .then_some(Decoration::Underline)
}

struct Cluster {
    marks: Vec<usize>,
    bounds: Rect,
    /// 線條以外的圖形數。
    shapes: usize,
}

/// 兩個圖形視為相鄰的距離。獨立的圖片只在重疊或相接時合併。
fn reach(a: MarkKind, b: MarkKind) -> f32 {
    use RawPictureKind::{Bitmap, Glyph};
    match (a, b) {
        (MarkKind::Picture(Glyph), MarkKind::Picture(Glyph)) => 1.,
        (MarkKind::Picture(Glyph), _) | (_, MarkKind::Picture(Glyph)) => -1.,
        (MarkKind::Picture(Bitmap), _) | (_, MarkKind::Picture(Bitmap)) => 0.5,
        _ => 3.,
    }
}

/// 把鄰近的圖形合為一群，保留繪製順序。
fn clusters(marks: &[Mark], claimed: &[bool]) -> Vec<Cluster> {
    let free: Vec<usize> = (0..marks.len()).filter(|&i| !claimed[i]).collect();
    let mut parent: Vec<usize> = (0..free.len()).collect();
    if free.len() > MAX_MARKS {
        parent.fill(0);
    } else {
        for i in 0..free.len() {
            let a = &marks[free[i]];
            for j in i + 1..free.len() {
                let b = &marks[free[j]];
                if a.events == b.events || a.bbox.intersects(&b.bbox, reach(a.kind, b.kind)) {
                    let (ra, rb) = (root(&mut parent, i), root(&mut parent, j));
                    // 較小的編號為代表，群組依最早的圖形排序。
                    parent[ra.max(rb)] = ra.min(rb);
                }
            }
        }
    }
    let mut output: Vec<Cluster> = Vec::new();
    let mut slots = vec![usize::MAX; free.len()];
    for (i, &index) in free.iter().enumerate() {
        let representative = root(&mut parent, i);
        if slots[representative] == usize::MAX {
            slots[representative] = output.len();
            output.push(Cluster {
                marks: Vec::new(),
                bounds: marks[index].bbox,
                shapes: 0,
            });
        }
        let cluster = &mut output[slots[representative]];
        cluster.bounds = cluster.bounds.union(&marks[index].bbox);
        cluster.marks.push(index);
        cluster.shapes += usize::from(!matches!(marks[index].kind, MarkKind::Line(_)));
    }
    if output.len() > MAX_REGIONS {
        let bounds = output
            .iter()
            .map(|cluster| cluster.bounds)
            .reduce(|a, b| a.union(&b))
            .unwrap_or_default();
        return vec![Cluster {
            marks: free,
            bounds,
            shapes: 0,
        }];
    }
    output
}

/// 外框內的圖形與外框合為一群。佔去大半頁面的外框除外。
fn nest(clusters: &mut Vec<Cluster>, marks: &[Mark], page: Rect) {
    let mut index = 0;
    while index < clusters.len() {
        let inner = clusters[index].bounds;
        let glyphs = clusters[index]
            .marks
            .iter()
            .all(|&i| marks[i].kind == MarkKind::Picture(RawPictureKind::Glyph));
        let outer = (0..clusters.len()).find(|&other| {
            let bounds = clusters[other].bounds;
            other != index
                && bounds.area() <= 0.5 * page.area()
                && bounds.area() > inner.area()
                && bounds.contains(&inner, 1.)
        });
        let Some(outer) = outer.filter(|_| !glyphs) else {
            index += 1;
            continue;
        };
        let cluster = clusters.remove(index);
        let outer = &mut clusters[outer - usize::from(outer > index)];
        outer.marks.extend(cluster.marks);
        outer.marks.sort_unstable();
        outer.shapes += cluster.shapes;
    }
}

fn root(parent: &mut [usize], mut index: usize) -> usize {
    while parent[index] != index {
        parent[index] = parent[parent[index]];
        index = parent[index];
    }
    index
}

/// 畫在群組上方、會遮住部分內容的白色圖形。
fn covering(marks: &[Mark], cluster: &Cluster) -> Vec<usize> {
    let Some(first) = cluster.marks.iter().map(|&i| marks[i].events.start).min() else {
        return Vec::new();
    };
    (0..marks.len())
        .filter(|&i| {
            marks[i].kind == MarkKind::White
                && marks[i].events.start > first
                && cluster.marks.iter().any(|&other| {
                    marks[other].events.start < marks[i].events.start
                        && marks[other].bbox.intersects(&marks[i].bbox, 0.)
                })
        })
        .collect()
}

/// 限制在頁面內的範圍。線條外擴以免切到邊緣。
fn clipped(cluster: &Cluster, marks: &[Mark], page: Rect) -> Option<Rect> {
    let bitmaps = cluster
        .marks
        .iter()
        .all(|&index| marks[index].kind == MarkKind::Picture(RawPictureKind::Bitmap));
    let bounds = cluster.bounds.expand(if bitmaps { 0. } else { 0.75 });
    let bounds = Rect {
        x0: bounds.x0.max(page.x0),
        y0: bounds.y0.max(page.y0),
        x1: bounds.x1.min(page.x1),
        y1: bounds.y1.min(page.y1),
    };
    (bounds.width() > 0. && bounds.height() > 0.).then_some(bounds)
}

/// 表格以外的短文字及其範圍、字級。以很大的間距分開。
fn words(glyphs: &[Placed], grids: &[TableGrid]) -> Vec<(Rect, f32)> {
    const MAX_WORD: usize = 12;
    let mut level: Vec<&Glyph> = glyphs
        .iter()
        .filter(|placed| placed.angle.abs() < 1.)
        .map(|placed| &placed.glyph)
        .filter(|g| {
            !grids
                .iter()
                .any(|grid| grid.bbox.contains_point(g.bbox.cx(), g.bbox.cy()))
        })
        .collect();
    level.sort_by(|a, b| {
        a.baseline
            .total_cmp(&b.baseline)
            .then(a.bbox.x0.total_cmp(&b.bbox.x0))
    });
    level
        .chunk_by(|a, b| {
            (a.baseline - b.baseline).abs() < 0.1 * a.size && b.bbox.x0 - a.bbox.x1 < 0.8 * a.size
        })
        .filter(|word| word.len() <= MAX_WORD)
        .filter_map(|word| {
            let bbox = word.iter().map(|g| g.bbox).reduce(|a, b| a.union(&b))?;
            Some((bbox, word[0].size))
        })
        .collect()
}

/// 圖表外側緊鄰的座標軸文字納入圖表範圍。至少要有三段。
fn include_axis(region: &mut Region, cluster: &Cluster, words: &[(Rect, f32)], page: Rect) -> bool {
    let bounds = region.bounds;
    if cluster.marks.len() < 3
        || cluster.shapes == 0
        || bounds.width().min(bounds.height()) < 60.
        || bounds.area() > 0.7 * page.area()
    {
        return false;
    }
    let near: Vec<Rect> = words
        .iter()
        .filter(|(word, size)| {
            let (dx, dy) = (
                (bounds.x0 - word.x1).max(word.x0 - bounds.x1),
                (bounds.y0 - word.y1).max(word.y0 - bounds.y1),
            );
            let beside = (0. ..=1.2 * size).contains(&dx) && dy <= -0.4 * size;
            let below = (0. ..=1.2 * size).contains(&dy) && dx <= 0.5 * size - word.width();
            beside || below
        })
        .map(|(word, _)| *word)
        .collect();
    if near.len() < 3 {
        return false;
    }
    let area = near.iter().fold(bounds, |area, word| area.union(word));
    // 擴大後不可碰到其他文字。
    let crowded = words.iter().any(|(word, _)| {
        area.contains_point(word.cx(), word.cy())
            && !bounds.contains_point(word.cx(), word.cy())
            && !near.contains(word)
    });
    if !crowded {
        region.bounds = Rect::new(
            area.x0.max(page.x0),
            area.y0.max(page.y0),
            area.x1.min(page.x1),
            area.y1.min(page.y1),
        );
    }
    !crowded
}

/// 決定圖片與文字的關係，圖表內的文字移為標籤。
fn place(
    region: &mut Region,
    shapes: usize,
    glyphs: &mut Vec<Placed>,
    grids: &[TableGrid],
    page: Rect,
) {
    let bounds = region.bounds;
    let within = |placed: &Placed| {
        let bbox = placed.glyph.bbox;
        bounds.contains_point(bbox.cx(), bbox.cy())
    };
    let first = region.events.first().map_or(0, |range| range.start);
    let inside: Vec<&Placed> = glyphs.iter().filter(|placed| within(placed)).collect();
    let layer = if !inside.is_empty() && inside.iter().all(|placed| placed.event < first) {
        Placement::Front
    } else {
        Placement::Behind
    };
    let grid = grids
        .iter()
        .find(|grid| grid.bbox.contains_point(bounds.cx(), bounds.cy()));
    region.placement = if let Some(grid) = grid {
        let fits = grid
            .cells
            .iter()
            .any(|cell| cell.rect(grid).contains(&bounds, 3.));
        if !fits || !inside.is_empty() {
            layer
        } else if small(&bounds, glyphs) {
            Placement::Inline
        } else {
            Placement::Flow
        }
    } else if grids
        .iter()
        .any(|grid| bounds.contains_point(grid.bbox.cx(), grid.bbox.cy()))
    {
        layer
    } else if inside.is_empty() {
        if small(&bounds, glyphs) {
            Placement::Inline
        } else {
            beside(&bounds, glyphs)
        }
    } else if is_chart(&bounds, shapes, &inside, page) {
        let (mut labels, mut rest) = (Vec::new(), Vec::new());
        for placed in glyphs.drain(..) {
            if within(&placed) {
                labels.push(placed);
            } else {
                rest.push(placed);
            }
        }
        *glyphs = rest;
        let seal = is_seal(&bounds, &labels.iter().collect::<Vec<_>>());
        region.labels = self::labels(labels);
        if seal { layer } else { beside(&bounds, glyphs) }
    } else {
        layer
    };
}

fn small(bounds: &Rect, glyphs: &[Placed]) -> bool {
    glyphs.iter().any(|placed| {
        let g = &placed.glyph;
        placed.angle.abs() < 1.
            && bounds.height() <= 2.2 * g.size
            && bounds.width() <= 12. * g.size
            && g.bbox.y0 < bounds.cy()
            && bounds.cy() < g.bbox.y1
            && (g.bbox.x0 - bounds.x1).max(bounds.x0 - g.bbox.x1) <= 2.5 * g.size
    })
}

fn beside(bounds: &Rect, glyphs: &[Placed]) -> Placement {
    let shared = glyphs.iter().any(|placed| {
        let bbox = placed.glyph.bbox;
        bounds.y0 + 2. < bbox.cy() && bbox.cy() < bounds.y1 - 2.
    });
    if shared {
        Placement::Beside
    } else {
        Placement::Flow
    }
}

/// 印章等小框，框內的文字跟隨外框。
fn is_seal(bounds: &Rect, inside: &[&Placed]) -> bool {
    inside.len() <= 8
        && bounds.width().max(bounds.height()) <= 80.
        && inside
            .iter()
            .all(|placed| bounds.contains(&placed.glyph.bbox, 1.))
}

/// 圖形中只有分散的短文字。
fn is_chart(bounds: &Rect, shapes: usize, inside: &[&Placed], page: Rect) -> bool {
    if inside.len() > MAX_LABEL_GLYPHS
        || bounds.width() < 20.
        || bounds.height() < 20.
        || bounds.area() > 0.7 * page.area()
    {
        return false;
    }
    if is_seal(bounds, inside) {
        return true;
    }
    let level: Vec<&Glyph> = inside
        .iter()
        .filter(|placed| placed.angle.abs() < 1.)
        .map(|placed| &placed.glyph)
        .collect();
    let lines = lines::build_lines(&level);
    let longest = lines
        .iter()
        .map(|line| line.bbox.width())
        .fold(0., f32::max);
    longest <= 0.65 * bounds.width() && (shapes >= 8 || (shapes >= 3 && lines.len() >= 3))
}

/// 每行文字一個標籤。
fn labels(mut glyphs: Vec<Placed>) -> Vec<Label> {
    let mut figures = Vec::new();
    rotated(&mut glyphs, &mut figures);
    let level: Vec<&Glyph> = glyphs.iter().map(|placed| &placed.glyph).collect();
    let mut output: Vec<Label> = lines::build_lines(&level)
        .into_iter()
        .map(|line| {
            let height = 1.2 * line.size;
            Label {
                bbox: Rect::new(
                    line.bbox.x0,
                    line.baseline - 0.8 * height,
                    line.bbox.x1,
                    line.baseline + 0.2 * height,
                ),
                angle: 0.,
                runs: line.runs,
            }
        })
        .collect();
    output.extend(figures.into_iter().flat_map(|figure| figure.labels));
    output
}

/// 旋轉的文字無法排入段落，改為固定位置的標籤。
fn rotated(glyphs: &mut Vec<Placed>, figures: &mut Vec<Figure>) {
    let mut level = Vec::with_capacity(glyphs.len());
    let mut current: Vec<Placed> = Vec::new();
    let mut flush = |current: &mut Vec<Placed>| {
        if let Some(label) = tilted(current) {
            figures.push(Figure {
                bbox: label.bbox,
                picture: None,
                labels: vec![label],
                placement: Placement::Front,
                blocks: Vec::new(),
            });
        }
        current.clear();
    };
    for placed in glyphs.drain(..) {
        if placed.angle.abs() < 1. {
            level.push(placed);
            continue;
        }
        let follows = current.last().is_some_and(|last| {
            let (sin, cos) = last.angle.to_radians().sin_cos();
            let (dx, dy) = (
                placed.origin.0 - last.origin.0,
                placed.origin.1 - last.origin.1,
            );
            let size = last.glyph.size.max(placed.glyph.size);
            let gap = dx * cos + dy * sin - last.advance;
            (placed.angle - last.angle).abs() < 1.
                && (dy * cos - dx * sin).abs() < 0.35 * size
                && (-0.5 * size..=2. * size).contains(&gap)
        });
        if !follows {
            flush(&mut current);
        }
        current.push(placed);
    }
    flush(&mut current);
    *glyphs = level;
}

/// 同一基線上的旋轉文字。
fn tilted(glyphs: &[Placed]) -> Option<Label> {
    let (first, last) = (glyphs.first()?, glyphs.last()?);
    let (sin, cos) = first.angle.to_radians().sin_cos();
    let mut runs: Vec<Run> = Vec::new();
    let mut end: Option<(f32, f32)> = None;
    for placed in glyphs {
        let g = &placed.glyph;
        let gap = end.map_or(0., |(x, y)| {
            (placed.origin.0 - x) * cos + (placed.origin.1 - y) * sin
        });
        let space = end.is_some()
            && (g.space_before || (gap > 0.15 * g.size && !is_cjk(g.ch)) || gap > g.size);
        lines::append_glyph(&mut runs, g, 0., space);
        end = Some((
            placed.origin.0 + placed.advance * cos,
            placed.origin.1 + placed.advance * sin,
        ));
    }
    let (x, y) = first.origin;
    let length = (last.origin.0 - x) * cos
        + (last.origin.1 - y) * sin
        + last.advance.max(0.3 * last.glyph.size);
    let height = 1.2 * first.glyph.size;
    // 基線位於框高的五分之四處，中心在基線上方十分之三。
    let (cx, cy) = (
        x + cos * length / 2. + sin * 0.3 * height,
        y + sin * length / 2. - cos * 0.3 * height,
    );
    Some(Label {
        bbox: Rect::new(
            cx - length / 2.,
            cy - height / 2.,
            cx + length / 2.,
            cy + height / 2.,
        ),
        angle: first.angle,
        runs,
    })
}
