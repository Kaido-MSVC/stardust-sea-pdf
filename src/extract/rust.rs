//! 將 Scene 投影為 PDF 原始檢視或相容顯示檢視。

use stardust_sea_pdf_engine::content::{
    Annotation, AnnotationKind, BlendMode, Event, FillRule as SceneFill, Path, PathSegment, Scene,
    Text,
};
use stardust_sea_pdf_engine::{Error, Geometry, Mapping, Request, Result, Rotation};

use crate::model::Rect;
use crate::raw_page::{
    FillRule, PathPoint, PathPointKind, RawGlyph, RawPage, RawPath, Rgba, SourceGroup, TextPaint,
};

struct Projection {
    geometry: Geometry,
    view: Request,
    height: f32,
}

impl Projection {
    fn point(&self, point: [f64; 2]) -> Result<(f32, f32)> {
        match self.view {
            Request::Original => Ok((
                coord(point[0] * self.geometry.unit)?,
                coord(point[1] * self.geometry.unit)?,
            )),
            Request::Compatibility => {
                let [x, y] = self.geometry.display(point)?;
                Ok((coord(x)?, coord(f64::from(self.height) - y)?))
            }
        }
    }

    #[expect(
        clippy::many_single_char_names,
        reason = "座標依規格以左右上下及 XY 表示"
    )]
    fn rect(&self, [l, b, r, t]: [f64; 4]) -> Result<Rect> {
        let mut output = Rect::new(f32::MAX, f32::MAX, f32::MAX, f32::MAX);
        for (i, point) in [[l, b], [r, b], [r, t], [l, t]].into_iter().enumerate() {
            let (x, y) = self.point(point)?;
            let point = Rect::new(x, y, x, y);
            output = if i == 0 { point } else { output.union(&point) };
        }
        Ok(output)
    }
}

/// 建立頁面座標換算與空白頁。
#[expect(
    clippy::many_single_char_names,
    reason = "座標依規格以左右上下及 XY 表示"
)]
fn prepare(scene: &Scene, view: Request) -> Result<(Projection, RawPage)> {
    let g = scene.geometry;
    let [l, b, r, t] = g.visible;
    let size = [(r - l) * g.unit, (t - b) * g.unit];
    let rotated = matches!(view, Request::Compatibility)
        && matches!(g.rotation, Rotation::R90 | Rotation::R270);
    let [width, height] = if rotated {
        [coord(size[1])?, coord(size[0])?]
    } else {
        [coord(size[0])?, coord(size[1])?]
    };
    let projection = Projection {
        geometry: g,
        view,
        height,
    };
    let page = RawPage {
        width,
        height,
        glyphs: Vec::new(),
        paths: Vec::new(),
        source_map: Vec::new(),
    };
    Ok((projection, page))
}

/// 將頁面內容的繪製證據轉為版面輸入。原始檢視保留 PDF 軸向，相容檢視套用頁面旋轉。
///
/// 不含註解與表單欄位，見 [`annotations`]。
///
/// # Errors
///
/// 缺少字碼對照、度量或有效座標時停止。
pub fn project(scene: &Scene, view: Request) -> Result<RawPage> {
    let (projection, mut page) = prepare(scene, view)?;
    let end = scene
        .annotations
        .first()
        .map_or(scene.events.len(), |first| first.events.start);
    let mut previous_text = None;
    let mut visible = 0;
    let events = scene.events.get(..end).ok_or(Error::Malformed)?;
    for (index, event) in events.iter().enumerate() {
        if index < visible {
            continue;
        }
        match event {
            // 不顯示的圖層，或只供圖樣與遮罩引用的內容。引用者本身另行檢查。
            Event::Hidden(end) => visible = *end,
            Event::Text(text) => {
                if text.blend_mode != BlendMode::Normal
                    || text.clip_id.is_some()
                    || !(opaque(text.fill_alpha) && opaque(text.stroke_alpha))
                {
                    return Err(Error::Unsupported);
                }
                if previous_text.is_some_and(|previous| same_text_paint(previous, text)) {
                    continue;
                }
                append_text(&projection, text, &mut page)?;
                previous_text = Some(text);
            }
            // 內容緊接在後，且結果與沒有群組相同。
            Event::Group(group) if group.direct => {}
            Event::TextClip(_)
            | Event::Image(_)
            | Event::Shade(_)
            | Event::Tile(_)
            | Event::Group(_) => return Err(Error::Unsupported),
            Event::Path(path) => {
                previous_text = None;
                if path.blend_mode != BlendMode::Normal
                    || path.clip_id.is_some()
                    || !(opaque(path.fill_alpha) && opaque(path.stroke_alpha))
                {
                    return Err(Error::Unsupported);
                }
                if path.glyph_path {
                    continue;
                }
                if let Some(path) = project_path(&projection, path)? {
                    append(&mut page.paths, path)?;
                }
            }
        }
    }
    Ok(page)
}

