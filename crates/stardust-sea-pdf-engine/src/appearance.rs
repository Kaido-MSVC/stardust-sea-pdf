//! 由欄位的值與樣式產生外觀，見 ADR-035。
//!
//! 只負責排版。輸入已讀出的屬性與可用的字型，輸出一個 form `XObject` 所需的內容、字型、
//! `BBox` 與 `Matrix`，不讀取檔案也不繪製，填寫表單時可直接寫入檔案。

mod flow;

use std::fmt::Write as _;

use crate::Result;

/// 欄位值處理的字數上限。
pub(crate) const MAX_TEXT: usize = 1 << 16;
/// 清單處理的選項數上限。
pub(crate) const MAX_OPTIONS: usize = 4096;

/// 自動字級的級距，與 `PDFium` 相同。
const SIZES: [f64; 25] = [
    4., 6., 8., 9., 10., 12., 14., 18., 20., 25., 30., 35., 40., 45., 50., 55., 60., 70., 80., 90.,
    100., 110., 120., 130., 144.,
];
/// 多行與清單的自動字級由 12 開始縮小。
const BODY_SIZES: usize = 6;
/// 圓弧以三次曲線表示時的控制點比例。
pub(crate) const ARC: f64 = 0.552_284_749_830_793_4;
/// 清單選取項目的底色，與 Acrobat 相同。
const SELECTED: &str = "0.600006 0.756866 0.854904 rg";

/// 繪製一個字所需的資料。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Glyph {
    /// 字型在 [`Faces`] 中的編號。
    pub(crate) face: usize,
    code: [u8; 4],
    length: usize,
    /// 以字身為 1 的字寬。
    pub(crate) width: f64,
}

impl Glyph {
    /// 字碼長度不是 1 至 4 個位元組時為 `None`。
    pub(crate) fn new(face: usize, bytes: &[u8], width: f64) -> Option<Self> {
        let mut code = [0; 4];
        code.get_mut(..bytes.len())?.copy_from_slice(bytes);
        (!bytes.is_empty()).then_some(Self {
            face,
            code,
            length: bytes.len(),
            width,
        })
    }

    fn code(&self) -> &[u8] {
        &self.code[..self.length]
    }
}

/// 可用的字型。
pub(crate) trait Faces {
    /// 選出顯示 `ch` 的字型與字碼。沒有字型能表示時為 `None`。
    fn glyph(&mut self, ch: char) -> Result<Option<Glyph>>;

    /// 以字身為 1 的上緣與下緣，下緣為負值。
    fn extent(&self, face: usize) -> [f64; 2];
}

/// 外觀使用的字型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Resource {
    /// [`Faces`] 中的字型。
    Face(usize),
    /// 標準 14 字型的 `ZapfDingbats`。
    Dingbats,
}

impl Resource {
    /// 內容中使用的資源名稱。
    pub(crate) fn name(self) -> String {
        match self {
            Self::Face(face) => format!("F{face}"),
            Self::Dingbats => "ZaDb".to_owned(),
        }
    }
}

/// 產生的 form `XObject`。
#[derive(Debug, PartialEq)]
pub(crate) struct Appearance {
    pub(crate) content: Vec<u8>,
    /// 內容使用的字型，不重複。
    pub(crate) fonts: Vec<Resource>,
    pub(crate) bbox: [f64; 4],
    pub(crate) matrix: [f64; 6],
    /// 沒有字型能表示而略過的字數。
    pub(crate) skipped: usize,
}

/// 核取方塊與單選按鈕的符號。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    Check,
    Circle,
    Cross,
    Diamond,
    Square,
    Star,
}

