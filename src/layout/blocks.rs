//! 把同一欄（或同一儲存格）的行片段合併成段落，判斷對齊、縮排與標題。

use super::lines::{Line, is_cjk};
use crate::model::{Align, ListItem, Marker, Paragraph, Reach, Rect, Run, RunKind};

/// 視為對齊的左緣差距（pt）。
const ALIGNED: f32 = 2.;

fn is_bullet_start(l: &Line) -> bool {
    let t = l.text();
    let mut cs = t.chars();
    match cs.next() {
        Some('•' | '·' | '●' | '○' | '◦' | '▪' | '■' | '□' | '◆' | '►' | '➢' | '✓' | '※') => {
            true
        }
        Some(c) if c.is_ascii_digit() => {
            let rest: String = t.chars().skip_while(char::is_ascii_digit).take(1).collect();
            matches!(rest.as_str(), "." | ")" | "、")
        }
        Some('(' | '（') => true,
        Some(c) => "一二三四五六七八九十".contains(c) && t.chars().nth(1) == Some('、'),
        None => false,
    }
}

/// 行首的清單標記：項目符號，或阿拉伯數字與句點、括號、頓號。
fn marker(line: &Line) -> Option<ListItem> {
    let text = line.text();
    let mut chars = text.chars();
    let first = chars.next()?;
    let (marker, count) = if "•·●○◦▪■◆►➢✓".contains(first) {
        (Marker::Bullet(first), 1)
    } else {
        let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() || digits.len() > 4 || digits.starts_with('0') {
            return None;
        }
        let suffix = text.chars().nth(digits.len())?;
        if !matches!(suffix, '.' | ')' | '、') {
            return None;
        }
        let value = digits.parse().ok()?;
        (Marker::Number { value, suffix }, digits.len() + 1)
    };
    let mut rest = text.chars().skip(count);
    let follow = rest.next()?;
    let content = matches!(follow, ' ' | '\t') || (!follow.is_ascii() && !follow.is_whitespace());
    // 「1.5」與單獨的編號不是清單項目。
    (content && rest.next().is_some()).then(|| ListItem {
        list: 0,
        marker,
        chars: count,
        text_x: line.heads.get(count).copied(),
    })
}

/// 沿用樣式的定位點，`x` 為其後文字在頁面上的起點。
pub(super) fn tab_after(run: &Run, x: Option<f32>) -> Run {
    Run {
        kind: RunKind::Tab(x),
        text: String::new(),
        shade: None,
        link: None,
        strike: false,
        ..run.clone()
    }
}

/// 同一基線、彼此分開的片段（例如「標籤 … 數值」）以 Tab 合為一行
fn join_same_baseline(lines: &[Line]) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for l in lines {
        let previous = out.last_mut().filter(|p| {
            (p.baseline - l.baseline).abs() < 0.3 * p.size.max(l.size) && l.bbox.x0 > p.bbox.x1
        });
        if let Some(p) = previous {
            // 標記自成片段時，下一片段提供內容的左緣。
            p.heads.extend(&l.heads);
            if let Some(tab) = p.runs.last().map(|r| tab_after(r, Some(l.bbox.x0))) {
                p.runs.push(tab);
                p.runs.extend(l.runs.iter().cloned());
                p.bbox = p.bbox.union(&l.bbox);
                continue;
            }
        }
        out.push(l.clone());
    }
    out
}

/// 標記之後以定位點或空白分開、沒有其他定位點的項目，以及對齊其內容的續行。
fn hangs(item: &Line, next: &Line) -> bool {
    let tabs = item.runs.iter().filter(|run| run.is_tab()).count();
    tabs <= 1
        && !next.has_tab()
        && marker(item).is_some_and(|found| {
            let follow = if tabs == 1 { '\t' } else { ' ' };
            item.text().chars().nth(found.chars) == Some(follow)
                && found
                    .text_x
                    .is_some_and(|x| (x - next.bbox.x0).abs() <= ALIGNED)
        })
}