/// 把註解與表單欄位的文字加入 `page`，回傳有內容沒有納入的類型與數量。
///
/// 只納入文字。同時有文字與框線、底色的外觀，視為已納入。
///
/// # Errors
///
/// 超過資源上限時停止。單一註解無法投影時不影響其他註解。
pub fn annotations(
    scene: &Scene,
    view: Request,
    page: &mut RawPage,
) -> Result<Vec<(AnnotationKind, usize)>> {
    let (projection, _) = prepare(scene, view)?;
    let mut omitted: Vec<(AnnotationKind, usize)> = Vec::new();
    for annotation in &scene.annotations {
        let (glyphs, sources) = (page.glyphs.len(), page.source_map.len());
        let complete = match annotation_text(&projection, scene, annotation, page) {
            Err(Error::Unsupported | Error::Malformed | Error::InvalidGeometry) => {
                page.glyphs.truncate(glyphs);
                page.source_map.truncate(sources);
                false
            }
            complete => complete?,
        };
        if complete {
            continue;
        }
        if let Some((_, count)) = omitted
            .iter_mut()
            .find(|(kind, _)| *kind == annotation.kind)
        {
            *count += 1;
        } else {
            append(&mut omitted, (annotation.kind, 1))?;
        }
    }
    Ok(omitted)
}

/// 加入單一註解的文字。有內容無法以文字表達時回傳 `false`。
fn annotation_text(
    projection: &Projection,
    scene: &Scene,
    annotation: &Annotation,
    page: &mut RawPage,
) -> Result<bool> {
    let before = page.glyphs.len();
    let (mut drawing, mut picture) = (false, false);
    let mut previous = None;
    let mut next = annotation.events.start;
    while next < annotation.events.end {
        let event = scene.events.get(next).ok_or(Error::Malformed)?;
        next += 1;
        match event {
            Event::Text(text) => {
                if text.clip_id.is_some() {
                    return Err(Error::Unsupported);
                }
                if !previous.is_some_and(|previous| same_text_paint(previous, text)) {
                    append_text(projection, text, page)?;
                }
                previous = Some(text);
            }
            Event::Path(path) => drawing |= !path.glyph_path,
            Event::Image(_) | Event::Shade(_) | Event::Tile(_) => picture = true,
            Event::Hidden(end) => next = next.max(*end),
            _ => {}
        }
    }
    Ok(!picture && (!drawing || page.glyphs.len() > before))
}

#[expect(clippy::float_cmp, reason = "相容投影只交付完全不透明的事件")]
fn opaque(alpha: f64) -> bool {
    alpha == 1.
}

#[expect(clippy::float_cmp, reason = "僅略過幾何及繪製狀態精確相同的相鄰文字")]
fn same_text_paint(previous: &Text, text: &Text) -> bool {
    text.cluster.mapping != Mapping::ActualText
        && previous.cluster.mapping == text.cluster.mapping
        && previous.cluster.text == text.cluster.text
        && previous.cluster.cid == text.cluster.cid
        && previous.cluster.code == text.cluster.code
        && previous.font == text.font
        && match (&previous.outline, &text.outline) {
            (Some(left), Some(right)) => std::rc::Rc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        }
        && previous.glyph_transform == text.glyph_transform
        && previous.origin == text.origin
        && previous.bounds == text.bounds
        && previous.mode == text.mode
        && previous.fill == text.fill
        && previous.stroke == text.stroke
        && previous.clip == text.clip
}

fn append<T>(items: &mut Vec<T>, value: T) -> Result<()> {
    items.try_reserve(1).map_err(|_| Error::Limit)?;
    items.push(value);
    Ok(())
}

