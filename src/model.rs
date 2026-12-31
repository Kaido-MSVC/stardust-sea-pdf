//! 頁面資料與版面模型。座標單位為 pt，原點在頁面左上角，y 向下。

use std::sync::Arc;

/// 左上角與右下角座標組成的矩形。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    /// 由任意兩個對角建立，自動排序座標。
    pub(crate) fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Rect {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    /// 寬度。
    pub(crate) fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    /// 高度。
    pub(crate) fn height(&self) -> f32 {
        self.y1 - self.y0
    }

    /// 面積。
    pub(crate) fn area(&self) -> f32 {
        self.width() * self.height()
    }

    /// 中心的 x 座標。
    pub(crate) fn cx(&self) -> f32 {
        f32::midpoint(self.x0, self.x1)
    }

    /// 中心的 y 座標。
    pub(crate) fn cy(&self) -> f32 {
        f32::midpoint(self.y0, self.y1)
    }

    /// 同時包含兩者的最小矩形。
    #[must_use]
    pub(crate) fn union(&self, o: &Rect) -> Rect {
        Rect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }

    /// 點是否落在矩形內。
    pub(crate) fn contains_point(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
    /// 兩矩形是否相交（含 `pad` 容差）
    pub(crate) fn intersects(&self, o: &Rect, pad: f32) -> bool {
        self.x0 - pad <= o.x1
            && o.x0 - pad <= self.x1
            && self.y0 - pad <= o.y1
            && o.y0 - pad <= self.y1
    }

    /// 四邊向外擴張。
    #[must_use]
    pub(crate) fn expand(&self, pad: f32) -> Rect {
        Rect::new(self.x0 - pad, self.y0 - pad, self.x1 + pad, self.y1 + pad)
    }

    /// 完整包含另一個矩形（含 `pad` 容差）。
    pub(crate) fn contains(&self, o: &Rect, pad: f32) -> bool {
        self.x0 - pad <= o.x0
            && self.y0 - pad <= o.y0
            && self.x1 + pad >= o.x1
            && self.y1 + pad >= o.y1
    }
}

/// 一個字元及其位置與樣式。
#[derive(Debug, Clone, PartialEq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "粗斜體、底線及空白為彼此獨立的呈現屬性"
)]
pub(crate) struct Glyph {
    pub ch: char,
    pub bbox: Rect,
    pub baseline: f32,
    pub size: f32,
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub color: [u8; 3],
    /// PDF 中此字元前有明確的空白字元
    pub space_before: bool,
    /// 字元下方有底線（填空欄位的底線以加底線的全形空白表示）
    pub underline: bool,
    pub strike: bool,
    /// 文字底色。
    pub shade: Option<[u8; 3]>,
    /// 外部連結。
    pub link: Option<Arc<str>>,
    /// 行內圖片下緣高於基線的距離。
    pub raise: f32,
    /// 行內圖片，指向 [`PageData::figures`]。
    pub figure: Option<usize>,
}

/// 圖上的一行可編輯文字。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Label {
    /// 旋轉前的範圍，以中心為軸旋轉。
    pub bbox: Rect,
    /// 順時針角度。
    pub angle: f32,
    pub runs: Vec<Run>,
}

/// 圖片與文字的相對關係。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Placement {
    /// 自成一段。
    #[default]
    Flow,
    /// 排在文字行內。
    Inline,
    /// 固定在頁面座標，文字繞過。
    Beside,
    /// 固定在頁面座標，位於文字後方。
    Behind,
    /// 固定在頁面座標，位於文字前方。
    Front,
}

/// 圖片與圖上的文字。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Figure {
    pub bbox: Rect,
    /// [`Prepared::pictures`](crate::convert::Prepared::pictures) 的索引。只有文字時為 `None`。
    pub picture: Option<usize>,
    pub labels: Vec<Label>,
    pub placement: Placement,
    /// 固定在頁面座標的文字框，內容為段落與分隔線。有內容時沒有圖片與標籤。
    pub blocks: Vec<Block>,
}

/// 水平或垂直的線段（表格框線候選）
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Ruling {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub line: Line,
}

/// 線條的粗細與顏色。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Line {
    /// 寬度（pt）。
    pub width: f32,
    pub color: [u8; 3],
}

