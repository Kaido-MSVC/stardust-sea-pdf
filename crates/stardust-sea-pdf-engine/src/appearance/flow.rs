//! 文字的字級、換行與位置。

use std::fmt::Write as _;

use super::{Align, Area, BODY_SIZES, Canvas, Faces, Glyph, Resource, SELECTED, SIZES, Widget};
use crate::Result;

/// 一個字與它的字形。
#[derive(Debug, Clone, Copy)]
struct Letter {
    ch: char,
    glyph: Glyph,
}

/// 已選好字型的文字。
struct Letters {
    items: Vec<Letter>,
    /// 所用字型中最高的上緣與最低的下緣，以字身為 1。
    extent: [f64; 2],
}

/// 行高的合理範圍，字型沒有提供或明顯錯誤時採用。
const EXTENT: [f64; 2] = [0.75, -0.25];
/// 最小的行高，等於 Arial 的行高。字型的上下緣常只含字母，直接相加會使各行相黏。
const LEADING: f64 = 1.117;

impl Letters {
    fn height(&self) -> f64 {
        self.extent[0] - self.extent[1]
    }

    fn include(&mut self, faces: &dyn Faces, face: usize) {
        let [up, down] = faces.extent(face);
        let usable = up > 0. && down <= 0. && (0.5..=3.).contains(&(up - down));
        let [up, down] = if usable { [up, down] } else { EXTENT };
        let spare = (LEADING - (up - down)).max(0.);
        let [up, down] = [up + 0.8 * spare, down - 0.2 * spare];
        self.extent = [self.extent[0].max(up), self.extent[1].min(down)];
    }

    /// 選出每個字的字型。`\n` 只用來分段，不需要字型。
    fn of(text: &str, canvas: &mut Canvas, faces: &mut dyn Faces) -> Result<Self> {
        let mut letters = Self {
            items: Vec::new(),
            extent: [f64::MIN, f64::MAX],
        };
        let blank = Glyph {
            face: 0,
            code: [0; 4],
            length: 0,
            width: 0.,
        };
        for ch in text.chars() {
            let glyph = match ch {
                '\n' => Some(blank),
                ch => faces.glyph(ch)?,
            };
            if let Some(glyph) = glyph {
                letters.items.push(Letter { ch, glyph });
                if ch != '\n' {
                    letters.include(faces, glyph.face);
                }
            } else {
                canvas.skipped += 1;
            }
        }
        if letters.extent[0] < letters.extent[1] {
            letters.include(faces, 0);
        }
        Ok(letters)
    }
}

fn width(letters: &[Letter]) -> f64 {
    letters.iter().map(|letter| letter.glyph.width).sum()
}

/// 級距中符合條件的最大字級，都不符合時為最小的字級。
fn largest(sizes: &[f64], fits: impl Fn(f64) -> bool) -> f64 {
    let smallest = sizes.first().copied().unwrap_or(4.);
    let found = sizes.iter().rev().copied().find(|&size| fits(size));
    found.unwrap_or(smallest)
}

/// 換行視為空白，去掉其他控制字元。
fn single(text: &str) -> String {
    let text = text.replace("\r\n", " ");
    text.chars()
        .map(|ch| if ch.is_whitespace() { ' ' } else { ch })
        .filter(|ch| !ch.is_control())
        .collect()
}

/// 換行統一為 `\n`，去掉其他控制字元。
fn lines(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|ch| match ch {
            '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
            '\t' => ' ',
            ch => ch,
        })
        .filter(|&ch| ch == '\n' || !ch.is_control())
        .collect()
}

/// 可在前後換行的中日韓文字與全形標點。
fn is_wide(ch: char) -> bool {
    matches!(ch,
        '\u{2E80}'..='\u{A4CF}' | '\u{AC00}'..='\u{D7A3}' | '\u{F900}'..='\u{FAFF}'
        | '\u{FE30}'..='\u{FE4F}' | '\u{FF00}'..='\u{FFEF}' | '\u{20000}'..='\u{3FFFF}')
}

