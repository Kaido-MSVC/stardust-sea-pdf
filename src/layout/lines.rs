//! 把字元依基線聚合成行，並在大間距處切成「行片段」。

use crate::model::{Glyph, Rect, Run, RunKind};

/// 一個行片段：同一基線、間距正常的一串字元
#[derive(Debug, Clone)]
pub(crate) struct Line {
    pub bbox: Rect,
    pub baseline: f32,
    pub size: f32,
    pub runs: Vec<Run>,
    /// 前幾個字元的左緣，供清單標記之後的文字對齊。
    pub heads: Vec<f32>,
    /// 第一個詞的寬度。
    pub first_word: f32,
    /// 最後一列的基線，只有合併多列的欄位才與 `baseline` 不同。
    pub last: f32,
}

/// [`Line::heads`] 保留的字元數。
const HEADS: usize = 8;

impl Line {
    pub(crate) fn text(&self) -> String {
        self.runs
            .iter()
            .map(|r| if r.is_tab() { "\t" } else { r.text.as_str() })
            .collect()
    }

    pub(crate) fn has_tab(&self) -> bool {
        self.runs.iter().any(Run::is_tab)
    }

    pub(crate) fn first_char(&self) -> Option<char> {
        self.runs.iter().find_map(|r| r.text.chars().next())
    }
    pub(crate) fn last_char(&self) -> Option<char> {
        self.runs.iter().rev().find_map(|r| r.text.chars().last())
    }
}

/// 中日韓字元（不以空白分詞）
#[expect(clippy::as_conversions, reason = "沿用相容版面的小數與取樣換算")]
pub(crate) fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x2FDF | 0x3000..=0x30FF | 0x3100..=0x312F | 0x31A0..=0x31FF |
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF |
        0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x2FA1F)
}

/// 上標與下標相對於鄰近文字的字級上限。
const SCRIPT: f32 = 0.8;

/// 切成不同片段的最小間距（以字級倍數計）
const SEGMENT_GAP: f32 = 1.8;

pub(crate) fn build_lines(glyphs: &[&Glyph]) -> Vec<Line> {
    segments(glyphs, Region::Plain)
}

#[derive(Clone, Copy)]
enum Region {
    Plain,
    Column,
    Cell,
}

pub(super) fn column_lines(glyphs: &[&Glyph]) -> Vec<Line> {
    segments(glyphs, Region::Column)
}

/// 同格內仍可能有多欄。先保留窄間隔，僅在找到交錯欄群時採用。
pub(super) fn cell_lines(glyphs: &[&Glyph]) -> Vec<Line> {
    segments(glyphs, Region::Cell)
}

fn segments(glyphs: &[&Glyph], region: Region) -> Vec<Line> {
    let rows = baseline_rows(glyphs);
    if matches!(region, Region::Cell) && rows.len() >= 2 {
        let fine = split_rows(&rows, region);
        if let Some(grouped) = super::fields::group(&fine, super::fields::CELL_LEADING) {
            return grouped;
        }
    }
    let fallback = if matches!(region, Region::Column) {
        region
    } else {
        Region::Plain
    };
    split_rows(&rows, fallback)
}

/// 與 [`column_lines`] 相同的行片段，保留個別字元。
pub(crate) fn column_pieces<'g>(glyphs: &[&'g Glyph]) -> Vec<Vec<&'g Glyph>> {
    let rows = baseline_rows(glyphs);
    let found = pieces(&rows, Region::Column);
    found.into_iter().map(<[_]>::to_vec).collect()
}

/// 與 [`build_lines`] 相同的行片段，保留個別字元。
pub(crate) fn plain_pieces<'g>(glyphs: &[&'g Glyph]) -> Vec<Vec<&'g Glyph>> {
    let rows = baseline_rows(glyphs);
    let found = pieces(&rows, Region::Plain);
    found.into_iter().map(<[_]>::to_vec).collect()
}

