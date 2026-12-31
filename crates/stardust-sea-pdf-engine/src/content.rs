//! 有界的頁面內容解譯。以繪製順序交付文字群組與基本路徑。

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::color::{ColorSpace, Space, cmyk};
use crate::font::installed::FontSubstitution;
use crate::font::{Absence, Font, big5_name, name as name_field, with_value};
use crate::render::numeric::{Id, State, Trace};
use crate::syntax::number::Number;
use crate::syntax::object::{
    Dict, Meter, ObjectRef, Parser, Value, cancelled, field, push, required,
};
use crate::syntax::resolver::Object;
use crate::syntax::resolver::{Resolver, printable};
use crate::text::Cell;
use crate::{Cluster, Error, Geometry, Limits, Mapping, Result, Source};

pub(crate) mod annotation;
mod layers;
pub(crate) mod mesh;
pub(crate) mod pattern;
mod recover;
mod widget;

use annotation::recoverable;
pub use annotation::{Annotation, AnnotationKind, Link, Warning, WarningCause};
pub(crate) use layers::Layers;
pub use pattern::{Gradient, Group, Outline, Shade, Shading, SoftMask, StrokeClip, Tile};
use pattern::{MaskRequest, Painting, Pattern};

/// 以 PDF 欄向量慣例表示的仿射矩陣。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix(pub [f64; 6]);

impl Matrix {
    const IDENTITY: Self = Self([1., 0., 0., 1., 0., 0.]);

    #[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
    pub(crate) fn compose(self, local: Self) -> Result<Self> {
        let [a, b, c, d, e, f] = self.0;
        let [u, v, w, x, y, z] = local.0;
        let matrix = [
            a * u + c * v,
            b * u + d * v,
            a * w + c * x,
            b * w + d * x,
            a * y + c * z + e,
            b * y + d * z + f,
        ];
        if matrix.iter().all(|value| value.is_finite()) {
            Ok(Self(matrix))
        } else {
            Err(Error::InvalidGeometry)
        }
    }

    /// 將局部點投影到父空間。
    ///
    /// # Errors
    ///
    /// 結果不可表示時回報座標錯誤。
    #[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
    #[inline]
    pub fn point(self, [x, y]: [f64; 2]) -> Result<[f64; 2]> {
        let [a, b, c, d, e, f] = self.0;
        let point = [a * x + c * y + e, b * x + d * y + f];
        if point.iter().all(|value| value.is_finite()) {
            Ok(point)
        } else {
            Err(Error::InvalidGeometry)
        }
    }

    fn translate(x: f64, y: f64) -> Self {
        Self([1., 0., 0., 1., x, y])
    }
}

/// 已換算至來源頁面空間的路徑段。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathSegment {
    Move([f64; 2]),
    Line([f64; 2]),
    Cubic([[f64; 2]; 3]),
    Close,
}

/// 嵌入字型的輪廓，座標以字型單位表示。
#[derive(Debug)]
pub struct GlyphOutline {
    pub gid: u32,
    pub units_per_em: f64,
    pub advance: Option<f64>,
    pub(crate) segments: crate::buffers::ManagedVec<PathSegment>,
    /// 座標與字型輪廓在任一軸的最大差距，單位為字型單位。
    #[cfg_attr(not(test), expect(dead_code, reason = "精確核心專用"))]
    pub(crate) error: f64,
    /// 座標的真值是否為 1/384 的整數倍。
    #[cfg_attr(not(test), expect(dead_code, reason = "精確核心專用"))]
    pub(crate) lattice: bool,
}

impl GlyphOutline {
    /// 字型座標中的路徑。
    pub fn segments(&self) -> &[PathSegment] {
        &self.segments
    }
}

/// 影響填色及裁切的繞行規則。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

/// 圖形狀態的混合模式，供重放保留來源語意。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

/// 共用且由文件預算管理的虛線間隔。
#[derive(Debug, Clone, Default)]
pub struct DashPattern(Option<Rc<ManagedVec<f64>>>);

impl std::ops::Deref for DashPattern {
    type Target = [f64];

    fn deref(&self) -> &[f64] {
        self.0.as_ref().map_or(&[], |dash| &dash[..])
    }
}

/// 文字描邊時的 PDF 圖形狀態。
#[derive(Debug, Clone)]
pub struct TextStroke {
    pub ctm: Matrix,
    pub width: f64,
    pub cap: u8,
    pub join: u8,
    pub miter: f64,
    pub dash: DashPattern,
    pub phase: f64,
}

impl Default for TextStroke {
    fn default() -> Self {
        Graphics::default().text_stroke()
    }
}

/// 已解譯的向量繪製事件。
#[derive(Debug)]
pub struct Path {
    pub source: Source,
    /// 路徑控制點已在頁面空間。此矩陣是執行繪製指令時的 CTM。
    pub stroke_ctm: Matrix,
    pub blend_mode: BlendMode,
    pub glyph_path: bool,
    pub segments: Vec<PathSegment>,
    pub stroke: Option<[f64; 3]>,
    pub fill: Option<([f64; 3], FillRule)>,
    pub line_width: f64,
    pub line_cap: u8,
    pub line_join: u8,
    pub miter_limit: f64,
    pub dash: DashPattern,
    pub dash_phase: f64,
    pub clip: Option<[f64; 4]>,
    pub clip_id: Option<usize>,
    pub fill_alpha: f64,
    pub stroke_alpha: f64,
}

/// 明示字碼 0x20 為 `space` 的標準編碼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlankEncoding {
    WinAnsi,
    MacRoman,
}

/// 未嵌入字型的合成替代空白，判定條件見 ADR-016。
///
/// 只表示沒有墨色與採用的度量，不是字型程式提供的輪廓。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SyntheticBlankGlyph {
    pub encoding: BlankEncoding,
    pub code: u32,
    /// 字型 `Widths` 明示的字寬，單位為千分之一字身。
    pub width: f64,
}

/// 相同字型、編碼、字碼與字寬的替代空白彙總。
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct BlankSubstitution {
    pub font: Rc<[u8]>,
    pub glyph: SyntheticBlankGlyph,
    /// 首次出現的 Scene 事件索引。
    pub event: usize,
    /// 首次出現的內容串流位置。
    pub source: Option<Source>,
    /// 首次出現的頁面座標。
    pub origin: [f64; 2],
    pub count: usize,
}

/// 整頁的替代空白紀錄。列出的種類有上限，次數不受影響。
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct BlankReport {
    /// 依首次出現排序，至多 [`BlankReport::MAX_RECORDS`] 種。
    pub records: Vec<BlankSubstitution>,
    /// 所有替代事件數。
    pub total: usize,
    /// 種類超過上限而沒有列出的事件數。
    pub unlisted: usize,
}

impl BlankReport {
    /// 列出的種類上限。
    pub const MAX_RECORDS: usize = 64;

    fn add(&mut self, event: usize, text: &Text, glyph: SyntheticBlankGlyph) {
        self.total += 1;
        let known = self
            .records
            .iter_mut()
            .find(|record| record.glyph == glyph && record.font == text.font);
        if let Some(record) = known {
            record.count += 1;
        } else if self.records.len() < Self::MAX_RECORDS {
            self.records.push(BlankSubstitution {
                font: Rc::clone(&text.font),
                glyph,
                event,
                source: text.cluster.source,
                origin: text.origin,
                count: 1,
            });
        } else {
            self.unlisted += 1;
        }
    }
}

/// 字型宣告的外觀。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FontStyle {
    pub bold: bool,
    pub italic: bool,
}

impl FontStyle {
    pub(crate) fn or(self, other: Option<Self>) -> Self {
        let other = other.unwrap_or_default();
        Self {
            bold: self.bold || other.bold,
            italic: self.italic || other.italic,
        }
    }
}

/// 一個來源字碼及其頁面空間排版證據。
#[derive(Debug)]
pub struct Text {
    /// Type 3 的可見內容由後續 `CharProc` 事件交付。
    pub char_proc: bool,
    /// 緊接在後、畫出這個 Type 3 字形的事件數。
    pub glyph_events: usize,
    pub stroke_style: TextStroke,
    pub blend_mode: BlendMode,
    pub cluster: Cluster,
    /// 字型程式提供的原始輪廓。零段表示明示的空字形。
    pub outline: Option<Rc<GlyphOutline>>,
    /// 僅在沒有原始輪廓時存在。兩者皆無即為缺失輪廓。
    pub synthetic_blank: Option<SyntheticBlankGlyph>,
    pub style: FontStyle,
    /// 內嵌字型程式記錄的家族名稱。
    pub family: Option<Rc<str>>,
    pub glyph_transform: Matrix,
    pub font: Rc<[u8]>,
    pub transform: Matrix,
    pub font_size: f64,
    pub bounds: Option<[f64; 4]>,
    pub origin: [f64; 2],
    pub mode: u8,
    pub fill: [f64; 3],
    pub stroke: [f64; 3],
    pub clip: Option<[f64; 4]>,
    pub clip_id: Option<usize>,
    pub fill_alpha: f64,
    pub stroke_alpha: f64,
}

/// 依 PDF 繪製順序排列的輸出事件。
#[derive(Debug)]
#[expect(clippy::large_enum_variant, reason = "事件內嵌可避免逐字形的額外配置")]
pub enum Event {
    Text(Text),
    Path(Path),
    /// 在 ET 生效，字形輪廓併為單一路徑的子路徑，再以非零繞行規則裁切。
    TextClip(Rc<TextClip>),
    /// 來源頁面中的圖片放置。
    Image(crate::image::Placement),
    /// 以漸層塗滿裁切範圍。
    Shade(Shade),
    /// 以重複圖樣塗滿裁切範圍。
    Tile(Tile),
    /// 透明群組的開頭，內容緊接在後。
    Group(Group),
    /// 圖樣或軟遮罩的內容，只供其他事件引用。值是內容之後第一個事件的索引。
    Hidden(usize),
}

/// 文字物件結束時套用的裁切輪廓索引。
#[derive(Debug)]
pub struct TextClip(crate::buffers::ManagedVec<usize>);

impl TextClip {
    /// Scene 中提供輪廓與變換矩陣的文字事件索引。
    pub fn glyph_events(&self) -> &[usize] {
        &self.0
    }
}

/// 一項裁切的幾何，與先前裁切取交集。
#[derive(Debug)]
pub enum ClipShape {
    Path(ClipPath),
    Text(Rc<TextClip>),
    /// 描邊的範圍。
    Stroke(StrokeClip),
    /// [`Scene::masks`] 的索引。
    Mask(usize),
}

/// 路徑裁切保留原始曲線、子路徑和繞行規則。
#[derive(Debug)]
pub struct ClipPath {
    pub fill_rule: FillRule,
    segments: crate::buffers::ManagedVec<PathSegment>,
}

impl PartialEq for ClipPath {
    fn eq(&self, other: &Self) -> bool {
        self.fill_rule == other.fill_rule && self.segments() == other.segments()
    }
}

impl ClipPath {
    /// 來源頁面座標中的精確路徑。
    pub fn segments(&self) -> &[PathSegment] {
        &self.segments
    }
}

/// 單一裁切狀態。父索引指向同頁較早的狀態。
#[derive(Debug)]
pub struct ClipNode {
    pub parent: Option<usize>,
    pub shape: ClipShape,
}

