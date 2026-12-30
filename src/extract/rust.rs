//! 將 Scene 投影為 PDF 原始檢視或相容顯示檢視，並決定每個事件如何表達。

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use stardust_sea_pdf_engine::content::{
    AnnotationKind, BlendMode, ClipShape, Event, FillRule as SceneFill, Group, Outline, Path,
    PathSegment, Scene, Text,
};
use stardust_sea_pdf_engine::image::Placement;
use stardust_sea_pdf_engine::{Error, Geometry, Mapping, Request, Result, Rotation};

use crate::model::Rect;
use crate::raw_page::{
    FillRule, PathPoint, PathPointKind, PathRole, RawGlyph, RawLink, RawPage, RawPath, RawPicture,
    RawPictureKind, Rgba, SourceGroup, TextPaint,
};

/// 低於此不透明度的內容視為看不見。
const INVISIBLE: f64 = 0.02;
/// 檢查遮蔽時採用的矩形數上限，由最後畫出的開始。
const MAX_COVERS: usize = 256;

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

/// 所在透明群組的累計狀態。
#[derive(Clone, Copy)]
struct Layer {
    end: usize,
    alpha: f64,
    /// 內容與直接畫在頁面上相同。
    plain: bool,
    /// 沒有特殊混合或遮罩，白色內容在空白處沒有作用。
    normal: bool,
}

/// 以漸層、圖樣或圖片填滿字形的裁切。
struct Inked {
    /// 填色事件。
    paints: Vec<usize>,
    glyphs: Vec<usize>,
}

struct Walker<'a> {
    scene: &'a Scene,
    projection: Projection,
    page: RawPage,
    /// 由其他事件填色的字形與代表色。
    colors: HashMap<usize, [f64; 3]>,
    /// 已保留為文字的事件。
    kept: Vec<bool>,
    /// 完全不透明的矩形。
    covers: Vec<(usize, Rect)>,
    role: PathRole,
}

/// 將頁面內容、註解與表單欄位的繪製證據轉為版面輸入。
///
/// 原始檢視保留 PDF 軸向，相容檢視套用頁面旋轉。能取出的文字一律保留，
/// 不能以文字與簡單路徑表達的內容列於 [`RawPage::pictures`]。
///
/// # Errors
///
/// 頁框無效、超過資源上限或事件結構不一致。
pub fn project(scene: &Scene, view: Request) -> Result<RawPage> {
    let (projection, page) = prepare(scene, view)?;
    let inked = inked(scene);
    let mut walker = Walker {
        scene,
        projection,
        page,
        colors: HashMap::new(),
        kept: vec![false; scene.events.len()],
        covers: Vec::new(),
        role: PathRole::Content,
    };
    for found in inked.values() {
        let color = walker.ink_color(found.paints.first().copied());
        walker
            .colors
            .extend(found.glyphs.iter().map(|&glyph| (glyph, color)));
    }
    let end = scene
        .annotations
        .first()
        .map_or(scene.events.len(), |first| first.events.start);
    walker.walk(0..end)?;
    for annotation in &scene.annotations {
        walker.role = match annotation.kind {
            AnnotationKind::Highlight => PathRole::Highlight,
            AnnotationKind::Underline | AnnotationKind::StrikeOut => PathRole::Content,
            _ => PathRole::Annotation,
        };
        walker.walk(annotation.events.clone())?;
    }
    Ok(walker.finish(inked.into_values()))
}

fn visible(chars: impl Iterator<Item = char>) -> usize {
    chars.filter(|ch| !ch.is_whitespace()).count()
}

