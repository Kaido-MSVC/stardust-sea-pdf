//! 各種格式的寫出器，以及 DOCX 與 ODT 共用的封裝、XML 與版面換算。

pub(crate) mod docx;
pub(crate) mod markdown;
pub(crate) mod odt;
mod package;

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};

use crate::fonts::map_font;
use crate::layout::flow;
use crate::model::{Align, Block, Figure, ListItem, Marker, PageLayout, Paragraph, Rect, RunKind};

/// 封裝後的大小上限，也是所有 XML 原文的合計上限。
const MAX_OUTPUT: usize = 512 << 20;
/// 分頁與錨點用的極小段落高度（pt）。
const TINY: f32 = 1.;

/// 限制寫入量。超過時的錯誤種類為 [`io::ErrorKind::FileTooLarge`]。
#[derive(Debug)]
struct Capped<W> {
    inner: W,
    left: usize,
}

impl<W: Write> Write for Capped<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.left {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "輸出的檔案超過 512 MiB 的上限",
            ));
        }
        let written = self.inner.write(data)?;
        self.left -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// 一個清單的標記外觀。
struct ListStyle {
    marker: Marker,
    /// 標記之後對齊到固定位置。
    tabbed: bool,
    font: String,
    /// 各項的字級不同時為 `None`，由各段落決定。
    size: Option<f32>,
}

/// 記錄項目所屬的清單。清單編號必須由 0 起連續出現。
fn register(lists: &mut Vec<ListStyle>, item: ListItem, p: &Paragraph) -> io::Result<()> {
    let text = p.runs.iter().find(|run| run.kind == RunKind::Text);
    let size = text.map(|run| run.size);
    if let Some(known) = lists.get_mut(item.list) {
        let same = known.size.zip(size).filter(|(a, b)| (a - b).abs() < 0.3);
        known.size = same.map(|(size, _)| size);
        return Ok(());
    }
    if item.list > lists.len() {
        return Err(invalid("清單編號不連續"));
    }
    lists.push(ListStyle {
        marker: item.marker,
        tabbed: p.indent_first < -1.,
        font: match item.marker {
            // Arial 沒有這三個符號。
            Marker::Bullet('◆' | '➢' | '✓') => "Segoe UI Symbol".to_owned(),
            Marker::Bullet(_) => "Arial".to_owned(),
            Marker::Number { .. } => map_font(text.map_or("", |run| &run.font)).0,
        },
        size,
    });
    Ok(())
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(io::ErrorKind::Interrupted, "已取消"))
    } else {
        Ok(())
    }
}

/// 逐一寫出 XML 元素。屬性與文字一律跳脫。
struct Xml<W: Write>(Writer<W>);

type Attributes<'a> = &'a [(&'a str, &'a str)];

impl<W: Write> Xml<W> {
    fn new(out: W) -> Self {
        Self(Writer::new(out))
    }

    fn declaration(&mut self) -> io::Result<()> {
        let declaration = BytesDecl::new("1.0", Some("UTF-8"), Some("yes"));
        self.0.write_event(Event::Decl(declaration))
    }

    fn element<'a>(name: &'a str, attributes: Attributes<'_>) -> io::Result<BytesStart<'a>> {
        if !attributes.iter().all(|(_, value)| valid_xml(value)) {
            return Err(invalid("屬性含無效 XML 字元"));
        }
        let mut element = BytesStart::new(name);
        element.extend_attributes(attributes.iter().copied());
        Ok(element)
    }

    fn start(&mut self, name: &str, attributes: Attributes<'_>) -> io::Result<()> {
        self.0
            .write_event(Event::Start(Self::element(name, attributes)?))
    }

    fn end(&mut self, name: &str) -> io::Result<()> {
        self.0.write_event(Event::End(BytesEnd::new(name)))
    }

    fn empty(&mut self, name: &str, attributes: Attributes<'_>) -> io::Result<()> {
        self.0
            .write_event(Event::Empty(Self::element(name, attributes)?))
    }

    fn text(&mut self, text: &str) -> io::Result<()> {
        if !valid_xml(text) {
            return Err(invalid("內容含無效 XML 字元"));
        }
        self.0.write_event(Event::Text(BytesText::new(text)))
    }

    /// 加入已由本型別產生的內容。
    fn raw(&mut self, data: &[u8]) -> io::Result<()> {
        self.0.get_mut().write_all(data)
    }
}

fn valid_xml(value: &str) -> bool {
    value.chars().all(|ch| {
        matches!(ch, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}'
            | '\u{10000}'..='\u{10ffff}')
    })
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

/// 文字框的範圍。右側與下方略為放寬，吸收字型替代造成的差異。
fn text_box(figure: &Figure, page: Rect) -> Rect {
    let bbox = figure.bbox;
    let grow = |length: f32, room: f32| (2. + 0.04 * length).min(room.max(0.));
    Rect {
        x1: bbox.x1 + grow(bbox.width(), page.x1 - bbox.x1),
        // 最後一行的下緣之外再保留幾行，文字多換一行時不會被切掉。
        y1: bbox.y1 + (24. + 0.1 * bbox.height()).min((page.y1 - bbox.y1).max(0.)),
        ..bbox
    }
}