/// 頁面座標下的文字及向量資料。
#[derive(Debug)]
pub struct Scene {
    pub geometry: Geometry,
    pub events: Vec<Event>,
    pub clips: Vec<ClipNode>,
    pub masks: Vec<SoftMask>,
    /// 缺少輪廓的字型說明，供錯誤訊息使用，列出的種類有上限。
    pub missing: Vec<String>,
    /// 啟用已安裝字型後，可能找到部分缺少的字型。
    pub installable: bool,
    /// 以已安裝字型繪製的未嵌入字型。
    pub substitutions: Vec<FontSubstitution>,
    /// 已畫出的註解與表單欄位，依繪製順序排列。頁面內容在第一個註解之前結束。
    pub annotations: Vec<Annotation>,
    /// 沒有如實畫出的註解與表單欄位。
    pub warnings: Vec<Warning>,
    /// 指向外部位址的連結。
    pub links: Vec<Link>,
}

/// 錯誤訊息列出的字型數上限。
const MAX_MISSING: usize = 16;
/// 單頁替代的字型數上限。
const MAX_SUBSTITUTIONS: usize = 256;

/// 說明字型為何沒有輪廓。
fn missing(font: &Font) -> String {
    let name = font_name(font);
    match font.absence() {
        Absence::Embedded => format!("缺少字形的字型 {name}"),
        Absence::Missing(_) => format!("未嵌入的字型 {name}"),
        Absence::NotInstalled => format!("未嵌入也未安裝的字型 {name}"),
        Absence::Unmapped => format!("未嵌入且沒有 Unicode 對照的字型 {name}"),
        Absence::Substituted {
            installed: used, ..
        } => {
            format!("未嵌入的字型 {name}（已安裝的 {used} 缺少部分字形）")
        }
    }
}

fn font_name(font: &Font) -> String {
    big5_name(&font.name).map_or_else(|| printable(&font.name), str::to_owned)
}

impl Scene {
    /// 指定事件是缺少輪廓的文字時，列出這一頁所有缺少輪廓的字型。
    pub(crate) fn missing_glyphs(&self, event: usize) -> Option<String> {
        match self.events.get(event) {
            Some(Event::Text(text)) if text.outline.is_none() => Some(self.missing.join("、")),
            _ => None,
        }
    }

    /// 彙總沒有原始輪廓、以合成空白處理的文字事件。
    #[must_use]
    pub fn blank_substitutions(&self) -> BlankReport {
        let mut report = BlankReport::default();
        for (index, event) in self.events.iter().enumerate() {
            if let Event::Text(text) = event {
                if let Some(glyph) = text.synthetic_blank {
                    report.add(index, text, glyph);
                }
            }
        }
        report
    }
}

#[derive(Clone)]
struct TextStyle {
    font: Option<Rc<Font>>,
    font_name: Rc<[u8]>,
    size: f64,
    char_space: f64,
    word_space: f64,
    horizontal: f64,
    leading: f64,
    rise: f64,
    rendering: u8,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: None,
            font_name: Rc::from([]),
            size: 0.,
            char_space: 0.,
            word_space: 0.,
            horizontal: 1.,
            leading: 0.,
            rise: 0.,
            rendering: 0,
        }
    }
}

/// 目前的色彩空間，決定 `sc` 與 `scn` 的分量意義。
#[derive(Clone)]
enum CurrentSpace {
    Device(Space),
    Named(Rc<ColorSpace>),
}

#[derive(Clone)]
struct Graphics {
    glyph_path: bool,
    /// `d1` 字形的顏色由外部決定，內部的顏色運算子不生效。
    uncolored: bool,
    transform: Matrix,
    /// 目前內容串流的初始座標系，圖樣矩陣以此為準。
    base: Matrix,
    fill: [f64; 3],
    stroke: [f64; 3],
    fill_space: CurrentSpace,
    stroke_space: CurrentSpace,
    fill_pattern: Option<Pattern>,
    stroke_pattern: Option<Pattern>,
    width: f64,
    cap: u8,
    join: u8,
    miter: f64,
    dash: DashPattern,
    blend_mode: BlendMode,
    phase: f64,
    text: TextStyle,
    clip: Option<[f64; 4]>,
    clip_id: Option<usize>,
    /// 軟遮罩，為 [`Scene::masks`] 的索引。
    mask: Option<usize>,
    fill_alpha: f64,
    stroke_alpha: f64,
    exact: State,
}

impl Default for Graphics {
    fn default() -> Self {
        Self {
            glyph_path: false,
            uncolored: false,
            transform: Matrix::IDENTITY,
            base: Matrix::IDENTITY,
            fill: [0.; 3],
            stroke: [0.; 3],
            fill_space: CurrentSpace::Device(Space::Gray),
            stroke_space: CurrentSpace::Device(Space::Gray),
            fill_pattern: None,
            stroke_pattern: None,
            width: 1.,
            cap: 0,
            join: 0,
            miter: 10.,
            dash: DashPattern::default(),
            blend_mode: BlendMode::Normal,
            phase: 0.,
            text: TextStyle::default(),
            clip: None,
            clip_id: None,
            mask: None,
            fill_alpha: 1.,
            stroke_alpha: 1.,
            exact: State::default(),
        }
    }
}

impl Graphics {
    fn text_stroke(&self) -> TextStroke {
        TextStroke {
            ctm: self.transform,
            width: self.width,
            cap: self.cap,
            join: self.join,
            miter: self.miter,
            dash: self.dash.clone(),
            phase: self.phase,
        }
    }
}

struct TextObject {
    clip_glyphs: crate::buffers::ManagedVec<usize>,
    matrix: Matrix,
    line: Matrix,
    exact_matrix: [Id; 6],
    exact_line: [Id; 6],
}

impl TextObject {
    fn shift(&mut self, [x, y]: [f64; 2], exact: [Id; 2], trace: &mut Trace) -> Result<()> {
        self.line = self.line.compose(Matrix::translate(x, y))?;
        self.matrix = self.line;
        self.exact_line = trace.translate(self.exact_line, exact);
        self.exact_matrix = self.exact_line;
        Ok(())
    }
}

struct PathBuilder {
    pieces: Vec<PathSegment>,
    current: Option<[f64; 2]>,
    first: Option<[f64; 2]>,
    clip: Option<FillRule>,
    /// 依路徑段順序保存控制點來源。未追蹤時保持空白。
    exact: Vec<Id>,
    exact_current: [Id; 2],
    exact_first: [Id; 2],
}

impl Default for PathBuilder {
    fn default() -> Self {
        Self {
            pieces: Vec::new(),
            current: None,
            first: None,
            clip: None,
            exact: Vec::new(),
            exact_current: [Id::MISSING; 2],
            exact_first: [Id::MISSING; 2],
        }
    }
}

impl PathBuilder {
    /// 與 [`Self::add`] 成對呼叫。空白控制點代表閉合路徑。
    fn trace(&mut self, piece: PathSegment, points: &[[Id; 2]]) -> Result<()> {
        for &id in points.as_flattened() {
            push(&mut self.exact, id)?;
        }
        self.exact_current = points.last().copied().unwrap_or(self.exact_first);
        if matches!(piece, PathSegment::Move(_)) {
            self.exact_first = self.exact_current;
        }
        self.add(piece)
    }

    fn add(&mut self, piece: PathSegment) -> Result<()> {
        match piece {
            PathSegment::Move(point) => {
                self.current = Some(point);
                self.first = Some(point);
            }
            PathSegment::Line(point) | PathSegment::Cubic([_, _, point]) => {
                self.current.ok_or(Error::Malformed)?;
                self.current = Some(point);
            }
            PathSegment::Close => {
                self.current = Some(self.first.ok_or(Error::Malformed)?);
            }
        }
        push(&mut self.pieces, piece)
    }

    fn rectangle(
        &mut self,
        matrix: Matrix,
        [x, y, w, h]: [f64; 4],
        exact: Option<[[Id; 2]; 4]>,
    ) -> Result<()> {
        let points = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
        let exact = exact.as_ref().map_or(&[][..], |exact| exact);
        let mut exact = exact.chunks(1);
        self.trace(
            PathSegment::Move(matrix.point(points[0])?),
            exact.next().unwrap_or_default(),
        )?;
        for point in &points[1..] {
            self.trace(
                PathSegment::Line(matrix.point(*point)?),
                exact.next().unwrap_or_default(),
            )?;
        }
        self.trace(PathSegment::Close, &[])
    }

    #[expect(clippy::float_cmp, reason = "只接受精確對齊的矩形裁切")]
    fn clipping_rect(&self) -> Result<[f64; 4]> {
        let [
            PathSegment::Move(a),
            PathSegment::Line(b),
            PathSegment::Line(c),
            PathSegment::Line(d),
            rest @ ..,
        ] = self.pieces.as_slice()
        else {
            return Err(Error::Unsupported);
        };
        if !matches!(rest, [] | [PathSegment::Close])
            || !((a[0] == b[0] && b[1] == c[1] && c[0] == d[0] && d[1] == a[1])
                || (a[1] == b[1] && b[0] == c[0] && c[1] == d[1] && d[0] == a[0]))
        {
            return Err(Error::Unsupported);
        }
        Ok([
            a[0].min(c[0]),
            a[1].min(c[1]),
            a[0].max(c[0]),
            a[1].max(c[1]),
        ])
    }
}

fn intersect(clip: Option<[f64; 4]>, rect: [f64; 4]) -> [f64; 4] {
    match clip {
        Some(a) => [
            a[0].max(rect[0]),
            a[1].max(rect[1]),
            a[2].min(rect[2]),
            a[3].min(rect[3]),
        ],
        None => rect,
    }
}

/// 圖形狀態與標記內容各自的巢狀上限。漏寫結束運算子的頁面會持續累積。
const MAX_NESTING: usize = 1 << 16;

/// 尚未結束的標記內容。
enum Marked {
    Plain,
    /// 自此事件起的文字改用 `ActualText`。
    Text(usize, String),
    /// 不顯示的圖層。內容仍須解譯，因為座標與裁切會影響後面的內容。
    Hidden {
        /// 起點的 [`Event::Hidden`]。
        index: usize,
        mark: annotation::Mark,
        tally: pattern::Tally,
    },
}

struct Frame {
    graphics: Graphics,
    saved: ManagedVec<Graphics>,
    text: Option<TextObject>,
    path: PathBuilder,
    marked: ManagedVec<Marked>,
    /// 尚未結束的隱藏圖層數。
    hidden: usize,
    /// 尚未結束的 `BX` 數。其間的未知運算子可略過。
    lenient: usize,
}

pub(crate) struct Interpreter<'r, 'pdf> {
    resolver: &'r mut Resolver<'pdf>,
    cancel: &'pdf AtomicBool,
    limits: Limits,
    page: u32,
    events: Vec<Event>,
    clips: Vec<ClipNode>,
    masks: Vec<SoftMask>,
    painting: Painting,
    missing: Vec<String>,
    installable: bool,
    substitutions: Vec<FontSubstitution>,
    drawn: Vec<Annotation>,
    warnings: Vec<Warning>,
    /// 尚未結束的隱藏圖層數。其中的瑕疵不必警告。
    muted: usize,
    /// 替代無法使用的字型。
    fallback: Option<Rc<Font>>,
    /// 產生表單外觀所用的字型。
    faces: widget::FaceCache,
    /// 正在執行產生的外觀。缺少字形時只警告，不影響整頁。
    generating: bool,
    links: Vec<Link>,
    fonts: HashMap<ObjectRef, Rc<Font>>,
    images: HashMap<crate::image::CacheKey, Rc<crate::image::ImageAsset>>,
    image_pixels: usize,
    font_bytes: usize,
    active_forms: Vec<ObjectRef>,
    invocations: u32,
    /// 依串流執行次序與資源名稱沿用已解析的色彩空間。
    spaces: HashMap<(u32, Vec<u8>), Rc<ColorSpace>>,
    /// 色彩換算累計的步數。
    tint_work: usize,
    ops: u32,
    scalar_count: usize,
    /// 只取文字時的字身。繪製頁面時為 `None`。
    pub(crate) cells: Option<ManagedVec<Cell>>,
    pub(crate) current: Option<(ObjectRef, usize)>,
    pub(crate) trace: Trace,
}

