//! 保留來源事件的原始頁，座標採 Y 軸向上。

use std::ops::Range;

use stardust_sea_pdf_engine::Source;

use crate::model::Rect;

pub type Rgba = [u8; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextPaint {
    Fill,
    Stroke,
    FillStroke,
}

#[derive(Debug)]
pub struct RawGlyph {
    pub index: usize,
    /// 來源文字事件。
    pub event: usize,
    pub ch: char,
    pub generated: Option<bool>,
    pub loose_bounds: Option<Rect>,
    pub origin: Option<(f32, f32)>,
    /// 基線方向，在顯示畫面上順時針的角度。
    pub angle: f32,
    /// 沿基線的前進寬度。
    pub advance: f32,
    pub font_name: String,
    pub font_size: f32,
    pub font_weight: Option<u32>,
    pub bold_flag: bool,
    pub italic_flag: bool,
    pub paint: Option<TextPaint>,
    pub fill: Option<Rgba>,
}

impl RawGlyph {
    pub fn character(&self) -> Option<char> {
        Some(self.ch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathPointKind {
    Move,
    Line,
    Bezier,
}

#[derive(Debug)]
pub struct PathPoint {
    pub kind: PathPointKind,
    pub point: (f32, f32),
    pub closes_subpath: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    None,
    NonZero,
    EvenOdd,
}

#[derive(Debug)]
pub struct RawPath {
    /// 來源路徑事件。
    pub event: usize,
    pub role: PathRole,
    pub bounds: Option<Rect>,
    pub points: Vec<PathPoint>,
    pub stroked: Option<bool>,
    pub fill_rule: Option<FillRule>,
    pub fill: Option<Rgba>,
    pub stroke: Option<Rgba>,
    pub line_width: f32,
}

/// 路徑可以轉成的原生格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathRole {
    /// 頁面內容，可作為表格框線、底色與底線。
    Content,
    /// 螢光筆註解。
    Highlight,
    /// 其他註解的圖形，不參與表格偵測。
    Annotation,
}

/// 只能以像素表達的內容。
#[derive(Debug, Clone)]
pub struct RawPicture {
    pub events: Range<usize>,
    pub bounds: Rect,
    pub kind: RawPictureKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawPictureKind {
    /// 沒有混合模式與複雜裁切的單一點陣圖。
    Bitmap,
    /// 漸層、圖樣、透明群組，以及使用混合模式或複雜裁切的內容。
    Drawing,
    /// 沒有 Unicode 對照的字形。
    Glyph,
}

/// 指向外部位址的範圍。
#[derive(Debug)]
pub struct RawLink {
    pub bounds: Rect,
    pub uri: String,
}

/// 保留多純量字碼的單一來源、完整邊界與總位移。
#[derive(Debug)]
pub struct SourceGroup {
    pub source: Source,
    pub glyph_start: usize,
    pub glyph_end: usize,
    pub bounds: Rect,
    pub advance_pt: f64,
    pub estimated: bool,
}

#[derive(Debug)]
pub struct RawPage {
    pub width: f32,
    pub height: f32,
    pub glyphs: Vec<RawGlyph>,
    pub paths: Vec<RawPath>,
    pub pictures: Vec<RawPicture>,
    pub links: Vec<RawLink>,
    pub source_map: Vec<SourceGroup>,
    /// 與 Scene 事件對應，已保留為文字或另行表達而不需畫進圖片的事件。
    pub skip: Vec<bool>,
    /// 看不見的字元數：不可見的文字，或被後來的內容完全遮住。
    pub hidden: usize,
    /// 看不見的文字事件，不含圖層隱藏的內容。
    pub concealed: Vec<usize>,
    /// 與前一個完全重疊的文字事件。
    pub repeated: Vec<usize>,
    /// 沒有 Unicode 對照、只能畫成圖片的字形數。
    pub unmapped: usize,
    /// 形狀不像對應文字、改畫成圖片的字形數。
    pub emblems: usize,
    /// 沒有 Unicode 對照也沒有輪廓的字形數。
    pub lost: usize,
}
