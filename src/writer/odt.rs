//! 將版面以 `OpenDocument` 文字文件寫出。

use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::atomic::AtomicBool;

use super::docx::label_area;
use super::package::Package;
use super::{
    Capped, Frame, ListStyle, MAX_OUTPUT, Section, TINY, Xml, check_cancel, closes_table, hex,
    invalid, register, sections, tab_stops, text_box,
};
use crate::convert::Prepared;
use crate::fonts::{DEFAULT_EAST_ASIA, DEFAULT_LATIN, map_font};
use crate::model::{
    Align, Block, Cell, Figure, Label, Line, Marker, PageLayout, Paragraph, Placement, Rect, Run,
    RunKind, Separator, Table, VMerge,
};
use crate::output::PictureFormat;

/// 沒有額外格式的連結樣式。
const LINK: &str = "Link";
const MIMETYPE: &str = "application/vnd.oasis.opendocument.text";
const NAMESPACES: [(&str, &str); 10] = [
    (
        "xmlns:office",
        "urn:oasis:names:tc:opendocument:xmlns:office:1.0",
    ),
    (
        "xmlns:style",
        "urn:oasis:names:tc:opendocument:xmlns:style:1.0",
    ),
    (
        "xmlns:text",
        "urn:oasis:names:tc:opendocument:xmlns:text:1.0",
    ),
    (
        "xmlns:table",
        "urn:oasis:names:tc:opendocument:xmlns:table:1.0",
    ),
    (
        "xmlns:draw",
        "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0",
    ),
    (
        "xmlns:fo",
        "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
    ),
    (
        "xmlns:svg",
        "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0",
    ),
    ("xmlns:xlink", "http://www.w3.org/1999/xlink"),
    (
        "xmlns:number",
        "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0",
    ),
    ("office:version", "1.3"),
];

/// 寫出大小有上限的 ODT 封裝。
///
/// # Errors
///
/// 內容超出可表示範圍、已取消，或寫入／封裝失敗。
pub(crate) fn write<W: Write>(document: &Prepared, out: W, cancel: &AtomicBool) -> io::Result<W> {
    check_cancel(cancel)?;
    let sections = sections(&document.pages)?;
    let mut package = Package::new(out);
    package.store("mimetype", MIMETYPE.as_bytes())?;
    let mut writer = Body::new(document, cancel, "A");
    // 自動樣式須寫在內容之前，因此先完成內容。
    let mut xml = Xml::new(Capped {
        inner: Vec::new(),
        left: MAX_OUTPUT,
    });
    for (index, section) in sections.iter().enumerate() {
        for (number, page) in section.pages.iter().enumerate() {
            check_cancel(cancel)?;
            let opening = Opening {
                master: (number == 0).then(|| master_name(index, section.plain_first)),
                number: section.number.filter(|_| number == 0),
                page_break: number > 0 && !page.continues,
                lead: if page.continues {
                    0.
                } else {
                    section.lead(number, page)
                },
                floats: &page.floats,
            };
            writer.page(&mut xml, section, page, opening)?;
        }
    }
    let body = xml.0.into_inner().inner;
    package.add("content.xml", |out| {
        let mut xml = Xml::new(out);
        xml.declaration()?;
        xml.start("office:document-content", &NAMESPACES)?;
        xml.start("office:automatic-styles", &[])?;
        writer.styles.write(&mut xml)?;
        xml.end("office:automatic-styles")?;
        xml.start("office:body", &[])?;
        xml.start("office:text", &[])?;
        xml.raw(&body)?;
        xml.end("office:text")?;
        xml.end("office:body")?;
        xml.end("office:document-content")
    })?;
    drop(body);
    package.add("styles.xml", |out| styles(out, document, &sections, cancel))?;
    package.add("meta.xml", |out| {
        let mut xml = Xml::new(out);
        xml.declaration()?;
        xml.start("office:document-meta", &NAMESPACES)?;
        xml.empty("office:meta", &[])?;
        xml.end("office:document-meta")
    })?;
    for (index, picture) in document.pictures.iter().enumerate() {
        check_cancel(cancel)?;
        package.store(&picture_name(index, picture.format), &picture.data)?;
    }
    package.add("META-INF/manifest.xml", |out| manifest(out, document))?;
    check_cancel(cancel)?;
    package.finish()
}

fn picture_name(index: usize, format: PictureFormat) -> String {
    let extension = match format {
        PictureFormat::Png => "png",
        PictureFormat::Jpeg => "jpg",
    };
    format!("Pictures/{}.{extension}", index + 1)
}

fn manifest(out: &mut dyn Write, document: &Prepared) -> io::Result<()> {
    let mut xml = Xml::new(out);
    xml.declaration()?;
    xml.start(
        "manifest:manifest",
        &[
            (
                "xmlns:manifest",
                "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0",
            ),
            ("manifest:version", "1.3"),
        ],
    )?;
    let mut entry = |path: &str, kind: &str| {
        let mut attributes = vec![("manifest:full-path", path), ("manifest:media-type", kind)];
        if path == "/" {
            attributes.push(("manifest:version", "1.3"));
        }
        xml.empty("manifest:file-entry", &attributes)
    };
    entry("/", MIMETYPE)?;
    for name in ["content.xml", "styles.xml", "meta.xml"] {
        entry(name, "text/xml")?;
    }
    for (index, picture) in document.pictures.iter().enumerate() {
        let kind = match picture.format {
            PictureFormat::Png => "image/png",
            PictureFormat::Jpeg => "image/jpeg",
        };
        entry(&picture_name(index, picture.format), kind)?;
    }
    xml.end("manifest:manifest")
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "只表示是否為沒有頁首頁尾的首頁"
)]
fn master_name(section: usize, first: bool) -> String {
    if first {
        format!("First{}", section + 1)
    } else {
        format!("Page{}", section + 1)
    }
}

