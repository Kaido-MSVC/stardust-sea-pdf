//! 將相容座標的原始頁投影為版面分析資料。

use crate::layout::{figures, lines::is_cjk};
use crate::model::{Glyph, PageData, Rect, Ruling, VectorShape};
use crate::raw_page::{FillRule, PathPointKind, RawGlyph, RawPage, RawPath, Rgba, TextPaint};

/// 投影字形、表格線、填色與可編輯圖形。
///
/// # Errors
///
/// 超過版面分析限制或需要重放點陣圖。
pub fn project(page: RawPage) -> Result<PageData, stardust_sea_pdf_engine::Error> {
    let width = page.width;
    let height = page.height;
    let mut data = PageData {
        width,
        height,
        glyphs: project_glyphs(page.glyphs, height),
        ..PageData::default()
    };
    let mut shapes = Vec::new();
    for path in page.paths {
        project_path(path, &mut data, &mut shapes);
    }
    if shapes.len() > 5000 || data.rulings.len() > 4000 {
        return Err(stardust_sea_pdf_engine::Error::Limit);
    }
    if !figures::detect(
        &shapes,
        &data.glyphs,
        &data.rulings,
        Rect::new(0., 0., width, height),
    )
    .is_empty()
    {
        return Err(stardust_sea_pdf_engine::Error::Render);
    }
    Ok(data)
}

fn rgb(color: Option<Rgba>) -> [u8; 3] {
    color.map_or([0; 3], |[r, g, b, _]| [r, g, b])
}

fn page_rect(bounds: Rect, height: f32) -> Rect {
    Rect::new(bounds.x0, height - bounds.y1, bounds.x1, height - bounds.y0)
}

fn project_glyphs(raw: Vec<RawGlyph>, height: f32) -> Vec<Glyph> {
    let mut glyphs = Vec::new();
    let mut pending_space = false;
    for glyph in raw {
        let Some(ch) = glyph.character() else {
            continue;
        };
        if ch.is_control() || ch.is_whitespace() {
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
        // 保留現有 DOCX 字框補正，原始頁的字框不受影響。
        if size > 0.5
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
        glyphs.push(Glyph {
            ch,
            bbox,
            baseline,
            size,
            font,
            bold,
            italic,
            color: rgb(glyph.fill),
            space_before: std::mem::take(&mut pending_space),
            underline: false,
        });
    }
    glyphs
}

fn absent_or_white(color: Option<Rgba>) -> bool {
    color.is_some_and(|[r, g, b, a]| a == 0 || (r > 245 && g > 245 && b > 245))
}

fn project_path(path: RawPath, data: &mut PageData, shapes: &mut Vec<VectorShape>) {
    let Some(bounds) = path.bounds else { return };
    let height = data.height;
    let bbox = page_rect(bounds, height);
    let stroked = path.stroked.unwrap_or(false);
    let filled = path.fill_rule.is_some_and(|rule| rule != FillRule::None);
    if !stroked && (!filled || absent_or_white(path.fill)) {
        return;
    }
    let mut lines = Vec::new();
    let mut curve = false;
    let (mut current, mut start) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
    for segment in path.points {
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
    let axis = lines
        .iter()
        .all(|&(x0, y0, x1, y1)| (x0 - x1).abs() < 0.8 || (y0 - y1).abs() < 0.8);
    if curve || !axis {
        let (bw, bh) = (bbox.width(), bbox.height());
        if filled && (2.0..=9.0).contains(&bw) && (2.0..=9.0).contains(&bh) && (bw - bh).abs() < 1.5
        {
            let size = bh * 2.5;
            data.glyphs.push(Glyph {
                ch: '•',
                bbox,
                baseline: bbox.cy() + 0.3 * size,
                size,
                font: String::new(),
                bold: false,
                italic: false,
                color: rgb(path.fill),
                space_before: false,
                underline: false,
            });
        } else {
            shapes.push(VectorShape {
                bbox,
                rect_only: false,
            });
        }
    } else if stroked && !absent_or_white(path.stroke) {
        for (x0, y0, x1, y1) in lines {
            if (y0 - y1).abs() < 0.8 && (bbox.y0..=bbox.y1).contains(&y0) {
                let left = x0.min(x1).max(bbox.x0);
                let right = x0.max(x1).min(bbox.x1);
                if right - left > 3.0 {
                    data.rulings.push(Ruling::horizontal(y0, left, right));
                }
            } else if (x0 - x1).abs() < 0.8 && (bbox.x0..=bbox.x1).contains(&x0) {
                let top = y0.min(y1).max(bbox.y0);
                let bottom = y0.max(y1).min(bbox.y1);
                if bottom - top > 3.0 {
                    data.rulings.push(Ruling::vertical(x0, top, bottom));
                }
            }
        }
    } else if filled {
        if bbox.height() <= 2.5 && bbox.width() > 5.0 {
            data.rulings
                .push(Ruling::horizontal(bbox.cy(), bbox.x0, bbox.x1));
        } else if bbox.width() <= 2.5 && bbox.height() > 5.0 {
            data.rulings
                .push(Ruling::vertical(bbox.cx(), bbox.y0, bbox.y1));
        } else {
            shapes.push(VectorShape {
                bbox,
                rect_only: true,
            });
            data.fills
                .extend(path.fill.map(|color| (bbox, rgb(Some(color)))));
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
    ["bold", "heavy", "black", "semibold", "demi", ",bold"]
        .iter()
        .any(|k| l.contains(k))
}

fn name_is_italic(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    l.contains("italic") || l.contains("oblique")
}