/// 一頁色彩換算的步數上限。主要限制反覆執行的分色函式。
const MAX_TINT_WORK: usize = 1 << 28;

fn pay(total: &mut usize, work: usize) -> Result<()> {
    *total = total.saturating_add(work);
    if *total > MAX_TINT_WORK {
        return Err(Error::Limit);
    }
    Ok(())
}

type Spans = [(usize, ObjectRef)];

#[derive(Clone, Copy)]
enum StreamKind {
    Content,
    CharProc,
}

impl Scene {
    /// 沒有內容的頁面。
    pub(crate) fn blank(geometry: Geometry, warnings: Vec<Warning>) -> Self {
        Self {
            geometry,
            events: Vec::new(),
            clips: Vec::new(),
            masks: Vec::new(),
            missing: Vec::new(),
            installable: false,
            substitutions: Vec::new(),
            annotations: Vec::new(),
            warnings,
            links: Vec::new(),
        }
    }
}

impl<'r, 'pdf> Interpreter<'r, 'pdf> {
    pub(crate) fn new(resolver: &'r mut Resolver<'pdf>, limits: Limits, page: u32) -> Self {
        let cancel = resolver.cancel_flag();
        let trace = Trace::off(&resolver.pool());
        Self {
            resolver,
            cancel,
            limits,
            page,
            events: Vec::new(),
            clips: Vec::new(),
            masks: Vec::new(),
            painting: Painting::default(),
            missing: Vec::new(),
            installable: false,
            substitutions: Vec::new(),
            drawn: Vec::new(),
            warnings: Vec::new(),
            muted: 0,
            fallback: None,
            faces: widget::FaceCache::default(),
            generating: false,
            links: Vec::new(),
            fonts: HashMap::new(),
            images: HashMap::new(),
            image_pixels: 0,
            font_bytes: 0,
            active_forms: Vec::new(),
            invocations: 0,
            spaces: HashMap::new(),
            tint_work: 0,
            ops: 0,
            scalar_count: 0,
            cells: None,
            current: None,
            trace,
        }
    }

    pub(crate) fn take_feature(&self) -> Option<String> {
        self.resolver.take_feature()
    }

    fn note_substitution(&mut self, font: &Font) -> Result<()> {
        let Absence::Substituted {
            installed,
            synthetic_bold,
            synthetic_italic,
        } = font.absence()
        else {
            return Ok(());
        };
        let requested = font_name(font);
        let used = FontSubstitution {
            requested,
            installed: installed.clone(),
            synthetic_bold: *synthetic_bold,
            synthetic_italic: *synthetic_italic,
        };
        if self.substitutions.contains(&used) {
            return Ok(());
        }
        if self.substitutions.len() >= MAX_SUBSTITUTIONS {
            return Err(Error::Limit);
        }
        push(&mut self.substitutions, used)
    }

    fn note_missing(&mut self, font: &Rc<Font>) -> Result<()> {
        // 替代用的字型不是檔案要求的字型，不能只因它未安裝就拒絕整頁。
        let requested = !self.generating
            && !self
                .fallback
                .as_ref()
                .is_some_and(|fallback| Rc::ptr_eq(fallback, font));
        self.installable |= requested && *font.absence() == Absence::Missing(true);
        if self.missing.len() < MAX_MISSING {
            let text = missing(font);
            if !self.missing.contains(&text) {
                push(&mut self.missing, text)?;
            }
        }
        Ok(())
    }

    /// 依序執行頁面內容與 `page` 的註解。
    pub(crate) fn read(
        &mut self,
        page: ObjectRef,
        data: &[u8],
        spans: &Spans,
        resources: &Dict,
        geometry: Geometry,
    ) -> Result<Scene> {
        let graphics = Graphics {
            clip: Some(geometry.visible),
            exact: State {
                clip: self.trace.view(),
                ..State::default()
            },
            ..Graphics::default()
        };
        // 各運算子的錯誤已就地處理，這裡只剩無法繼續解讀的情況。
        if let Err(code) = self.stream(data, spans, resources, graphics, 0, StreamKind::Content) {
            self.excuse(code, WarningCause::PartialPage, "內容中斷")?;
        }
        if let Err(code) = self.annotations(page, resources, geometry) {
            self.excuse(code, WarningCause::PartialPage, "註解")?;
        }
        let warnings = std::mem::take(&mut self.warnings);
        Ok(Scene {
            geometry,
            events: std::mem::take(&mut self.events),
            clips: std::mem::take(&mut self.clips),
            masks: std::mem::take(&mut self.masks),
            missing: std::mem::take(&mut self.missing),
            installable: self.installable,
            substitutions: std::mem::take(&mut self.substitutions),
            annotations: std::mem::take(&mut self.drawn),
            warnings: warnings.into_iter().map(Warning::settle).collect(),
            links: std::mem::take(&mut self.links),
        })
    }

    #[expect(clippy::too_many_lines, reason = "依序讀取運算元並執行運算子")]
    fn stream(
        &mut self,
        data: &[u8],
        spans: &Spans,
        resources: &Dict,
        graphics: Graphics,
        invocation: u32,
        kind: StreamKind,
    ) -> Result<()> {
        let mut meter = Meter::new(self.cancel, 64).retaining(&self.resolver.pool());
        let mut parser = Parser::new(data, 0, &mut meter).lenient();
        let pool = self.resolver.pool();
        let mut frame = Frame {
            graphics,
            saved: ManagedVec::new(&pool),
            text: None,
            path: PathBuilder::default(),
            marked: ManagedVec::new(&pool),
            hidden: 0,
            lenient: 0,
        };
        let mut args = Vec::new();
        let mut last_operand = None;
        let mut expect_metrics = matches!(kind, StreamKind::CharProc);
        loop {
            parser.skip()?;
            let Some(byte) = parser.peek() else {
                break;
            };
            let position = parser.pos;
            let &(start, object) = spans
                .get(
                    spans
                        .partition_point(|&(start, _)| start <= position)
                        .saturating_sub(1),
                )
                .ok_or(Error::Malformed)?;
            self.current = Some((object, position - start));
            if matches!(
                byte,
                b'/' | b'(' | b'<' | b'[' | b'+' | b'-' | b'.' | b'0'..=b'9'
            ) {
                match parser.value() {
                    Ok(value) => operand(&mut args, value)?,
                    Err(code) => {
                        self.excuse(code, WarningCause::SkippedContent, "無效的運算元")?;
                        if parser.pos == position {
                            parser.advance(1)?;
                        }
                    }
                }
                last_operand = Some((object, position - start));
                continue;
            }
            let op = match parser.word() {
                Err(Error::Malformed) => {
                    // 單獨的括號不屬於任何運算元。
                    parser.advance(1)?;
                    continue;
                }
                op => op?,
            };
            if matches!(op, b"true" | b"false" | b"null") {
                operand(
                    &mut args,
                    match op {
                        b"true" => Value::True,
                        b"false" => Value::False,
                        _ => Value::Null,
                    },
                )?;
                continue;
            }
            self.ops = self.ops.checked_add(1).ok_or(Error::Limit)?;
            if usize::try_from(self.ops).map_err(|_| Error::Limit)?
                > self.limits.ops_per_page.min(2_000_000)
            {
                return Err(self.resolver.exceed("這一頁的繪圖指令超過 2,000,000 個"));
            }
            if self.ops % 1024 == 0 {
                cancelled(self.cancel)?;
            }
            let (source_object, source_offset) = if matches!(op, b"Tj" | b"TJ" | b"'" | b"\"") {
                last_operand.unwrap_or((object, position - start))
            } else {
                (object, position - start)
            };
            let source = Source {
                page: self.page,
                object: source_object.number,
                generation: source_object.generation,
                invocation,
                op: self.ops,
                offset: u32::try_from(source_offset).map_err(|_| Error::Limit)?,
            };
            let metrics = std::mem::take(&mut expect_metrics)
                .then(|| uncolored(op, &args).ok())
                .flatten();
            if let Some(uncolored) = metrics {
                frame.graphics.uncolored = uncolored;
            } else if op == b"BI" {
                self.inline_image(&mut parser, data, resources, &frame.graphics, source)?;
            } else {
                let before = self.checkpoint(&frame);
                if let Err(code) = self.apply(op, &args, resources, &mut frame, source) {
                    let failed = (op, args.as_slice());
                    self.recover(code, failed, resources, &mut frame, source, &before)?;
                }
            }
            args.clear();
            last_operand = None;
        }
        if frame.text.is_some() || !frame.marked.is_empty() {
            let (object, offset) = self.current.ok_or(Error::Malformed)?;
            let source = Source {
                page: self.page,
                object: object.number,
                generation: object.generation,
                invocation,
                op: self.ops,
                offset: u32::try_from(offset).map_err(|_| Error::Limit)?,
            };
            self.close(resources, &mut frame, source)?;
        }
        cancelled(self.cancel)
    }

    fn event(&mut self, event: Event, state: State, data: &[Id]) -> Result<()> {
        if self.events.len() + self.clips.len() >= 500_000 {
            return Err(self.resolver.exceed("這一頁的圖形與文字超過 500,000 個"));
        }
        self.tally(&event);
        self.trace.record(state, data);
        push(&mut self.events, event)
    }