/// 頁面樣式、頁首頁尾與預設格式。
fn styles(
    out: &mut dyn Write,
    document: &Prepared,
    sections: &[Section<'_>],
    cancel: &AtomicBool,
) -> io::Result<()> {
    let mut writer = Body::new(document, cancel, "H");
    let mut masters = Xml::new(Vec::new());
    for (index, section) in sections.iter().enumerate() {
        let layout = format!("Layout{}", index + 1);
        let name = master_name(index, false);
        if section.plain_first {
            masters.empty(
                "style:master-page",
                &[
                    ("style:name", &master_name(index, true)),
                    ("style:page-layout-name", &format!("{layout}First")),
                    ("style:next-style-name", &name),
                ],
            )?;
        }
        masters.start(
            "style:master-page",
            &[("style:name", &name), ("style:page-layout-name", &layout)],
        )?;
        for (element, paragraphs) in [
            ("style:header", section.header),
            ("style:footer", section.footer),
        ] {
            if paragraphs.is_empty() {
                continue;
            }
            masters.start(element, &[])?;
            for paragraph in paragraphs {
                writer.paragraph(
                    &mut masters,
                    paragraph,
                    section.frame(),
                    &Opening::default(),
                )?;
            }
            masters.end(element)?;
        }
        masters.end("style:master-page")?;
    }
    let mut xml = Xml::new(out);
    xml.declaration()?;
    xml.start("office:document-styles", &NAMESPACES)?;
    xml.start("office:styles", &[])?;
    default_styles(&mut xml, document.body_size)?;
    xml.end("office:styles")?;
    xml.start("office:automatic-styles", &[])?;
    for (index, section) in sections.iter().enumerate() {
        let layout = format!("Layout{}", index + 1);
        page_layout(&mut xml, section, &layout, true)?;
        if section.plain_first {
            page_layout(&mut xml, section, &format!("{layout}First"), false)?;
        }
    }
    writer.styles.write(&mut xml)?;
    xml.end("office:automatic-styles")?;
    xml.start("office:master-styles", &[])?;
    xml.raw(&masters.0.into_inner())?;
    xml.end("office:master-styles")?;
    xml.end("office:document-styles")
}

fn default_styles(xml: &mut Xml<impl Write>, body_size: f32) -> io::Result<()> {
    xml.start("style:default-style", &[("style:family", "paragraph")])?;
    // 分頁與中英文間距都已由 PDF 決定。
    xml.empty(
        "style:paragraph-properties",
        &[
            ("fo:orphans", "0"),
            ("fo:widows", "0"),
            ("style:text-autospace", "none"),
            ("style:punctuation-wrap", "hanging"),
            ("style:tab-stop-distance", "12pt"),
        ],
    )?;
    let size = pt(body_size.clamp(4., 72.))?;
    xml.empty(
        "style:text-properties",
        &[
            ("fo:font-family", DEFAULT_LATIN),
            ("style:font-family-asian", DEFAULT_EAST_ASIA),
            ("style:font-family-complex", DEFAULT_LATIN),
            ("fo:font-size", &size),
            ("style:font-size-asian", &size),
            ("style:font-size-complex", &size),
        ],
    )?;
    xml.end("style:default-style")?;
    xml.empty(
        "style:style",
        &[
            ("style:name", "Standard"),
            ("style:family", "paragraph"),
            ("style:class", "text"),
        ],
    )?;
    xml.empty(
        "style:style",
        &[("style:name", LINK), ("style:family", "text")],
    )?;
    for level in 1..=3 {
        xml.start(
            "style:style",
            &[
                ("style:name", &format!("Heading_20_{level}")),
                ("style:display-name", &format!("Heading {level}")),
                ("style:family", "paragraph"),
                ("style:parent-style-name", "Standard"),
                ("style:next-style-name", "Standard"),
                ("style:default-outline-level", &level.to_string()),
                ("style:class", "text"),
            ],
        )?;
        // 取代軟體內建的標題粗體。
        xml.empty(
            "style:text-properties",
            &[
                ("fo:font-weight", "normal"),
                ("style:font-weight-asian", "normal"),
                ("style:font-weight-complex", "normal"),
            ],
        )?;
        xml.end("style:style")?;
    }
    Ok(())
}

#[expect(clippy::fn_params_excessive_bools, reason = "只表示是否保留頁首與頁尾")]
fn page_layout(
    xml: &mut Xml<impl Write>,
    section: &Section<'_>,
    name: &str,
    edges: bool,
) -> io::Result<()> {
    let [top, right, bottom, left] = section.margins;
    let [header_top, footer_bottom] = section.distances;
    let header = edges && !section.header.is_empty();
    let footer = edges && !section.footer.is_empty();
    // 頁首與頁尾在本文區之外，本文區的位置不變。
    let above = if header { header_top.min(top) } else { top };
    let below = if footer {
        footer_bottom.min(bottom)
    } else {
        bottom
    };
    xml.start("style:page-layout", &[("style:name", name)])?;
    let orientation = if section.width > section.height {
        "landscape"
    } else {
        "portrait"
    };
    xml.empty(
        "style:page-layout-properties",
        &[
            ("fo:page-width", &pt(section.width)?),
            ("fo:page-height", &pt(section.height)?),
            ("style:print-orientation", orientation),
            ("fo:margin-top", &pt(above)?),
            ("fo:margin-right", &pt(right)?),
            ("fo:margin-bottom", &pt(below)?),
            ("fo:margin-left", &pt(left)?),
        ],
    )?;
    for (present, element, height) in [
        (header, "style:header-style", top - above),
        (footer, "style:footer-style", bottom - below),
    ] {
        if !present {
            xml.empty(element, &[])?;
            continue;
        }
        xml.start(element, &[])?;
        xml.empty(
            "style:header-footer-properties",
            &[
                ("fo:min-height", &pt(height.max(TINY))?),
                ("fo:margin-top", "0pt"),
                ("fo:margin-bottom", "0pt"),
                ("style:dynamic-spacing", "false"),
            ],
        )?;
        xml.end(element)?;
    }
    xml.end("style:page-layout")
}

/// 內容相同的自動樣式只保留一份。
struct Styles {
    prefix: &'static str,
    names: HashMap<String, String>,
    /// 名稱、類別與內容。
    items: Vec<Vec<u8>>,
    lists: Vec<ListStyle>,
}

impl Styles {
    /// 取得樣式名稱。`extra` 為 `style:style` 的其他屬性，`body` 寫出其內容。
    fn name(
        &mut self,
        family: &str,
        extra: &[(&str, &str)],
        body: impl FnOnce(&mut Xml<Vec<u8>>) -> io::Result<()>,
    ) -> io::Result<String> {
        let mut xml = Xml::new(Vec::new());
        body(&mut xml)?;
        let body = xml.0.into_inner();
        let text = String::from_utf8(body).map_err(|_| invalid("樣式不是 UTF-8"))?;
        let key = format!("{family}|{extra:?}|{text}");
        if let Some(name) = self.names.get(&key) {
            return Ok(name.clone());
        }
        let name = format!("{}{}", self.prefix, self.items.len() + 1);
        let mut attributes = vec![("style:name", name.as_str()), ("style:family", family)];
        attributes.extend_from_slice(extra);
        let mut xml = Xml::new(Vec::new());
        xml.start("style:style", &attributes)?;
        xml.raw(text.as_bytes())?;
        xml.end("style:style")?;
        self.items.push(xml.0.into_inner());
        self.names.insert(key, name.clone());
        Ok(name)
    }

    fn write(&self, xml: &mut Xml<impl Write>) -> io::Result<()> {
        for item in &self.items {
            xml.raw(item)?;
        }
        for (index, list) in self.lists.iter().enumerate() {
            list_style(xml, &format!("{}L{index}", self.prefix), list)?;
        }
        Ok(())
    }
}

fn list_style(xml: &mut Xml<impl Write>, name: &str, list: &ListStyle) -> io::Result<()> {
    xml.start("text:list-style", &[("style:name", name)])?;
    let element = match list.marker {
        Marker::Bullet(ch) => {
            xml.start(
                "text:list-level-style-bullet",
                &[("text:level", "1"), ("text:bullet-char", &ch.to_string())],
            )?;
            "text:list-level-style-bullet"
        }
        Marker::Number { value, suffix } => {
            xml.start(
                "text:list-level-style-number",
                &[
                    ("text:level", "1"),
                    ("style:num-format", "1"),
                    ("style:num-suffix", &suffix.to_string()),
                    ("text:start-value", &value.to_string()),
                ],
            )?;
            "text:list-level-style-number"
        }
    };
    xml.start(
        "style:list-level-properties",
        &[("text:list-level-position-and-space-mode", "label-alignment")],
    )?;
    let follow = if list.tabbed { "listtab" } else { "space" };
    xml.empty(
        "style:list-level-label-alignment",
        &[("text:label-followed-by", follow)],
    )?;
    xml.end("style:list-level-properties")?;
    let font = list.font.as_str();
    let mut properties: Properties<'_> = vec![
        ("fo:font-family", font.to_owned()),
        ("style:font-family-generic", generic(font).to_owned()),
        ("style:font-family-asian", font.to_owned()),
        ("style:font-family-complex", font.to_owned()),
    ];
    if let Some(size) = list.size {
        let size = font_size(size)?;
        properties.extend([
            ("fo:font-size", size.clone()),
            ("style:font-size-asian", size.clone()),
            ("style:font-size-complex", size),
        ]);
    }
    xml.empty("style:text-properties", &borrowed(&properties))?;
    xml.end(element)?;
    xml.end("text:list-style")
}