/// 不能出現在行首的標點。
fn is_closing(ch: char) -> bool {
    "、。，．・：；？！）」』】》〉〕｝”’…,.!?:;)]}%".contains(ch)
}

/// 不能出現在行尾的標點。
fn is_opening(ch: char) -> bool {
    "（「『【《〈〔｛“‘([{$".contains(ch)
}

fn can_break(before: char, after: char) -> bool {
    if after == ' ' || is_closing(after) || is_opening(before) {
        return false;
    }
    matches!(before, ' ' | '-') || is_wide(before) || is_wide(after)
}

/// 依寬度分行。`limit` 以字身為 1。行尾的空白保留但不計寬度。
fn wrap(letters: &[Letter], limit: f64) -> Vec<&[Letter]> {
    let mut output = Vec::new();
    for paragraph in letters.split(|letter| letter.ch == '\n') {
        let (mut start, mut candidate, mut used) = (0, None, 0.);
        let mut index = 0;
        while let Some(letter) = paragraph.get(index) {
            if index > start && can_break(paragraph[index - 1].ch, letter.ch) {
                candidate = Some(index);
            }
            used += letter.glyph.width;
            if used > limit && letter.ch != ' ' && index > start {
                // 一行放不下的長字由目前的位置斷開。
                let end = candidate.take().unwrap_or(index);
                output.push(&paragraph[start..end]);
                (start, index, used) = (end, end, 0.);
                continue;
            }
            index += 1;
        }
        output.push(&paragraph[start..]);
    }
    output
}

impl Canvas {
    /// 由 `origin` 開始顯示一行，不換字型的部分合併成一個字串。
    fn show(&mut self, letters: &[Letter], size: f64, origin: [f64; 2]) {
        if letters.is_empty() {
            return;
        }
        self.op(&[], "BT");
        self.op(&origin, "Td");
        for run in letters.chunk_by(|a, b| a.glyph.face == b.glyph.face) {
            self.font(Resource::Face(run[0].glyph.face), size);
            self.content.push('<');
            for byte in run.iter().flat_map(|letter| letter.glyph.code()) {
                let _ = write!(self.content, "{byte:02X}");
            }
            self.content.push_str("> Tj\n");
        }
        self.op(&[], "ET");
    }
}

impl Widget {
    /// 使文字在 `bottom` 與 `top` 之間垂直置中的基線。
    fn centered(bottom: f64, top: f64, extent: [f64; 2], size: f64) -> f64 {
        f64::midpoint(bottom, top) - f64::midpoint(extent[0], extent[1]) * size
    }

    #[expect(clippy::many_single_char_names, reason = "矩形的四邊與基線座標")]
    pub(super) fn line(
        &self,
        canvas: &mut Canvas,
        [l, b, r, t]: Area,
        text: &str,
        faces: &mut dyn Faces,
    ) -> Result<()> {
        let letters = Letters::of(&single(text), canvas, faces)?;
        if letters.items.is_empty() {
            return Ok(());
        }
        let total = width(&letters.items);
        let size = if self.font_size > 0. {
            self.font_size
        } else {
            largest(&SIZES, |size| {
                size * letters.height() <= t - b && size * total <= r - l
            })
        };
        let x = l + self.align.offset(r - l - total * size);
        let y = Self::centered(b, t, letters.extent, size);
        self.text_color(canvas);
        canvas.show(&letters.items, size, [x, y]);
        Ok(())
    }