/// 依基線分成由上而下的列，列內由左到右。
fn baseline_rows<'g>(glyphs: &[&'g Glyph]) -> Vec<Vec<&'g Glyph>> {
    let mut gs: Vec<&Glyph> = glyphs
        .iter()
        .copied()
        .filter(|g| (g.underline || !g.ch.is_whitespace()) && !g.ch.is_control() && g.size > 0.5)
        .collect();
    if gs.is_empty() {
        return Vec::new();
    }
    gs.sort_by(|a, b| {
        a.baseline
            .total_cmp(&b.baseline)
            .then(a.bbox.x0.total_cmp(&b.bbox.x0))
    });

    // 依基線分群
    let mut rows: Vec<Vec<&Glyph>> = Vec::new();
    let mut row_base = f32::NAN;
    let mut row_size = 0.0f32;
    for g in gs {
        let tol = 0.35 * row_size.max(g.size);
        if rows.is_empty() || (g.baseline - row_base).abs() > tol {
            rows.push(vec![g]);
            row_base = g.baseline;
            row_size = g.size;
        } else {
            if let Some(row) = rows.last_mut() {
                row.push(g);
            }
            row_size = row_size.max(g.size);
        }
    }

    let mut rows = attach_scripts(rows);
    for row in &mut rows {
        row.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
    }
    rows
}

/// 上標與下標是緊鄰大字右側的小字，併入大字所在的一行。
fn attach_scripts(mut rows: Vec<Vec<&Glyph>>) -> Vec<Vec<&Glyph>> {
    for index in 0..rows.len() {
        let mut small = std::mem::take(&mut rows[index]);
        small.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
        let mut kept = Vec::with_capacity(small.len());
        for word in small.chunk_by(|a, b| b.bbox.x0 - a.bbox.x1 < 0.3 * a.size) {
            let first = word[0];
            let near = |row: &Vec<&Glyph>| {
                word.len() <= 6
                    && row.iter().any(|g| {
                        let gap = first.bbox.x0 - g.bbox.x1;
                        first.size < SCRIPT * g.size
                            && (-0.2 * g.size..=0.25 * g.size).contains(&gap)
                            && (first.baseline - g.baseline).abs() < 0.6 * g.size
                    })
            };
            let target = [index.checked_sub(1), Some(index + 1)]
                .into_iter()
                .flatten()
                .find(|&other| rows.get(other).is_some_and(near));
            match target {
                Some(other) => rows[other].extend(word),
                None => kept.extend(word),
            }
        }
        rows[index].splice(0..0, kept);
    }
    rows.retain(|row| !row.is_empty());
    rows
}

fn split_rows(rows: &[Vec<&Glyph>], region: Region) -> Vec<Line> {
    pieces(rows, region).into_iter().map(make_line).collect()
}

/// 在大間距處切開每一列。
fn pieces<'r, 'g>(rows: &'r [Vec<&'g Glyph>], region: Region) -> Vec<&'r [&'g Glyph]> {
    let mut out = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        let mut start = 0;
        for i in 1..=row.len() {
            let split = i == row.len() || {
                let prev = row[i - 1];
                let cur = row[i];
                let size = prev.size.max(cur.size);
                let distance = cur.bbox.x0 - prev.bbox.x1;
                distance > SEGMENT_GAP * size
                    || match region {
                        Region::Plain => false,
                        Region::Column => {
                            distance > 0.8 * size && is_cjk(cur.ch) && repeated_gap(rows, idx, cur)
                        }
                        Region::Cell => {
                            distance > 0.45 * size
                                && (!cur.space_before
                                    || (cur.baseline - prev.baseline).abs() > 0.1 * size)
                        }
                    }
            };
            if split {
                out.push(&row[start..i]);
                start = i;
            }
        }
    }
    out
}