fn pt(value: f32) -> io::Result<String> {
    if !(value.is_finite() && value.abs() <= 10_000_000.) {
        return Err(invalid("座標超出可表示的範圍"));
    }
    // 避免輸出 `-0.00pt`。
    let value = if value.abs() < 0.005 { 0. } else { value };
    Ok(format!("{value:.2}pt"))
}

fn color(value: [u8; 3]) -> String {
    format!("#{}", hex(value))
}

fn border(line: Option<Line>) -> io::Result<String> {
    line.map_or(Ok("none".to_owned()), |line| {
        let width = pt(line.width.clamp(0.25, 12.))?;
        Ok(format!("{width} solid {}", color(line.color)))
    })
}

/// 段落之外、由頁面決定的設定。
#[derive(Default)]
struct Opening<'a> {
    /// 改用的頁面樣式，同時在前面分頁。
    master: Option<String>,
    number: Option<u32>,
    page_break: bool,
    lead: f32,
    floats: &'a [Figure],
}

impl Opening<'_> {
    /// `style:style` 的屬性。
    fn attributes(&self) -> Vec<(&str, &str)> {
        self.master
            .iter()
            .map(|name| ("style:master-page-name", name.as_str()))
            .collect()
    }

    /// 段落或表格屬性。
    fn breaks(&self) -> Vec<(&'static str, String)> {
        let mut output = Vec::new();
        if self.page_break {
            output.push(("fo:break-before", "page".to_owned()));
        }
        if let Some(number) = self.number {
            output.push(("style:page-number", number.to_string()));
        }
        output
    }

    fn is_plain(&self) -> bool {
        self.master.is_none() && !self.page_break && self.floats.is_empty()
    }
}