    fn apply(
        &mut self,
        op: &[u8],
        args: &[Value],
        resources: &Dict,
        frame: &mut Frame,
        source: Source,
    ) -> Result<()> {
        match op {
            b"q" => {
                empty(args)?;
                if frame.saved.len() >= MAX_NESTING {
                    return Err(self.resolver.exceed("這一頁的圖形狀態超過 65,536 層"));
                }
                frame.saved.push(frame.graphics.clone())
            }
            b"Q" => {
                empty(args)?;
                frame.graphics = frame.saved.pop().ok_or(Error::Malformed)?;
                Ok(())
            }
            b"cm" => {
                let g = &mut frame.graphics;
                g.transform = g.transform.compose(Matrix(numbers(args)?))?;
                let local = self.trace.values(args);
                g.exact.ctm = self.trace.compose(g.exact.ctm, local);
                Ok(())
            }
            b"sh" => self.paint_shading(only(args)?.name()?, resources, &frame.graphics),
            // 外部物件不改變後續的狀態，隱藏時整個略過。
            b"Do" if frame.hidden > 0 => only(args)?.name().map(drop),
            b"Do" => self.xobject(resources, only(args)?.name()?, &frame.graphics, source),
            b"gs" => self.ext_state(resources, only(args)?.name()?, &mut frame.graphics),
            b"g" | b"G" | b"rg" | b"RG" | b"k" | b"K" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn"
            | b"SCN" => self.color(op, args, resources, &mut frame.graphics, source.invocation),
            b"w" | b"J" | b"j" | b"M" | b"d" => graphics_parameter(
                op,
                args,
                &mut frame.graphics,
                self.resolver,
                &mut self.trace,
            ),
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" => {
                path_operator(op, args, frame, &mut self.trace)
            }
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                self.paint(op, args, frame, source)
            }
            b"BT" | b"ET" | b"Tf" | b"Tm" | b"Td" | b"TD" | b"T*" | b"Tc" | b"Tw" | b"Tz"
            | b"TL" | b"Ts" | b"Tr" | b"Tj" | b"TJ" | b"'" | b"\"" => {
                self.text(op, args, resources, frame, source)
            }
            b"BMC" | b"BDC" | b"EMC" | b"MP" | b"DP" => self.marked(op, args, resources, frame),
            // 平坦度與描繪意圖只影響裝置的取捨，不改變內容。
            b"i" => only(args)?.number().map(drop),
            b"ri" => only(args)?.name().map(drop),
            b"BX" => {
                empty(args)?;
                frame.lenient += 1;
                Ok(())
            }
            b"EX" => {
                empty(args)?;
                frame.lenient = frame.lenient.checked_sub(1).ok_or(Error::Malformed)?;
                Ok(())
            }
            _ if frame.lenient > 0 => Ok(()),
            _ => Err(self.resolver.unsupported_name("運算子", op)),
        }
    }

    fn save_clip(&mut self, parent: Option<usize>, shape: ClipShape, data: &[Id]) -> Result<usize> {
        if self.events.len() + self.clips.len() >= 500_000 {
            return Err(self.resolver.exceed("這一頁的圖形與文字超過 500,000 個"));
        }
        let id = self.clips.len();
        push(&mut self.clips, ClipNode { parent, shape })?;
        self.trace.record_clip(data);
        Ok(id)
    }

    /// 目前的裁切是否已包含 `clip`。漏寫 `Q` 的頁面會反覆套用同樣的幾個裁切，
    /// 重複記錄會使裁切鏈越來越長。
    fn is_clipped_by(&self, current: Option<usize>, clip: &ClipPath) -> bool {
        /// 往回比對的層數，與點陣化可疊加的層數相同。
        const DEPTH: usize = 16;
        let nodes = std::iter::successors(current.and_then(|id| self.clips.get(id)), |node| {
            self.clips.get(node.parent?)
        });
        nodes
            .take(DEPTH)
            .any(|node| matches!(&node.shape, ClipShape::Path(path) if path == clip))
    }

    fn path_clip(&mut self, g: &mut Graphics, path: &PathBuilder, rule: FillRule) -> Result<()> {
        if let Ok(rect) = path.clipping_rect() {
            g.clip = Some(intersect(g.clip, rect));
            g.exact.clip = self.trace.clip(g.exact.clip, &path.exact);
        } else {
            let mut segments = crate::buffers::ManagedVec::new(&self.resolver.pool());
            segments.extend_from_slice(&path.pieces)?;
            let clip = ClipPath {
                fill_rule: rule,
                segments,
            };
            if !self.is_clipped_by(g.clip_id, &clip) {
                let shape = ClipShape::Path(clip);
                g.clip_id = Some(self.save_clip(g.clip_id, shape, &path.exact)?);
            }
        }
        Ok(())
    }

    fn paint(
        &mut self,
        op: &[u8],
        args: &[Value],
        frame: &mut Frame,
        source: Source,
    ) -> Result<()> {
        empty(args)?;
        let mut path = std::mem::take(&mut frame.path);
        let g = &mut frame.graphics;
        if matches!(op, b"s" | b"b" | b"b*") {
            path.trace(PathSegment::Close, &[])?;
        }
        let visible = op != b"n" && !path.pieces.is_empty();
        let old = visible.then(|| g.clone());
        if let Some(rule) = path.clip {
            self.path_clip(g, &path, rule)?;
        }
        // 繪製使用裁切生效前的狀態。
        if let Some(g) = old {
            let mark = self.mark();
            let stroke =
                matches!(op, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*").then_some(g.stroke);
            let fill = (!matches!(op, b"S" | b"s")).then_some((
                g.fill,
                if op.ends_with(b"*") {
                    FillRule::EvenOdd
                } else {
                    FillRule::NonZero
                },
            ));
            let clip_id = self.masked_clip(&g)?;
            let patterned = (fill.is_some() && g.fill_pattern.is_some())
                || (stroke.is_some() && g.stroke_pattern.is_some());
            let event = Path {
                source,
                stroke_ctm: g.transform,
                blend_mode: g.blend_mode,
                glyph_path: g.glyph_path,
                segments: path.pieces,
                stroke,
                fill,
                line_width: g.width,
                line_cap: g.cap,
                line_join: g.join,
                miter_limit: g.miter,
                dash: g.dash.clone(),
                dash_phase: g.phase,
                clip: g.clip,
                clip_id,
                fill_alpha: g.fill_alpha,
                stroke_alpha: g.stroke_alpha,
            };
            if patterned {
                let tally = self.painting.tally;
                if let Err(code) = self.patterned_path(event, &g) {
                    // 本次的裁切已生效，只移除沒有畫完的圖樣。
                    if recoverable(code) {
                        self.rollback(&mark);
                        self.painting.tally = tally;
                    }
                    self.excuse(code, WarningCause::SkippedContent, "圖樣")?;
                }
            } else {
                self.event(Event::Path(event), g.exact, &path.exact)?;
            }
        }
        Ok(())
    }

    fn xobject(
        &mut self,
        resources: &Dict,
        name: &[u8],
        graphics: &Graphics,
        source: Source,
    ) -> Result<()> {
        let id = resource(self.resolver, resources, b"XObject", name, |_, v| {
            v.reference()
        })?;
        let object = self.resolver.dereference(id)?;
        let dict = object.value.dict()?;
        if !self.is_shown(dict)? {
            return Ok(());
        }
        let subtype = name_field(self.resolver, dict, b"Subtype")?.ok_or(Error::Malformed)?;
        if subtype == b"Image" {
            if self.cells.is_some() {
                return self.outline_image(dict, graphics, source);
            }
            return self.place_image(resources, &object, graphics, source);
        }
        if subtype != b"Form" {
            return Err(self.resolver.unsupported_name("外部物件", &subtype));
        }
        self.form(&object, resources, graphics.clone())
    }

    /// 套用表單的矩陣與範圍，再執行內容。
    fn form(
        &mut self,
        object: &Object<'pdf>,
        resources: &Dict,
        mut graphics: Graphics,
    ) -> Result<()> {
        let dict = object.value.dict()?;
        if let Some(value) = field(dict, b"Matrix") {
            let direct = self.resolver.settled(value)?;
            let value = direct.as_deref().unwrap_or(value);
            let local = recover::usable(value.array().and_then(numbers).map(Matrix))?;
            graphics.transform = graphics.transform.compose(local)?;
            let local = self.trace.values(value.array().unwrap_or_default());
            graphics.exact.ctm = self.trace.compose(graphics.exact.ctm, local);
        }
        if let Some(bbox) = self.form_box(dict)? {
            let [l, b, r, t] = numbers(&bbox)?;
            let corners = self.trace.values(&bbox);
            let exact = self.trace.corners(graphics.exact.ctm, corners);
            let mut rectangle = PathBuilder::default();
            rectangle.rectangle(graphics.transform, [l, b, r - l, t - b], exact)?;
            self.path_clip(&mut graphics, &rectangle, FillRule::NonZero)?;
        }
        graphics.base = graphics.transform;
        match dict.get(b"Group".as_slice()) {
            Some(group) => self.group(group, object, resources, graphics),
            None => self.nested_stream(object, Some(resources), graphics, StreamKind::Content),
        }
    }

    /// 執行表單、圖樣或字形的內容串流。沒有自己的資源時使用 `fallback`。
    fn nested_stream(
        &mut self,
        object: &Object<'pdf>,
        fallback: Option<&Dict>,
        graphics: Graphics,
        kind: StreamKind,
    ) -> Result<()> {
        let id = object.id;
        if self.active_forms.contains(&id) {
            return Err(Error::Malformed);
        }
        if self.active_forms.len() >= self.limits.form_depth.min(32) {
            return Err(self.resolver.exceed("圖形互相引用超過 32 層"));
        }
        let empty = Dict::new();
        let value = object.value.dict()?.get(b"Resources".as_slice());
        let direct = value
            .map(|v| self.resolver.direct_value(v))
            .transpose()?
            .flatten();
        let local = direct
            .as_deref()
            .or(value)
            .map(Value::dict)
            .transpose()?
            .or(fallback)
            .unwrap_or(&empty);
        self.resolver.take_partial();
        let data = self.resolver.decode(object)?;
        self.note_partial(WarningCause::PartialContent)?;
        self.invocations = self.invocations.checked_add(1).ok_or(Error::Limit)?;
        push(&mut self.active_forms, id)?;
        let done = self.stream(&data, &[(0, id)], local, graphics, self.invocations, kind);
        self.active_forms.pop();
        done
    }

    fn place_image(
        &mut self,
        resources: &Dict,
        object: &crate::syntax::resolver::Object<'pdf>,
        graphics: &Graphics,
        source: Source,
    ) -> Result<()> {
        use crate::image::{MAX_PAGE_PIXELS, Masking};
        let remaining = MAX_PAGE_PIXELS
            .checked_sub(self.image_pixels)
            .ok_or(Error::Limit)?;
        let key = crate::image::CacheKey::for_placement(
            self.resolver,
            object,
            source.invocation,
            graphics.fill,
        );
        let key = match key {
            Ok(key) => key,
            Err(code) => return self.blank_image(code, graphics, source),
        };
        let asset = if let Some(asset) = self.images.get(&key) {
            Rc::clone(asset)
        } else {
            self.resolver.take_partial();
            let loaded =
                crate::image::load(self.resolver, object, resources, graphics.fill, remaining);
            let asset = match loaded {
                Ok((asset, masking)) => {
                    let feature = match masking {
                        Masking::Complete => None,
                        Masking::Missing => Some("無法解讀的圖片遮罩"),
                        Masking::Preblended => Some("圖片遮罩的 Matte"),
                    };
                    if let Some(feature) = feature {
                        self.lose(WarningCause::ApproximatedContent, Some(feature.to_owned()))?;
                    }
                    Rc::new(asset)
                }
                Err(code) => return self.blank_image(code, graphics, source),
            };
            self.note_partial(WarningCause::PartialImage)?;
            self.images.try_reserve(1).map_err(|_| Error::Limit)?;
            self.images.insert(key, Rc::clone(&asset));
            asset
        };
        let interpolate = crate::image::interpolate(self.resolver, object.value.dict()?)?;
        self.commit_image(asset, graphics, source, interpolate)
    }

    fn inline_image(
        &mut self,
        parser: &mut Parser<'_, '_, '_>,
        stream: &[u8],
        resources: &Dict,
        graphics: &Graphics,
        source: Source,
    ) -> Result<()> {
        let start = parser.pos;
        self.resolver.take_partial();
        let drawn = self.read_inline_image(parser, stream, resources, graphics, source);
        let Err(code) = drawn else {
            return self.note_partial(WarningCause::PartialImage);
        };
        self.blank_image(code, graphics, source)?;
        Self::skip_inline_image(parser, stream, start)
    }

    fn read_inline_image(
        &mut self,
        parser: &mut Parser<'_, '_, '_>,
        stream: &[u8],
        resources: &Dict,
        graphics: &Graphics,
        source: Source,
    ) -> Result<()> {
        let dict = inline_dictionary(parser)?;
        if !parser.peek().is_some_and(crate::syntax::is_pdf_whitespace) {
            return Err(Error::Malformed);
        }
        if stream
            .get(parser.pos..)
            .is_some_and(|bytes| bytes.starts_with(b"\r\n"))
        {
            parser.advance(2)?;
        } else {
            parser.advance(1)?;
        }
        let remaining = crate::image::MAX_PAGE_PIXELS
            .checked_sub(self.image_pixels)
            .ok_or(Error::Limit)?;
        let bytes = stream.get(parser.pos..).ok_or(Error::Malformed)?;
        let (asset, consumed) = crate::image::load_inline(
            self.resolver,
            &dict,
            resources,
            bytes,
            graphics.fill,
            remaining,
        )?;
        parser.advance(consumed)?;
        let end = parser.pos;
        if !parser.peek().is_some_and(crate::syntax::is_pdf_whitespace)
            || !matches!(parser.word(), Ok(b"EI"))
        {
            // 圖片已完整取得，只是資料之後還有多餘的內容。
            Self::skip_inline_image(parser, stream, end)?;
        }
        let interpolate = crate::image::interpolate(self.resolver, &dict)?;
        self.commit_image(Rc::new(asset), graphics, source, interpolate)
    }

    fn commit_image(
        &mut self,
        asset: Rc<crate::image::ImageAsset>,
        graphics: &Graphics,
        source: Source,
        interpolate: crate::image::Interpolation,
    ) -> Result<()> {
        use crate::image::Placement;
        let remaining = crate::image::MAX_PAGE_PIXELS
            .checked_sub(self.image_pixels)
            .ok_or(Error::Limit)?;
        let count = asset
            .width
            .checked_mul(asset.height)
            .and_then(|area| area.checked_add(asset.mask_pixels))
            .filter(|&area| area <= remaining)
            .ok_or(Error::Limit)?;
        if asset.stencil && graphics.fill_pattern.is_some() {
            return Err(self.resolver.unsupported("以圖樣填色的圖片遮罩"));
        }
        let clip_id = self.masked_clip(graphics)?;
        let transform = graphics.transform;
        let corners = [
            transform.point([0., 1.])?,
            transform.point([1., 1.])?,
            transform.point([1., 0.])?,
            transform.point([0., 0.])?,
        ];
        cancelled(self.cancel)?;
        let event = Event::Image(Placement {
            source,
            asset,
            transform,
            corners,
            clip: graphics.clip,
            clip_id,
            alpha: graphics.fill_alpha,
            interpolate,
            blend_mode: graphics.blend_mode,
        });
        self.event(event, graphics.exact, &[])?;
        self.image_pixels += count;
        Ok(())
    }

    fn ext_state(&mut self, resources: &Dict, name: &[u8], graphics: &mut Graphics) -> Result<()> {
        let trace = &mut self.trace;
        // 遮罩內容的解譯需要整個直譯器，先取出字典。
        let mut mask = None;
        let mut ignored = None;
        resource(
            self.resolver,
            resources,
            b"ExtGState",
            name,
            |resolver, value| {
                with_value(resolver, value, |resolver, value| {
                    for (key, val) in value.dict()? {
                        let applied = (|| {
                            let direct = match key.as_slice() {
                                b"ca" | b"CA" | b"LW" | b"LC" | b"LJ" | b"ML" | b"D" => {
                                    resolver.settled(val)?
                                }
                                _ => None,
                            };
                            let val = direct.as_deref().unwrap_or(val);
                            match key.as_slice() {
                                b"ca" => graphics.fill_alpha = opacity(val.number()?)?,
                                b"CA" => graphics.stroke_alpha = opacity(val.number()?)?,
                                b"BM" => {
                                    graphics.blend_mode =
                                        with_value(resolver, val, |resolver, value| {
                                            blend_mode(resolver, value)
                                        })?;
                                }
                                b"SMask" => {
                                    mask = Some(with_value(resolver, val, |resolver, value| {
                                        if matches!(value.name(), Ok(b"None")) {
                                            Ok(None)
                                        } else {
                                            MaskRequest::parse(resolver, value.dict()?).map(Some)
                                        }
                                    })?);
                                }
                                // 疊印、半色調與裝置校正不影響螢幕輸出的意義，Name 只是識別名稱。
                                b"Type" | b"Name" | b"SA" | b"AIS" | b"TK" | b"OP" | b"op"
                                | b"OPM" | b"SM" | b"FL" | b"RI" | b"HT" | b"BG" | b"BG2"
                                | b"UCR" | b"UCR2" => {}
                                b"TR" | b"TR2"
                                    if matches!(val.name(), Ok(b"Identity" | b"Default")) => {}
                                b"TR" | b"TR2" => ignored = Some("轉換函式 TR".to_owned()),
                                b"LW" => {
                                    graphics.width = nonnegative(val.number()?)?;
                                    graphics.exact.width = trace.value(val);
                                }
                                b"LC" => graphics.cap = enum_int(val, 2)?,
                                b"LJ" => graphics.join = enum_int(val, 2)?,
                                b"ML" => {
                                    graphics.miter = nonnegative(val.number()?)?;
                                    graphics.exact.miter = trace.value(val);
                                }
                                b"D" => set_dash(val.array()?, graphics, &resolver.pool(), trace)?,
                                key => {
                                    ignored = Some(format!("圖形狀態參數 {}", printable(key)));
                                }
                            }
                            Ok(())
                        })();
                        // 其他參數仍須生效。
                        match applied {
                            Err(code) if recoverable(code) => {
                                ignored = resolver
                                    .take_feature()
                                    .or_else(|| Some(format!("圖形狀態參數 {}", printable(key))));
                            }
                            applied => applied?,
                        }
                    }
                    Ok(())
                })
            },
        )?;
        match mask {
            Some(Some(request)) => {
                let start = self.mark();
                let before = self.painting.tally;
                match self.soft_mask(request, graphics) {
                    Err(code) if recoverable(code) => {
                        self.rollback(&start);
                        self.painting.tally = before;
                        graphics.mask = None;
                        ignored = self.resolver.take_feature().or(Some("軟遮罩".to_owned()));
                    }
                    mask => graphics.mask = Some(mask?),
                }
            }
            Some(None) => graphics.mask = None,
            None => {}
        }
        if ignored.is_some() {
            self.lose(WarningCause::ApproximatedContent, ignored)?;
        }
        Ok(())
    }
}

