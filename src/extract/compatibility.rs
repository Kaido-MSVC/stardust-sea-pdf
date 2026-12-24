//! 將相容座標的原始頁投影為版面分析資料。

use std::sync::Arc;

use crate::layout::figures::{self, Mark, MarkKind, Placed, Region, Sheet};
use crate::layout::lines::is_cjk;
use crate::model::{Glyph, Line, PageData, Rect, Ruling};
use crate::raw_page::{
    FillRule, PathPointKind, PathRole, RawGlyph, RawLink, RawPage, RawPath, Rgba, TextPaint,
};

/// 投影字形、表格線與填色，其餘圖形列為需要轉圖的區域。
pub fn project(page: RawPage) -> (PageData, Vec<Region>) {
    let height = page.height;
    let mut sheet = Sheet {
        width: page.width,
        height,
        glyphs: project_glyphs(page.glyphs, height),
        ..Sheet::default()
    };
    for path in &page.paths {
        project_path(path, &mut sheet);
    }
    for picture in page.pictures {
        sheet.marks.push(Mark {
            events: picture.events,
            bbox: page_rect(picture.bounds, height),
            kind: MarkKind::Picture(picture.kind),
        });
    }
    link(&page.links, height, &mut sheet.glyphs);
    figures::assign(sheet)
}

/// 只保留可安全開啟的外部位址。
fn link(links: &[RawLink], height: f32, glyphs: &mut [Placed]) {
    for link in links {
        let scheme = link.uri.split(':').next().unwrap_or_default();
        if !["http", "https", "mailto"]
            .iter()
            .any(|known| scheme.eq_ignore_ascii_case(known))
        {
            continue;
        }
        let area = page_rect(link.bounds, height);
        let uri: Arc<str> = Arc::from(link.uri.as_str());
        for placed in glyphs.iter_mut() {
            let bbox = placed.glyph.bbox;
            if area.contains_point(bbox.cx(), bbox.cy()) {
                placed.glyph.link = Some(Arc::clone(&uri));
            }
        }
    }
}

fn rgb(color: Option<Rgba>) -> [u8; 3] {
    color.map_or([0; 3], |[r, g, b, _]| [r, g, b])
}

fn page_rect(bounds: Rect, height: f32) -> Rect {
    Rect::new(bounds.x0, height - bounds.y1, bounds.x1, height - bounds.y0)
}

fn project_glyphs(raw: Vec<RawGlyph>, height: f32) -> Vec<Placed> {
    let mut glyphs = Vec::new();
    let mut pending_space = false;
    for glyph in raw {
        let Some(ch) = glyph.character() else {
            continue;
        };
        // U+FFFE 與 U+FFFF 不是字元，XML 也不接受。
        if ch.is_control() || ch.is_whitespace() || matches!(ch, '\u{fffe}' | '\u{ffff}') {
            if ch == ' ' || ch == '　' {
                pending_space |= glyph.generated == Some(false);
            }
            continue;
        }
        let Some(bounds) = glyph.loose_bounds else {
            continue;
        };
        let (ox, oy) = glyph.origin.unwrap_or((bounds.x0, bounds.y0));
        let size = glyph.font_size;
        let mut bbox = page_rect(bounds, height);
        let baseline = height - oy;
        // Type 3 字型的字框是整個字型的範圍，右緣改以字寬為準。
        let end = ox + glyph.advance;
        if glyph.angle.abs() < 1. && glyph.advance > 0. && bbox.x1 > end + 0.15 * size {
            bbox.x1 = end.max(bbox.x0);
        }
        // 保留現有 DOCX 字框補正，原始頁的字框不受影響。
        if size > 0.5
            && glyph.angle.abs() < 1.
            && (bbox.width() > 1.3 * size
                || bbox.height() > 1.6 * size
                || (bbox.x0 - ox).abs() > 0.25 * size)
        {
            let advance = if is_cjk(ch) {
                size
            } else {
                bbox.width().min(0.6 * size)
            };
            bbox = Rect::new(
                ox,
                baseline - 0.88 * size,
                ox + advance,
                baseline + 0.12 * size,
            );
        }
        let font = clean_font_name(&glyph.font_name);
        let bold = glyph.font_weight.is_some_and(|weight| weight >= 600)
            || glyph.paint == Some(TextPaint::FillStroke)
            || glyph.bold_flag
            || name_is_bold(&font);
        let italic = glyph.italic_flag || name_is_italic(&font);
        glyphs.push(Placed {
            event: glyph.event,
            origin: (ox, baseline),
            angle: glyph.angle,
            advance: glyph.advance,
            glyph: Glyph {
                ch,
                bbox,
                baseline,
                size,
                font,
                bold,
                italic,
                color: rgb(glyph.fill),
                space_before: std::mem::take(&mut pending_space),
                ..Glyph::default()
            },
        });
    }
    glyphs
}

fn absent_or_white(color: Option<Rgba>) -> bool {
    color.is_none_or(|[r, g, b, a]| a == 0 || (r > 245 && g > 245 && b > 245))
}