struct Body<'a> {
    document: &'a Prepared,
    cancel: &'a AtomicBool,
    styles: Styles,
    drawings: usize,
    /// 目前頁面的範圍。
    page: Rect,
    /// 正在寫出圖形內的文字。
    boxed: bool,
}

type Properties<'a> = Vec<(&'a str, String)>;

fn borrowed<'a>(properties: &'a Properties<'a>) -> Vec<(&'a str, &'a str)> {
    properties
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

impl<'a> Body<'a> {
    fn new(document: &'a Prepared, cancel: &'a AtomicBool, prefix: &'static str) -> Self {
        Self {
            document,
            cancel,
            styles: Styles {
                prefix,
                names: HashMap::new(),
                items: Vec::new(),
                lists: Vec::new(),
            },
            drawings: 0,
            page: Rect::default(),
            boxed: false,
        }
    }

    fn page(
        &mut self,
        xml: &mut Xml<impl Write>,
        section: &Section<'_>,
        page: &PageLayout,
        mut opening: Opening<'_>,
    ) -> io::Result<()> {
        self.page = Rect::new(0., 0., page.width, page.height);
        let frame = section.frame();
        let leads = matches!(page.blocks.first(), Some(Block::Paragraph(p)) if !p.is_blank());
        if !leads && !opening.is_plain() {
            // 分頁、頁面樣式與固定位置的圖片附著在極小的段落上。
            let lead = opening.lead;
            self.anchor(xml, &opening)?;
            opening = Opening {
                lead,
                ..Opening::default()
            };
        }
        let mut index = 0;
        while let Some(block) = page.blocks.get(index) {
            check_cancel(self.cancel)?;
            let current = std::mem::take(&mut opening);
            let next = page.blocks.get(index + 1);
            match block {
                Block::Paragraph(paragraph) => {
                    let Some(item) = paragraph.list.filter(|_| !paragraph.is_blank()) else {
                        self.paragraph(xml, paragraph, frame, &current)?;
                        index += 1;
                        continue;
                    };
                    register(&mut self.styles.lists, item, paragraph)?;
                    let name = format!("{}L{}", self.styles.prefix, item.list);
                    xml.start(
                        "text:list",
                        &[
                            ("text:style-name", &name),
                            ("text:continue-numbering", "true"),
                        ],
                    )?;
                    xml.start("text:list-item", &[])?;
                    self.paragraph(xml, paragraph, frame, &current)?;
                    xml.end("text:list-item")?;
                    xml.end("text:list")?;
                }
                Block::Separator(separator) => self.rule(xml, separator, frame, current.lead)?,
                Block::Table(table) => {
                    self.table(xml, table, section, table.space_before + current.lead)?;
                    if closes_table(next) && next.is_none() {
                        self.tiny(xml, TINY)?;
                    }
                }
            }
            index += 1;
        }
        Ok(())
    }

    fn anchor(&mut self, xml: &mut Xml<impl Write>, opening: &Opening<'_>) -> io::Result<()> {
        let mut properties: Properties<'_> = vec![("fo:line-height", pt(TINY)?)];
        properties.extend(opening.breaks());
        let name = self.tiny_style(&properties, &opening.attributes())?;
        xml.start("text:p", &[("text:style-name", &name)])?;
        for figure in opening.floats {
            self.figure(xml, figure, 0.)?;
        }
        xml.end("text:p")
    }

    fn tiny_style(
        &mut self,
        properties: &Properties<'_>,
        extra: &[(&str, &str)],
    ) -> io::Result<String> {
        self.styles.name("paragraph", extra, |xml| {
            xml.empty("style:paragraph-properties", &borrowed(properties))?;
            xml.empty(
                "style:text-properties",
                &[("fo:font-size", "1pt"), ("style:font-size-asian", "1pt")],
            )
        })
    }

    fn tiny(&mut self, xml: &mut Xml<impl Write>, height: f32) -> io::Result<()> {
        let properties = vec![("fo:line-height", pt(height)?)];
        let name = self.tiny_style(&properties, &[])?;
        xml.empty("text:p", &[("text:style-name", &name)])
    }

    /// 以段落上框線表示的分隔線。
    fn rule(
        &mut self,
        xml: &mut Xml<impl Write>,
        separator: &Separator,
        frame: Frame,
        lead: f32,
    ) -> io::Result<()> {
        let ruling = separator.ruling;
        let properties = vec![
            ("fo:line-height", pt(ruling.line.width.max(TINY))?),
            ("fo:margin-top", pt(separator.space_before + lead)?),
            ("fo:margin-left", pt(ruling.x0 - frame.left)?),
            ("fo:margin-right", pt(frame.right - ruling.x1)?),
            ("fo:border-top", border(Some(ruling.line))?),
            ("fo:padding", "0pt".to_owned()),
            ("style:join-border", "false".to_owned()),
        ];
        let name = self.tiny_style(&properties, &[])?;
        xml.empty("text:p", &[("text:style-name", &name)])
    }