impl Default for Line {
    fn default() -> Self {
        Self {
            width: 0.5,
            color: [0; 3],
        }
    }
}

impl Ruling {
    /// 水平線，兩端自動排序。
    pub(crate) fn horizontal(y: f32, xa: f32, xb: f32) -> Self {
        Ruling {
            x0: xa.min(xb),
            y0: y,
            x1: xa.max(xb),
            y1: y,
            line: Line::default(),
        }
    }

    /// 垂直線，兩端自動排序。
    pub(crate) fn vertical(x: f32, ya: f32, yb: f32) -> Self {
        Ruling {
            x0: x,
            y0: ya.min(yb),
            x1: x,
            y1: ya.max(yb),
            line: Line::default(),
        }
    }

    /// 指定粗細與顏色。
    #[must_use]
    pub(crate) fn styled(self, line: Line) -> Self {
        Self { line, ..self }
    }

    /// 水平延伸是否大於垂直延伸。
    pub(crate) fn is_horizontal(&self) -> bool {
        (self.y1 - self.y0).abs() < (self.x1 - self.x0).abs()
    }

    /// 涵蓋的範圍，不含線寬。
    pub(crate) fn bbox(&self) -> Rect {
        Rect::new(self.x0, self.y0, self.x1, self.y1)
    }
}

/// 版面分析前的頁面內容。
#[derive(Debug, Clone, Default)]
pub(crate) struct PageData {
    pub width: f32,
    pub height: f32,
    pub glyphs: Vec<Glyph>,
    /// 表格框線。
    pub rulings: Vec<Ruling>,
    /// 文字底線與填空欄。
    pub underlines: Vec<Ruling>,
    /// 段落之間的水平分隔線。
    pub rules: Vec<Ruling>,
    /// 非白色的填色矩形（表格網底）
    pub fills: Vec<(Rect, [u8; 3])>,
    pub figures: Vec<Figure>,
}

// ---- 版面分析結果 ----

/// 段落對齊方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

/// [`Run`] 代表的內容。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum RunKind {
    #[default]
    Text,
    /// 定位點。有值時為下一段文字在頁面上的起點（pt）。
    Tab(Option<f32>),
    /// 目前頁碼。`text` 為第一頁的值。
    PageNumber,
    /// 尚未取出的行內圖片，指向 [`PageData::figures`]。只在分析期間存在。
    Inline(usize),
    Figure(Box<Figure>),
}

/// 樣式相同的一段文字。
#[derive(Debug, Clone, PartialEq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "粗斜體、底線及刪除線為彼此獨立的呈現屬性"
)]
pub(crate) struct Run {
    pub kind: RunKind,
    /// 定位點與圖片為空字串。
    pub text: String,
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// 基線高於整行的距離，上標為正。
    pub raise: f32,
    pub color: [u8; 3],
    pub shade: Option<[u8; 3]>,
    /// 外部連結，只含 http、https 與 mailto。
    pub link: Option<Arc<str>>,
}

impl Run {
    /// 此 Run 代表一個定位點。
    pub(crate) fn is_tab(&self) -> bool {
        matches!(self.kind, RunKind::Tab(_))
    }

    /// 樣式與種類相同，文字可以合併。
    pub(crate) fn joins(&self, other: &Run) -> bool {
        self.kind == RunKind::Text
            && other.kind == RunKind::Text
            && self.font == other.font
            && (self.size - other.size).abs() < 0.6
            && self.bold == other.bold
            && self.italic == other.italic
            && self.underline == other.underline
            && self.strike == other.strike
            && (self.raise - other.raise).abs() < 0.3
            && self.color == other.color
            && self.shade == other.shade
            && self.link == other.link
    }
}

/// 清單項目的標記。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Marker {
    Bullet(char),
    /// 阿拉伯數字與其後的符號，例如 `1.`。
    Number {
        value: u32,
        suffix: char,
    },
}

/// 清單項目。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ListItem {
    /// 文件內的清單編號，由 0 起算。相同者為同一清單。
    pub list: usize,
    pub marker: Marker,
    /// 標記的字元數。
    pub(crate) chars: usize,
    /// 標記之後的文字在頁面上的 x 座標。
    pub(crate) text_x: Option<f32>,
}

