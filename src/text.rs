//! 頁面文字：逐字座標、搜尋、選取與反白。
//!
//! 以 [`Reader::page_text`](crate::reader::Reader::page_text) 取得 [`PageText`]。
//!
//! # 座標
//!
//! 座標以頁面左上角為原點，向右向下遞增，單位為 pt，已套用裁切框、`UserUnit` 與頁面旋轉。
//! 換算成 JPG 的像素時，請使用圖片的實際大小，見 [`PageText::to_pixels`]。
//!
//! # 範圍
//!
//! 範圍是 [`PageText::chars`] 的索引，每個索引是一個 Unicode 純量，不是位元組，也不是 UTF-16 單位。
//! 使用 UTF-16 位置的介面請以 [`char::len_utf16`] 累加換算。
//!
//! # Examples
//!
//! 使用者在 1200 × 1600 像素的頁面圖片上拖曳時，取得選取的文字與反白的位置：
//!
//! ```
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::reader::Reader;
//! use stardust_sea_pdf::text::Options;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let pdf = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! let cancel = AtomicBool::new(false);
//! let mut reader = Reader::open(pdf, None, &cancel)?;
//! let page = reader.page_text(1, &Options::default())?;
//! let [width, height] = page.size();
//! let to_page = |x: f64, y: f64| [x / 1200. * width, y / 1600. * height];
//! if let Some(selected) = page.select(to_page(0., 0.), to_page(1200., 1600.)) {
//!     println!("{}", selected.text);
//!     for quad in &selected.quads {
//!         println!("{:?}", quad.0.map(|corner| page.to_pixels(corner, [1200, 1600])));
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::ops::Range;

/// 文字的來源，見 [`Char::source`]。
#[doc(inline)]
pub use stardust_sea_pdf_engine::Mapping;

use crate::PageWarning;

mod order;
mod project;
mod search;

pub(crate) use project::project;
pub use search::{Query, QueryTooLong};

/// 取文字的設定。
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// 是否包含看不見的文字，預設包含。
    pub invisible: Invisible,
    /// 保留給日後的欄位，請勿使用。
    #[doc(hidden)]
    pub __more: (),
}

/// 是否包含看不見的文字，例如掃描檔的辨識文字。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Invisible {
    /// 包含，並以 [`Char::visible`] 標示。
    #[default]
    Include,
    /// 不包含，也不計入 [`PageText::unmapped`]。
    Exclude,
}

/// 四邊形的四個角，依書寫方向排列：起點上方、終點上方、終點下方、起點下方。
///
/// 直排的「上方」是右側。旋轉的文字得到旋轉的四邊形。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad(pub [[f64; 2]; 4]);

impl Quad {
    /// 外接矩形 `[左, 上, 右, 下]`。
    #[must_use]
    pub fn bounds(&self) -> [f64; 4] {
        let first = self.0[0];
        let start = [first[0], first[1], first[0], first[1]];
        self.0.iter().fold(start, |bounds, point| {
            [
                bounds[0].min(point[0]),
                bounds[1].min(point[1]),
                bounds[2].max(point[0]),
                bounds[3].max(point[1]),
            ]
        })
    }

    fn center(&self) -> [f64; 2] {
        [0, 1].map(|axis| self.0.iter().map(|point| point[axis]).sum::<f64>() / 4.)
    }

    /// 點到四邊形的距離，在內部時為零。
    fn distance(&self, point: [f64; 2]) -> f64 {
        let mut nearest = f64::INFINITY;
        let (mut left, mut right) = (false, false);
        for (index, &start) in self.0.iter().enumerate() {
            let end = self.0[(index + 1) % 4];
            let edge = minus(end, start);
            let offset = minus(point, start);
            let side = edge[0] * offset[1] - edge[1] * offset[0];
            left |= side < 0.;
            right |= side > 0.;
            let length = dot(edge, edge);
            let along = if length > 0. {
                (dot(edge, offset) / length).clamp(0., 1.)
            } else {
                0.
            };
            let gap = [offset[0] - along * edge[0], offset[1] - along * edge[1]];
            nearest = nearest.min(gap[0].hypot(gap[1]));
        }
        // 都在同一側表示在內部。退化成線段的四邊形只看距離。
        if left == right { nearest } else { 0. }
    }
}