    fn paragraph(
        &mut self,
        xml: &mut Xml<impl Write>,
        p: &Paragraph,
        frame: Frame,
        opening: &Opening<'_>,
    ) -> io::Result<bool> {
        if p.is_blank() {
            return Ok(false);
        }
        let [left, right] = frame.indents(p);
        let mut properties: Properties<'_> = vec![
            ("fo:margin-left", pt(left)?),
            ("fo:margin-right", pt(right)?),
            ("fo:text-indent", pt(p.indent_first)?),
            ("fo:margin-top", pt(p.space_before + opening.lead)?),
            ("fo:margin-bottom", pt(p.space_after)?),
            (
                "fo:text-align",
                match p.align {
                    Align::Left => "start",
                    Align::Center => "center",
                    Align::Right => "end",
                    Align::Justify => "justify",
                }
                .to_owned(),
            ),
        ];
        if let Some(height) = p.line_height {
            properties.push(("fo:line-height", pt(height.max(TINY))?));
        }
        properties.extend(opening.breaks());
        let parent = p.heading.map(|level| format!("Heading_20_{level}"));
        let mut extra = vec![(
            "style:parent-style-name",
            parent.as_deref().unwrap_or("Standard"),
        )];
        extra.extend(opening.attributes());
        let stops = tab_stops(p, frame.left)
            .into_iter()
            .map(|stop| pt(stop - frame.left - left))
            .collect::<io::Result<Vec<_>>>()?;
        // 段落標記的格式決定清單標記的外觀。
        let mark = p.runs.iter().find(|run| run.kind == RunKind::Text);
        let name = self.styles.name("paragraph", &extra, |xml| {
            if stops.is_empty() {
                xml.empty("style:paragraph-properties", &borrowed(&properties))?;
            } else {
                xml.start("style:paragraph-properties", &borrowed(&properties))?;
                xml.start("style:tab-stops", &[])?;
                for stop in &stops {
                    xml.empty("style:tab-stop", &[("style:position", stop)])?;
                }
                xml.end("style:tab-stops")?;
                xml.end("style:paragraph-properties")?;
            }
            match mark {
                Some(run) => text_properties(xml, run),
                None => xml.empty("style:text-properties", &[("fo:font-size", "1pt")]),
            }
        })?;
        let element = if p.heading.is_some() {
            "text:h"
        } else {
            "text:p"
        };
        let level = p.heading.unwrap_or(1).to_string();
        let mut attributes = vec![("text:style-name", name.as_str())];
        if p.heading.is_some() {
            attributes.push(("text:outline-level", &level));
        }
        xml.start(element, &attributes)?;
        for figure in opening.floats {
            self.figure(xml, figure, 0.)?;
        }
        self.runs(xml, &p.runs)?;
        xml.end(element)?;
        Ok(true)
    }

    fn runs(&mut self, xml: &mut Xml<impl Write>, runs: &[Run]) -> io::Result<()> {
        for group in runs.chunk_by(|a, b| a.link == b.link) {
            let link = group.first().and_then(|run| run.link.as_ref());
            if let Some(uri) = link.filter(|_| !self.boxed) {
                anchor(xml, uri)?;
            }
            for run in group {
                match &run.kind {
                    RunKind::Figure(figure) => {
                        self.figure(xml, figure, run.raise)?;
                        continue;
                    }
                    RunKind::Inline(_) => return Err(invalid("圖片尚未放入版面")),
                    _ => {}
                }
                let name = self
                    .styles
                    .name("text", &[], |xml| text_properties(xml, run))?;
                xml.start("text:span", &[("text:style-name", &name)])?;
                match run.kind {
                    _ if self.boxed && link.is_some() => {
                        // LibreOffice 在圖形文字內只讀取連結直屬的文字。
                        if let Some(uri) = link {
                            anchor(xml, uri)?;
                        }
                        spaced(xml, &run.text)?;
                        xml.end("text:a")?;
                    }
                    RunKind::Tab(_) => xml.empty("text:tab", &[])?,
                    RunKind::PageNumber => {
                        xml.start("text:page-number", &[("text:select-page", "current")])?;
                        xml.text(&run.text)?;
                        xml.end("text:page-number")?;
                    }
                    _ => spaced(xml, &run.text)?,
                }
                xml.end("text:span")?;
            }
            if link.is_some() && !self.boxed {
                xml.end("text:a")?;
            }
        }
        Ok(())
    }

    fn table(
        &mut self,
        xml: &mut Xml<impl Write>,
        table: &Table,
        section: &Section<'_>,
        gap: f32,
    ) -> io::Result<()> {
        let total: f32 = table.col_widths.iter().sum();
        if !total.is_finite() || total <= 0. {
            return Err(invalid("表格欄寬無效"));
        }
        let scale = (section.width / total).min(1.);
        let frame = section.frame();
        let left = table.bbox.x0 - frame.left;
        let properties = vec![
            ("style:width", pt(total * scale)?),
            ("table:align", "left".to_owned()),
            ("fo:margin-left", pt(left)?),
            ("fo:margin-top", pt(gap)?),
            ("table:border-model", "collapsing".to_owned()),
        ];
        let name = self.styles.name("table", &[], |xml| {
            xml.empty("style:table-properties", &borrowed(&properties))
        })?;
        xml.start("table:table", &[("table:style-name", &name)])?;
        for width in &table.col_widths {
            let width = pt((width * scale).max(0.05))?;
            let name = self.styles.name("table-column", &[], |xml| {
                xml.empty(
                    "style:table-column-properties",
                    &[("style:column-width", &width)],
                )
            })?;
            xml.empty("table:table-column", &[("table:style-name", &name)])?;
        }
        let header = table.header_rows.min(table.rows.len());
        for index in 0..table.rows.len() {
            check_cancel(self.cancel)?;
            if index == 0 && header > 0 {
                xml.start("table:table-header-rows", &[])?;
            }
            self.row(xml, table, index)?;
            if index + 1 == header {
                xml.end("table:table-header-rows")?;
            }
        }
        xml.end("table:table")
    }

    fn row(&mut self, xml: &mut Xml<impl Write>, table: &Table, index: usize) -> io::Result<()> {
        let row = &table.rows[index];
        let height = pt(row.height.max(0.))?;
        let name = self.styles.name("table-row", &[], |xml| {
            xml.empty(
                "style:table-row-properties",
                &[("style:min-row-height", &height)],
            )
        })?;
        xml.start("table:table-row", &[("table:style-name", &name)])?;
        let mut col = 0_usize;
        for cell in &row.cells {
            let end = col
                .checked_add(cell.col_span)
                .filter(|&end| end > col && end <= table.col_widths.len())
                .ok_or_else(|| invalid("儲存格跨欄超出表格網格"))?;
            if cell.vmerge == VMerge::Continue {
                for _ in col..end {
                    xml.empty("table:covered-table-cell", &[])?;
                }
            } else {
                let rows = if cell.vmerge == VMerge::Restart {
                    span(table, index, col)
                } else {
                    1
                };
                self.cell(xml, cell, rows, bottom(table, index + rows - 1, col))?;
                for _ in col + 1..end {
                    xml.empty("table:covered-table-cell", &[])?;
                }
            }
            col = end;
        }
        if col != table.col_widths.len() {
            return Err(invalid("表格列未覆蓋預期欄位"));
        }
        xml.end("table:table-row")
    }

    fn cell(
        &mut self,
        xml: &mut Xml<impl Write>,
        cell: &Cell,
        rows: usize,
        bottom: Option<Line>,
    ) -> io::Result<()> {
        let mut properties: Properties<'_> = vec![
            ("fo:padding-top", "0pt".to_owned()),
            ("fo:padding-bottom", "0pt".to_owned()),
            ("fo:padding-left", "2pt".to_owned()),
            ("fo:padding-right", "2pt".to_owned()),
            ("fo:border-top", border(cell.borders.top)?),
            ("fo:border-right", border(cell.borders.right)?),
            ("fo:border-bottom", border(bottom)?),
            ("fo:border-left", border(cell.borders.left)?),
        ];
        if let Some(shading) = cell.shading {
            properties.push(("fo:background-color", color(shading)));
        }
        if cell.valign_center {
            properties.push(("style:vertical-align", "middle".to_owned()));
        }
        let name = self.styles.name("table-cell", &[], |xml| {
            xml.empty("style:table-cell-properties", &borrowed(&properties))
        })?;
        let (columns, rows) = (cell.col_span.to_string(), rows.to_string());
        xml.start(
            "table:table-cell",
            &[
                ("table:style-name", &name),
                ("table:number-columns-spanned", &columns),
                ("table:number-rows-spanned", &rows),
                ("office:value-type", "string"),
            ],
        )?;
        let mut written = false;
        for p in &cell.paragraphs {
            let frame = Frame {
                left: p.origin,
                right: p.right,
            };
            written |= self.paragraph(xml, p, frame, &Opening::default())?;
        }
        if !written {
            self.tiny(xml, TINY)?;
        }
        xml.end("table:table-cell")
    }

    /// 寫出圖片與圖上的文字。固定位置的圖片以頁面為基準。
    fn figure(&mut self, xml: &mut Xml<impl Write>, figure: &Figure, raise: f32) -> io::Result<()> {
        let framed = !figure.blocks.is_empty();
        if figure.picture.is_none() && figure.labels.is_empty() && !framed {
            return Ok(());
        }
        let bbox = figure.bbox;
        let inline = matches!(figure.placement, Placement::Flow | Placement::Inline);
        let style = self.styles.name("graphic", &[], |xml| {
            let mut properties = vec![
                ("draw:stroke", "none"),
                ("draw:fill", "none"),
                ("fo:margin", "0pt"),
                ("fo:padding", "0pt"),
                ("fo:border", "none"),
            ];
            if inline {
                properties.extend([
                    ("style:vertical-pos", "from-top"),
                    ("style:vertical-rel", "baseline"),
                ]);
            } else {
                properties.extend([
                    ("style:horizontal-pos", "from-left"),
                    ("style:horizontal-rel", "page"),
                    ("style:vertical-pos", "from-top"),
                    ("style:vertical-rel", "page"),
                    ("style:flow-with-text", "false"),
                ]);
                properties.extend(match figure.placement {
                    Placement::Beside => [
                        ("style:wrap", "dynamic"),
                        ("style:run-through", "foreground"),
                    ],
                    Placement::Behind => [
                        ("style:wrap", "run-through"),
                        ("style:run-through", "background"),
                    ],
                    _ => [
                        ("style:wrap", "run-through"),
                        ("style:run-through", "foreground"),
                    ],
                });
            }
            xml.empty("style:graphic-properties", &properties)
        })?;
        let anchor = if inline { "as-char" } else { "char" };
        let place = [
            ("text:anchor-type", anchor.to_owned()),
            ("draw:style-name", style),
        ];
        // 行內圖片的座標以左下角的基線為原點。
        let origin = if inline {
            (0., -bbox.height() - raise)
        } else {
            (bbox.x0, bbox.y0)
        };
        if framed {
            return self.text_box(xml, figure, &place);
        }
        if let (Some(picture), true) = (figure.picture, figure.labels.is_empty()) {
            return self.picture(xml, picture, bbox, origin, &place);
        }
        self.drawings += 1;
        let index = self.drawings.to_string();
        let mut attributes = vec![("draw:z-index", index.as_str())];
        attributes.extend(place.iter().map(|(name, value)| (*name, value.as_str())));
        xml.start("draw:g", &attributes)?;
        if let Some(picture) = figure.picture {
            self.picture(xml, picture, bbox, origin, &[])?;
        }
        for label in &figure.labels {
            self.label(xml, label, (origin.0 - bbox.x0, origin.1 - bbox.y0))?;
        }
        xml.end("draw:g")
    }

    /// 含有完整段落的文字框，沒有底色與外框。
    fn text_box(
        &mut self,
        xml: &mut Xml<impl Write>,
        figure: &Figure,
        place: &[(&str, String)],
    ) -> io::Result<()> {
        let bbox = text_box(figure, self.page);
        self.drawings += 1;
        let (name, order) = (format!("Text{}", self.drawings), self.drawings.to_string());
        let geometry = [
            pt(bbox.x0)?,
            pt(bbox.y0)?,
            pt(bbox.width().max(0.05))?,
            pt(bbox.height().max(0.05))?,
        ];
        let mut attributes = vec![
            ("draw:name", name.as_str()),
            ("draw:z-index", &order),
            ("svg:x", &geometry[0]),
            ("svg:y", &geometry[1]),
            ("svg:width", &geometry[2]),
            ("svg:height", &geometry[3]),
        ];
        attributes.extend(place.iter().map(|(name, value)| (*name, value.as_str())));
        xml.start("draw:frame", &attributes)?;
        xml.start("draw:text-box", &[])?;
        let outer = std::mem::replace(&mut self.boxed, true);
        let mut written = false;
        for block in &figure.blocks {
            match block {
                Block::Paragraph(p) => {
                    let frame = Frame {
                        left: figure.bbox.x0,
                        right: figure.bbox.x1,
                    };
                    written |= self.paragraph(xml, p, frame, &Opening::default())?;
                }
                Block::Separator(separator) => {
                    let frame = Frame {
                        left: bbox.x0,
                        right: bbox.x1,
                    };
                    self.rule(xml, separator, frame, 0.)?;
                    written = true;
                }
                Block::Table(_) => return Err(invalid("文字框不可含有表格")),
            }
        }
        if !written {
            self.tiny(xml, TINY)?;
        }
        self.boxed = outer;
        xml.end("draw:text-box")?;
        xml.end("draw:frame")
    }

    fn picture(
        &mut self,
        xml: &mut Xml<impl Write>,
        index: usize,
        bbox: Rect,
        (x, y): (f32, f32),
        place: &[(&str, String)],
    ) -> io::Result<()> {
        let Some(picture) = self.document.pictures.get(index) else {
            return Err(invalid("版面引用不存在的圖片"));
        };
        self.drawings += 1;
        let (name, order) = (
            format!("Picture{}", self.drawings),
            self.drawings.to_string(),
        );
        let geometry = [
            pt(x)?,
            pt(y)?,
            pt(bbox.width().max(0.05))?,
            pt(bbox.height().max(0.05))?,
        ];
        let mut attributes = vec![
            ("draw:name", name.as_str()),
            ("draw:z-index", &order),
            ("svg:x", &geometry[0]),
            ("svg:y", &geometry[1]),
            ("svg:width", &geometry[2]),
            ("svg:height", &geometry[3]),
        ];
        attributes.extend(place.iter().map(|(name, value)| (*name, value.as_str())));
        xml.start("draw:frame", &attributes)?;
        xml.empty(
            "draw:image",
            &[
                ("xlink:href", &picture_name(index, picture.format)),
                ("xlink:type", "simple"),
                ("xlink:show", "embed"),
                ("xlink:actuate", "onLoad"),
            ],
        )?;
        xml.end("draw:frame")
    }

    fn label(
        &mut self,
        xml: &mut Xml<impl Write>,
        label: &Label,
        (dx, dy): (f32, f32),
    ) -> io::Result<()> {
        let bbox = label_area(label);
        let style = self.styles.name("graphic", &[], |xml| {
            xml.empty(
                "style:graphic-properties",
                &[
                    ("draw:stroke", "none"),
                    ("draw:fill", "none"),
                    ("fo:padding", "0pt"),
                    ("fo:wrap-option", "no-wrap"),
                    ("draw:textarea-horizontal-align", "center"),
                    ("draw:textarea-vertical-align", "middle"),
                    ("draw:auto-grow-height", "false"),
                    ("draw:auto-grow-width", "false"),
                ],
            )
        })?;
        let line = pt(bbox.height().max(TINY))?;
        let paragraph = self.styles.name("paragraph", &[], |xml| {
            xml.empty(
                "style:paragraph-properties",
                &[("fo:text-align", "center"), ("fo:line-height", &line)],
            )
        })?;
        let (width, height) = (pt(bbox.width())?, pt(bbox.height())?);
        let mut attributes = vec![
            ("draw:style-name", style.as_str()),
            ("svg:width", &width),
            ("svg:height", &height),
        ];
        let (x, y) = (bbox.x0 + dx, bbox.y0 + dy);
        let place;
        let position = [pt(x)?, pt(y)?];
        if label.angle.abs() < 0.05 {
            attributes.extend([
                ("svg:x", position[0].as_str()),
                ("svg:y", position[1].as_str()),
            ]);
        } else {
            // 先以左上角為軸逆時針旋轉，再移到使中心不變的位置。
            let radians = f64::from(label.angle).to_radians();
            let (sin, cos) = label.angle.to_radians().sin_cos();
            let half = (bbox.width() / 2., bbox.height() / 2.);
            let left = x + half.0 - (half.0 * cos - half.1 * sin);
            let top = y + half.1 - (half.0 * sin + half.1 * cos);
            place = format!(
                "rotate({:.6}) translate({} {})",
                -radians,
                pt(left)?,
                pt(top)?
            );
            attributes.push(("draw:transform", &place));
        }
        xml.start("draw:custom-shape", &attributes)?;
        xml.start("text:p", &[("text:style-name", &paragraph)])?;
        let outer = std::mem::replace(&mut self.boxed, true);
        self.runs(xml, &label.runs)?;
        self.boxed = outer;
        xml.end("text:p")?;
        xml.empty(
            "draw:enhanced-geometry",
            &[
                ("svg:viewBox", "0 0 21600 21600"),
                ("draw:type", "rectangle"),
                (
                    "draw:enhanced-path",
                    "M 0 0 L 21600 0 21600 21600 0 21600 0 0 Z N",
                ),
            ],
        )?;
        xml.end("draw:custom-shape")
    }
}