// 上下兩列可能夾有垂直置中的值。只查鄰近基線，對已排序的字形二分搜尋。
fn repeated_gap(rows: &[Vec<&Glyph>], idx: usize, g: &Glyph) -> bool {
    let tolerance = 0.2 * g.size;
    (idx.saturating_sub(2)..(idx + 3).min(rows.len())).any(|j| {
        let row = &rows[j];
        if j == idx || (g.baseline - row[0].baseline).abs() > 1.8 * g.size {
            return false;
        }
        let i = row.partition_point(|other| other.bbox.x0 < g.bbox.x0 - tolerance);
        i > 0
            && row.get(i).is_some_and(|other| {
                other.bbox.x0 <= g.bbox.x0 + tolerance
                    && is_cjk(other.ch)
                    && other.bbox.x0 - row[i - 1].bbox.x1 > 0.8 * other.size
            })
    })
}

/// 接上一個字元，樣式相同時併入最後一段文字。
#[expect(clippy::fn_params_excessive_bools, reason = "只表示是否先補空白")]
pub(super) fn append_glyph(runs: &mut Vec<Run>, g: &Glyph, raise: f32, space: bool) {
    // 行內圖片先記錄編號，由版面分析換成圖片。
    let (kind, text) = match g.figure {
        Some(index) => (RunKind::Inline(index), String::new()),
        None => (RunKind::Text, g.ch.to_string()),
    };
    let run = Run {
        kind,
        text,
        font: g.font.clone(),
        size: g.size,
        bold: g.bold,
        italic: g.italic,
        underline: g.underline,
        strike: g.strike,
        raise,
        color: g.color,
        shade: g.shade,
        link: g.link.clone(),
    };
    if space {
        if let Some(last) = runs.last_mut().filter(|run| run.kind == RunKind::Text) {
            last.text.push(' ');
        }
    }
    match runs.last_mut() {
        Some(last) if last.joins(&run) => last.text.push(g.ch),
        _ => runs.push(run),
    }
}

/// 依間距補空白；中日韓文字之間只有很大的間距才補
pub(crate) fn needs_space(p: &Glyph, g: &Glyph) -> bool {
    let gap = g.bbox.x0 - p.bbox.x1;
    let size = p.size.max(g.size);
    // 項目符號後一律依一般間距補空白
    let cjk = (is_cjk(p.ch) || is_cjk(g.ch)) && p.ch != '•';
    // 補上的底線空白本身就是間距，其後不再加空白
    !p.underline
        && (g.space_before
            || if cjk {
                gap > 1.0 * size
            } else {
                gap > 0.15 * size
            })
}