/// `next` 接續清單項目 `item` 已寫滿的末行。左緣不必對齊項目文字，見 ADR-030。
/// `after` 是 `next` 的下一行，`right` 是欄位的右緣。
fn continues_item(item: &[&Line], next: &Line, after: Option<&Line>, right: f32) -> bool {
    let (Some(head), Some(last)) = (item.first(), item.last()) else {
        return false;
    };
    let Some((found, text_x)) = marker(head).and_then(|found| Some((found, found.text_x?))) else {
        return false;
    };
    // 標記之後最多一個定位點，其他行沒有。
    let tabs = head.runs.iter().filter(|run| run.is_tab()).count();
    let separate = tabs == 0 || (tabs == 1 && head.text().chars().nth(found.chars) == Some('\t'));
    if !separate || next.has_tab() || !opens_with_text(next) {
        return false;
    }
    let size = last.size.max(next.size);
    let pitch = |a: &Line, b: &Line| b.baseline - a.baseline;
    let usual = item
        .windows(2)
        .map(|pair| pitch(pair[0], pair[1]))
        .reduce(f32::min)
        .map_or(1.75 * size, |gap| gap + 0.2 * size);
    let regular = (0. ..=usual.min(1.75 * size)).contains(&pitch(last, next));
    let filled = last.bbox.x1 + 0.3 * size + next.first_word > right;
    if (next.size - last.size).abs() > 0.2 * last.size || !regular || !filled {
        return false;
    }
    if item.len() > 1 {
        return (next.bbox.x0 - last.bbox.x0).abs() <= ALIGNED;
    }
    let offset = next.bbox.x0 - text_x;
    if offset.abs() <= ALIGNED {
        return true;
    }
    // 沒有對齊時，也可能是清單之後首行縮排的段落。
    let outdented = after.is_some_and(|after| {
        (0. ..=1.75 * size).contains(&pitch(next, after))
            && after.bbox.x0 < next.bbox.x0 - 0.5 * size
            && opens_with_text(after)
    });
    next.bbox.x0 > head.bbox.x0 + ALIGNED
        && offset <= 2. * size
        && !ends_sentence(&last.runs)
        && !outdented
}

/// 行首是文字、左括號或左引號，而且不是標記或編號。
fn opens_with_text(line: &Line) -> bool {
    let text = line.text();
    text.starts_with(|c: char| c.is_alphanumeric() || "(（[［〔【「『《〈“‘\"'".contains(c))
        && !enumerates(&text)
}

/// 以編號開頭，例如 `1.`、`(a)`、`二、` 與 `（三）`。
pub(super) fn enumerates(text: &str) -> bool {
    let inner = text.trim_start_matches(['(', '（', '[', '［', '〔', '【']);
    let Some(end) = inner.find(['.', '．', ')', '）', '、', ']', '］', '〕', '】', ':', '：'])
    else {
        return false;
    };
    let label = &inner[..end];
    let all = |found: fn(char) -> bool| label.chars().all(found);
    match label.chars().count() {
        0 => false,
        1 => all(|c| c.is_ascii_alphanumeric() || CHINESE_ORDER.contains(c)),
        2..=4 => {
            all(|c| c.is_ascii_digit())
                || all(|c| CHINESE_ORDER.contains(c))
                || all(|c| "ivxIVX".contains(c))
        }
        _ => false,
    }
}

/// 中文編號使用的數字與天干。
const CHINESE_ORDER: &str = "〇一二三四五六七八九十百壹貳參肆伍陸柒捌玖拾甲乙丙丁戊己庚辛壬癸";

/// 沒有文字，或以句末標點結尾。
pub(super) fn ends_sentence(runs: &[Run]) -> bool {
    runs.iter()
        .rev()
        .find_map(|r| r.text.trim_end().chars().last())
        .is_none_or(|c| "。．.！!？?：:；;」』）)".contains(c))
}

fn push_runs(dst: &mut Vec<Run>, src: &[Run]) {
    for r in src {
        match dst.last_mut() {
            Some(last) if last.joins(r) => last.text.push_str(&r.text),
            _ => dst.push(r.clone()),
        }
    }
}

/// 把下一行接到段落：處理連字號斷字與中日韓不加空白
fn append_line(runs: &mut Vec<Run>, line: &Line) {
    append_runs(runs, &line.runs);
}

/// 把下一行（或下一頁開頭）的文字接到段落後面
pub fn append_runs(runs: &mut Vec<Run>, next: &[Run]) {
    let prev_last = runs.iter().rev().find_map(|r| r.text.chars().last());
    let next_first = next.iter().find_map(|r| r.text.chars().next());
    if let (Some(p), Some(n)) = (prev_last, next_first) {
        if p == '-' && n.is_lowercase() {
            if let Some(r) = runs.iter_mut().rev().find(|r| !r.text.is_empty()) {
                r.text.pop();
            }
        } else if !(is_cjk(p) || is_cjk(n)) {
            if let Some(r) = runs.iter_mut().rev().find(|r| r.kind == RunKind::Text) {
                r.text.push(' ');
            }
        }
    }
    push_runs(runs, next);
}