/// 混合模式名稱，或依序取第一個支援項目的陣列。
fn blend_mode(resolver: &Resolver<'_>, value: &Value) -> Result<BlendMode> {
    let names = match value {
        Value::Array(names) => names.as_slice(),
        name => std::slice::from_ref(name),
    };
    let mut first = None;
    for name in names {
        let name = name.name()?;
        let mode = match name {
            b"Normal" | b"Compatible" => BlendMode::Normal,
            b"Multiply" => BlendMode::Multiply,
            b"Screen" => BlendMode::Screen,
            b"Overlay" => BlendMode::Overlay,
            b"Darken" => BlendMode::Darken,
            b"Lighten" => BlendMode::Lighten,
            b"ColorDodge" => BlendMode::ColorDodge,
            b"ColorBurn" => BlendMode::ColorBurn,
            b"HardLight" => BlendMode::HardLight,
            b"SoftLight" => BlendMode::SoftLight,
            b"Difference" => BlendMode::Difference,
            b"Exclusion" => BlendMode::Exclusion,
            b"Hue" => BlendMode::Hue,
            b"Saturation" => BlendMode::Saturation,
            b"Color" => BlendMode::Color,
            b"Luminosity" => BlendMode::Luminosity,
            _ => {
                first = first.or(Some(name));
                continue;
            }
        };
        return Ok(mode);
    }
    Err(resolver.unsupported_name("混合模式", first.ok_or(Error::Malformed)?))
}

/// 字形的度量運算子。`d1` 表示顏色由外部決定。
fn uncolored(op: &[u8], args: &[Value]) -> Result<bool> {
    match op {
        b"d0" => numbers::<2>(args).map(|_| false),
        b"d1" => numbers::<6>(args).map(|_| true),
        _ => Err(Error::Malformed),
    }
}

fn opacity(value: f64) -> Result<f64> {
    if (0. ..=1.).contains(&value) {
        Ok(value)
    } else {
        Err(Error::Malformed)
    }
}

fn inline_dictionary(parser: &mut Parser<'_, '_, '_>) -> Result<Dict> {
    let mut dictionary = Dict::new();
    loop {
        parser.skip()?;
        if parser.peek() != Some(b'/') {
            return if parser.word()? == b"ID" {
                Ok(dictionary)
            } else {
                Err(Error::Malformed)
            };
        }
        let Value::Name(mut key) = parser.value()? else {
            return Err(Error::Malformed);
        };
        // 內嵌圖片只有十餘種項目，過多代表缺少 `ID`。
        if dictionary.len() >= 32 {
            return Err(Error::Malformed);
        }
        if let Some(full) = match key.as_slice() {
            b"BPC" => Some(b"BitsPerComponent".as_slice()),
            b"CS" => Some(b"ColorSpace".as_slice()),
            b"D" => Some(b"Decode".as_slice()),
            b"DP" => Some(b"DecodeParms".as_slice()),
            b"F" => Some(b"Filter".as_slice()),
            b"H" => Some(b"Height".as_slice()),
            b"IM" => Some(b"ImageMask".as_slice()),
            b"I" => Some(b"Interpolate".as_slice()),
            b"W" => Some(b"Width".as_slice()),
            _ => None,
        } {
            assign_name(&mut key, full)?;
        }
        let mut value = parser.value()?;
        if key == b"Filter" {
            if let Value::Array(items) = &mut value {
                for item in items {
                    expand_inline_filter(item)?;
                }
            } else {
                expand_inline_filter(&mut value)?;
            }
        }
        dictionary.try_reserve(1).map_err(|_| Error::Limit)?;
        if dictionary.insert(key, value).is_some() {
            return Err(Error::Malformed);
        }
    }
}

fn assign_name(target: &mut Vec<u8>, name: &[u8]) -> Result<()> {
    target.clear();
    target
        .try_reserve_exact(name.len())
        .map_err(|_| Error::Limit)?;
    target.extend_from_slice(name);
    Ok(())
}

fn expand_inline_filter(value: &mut Value) -> Result<()> {
    if let Value::Name(name) = value {
        if let Some(full) = match name.as_slice() {
            b"Fl" => Some(b"FlateDecode".as_slice()),
            b"LZW" => Some(b"LZWDecode".as_slice()),
            b"DCT" => Some(b"DCTDecode".as_slice()),
            _ => None,
        } {
            assign_name(name, full)?;
        }
    }
    Ok(())
}

fn resource<T>(
    resolver: &mut Resolver<'_>,
    resources: &Dict,
    group: &[u8],
    name: &[u8],
    apply: impl FnOnce(&mut Resolver<'_>, &Value) -> Result<T>,
) -> Result<T> {
    with_value(resolver, required(resources, group)?, |resolver, value| {
        apply(resolver, required(value.dict()?, name)?)
    })
}

/// 加入運算元。過多時只保留最後 64 個，由運算子判斷是否可用。
fn operand(args: &mut Vec<Value>, value: Value) -> Result<()> {
    if args.len() >= 64 {
        args.remove(0);
    }
    push(args, value)
}

fn empty(args: &[Value]) -> Result<()> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(Error::Malformed)
    }
}
fn only(args: &[Value]) -> Result<&Value> {
    if let [value] = args {
        Ok(value)
    } else {
        Err(Error::Malformed)
    }
}

fn numbers<const N: usize>(args: &[Value]) -> Result<[f64; N]> {
    if args.len() != N {
        return Err(Error::Malformed);
    }
    let mut output = [0.; N];
    for (output, value) in output.iter_mut().zip(args) {
        *output = value.number()?;
    }
    Ok(output)
}

fn nonnegative(value: f64) -> Result<f64> {
    if value >= 0. {
        Ok(value)
    } else {
        Err(Error::Malformed)
    }
}

fn enum_int(value: &Value, max: u8) -> Result<u8> {
    let n = u8::try_from(value.int()?).map_err(|_| Error::Malformed)?;
    if n <= max {
        Ok(n)
    } else {
        Err(Error::Malformed)
    }
}