/// 欄或儲存格在頁面上的左右邊界。
#[derive(Debug, Clone, Copy)]
struct Frame {
    left: f32,
    right: f32,
}

impl Frame {
    /// 段落相對於此範圍的左右縮排。
    fn indents(self, paragraph: &Paragraph) -> [f32; 2] {
        let left = paragraph.origin - self.left + paragraph.indent_left;
        let right = match paragraph.align {
            // 單行文字容許字型寬度的差異，避免多換一行。
            Align::Left if paragraph.lines <= 1 => 0.,
            _ => self.right - paragraph.right,
        };
        [left, right]
    }
}

/// 尺寸相同的連續頁面。
struct Section<'a> {
    pages: &'a [PageLayout],
    width: f32,
    height: f32,
    /// 上、右、下、左邊界。
    margins: [f32; 4],
    header: &'a [Paragraph],
    footer: &'a [Paragraph],
    /// 頁首與頁尾到頁面邊緣的距離。
    distances: [f32; 2],
    /// 第一頁沒有頁首與頁尾。
    plain_first: bool,
    /// 第一頁的頁碼。
    number: Option<u32>,
}

/// 依頁面尺寸分節。
fn sections(pages: &[PageLayout]) -> io::Result<Vec<Section<'_>>> {
    if pages.is_empty() {
        return Err(invalid("沒有可寫出的頁面"));
    }
    pages
        .chunk_by(|a, b| (a.width - b.width).abs() < 2. && (a.height - b.height).abs() < 2.)
        .map(Section::new)
        .collect()
}

impl<'a> Section<'a> {
    fn new(pages: &'a [PageLayout]) -> io::Result<Self> {
        let first = pages.first().ok_or_else(|| invalid("分節沒有頁面"))?;
        let (width, height) = (first.width, first.height);
        // 上限為兩種格式都能表示的範圍。
        for page in pages {
            if ![page.width, page.height]
                .iter()
                .all(|side| (0.05..=1_000_000.).contains(side))
            {
                return Err(invalid("頁面尺寸超出可表示的範圍"));
            }
        }
        let content = pages
            .iter()
            .filter(|page| !page.blocks.is_empty())
            .map(|page| page.content)
            .reduce(|a, b| a.union(&b))
            .unwrap_or_else(|| Rect::new(72., 72., width - 72., height - 72.));
        let header = pages.iter().find(|page| !page.header.is_empty());
        let footer = pages.iter().find(|page| !page.footer.is_empty());
        let header: &[_] = header.map_or(&[], |page| &page.header);
        let footer: &[_] = footer.map_or(&[], |page| &page.footer);
        let top = flow::span(header).map_or(0., |(top, _)| top.max(0.));
        let bottom = flow::span(footer).map_or(0., |(_, bottom)| (height - bottom).max(0.));
        let footer_top = flow::span(footer).map_or(height, |(top, _)| top);
        let left = content.x0.clamp(0., width * 0.45);
        // 右邊界與底部略為放寬，吸收字型替代造成的差異。
        let gap = (width - content.x1).min(left.max(36.)).max(0.);
        let right = gap - (gap / 2.).min(12.);
        let slack = (footer_top - content.y1 - 2.)
            .clamp(0., 40.)
            .min((height - content.y1 - (0.02 * height).min(4.)).max(0.));
        let below = (height - content.y1 - slack).clamp(0., height * 0.45);
        Ok(Self {
            pages,
            width,
            height,
            margins: [content.y0.clamp(0., height * 0.45), right, below, left],
            header,
            footer,
            distances: [top, bottom],
            plain_first: pages.len() > 1
                && first.header.is_empty()
                && first.footer.is_empty()
                && !(header.is_empty() && footer.is_empty()),
            number: pages
                .iter()
                .enumerate()
                .find_map(|(index, page)| page.number?.checked_sub(u32::try_from(index).ok()?)),
        })
    }

    fn frame(&self) -> Frame {
        Frame {
            left: self.margins[3],
            right: self.width - self.margins[1],
        }
    }

    /// 頁面第一個區塊之前，由本文區頂端起算的距離。
    fn lead(&self, order: usize, page: &PageLayout) -> f32 {
        // 頁首比上邊界高時，兩種軟體都會把本文往下推。
        let header = match flow::span(self.header) {
            Some((top, bottom)) if order > 0 || !self.plain_first => {
                self.distances[0] + bottom - top
            }
            _ => 0.,
        };
        (page.content.y0 - self.margins[0].max(header)).max(0.)
    }
}

/// 需要在表格之後補上段落：Word 要求表格之間與文件結尾有段落。
fn closes_table(next: Option<&Block>) -> bool {
    !matches!(next, Some(Block::Paragraph(_) | Block::Separator(_)))
}

/// 依序出現且位於縮排之後的定位點（頁面座標）。
fn tab_stops(paragraph: &Paragraph, start: f32) -> Vec<f32> {
    let mut stops: Vec<f32> = Vec::new();
    for run in &paragraph.runs {
        if let crate::model::RunKind::Tab(Some(x)) = run.kind {
            if x > stops.last().copied().unwrap_or(start) + 0.5 {
                stops.push(x);
            }
        }
    }
    stops
}

#[cfg(test)]
mod tests;