/// 連結的開頭。沿用原稿的外觀，不套用軟體預設的連結樣式。
fn anchor(xml: &mut Xml<impl Write>, uri: &str) -> io::Result<()> {
    xml.start(
        "text:a",
        &[
            ("xlink:type", "simple"),
            ("xlink:href", uri),
            ("text:style-name", LINK),
            ("text:visited-style-name", LINK),
        ],
    )
}

/// 由指定列起垂直合併的列數。
fn span(table: &Table, row: usize, col: usize) -> usize {
    1 + table.rows[row + 1..]
        .iter()
        .take_while(|row| {
            cell_at(&row.cells, col).is_some_and(|cell| cell.vmerge == VMerge::Continue)
        })
        .count()
}

fn bottom(table: &Table, row: usize, col: usize) -> Option<Line> {
    cell_at(&table.rows.get(row)?.cells, col)?.borders.bottom
}

/// 由指定欄開始的儲存格。
fn cell_at(cells: &[Cell], col: usize) -> Option<&Cell> {
    let mut at = 0;
    cells.iter().find(|cell| {
        let found = at == col;
        at += cell.col_span;
        found
    })
}

fn font_size(size: f32) -> io::Result<String> {
    if !size.is_finite() {
        return Err(invalid("字級無效"));
    }
    pt((size * 2.).round().clamp(2., 3276.) / 2.)
}