impl Mark {
    /// `ZapfDingbats` 的字碼對應的符號。
    pub(crate) fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0x34 => Self::Check,
            0x6C => Self::Circle,
            0x38 => Self::Cross,
            0x75 => Self::Diamond,
            0x6E => Self::Square,
            0x48 => Self::Star,
            _ => return None,
        })
    }

    fn code(self) -> u8 {
        match self {
            Self::Check => b'4',
            Self::Circle => b'l',
            Self::Cross => b'8',
            Self::Diamond => b'u',
            Self::Square => b'n',
            Self::Star => b'H',
        }
    }

    /// `ZapfDingbats` 的字寬，以字身為 1。
    fn width(self) -> f64 {
        match self {
            Self::Check => 0.846,
            Self::Circle => 0.791,
            Self::Cross => 0.677,
            Self::Diamond => 0.788,
            Self::Square => 0.761,
            Self::Star => 0.816,
        }
    }
}

/// 邊框的樣式。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum BorderStyle {
    #[default]
    Solid,
    Dashed(Vec<f64>),
    Beveled,
    Inset,
    Underline,
}

/// 邊框的外形。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Outline {
    #[default]
    Rectangle,
    Ellipse,
}

/// 文字的水平位置。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Align {
    #[default]
    Left,
    Center,
    Right,
}

impl Align {
    /// 剩餘空間分配到左側的寬度。內容比範圍寬時由左緣開始。
    fn offset(self, room: f64) -> f64 {
        match self {
            Self::Left => 0.,
            Self::Center => room.max(0.) / 2.,
            Self::Right => room.max(0.),
        }
    }
}

/// 欄位的內容。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Body {
    Empty,
    Line(String),
    Paragraphs(String),
    /// 分成固定格數，每格一字。
    Comb(String, usize),
    Mark(Mark),
    /// 由第一個可見的選項開始，值表示是否選取。
    Options(Vec<(String, bool)>),
}

/// 欄位的樣式與內容。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Widget {
    /// 註解矩形的寬與高。
    pub(crate) size: [f64; 2],
    /// 內容逆時針旋轉的度數，只接受 90 的倍數。
    pub(crate) rotation: i64,
    /// 0、1、3 或 4 個分量，空的表示透明。
    pub(crate) background: Vec<f64>,
    pub(crate) border: Vec<f64>,
    pub(crate) border_width: f64,
    pub(crate) border_style: BorderStyle,
    pub(crate) outline: Outline,
    /// 0 表示自動。
    pub(crate) font_size: f64,
    /// 文字的顏色。
    pub(crate) color: Vec<f64>,
    pub(crate) align: Align,
    pub(crate) body: Body,
}

/// 內容、已使用的字型與略過的字數。
#[derive(Debug, Default)]
struct Canvas {
    content: String,
    fonts: Vec<Resource>,
    skipped: usize,
}

/// 文字可用的範圍 `[左, 下, 右, 上]`。
type Area = [f64; 4];

impl Canvas {
    /// 寫出運算元與運算子。
    fn op(&mut self, operands: &[f64], operator: &str) {
        for &value in operands {
            // 寫入 `String` 不會失敗。
            let _ = write!(self.content, "{} ", number(value));
        }
        self.content.push_str(operator);
        self.content.push('\n');
    }

    /// 設定顏色。沒有分量時為透明，回傳 `false`。
    fn color(&mut self, levels: &[f64], operators: [&str; 3]) -> bool {
        let [gray, rgb, cmyk] = operators;
        let operator = match levels.len() {
            1 => gray,
            3 => rgb,
            4 => cmyk,
            _ => return false,
        };
        self.op(levels, operator);
        true
    }

    fn fill(&mut self, levels: &[f64]) -> bool {
        self.color(levels, ["g", "rg", "k"])
    }

    fn stroke(&mut self, levels: &[f64]) -> bool {
        self.color(levels, ["G", "RG", "K"])
    }

    fn rectangle(&mut self, [l, b, r, t]: Area) {
        self.op(&[l, b, r - l, t - b], "re");
    }

    fn polygon(&mut self, points: &[[f64; 2]]) {
        for (index, point) in points.iter().enumerate() {
            self.op(point, if index == 0 { "m" } else { "l" });
        }
        self.op(&[], "f");
    }

