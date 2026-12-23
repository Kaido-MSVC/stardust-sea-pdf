//! 保留來源群組的原始頁，座標採 Y 軸向上。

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
    pub ch: char,
    pub generated: Option<bool>,
    pub loose_bounds: Option<Rect>,
    pub origin: Option<(f32, f32)>,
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
    pub bounds: Option<Rect>,
    pub points: Vec<PathPoint>,
    pub stroked: Option<bool>,
    pub fill_rule: Option<FillRule>,
    pub fill: Option<Rgba>,
    pub stroke: Option<Rgba>,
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
    pub source_map: Vec<SourceGroup>,
}