    #[expect(clippy::many_single_char_names, reason = "矩形的四邊與基線座標")]
    pub(super) fn paragraphs(
        &self,
        canvas: &mut Canvas,
        [l, b, r, t]: Area,
        text: &str,
        faces: &mut dyn Faces,
    ) -> Result<()> {
        let letters = Letters::of(&lines(text), canvas, faces)?;
        let room = r - l;
        if letters.items.is_empty() || room <= 0. {
            return Ok(());
        }
        let leading = letters.height();
        let size = if self.font_size > 0. {
            self.font_size
        } else {
            largest(&SIZES[..BODY_SIZES], |size| {
                let mut top = t;
                // 不必排完放不下的部分。
                wrap(&letters.items, room / size).iter().all(|_| {
                    top -= size * leading;
                    top >= b
                })
            })
        };
        self.text_color(canvas);
        let mut y = t - letters.extent[0] * size;
        for line in wrap(&letters.items, room / size) {
            // 整行都在範圍之下，後面的也看不見。
            if y + letters.extent[0] * size < b {
                break;
            }
            let blanks = line.iter().rev().take_while(|letter| letter.ch == ' ');
            let visible = &line[..line.len() - blanks.count()];
            let x = l + self.align.offset(room - width(visible) * size);
            canvas.show(visible, size, [x, y]);
            y -= leading * size;
        }
        Ok(())
    }

    #[expect(clippy::many_single_char_names, reason = "矩形的四邊與基線座標")]
    pub(super) fn comb(
        &self,
        canvas: &mut Canvas,
        [l, b, r, t]: Area,
        text: &str,
        cells: usize,
        faces: &mut dyn Faces,
    ) -> Result<()> {
        let count = f64::from(u32::try_from(cells.max(1)).unwrap_or(u32::MAX));
        let cell = (r - l) / count;
        if !self.border.is_empty() && self.border_width > 0. {
            canvas.op(&[], "q");
            canvas.stroke(&self.border);
            canvas.op(&[self.border_width], "w");
            for index in 1..cells {
                let x = l + cell * position(index);
                canvas.op(&[x, b], "m");
                canvas.op(&[x, t], "l");
            }
            canvas.op(&[], "S");
            canvas.op(&[], "Q");
        }
        let text: String = single(text).chars().take(cells).collect();
        let letters = Letters::of(&text, canvas, faces)?;
        if letters.items.is_empty() {
            return Ok(());
        }
        let frame = self.frame();
        let widest = letters
            .items
            .iter()
            .fold(0., |widest: f64, letter| widest.max(letter.glyph.width));
        let size = if self.font_size > 0. {
            self.font_size
        } else {
            largest(&SIZES, |size| {
                size * letters.height() <= t - b - 2. * frame && size * widest <= cell
            })
        };
        let spare = cells - letters.items.len().min(cells);
        let first = match self.align {
            Align::Left => 0,
            Align::Center => spare / 2,
            Align::Right => spare,
        };
        let y = Self::centered(b, t, letters.extent, size);
        self.text_color(canvas);
        for (index, letter) in letters.items.iter().enumerate() {
            let middle = l + cell * (position(first + index) + 0.5);
            let x = middle - letter.glyph.width * size / 2.;
            canvas.show(std::slice::from_ref(letter), size, [x, y]);
        }
        Ok(())
    }

    pub(super) fn options(
        &self,
        canvas: &mut Canvas,
        [left, bottom, right, top]: Area,
        [l, _, r, _]: Area,
        items: &[(String, bool)],
        faces: &mut dyn Faces,
    ) -> Result<()> {
        let size = if self.font_size > 0. {
            self.font_size
        } else {
            SIZES[BODY_SIZES - 1]
        };
        let mut y = top;
        for (text, selected) in items {
            if y <= bottom {
                break;
            }
            let letters = Letters::of(&single(text), canvas, faces)?;
            let next = y - letters.height() * size;
            if *selected {
                canvas.content.push_str(SELECTED);
                canvas.content.push('\n');
                canvas.rectangle([left, next, right, y]);
                canvas.op(&[], "f");
            }
            self.text_color(canvas);
            let x = l + self.align.offset(r - l - width(&letters.items) * size);
            canvas.show(&letters.items, size, [x, y - letters.extent[0] * size]);
            y = next;
        }
        Ok(())
    }
}

fn position(index: usize) -> f64 {
    f64::from(u32::try_from(index).unwrap_or(u32::MAX))
}
