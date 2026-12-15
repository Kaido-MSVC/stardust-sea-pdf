//! 把字元依基線聚合成行，並在大間距處切成「行片段」。

use crate::model::{Glyph, Rect, Run};

/// 一個行片段：同一基線、間距正常的一串字元
#[derive(Debug, Clone)]
pub struct Line {
    pub bbox: Rect,
    pub baseline: f32,
    pub size: f32,
    pub runs: Vec<Run>,
}

impl Line {
    pub fn text(&self) -> String {
        self.runs
            .iter()
            .map(|r| if r.tab { "\t" } else { r.text.as_str() })
            .collect()
    }
    pub fn first_char(&self) -> Option<char> {
        self.runs.iter().find_map(|r| r.text.chars().next())
    }
    pub fn last_char(&self) -> Option<char> {
        self.runs.iter().rev().find_map(|r| r.text.chars().last())
    }
}

/// 中日韓字元（不以空白分詞）
#[expect(clippy::as_conversions, reason = "沿用相容版面的小數與取樣換算")]
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x2FDF | 0x3000..=0x30FF | 0x3100..=0x312F | 0x31A0..=0x31FF |
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF |
        0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x2FA1F)
}

/// 切成不同片段的最小間距（以字級倍數計）
const SEGMENT_GAP: f32 = 1.8;

pub fn build_lines(glyphs: &[&Glyph]) -> Vec<Line> {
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

    for row in &mut rows {
        row.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
    }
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

fn split_rows(rows: &[Vec<&Glyph>], region: Region) -> Vec<Line> {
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
                out.push(make_line(&row[start..i]));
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

fn same_style(r: &Run, g: &Glyph) -> bool {
    r.font == g.font
        && (r.size - g.size).abs() < 0.6
        && r.bold == g.bold
        && r.italic == g.italic
        && r.underline == g.underline
        && r.color == g.color
}

#[expect(clippy::as_conversions, reason = "沿用相容版面的小數與取樣換算")]
#[expect(
    clippy::cast_precision_loss,
    reason = "取樣數量受相容頁面與字形上限約束，保留原版浮點度量"
)]
fn make_line(gs: &[&Glyph]) -> Line {
    let mut bbox = gs[0].bbox;
    let mut runs: Vec<Run> = Vec::new();
    let mut size_sum = 0.0;
    let mut prev: Option<&Glyph> = None;
    for &g in gs {
        bbox = bbox.union(&g.bbox);
        size_sum += g.size;
        // 依間距補空白；中日韓文字之間只有很大的間距才補
        let mut space = false;
        if let Some(p) = prev {
            let gap = g.bbox.x0 - p.bbox.x1;
            let size = p.size.max(g.size);
            // 項目符號後一律依一般間距補空白
            let cjk = (is_cjk(p.ch) || is_cjk(g.ch)) && p.ch != '•';
            // 補上的底線空白本身就是間距，其後不再加空白
            space = !p.underline
                && (g.space_before
                    || if cjk {
                        gap > 1.0 * size
                    } else {
                        gap > 0.15 * size
                    });
        }
        match runs.last_mut() {
            Some(r) if same_style(r, g) => {
                if space {
                    r.text.push(' ');
                }
                r.text.push(g.ch);
            }
            _ => {
                if space {
                    if let Some(r) = runs.last_mut() {
                        r.text.push(' ');
                    }
                }
                runs.push(Run {
                    text: g.ch.to_string(),
                    font: g.font.clone(),
                    size: g.size,
                    bold: g.bold,
                    italic: g.italic,
                    underline: g.underline,
                    color: g.color,
                    tab: false,
                });
            }
        }
        prev = Some(g);
    }
    let baseline = gs.iter().map(|g| g.baseline).sum::<f32>() / gs.len() as f32;
    Line {
        bbox,
        baseline,
        size: size_sum / gs.len() as f32,
        runs,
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
                    bold: false,
                    italic: false,
                    color: [0, 0, 0],
                    space_before: std::mem::take(&mut space),
                    underline: false,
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
