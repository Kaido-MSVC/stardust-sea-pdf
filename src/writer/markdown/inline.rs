//! 段落內的文字、樣式、連結與圖片。規則與理由見 ADR-029。

use std::io;
use std::ops::Range;
use std::sync::Arc;

use super::Pictures;
use crate::model::{Figure, Label, Run, RunKind};
use crate::writer::invalid;

/// 同一列不同欄位的間隔。HTML 會合併一般空白，全形空白不會。
const FIELD: &str = "\u{3000}\u{3000}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Script {
    #[default]
    Level,
    Above,
    Below,
}

impl Script {
    fn tag(self) -> Option<&'static str> {
        match self {
            Script::Level => None,
            Script::Above => Some("sup"),
            Script::Below => Some("sub"),
        }
    }
}

/// Markdown 能表達的樣式。
#[derive(Debug, Clone, PartialEq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "粗斜體、底線及刪除線為彼此獨立的呈現屬性"
)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    underline: bool,
    script: Script,
    link: Option<Arc<str>>,
}

impl Style {
    fn starred(&self) -> bool {
        self.bold || self.italic
    }

    /// 外層使用標籤。
    fn tagged(&self) -> bool {
        self.underline || self.script != Script::Level
    }

    /// 空白只保留底線與連結。
    fn blank(&self) -> Self {
        Self {
            underline: self.underline,
            link: self.link.clone(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Text(String, Style),
    /// 圖片的索引與顯示寬度（像素）。
    Picture(usize, f32),
}

/// 文字所在的位置，決定需要跳脫的字元。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Paragraph,
    /// 清單標記之後。
    Item,
    Heading,
    /// GFM 表格的儲存格。
    Cell,
}

/// 是否輸出粗體。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Weight {
    Kept,
    /// 標題與表頭本身已是粗體。
    Implied,
}

/// 可寫成 Markdown 或 HTML 的一段內容。
#[derive(Debug, Default)]
pub(super) struct Inline(Vec<Piece>);

impl Inline {
    pub(super) fn new(runs: &[Run], weight: Weight) -> io::Result<Self> {
        let mut pieces = Vec::new();
        collect(&mut pieces, runs, weight)?;
        Ok(Self(tidy(pieces)))
    }