fn set_dash(
    args: &[Value],
    graphics: &mut Graphics,
    pool: &Rc<BufferPool>,
    trace: &mut Trace,
) -> Result<()> {
    let [dash, phase] = args else {
        return Err(Error::Malformed);
    };
    let mut result = ManagedVec::new(pool);
    let numbers = dash.array()?;
    if numbers.len() > 256 {
        return Err(Error::Limit);
    }
    result.reserve_total(numbers.len())?;
    for n in numbers {
        result.push(nonnegative(n.number()?)?)?;
    }
    if !result.is_empty() && result.iter().all(|&n| n == 0.) {
        return Err(Error::Malformed);
    }
    graphics.phase = nonnegative(phase.number()?)?;
    graphics.exact.phase = trace.value(phase);
    graphics.exact.dash = trace.list(numbers);
    graphics.dash = DashPattern((!result.is_empty()).then(|| Rc::new(result)));
    Ok(())
}

fn graphics_parameter(
    op: &[u8],
    args: &[Value],
    graphics: &mut Graphics,
    resolver: &Resolver<'_>,
    trace: &mut Trace,
) -> Result<()> {
    match op {
        b"w" => {
            graphics.width = nonnegative(only(args)?.number()?)?;
            graphics.exact.width = trace.value(only(args)?);
        }
        b"J" => graphics.cap = enum_int(only(args)?, 2)?,
        b"j" => graphics.join = enum_int(only(args)?, 2)?,
        b"M" => {
            graphics.miter = nonnegative(only(args)?.number()?)?;
            graphics.exact.miter = trace.value(only(args)?);
        }
        b"d" => return set_dash(args, graphics, &resolver.pool(), trace),
        _ => return Err(Error::Unsupported),
    }
    Ok(())
}

impl Interpreter<'_, '_> {
    /// 顏色與色彩空間運算子。大寫為描邊，小寫為填色。
    fn color(
        &mut self,
        op: &[u8],
        args: &[Value],
        resources: &Dict,
        graphics: &mut Graphics,
        invocation: u32,
    ) -> Result<()> {
        if graphics.uncolored {
            return Ok(());
        }
        let stroke = op[0].is_ascii_uppercase();
        let (space, color) = match op {
            b"g" | b"G" => (Some(Space::Gray), [only(args)?.number()?; 3]),
            b"rg" | b"RG" => (Some(Space::Rgb), numbers(args)?),
            b"k" | b"K" => (Some(Space::Cmyk), cmyk(numbers(args)?)),
            b"cs" | b"CS" => {
                let space = self.color_space(only(args)?, resources, invocation)?;
                self.pay_tint(&space)?;
                let color = space.initial()?;
                if stroke {
                    graphics.stroke_space = CurrentSpace::Named(space);
                } else {
                    graphics.fill_space = CurrentSpace::Named(space);
                }
                (None, color)
            }
            _ if matches!(args.last(), Some(Value::Name(_))) => {
                let space = if stroke {
                    &graphics.stroke_space
                } else {
                    &graphics.fill_space
                };
                let CurrentSpace::Named(space) = space else {
                    return Err(Error::Malformed);
                };
                let ColorSpace::Pattern(base) = &**space else {
                    return Err(Error::Malformed);
                };
                let pattern = self.select_pattern(base.as_ref(), args, resources, graphics.base)?;
                if stroke {
                    graphics.stroke_pattern = Some(pattern);
                } else {
                    graphics.fill_pattern = Some(pattern);
                }
                return Ok(());
            }
            _ => {
                let space = if stroke {
                    &graphics.stroke_space
                } else {
                    &graphics.fill_space
                };
                (None, self.components(space, args)?)
            }
        };
        let color = color.map(|component| component.clamp(0., 1.));
        let slot = if stroke {
            graphics.stroke_pattern = None;
            (&mut graphics.stroke_space, &mut graphics.stroke)
        } else {
            graphics.fill_pattern = None;
            (&mut graphics.fill_space, &mut graphics.fill)
        };
        if let Some(space) = space {
            *slot.0 = CurrentSpace::Device(space);
        }
        *slot.1 = color;
        Ok(())
    }

    fn color_space(
        &mut self,
        name: &Value,
        resources: &Dict,
        invocation: u32,
    ) -> Result<Rc<ColorSpace>> {
        let key = (invocation, name.name()?.to_vec());
        if let Some(space) = self.spaces.get(&key) {
            return Ok(Rc::clone(space));
        }
        let space = Rc::new(ColorSpace::parse(self.resolver, name, resources)?);
        // 重複執行的表單各有自己的鍵，只保留最近的項目即可。
        if self.spaces.len() >= 256 {
            self.spaces.clear();
        }
        self.spaces.try_reserve(1).map_err(|_| Error::Limit)?;
        self.spaces.insert(key, Rc::clone(&space));
        Ok(space)
    }

    fn pay_tint(&mut self, space: &ColorSpace) -> Result<()> {
        pay(&mut self.tint_work, space.cost())
    }

    fn components(&mut self, space: &CurrentSpace, args: &[Value]) -> Result<[f64; 3]> {
        match space {
            CurrentSpace::Device(Space::Gray) => numbers::<1>(args).map(|[level]| [level; 3]),
            CurrentSpace::Device(Space::Rgb) => numbers(args),
            CurrentSpace::Device(Space::Cmyk) => numbers(args).map(cmyk),
            CurrentSpace::Named(space) => self.levels(space, args),
        }
    }

    /// 將分量換算為 RGB。
    fn levels(&mut self, space: &ColorSpace, args: &[Value]) -> Result<[f64; 3]> {
        self.pay_tint(space)?;
        let mut levels = [0.; crate::function::MAX_COMPONENTS];
        let levels = levels.get_mut(..args.len()).ok_or(Error::Malformed)?;
        for (level, value) in levels.iter_mut().zip(args) {
            *level = value.number()?;
        }
        space.rgb(levels)
    }
}

#[expect(clippy::many_single_char_names, reason = "參數對應 PDF 曲線控制點")]
fn path_operator(op: &[u8], args: &[Value], frame: &mut Frame, trace: &mut Trace) -> Result<()> {
    let matrix = frame.graphics.transform;
    let ctm = frame.graphics.exact.ctm;
    let path = &mut frame.path;
    let mut exact = [[Id::MISSING; 2]; 3];
    let piece = match op {
        b"m" => {
            exact[0] = trace.pair(ctm, args);
            PathSegment::Move(matrix.point(numbers(args)?)?)
        }
        b"l" => {
            exact[0] = trace.pair(ctm, args);
            PathSegment::Line(matrix.point(numbers(args)?)?)
        }
        b"c" => {
            let [x, y, u, v, s, t] = numbers(args)?;
            for (exact, pair) in exact.iter_mut().zip(args.chunks_exact(2)) {
                *exact = trace.pair(ctm, pair);
            }
            PathSegment::Cubic([
                matrix.point([x, y])?,
                matrix.point([u, v])?,
                matrix.point([s, t])?,
            ])
        }
        b"v" => {
            let [u, v, s, t] = numbers(args)?;
            exact = [
                path.exact_current,
                trace.pair(ctm, &args[..2]),
                trace.pair(ctm, &args[2..]),
            ];
            PathSegment::Cubic([
                path.current.ok_or(Error::Malformed)?,
                matrix.point([u, v])?,
                matrix.point([s, t])?,
            ])
        }
        b"y" => {
            let [x, y, s, t] = numbers(args)?;
            let last = matrix.point([s, t])?;
            let end = trace.pair(ctm, &args[2..]);
            exact = [trace.pair(ctm, &args[..2]), end, end];
            PathSegment::Cubic([matrix.point([x, y])?, last, last])
        }
        b"h" => {
            empty(args)?;
            PathSegment::Close
        }
        b"re" => {
            let values = trace.values(args);
            let exact = trace.rectangle(ctm, values);
            return path.rectangle(matrix, numbers(args)?, exact);
        }
        b"W" | b"W*" => {
            empty(args)?;
            path.clip = Some(if op == b"W" {
                FillRule::NonZero
            } else {
                FillRule::EvenOdd
            });
            return Ok(());
        }
        _ => return Err(Error::Unsupported),
    };
    let count = match piece {
        PathSegment::Move(_) | PathSegment::Line(_) => 1,
        PathSegment::Cubic(_) => 3,
        PathSegment::Close => 0,
    };
    path.trace(
        piece,
        if trace.is_live() {
            &exact[..count]
        } else {
            &[]
        },
    )
}

impl Interpreter<'_, '_> {
    fn marked(
        &mut self,
        op: &[u8],
        args: &[Value],
        resources: &Dict,
        frame: &mut Frame,
    ) -> Result<()> {
        if matches!(op, b"BMC" | b"BDC") && frame.marked.len() >= MAX_NESTING {
            return Err(self.resolver.exceed("這一頁的標記內容超過 65,536 層"));
        }
        if let (b"BDC", [Value::Name(tag), layer]) = (op, args) {
            if tag == b"OC" {
                let marked = self.layer(layer, resources, frame)?;
                return frame.marked.push(marked);
            }
        }
        let replacement = match (op, args) {
            (b"EMC", []) => {
                match frame.marked.pop().ok_or(Error::Malformed)? {
                    Marked::Plain => {}
                    Marked::Text(first, replacement) => self.replace_text(first, replacement)?,
                    Marked::Hidden { index, mark, tally } => {
                        frame.hidden -= 1;
                        self.muted -= 1;
                        self.events[index] = Event::Hidden(self.events.len());
                        self.painting.tally = tally;
                        self.forget_fonts(&mark);
                    }
                }
                return Ok(());
            }
            (b"BMC" | b"MP", [Value::Name(_)]) => None,
            (b"BDC" | b"DP", [Value::Name(_), Value::Dict(dict)]) => dict
                .get(b"ActualText".as_slice())
                .map(|value| Ok((self.events.len(), actual_text(value.bytes()?)?)))
                .transpose()?,
            (b"BDC" | b"DP", [Value::Name(_), Value::Name(name)]) => {
                let at = self.events.len();
                resource(
                    self.resolver,
                    resources,
                    b"Properties",
                    name,
                    |resolver, value| {
                        with_value(resolver, value, |_, value| {
                            let text = value.dict()?.get(b"ActualText".as_slice());
                            text.map(|value| Ok((at, actual_text(value.bytes()?)?)))
                                .transpose()
                        })
                    },
                )?
            }
            _ => return Err(Error::Malformed),
        };
        if matches!(op, b"BMC" | b"BDC") {
            let marked =
                replacement.map_or(Marked::Plain, |(first, text)| Marked::Text(first, text));
            frame.marked.push(marked)?;
        }
        Ok(())
    }

    /// 開始一段圖層內容。`layer` 是資源名稱，或直接寫出的字典。
    fn layer(&mut self, layer: &Value, resources: &Dict, frame: &mut Frame) -> Result<Marked> {
        let shown = if let Value::Name(name) = layer {
            let value = resource(self.resolver, resources, b"Properties", name, |_, value| {
                Ok(match value {
                    Value::Ref(_) => value.clone(),
                    _ => Value::Null,
                })
            })?;
            self.is_layer_shown(&value)?
        } else {
            self.is_layer_shown(layer)?
        };
        if shown {
            return Ok(Marked::Plain);
        }
        let marked = Marked::Hidden {
            index: self.events.len(),
            mark: self.mark(),
            tally: self.painting.tally,
        };
        self.event(Event::Hidden(0), frame.graphics.exact, &[])?;
        frame.hidden += 1;
        self.muted += 1;
        Ok(marked)
    }