fn collect_bounds(bounds: Rect, clip: Option<Rect>) -> Option<Rect> {
    let Some(clip) = clip else {
        return Some(bounds);
    };
    let (l, b, r, t) = (
        bounds.x0.max(clip.x0),
        bounds.y0.max(clip.y0),
        bounds.x1.min(clip.x1),
        bounds.y1.min(clip.y1),
    );
    (l <= r && b <= t).then(|| Rect::new(l, b, r, t))
}

fn append_text(proj: &Projection, text: &Text, page: &mut RawPage) -> Result<()> {
    if (matches!(text.mode, 3 | 7) && text.cluster.mapping != Mapping::ActualText)
        || (text.cluster.mapping == Mapping::ActualText && text.cluster.text.is_empty())
    {
        return Ok(());
    }
    if text.cluster.mapping == Mapping::Unknown {
        return Err(Error::Unsupported);
    }
    let raw_bounds = text.bounds.ok_or(Error::Unsupported)?;
    let bounds = proj.rect(raw_bounds)?;
    let clip = text.clip.map(|r| proj.rect(r)).transpose()?;
    let Some(visible) = collect_bounds(bounds, clip) else {
        return Ok(());
    };
    let count = text.cluster.text.chars().count();
    if count == 0 {
        return Ok(());
    }
    if page.glyphs.len() + count > 1_000_000 {
        return Err(Error::Limit);
    }
    let origin = proj.point(text.origin)?;
    let font_name = String::from_utf8_lossy(text.font.as_ref());
    let size = coord(text.font_size * proj.geometry.unit)?;
    let source = text.cluster.source.ok_or(Error::Malformed)?;
    let paint = match text.mode {
        0 | 3 | 4 | 7 => TextPaint::Fill,
        1 | 5 => TextPaint::Stroke,
        2 | 6 => TextPaint::FillStroke,
        _ => return Err(Error::Unsupported),
    };
    let color = Some(rgba(if paint == TextPaint::Stroke {
        text.stroke
    } else {
        text.fill
    }));
    let first = page.glyphs.len();
    let base_count = text
        .cluster
        .text
        .chars()
        .filter(|&ch| !combining(ch))
        .count()
        .max(1);
    let divisor = f32::from(u16::try_from(base_count).map_err(|_| Error::Limit)?);
    let step = bounds.width() / divisor;
    let mut left = bounds.x0;
    for ch in text.cluster.text.chars() {
        let no_advance = combining(ch);
        let right = if no_advance { left } else { left + step };
        let cell = if count == 1 {
            visible
        } else {
            Rect::new(left, bounds.y0, right, bounds.y1)
        };
        let glyph = RawGlyph {
            index: page.glyphs.len(),
            ch,
            generated: Some(false),
            loose_bounds: Some(cell),
            origin: Some((if count == 1 { origin.0 } else { left }, origin.1)),
            font_name: font_name.clone().into_owned(),
            font_size: size,
            font_weight: None,
            bold_flag: false,
            italic_flag: false,
            paint: Some(paint),
            fill: color,
        };
        append(&mut page.glyphs, glyph)?;
        left = right;
    }
    append(
        &mut page.source_map,
        SourceGroup {
            source,
            glyph_start: first,
            glyph_end: page.glyphs.len(),
            bounds,
            advance_pt: text.cluster.advance_pt * proj.geometry.unit,
            estimated: count > 1,
        },
    )
}