/// 哪些行是因為放不下下一行的第一個詞才換行，索引為下一行。
///
/// 欄寬取自最長的一行，因此詩句、地址與表單的短行也可能放不下。
/// 連續的行多半這樣換行，而且續行多以小寫或中日韓文字開頭，才視為內文。
/// 第二個值表示該行屬於縮排的區塊，見 [`inset`]。
fn wraps(lines: &[Line], col: Rect) -> Vec<[bool; 2]> {
    let mut found = vec![[false; 2]; lines.len()];
    let near = |p: &Line, l: &Line| {
        let size = p.size.max(l.size);
        (l.size - p.size).abs() <= 0.2 * p.size
            && (0. ..=1.75 * size).contains(&(l.baseline - p.baseline))
            && (!p.has_tab() || hangs(p, l))
            && !l.has_tab()
    };
    // 行尾的中文標點可能超出版心，不計入欄寬。
    let edge = |lines: &[Line]| {
        let ends = lines.iter().map(|l| match l.last_char() {
            Some(c) if is_cjk(c) && !c.is_alphanumeric() => l.bbox.x1 - l.size,
            _ => l.bbox.x1,
        });
        ends.fold(f32::MIN, f32::max)
    };
    let right = edge(lines);
    let right = if col.x1 - right <= lines.iter().map(|l| l.size).fold(0., f32::max) {
        right
    } else {
        col.x1
    };
    let mut start = 0;
    for block in lines.chunk_by(near) {
        let pitch = block
            .windows(2)
            .map(|pair| pair[1].baseline - pair[0].baseline)
            .fold(f32::MAX, f32::min);
        let within = inset(block, col);
        for line in &mut found[start..start + block.len()] {
            line[1] = within;
        }
        let right = if within { edge(block) } else { right };
        let full: Vec<bool> = block
            .windows(2)
            .map(|pair| {
                let (p, l) = (&pair[0], &pair[1]);
                p.bbox.x1 + 0.25 * p.size + l.first_word > right
            })
            .collect();
        let count = full.iter().filter(|&&full| full).count();
        let flows = full
            .iter()
            .zip(&block[1..])
            .filter(|(full, _)| **full)
            .filter_map(|(_, l)| l.first_char())
            .filter(|&c| c.is_lowercase() || is_cjk(c))
            .count();
        if 2 * count >= full.len() && 2 * flows >= count {
            for (index, (pair, full)) in block.windows(2).zip(full).enumerate() {
                let (p, l) = (&pair[0], &pair[1]);
                // 行距變大是段落間距，比上一行縮排是新段落。
                let gap = l.baseline - p.baseline;
                let aligned = l.bbox.x0 <= p.bbox.x0 + 0.5 * p.size || hangs(p, l);
                found[start + index + 1][0] = full && aligned && gap <= pitch + 0.2 * p.size;
            }
        }
        start += block.len();
    }
    found
}

/// 左緣一致且比欄位內縮的多行文字，例如摘要與引文。以自己的右緣判斷換行，也不是置中。
fn inset(block: &[Line], col: Rect) -> bool {
    let first = &block[0];
    block.len() >= 4
        && first.bbox.x0 > col.x0 + 2. * first.size
        && block
            .iter()
            .all(|l| (l.bbox.x0 - first.bbox.x0).abs() < 0.2 * l.size)
        && block
            .iter()
            .any(|l| (l.bbox.x1 - first.bbox.x1).abs() > 0.5 * l.size)
}