type Segment = (f32, f32, f32, f32);

/// 展開為線段，並回報是否含有曲線。
fn segments(path: &RawPath, height: f32) -> (Vec<Segment>, bool) {
    let mut lines = Vec::new();
    let mut curve = false;
    let (mut current, mut start) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
    for segment in &path.points {
        let point = (segment.point.0, height - segment.point.1);
        match segment.kind {
            PathPointKind::Move => start = point,
            PathPointKind::Line => lines.push((current.0, current.1, point.0, point.1)),
            PathPointKind::Bezier => curve = true,
        }
        current = point;
        if segment.closes_subpath {
            if (current.0 - start.0).abs() > 0.01 || (current.1 - start.1).abs() > 0.01 {
                lines.push((current.0, current.1, start.0, start.1));
            }
            current = start;
        }
    }
    (lines, curve)
}

fn project_path(path: &RawPath, sheet: &mut Sheet) {
    let Some(bounds) = path.bounds else { return };
    let bbox = page_rect(bounds, sheet.height);
    let filled = path.fill_rule.is_some_and(|rule| rule != FillRule::None);
    let inked = filled && !absent_or_white(path.fill);
    let drawn = path.stroked.unwrap_or(false) && !absent_or_white(path.stroke);
    let events = path.event..path.event + 1;
    let mark = |bbox: Rect, kind: MarkKind| Mark {
        events: events.clone(),
        bbox,
        kind,
    };
    if !drawn && !inked {
        // 白色只在遮住其他圖形時有作用。
        if filled {
            sheet.marks.push(mark(bbox, MarkKind::White));
        }
        return;
    }
    if path.role == PathRole::Highlight {
        let kind = MarkKind::Highlight(rgb(if inked { path.fill } else { path.stroke }));
        sheet.marks.push(mark(bbox, kind));
        return;
    }
    let (lines, curve) = segments(path, sheet.height);
    let axis = lines
        .iter()
        .all(|&(x0, y0, x1, y1)| (x0 - x1).abs() < 0.8 || (y0 - y1).abs() < 0.8);
    if curve || !axis {
        let (bw, bh) = (bbox.width(), bbox.height());
        let dot = curve
            && inked
            && !drawn
            && path.role == PathRole::Content
            && (2.0..=9.0).contains(&bw)
            && (2.0..=9.0).contains(&bh)
            && (bw - bh).abs() < 1.5;
        let pad = if drawn { path.line_width / 2. } else { 0. };
        let kind = if dot {
            MarkKind::Dot(rgb(path.fill))
        } else {
            MarkKind::Shape
        };
        sheet.marks.push(mark(bbox.expand(pad), kind));
        return;
    }
    if inked {
        let line = |width: f32| Line {
            width,
            color: rgb(path.fill),
        };
        let kind = if bbox.height() <= 2.5 && bbox.width() > 5.0 {
            let line = line(bbox.height());
            MarkKind::Line(Ruling::horizontal(bbox.cy(), bbox.x0, bbox.x1).styled(line))
        } else if bbox.width() <= 2.5 && bbox.height() > 5.0 {
            let line = line(bbox.width());
            MarkKind::Line(Ruling::vertical(bbox.cx(), bbox.y0, bbox.y1).styled(line))
        } else {
            MarkKind::Fill(rgb(path.fill))
        };
        sheet.marks.push(mark(bbox, kind));
    }
    if drawn {
        let line = Line {
            width: path.line_width,
            color: rgb(path.stroke),
        };
        for (x0, y0, x1, y1) in lines {
            let ruling = if (y0 - y1).abs() < 0.8 && (bbox.y0..=bbox.y1).contains(&y0) {
                Ruling::horizontal(y0, x0.min(x1).max(bbox.x0), x0.max(x1).min(bbox.x1))
            } else if (x0 - x1).abs() < 0.8 && (bbox.x0..=bbox.x1).contains(&x0) {
                Ruling::vertical(x0, y0.min(y1).max(bbox.y0), y0.max(y1).min(bbox.y1))
            } else {
                // 裁切掉的部分。
                continue;
            };
            let kind = if path.role == PathRole::Content {
                MarkKind::Line(ruling.styled(line))
            } else {
                MarkKind::Shape
            };
            sheet
                .marks
                .push(mark(ruling.bbox().expand(line.width / 2.), kind));
        }
    }
}

/// 子集字型名稱去除 `ABCDEF+` 字首
pub fn clean_font_name(name: &str) -> String {
    let n = match name.split_once('+') {
        Some((p, rest)) if p.len() == 6 && p.chars().all(|c| c.is_ascii_uppercase()) => rest,
        _ => name,
    };
    n.trim().to_string()
}

fn name_is_bold(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    ["bold", "heavy", "black", "demi", "cmbx"]
        .iter()
        .any(|k| l.contains(k))
}

fn name_is_italic(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    ["italic", "oblique", "cmti", "cmmi"]
        .iter()
        .any(|k| l.contains(k))
}