/// 依裁切編號列出以字形裁切的填色。
fn inked(scene: &Scene) -> BTreeMap<usize, Inked> {
    let mut found: BTreeMap<usize, Inked> = BTreeMap::new();
    let mut hidden = 0;
    for (index, event) in scene.events.iter().enumerate() {
        if index < hidden {
            continue;
        }
        let clip = match event {
            Event::Hidden(end) => {
                hidden = *end;
                continue;
            }
            Event::Path(path) if !path.glyph_path => path.clip_id,
            Event::Image(placement) => placement.clip_id,
            Event::Shade(shade) => shade.clip_id,
            Event::Tile(tile) => tile.clip_id,
            _ => None,
        };
        let Some(clip) = clip else { continue };
        if let Some(known) = found.get_mut(&clip) {
            known.paints.push(index);
            continue;
        }
        let glyphs = match scene.clips.get(clip).map(|node| &node.shape) {
            Some(ClipShape::Text(text)) => text.glyph_events().to_vec(),
            Some(ClipShape::Stroke(stroke)) => match stroke.outline {
                Outline::Glyph(glyph) => vec![glyph],
                Outline::Path(_) => continue,
            },
            _ => continue,
        };
        found.insert(
            clip,
            Inked {
                paints: vec![index],
                glyphs,
            },
        );
    }
    found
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
    let mut links = Vec::new();
    for link in &scene.links {
        append(
            &mut links,
            RawLink {
                bounds: projection.rect(link.rect)?,
                uri: link.uri.clone(),
            },
        )?;
    }
    let page = RawPage {
        width,
        height,
        glyphs: Vec::new(),
        paths: Vec::new(),
        pictures: Vec::new(),
        links,
        source_map: Vec::new(),
        skip: vec![false; scene.events.len()],
        hidden: 0,
        concealed: Vec::new(),
        repeated: Vec::new(),
        unmapped: 0,
        emblems: 0,
        lost: 0,
    };
    Ok((projection, page))
}