#[expect(clippy::as_conversions, reason = "沿用相容版面的小數與取樣換算")]
#[expect(
    clippy::cast_precision_loss,
    reason = "取樣數量受相容頁面與字形上限約束，保留原版浮點度量"
)]
#[expect(clippy::too_many_lines, reason = "保留已驗證的相容版面分析與分組次序")]
pub fn paragraphs(lines: &[Line], col: Rect, body_size: f32) -> Vec<Paragraph> {
    let lines = join_same_baseline(lines);
    if lines.is_empty() {
        return Vec::new();
    }
    // 依段落切分
    let mut groups: Vec<Vec<&Line>> = Vec::new();
    let mut insets = Vec::new();
    let wraps = wraps(&lines, col);
    for (index, (l, [wrapped, within])) in lines.iter().zip(wraps).enumerate() {
        let continues = groups
            .last()
            .is_some_and(|item| continues_item(item, l, lines.get(index + 1), col.x1));
        let new_para = match groups.last().and_then(|g| g.first().zip(g.last())) {
            None => true,
            Some(_) if continues => false,
            Some((head, p)) => {
                let hanging = hangs(head, l);
                let size = p.size.max(l.size);
                let gap = l.baseline - p.baseline;
                // 兩行都置中於欄（而不只是彼此中心相近）
                let near_center = |r: &Rect| (r.cx() - col.cx()).abs() < 0.04 * col.width() + 3.0;
                let centered = !within
                    && (p.bbox.cx() - l.bbox.cx()).abs() < 3.0
                    && near_center(&p.bbox)
                    && near_center(&l.bbox)
                    && p.bbox.x0 > col.x0 + 2.0 * size;
                let prev_short = p.bbox.x1 < col.x1 - 2.5 * size && !wrapped;
                let flushed = [&p.bbox, &l.bbox]
                    .iter()
                    .all(|r| (col.x1 - r.x1).abs() < 3. && r.x0 > col.x0 + 0.3 * col.width());
                // 上一行放得下這一行的第一個詞，因此是另一段。
                let spare = p.bbox.width() + 0.3 * size + l.first_word < 0.95 * col.width() - size;
                // 比上一行更縮排 → 新段落的首行縮排
                let indented = l.bbox.x0 > p.bbox.x0 + 1.2 * size && !centered;
                (l.size - p.size).abs() > 0.2 * p.size
                    || gap > 1.75 * size
                    || gap < 0.0
                    || (prev_short && !centered)
                    || ((centered || flushed) && spare)
                    || (indented && !hanging)
                    || is_bullet_start(l)
                    // 有定位點的一行是獨立的一列欄位。
                    || l.has_tab()
                    || (p.has_tab() && !hanging)
            }
        };
        if new_para {
            groups.push(vec![l]);
            insets.push(within);
        } else if let Some(group) = groups.last_mut() {
            group.push(l);
        }
    }

    // 與上下行左緣相同但寬度不同的一行是靠左，不是置中。
    let flush_left: Vec<bool> = (0..groups.len())
        .map(|index| {
            let line = groups[index][0];
            let neighbors = [index.checked_sub(1), Some(index + 1)];
            neighbors.into_iter().flatten().any(|at| {
                groups.get(at).is_some_and(|other| {
                    let other = other[0];
                    (other.bbox.x0 - line.bbox.x0).abs() < 1.
                        && (other.bbox.x1 - line.bbox.x1).abs() > line.size
                })
            })
        })
        .collect();
    let mut out = Vec::new();
    let mut prev_bottom: Option<f32> = None;
    for ((g, flush_left), within) in groups.into_iter().zip(flush_left).zip(insets) {
        let first = g[0];
        let size = g.iter().map(|l| l.size).sum::<f32>() / g.len() as f32;
        let left = if g.len() > 1 {
            g[1..].iter().map(|l| l.bbox.x0).fold(f32::MAX, f32::min)
        } else {
            first.bbox.x0
        };
        let width = col.width().max(1.0);
        // 單行中文且左緣剛好空出 1–4 個字寬：是首行縮排，不是置中
        let indent_chars = (first.bbox.x0 - col.x0) / size;
        let cjk_indent = g.len() == 1
            && first.first_char().is_some_and(is_cjk)
            && (1.0..=4.0).contains(&indent_chars.round())
            && (indent_chars - indent_chars.round()).abs() < 0.12;
        let all_centered = g
            .iter()
            .all(|l| (l.bbox.cx() - col.cx()).abs() < 0.04 * width + 2.0)
            && first.bbox.x0 > col.x0 + 2.0 * size
            && !cjk_indent
            && !flush_left
            && !within
            && !first.has_tab();
        let right_aligned = !first.has_tab()
            && g.iter().all(|l| (col.x1 - l.bbox.x1).abs() < 3.0)
            && left > col.x0 + 0.3 * width;
        let justified = g.len() >= 2
            && g[..g.len() - 1]
                .iter()
                .all(|l| col.x1 - l.bbox.x1 < 1.0 * size);
        let align = if all_centered {
            Align::Center
        } else if right_aligned {
            Align::Right
        } else if justified {
            Align::Justify
        } else {
            Align::Left
        };

        let mut runs = Vec::new();
        push_runs(&mut runs, &first.runs);
        for l in &g[1..] {
            append_line(&mut runs, l);
        }

        let (indent_left, indent_first) = match align {
            Align::Center | Align::Right => (0.0, 0.0),
            _ => {
                let il = (left - col.x0).max(0.0);
                (il, first.bbox.x0 - col.x0 - il)
            }
        };
        let space_before = match prev_bottom {
            Some(b) => (first.bbox.y0 - b - 0.25 * size).clamp(0.0, 72.0),
            None => 0.0,
        };
        prev_bottom = g.last().map(|line| line.bbox.y1);

        let text_len: usize = runs.iter().map(|r| r.text.chars().count()).sum();
        let all_bold = runs.iter().filter(|r| !r.is_tab()).all(|r| r.bold);
        let ratio = if body_size > 0.0 {
            size / body_size
        } else {
            1.0
        };
        // 層級由整份文件的標題字級決定，見 `layout::headings`。
        let heading =
            (text_len <= 150 && g.len() <= 3 && (ratio >= 1.3 || (ratio >= 1.12 && all_bold)))
                .then_some(1);

        let list = marker(first).filter(|_| heading.is_none() && align != Align::Center);
        out.push(Paragraph {
            line_height: leading(&g, &runs),
            runs,
            align,
            heading,
            indent_left,
            indent_first,
            space_before,
            space_after: 0.,
            size,
            list,
            lines: g.iter().map(|line| rows(line, width)).sum(),
            baselines: [first.baseline, g[g.len() - 1].last],
            origin: col.x0,
            right: col.x1,
            reach: reach(&g),
        });
    }
    out
}