    fn replace_text(&mut self, first: usize, replacement: String) -> Result<()> {
        self.scalar_count = self
            .scalar_count
            .checked_add(replacement.chars().count())
            .filter(|&count| count <= 1_000_000)
            .ok_or(Error::Limit)?;
        let after = self.events.get_mut(first..).ok_or(Error::Malformed)?;
        let mut visible = first;
        let mut text = (first..).zip(after).filter_map(|(index, event)| {
            if index < visible {
                return None;
            }
            match event {
                Event::Text(text) => Some(text),
                Event::Hidden(end) => {
                    visible = *end;
                    None
                }
                _ => None,
            }
        });
        let Some(original) = text.next() else {
            return if replacement.is_empty() {
                Ok(())
            } else {
                Err(self.resolver.unsupported("沒有對應字形的 ActualText"))
            };
        };
        original.cluster.text = replacement;
        original.cluster.mapping = Mapping::ActualText;
        for continuation in text {
            original.cluster.advance_pt += continuation.cluster.advance_pt;
            original
                .cluster
                .code
                .try_reserve(continuation.cluster.code.len())
                .map_err(|_| Error::Limit)?;
            original
                .cluster
                .code
                .extend_from_slice(&continuation.cluster.code);
            if let Some(b) = continuation.bounds {
                original.bounds = Some(original.bounds.map_or(b, |a| {
                    [
                        a[0].min(b[0]),
                        a[1].min(b[1]),
                        a[2].max(b[2]),
                        a[3].max(b[3]),
                    ]
                }));
            }
            continuation.cluster.text.clear();
            continuation.cluster.mapping = Mapping::ActualText;
        }
        if !original.cluster.advance_pt.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        Ok(())
    }
}

fn actual_text(bytes: &[u8]) -> Result<String> {
    if bytes.len() > 4096 {
        return Err(Error::Limit);
    }
    if let Some(bytes) = bytes.strip_prefix(&[0xfe, 0xff]) {
        if bytes.len() % 2 != 0 {
            return Err(Error::Malformed);
        }
        let mut text = String::new();
        text.try_reserve(bytes.len() * 2)
            .map_err(|_| Error::Limit)?;
        for ch in char::decode_utf16(
            bytes
                .chunks_exact(2)
                .map(|p| u16::from_be_bytes([p[0], p[1]])),
        ) {
            text.push(ch.map_err(|_| Error::Malformed)?);
        }
        Ok(text)
    } else if bytes.is_ascii() {
        String::from_utf8(bytes.to_vec()).map_err(|_| Error::Malformed)
    } else {
        Err(Error::Unsupported)
    }
}

impl Interpreter<'_, '_> {
    #[expect(clippy::too_many_lines, reason = "集中解譯 PDF 文字運算子")]
    fn text(
        &mut self,
        op: &[u8],
        args: &[Value],
        resources: &Dict,
        frame: &mut Frame,
        source: Source,
    ) -> Result<()> {
        let style = &mut frame.graphics.text;
        let exact = &mut frame.graphics.exact;
        match op {
            b"BT" => {
                empty(args)?;
                if frame.text.is_some() {
                    return Err(Error::Malformed);
                }
                frame.text = Some(TextObject {
                    clip_glyphs: crate::buffers::ManagedVec::new(&self.resolver.pool()),
                    matrix: Matrix::IDENTITY,
                    line: Matrix::IDENTITY,
                    exact_matrix: Id::IDENTITY,
                    exact_line: Id::IDENTITY,
                });
            }
            b"ET" => {
                empty(args)?;
                let text = frame.text.take().ok_or(Error::Malformed)?;
                if !text.clip_glyphs.is_empty() {
                    let clip = Rc::new(TextClip(text.clip_glyphs));
                    frame.graphics.clip_id = Some(self.save_clip(
                        frame.graphics.clip_id,
                        ClipShape::Text(Rc::clone(&clip)),
                        &[],
                    )?);
                    self.event(Event::TextClip(clip), frame.graphics.exact, &[])?;
                }
            }
            b"Tf" => {
                let [font, size] = args else {
                    return Err(Error::Malformed);
                };
                let fonts = &mut self.fonts;
                let bytes = &mut self.font_bytes;
                let font = resource(
                    self.resolver,
                    resources,
                    b"Font",
                    font.name()?,
                    |resolver, value| Self::font(resolver, fonts, bytes, value),
                )?;
                style.font_name = Rc::from(font.name.as_slice());
                style.font = Some(font);
                style.size = size.number()?;
                exact.size = self.trace.value(size);
            }
            b"Tc" => {
                style.char_space = only(args)?.number()?;
                exact.char_space = self.trace.value(only(args)?);
            }
            b"Tw" => {
                style.word_space = only(args)?.number()?;
                exact.word_space = self.trace.value(only(args)?);
            }
            b"Tz" => {
                style.horizontal = only(args)?.number()? / 100.;
                let percent = self.trace.value(only(args)?);
                exact.horizontal = self.trace.scaled(percent, 1, 2);
            }
            b"TL" => {
                style.leading = only(args)?.number()?;
                exact.leading = self.trace.value(only(args)?);
            }
            b"Ts" => {
                style.rise = only(args)?.number()?;
                exact.rise = self.trace.value(only(args)?);
            }
            b"Tr" => {
                let mode = enum_int(only(args)?, 7)?;
                if mode < 4
                    && frame
                        .text
                        .as_ref()
                        .is_some_and(|text| !text.clip_glyphs.is_empty())
                {
                    return Err(Error::Malformed);
                }
                style.rendering = mode;
            }
            _ => {
                let text = frame.text.as_mut().ok_or(Error::Malformed)?;
                match op {
                    b"Tm" => {
                        let matrix = Matrix(numbers(args)?);
                        text.matrix = matrix;
                        text.line = matrix;
                        text.exact_line = self.trace.values(args);
                        text.exact_matrix = text.exact_line;
                    }
                    b"Td" | b"TD" => {
                        let [x, y] = numbers(args)?;
                        let offset = self.trace.values(args);
                        if op == b"TD" {
                            style.leading = -y;
                            exact.leading = self.trace.scaled(offset[1], -1, 0);
                        }
                        text.shift([x, y], offset, &mut self.trace)?;
                    }
                    b"T*" => {
                        empty(args)?;
                        let offset = [Id::ZERO, self.trace.scaled(exact.leading, -1, 0)];
                        text.shift([0., -style.leading], offset, &mut self.trace)?;
                    }
                    b"Tj" => self.show(
                        only(args)?.bytes()?,
                        &frame.graphics,
                        text,
                        source,
                        resources,
                    )?,
                    b"TJ" => {
                        self.show_array(
                            only(args)?.array()?,
                            &frame.graphics,
                            text,
                            source,
                            resources,
                        )?;
                    }
                    b"'" => {
                        let string = only(args)?.bytes()?;
                        let offset = [Id::ZERO, self.trace.scaled(exact.leading, -1, 0)];
                        text.shift([0., -style.leading], offset, &mut self.trace)?;
                        self.show(string, &frame.graphics, text, source, resources)?;
                    }
                    b"\"" => {
                        let [word, character, string] = args else {
                            return Err(Error::Malformed);
                        };
                        style.word_space = word.number()?;
                        style.char_space = character.number()?;
                        exact.word_space = self.trace.value(word);
                        exact.char_space = self.trace.value(character);
                        let offset = [Id::ZERO, self.trace.scaled(exact.leading, -1, 0)];
                        text.shift([0., -style.leading], offset, &mut self.trace)?;
                        self.show(string.bytes()?, &frame.graphics, text, source, resources)?;
                    }
                    _ => return Err(Error::Unsupported),
                }
            }
        }
        Ok(())
    }

    fn show_array(
        &mut self,
        values: &[Value],
        graphics: &Graphics,
        text: &mut TextObject,
        mut source: Source,
        resources: &Dict,
    ) -> Result<()> {
        for value in values {
            if let Value::Bytes(bytes) = value {
                self.show(bytes, graphics, text, source, resources)?;
                source.offset = source
                    .offset
                    .checked_add(u32::try_from(bytes.len()).map_err(|_| Error::Limit)?)
                    .ok_or(Error::Limit)?;
            } else {
                let font = graphics.text.font.as_ref().ok_or(Error::Malformed)?;
                // 不是數字的元素不影響位置，前後的文字仍須保留。
                let Ok(adjustment) = value.number() else {
                    continue;
                };
                let spacing = -adjustment / 1000. * graphics.text.size;
                let offset = if font.is_vertical() {
                    Matrix::translate(0., spacing)
                } else {
                    Matrix::translate(spacing * graphics.text.horizontal, 0.)
                };
                text.matrix = text.matrix.compose(offset)?;
                let state = &graphics.exact;
                let adjustment = self.trace.value(value);
                let adjustment = self.trace.scaled(adjustment, -1, 3);
                let spacing = self.trace.product(adjustment, state.size);
                let offset = if font.is_vertical() {
                    [Id::ZERO, spacing]
                } else {
                    [self.trace.product(spacing, state.horizontal), Id::ZERO]
                };
                text.exact_matrix = self.trace.translate(text.exact_matrix, offset);
            }
        }
        Ok(())
    }

    fn font(
        resolver: &mut Resolver<'_>,
        fonts: &mut HashMap<ObjectRef, Rc<Font>>,
        bytes: &mut usize,
        value: &Value,
    ) -> Result<Rc<Font>> {
        if let Value::Ref(id) = value {
            if let Some(font) = fonts.get(id) {
                return Ok(Rc::clone(font));
            }
            let font = Rc::new(Font::load(resolver, value)?);
            *bytes = bytes
                .checked_add(font.size())
                .filter(|&size| size <= 32 << 20)
                .ok_or_else(|| resolver.exceed("這一頁的字型資料超過 32 MiB"))?;
            fonts.try_reserve(1).map_err(|_| Error::Limit)?;
            fonts.insert(*id, Rc::clone(&font));
            Ok(font)
        } else {
            Font::load(resolver, value).map(Rc::new)
        }
    }