    fn ellipse(&mut self, [l, b, r, t]: Area) {
        let center = [f64::midpoint(l, r), f64::midpoint(b, t)];
        let radius = [(r - l) / 2., (t - b) / 2.];
        let at = |x: f64, y: f64| [center[0] + radius[0] * x, center[1] + radius[1] * y];
        self.op(&at(1., 0.), "m");
        for [cos, sin] in [[1., 0.], [0., 1.], [-1., 0.], [0., -1.]] {
            let points = [
                at(cos - ARC * sin, sin + ARC * cos),
                at(ARC * cos - sin, ARC * sin + cos),
                at(-sin, cos),
            ];
            self.op(points.as_flattened(), "c");
        }
        self.op(&[], "h");
    }

    fn font(&mut self, resource: Resource, size: f64) {
        if !self.fonts.contains(&resource) {
            self.fonts.push(resource);
        }
        let _ = write!(self.content, "/{} ", resource.name());
        self.op(&[size], "Tf");
    }
}

/// 內容串流的數字，不使用指數。
fn number(value: f64) -> String {
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if matches!(text, "-0" | "") {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

fn inset([l, b, r, t]: Area, by: f64) -> Area {
    [l + by, b + by, r - by, t - by]
}

impl Widget {
    /// 立體邊框的內側另有一圈相同寬度的陰影。
    fn frame(&self) -> f64 {
        match self.border_style {
            BorderStyle::Beveled | BorderStyle::Inset => 2. * self.border_width,
            _ => self.border_width,
        }
    }

    /// 內容、邊框與底色。沒有任何可見內容時為 `None`。
    ///
    /// # Errors
    ///
    /// 字型無法讀取、已取消或超過資源上限時失敗。
    pub(crate) fn appearance(&self, faces: &mut dyn Faces) -> Result<Option<Appearance>> {
        let [width, height] = self.size;
        let (area, matrix) = match self.rotation.rem_euclid(360) {
            90 => ([0., 0., height, width], [0., 1., -1., 0., width, 0.]),
            180 => ([0., 0., width, height], [-1., 0., 0., -1., width, height]),
            270 => ([0., 0., height, width], [0., -1., 1., 0., 0., height]),
            _ => ([0., 0., width, height], [1., 0., 0., 1., 0., 0.]),
        };
        let mut canvas = Canvas::default();
        self.decorate(&mut canvas, area);
        self.body(&mut canvas, area, faces)?;
        if canvas.content.is_empty() && canvas.skipped == 0 {
            return Ok(None);
        }
        Ok(Some(Appearance {
            content: canvas.content.into_bytes(),
            fonts: canvas.fonts,
            bbox: area,
            matrix,
            skipped: canvas.skipped,
        }))
    }

    fn decorate(&self, canvas: &mut Canvas, area: Area) {
        let width = self.border_width;
        let shape = |canvas: &mut Canvas, area: Area| match self.outline {
            Outline::Rectangle => canvas.rectangle(area),
            Outline::Ellipse => canvas.ellipse(area),
        };
        if !self.background.is_empty() {
            canvas.op(&[], "q");
            if canvas.fill(&self.background) {
                shape(canvas, area);
                canvas.op(&[], "f");
            }
            canvas.op(&[], "Q");
        }
        if width <= 0. {
            return;
        }
        let rectangular = self.outline == Outline::Rectangle;
        // 立體邊框的陰影不需要邊框顏色。
        let shades = match self.border_style {
            BorderStyle::Beveled if rectangular => Some([1., 0.5]),
            BorderStyle::Inset if rectangular => Some([0.5, 0.75]),
            _ => None,
        };
        if self.border.is_empty() && (shades.is_none() || self.background.is_empty()) {
            return;
        }
        canvas.op(&[], "q");
        if let Some([light, dark]) = shades {
            let [l, b, r, t] = inset(area, width);
            let [il, ib, ir, it] = inset(area, 2. * width);
            canvas.op(&[light], "g");
            canvas.polygon(&[[l, b], [l, t], [r, t], [ir, it], [il, it], [il, ib]]);
            canvas.op(&[dark], "g");
            canvas.polygon(&[[r, t], [r, b], [l, b], [il, ib], [ir, ib], [ir, it]]);
        }
        if canvas.stroke(&self.border) {
            canvas.op(&[width], "w");
            if let BorderStyle::Dashed(dash) = &self.border_style {
                let dash: Vec<_> = dash.iter().map(|&value| number(value)).collect();
                let _ = writeln!(canvas.content, "[{}] 0 d", dash.join(" "));
            }
            if self.border_style == BorderStyle::Underline && rectangular {
                let [l, b, r, _] = area;
                canvas.op(&[l, b + width / 2.], "m");
                canvas.op(&[r, b + width / 2.], "l");
            } else {
                shape(canvas, inset(area, width / 2.));
            }
            canvas.op(&[], "S");
        }
        canvas.op(&[], "Q");
    }

    fn body(&self, canvas: &mut Canvas, area: Area, faces: &mut dyn Faces) -> Result<()> {
        let frame = self.frame();
        let clip = inset(area, frame);
        if clip[2] <= clip[0] || clip[3] <= clip[1] {
            return Ok(());
        }
        let start = canvas.content.len();
        canvas.content.push_str("/Tx BMC\n");
        canvas.op(&[], "q");
        canvas.rectangle(clip);
        canvas.op(&[], "W");
        canvas.op(&[], "n");
        let head = canvas.content.len();
        // 文字與邊框之間另留一個邊框的寬度，至少一點。
        let padding = self.border_width.max(1.);
        let text = [clip[0] + padding, clip[1], clip[2] - padding, clip[3]];
        match &self.body {
            Body::Empty => {}
            Body::Line(value) => self.line(canvas, text, value, faces)?,
            Body::Paragraphs(value) => {
                let text = [text[0], clip[1] + padding, text[2], clip[3] - padding];
                self.paragraphs(canvas, text, value, faces)?;
            }
            Body::Comb(value, cells) => self.comb(canvas, area, value, *cells, faces)?,
            Body::Mark(mark) => self.mark(canvas, clip, *mark),
            Body::Options(items) => self.options(canvas, clip, text, items, faces)?,
        }
        if canvas.content.len() == head {
            canvas.content.truncate(start);
            return Ok(());
        }
        canvas.op(&[], "Q");
        canvas.content.push_str("EMC\n");
        Ok(())
    }

    /// 沒有指定顏色時為黑色。
    fn text_color(&self, canvas: &mut Canvas) {
        if !canvas.fill(&self.color) {
            canvas.op(&[0.], "g");
        }
    }

    #[expect(clippy::many_single_char_names, reason = "矩形的四邊與基線座標")]
    fn mark(&self, canvas: &mut Canvas, [l, b, r, t]: Area, mark: Mark) {
        let (width, height) = (r - l, t - b);
        // 符號的上下緣大約是字身的 0.705 與 -0.014。
        let (low, high) = (-0.014, 0.705);
        let size = if self.font_size > 0. {
            self.font_size
        } else {
            // 單選按鈕的圓點占一半，其他符號留下少許空白。
            let ratio = match (mark, self.outline) {
                (Mark::Circle, Outline::Ellipse) => 0.5,
                (Mark::Circle, Outline::Rectangle) => 0.65,
                _ => 0.8,
            };
            ratio * (width / mark.width()).min(height / (high - low))
        };
        let x = f64::midpoint(l, r) - mark.width() * size / 2.;
        let y = f64::midpoint(b, t) - f64::midpoint(low, high) * size;
        canvas.op(&[], "BT");
        self.text_color(canvas);
        canvas.font(Resource::Dingbats, size);
        canvas.op(&[x, y], "Td");
        let _ = writeln!(canvas.content, "<{:02X}> Tj", mark.code());
        canvas.op(&[], "ET");
    }
}

#[cfg(test)]
mod tests;