fn reach(lines: &[&Line]) -> Reach {
    let [others @ .., last] = lines else {
        return Reach::default();
    };
    Reach {
        first_word: lines[0].first_word,
        widest: lines.iter().map(|l| l.bbox.width()).fold(0., f32::max),
        last_width: last.bbox.width(),
        last_right: last.bbox.x1,
        others_right: others.iter().map(|l| l.bbox.x1).reduce(f32::max),
    }
}

/// 一行所佔的列數。合併多列的欄位可能需要換行。
fn rows(line: &Line, width: f32) -> usize {
    let height = 1.2 * line.size;
    let mut count = 1;
    let mut at = line.baseline + 0.8 * height;
    // 短欄位接在一起後的寬度，中日韓以外的文字約為半形。
    let mut natural = line
        .runs
        .iter()
        .map(|run| {
            let ems = run
                .text
                .chars()
                .map(|c| if is_cjk(c) { 1. } else { 0.55 })
                .sum::<f32>();
            run.size * if run.is_tab() { 1.2 } else { ems }
        })
        .sum::<f32>()
        - width;
    while at < line.last && natural > 0. && count < 8 {
        natural -= width;
        at += height;
        count += 1;
    }
    count
}

/// 依 PDF 行距決定的固定行高。含圖片時由內容決定。
fn leading(lines: &[&Line], runs: &[Run]) -> Option<f32> {
    if runs.iter().any(|r| matches!(r.kind, RunKind::Figure(_))) {
        return None;
    }
    let size = runs.iter().map(|r| r.size).fold(0., f32::max);
    if !(size > 0. && size.is_finite()) {
        return None;
    }
    let mut gaps: Vec<f32> = lines
        .windows(2)
        .map(|pair| pair[1].baseline - pair[0].baseline)
        .collect();
    gaps.sort_by(f32::total_cmp);
    let gap = gaps.get(gaps.len() / 2).copied().unwrap_or(1.2 * size);
    Some(gap.clamp(size, 3. * size))
}

#[cfg(test)]
mod tests {
    use super::super::lines::{build_lines, tests::glyphs_at};
    use super::*;
    use crate::model::Glyph;

    fn lines_of(rows: &[(&str, f32, f32)], size: f32) -> Vec<Line> {
        let mut g: Vec<Glyph> = Vec::new();
        for &(t, x, y) in rows {
            g.extend(glyphs_at(t, x, y, size));
        }
        let refs: Vec<&Glyph> = g.iter().collect();
        build_lines(&refs)
    }

    #[derive(Clone, Copy)]
    enum Region {
        Column,
        Cell,
    }