fn minus(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// 一個字元。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Char {
    /// 字元。
    pub ch: char,
    /// 字身的範圍，不是墨色的範圍。
    pub quad: Quad,
    /// 基線上的起點。直排在字身中央。
    pub origin: [f64; 2],
    /// 書寫方向的單位向量。橫排為 `[1, 0]`，直排為 `[0, 1]`。
    pub direction: [f64; 2],
    /// 字級，單位為 pt，已套用縮放與 `UserUnit`。
    pub size: f64,
    /// 文字的來源。補上的空白與換行為 [`Mapping::Generated`]。
    pub source: Mapping,
    /// 看得見。辨識文字、被蓋住或在裁切範圍外的文字為 `false`。
    pub visible: bool,
}

impl Char {
    /// 依位置補上的空白或換行，檔案中沒有這個字元。
    #[must_use]
    pub fn is_generated(&self) -> bool {
        self.source == Mapping::Generated
    }
}

/// 一段文字與它的反白範圍。
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Span {
    /// [`PageText::chars`] 的索引範圍。
    pub range: Range<usize>,
    /// 範圍內的文字。
    pub text: String,
    /// 反白的四邊形，同一行相鄰的文字合併。
    pub quads: Vec<Quad>,
}

/// 離座標最近的字元。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Nearest {
    /// [`PageText::chars`] 的索引。
    pub index: usize,
    /// 游標的位置。座標未過字元中線時在它之前，否則在它之後。
    pub caret: usize,
    /// 與字身的距離，單位為 pt。在字身內時為零。
    pub distance: f64,
}

/// 一頁的文字，依閱讀順序排列。
#[derive(Debug, Clone)]
pub struct PageText {
    number: usize,
    size: [f64; 2],
    chars: Vec<Char>,
    /// 各字元所在的行片段。
    lines: Vec<usize>,
    unmapped: usize,
    warnings: Vec<PageWarning>,
}

impl PageText {
    /// 由 1 起算的頁碼。
    #[must_use]
    pub fn number(&self) -> usize {
        self.number
    }

    /// 頁面的寬與高，單位為 pt。
    #[must_use]
    pub fn size(&self) -> [f64; 2] {
        self.size
    }

    /// 所有字元，含補上的空白與換行。
    #[must_use]
    pub fn chars(&self) -> &[Char] {
        &self.chars
    }

    /// 沒有 Unicode 對照而沒有列出的字數。排除看不見的文字時不含看不見的字。
    #[must_use]
    pub fn unmapped(&self) -> usize {
        self.unmapped
    }

    /// 讀取這一頁時略過的內容。
    #[must_use]
    pub fn warnings(&self) -> &[PageWarning] {
        &self.warnings
    }

    /// 整頁的純文字，以 `\n` 換行。
    #[must_use]
    pub fn text(&self) -> String {
        self.text_in(0..self.chars.len())
    }

    /// 範圍內的文字。超出的部分略過。
    #[must_use]
    pub fn text_in(&self, range: Range<usize>) -> String {
        self.slice(&range).iter().map(|found| found.ch).collect()
    }

    /// 依閱讀順序列出符合的文字，結果不重疊。規則見 [`Query`]。
    pub fn find<'t>(&'t self, query: &'t Query) -> impl Iterator<Item = Span> + 't {
        query.matches(&self.chars).map(|range| self.span(range))
    }