/// 一個段落。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Paragraph {
    pub runs: Vec<Run>,
    pub align: Align,
    /// 1..=3 表示標題層級
    pub heading: Option<u8>,
    /// 左縮排（pt，相對於所在欄/儲存格左緣）
    pub indent_left: f32,
    /// 首行縮排（pt，可為負值表示凸排）
    pub indent_first: f32,
    /// 段前距（pt）
    pub space_before: f32,
    /// 段後距（pt）
    pub space_after: f32,
    /// 固定行高（pt）。`None` 時依內容決定。
    pub line_height: Option<f32>,
    /// 主要字級（pt）
    pub size: f32,
    /// 清單項目的標記，不包含在 `runs` 內。
    pub list: Option<ListItem>,
    /// PDF 中的行數、首行基線與末行基線。
    pub lines: usize,
    pub baselines: [f32; 2],
    /// 所在欄或儲存格的左右邊界在頁面上的 x 座標。
    pub origin: f32,
    pub right: f32,
    /// 各行在頁面上的寬度，供判斷是否跨頁接續。
    pub reach: Reach,
}

/// 段落各行的水平範圍（pt）。沒有資料時都是零。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Reach {
    /// 第一行第一個詞的寬度。
    pub first_word: f32,
    /// 最寬一行的寬度。
    pub widest: f32,
    /// 最後一行的寬度與右緣。
    pub last_width: f32,
    pub last_right: f32,
    /// 最後一行以外的最大右緣，只有一行時為 `None`。
    pub others_right: Option<f32>,
}

impl Paragraph {
    /// 串接所有文字，定位點以 `\t` 表示，不含清單標記與圖片。
    pub(crate) fn text(&self) -> String {
        self.runs
            .iter()
            .map(|r| if r.is_tab() { "\t" } else { r.text.as_str() })
            .collect()
    }

    /// 沒有文字、定位點與圖片。
    pub(crate) fn is_blank(&self) -> bool {
        self.runs
            .iter()
            .all(|r| r.kind == RunKind::Text && r.text.trim().is_empty())
    }
}

/// 表格儲存格的垂直合併狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum VMerge {
    #[default]
    None,
    Restart,
    Continue,
}

/// 儲存格四邊的框線。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Borders {
    pub top: Option<Line>,
    pub right: Option<Line>,
    pub bottom: Option<Line>,
    pub left: Option<Line>,
}

/// 表格儲存格。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Cell {
    pub col_span: usize,
    pub vmerge: VMerge,
    pub shading: Option<[u8; 3]>,
    pub valign_center: bool,
    pub borders: Borders,
    pub paragraphs: Vec<Paragraph>,
}

/// 表格列。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Row {
    pub height: f32,
    pub cells: Vec<Cell>,
}

/// 表格。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Table {
    pub bbox: Rect,
    pub col_widths: Vec<f32>,
    pub rows: Vec<Row>,
    /// 跨頁時重複的標題列數。
    pub header_rows: usize,
    /// 與前一個區塊的距離（pt），前方為段落時已計入該段落。
    pub space_before: f32,
}

/// 段落之間的水平分隔線。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Separator {
    pub ruling: Ruling,
    pub space_before: f32,
}

/// 頁面上的一個區塊。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Block {
    Paragraph(Paragraph),
    Table(Table),
    Separator(Separator),
}

/// 一頁分析後的版面。
#[derive(Debug, Clone, Default)]
pub(crate) struct PageLayout {
    pub width: f32,
    pub height: f32,
    /// 內容區域（用於推算頁邊界）
    pub content: Rect,
    pub blocks: Vec<Block>,
    /// 固定在頁面座標的圖片與文字，依繪製順序排列。
    pub floats: Vec<Figure>,
    /// 開頭接續上一頁的段落或表格，前面不分頁。
    pub continues: bool,
    pub header: Vec<Paragraph>,
    pub footer: Vec<Paragraph>,
    /// 頁首底端與頁尾頂端的 y 座標。
    pub header_bottom: f32,
    pub footer_top: f32,
    /// 頁尾或頁首的頁碼。
    pub number: Option<u32>,
    /// 最後一段的末行右側還空出的寬度。沒有其他文字可供比較時為 `None`。
    pub slack: Option<f32>,
}