    fn field_text(parts: &[(&str, f32, f32, f32)], region: Region) -> String {
        let glyphs: Vec<_> = parts
            .iter()
            .flat_map(|&(s, x, y, h)| glyphs_at(s, x, y, h))
            .collect();
        let refs: Vec<_> = glyphs.iter().collect();
        let lines = if matches!(region, Region::Cell) {
            super::super::lines::cell_lines(&refs)
        } else {
            let lines = super::super::lines::column_lines(&refs);
            super::super::fields::group(&lines, super::super::fields::COLUMN_LEADING)
                .unwrap_or(lines)
        };
        paragraphs(&lines, Rect::new(0., 0., 400., 200.), 10.)
            .iter()
            .map(Paragraph::text)
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn staggered_address_keeps_prefix_before_stacked_choices() {
        let text = field_text(
            &[
                ("甲地", 10., 84., 11.),
                ("區", 42., 78., 10.),
                ("鎮", 42., 91., 10.),
                ("乙路", 85., 78., 10.),
                ("街", 85., 91., 10.),
                ("十號", 140., 84., 10.),
            ],
            Region::Column,
        );
        assert_eq!(text, "甲地\t區\t鎮\t乙路\t街\t十號");
    }

    #[test]
    fn mixed_columns_keep_continuation_between_neighbors() {
        let text = field_text(
            &[
                ("甲類", 10., 60., 12.),
                ("Type A", 10., 72., 10.),
                ("乙類", 10., 89., 12.),
                ("Type B", 10., 101., 10.),
                ("期間", 48., 65., 12.),
                ("for six", 48., 77., 10.),
                ("weeks", 48., 89., 10.),
                ("代理人", 90., 65., 11.),
                ("Agent", 90., 77., 10.),
            ],
            Region::Cell,
        );
        assert_eq!(
            text,
            "甲類\tType A\t乙類\tType B\t期間\tfor six weeks\t代理人\tAgent"
        );
    }

    #[test]
    fn centered_value_precedes_stacked_fields_even_if_painted_last() {
        let text = field_text(
            &[
                ("寄送", 10., 60., 10.),
                ("聯絡", 10., 72., 10.),
                ("市", 90., 60., 10.),
                ("縣", 90., 72., 10.),
                ("南路", 130., 60., 10.),
                ("巷", 130., 72., 10.),
                ("甲城", 50., 66., 10.),
            ],
            Region::Column,
        );
        assert_eq!(text, "寄送\t聯絡\t甲城\t市\t縣\t南路\t巷");
    }

    #[test]
    fn stacked_choices_do_not_enclose_an_adjacent_value() {
        let text = field_text(
            &[
                ("甲", 10., 70., 10.),
                ("上", 45., 64., 10.),
                ("下", 45., 76., 10.),
                ("數值", 85., 70., 10.),
            ],
            Region::Cell,
        );
        assert_eq!(text, "甲\t上\t下\t數值");
    }

    #[test]
    fn overlapping_short_slots_keep_suffix_after_number() {
        let text = field_text(
            &[
                ("甲", 5., 60., 10.),
                ("乙", 5., 72., 10.),
                ("北", 38., 66., 10.),
                ("丙路三段", 65., 60., 10.),
                ("樓", 130., 60., 10.),
                ("村", 65., 72., 10.),
                ("巷789號室", 95., 72., 10.),
            ],
            Region::Column,
        );
        assert_eq!(text, "甲\t乙\t北\t丙路三段\t村\t巷789號室\t樓");
    }

    #[test]
    fn parallel_labels_and_values_remain_paired_inside_a_band() {
        let text = field_text(
            &[
                ("項", 5., 66., 10.),
                ("First", 30., 60., 10.),
                ("Second", 30., 72., 10.),
                ("甲方姓名", 90., 60., 10.),
                ("乙方姓名", 90., 72., 10.),
                ("A", 160., 60., 10.),
                ("B", 160., 72., 10.),
            ],
            Region::Cell,
        );
        assert_eq!(text, "項\tFirst\tSecond\t甲方姓名\tA\t乙方姓名\tB");
    }

    #[test]
    fn aligned_pairs_stay_in_row_order() {
        let text = field_text(
            &[
                ("A", 10., 40., 10.),
                ("1", 70., 40., 10.),
                ("B", 10., 53., 10.),
                ("2", 70., 53., 10.),
            ],
            Region::Column,
        );
        assert_eq!(text.replace(['|', '\t', ' '], ""), "A1B2");
    }

    #[test]
    fn wrapped_lines_join_into_one_paragraph() {
        // 欄寬 50..250；字寬 5pt。前兩行填滿欄寬，第三行較短
        let full = "x".repeat(40);
        let rows = [
            (full.as_str(), 50.0, 100.0),
            (full.as_str(), 50.0, 112.0),
            ("end", 50.0, 124.0),
        ];
        let lines = lines_of(&rows, 10.0);
        let col = Rect::new(50.0, 90.0, 250.0, 130.0);
        let p = paragraphs(&lines, col, 10.0);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].align, Align::Justify);
        assert!(p[0].text().ends_with(" end"));
    }

    /// 依寬度換行，模擬文書軟體的不齊右排版。
    fn wrapped(text: &str, width: usize) -> Vec<String> {
        let mut rows: Vec<String> = Vec::new();
        for word in text.split(' ') {
            match rows.last_mut() {
                Some(row) if row.len() + 1 + word.len() <= width => {
                    row.push(' ');
                    row.push_str(word);
                }
                _ => rows.push(word.to_owned()),
            }
        }
        rows
    }

    fn texts(rows: &[&str], width: f32) -> Vec<String> {
        let mut baseline = 88.;
        let placed: Vec<_> = rows
            .iter()
            .map(|&row| {
                baseline += 12.;
                (row, 50., baseline)
            })
            .collect();
        let col = Rect::new(50., 90., 50. + width, baseline + 2.);
        paragraphs(&lines_of(&placed, 10.), col, 10.)
            .iter()
            .map(Paragraph::text)
            .collect()
    }

    #[test]
    fn ragged_lines_wrap_when_the_next_word_does_not_fit() {
        let first = "The committee published its recommendations after an \
            extraordinary consultation with neighbourhood representatives and \
            independent environmental organizations across the region.";
        let second = "A second statement described the administrative \
            responsibilities of international manufacturers.";
        let rows: Vec<String> = [first, second]
            .iter()
            .flat_map(|text| wrapped(text, 40))
            .collect();
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        // 至少一行空出超過 2.5 倍字級，原本會被切開。
        assert!(rows[..rows.len() - 1].iter().any(|row| row.len() < 34));
        assert_eq!(texts(&rows, 200.), [first, second]);
    }

    #[test]
    fn list_items_keep_continuations_aligned_with_their_content() {
        // 標記後的間距太窄，不成為定位點。
        let rows = [
            ("•", 50., 100.),
            ("The committee published its", 62., 100.),
            ("recommendations after a long year", 62., 112.),
            ("of work.", 62., 124.),
            ("•", 50., 136.),
            ("Second item", 62., 136.),
        ];
        let col = Rect::new(50., 90., 222., 140.);
        let found = paragraphs(&lines_of(&rows, 10.), col, 10.);
        let texts: Vec<_> = found.iter().map(Paragraph::text).collect();
        assert_eq!(
            texts,
            [
                "• The committee published its recommendations after a long year of work.",
                "• Second item"
            ]
        );
        assert_eq!((found[0].indent_left, found[0].indent_first), (12., -12.));
    }

    /// 以標記在 50、項目文字在 62 的兩個項目夾住 `rows`，回傳各段的文字。
    fn between_items(rows: &[(&str, f32)]) -> Vec<String> {
        let mut placed = vec![
            ("1.", 50., 100.),
            ("The committee published its", 62., 100.),
        ];
        let mut baseline = 100.;
        for &(row, x) in rows {
            baseline += 12.;
            placed.push((row, x, baseline));
        }
        baseline += 12.;
        placed.extend([("2.", 50., baseline), ("Second item", 62., baseline)]);
        // 第一行的右緣為 197，放不下超過 5 pt 的詞。
        let col = Rect::new(50., 90., 202., baseline + 4.);
        paragraphs(&lines_of(&placed, 10.), col, 10.)
            .iter()
            .map(Paragraph::text)
            .collect()
    }

    #[test]
    fn continuations_need_not_align_with_the_item_text() {
        let joined = "1. The committee published its findings after a year";
        for x in [58., 62., 66., 80.] {
            let found = between_items(&[("findings after a year", x)]);
            assert_eq!(found, [joined, "2. Second item"], "{x}");
        }
        // 後續各行與上一行對齊，不必再與項目文字比較。
        let found = between_items(&[
            ("findings after a very long", 80.),
            ("difficult year.", 80.),
        ]);
        assert_eq!(found.len(), 2, "{found:?}");
        // 括號內不是編號時，不是新的標記。
        for row in ["(draft) findings.", "（草案）內容"] {
            let found = between_items(&[(row, 62.)]);
            assert_eq!(found.len(), 2, "{found:?}");
        }
        let found = between_items(&[("findings", 62.), ("(draft) work.", 62.)]);
        assert_eq!(found.len(), 3, "上一行沒有寫滿：{found:?}");
    }

    #[test]
    fn lines_with_their_own_meaning_do_not_join_an_item() {
        for row in [
            "(1) nested entry here",
            "（二）下一層的項目",
            "(a) nested entry here",
            "1) nested entry here",
            "a. nested entry here",
            "- nested entry here",
            "• nested entry here",
            "□ option on the form",
        ] {
            for x in [66., 80.] {
                let found = between_items(&[(row, x)]);
                assert_eq!(found.len(), 3, "{row} {x}：{found:?}");
            }
        }
        // 縮排很多，例如置中的一行。
        assert_eq!(between_items(&[("findings", 100.)]).len(), 3);
        let col = Rect::new(50., 90., 202., 126.);
        let count = |rows: &[(&str, f32, f32)]| {
            let item = [
                ("1.", 50., 100.),
                ("The committee published its", 62., 100.),
            ];
            let rows = [&item, rows].concat();
            paragraphs(&lines_of(&rows, 10.), col, 10.).len()
        };
        // 以定位點分欄的列，以及行距變大。
        assert_eq!(count(&[("findings", 66., 112.), ("value", 150., 112.)]), 2);
        assert_eq!(count(&[("findings after a year.", 66., 120.)]), 2);
    }

    /// 清單之後首行縮排的段落，即使最後一項剛好寫滿也不併入。
    #[test]
    fn indented_paragraph_after_a_list_stays_apart() {
        let after = |item: &str, rows: &[(&str, f32, f32)]| {
            let rows = [&[("1.", 50., 100.), (item, 62., 100.)], rows].concat();
            let col = Rect::new(50., 90., 202., 128.);
            paragraphs(&lines_of(&rows, 10.), col, 10.).len()
        };
        let next = ("Another paragraph begins", 80., 112.);
        let margin = ("and returns to the margin.", 50., 124.);
        assert_eq!(after("The committee published it.", &[next]), 2);
        assert!(after("The committee published its", &[next, margin]) >= 2);
        assert_eq!(after("The committee published its", &[next]), 1);
    }

    /// 手動換行後的說明沒有寫滿的依據，而且模型不能表達換行，因此不併入。
    #[test]
    fn explanation_after_a_manual_break_is_not_glued() {
        let rows = [
            ("1.", 50., 100.),
            ("Title", 62., 100.),
            ("The explanation follows.", 62., 112.),
            ("2.", 50., 124.),
            ("Other", 62., 124.),
        ];
        let col = Rect::new(50., 90., 202., 130.);
        assert_eq!(paragraphs(&lines_of(&rows, 10.), col, 10.).len(), 3);
    }

    #[test]
    fn short_verse_and_address_lines_stay_apart() {
        let verse = [
            "Beneath the quiet northern sky",
            "The river turns through silver grass",
            "Remembering the summer",
            "Unhurried water, stone and reed",
            "Extraordinary, calm",
            "Consider every fallen leaf",
        ];
        assert_eq!(texts(&verse, 196.), verse);
        let address = [
            "Eleanor Whitfield",
            "Environmental Department",
            "1250 Commonwealth Avenue",
            "Northumberland",
            "Massachusetts",
        ];
        assert_eq!(texts(&address, 146.), address);
        let lower = [
            "small rain",
            "understanding nobody at all",
            "waiting",
            "for snow",
        ];
        assert_eq!(texts(&lower, 160.), lower);
    }

    /// 縮排的引文比其他文字窄，仍是一段。同樣縮排的詩句保留分行。
    #[test]
    fn inset_blocks_wrap_at_their_own_edge() {
        let quote = [
            "the garden needs a little water in the warm",
            "summer months when rain is rare and the sun",
            "stays high above the old stone wall that",
            "keeps the wind away from the small tomatoes",
            "outside.",
        ];
        let verse = [
            "Roses are red",
            "Violets are blue",
            "Sugar is sweet",
            "So are you",
        ];
        let col = Rect::new(0., 0., 420., 500.);
        let inset = |rows: &[&str]| {
            let rows: Vec<_> = (0_u8..)
                .zip(rows)
                .map(|(index, row)| (*row, 60., 20. + 12. * f32::from(index)))
                .collect();
            paragraphs(&lines_of(&rows, 10.), col, 10.).len()
        };
        assert_eq!(inset(&quote), 1);
        assert_eq!(inset(&verse), 4);
        // 寬度接近的多行文字中心相近，仍是靠左。
        let near: Vec<_> = (0_u8..)
            .zip(quote)
            .map(|(index, row)| (row, 104., 20. + 12. * f32::from(index)))
            .collect();
        let found = paragraphs(&lines_of(&near[..4], 10.), col, 10.);
        assert_eq!(found.len(), 1);
        assert_ne!(found[0].align, Align::Center);
    }

    #[test]
    fn short_line_and_big_gap_split_paragraphs() {
        let full = "x".repeat(40);
        let rows = [
            (full.as_str(), 50.0, 100.0),
            ("short", 50.0, 112.0),
            (full.as_str(), 50.0, 140.0),
        ];
        let lines = lines_of(&rows, 10.0);
        let p = paragraphs(&lines, Rect::new(50.0, 90.0, 250.0, 150.0), 10.0);
        assert_eq!(p.len(), 2);
        assert!(p[1].space_before > 5.0);
    }

    #[test]
    fn hyphenation_and_cjk_join() {
        let mut a = "x".repeat(36);
        a.push_str("inter-");
        let rows = [(a.as_str(), 50.0, 100.0), ("national", 50.0, 112.0)];
        let p = paragraphs(
            &lines_of(&rows, 10.0),
            Rect::new(50.0, 90.0, 250.0, 130.0),
            10.0,
        );
        assert!(p[0].text().ends_with("international"));

        let c = "中".repeat(20);
        let rows = [(c.as_str(), 50.0, 100.0), ("文字", 50.0, 114.0)];
        let p = paragraphs(
            &lines_of(&rows, 10.0),
            Rect::new(50.0, 90.0, 250.0, 130.0),
            10.0,
        );
        assert!(p[0].text().ends_with("中文字"));
    }

    #[test]
    fn centered_heading_detected() {
        let rows = [("Title", 125.0, 100.0)];
        let p = paragraphs(
            &lines_of(&rows, 20.0),
            Rect::new(50.0, 80.0, 250.0, 130.0),
            10.0,
        );
        assert_eq!(p[0].align, Align::Center);
        assert_eq!(p[0].heading, Some(1));
    }

    #[test]
    fn short_left_aligned_lines_with_similar_centers_split() {
        let rows = [("abcdefghij", 93.0, 100.0), ("abcdefghik", 93.0, 112.0)];
        let p = paragraphs(
            &lines_of(&rows, 10.0),
            Rect::new(50.0, 90.0, 500.0, 130.0),
            10.0,
        );
        assert_eq!(p.len(), 2);
    }

    #[test]
    fn bullets_start_new_paragraphs() {
        let rows = [("• one", 50.0, 100.0), ("• two", 50.0, 112.0)];
        let p = paragraphs(
            &lines_of(&rows, 10.0),
            Rect::new(50.0, 90.0, 250.0, 130.0),
            10.0,
        );
        assert_eq!(p.len(), 2);
    }

    #[test]
    fn label_value_uses_tab() {
        let rows = [("Name", 50.0, 100.0), ("Value", 200.0, 100.0)];
        let p = paragraphs(
            &lines_of(&rows, 10.0),
            Rect::new(50.0, 90.0, 250.0, 130.0),
            10.0,
        );
        assert_eq!(p[0].text(), "Name\tValue");
    }
}