    /// 範圍的反白四邊形。同一行內方向相同的文字合併，行尾的空白與換行不計。
    #[must_use]
    pub fn quads(&self, range: Range<usize>) -> Vec<Quad> {
        let start = range.start.min(self.chars.len());
        let chars = self.slice(&range);
        let lines = &self.lines[start..start + chars.len()];
        let blank = chars.iter().all(|found| found.ch.is_whitespace());
        let mut quads = Vec::new();
        let mut first = 0;
        for index in 1..=chars.len() {
            let joined = index < chars.len()
                && lines[index] == lines[first]
                && dot(chars[index].direction, chars[index - 1].direction) > order::PARALLEL;
            if joined {
                continue;
            }
            let part = &chars[first..index];
            first = index;
            // 只選取空白時，檔案原有的空白仍可反白。
            let keep = |found: &Char| !found.ch.is_whitespace() || (blank && !found.is_generated());
            let from = part.iter().position(keep);
            let to = part.iter().rposition(keep);
            if let (Some(from), Some(to)) = (from, to) {
                quads.push(merged(&part[from..=to]));
            }
        }
        quads
    }

    /// 離座標最近的字元。沒有文字時為 `None`。
    #[must_use]
    pub fn nearest(&self, point: [f64; 2]) -> Option<Nearest> {
        let mut found: Option<(usize, f64)> = None;
        for (index, char) in self.chars.iter().enumerate() {
            if char.is_generated() {
                continue;
            }
            let distance = char.quad.distance(point);
            if found.is_none_or(|(_, known)| distance < known) {
                found = Some((index, distance));
            }
        }
        let (index, distance) = found?;
        let char = &self.chars[index];
        let is_after = dot(minus(point, char.quad.center()), char.direction) > 0.;
        let mut caret = index;
        if is_after {
            caret += 1;
            // 附加符號與前面的字元不可分開。
            while self
                .chars
                .get(caret)
                .is_some_and(|next| crate::extract::rust::combining(next.ch))
            {
                caret += 1;
            }
        }
        Some(Nearest {
            index,
            caret,
            distance,
        })
    }

    /// 由起點與終點選取文字。兩點對調時結果相同，沒有文字時為 `None`。
    ///
    /// 範圍以兩點的游標位置為界，因此起點與終點在同一個字元的同一側時是空的。
    #[must_use]
    pub fn select(&self, from: [f64; 2], to: [f64; 2]) -> Option<Span> {
        let (a, b) = (self.nearest(from)?.caret, self.nearest(to)?.caret);
        Some(self.span(a.min(b)..a.max(b)))
    }

    /// 將顯示座標換算成頁面圖片的像素。`image` 是圖片的寬與高。
    #[must_use]
    pub fn to_pixels(&self, point: [f64; 2], image: [u32; 2]) -> [f64; 2] {
        [0, 1].map(|axis| point[axis] * f64::from(image[axis]) / self.size[axis])
    }

    fn span(&self, range: Range<usize>) -> Span {
        Span {
            text: self.text_in(range.clone()),
            quads: self.quads(range.clone()),
            range,
        }
    }

    fn slice(&self, range: &Range<usize>) -> &[Char] {
        let end = range.end.min(self.chars.len());
        &self.chars[range.start.min(end)..end]
    }
}

/// 涵蓋同一行所有字元的四邊形，兩端沿用字元的傾斜。
fn merged(chars: &[Char]) -> Quad {
    let [first] = chars else {
        let direction = chars[0].direction;
        let under = [-direction[1], direction[0]];
        let edge = |corner: usize, axis: [f64; 2], pick: fn(f64, f64) -> f64| {
            let values = chars.iter().map(|found| dot(found.quad.0[corner], axis));
            values.reduce(pick).unwrap_or_default()
        };
        let top = edge(0, under, f64::min).min(edge(1, under, f64::min));
        let bottom = edge(2, under, f64::max).max(edge(3, under, f64::max));
        let corners = [
            (edge(0, direction, f64::min), top),
            (edge(1, direction, f64::max), top),
            (edge(2, direction, f64::max), bottom),
            (edge(3, direction, f64::min), bottom),
        ];
        return Quad(corners.map(|(along, across)| {
            [0, 1].map(|axis| along * direction[axis] + across * under[axis])
        }));
    };
    first.quad
}

#[cfg(test)]
mod tests;