impl Walker<'_> {
    /// 代表填色的單一顏色。圖樣與圖片以黑色代表。
    fn ink_color(&self, paint: Option<usize>) -> [f64; 3] {
        match paint.and_then(|index| self.scene.events.get(index)) {
            Some(Event::Shade(shade)) => shade.shading.color(0.5).unwrap_or_default(),
            Some(Event::Path(path)) => path.fill.map(|(color, _)| color).unwrap_or_default(),
            _ => [0.; 3],
        }
    }

    fn walk(&mut self, range: Range<usize>) -> Result<()> {
        let scene = self.scene;
        let mut layers: Vec<Layer> = Vec::new();
        let mut previous: Option<&Text> = None;
        let mut next = range.start;
        while next < range.end {
            let index = next;
            next += 1;
            while layers.last().is_some_and(|layer| layer.end <= index) {
                layers.pop();
            }
            let layer = layers.last().copied().unwrap_or(Layer {
                end: range.end,
                alpha: 1.,
                plain: true,
                normal: true,
            });
            match scene.events.get(index).ok_or(Error::Malformed)? {
                // 不顯示的圖層，或只供圖樣與遮罩引用的內容。
                Event::Hidden(end) => next = next.max(*end),
                Event::TextClip(_) => {}
                Event::Group(group) => append(&mut layers, enter(layer, group))?,
                Event::Text(text) => {
                    // Type 3 的字形內容由文字代表。
                    next = next.saturating_add(text.glyph_events);
                    if previous.is_some_and(|previous| same_text_paint(previous, text)) {
                        append(&mut self.page.repeated, index)?;
                        self.keep(index, text);
                    } else {
                        self.text(index, text, layer)?;
                    }
                    previous = Some(text);
                }
                Event::Path(path) => {
                    previous = None;
                    self.path(index, path, layer)?;
                }
                Event::Image(placement) => self.image(index, placement, layer)?,
                Event::Shade(shade) => {
                    if shade.alpha * layer.alpha > INVISIBLE {
                        self.drawing(index, None, shade.clip, shade.clip_id)?;
                    }
                }
                Event::Tile(tile) => {
                    if tile.alpha * layer.alpha > INVISIBLE {
                        self.drawing(index, None, tile.clip, tile.clip_id)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// 標記為已由文字表達，不再畫入圖片。
    fn keep(&mut self, index: usize, text: &Text) {
        let end = index
            .saturating_add(text.glyph_events)
            .min(self.kept.len().saturating_sub(1));
        self.kept[index..=end].fill(true);
    }

    fn text(&mut self, index: usize, text: &Text, layer: Layer) -> Result<()> {
        let actual = text.cluster.mapping == Mapping::ActualText;
        if actual && text.cluster.text.is_empty() {
            self.keep(index, text);
            return Ok(());
        }
        let ink = self.colors.get(&index).copied();
        let alpha = layer.alpha
            * if text.mode & 3 == 1 {
                text.stroke_alpha
            } else {
                text.fill_alpha
            };
        let count = text.cluster.text.chars().count();
        // 警告只計非空白字元。
        let shown = if count == 0 {
            1
        } else {
            visible(text.cluster.text.chars())
        };
        let drawn = ink.is_some() || !matches!(text.mode, 3 | 7);
        if !drawn || alpha <= INVISIBLE {
            append(&mut self.page.concealed, index)?;
        }
        // `ActualText` 是檔案指定的替代文字，即使沒有字形也納入文件。
        if !(drawn || actual) || alpha <= INVISIBLE {
            self.page.hidden += shown;
            self.keep(index, text);
            return Ok(());
        }
        let bounds = self
            .projection
            .rect(text.bounds.unwrap_or_else(|| estimate(text)))?;
        let clip = self.clip(text.clip, text.clip_id)?;
        let Some(visible) = collect_bounds(bounds, clip) else {
            append(&mut self.page.concealed, index)?;
            self.page.hidden += shown;
            return Ok(());
        };
        let outlined = text
            .outline
            .as_ref()
            .map_or(text.char_proc && text.glyph_events > 0, |outline| {
                !outline.segments().is_empty()
            });
        if text.cluster.mapping == Mapping::Unknown || (outlined && unreadable(text)) {
            if outlined {
                self.page.unmapped += 1;
                let end = index.saturating_add(text.glyph_events).saturating_add(1);
                return self.picture(index..end, visible, RawPictureKind::Glyph);
            }
            if text.outline.is_none() && text.synthetic_blank.is_none() {
                self.page.lost += 1;
            }
            return Ok(());
        }
        if emblem(text) {
            self.page.emblems += 1;
            let end = index.saturating_add(text.glyph_events).saturating_add(1);
            return self.picture(index..end, visible, RawPictureKind::Glyph);
        }
        self.keep(index, text);
        if count == 0 {
            return Ok(());
        }
        let color = ink.unwrap_or(if text.mode & 3 == 1 {
            text.stroke
        } else {
            text.fill
        });
        let shape = Shape {
            bounds,
            visible,
            color: rgba(color, alpha),
        };
        append_text(&self.projection, index, text, &shape, &mut self.page)
    }

    fn path(&mut self, index: usize, path: &Path, layer: Layer) -> Result<()> {
        let alphas = [path.fill_alpha, path.stroke_alpha].map(|alpha| alpha * layer.alpha);
        let seen = (path.fill.is_some() && alphas[0] > INVISIBLE)
            || (path.stroke.is_some() && alphas[1] > INVISIBLE);
        if !seen {
            return Ok(());
        }
        let clip = self.clip(path.clip, path.clip_id)?;
        let native =
            path.blend_mode == BlendMode::Normal && layer.plain && self.boxed(path.clip_id);
        if !native && self.role != PathRole::Highlight {
            let Some(raw) = project_path(&self.projection, index, path, alphas, clip)? else {
                return Ok(());
            };
            let Some(bounds) = raw.bounds else {
                return Ok(());
            };
            if layer.normal && path.blend_mode == BlendMode::Normal && self.is_base(&raw) {
                return Ok(());
            }
            let bounds = widened(bounds, raw.line_width, raw.stroked);
            return self.picture(index..index + 1, bounds, RawPictureKind::Drawing);
        }
        let Some(mut raw) = project_path(&self.projection, index, path, alphas, clip)? else {
            return Ok(());
        };
        raw.role = self.role;
        if let Some(bounds) = raw.bounds.filter(|_| {
            native && alphas[0] >= 1. && path.fill.is_some() && rectangular(&raw.points)
        }) {
            append(&mut self.covers, (index, bounds))?;
        }
        append(&mut self.page.paths, raw)
    }

    fn image(&mut self, index: usize, placement: &Placement, layer: Layer) -> Result<()> {
        if placement.alpha * layer.alpha <= INVISIBLE {
            return Ok(());
        }
        let mut bounds: Option<Rect> = None;
        for corner in placement.corners {
            let (x, y) = self.projection.point(corner)?;
            let point = Rect::new(x, y, x, y);
            bounds = Some(bounds.map_or(point, |previous| previous.union(&point)));
        }
        let clip = self.clip(placement.clip, placement.clip_id)?;
        let Some(bounds) = bounds.and_then(|bounds| collect_bounds(bounds, clip)) else {
            return Ok(());
        };
        let native = placement.blend_mode == BlendMode::Normal
            && layer.plain
            && self.boxed(placement.clip_id);
        let [a, b, c, d, ..] = placement.transform.0;
        let straight = (b == 0. && c == 0.) || (a == 0. && d == 0.);
        if native && straight && placement.asset.is_opaque() && placement.alpha >= 1. {
            append(&mut self.covers, (index, bounds))?;
        }
        let kind = if native {
            RawPictureKind::Bitmap
        } else {
            RawPictureKind::Drawing
        };
        self.picture(index..index + 1, bounds, kind)
    }

    fn drawing(
        &mut self,
        index: usize,
        bounds: Option<Rect>,
        clip: Option<[f64; 4]>,
        clip_id: Option<usize>,
    ) -> Result<()> {
        let page = Rect::new(0., 0., self.page.width, self.page.height);
        let clip = self.clip(clip, clip_id)?;
        match collect_bounds(bounds.unwrap_or(page), clip) {
            Some(bounds) => self.picture(index..index + 1, bounds, RawPictureKind::Drawing),
            None => Ok(()),
        }
    }

    fn picture(&mut self, events: Range<usize>, bounds: Rect, kind: RawPictureKind) -> Result<()> {
        append(
            &mut self.page.pictures,
            RawPicture {
                events,
                bounds,
                kind,
            },
        )
    }

    /// 裁切形狀都是矩形，範圍可由 [`Self::clip`] 完整表示。
    fn boxed(&self, clip_id: Option<usize>) -> bool {
        let mut current = clip_id;
        while let Some(id) = current {
            let Some(node) = self.scene.clips.get(id) else {
                return false;
            };
            if !matches!(&node.shape, ClipShape::Path(path) if boxed(path.segments())) {
                return false;
            }
            current = node.parent;
        }
        true
    }

    /// 最先畫出、接近整頁的不透明純白矩形，與空白頁面相同。
    fn is_base(&self, path: &RawPath) -> bool {
        const PART: f32 = 0.9;
        let white = path.fill == Some([255; 4]) && path.stroked != Some(true);
        let wide = path.bounds.is_some_and(|bounds| {
            bounds.width() >= PART * self.page.width && bounds.height() >= PART * self.page.height
        });
        let bottom = self.page.glyphs.is_empty()
            && self.page.pictures.is_empty()
            && self.page.paths.is_empty();
        white && wide && bottom && rectangular(&path.points)
    }

    /// 矩形裁切與其他裁切形狀外框的交集。
    fn clip(&self, clip: Option<[f64; 4]>, clip_id: Option<usize>) -> Result<Option<Rect>> {
        let mut output = clip.map(|rect| self.projection.rect(rect)).transpose()?;
        let mut current = clip_id;
        while let Some(node) = current.and_then(|id| self.scene.clips.get(id)) {
            let segments = match &node.shape {
                ClipShape::Path(path) => path.segments(),
                _ => &[],
            };
            if let Some(bounds) = extent(segments) {
                let bounds = self.projection.rect(bounds)?;
                output = Some(match output {
                    // 沒有交集時留下零面積的範圍。
                    Some(known) => collect_bounds(known, Some(bounds))
                        .unwrap_or(Rect::new(known.x0, known.y0, known.x0, known.y0)),
                    None => bounds,
                });
            }
            // 父索引一律指向較早的狀態，不會循環。
            current = node.parent;
        }
        Ok(output)
    }

    /// 移除被遮住的文字，並決定不畫入圖片的事件。
    fn finish(mut self, inked: impl Iterator<Item = Inked>) -> RawPage {
        // 字形全部保留為文字時，填色也由文字表達。
        for found in inked {
            if found
                .glyphs
                .iter()
                .all(|&glyph| self.kept.get(glyph).copied().unwrap_or(false))
            {
                for paint in found.paints {
                    self.kept[paint] = true;
                }
            }
        }
        let kept = &self.kept;
        self.page
            .pictures
            .retain(|picture| !kept[picture.events.start]);
        self.page.paths.retain(|path| !kept[path.event]);
        let covers: Vec<_> = self
            .covers
            .iter()
            .rev()
            .filter(|(event, _)| !kept[*event])
            .take(MAX_COVERS)
            .copied()
            .collect();
        let before = visible(self.page.glyphs.iter().map(|glyph| glyph.ch));
        let concealed = &mut self.page.concealed;
        self.page.glyphs.retain(|glyph| {
            let Some(bounds) = glyph.loose_bounds else {
                return true;
            };
            let (dx, dy) = (bounds.width() * 0.1, bounds.height() * 0.1);
            let covered = covers.iter().any(|(event, cover)| {
                *event > glyph.event
                    && cover.x0 <= bounds.x0 + dx
                    && cover.x1 >= bounds.x1 - dx
                    && cover.y0 <= bounds.y0 + dy
                    && cover.y1 >= bounds.y1 - dy
            });
            if covered {
                concealed.push(glyph.event);
            }
            !covered
        });
        self.page.hidden += before - visible(self.page.glyphs.iter().map(|glyph| glyph.ch));
        self.page.skip = self.kept;
        self.page
    }
}

fn enter(outer: Layer, group: &Group) -> Layer {
    let same = group.direct
        || (group.mask.is_none()
            && group.clip_id.is_none()
            && group.blend_mode == BlendMode::Normal
            && !group.blended
            && group.alpha >= 1.);
    Layer {
        end: group.end.min(outer.end),
        alpha: outer.alpha * if group.direct { 1. } else { group.alpha },
        plain: outer.plain && same,
        normal: outer.normal
            && (group.direct
                || (group.mask.is_none()
                    && group.blend_mode == BlendMode::Normal
                    && !group.blended)),
    }
}

/// 沒有度量時，以原點、字寬與字級估計的範圍。
fn estimate(text: &Text) -> [f64; 4] {
    let [x, y] = text.origin;
    let (width, size) = (text.cluster.advance_pt.max(0.), text.font_size);
    [x, y - 0.2 * size, x + width, y + 0.8 * size]
}

/// 有可見字形，但對照的文字無法顯示成相同內容。
fn unreadable(text: &Text) -> bool {
    let symbols = symbol_font(&text.font);
    text.cluster.mapping != Mapping::ActualText
        && text.cluster.text.chars().all(|ch| {
            ch.is_control()
                || ch.is_whitespace()
                || matches!(ch, '\u{fffd}'..='\u{ffff}')
                || (matches!(ch, '\u{e000}'..='\u{f8ff}') && !(symbols && symbol(ch).is_some()))
        })
}

/// 對應到單一英數字，形狀卻明顯不是一個字元，例如整個標誌做成一個字形。
///
/// 一般字型的英數字最多三個輪廓、約 65 段。其他文字的筆畫可能更多，一律視為文字。
fn emblem(text: &Text) -> bool {
    const MIN_CONTOURS: usize = 8;
    const MIN_SEGMENTS: usize = 150;
    /// 長邊與短邊的比例。
    const MIN_RATIO: f64 = 2.5;
    let mut chars = text.cluster.text.chars();
    let letter =
        matches!((chars.next(), chars.next()), (Some(ch), None) if ch.is_ascii_alphanumeric());
    let Some(outline) = text.outline.as_ref().filter(|_| letter) else {
        return false;
    };
    let segments = outline.segments();
    let contours = || {
        let starts = segments.iter();
        starts
            .filter(|part| matches!(part, PathSegment::Move(_)))
            .count()
    };
    segments.len() >= MIN_SEGMENTS
        && contours() >= MIN_CONTOURS
        && extent(segments).is_some_and(|[left, bottom, right, top]| {
            let (width, height) = (right - left, top - bottom);
            width.max(height) >= MIN_RATIO * width.min(height)
        })
}

/// 產生器自行編號的字型名稱，例如 `CIDFont+F1`。
fn anonymous(name: &str) -> bool {
    let name = name.strip_prefix("CIDFont+").unwrap_or(name);
    name.strip_prefix(['F', 'T'])
        .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
}

fn symbol_font(name: &[u8]) -> bool {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    name.contains("wingdings") || name.contains("symbol")
}

/// 微軟符號字型常用項目符號的標準字元。
fn symbol(ch: char) -> Option<char> {
    Some(match ch {
        '\u{f0b7}' => '•',
        '\u{f0a7}' => '▪',
        '\u{f0d8}' => '➢',
        '\u{f0fc}' => '✓',
        '\u{f06e}' => '■',
        '\u{f075}' => '◆',
        _ => return None,
    })
}

fn extent(segments: &[PathSegment]) -> Option<[f64; 4]> {
    let mut output: Option<[f64; 4]> = None;
    let mut add = |[x, y]: [f64; 2]| {
        output = Some(output.map_or([x, y, x, y], |[l, b, r, t]| {
            [l.min(x), b.min(y), r.max(x), t.max(y)]
        }));
    };
    for segment in segments {
        match segment {
            PathSegment::Move(point) | PathSegment::Line(point) => add(*point),
            PathSegment::Cubic(points) => points.iter().copied().for_each(&mut add),
            PathSegment::Close => {}
        }
    }
    output
}

/// 單一矩形的裁切路徑，允許重複的點。
fn boxed(segments: &[PathSegment]) -> bool {
    const NEAR: f64 = 0.01;
    let same = |a: f64, b: f64| (a - b).abs() < NEAR;
    let mut corners: Vec<[f64; 2]> = Vec::with_capacity(4);
    for (index, segment) in segments.iter().enumerate() {
        let point = match segment {
            PathSegment::Move(point) if index == 0 => *point,
            PathSegment::Line(point) => *point,
            PathSegment::Close if index + 1 == segments.len() => continue,
            _ => return false,
        };
        let known = |other: &[f64; 2]| same(other[0], point[0]) && same(other[1], point[1]);
        if corners.last().is_some_and(known) || (corners.len() == 4 && known(&corners[0])) {
            continue;
        }
        if corners.len() == 4 {
            return false;
        }
        corners.push(point);
    }
    let [a, b, c, d] = corners[..] else {
        return false;
    };
    let level = |axis: usize| {
        let other = 1 - axis;
        same(a[axis], b[axis])
            && same(b[other], c[other])
            && same(c[axis], d[axis])
            && same(d[other], a[other])
    };
    level(0) || level(1)
}

/// 只由水平與垂直邊圍成的單一矩形。
fn rectangular(points: &[PathPoint]) -> bool {
    matches!(points.len(), 4 | 5)
        && points[1..].iter().all(|p| p.kind == PathPointKind::Line)
        && points.windows(2).all(|pair| {
            let (a, b) = (pair[0].point, pair[1].point);
            (a.0 - b.0).abs() < 0.01 || (a.1 - b.1).abs() < 0.01
        })
        && (points.len() == 4 || points[0].point == points[4].point)
        && (points[0].point.0 - points[2].point.0).abs() > 0.01
        && (points[0].point.1 - points[2].point.1).abs() > 0.01
}

fn widened(bounds: Rect, width: f32, stroked: Option<bool>) -> Rect {
    let pad = if stroked == Some(true) {
        width / 2.
    } else {
        0.
    };
    Rect::new(
        bounds.x0 - pad,
        bounds.y0 - pad,
        bounds.x1 + pad,
        bounds.y1 + pad,
    )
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

struct Shape {
    bounds: Rect,
    visible: Rect,
    color: Rgba,
}

/// 基線方向在顯示畫面上的單位向量，Y 軸向上。
fn direction(proj: &Projection, text: &Text) -> Result<(f32, f32)> {
    let [a, b, ..] = text.transform.0;
    let length = a.hypot(b);
    if !(length > 0. && length.is_finite()) {
        return Ok((1., 0.));
    }
    let [x, y] = text.origin;
    let start = proj.point([x, y])?;
    // 取一個字身的長度，避免 f32 捨入影響方向。
    let reach = text.font_size.max(1.);
    let end = proj.point([x + a / length * reach, y + b / length * reach])?;
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length = dx.hypot(dy);
    Ok(if length > 0. {
        (dx / length, dy / length)
    } else {
        (1., 0.)
    })
}

fn append_text(
    proj: &Projection,
    index: usize,
    text: &Text,
    shape: &Shape,
    page: &mut RawPage,
) -> Result<()> {
    let count = text.cluster.text.chars().count();
    if page.glyphs.len() + count > 1_000_000 {
        return Err(Error::Limit);
    }
    let bounds = shape.bounds;
    let origin = proj.point(text.origin)?;
    let mut font_name = String::from_utf8_lossy(text.font.as_ref());
    if let Some(family) = text.family.as_deref().filter(|_| anonymous(&font_name)) {
        font_name = family.into();
    }
    let symbols = symbol_font(&text.font);
    let size = coord(text.font_size * proj.geometry.unit)?;
    let source = text.cluster.source.ok_or(Error::Malformed)?;
    let paint = match text.mode & 3 {
        1 => TextPaint::Stroke,
        2 => TextPaint::FillStroke,
        _ => TextPaint::Fill,
    };
    let (dx, dy) = direction(proj, text)?;
    // Y 軸向上，顯示畫面的順時針為負。
    let angle = -dy.atan2(dx).to_degrees();
    let level = angle.abs() < 1.;
    let advance = coord(text.cluster.advance_pt * proj.geometry.unit)?;
    let first = page.glyphs.len();
    let base_count = text
        .cluster
        .text
        .chars()
        .filter(|&ch| !combining(ch))
        .count()
        .max(1);
    let divisor = f32::from(u16::try_from(base_count).map_err(|_| Error::Limit)?);
    let step = if level { bounds.width() } else { advance } / divisor;
    let mut offset = 0.;
    for ch in text.cluster.text.chars() {
        let width = if combining(ch) { 0. } else { step };
        let left = bounds.x0 + offset;
        let cell = if count == 1 || !level {
            shape.visible
        } else {
            Rect::new(left, bounds.y0, left + width, bounds.y1)
        };
        let origin = if count == 1 {
            origin
        } else if level {
            (left, origin.1)
        } else {
            (origin.0 + dx * offset, origin.1 + dy * offset)
        };
        let glyph = RawGlyph {
            index: page.glyphs.len(),
            event: index,
            ch: symbol(ch).filter(|_| symbols).unwrap_or(ch),
            generated: Some(false),
            loose_bounds: Some(cell),
            origin: Some(origin),
            angle,
            advance: if count == 1 { advance } else { width },
            font_name: font_name.clone().into_owned(),
            font_size: size,
            font_weight: None,
            bold_flag: text.style.bold,
            italic_flag: text.style.italic,
            paint: Some(paint),
            fill: Some(shape.color),
        };
        append(&mut page.glyphs, glyph)?;
        offset += width;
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

pub(crate) fn combining(ch: char) -> bool {
    matches!(ch,'\u{0300}'..='\u{036f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

fn project_path(
    proj: &Projection,
    index: usize,
    path: &Path,
    [fill_alpha, stroke_alpha]: [f64; 2],
    clip: Option<Rect>,
) -> Result<Option<RawPath>> {
    let mut points: Vec<PathPoint> = Vec::new();
    let mut bbox = None::<Rect>;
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
    let [a, b, c, d, ..] = path.stroke_ctm.0;
    let scale = (a * d - b * c).abs().sqrt() * proj.geometry.unit;
    Ok(Some(RawPath {
        event: index,
        role: PathRole::Content,
        bounds: Some(bounds),
        points,
        stroked: Some(path.stroke.is_some()),
        fill_rule,
        fill: path.fill.map(|(color, _)| rgba(color, fill_alpha)),
        stroke: path.stroke.map(|color| rgba(color, stroke_alpha)),
        line_width: coord(path.line_width * scale)?,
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
/// 畫在白紙上的顏色。
fn rgba(color: [f64; 3], alpha: f64) -> Rgba {
    let alpha = alpha.clamp(0., 1.);
    let rgb = color.map(|channel| {
        let mixed = channel.clamp(0., 1.) * alpha + 1. - alpha;
        (mixed * 255.).round() as u8
    });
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
            glyph_events: 0,
            stroke_style: stardust_sea_pdf_engine::content::TextStroke::default(),
            synthetic_blank: None,
            style: stardust_sea_pdf_engine::content::FontStyle::default(),
            family: None,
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
            links: Vec::new(),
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