fn make_line(gs: &[&Glyph]) -> Line {
    let mut bbox = gs[0].bbox;
    let mut runs: Vec<Run> = Vec::new();
    // 上標與下標不計入整行的基線與字級。
    let main = gs
        .iter()
        .copied()
        .reduce(|a, b| if b.size > a.size { b } else { a })
        .unwrap_or(gs[0]);
    let raise = |g: &Glyph| {
        let distance = main.baseline - g.baseline;
        let script = g.size < SCRIPT * main.size && distance.abs() > 0.12 * main.size;
        if script { distance } else { 0. }
    };
    let (mut size_sum, mut baseline_sum, mut count) = (0., 0., 0.);
    let mut first_word = 0.;
    let mut prev: Option<&Glyph> = None;
    for &g in gs {
        bbox = bbox.union(&g.bbox);
        let raise = raise(g);
        if raise == 0. {
            size_sum += g.size;
            baseline_sum += g.baseline;
            count += 1.;
        }
        let space = prev.is_some_and(|p| needs_space(p, g));
        if first_word == 0. && prev.is_some_and(|p| space || is_cjk(p.ch) || is_cjk(g.ch)) {
            first_word = prev.map_or(0., |p| p.bbox.x1 - gs[0].bbox.x0);
        }
        append_glyph(&mut runs, g, raise + g.raise, space);
        prev = Some(g);
    }
    let baseline = baseline_sum / count;
    if first_word == 0. {
        first_word = bbox.width();
    }
    Line {
        bbox,
        baseline,
        size: size_sum / count,
        runs,
        first_word,
        last: baseline,
        heads: gs.iter().take(HEADS).map(|g| g.bbox.x0).collect(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 測試用：在 (x, baseline) 依序排出字元，每字寬 0.5*size（CJK 為 1*size）
    pub(crate) fn glyphs_at(text: &str, x: f32, baseline: f32, size: f32) -> Vec<Glyph> {
        let mut out = Vec::new();
        let mut cx = x;
        let mut space = false;
        for ch in text.chars() {
            let w = if is_cjk(ch) { size } else { size * 0.5 };
            if ch == ' ' {
                space = true;
            } else {
                out.push(Glyph {
                    ch,
                    bbox: Rect::new(cx, baseline - size * 0.8, cx + w, baseline + size * 0.2),
                    baseline,
                    size,
                    font: "Test".into(),
                    space_before: std::mem::take(&mut space),
                    ..Glyph::default()
                });
            }
            cx += if ch == ' ' { size * 0.3 } else { w };
        }
        out
    }

    #[test]
    fn neighboring_slots_can_have_a_centered_entry_between_their_baselines() {
        let mut g = glyphs_at("甲", 80., 50., 10.);
        g.extend(glyphs_at("樓", 100., 50., 10.));
        g.extend(glyphs_at("乙", 20., 56., 10.));
        g.extend(glyphs_at("號", 80., 63., 10.));
        g.extend(glyphs_at("室", 100., 63., 10.));
        let refs: Vec<_> = g.iter().collect();
        let pieces: Vec<_> = column_lines(&refs).iter().map(Line::text).collect();
        assert_eq!(pieces, ["甲", "樓", "乙", "號", "室"]);
        assert_eq!(column_lines(&refs[..2]).len(), 1);
    }

    #[test]
    fn words_get_spaces() {
        let g = glyphs_at("Hello world", 10.0, 100.0, 10.0);
        let refs: Vec<&Glyph> = g.iter().collect();
        let lines = build_lines(&refs);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text(), "Hello world");
    }

    #[test]
    fn cjk_has_no_spaces() {
        let g = glyphs_at("繁體中文測試", 10.0, 100.0, 12.0);
        let refs: Vec<&Glyph> = g.iter().collect();
        assert_eq!(build_lines(&refs)[0].text(), "繁體中文測試");
    }

    #[test]
    fn explicit_space_between_cjk_kept() {
        let g = glyphs_at("一月 二月", 10.0, 100.0, 10.0);
        let refs: Vec<&Glyph> = g.iter().collect();
        assert_eq!(build_lines(&refs)[0].text(), "一月 二月");
    }

    #[test]
    fn two_rows_and_big_gap_split() {
        let mut g = glyphs_at("Left", 10.0, 100.0, 10.0);
        g.extend(glyphs_at("Right", 300.0, 100.5, 10.0));
        g.extend(glyphs_at("Next", 10.0, 114.0, 10.0));
        let refs: Vec<&Glyph> = g.iter().collect();
        let lines = build_lines(&refs);
        let texts: Vec<String> = lines.iter().map(Line::text).collect();
        assert_eq!(texts, vec!["Left", "Right", "Next"]);
    }

    #[test]
    fn style_change_makes_new_run() {
        let mut g = glyphs_at("ab", 10.0, 100.0, 10.0);
        let mut b = glyphs_at("cd", 20.0, 100.0, 10.0);
        for x in &mut b {
            x.bold = true;
        }
        g.extend(b);
        let refs: Vec<&Glyph> = g.iter().collect();
        let lines = build_lines(&refs);
        assert_eq!(lines[0].runs.len(), 2);
        assert!(lines[0].runs[1].bold);
    }
}