fn combining(ch: char) -> bool {
    matches!(ch,'\u{0300}'..='\u{036f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

fn project_path(proj: &Projection, path: &Path) -> Result<Option<RawPath>> {
    let mut points: Vec<PathPoint> = Vec::new();
    let mut bbox = None::<Rect>;
    let clip = path.clip.map(|r| proj.rect(r)).transpose()?;
    let emit = |points: &mut Vec<PathPoint>, bbox: &mut Option<Rect>, kind, point| {
        let (x, y) = proj.point(point)?;
        let rect = Rect::new(x, y, x, y);
        *bbox = Some(bbox.map_or(rect, |previous| previous.union(&rect)));
        append(
            points,
            PathPoint {
                kind,
                point: (x, y),
                closes_subpath: false,
            },
        )
    };
    for &segment in &path.segments {
        match segment {
            PathSegment::Move(point) => emit(&mut points, &mut bbox, PathPointKind::Move, point)?,
            PathSegment::Line(point) => emit(&mut points, &mut bbox, PathPointKind::Line, point)?,
            PathSegment::Cubic(curve) => {
                for point in curve {
                    emit(&mut points, &mut bbox, PathPointKind::Bezier, point)?;
                }
            }
            PathSegment::Close => {
                // 先前已產生的最後一點標記閉合。
                points.last_mut().ok_or(Error::Malformed)?.closes_subpath = true;
            }
        }
    }
    let Some(bounds) = bbox.and_then(|r| collect_bounds(r, clip)) else {
        return Ok(None);
    };
    let fill_rule = path.fill.map(|(_, rule)| match rule {
        SceneFill::NonZero => FillRule::NonZero,
        SceneFill::EvenOdd => FillRule::EvenOdd,
    });
    Ok(Some(RawPath {
        bounds: Some(bounds),
        points,
        stroked: Some(path.stroke.is_some()),
        fill_rule,
        fill: path.fill.map(|(color, _)| rgba(color)),
        stroke: path.stroke.map(rgba),
    }))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "座標先驗證有限與 f32 表示範圍"
)]
fn coord(value: f64) -> Result<f32> {
    if value.is_finite() && value.abs() <= f64::from(f32::MAX) {
        Ok(value as f32)
    } else {
        Err(Error::InvalidGeometry)
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "色彩已限制至 0 至 255"
)]
fn rgba([r, g, b]: [f64; 3]) -> Rgba {
    let rgb = [r, g, b].map(|channel| (channel.clamp(0., 1.) * 255.).round() as u8);
    [rgb[0], rgb[1], rgb[2], 255]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projections_apply_user_unit_once_and_keep_source_group() {
        use stardust_sea_pdf_engine::content::Matrix;
        use stardust_sea_pdf_engine::{Cluster, Source};
        let geometry = Geometry {
            visible: [10., 20., 110., 220.],
            unit: 2.,
            rotation: Rotation::R90,
        };
        let source = Source {
            page: 0,
            object: 2,
            generation: 0,
            invocation: 0,
            op: 7,
            offset: 40,
        };
        let make_text = |source| Text {
            char_proc: false,
            stroke_style: stardust_sea_pdf_engine::content::TextStroke::default(),
            synthetic_blank: None,
            blend_mode: stardust_sea_pdf_engine::content::BlendMode::Normal,
            outline: None,
            glyph_transform: Matrix([1., 0., 0., 1., 0., 0.]),
            cluster: Cluster {
                source: Some(source),
                code: vec![1],
                cid: None,
                text: "fi".into(),
                mapping: Mapping::ToUnicode,
                advance_pt: 6.,
            },
            font: std::rc::Rc::from(b"Test".as_slice()),
            transform: Matrix([1., 0., 0., 1., 0., 0.]),
            font_size: 10.,
            bounds: Some([20., 29., 26., 39.]),
            origin: [20., 30.],
            mode: 0,
            fill: [0.; 3],
            stroke: [0.; 3],
            clip: Some(geometry.visible),
            clip_id: None,
            fill_alpha: 1.,
            stroke_alpha: 1.,
        };
        let scene = Scene {
            geometry,
            clips: Vec::new(),
            masks: Vec::new(),
            missing: Vec::new(),
            installable: false,
            substitutions: Vec::new(),
            annotations: Vec::new(),
            warnings: Vec::new(),
            events: vec![
                Event::Text(make_text(source)),
                Event::Text(make_text(Source { op: 8, ..source })),
            ],
        };
        let original = project(&scene, Request::Original).expect("來源檢視可建立");
        let display = project(&scene, Request::Compatibility).expect("相容檢視可建立");
        assert_eq!(original.source_map.len(), 1);
        assert_eq!(display.source_map.len(), 1);
        assert_eq!(original.source_map[0].bounds, Rect::new(40., 58., 52., 78.));
        assert_eq!(
            display.source_map[0].bounds,
            Rect::new(18., 168., 38., 180.)
        );
        assert_eq!(
            (
                display.source_map[0].glyph_start,
                display.source_map[0].glyph_end
            ),
            (0, 2)
        );
        assert_eq!(display.source_map[0].source, source);
        assert!((display.source_map[0].advance_pt - 12.).abs() < f64::EPSILON);
    }
}