fn text_properties(xml: &mut Xml<impl Write>, r: &Run) -> io::Result<()> {
    let (latin, east) = map_font(&r.font);
    let size = font_size(r.size)?;
    let mut properties = vec![
        ("fo:font-family", latin.clone()),
        ("style:font-family-generic", generic(&latin).to_owned()),
        ("style:font-family-asian", east),
        ("style:font-family-complex", latin),
        ("fo:font-size", size.clone()),
        ("style:font-size-asian", size.clone()),
        ("style:font-size-complex", size),
        ("fo:color", color(r.color)),
    ];
    let mut add = |names: [&'static str; 3], values: [&str; 3]| {
        properties.extend(names.into_iter().zip(values.map(str::to_owned)));
    };
    // 明確寫出一般樣式，才不會沿用段落或連結的格式。
    add(
        [
            "fo:font-weight",
            "style:font-weight-asian",
            "style:font-weight-complex",
        ],
        [if r.bold { "bold" } else { "normal" }; 3],
    );
    add(
        [
            "fo:font-style",
            "style:font-style-asian",
            "style:font-style-complex",
        ],
        [if r.italic { "italic" } else { "normal" }; 3],
    );
    if r.underline {
        add(
            [
                "style:text-underline-style",
                "style:text-underline-type",
                "style:text-underline-width",
            ],
            ["solid", "single", "auto"],
        );
    } else {
        properties.push(("style:text-underline-style", "none".to_owned()));
    }
    if r.strike {
        properties.push(("style:text-line-through-style", "solid".to_owned()));
        properties.push(("style:text-line-through-type", "single".to_owned()));
    }
    if r.raise != 0. && r.size > 0. {
        let percent = (100. * r.raise / r.size).clamp(-100., 100.);
        properties.push(("style:text-position", format!("{percent:.0}% 100%")));
    }
    if let Some(shade) = r.shade {
        properties.push(("fo:background-color", color(shade)));
    }
    xml.empty("style:text-properties", &borrowed(&properties))
}

/// 沒有這個字型時的替代類別。
fn generic(font: &str) -> &'static str {
    let name = font.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["mono", "typewriter", "courier", "consolas"]) {
        "modern"
    } else if has(&[
        "sans",
        "arial",
        "calibri",
        "helvetica",
        "segoe",
        "tahoma",
        "verdana",
    ]) {
        "swiss"
    } else {
        "roman"
    }
}

/// 連續空白須以元素表示，否則會被合併。
fn spaced(xml: &mut Xml<impl Write>, text: &str) -> io::Result<()> {
    let mut rest = text;
    let mut edge = true;
    while !rest.is_empty() {
        let plain = rest.find(' ').unwrap_or(rest.len());
        if plain > 0 {
            xml.text(&rest[..plain])?;
            rest = &rest[plain..];
            edge = false;
            continue;
        }
        let count = rest.len() - rest.trim_start_matches(' ').len();
        rest = &rest[count..];
        // 段落開頭與結尾的空白也會被忽略，一律以元素表示。
        let literal = usize::from(!edge && !rest.is_empty());
        if literal == 1 {
            xml.text(" ")?;
        }
        if count > literal {
            xml.empty("text:s", &[("text:c", &(count - literal).to_string())])?;
        }
    }
    Ok(())
}