    /// 依序顯示字串的字碼。無法顯示時保留前面的字，略過其餘部分。
    fn show(
        &mut self,
        bytes: &[u8],
        graphics: &Graphics,
        text: &mut TextObject,
        mut source: Source,
        resources: &Dict,
    ) -> Result<()> {
        let mut remaining = bytes;
        if graphics.text.font.is_none() {
            return Err(Error::Malformed);
        }
        while !remaining.is_empty() {
            let mark = self.mark();
            let tally = self.painting.tally;
            let clipped = text.clip_glyphs.len();
            let length = match self.glyph(remaining, graphics, text, source, resources) {
                Err(code) if recoverable(code) => {
                    self.rollback(&mark);
                    self.painting.tally = tally;
                    text.clip_glyphs.truncate(clipped);
                    return self.excuse(code, WarningCause::SkippedContent, "文字");
                }
                length => length?,
            };
            source.offset = source
                .offset
                .checked_add(u32::try_from(length).map_err(|_| Error::Limit)?)
                .ok_or(Error::Limit)?;
            remaining = &remaining[length..];
            if self.events.len() % 1024 == 0 {
                cancelled(self.cancel)?;
            }
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "依同一字碼順序更新繪製事件及文字矩陣"
    )]
    /// 顯示 `remaining` 的第一個字碼，回傳其位元組數。
    fn glyph(
        &mut self,
        remaining: &[u8],
        graphics: &Graphics,
        text: &mut TextObject,
        source: Source,
        resources: &Dict,
    ) -> Result<usize> {
        let style = &graphics.text;
        let font = style.font.as_ref().ok_or(Error::Malformed)?;
        let code = font.read_code(remaining)?;
        let (length, raw) = (code.length, code.value);
        let scale = style.size / 1000.;
        let advance = font.advance(code);
        let width = advance.value();
        let word = if length == 1 && raw == 32 {
            style.word_space
        } else {
            0.
        };
        let spacing = style.char_space + word;
        let (step, glyph_offset) = if let Some(type3) = &font.type3 {
            let [a, b, ..] = type3.matrix.0;
            (
                [
                    (width * a * style.size + spacing) * style.horizontal,
                    width * b * style.size,
                ],
                [0., 0.],
            )
        } else if let Some(([advance_y, origin_y], origin_x)) = font.vertical_position(code) {
            let [advance_y, origin_y] = [advance_y.value(), origin_y.value()];
            let origin_x = origin_x.map_or(width / 2., Number::value);
            (
                [0., advance_y * scale + spacing],
                [-origin_x * scale * style.horizontal, -origin_y * scale],
            )
        } else {
            ([(width * scale + spacing) * style.horizontal, 0.], [0., 0.])
        };
        let exact = self.trace.advance(
            &graphics.exact,
            font.type3.as_ref().map(|type3| &type3.source),
            advance,
            font.vertical_position(code),
            if length == 1 && raw == 32 {
                graphics.exact.word_space
            } else {
                Id::ZERO
            },
        );
        let baseline = graphics
            .transform
            .compose(text.matrix)?
            .compose(Matrix::translate(0., style.rise))?;
        let transform = baseline.compose(Matrix::translate(glyph_offset[0], glyph_offset[1]))?;
        let origin = transform.point([0., 0.])?;
        let end = transform.point(step)?;
        let width = width * scale * style.horizontal;
        let y0 = font.descent * style.size / 1000.;
        let y1 = font.ascent * style.size / 1000.;
        let bounds = if y1 > y0 {
            Some(bounds(transform, [0., y0, width, y1])?)
        } else {
            None
        };
        let (mapped, mapping) = font.lookup(code)?;
        self.scalar_count = self
            .scalar_count
            .checked_add(mapped.chars().count())
            .ok_or(Error::Limit)?;
        if self.scalar_count > 1_000_000 {
            return Err(self.resolver.exceed("這一頁的文字超過 1,000,000 字"));
        }
        let cluster = Cluster {
            source: Some(source),
            code: remaining[..length].to_vec(),
            cid: code.cid,
            text: mapped,
            mapping,
            advance_pt: (end[0] - origin[0]).hypot(end[1] - origin[1]),
        };
        if !cluster.advance_pt.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        let top = transform.point([0., style.size])?;
        let only_text = self.cells.is_some();
        let outline = if only_text {
            None
        } else {
            match font.outline(code, &self.resolver.pool(), self.cancel) {
                // 字形無法解讀時仍保留文字。
                Err(code) if recoverable(code) => None,
                outline => outline?,
            }
        };
        let units = outline
            .as_ref()
            .map_or(1000., |outline| outline.units_per_em);
        let glyph_scale = if font.type3.is_some() {
            style.size
        } else {
            style.size / units
        };
        let mut glyph_transform = transform.compose(Matrix([
            glyph_scale * style.horizontal,
            0.,
            0.,
            glyph_scale,
            0.,
            0.,
        ]))?;
        let bounds = if let Some(type3) = &font.type3 {
            glyph_transform = glyph_transform.compose(type3.matrix)?;
            Some(self::bounds(glyph_transform, type3.bbox)?)
        } else {
            bounds
        };
        let mode = if font.type3.is_some() && style.rendering != 3 {
            0
        } else {
            style.rendering
        };
        let synthetic_blank = outline
            .is_none()
            .then(|| font.synthetic_blank(code))
            .flatten();
        if mode >= 4 {
            if let Some(glyph) = &outline {
                if !glyph.segments().is_empty() {
                    text.clip_glyphs.push(self.events.len())?;
                }
            } else if only_text {
                // 沒有輪廓時仍要知道哪些字由後面的內容填色。
                text.clip_glyphs.push(self.events.len())?;
            } else if synthetic_blank.is_none() {
                // 0x20 可由編碼指定為可見字形，確定是空白時才沒有裁切範圍。
                self.lose(WarningCause::MissingGlyphs, Some(missing(font)))?;
            }
        }
        if outline.is_some() && !font.is_embedded() {
            self.note_substitution(font)?;
        }
        if outline.is_none() && synthetic_blank.is_none() && font.type3.is_none() && !only_text {
            self.note_missing(font)?;
        }
        let event = Text {
            char_proc: font.type3.is_some(),
            glyph_events: 0,
            stroke_style: graphics.text_stroke(),
            blend_mode: graphics.blend_mode,
            cluster,
            synthetic_blank,
            style: font.style,
            family: font.family.clone(),
            outline,
            glyph_transform,
            font: Rc::clone(&style.font_name),
            transform,
            font_size: (top[0] - origin[0]).hypot(top[1] - origin[1]),
            bounds,
            origin,
            mode,
            fill: graphics.fill,
            stroke: graphics.stroke,
            clip: graphics.clip,
            clip_id: self.masked_clip(graphics)?,
            fill_alpha: graphics.fill_alpha,
            stroke_alpha: graphics.stroke_alpha,
        };
        let data = crate::render::numeric::text_data(text.exact_matrix, &graphics.exact, exact);
        let index = self.events.len();
        if let Some(cells) = &mut self.cells {
            let shape = Shape {
                transform,
                origin: [-glyph_offset[0], -glyph_offset[1]],
                step: if font.is_vertical() && font.type3.is_none() {
                    [0., step[1] - spacing]
                } else {
                    [step[0] - spacing * style.horizontal, 0.]
                },
                width,
                size: style.size,
                horizontal: style.horizontal,
                heights: heights(font, style.size),
            };
            cells.push(shape.cell(index)?)?;
        }
        // Type 3 的顏色由字形內容使用。
        if !only_text
            && font.type3.is_none()
            && [&graphics.fill_pattern, &graphics.stroke_pattern]
                .into_iter()
                .flatten()
                .any(|pattern| !pattern.is_missing())
        {
            self.patterned_text(event, graphics, &data)?;
        } else {
            self.event(Event::Text(event), graphics.exact, &data)?;
        }
        if font.type3.is_some() && mode != 3 && !only_text {
            let mut local = graphics.clone();
            local.transform = glyph_transform;
            local.base = glyph_transform;
            local.glyph_path = true;
            if let Some(type3) = &font.type3 {
                local.exact.ctm =
                    self.trace
                        .glyph(&graphics.exact, text.exact_matrix, &type3.source);
            }
            if let Err(code) = self.char_proc(font, raw, resources, local) {
                self.excuse(code, WarningCause::MissingGlyphs, "Type 3 字型的字形")?;
            }
            let count = self.events.len().saturating_sub(index + 1);
            if let Some(Event::Text(text)) = self.events.get_mut(index) {
                text.glyph_events = count;
            }
        }
        text.matrix = text.matrix.compose(Matrix::translate(step[0], step[1]))?;
        text.exact_matrix = self.trace.translate(text.exact_matrix, exact.step);
        Ok(length)
    }

    fn char_proc(
        &mut self,
        font: &Font,
        code: u32,
        fallback: &Dict,
        graphics: Graphics,
    ) -> Result<()> {
        let type3 = font.type3.as_ref().ok_or(Error::Malformed)?;
        let dict = &type3.dictionary;
        let name = font.glyph_name(code).unwrap_or(b".notdef");
        let id = with_value(self.resolver, required(dict, b"CharProcs")?, |_, value| {
            let procs = value.dict()?;
            procs
                .get(name)
                .or_else(|| procs.get(b".notdef".as_slice()))
                .ok_or(Error::Malformed)?
                .reference()
        })?;
        let resources = dict.get(b"Resources".as_slice());
        let direct = resources
            .map(|value| self.resolver.direct_value(value))
            .transpose()?
            .flatten();
        let local = direct
            .as_deref()
            .or(resources)
            .map(Value::dict)
            .transpose()?
            .unwrap_or(fallback);
        let object = self.resolver.dereference(id)?;
        self.nested_stream(&object, Some(local), graphics, StreamKind::CharProc)
    }
}

/// 字身在文字座標中的下緣與上緣。度量缺少或不合理時採用一般的比例。
fn heights(font: &Font, size: f64) -> [f64; 2] {
    /// 上下緣合計的上限，單位為千分之一字身。
    const MOST: f64 = 1600.;
    let (mut metrics, mut em) = ([font.descent, font.ascent], size / 1000.);
    if let Some(type3) = &font.type3 {
        let [_, bottom, _, top] = type3.bbox;
        em = size * type3.matrix.0[3];
        metrics = [bottom, top];
        // Type 3 的單位由字型矩陣決定，不能與一般字型比較。
        if top > bottom {
            return metrics.map(|value| value * em);
        }
        em = size / 1000.;
    }
    let [low, high] = metrics;
    if !(high > low && high - low <= MOST) {
        metrics = [-120., 880.];
    }
    metrics.map(|value| value * em)
}

/// 一個字碼在文字座標中的字身。
struct Shape {
    transform: Matrix,
    /// 書寫方向的起點。直排不在字形原點。
    origin: [f64; 2],
    /// 不含字距的前進量。直排只有 Y。
    step: [f64; 2],
    width: f64,
    size: f64,
    horizontal: f64,
    heights: [f64; 2],
}

impl Shape {
    fn cell(&self, event: usize) -> Result<Cell> {
        let [x, y] = self.origin;
        let vertical = self.step[1] != 0.;
        let corners = if vertical {
            let half = if self.width == 0. {
                self.size
            } else {
                self.width
            } / 2.;
            let end = y + self.step[1];
            [
                [x + half, y],
                [x + half, end],
                [x - half, end],
                [x - half, y],
            ]
        } else {
            let [low, high] = self.heights;
            let end = self.step[0];
            [[0., high], [end, high], [end, low], [0., low]]
        };
        // 沒有寬度的字仍有方向。
        let ahead = if vertical {
            [x, y + self.size.abs().copysign(self.step[1])]
        } else if self.step[0] == 0. {
            [self.size * self.horizontal.signum(), 0.]
        } else {
            [self.size.abs().copysign(self.step[0]), 0.]
        };
        let point = |at| self.transform.point(at);
        let mut placed = [[0.; 2]; 4];
        for (target, corner) in placed.iter_mut().zip(corners) {
            *target = point(corner)?;
        }
        Ok(Cell {
            event,
            corners: placed,
            origin: point(if vertical { [x, y] } else { [0., 0.] })?,
            toward: point(ahead)?,
        })
    }
}

fn bounds(matrix: Matrix, [l, b, r, t]: [f64; 4]) -> Result<[f64; 4]> {
    let points = [
        matrix.point([l, b])?,
        matrix.point([r, b])?,
        matrix.point([r, t])?,
        matrix.point([l, t])?,
    ];
    let mut bounds = [points[0][0], points[0][1], points[0][0], points[0][1]];
    for [x, y] in points.into_iter().skip(1) {
        bounds = [
            bounds[0].min(x),
            bounds[1].min(y),
            bounds[2].max(x),
            bounds[3].max(y),
        ];
    }
    Ok(bounds)
}

#[cfg(test)]
mod stroke_state_tests {
    use super::{BufferPool, Error, Graphics, Value, set_dash};
    use std::mem::size_of;

    #[test]
    fn dash_reserves_before_replacing_live_state_and_returns_budget() {
        let pool = BufferPool::new(2 * size_of::<f64>());
        let mut state = Graphics::default();
        let args = [
            Value::Array(vec![Value::Int(1), Value::Int(2)]),
            Value::Int(0),
        ];
        let mut trace = super::Trace::off(&pool);
        set_dash(&args, &mut state, &pool, &mut trace).expect("雙間隔預算");
        assert_eq!(pool.usage().live, 2 * size_of::<f64>());
        let saved = state.clone();
        assert_eq!(
            set_dash(&args, &mut state, &pool, &mut trace),
            Err(Error::Limit)
        );
        assert_eq!(&*state.dash, &[1., 2.]);
        drop(state);
        assert_eq!(pool.usage().live, 2 * size_of::<f64>());
        drop(saved);
        assert_eq!(pool.usage().live, 0);
    }
}
