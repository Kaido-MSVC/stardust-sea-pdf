//! 在既有欄區或單一儲存格內辨識交錯的短欄群。
use super::blocks::{append_runs, tab_after};
use super::lines::Line;
use crate::model::Run;

// 超出短表單區塊的範圍時沿用原有段落規則。
const MAX_PARTS: usize = 64;

/// 已由表格框線隔開的內容允許較寬的行距。
pub(super) const CELL_LEADING: f32 = 1.55;
pub(super) const COLUMN_LEADING: f32 = 1.32;

pub(super) fn group(lines: &[Line], leading: f32) -> Option<Vec<Line>> {
    let mut output = Vec::new();
    let mut copied = 0;
    let mut start = 0;
    while start < lines.len() {
        let mut end = start + 1;
        while end < lines.len() {
            let a = &lines[end - 1];
            let b = &lines[end];
            let size = a.size.max(b.size);
            if (b.baseline - a.baseline).abs() > leading * size
                || b.bbox.width() > 24. * size
                || a.bbox.width() > 24. * size
            {
                break;
            }
            end += 1;
        }
        if let Some(line) = band(&lines[start..end]) {
            output.extend_from_slice(&lines[copied..start]);
            output.push(line);
            copied = end;
        }
        start = end;
    }
    if copied == 0 {
        return None;
    }
    output.extend_from_slice(&lines[copied..]);
    Some(output)
}

fn band(lines: &[Line]) -> Option<Line> {
    if !(3..=MAX_PARTS).contains(&lines.len()) {
        return None;
    }
    // 基線完全對齊的多列資料仍須逐列讀取。
    let staggered = lines.windows(2).any(|pair| {
        let (a, b) = (&pair[0], &pair[1]);
        let gap = (a.baseline - b.baseline).abs() / a.size.max(b.size);
        (0.30..1.).contains(&gap) && (a.bbox.x1 <= b.bbox.x0 || b.bbox.x1 <= a.bbox.x0)
    });
    if !staggered {
        return None;
    }
    let mut sorted: Vec<_> = lines.iter().collect();
    sorted.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
    let mut columns: Vec<Vec<&Line>> = Vec::new();
    let mut right = f32::NEG_INFINITY;
    for l in sorted {
        if l.bbox.x0 >= right {
            columns.push(Vec::new());
        }
        columns.last_mut()?.push(l);
        right = right.max(l.bbox.x1);
    }
    // 至少兩欄跨列，或有單列欄位位於上下選項之間。
    let stacked = columns.iter().filter(|c| c.len() > 1).count();
    let inset = columns.iter().any(|c| {
        c.len() == 1
            && c[0].baseline > lines[0].baseline + 0.3 * c[0].size
            && c[0].baseline < lines[lines.len() - 1].baseline - 0.3 * c[0].size
    });
    if columns.len() < 2 || stacked == 0 || (stacked == 1 && !inset) {
        return None;
    }
    // 三欄以上逐列對齊的是表格資料。
    let tabular = columns.iter().any(|a| {
        a.len() >= 3
            && columns
                .iter()
                .filter(|b| {
                    a.len() == b.len()
                        && a.iter()
                            .zip(b.iter())
                            .all(|(a, b)| (a.baseline - b.baseline).abs() < 0.3 * a.size)
                })
                .count()
                >= 3
    });
    if tabular {
        return None;
    }
    for c in &mut columns {
        // 下列較長的片段可能橫跨上列的兩個短格。保留左側起點順序，
        // 避免右側的獨立欄位插到左側值之前。
        c.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
        let mut rows = c.chunk_by(|a, b| (a.baseline - b.baseline).abs() < 0.3 * a.size);
        if let (Some(upper), Some(lower), None) = (rows.next(), rows.next(), rows.next()) {
            if upper.len() > 1
                && lower.len() > 1
                && lower[0].baseline - upper[0].baseline > upper[0].size
                && upper.windows(2).any(|gap| {
                    lower
                        .iter()
                        .any(|l| l.bbox.x0 < gap[0].bbox.x1 && l.bbox.x1 > gap[1].bbox.x0)
                })
            {
                c.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
            }
        }
    }
    let mut out = lines[0].clone();
    out.runs.clear();
    for l in lines {
        out.bbox = out.bbox.union(&l.bbox);
        out.last = out.last.max(l.last);
    }
    let mut i = 0;
    while i < columns.len() {
        let col = &columns[i];
        let mut end = i + 1;
        while end < columns.len() && aligned(col, &columns[end]) {
            end += 1;
        }
        for row in 0..col.len() {
            for column in &columns[i..end] {
                let l = column[row];
                if row > 0 && end == i + 1 && continuation(column[row - 1], l) {
                    append_runs(&mut out.runs, &l.runs);
                } else {
                    separate(&mut out.runs);
                    out.runs.extend_from_slice(&l.runs);
                }
            }
        }
        i = end;
    }
    Some(out)
}

fn aligned(a: &[&Line], b: &[&Line]) -> bool {
    // 左右兩組較寬的標籤與值若逐列對齊，保持配對；短選項及續行各自成組。
    a.len() == b.len()
        && a.iter().all(|l| l.bbox.width() > 3. * l.size)
        && ![a, b]
            .iter()
            .any(|c| c.windows(2).any(|w| continuation(w[0], w[1])))
        && a.iter()
            .zip(b)
            .all(|(l, r)| (l.baseline - r.baseline).abs() < 0.3 * l.size.max(r.size))
}

fn continuation(a: &Line, b: &Line) -> bool {
    (a.bbox.x0 - b.bbox.x0).abs() < 0.6 * a.size
        && b.baseline - a.baseline < 1.5 * a.size
        && a.last_char()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '-')
        && b.first_char().is_some_and(|c| c.is_ascii_lowercase())
}

fn separate(runs: &mut Vec<Run>) {
    if let Some(last) = runs.last() {
        // 多行併為一段，沒有單一的水平位置。
        let tab = tab_after(last, None);
        runs.push(tab);
    }
}