    /// 圖上的文字，各標籤之間分開。
    pub(super) fn labels(labels: &[Label]) -> io::Result<Self> {
        let mut pieces = Vec::new();
        for label in labels {
            push(&mut pieces, FIELD, Style::default());
            collect(&mut pieces, &label.runs, Weight::Kept)?;
        }
        Ok(Self(tidy(pieces)))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn html(&self, pictures: &Pictures<'_>) -> io::Result<String> {
        let mut out = String::new();
        for piece in &self.0 {
            match piece {
                Piece::Picture(index, width) => {
                    out.push_str(&image(pictures, *index, *width)?);
                }
                Piece::Text(text, style) => {
                    let link = style.link.as_deref().map(|link| {
                        let target = destination(link).replace('&', "&amp;");
                        format!("a href=\"{target}\"")
                    });
                    let tags = [
                        link.as_deref(),
                        style.underline.then_some("u"),
                        style.script.tag(),
                        style.strike.then_some("del"),
                        style.bold.then_some("strong"),
                        style.italic.then_some("em"),
                    ];
                    let mut text = escape_html(text);
                    for tag in tags.into_iter().rev().flatten() {
                        text = wrap(tag, &text);
                    }
                    out.push_str(&text);
                }
            }
        }
        Ok(out)
    }

    pub(super) fn markdown(&self, place: Place, pictures: &Pictures<'_>) -> io::Result<String> {
        if let ([Piece::Picture(index, _)], Place::Paragraph) = (self.0.as_slice(), place) {
            return pictures.standing(*index);
        }
        let line = Line::new(&self.0, place);
        let mut out = String::new();
        let mut open: Option<&Arc<str>> = None;
        for (index, span) in line.spans.iter().enumerate() {
            let current = span.style.link.as_ref();
            if open != current {
                close(&mut out, open);
                if current.is_some() {
                    out.push('[');
                }
                open = current;
            }
            if let Some((picture, width)) = span.picture {
                out.push_str(&image(pictures, picture, width)?);
            } else {
                line.span(&mut out, index);
            }
        }
        close(&mut out, open);
        Ok(out)
    }
}

/// 文字之間的圖片。Markdown 的語法不能指定寬度，因此使用標籤。
fn image(pictures: &Pictures<'_>, index: usize, width: f32) -> io::Result<String> {
    let (name, path) = pictures.find(index)?;
    Ok(format!(
        "<img src=\"{path}\" alt=\"{name}\" width=\"{width:.0}\">"
    ))
}

/// 圖片在頁面上的寬度，以每吋 96 像素換算。
fn pixels(figure: &Figure) -> f32 {
    (figure.bbox.width() * 96. / 72.).round().clamp(1., 1e6)
}

fn close(out: &mut String, link: Option<&Arc<str>>) {
    if let Some(link) = link {
        out.extend(["](", &link_target(link), ")"]);
    }
}

/// `tag` 可含屬性。
fn wrap(tag: &str, text: &str) -> String {
    let name = tag.split(' ').next().unwrap_or(tag);
    format!("<{tag}>{text}</{name}>")
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 換行與定位字元改為空白，其他控制字元與非字元沒有可閱讀的內容，略過。
fn clean(text: &str) -> String {
    text.chars()
        .filter_map(|ch| match ch {
            '\t'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => Some(' '),
            '\u{fdd0}'..='\u{fdef}' => None,
            _ if ch.is_control() || u32::from(ch) & 0xfffe == 0xfffe => None,
            _ => Some(ch),
        })
        .collect()
}

fn collect(pieces: &mut Vec<Piece>, runs: &[Run], weight: Weight) -> io::Result<()> {
    let mut tabs = 0_usize;
    for run in runs {
        match &run.kind {
            RunKind::Text | RunKind::PageNumber => {
                let link = run.link.as_ref().filter(|link| allowed(link));
                let style = Style {
                    bold: run.bold && weight == Weight::Kept,
                    italic: run.italic,
                    strike: run.strike,
                    // 連結本身已有底線。
                    underline: run.underline && link.is_none(),
                    script: if run.raise > 0. {
                        Script::Above
                    } else if run.raise < 0. {
                        Script::Below
                    } else {
                        Script::Level
                    },
                    link: link.cloned(),
                };
                push(pieces, &clean(&run.text), style);
            }
            RunKind::Tab(_) => {
                let gap = if tabs == 0 && after_marker(pieces) {
                    " "
                } else {
                    FIELD
                };
                tabs += 1;
                push(pieces, gap, Style::default());
            }
            RunKind::Inline(_) => return Err(invalid("圖片尚未放入版面")),
            RunKind::Figure(figure) => self::figure(pieces, figure, weight)?,
        }
    }
    Ok(())
}

/// 行內圖片與圖上的文字。
fn figure(pieces: &mut Vec<Piece>, figure: &Figure, weight: Weight) -> io::Result<()> {
    let picture = |index| Piece::Picture(index, pixels(figure));
    pieces.extend(figure.picture.map(picture));
    for label in &figure.labels {
        push(pieces, " ", Style::default());
        collect(pieces, &label.runs, weight)?;
    }
    if !figure.labels.is_empty() {
        push(pieces, " ", Style::default());
    }
    Ok(())
}

/// 只接受與版面分析相同的連結種類。
fn allowed(link: &str) -> bool {
    ["http:", "https:", "mailto:"].iter().any(|scheme| {
        link.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

/// 目前的內容只有編號或符號，其後的定位點不是欄位。
fn after_marker(pieces: &[Piece]) -> bool {
    let mut text = String::new();
    for piece in pieces {
        match piece {
            Piece::Text(part, _) => text.push_str(part),
            Piece::Picture(..) => return false,
        }
    }
    let text = text.trim();
    let mut chars = text.chars();
    match (chars.next(), chars.next_back()) {
        (Some(only), None) => !only.is_alphanumeric(),
        (Some(_), Some(last)) => text.chars().count() <= 6 && ".)、）．".contains(last),
        _ => false,
    }
}

/// 樣式相同時併入前一段文字。
fn push(pieces: &mut Vec<Piece>, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    match pieces.last_mut() {
        Some(Piece::Text(last, known)) if *known == style => last.push_str(text),
        _ => pieces.push(Piece::Text(text.to_owned(), style)),
    }
}

fn is_blank(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

/// 整理空白的樣式，並移除頭尾的空白。
fn tidy(pieces: Vec<Piece>) -> Vec<Piece> {
    // 樣式相同的文字之間，空白沿用該樣式。
    let mut merged: Vec<Piece> = Vec::with_capacity(pieces.len());
    let mut rest = pieces.into_iter().peekable();
    while let Some(piece) = rest.next() {
        let Piece::Text(text, mut style) = piece else {
            merged.push(piece);
            continue;
        };
        if is_blank(&text) {
            style = style.blank();
            // 一個空白的底線沒有意義，較長的是填空欄。
            style.underline &= text != " ";
            if let (Some(Piece::Text(_, before)), Some(Piece::Text(_, after))) =
                (merged.last(), rest.peek())
            {
                if before == after
                    && before.link == style.link
                    && (before.underline == style.underline || text == " ")
                {
                    style = before.clone();
                }
            }
        }
        push(&mut merged, &text, style);
    }
    // 標記的內側不可以是空白。
    let links: Vec<Option<Arc<str>>> = merged.iter().map(link).collect();
    let mut output = Vec::with_capacity(merged.len());
    for (index, piece) in merged.into_iter().enumerate() {
        let Piece::Text(text, style) = piece else {
            output.push(piece);
            continue;
        };
        if is_blank(&text) {
            push(&mut output, &text, style);
            continue;
        }
        let body = text.trim();
        let start = text.len() - text.trim_start().len();
        let (before, after) = (&text[..start], &text[start + body.len()..]);
        // 相鄰的文字屬於同一個連結時，空白也留在連結內。
        let edge = |text: &str, neighbor: Option<usize>| Style {
            underline: style.underline && text != " ",
            link: neighbor
                .and_then(|index| links.get(index)?.clone())
                .filter(|link| style.link.as_ref() == Some(link)),
            ..Style::default()
        };
        let first = edge(before, index.checked_sub(1));
        let last = edge(after, Some(index + 1));
        push(&mut output, before, first);
        push(&mut output, body, style);
        push(&mut output, after, last);
    }
    unlink_edges(&mut output);
    trim(&mut output);
    output
}

fn link(piece: &Piece) -> Option<Arc<str>> {
    match piece {
        Piece::Text(_, style) => style.link.clone(),
        Piece::Picture(..) => None,
    }
}

/// 連結頭尾的空白不屬於連結。
fn unlink_edges(pieces: &mut Vec<Piece>) {
    let link = |piece: Option<&Piece>| piece.and_then(link);
    let mut changed = true;
    while changed {
        changed = false;
        for index in 0..pieces.len() {
            let before = index.checked_sub(1).and_then(|i| link(pieces.get(i)));
            let after = link(pieces.get(index + 1));
            if let Some(Piece::Text(text, style)) = pieces.get_mut(index) {
                let edge = before != style.link || after != style.link;
                if style.link.is_some() && edge && is_blank(text) {
                    style.link = None;
                    changed = true;
                }
            }
        }
    }
    let old = std::mem::take(pieces);
    for piece in old {
        match piece {
            Piece::Text(text, style) => push(pieces, &text, style),
            picture @ Piece::Picture(..) => pieces.push(picture),
        }
    }
}

/// 移除段落頭尾沒有底線的空白。
fn trim(pieces: &mut Vec<Piece>) {
    let count = pieces.iter().take_while(|piece| loose(piece)).count();
    pieces.drain(..count);
    while pieces.last().is_some_and(loose) {
        pieces.pop();
    }
    if let Some(Piece::Text(text, style)) = pieces.first_mut() {
        if !style.underline {
            *text = text.trim_start().to_owned();
        }
    }
    if let Some(Piece::Text(text, style)) = pieces.last_mut() {
        if !style.underline {
            text.truncate(text.trim_end().len());
        }
    }
}

fn loose(piece: &Piece) -> bool {
    matches!(piece, Piece::Text(text, style) if !style.underline && is_blank(text))
}

/// 樣式相同的範圍。
#[derive(Debug)]
struct Span {
    range: Range<usize>,
    style: Style,
    /// 見 [`Piece::Picture`]。
    picture: Option<(usize, f32)>,
}

/// 一段文字，以及各字元是否需要跳脫。
#[derive(Debug)]
struct Line {
    chars: Vec<char>,
    escaped: Vec<bool>,
    spans: Vec<Span>,
    place: Place,
}

impl Line {
    fn new(pieces: &[Piece], place: Place) -> Self {
        let mut chars = Vec::new();
        let mut spans = Vec::with_capacity(pieces.len());
        for piece in pieces {
            let start = chars.len();
            let (style, picture) = match piece {
                Piece::Text(text, style) => {
                    chars.extend(text.chars());
                    (style.clone(), None)
                }
                Piece::Picture(index, width) => {
                    chars.push('\u{fffc}');
                    (Style::default(), Some((*index, *width)))
                }
            };
            spans.push(Span {
                range: start..chars.len(),
                style,
                picture,
            });
        }
        let mut line = Self {
            escaped: vec![false; chars.len()],
            chars,
            spans,
            place,
        };
        for mark in ['*', '~', '_'] {
            line.runs(mark);
        }
        line.single();
        line.brackets();
        match place {
            Place::Paragraph | Place::Item => line.start(),
            Place::Heading => line.closing(),
            Place::Cell => {}
        }
        line
    }

    fn at(&self, index: usize) -> Option<char> {
        self.chars.get(index).copied()
    }

    /// `index` 是某個範圍的開頭，前面可能有標記。
    fn begins(&self, index: usize) -> bool {
        let found = self
            .spans
            .binary_search_by_key(&index, |span| span.range.start);
        found.is_ok_and(|at| at > 0 || self.spans[at].style != Style::default())
    }

    /// `index` 之前是某個範圍的結尾，後面可能有標記。
    fn ends(&self, index: usize) -> bool {
        self.begins(index)
            || (index == self.chars.len()
                && (self.spans.last()).is_some_and(|span| span.style != Style::default()))
    }

    /// 星號、波浪號或底線。
    fn runs(&mut self, mark: char) {
        // 段落另有使用同一種符號的樣式。
        let used = self.spans.iter().any(|span| match mark {
            '*' => span.style.starred(),
            '~' => span.style.strike,
            _ => false,
        });
        // 範圍、能否作為開頭、能否作為結尾。
        let mut found: Vec<(Range<usize>, bool, bool)> = Vec::new();
        let mut index = 0;
        while index < self.chars.len() {
            if self.chars[index] != mark {
                index += 1;
                continue;
            }
            let start = index;
            while self.at(index) == Some(mark) && (index == start || !self.begins(index)) {
                index += 1;
            }
            // 前後的字元。可能緊鄰標記時為 `None`，寧可多跳脫。頭尾的標點與空白移到標記
            // 之外後，標記也會緊鄰這個符號。
            let shifts = self.spans.iter().any(|span| {
                (span.style.starred() || span.style.strike) && span.range.contains(&start)
            });
            let near = |edge: bool, index: Option<usize>| {
                let ch = index.and_then(|index| self.at(index)).unwrap_or(' ');
                (!edge && (is_word(ch) || !shifts)).then_some(ch)
            };
            let before = near(self.begins(start), start.checked_sub(1));
            let after = near(self.ends(index), Some(index));
            let faces = |inside: Option<char>, outside: Option<char>| {
                inside.is_none_or(|inside| {
                    !(inside.is_whitespace() || is_mark(inside) && outside.is_some_and(is_word))
                })
            };
            let (mut opens, mut closes) = (faces(after, before), faces(before, after));
            if mark == '_' {
                opens &= !before.is_some_and(is_word);
                closes &= !after.is_some_and(is_word);
            }
            found.push((start..index, opens, closes));
        }
        let first = found.iter().position(|run| run.1);
        let last = found.iter().rposition(|run| run.2);
        let pairs = first.zip(last).is_some_and(|(first, last)| first < last);
        for (range, opens, closes) in found {
            if (used || pairs) && (opens || closes) {
                self.escaped[range].fill(true);
            }
        }
    }

    /// 只需看後面幾個字元的符號。
    fn single(&mut self) {
        let ticks = self.chars.iter().filter(|ch| **ch == '`').count();
        for index in 0..self.chars.len() {
            let next = self.at(index + 1);
            self.escaped[index] |= match self.chars[index] {
                '\\' => next.is_some_and(|ch| ch.is_ascii_punctuation()) || self.ends(index + 1),
                '`' => ticks > 1,
                '<' => tag(&self.chars[index + 1..]),
                '&' => entity(&self.chars[index + 1..]),
                '|' => self.place == Place::Cell,
                _ => false,
            };
        }
        // 樣式結尾的標點會移到標記之外，反斜線因此可能緊接標記。
        for span in &self.spans {
            if span.style.starred() || span.style.strike {
                for index in span.range.clone() {
                    self.escaped[index] |= self.chars[index] == '\\';
                }
            }
        }
    }

    fn brackets(&mut self) {
        let linked: Vec<usize> = self
            .spans
            .iter()
            .filter(|span| span.style.link.is_some())
            .map(|span| span.range.start)
            .collect();
        let before_link = |index: usize| linked.binary_search(&index).is_ok();
        let last = (0..self.chars.len()).rev().find(|&index| {
            let next = self.at(index + 1);
            self.chars[index] == ']'
                && (next.is_some_and(|ch| "([:".contains(ch)) || before_link(index + 1))
        });
        for index in 0..self.chars.len() {
            self.escaped[index] |= match self.chars[index] {
                '[' => last.is_some_and(|last| index < last),
                '!' => before_link(index + 1),
                _ => false,
            };
        }
        for span in self.spans.iter().filter(|span| span.style.link.is_some()) {
            for index in span.range.clone() {
                self.escaped[index] |= matches!(self.chars[index], '[' | ']');
            }
        }
        if self.place == Place::Item
            && matches!(self.chars.as_slice(), ['[', ' ' | 'x' | 'X', ']', ..])
        {
            self.escaped[0] = true;
        }
    }

    /// 段落開頭會被當成標題、清單、引用或分隔線的符號。
    fn start(&mut self) {
        let plain = |span: &Span| span.picture.is_none() && span.style == Style::default();
        if !self.spans.first().is_some_and(plain) {
            return;
        }
        let Some(&first) = self.chars.first() else {
            return;
        };
        let ends = |index: usize| self.at(index).is_none_or(char::is_whitespace);
        let count = |keep: fn(&char) -> bool| self.chars.iter().take_while(|ch| keep(ch)).count();
        let found = match first {
            '>' => Some(0),
            '#' => (count(|ch| *ch == '#') <= 6 && ends(count(|ch| *ch == '#'))).then_some(0),
            '-' | '+' | '*' | '_' => {
                let rule = self.chars.iter().filter(|ch| **ch == first).count() >= 3
                    && (self.chars.iter()).all(|ch| *ch == first || ch.is_whitespace());
                ((first != '_' && ends(1)) || (first != '+' && rule)).then_some(0)
            }
            '~' => (count(|ch| *ch == '~') >= 3).then_some(0),
            '0'..='9' => {
                let digits = count(char::is_ascii_digit);
                let sign = self.at(digits).is_some_and(|ch| matches!(ch, '.' | ')'));
                (digits <= 9 && sign && ends(digits + 1)).then_some(digits)
            }
            _ => None,
        };
        if let Some(index) = found {
            self.escaped[index] = true;
        }
    }

    /// 標題結尾的 `#` 會被當成結束符號而消失。
    fn closing(&mut self) {
        let count = self.chars.iter().rev().take_while(|ch| **ch == '#').count();
        let start = self.chars.len() - count;
        let apart = start
            .checked_sub(1)
            .is_none_or(|before| self.chars[before].is_whitespace());
        if count > 0 && apart {
            self.escaped[start] = true;
        }
    }

    fn text(&self, range: Range<usize>) -> String {
        let mut out = String::new();
        for index in range {
            if self.escaped[index] {
                out.push('\\');
            }
            out.push(self.chars[index]);
        }
        out
    }

    /// 寫出一個範圍的文字與樣式，不含連結。
    fn span(&self, out: &mut String, index: usize) {
        let Span { range, style, .. } = &self.spans[index];
        let before = out.chars().next_back().unwrap_or(' ');
        let after = match self.spans.get(index + 1) {
            None if style.link.is_some() => ']',
            None => ' ',
            Some(next) if next.picture.is_some() || next.style.link != style.link => ']',
            Some(next) if next.style.tagged() => '<',
            Some(next) if next.style.strike => '~',
            Some(next) if next.style.starred() => '*',
            Some(next) => self.chars[next.range.start],
        };
        let tags = [style.underline.then_some("u"), style.script.tag()];
        let enclosed = tags.iter().any(Option::is_some);
        let outside = if enclosed {
            ['>', '<']
        } else {
            [before, after]
        };
        let mut text = self.emphasis(range, style, outside);
        for tag in tags.into_iter().rev().flatten() {
            text = wrap(tag, &text);
        }
        out.push_str(&text);
    }

    /// 粗體、斜體與刪除線。`outside` 為前後的字元。
    fn emphasis(&self, range: &Range<usize>, style: &Style, outside: [char; 2]) -> String {
        let stars = match (style.bold, style.italic) {
            (true, true) => "***",
            (true, false) => "**",
            (false, true) => "*",
            (false, false) => "",
        };
        if !style.strike {
            if stars.is_empty() {
                return self.text(range.clone());
            }
            return self.enclose(range, stars, outside).unwrap_or_else(|| {
                let text = self.text(range.clone());
                starred_tags(style, &text)
            });
        }
        if stars.is_empty() {
            let text = self.enclose(range, "~~", outside);
            return text.unwrap_or_else(|| wrap("del", &self.text(range.clone())));
        }
        // 兩種標記並用時，刪除線在外側，其內側一定是標點。
        let inner = self
            .enclose(range, stars, ['~'; 2])
            .unwrap_or_else(|| starred_tags(style, &self.text(range.clone())));
        let fits = |ch: char| ch.is_whitespace() || is_mark(ch);
        if outside.into_iter().all(fits) {
            format!("~~{inner}~~")
        } else {
            wrap("del", &inner)
        }
    }

    /// 以 `marker` 包住文字，必要時把頭尾的標點移到外面。無法成立時為 `None`。
    fn enclose(&self, range: &Range<usize>, marker: &str, outside: [char; 2]) -> Option<String> {
        // 與前一組相同的標記相連時會合成一組。
        if marker.starts_with(outside[0]) {
            return None;
        }
        let fits = |index: usize, outside: char| {
            let inside = self.chars[index];
            // 內側沒有跳脫的星號會與標記合成一組。
            let joins = marker.starts_with(inside) && !self.escaped[index];
            let edge = outside.is_whitespace() || is_mark(outside);
            is_word(inside) || (inside != '~' && !joins && edge)
        };
        let (mut start, mut end) = (range.start, range.end);
        let movable = |ch: char| ch.is_whitespace() || is_punctuation(ch);
        let mut before = outside[0];
        while self.chars[start].is_whitespace() || !fits(start, before) {
            before = self.chars[start];
            start += 1;
            if start >= end || !movable(before) {
                return None;
            }
        }
        let mut after = outside[1];
        while self.chars[end - 1].is_whitespace() || !fits(end - 1, after) {
            after = self.chars[end - 1];
            end -= 1;
            if start >= end || !movable(after) {
                return None;
            }
        }
        let text = self.text(start..end);
        let (head, tail) = (self.text(range.start..start), self.text(end..range.end));
        Some(format!("{head}{marker}{text}{marker}{tail}"))
    }
}

fn starred_tags(style: &Style, text: &str) -> String {
    let text = if style.italic {
        wrap("em", text)
    } else {
        text.to_owned()
    };
    if style.bold {
        wrap("strong", &text)
    } else {
        text
    }
}

/// 確定是文字或數字。帶圈字母屬於符號，新版規格視為標點。
fn is_word(ch: char) -> bool {
    let circled = matches!(ch, '\u{24b6}'..='\u{24e9}' | '\u{1f100}'..='\u{1f1ff}');
    ch.is_alphanumeric() && !circled
}

/// 新舊規格都視為標點。cmark-gfm 判斷前後字元時會跳過波浪號，因此不計入。
fn is_mark(ch: char) -> bool {
    (ch.is_ascii_punctuation() && ch != '~') || is_punctuation(ch)
}

/// 可以移到粗體之外的標點，不含符號與 Markdown 的標記。
fn is_punctuation(ch: char) -> bool {
    matches!(ch,
        '!' | '"' | '\'' | '(' | ')' | ',' | '-' | '.' | '/' | ':' | ';' | '?' | '[' | ']' | '{' | '}'
        | '·' | '«' | '»' | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{203e}'
        | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}' | '\u{3014}'..='\u{301f}'
        | '\u{fe30}'..='\u{fe52}' | '\u{fe54}'..='\u{fe61}'
        | '\u{ff01}'..='\u{ff03}' | '\u{ff05}'..='\u{ff0a}' | '\u{ff0c}'..='\u{ff0f}'
        | '\u{ff1a}' | '\u{ff1b}' | '\u{ff1f}' | '\u{ff20}' | '\u{ff3b}'..='\u{ff3d}'
        | '\u{ff3f}' | '\u{ff5b}' | '\u{ff5d}' | '\u{ff5f}'..='\u{ff65}')
}

/// `<` 之後的文字會形成標籤或自動連結。
fn tag(rest: &[char]) -> bool {
    let Some(first) = rest.first() else {
        return false;
    };
    let mut word = rest.iter().take_while(|ch| !ch.is_whitespace());
    first.is_ascii_alphabetic()
        || "/!?".contains(*first)
        || (word.any(|ch| *ch == '@') && word.any(|ch| *ch == '>'))
}

/// `&` 之後的文字會形成字元實體。
fn entity(rest: &[char]) -> bool {
    // 最長的名稱為 31 個字元。
    let Some(end) = rest.iter().take(33).position(|ch| *ch == ';') else {
        return false;
    };
    let name: String = rest[..end].iter().collect();
    match name.strip_prefix('#') {
        Some(number) => !number.is_empty() && number.chars().all(|ch| ch.is_ascii_alphanumeric()),
        None => !name.is_empty() && name.chars().all(|ch| ch.is_ascii_alphanumeric()),
    }
}

fn percent(out: &mut String, ch: char) {
    for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
        out.push('%');
        for digit in [byte >> 4, byte & 15] {
            let digit = char::from_digit(u32::from(digit), 16).unwrap_or('0');
            out.push(digit.to_ascii_uppercase());
        }
    }
}

/// 編碼網址中不能直接出現的字元。
fn destination(link: &str) -> String {
    let mut out = String::with_capacity(link.len());
    for ch in link.chars() {
        if ch.is_whitespace() || ch.is_control() || "\"<>\\`|{}^".contains(ch) {
            percent(&mut out, ch);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Markdown 連結的網址。
fn link_target(link: &str) -> String {
    let link = destination(link);
    let (mut depth, mut deepest, mut broken) = (0_i64, 0, false);
    for ch in link.chars() {
        depth += i64::from(ch == '(') - i64::from(ch == ')');
        deepest = deepest.max(depth);
        broken |= depth < 0;
    }
    broken |= depth != 0 || deepest > 3;
    let chars: Vec<char> = link.chars().collect();
    let mut out = String::with_capacity(link.len());
    for (index, ch) in chars.iter().enumerate() {
        match ch {
            '(' | ')' if broken => out.push('\\'),
            '&' if entity(&chars[index + 1..]) => {
                out.push_str("&amp;");
                continue;
            }
            _ => {}
        }
        out.push(*ch);
    }
    out
}

/// 相對路徑。在 Markdown 與 HTML 中都不需要另外跳脫。
pub(super) fn path(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        let kept = ch.is_ascii_alphanumeric() || "-._~/".contains(ch);
        if kept || !(ch.is_ascii() || ch.is_whitespace() || ch.is_control()) {
            out.push(ch);
        } else {
            percent(&mut out, ch);
        }
    }
    out
}
