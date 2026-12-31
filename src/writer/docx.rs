//! 將版面以可編輯的 `WordprocessingML` 寫出。

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::package::Package;
use super::{
    Frame, ListStyle, Section, TINY, Xml, check_cancel, closes_table, hex, invalid, register,
    sections, tab_stops, text_box,
};
use crate::convert::Prepared;
use crate::fonts::{DEFAULT_EAST_ASIA, DEFAULT_LATIN, map_font};
use crate::model::{
    Align, Block, Borders, Cell, Figure, Label, Line, Marker, PageLayout, Paragraph, Placement,
    Rect, Run, RunKind, Separator, Table, VMerge,
};
use crate::output::PictureFormat;

const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE_RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const DRAWING: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PICTURE: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const GROUP: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup";
const SHAPE: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
const NAMESPACES: [(&str, &str); 7] = [
    ("xmlns:w", WORD),
    ("xmlns:r", RELATIONSHIPS),
    (
        "xmlns:wp",
        "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    ),
    ("xmlns:a", DRAWING),
    ("xmlns:pic", PICTURE),
    ("xmlns:wpg", GROUP),
    ("xmlns:wps", SHAPE),
];

/// 寫出大小有上限的 DOCX 封裝。
///
/// # Errors
///
/// 內容超出可表示範圍、已取消，或寫入／封裝失敗。
pub(crate) fn write<W: Write>(document: &Prepared, out: W, cancel: &AtomicBool) -> io::Result<W> {
    check_cancel(cancel)?;
    let sections = sections(&document.pages)?;
    let mut package = Package::new(out);
    let mut body = Body {
        document,
        cancel,
        links: BTreeMap::new(),
        lists: Vec::new(),
        drawings: 0,
        page: Rect::default(),
    };
    package.add("word/document.xml", |out| body.write(out, &sections))?;
    let running = sections
        .iter()
        .any(|section| !section.header.is_empty() || !section.footer.is_empty());
    if running {
        // 編號 0 供沒有頁首與頁尾的首頁使用。
        for kind in ["header", "footer"] {
            let frame = Frame {
                left: 0.,
                right: 0.,
            };
            package.add(&format!("word/{kind}0.xml"), |out| {
                body.edge(out, kind, &[], frame)
            })?;
        }
        for (index, section) in sections.iter().enumerate() {
            let frame = section.frame();
            for (kind, paragraphs) in [("header", section.header), ("footer", section.footer)] {
                package.add(&format!("word/{kind}{}.xml", index + 1), |out| {
                    body.edge(out, kind, paragraphs, frame)
                })?;
            }
        }
    }
    package.add("word/styles.xml", |out| styles(out, document.body_size))?;
    package.add("word/settings.xml", settings)?;
    package.add("word/numbering.xml", |out| numbering(out, &body.lists))?;
    package.add("word/_rels/document.xml.rels", |out| {
        relationships(
            out,
            document,
            &body.links,
            if running { sections.len() } else { 0 },
        )
    })?;
    package.add("_rels/.rels", |out| {
        let mut xml = Xml::new(out);
        xml.declaration()?;
        xml.start("Relationships", &[("xmlns", PACKAGE_RELATIONSHIPS)])?;
        relationship(&mut xml, "rId1", "officeDocument", "word/document.xml")?;
        xml.end("Relationships")
    })?;
    package.add("[Content_Types].xml", |out| {
        content_types(out, if running { sections.len() } else { 0 })
    })?;
    for (index, picture) in document.pictures.iter().enumerate() {
        check_cancel(cancel)?;
        let name = format!("word/media/{}", picture_name(index, picture.format));
        package.store(&name, &picture.data)?;
    }
    check_cancel(cancel)?;
    package.finish()
}

fn picture_name(index: usize, format: PictureFormat) -> String {
    let extension = match format {
        PictureFormat::Png => "png",
        PictureFormat::Jpeg => "jpeg",
    };
    format!("image{}.{extension}", index + 1)
}

fn content_types(out: &mut dyn Write, edges: usize) -> io::Result<()> {
    const MAIN: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let mut xml = Xml::new(out);
    xml.declaration()?;
    xml.start(
        "Types",
        &[(
            "xmlns",
            "http://schemas.openxmlformats.org/package/2006/content-types",
        )],
    )?;
    for (extension, kind) in [
        (
            "rels",
            "application/vnd.openxmlformats-package.relationships+xml",
        ),
        ("png", "image/png"),
        ("jpeg", "image/jpeg"),
    ] {
        xml.empty(
            "Default",
            &[("Extension", extension), ("ContentType", kind)],
        )?;
    }
    let mut part = |name: &str, kind: &str| {
        xml.empty(
            "Override",
            &[
                ("PartName", &format!("/word/{name}.xml")),
                ("ContentType", &format!("{MAIN}.{kind}+xml")),
            ],
        )
    };
    part("document", "document.main")?;
    for name in ["styles", "settings", "numbering"] {
        part(name, name)?;
    }
    for index in (0..=edges).filter(|_| edges > 0) {
        for kind in ["header", "footer"] {
            part(&format!("{kind}{index}"), kind)?;
        }
    }
    xml.end("Types")
}

fn relationship(xml: &mut Xml<impl Write>, id: &str, kind: &str, target: &str) -> io::Result<()> {
    xml.empty(
        "Relationship",
        &[
            ("Id", id),
            ("Type", &format!("{RELATIONSHIPS}/{kind}")),
            ("Target", target),
        ],
    )
}

fn relationships(
    out: &mut dyn Write,
    document: &Prepared,
    links: &BTreeMap<Arc<str>, usize>,
    edges: usize,
) -> io::Result<()> {
    let mut xml = Xml::new(out);
    xml.declaration()?;
    xml.start("Relationships", &[("xmlns", PACKAGE_RELATIONSHIPS)])?;
    for kind in ["styles", "settings", "numbering"] {
        relationship(&mut xml, kind, kind, &format!("{kind}.xml"))?;
    }
    for index in (0..=edges).filter(|_| edges > 0) {
        for kind in ["header", "footer"] {
            let name = format!("{kind}{index}");
            relationship(&mut xml, &name, kind, &format!("{name}.xml"))?;
        }
    }
    for (index, picture) in document.pictures.iter().enumerate() {
        let target = format!("media/{}", picture_name(index, picture.format));
        relationship(&mut xml, &format!("image{index}"), "image", &target)?;
    }
    for (uri, index) in links {
        xml.empty(
            "Relationship",
            &[
                ("Id", &format!("link{index}")),
                ("Type", &format!("{RELATIONSHIPS}/hyperlink")),
                ("Target", uri),
                ("TargetMode", "External"),
            ],
        )?;
    }
    xml.end("Relationships")
}

fn settings(out: &mut dyn Write) -> io::Result<()> {
    let mut xml = Xml::new(out);
    xml.declaration()?;
    xml.start("w:settings", &[("xmlns:w", WORD)])?;
    // 沒有定位點的欄位以小間距分開。
    val(&mut xml, "w:defaultTabStop", "240")?;
    xml.start("w:compat", &[])?;
    xml.empty(
        "w:compatSetting",
        &[
            ("w:name", "compatibilityMode"),
            ("w:uri", "http://schemas.microsoft.com/office/word"),
            ("w:val", "15"),
        ],
    )?;
    xml.end("w:compat")?;
    xml.end("w:settings")
}

/// 每個清單各有一組編號定義，起始值取自第一個項目。
fn numbering(out: &mut dyn Write, lists: &[ListStyle]) -> io::Result<()> {
    let mut xml = Xml::new(out);
    xml.declaration()?;
    xml.start("w:numbering", &[("xmlns:w", WORD)])?;
    for (index, list) in lists.iter().enumerate() {
        let id = index.to_string();
        xml.start("w:abstractNum", &[("w:abstractNumId", &id)])?;
        val(&mut xml, "w:multiLevelType", "singleLevel")?;
        xml.start("w:lvl", &[("w:ilvl", "0")])?;
        let (start, format, text) = match list.marker {
            Marker::Bullet(ch) => (1, "bullet", ch.to_string()),
            Marker::Number { value, suffix } => (value, "decimal", format!("%1{suffix}")),
        };
        val(&mut xml, "w:start", &start.to_string())?;
        val(&mut xml, "w:numFmt", format)?;
        val(
            &mut xml,
            "w:suff",
            if list.tabbed { "tab" } else { "space" },
        )?;
        val(&mut xml, "w:lvlText", &text)?;
        val(&mut xml, "w:lvlJc", "left")?;
        xml.start("w:rPr", &[])?;
        fonts(&mut xml, &list.font, &list.font)?;
        if let Some(size) = list.size {
            let size = half_points(size, 2, 3276)?;
            val(&mut xml, "w:sz", &size)?;
            val(&mut xml, "w:szCs", &size)?;
        }
        xml.end("w:rPr")?;
        xml.end("w:lvl")?;
        xml.end("w:abstractNum")?;
    }
    for index in 0..lists.len() {
        xml.start("w:num", &[("w:numId", &(index + 1).to_string())])?;
        val(&mut xml, "w:abstractNumId", &index.to_string())?;
        xml.end("w:num")?;
    }
    xml.end("w:numbering")
}

fn val(xml: &mut Xml<impl Write>, name: &str, value: &str) -> io::Result<()> {
    xml.empty(name, &[("w:val", value)])
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "先驗證 XML 座標位於 i32 範圍再取整"
)]
fn scaled(points: f32, scale: f64) -> io::Result<i32> {
    let value = (f64::from(points) * scale).round();
    // 規格的座標為 32 位元，Word 另要求在正負 2^30 內。
    if !(-1_073_741_824. ..=1_073_741_823.).contains(&value) {
        return Err(invalid("座標超出可表示的範圍"));
    }
    Ok(value as i32)
}

fn twip(points: f32) -> io::Result<i32> {
    scaled(points, 20.)
}

fn emu(points: f32) -> io::Result<String> {
    scaled(points, 12700.).map(|value| value.to_string())
}

/// 圖形的長度不可為零。
fn emu_length(points: f32) -> io::Result<String> {
    scaled(points, 12700.).map(|value| value.max(1).to_string())
}

fn half_points(size: f32, min: i32, max: i32) -> io::Result<String> {
    if !size.is_finite() {
        return Err(invalid("字級無效"));
    }
    let value = (f64::from(size) * 2.).round();
    Ok(format!(
        "{:.0}",
        value.clamp(f64::from(min), f64::from(max))
    ))
}

fn fonts(xml: &mut Xml<impl Write>, latin: &str, east: &str) -> io::Result<()> {
    xml.empty(
        "w:rFonts",
        &[
            ("w:ascii", latin),
            ("w:hAnsi", latin),
            ("w:cs", latin),
            ("w:eastAsia", east),
        ],
    )
}

fn styles(out: &mut dyn Write, body_size: f32) -> io::Result<()> {
    let mut xml = Xml::new(out);
    xml.declaration()?;
    xml.start("w:styles", &[("xmlns:w", WORD)])?;
    xml.start("w:docDefaults", &[])?;
    xml.start("w:rPrDefault", &[])?;
    xml.start("w:rPr", &[])?;
    fonts(&mut xml, DEFAULT_LATIN, DEFAULT_EAST_ASIA)?;
    let size = half_points(body_size, 8, 144)?;
    val(&mut xml, "w:sz", &size)?;
    val(&mut xml, "w:szCs", &size)?;
    xml.end("w:rPr")?;
    xml.end("w:rPrDefault")?;
    xml.start("w:pPrDefault", &[])?;
    xml.start("w:pPr", &[])?;
    // 分頁與中英文間距都已由 PDF 決定。
    val(&mut xml, "w:widowControl", "0")?;
    val(&mut xml, "w:autoSpaceDE", "0")?;
    val(&mut xml, "w:autoSpaceDN", "0")?;
    xml.empty("w:spacing", &[("w:before", "0"), ("w:after", "0")])?;
    xml.end("w:pPr")?;
    xml.end("w:pPrDefault")?;
    xml.end("w:docDefaults")?;
    xml.start(
        "w:style",
        &[
            ("w:type", "paragraph"),
            ("w:default", "1"),
            ("w:styleId", "Normal"),
        ],
    )?;
    val(&mut xml, "w:name", "Normal")?;
    xml.end("w:style")?;
    for level in 1..=3 {
        xml.start(
            "w:style",
            &[
                ("w:type", "paragraph"),
                ("w:styleId", &format!("Heading{level}")),
            ],
        )?;
        val(&mut xml, "w:name", &format!("heading {level}"))?;
        val(&mut xml, "w:basedOn", "Normal")?;
        val(&mut xml, "w:next", "Normal")?;
        xml.empty("w:qFormat", &[])?;
        xml.start("w:pPr", &[])?;
        val(&mut xml, "w:outlineLvl", &(level - 1).to_string())?;
        xml.end("w:pPr")?;
        xml.end("w:style")?;
    }
    xml.end("w:styles")
}

/// 段落之外、由頁面決定的設定。
#[derive(Default)]
struct Opening<'a> {
    page_break: bool,
    /// 加入段前距。
    lead: f32,
    floats: &'a [Figure],
}

struct Body<'a> {
    document: &'a Prepared,
    cancel: &'a AtomicBool,
    links: BTreeMap<Arc<str>, usize>,
    /// 標記與標記後是否有定位點。
    lists: Vec<ListStyle>,
    drawings: usize,
    /// 目前頁面的範圍。
    page: Rect,
}

impl Body<'_> {
    fn write(&mut self, out: &mut dyn Write, sections: &[Section<'_>]) -> io::Result<()> {
        let mut xml = Xml::new(out);
        xml.declaration()?;
        xml.start("w:document", &NAMESPACES)?;
        xml.start("w:body", &[])?;
        let running = sections
            .iter()
            .any(|section| !section.header.is_empty() || !section.footer.is_empty());
        for (index, section) in sections.iter().enumerate() {
            for (order, page) in section.pages.iter().enumerate() {
                check_cancel(self.cancel)?;
                self.page(&mut xml, section, page, order)?;
            }
            let edges = running.then_some(index + 1);
            if index + 1 < sections.len() {
                xml.start("w:p", &[])?;
                xml.start("w:pPr", &[])?;
                tiny_spacing(&mut xml, TINY)?;
                section_properties(&mut xml, section, edges)?;
                xml.end("w:pPr")?;
                xml.end("w:p")?;
            } else {
                section_properties(&mut xml, section, edges)?;
            }
        }
        xml.end("w:body")?;
        xml.end("w:document")
    }

    fn edge(
        &mut self,
        out: &mut dyn Write,
        kind: &str,
        paragraphs: &[Paragraph],
        frame: Frame,
    ) -> io::Result<()> {
        let name = if kind == "header" { "w:hdr" } else { "w:ftr" };
        let mut xml = Xml::new(out);
        xml.declaration()?;
        xml.start(name, &NAMESPACES)?;
        for paragraph in paragraphs {
            // 頁首與頁尾有各自的關聯部件，這裡不保留連結。
            let mut paragraph = paragraph.clone();
            for run in &mut paragraph.runs {
                run.link = None;
            }
            self.paragraph(&mut xml, &paragraph, frame, &Opening::default())?;
        }
        if paragraphs.is_empty() {
            tiny(&mut xml, TINY)?;
        }
        xml.end(name)
    }

    fn page(
        &mut self,
        xml: &mut Xml<impl Write>,
        section: &Section<'_>,
        page: &PageLayout,
        order: usize,
    ) -> io::Result<()> {
        self.page = Rect::new(0., 0., page.width, page.height);
        let page_break = order > 0 && !page.continues;
        let frame = section.frame();
        let mut opening = Opening {
            page_break,
            lead: if page.continues {
                0.
            } else {
                section.lead(order, page)
            },
            floats: &page.floats,
        };
        let leads = matches!(page.blocks.first(), Some(Block::Paragraph(p)) if !p.is_blank());
        if !leads && (page_break || !page.floats.is_empty() || page.blocks.is_empty()) {
            // 分頁與固定位置的圖片需要附著在段落上。
            let lead = opening.lead;
            self.anchor(xml, &opening)?;
            opening = Opening {
                lead,
                ..Opening::default()
            };
        }
        for (index, block) in page.blocks.iter().enumerate() {
            check_cancel(self.cancel)?;
            let current = std::mem::take(&mut opening);
            match block {
                Block::Paragraph(paragraph) => {
                    self.paragraph(xml, paragraph, frame, &current)?;
                }
                Block::Separator(separator) => {
                    rule(xml, separator, frame, current.lead)?;
                }
                Block::Table(table) => {
                    let gap = table.space_before + current.lead;
                    let after_table = matches!(
                        index.checked_sub(1).map(|i| &page.blocks[i]),
                        Some(Block::Table(_))
                    );
                    if gap > 1. && !after_table {
                        tiny(xml, gap)?;
                    }
                    self.table(xml, table, section)?;
                    let next = page.blocks.get(index + 1);
                    if closes_table(next) {
                        let gap = match next {
                            Some(Block::Table(next)) => next.space_before.max(TINY),
                            _ => TINY,
                        };
                        tiny(xml, gap)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// 只用來分頁與固定圖片的極小段落。
    fn anchor(&mut self, xml: &mut Xml<impl Write>, opening: &Opening<'_>) -> io::Result<()> {
        xml.start("w:p", &[])?;
        xml.start("w:pPr", &[])?;
        if opening.page_break {
            xml.empty("w:pageBreakBefore", &[])?;
        }
        tiny_spacing(xml, TINY)?;
        tiny_mark(xml)?;
        xml.end("w:pPr")?;
        for figure in opening.floats {
            self.figure(xml, figure, 0.)?;
        }
        xml.end("w:p")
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
        xml.start("w:p", &[])?;
        xml.start("w:pPr", &[])?;
        if let Some(level) = p.heading {
            if !(1..=3).contains(&level) {
                return Err(invalid("標題層級超出範圍"));
            }
            val(xml, "w:pStyle", &format!("Heading{level}"))?;
        }
        if opening.page_break {
            xml.empty("w:pageBreakBefore", &[])?;
        }
        if let Some(item) = p.list {
            register(&mut self.lists, item, p)?;
            let number = item.list + 1;
            xml.start("w:numPr", &[])?;
            val(xml, "w:ilvl", "0")?;
            val(xml, "w:numId", &number.to_string())?;
            xml.end("w:numPr")?;
        }
        let stops = tab_stops(p, frame.left);
        if !stops.is_empty() {
            xml.start("w:tabs", &[])?;
            for stop in stops {
                let position = twip(stop - frame.left)?.to_string();
                xml.empty("w:tab", &[("w:val", "left"), ("w:pos", &position)])?;
            }
            xml.end("w:tabs")?;
        }
        let before = twip(p.space_before + opening.lead)?.max(0).to_string();
        let after = twip(p.space_after)?.max(0).to_string();
        let line = p
            .line_height
            .map(|height| twip(height.max(TINY)))
            .transpose()?;
        let line = line.map(|height| height.to_string());
        let mut spacing = vec![("w:before", before.as_str()), ("w:after", &after)];
        if let Some(line) = &line {
            spacing.extend([("w:line", line.as_str()), ("w:lineRule", "exact")]);
        }
        xml.empty("w:spacing", &spacing)?;
        indents(xml, frame.indents(p), p.indent_first)?;
        val(
            xml,
            "w:jc",
            match p.align {
                Align::Left => "left",
                Align::Center => "center",
                Align::Right => "right",
                Align::Justify => "both",
            },
        )?;
        if let Some(run) = p.runs.iter().find(|run| run.kind == RunKind::Text) {
            // 段落標記的格式決定清單標記的外觀。
            run_properties(xml, run)?;
        } else {
            tiny_mark(xml)?;
        }
        xml.end("w:pPr")?;
        for figure in opening.floats {
            self.figure(xml, figure, 0.)?;
        }
        self.runs(xml, &p.runs)?;
        xml.end("w:p")?;
        Ok(true)
    }

    fn runs(&mut self, xml: &mut Xml<impl Write>, runs: &[Run]) -> io::Result<()> {
        for group in runs.chunk_by(|a, b| a.link == b.link) {
            let link = group.first().and_then(|run| run.link.clone());
            if let Some(uri) = &link {
                let next = self.links.len();
                let id = *self.links.entry(Arc::clone(uri)).or_insert(next);
                xml.start("w:hyperlink", &[("r:id", &format!("link{id}"))])?;
            }
            for run in group {
                self.run(xml, run)?;
            }
            if link.is_some() {
                xml.end("w:hyperlink")?;
            }
        }
        Ok(())
    }

    fn run(&mut self, xml: &mut Xml<impl Write>, r: &Run) -> io::Result<()> {
        match &r.kind {
            RunKind::Figure(figure) => return self.figure(xml, figure, r.raise),
            RunKind::Inline(_) => return Err(invalid("圖片尚未放入版面")),
            RunKind::PageNumber => xml.start("w:fldSimple", &[("w:instr", " PAGE ")])?,
            RunKind::Text | RunKind::Tab(_) => {}
        }
        xml.start("w:r", &[])?;
        run_properties(xml, r)?;
        if r.is_tab() {
            xml.empty("w:tab", &[])?;
        } else {
            xml.start("w:t", &[("xml:space", "preserve")])?;
            xml.text(&r.text)?;
            xml.end("w:t")?;
        }
        xml.end("w:r")?;
        if r.kind == RunKind::PageNumber {
            xml.end("w:fldSimple")?;
        }
        Ok(())
    }

    fn table(
        &mut self,
        xml: &mut Xml<impl Write>,
        table: &Table,
        section: &Section<'_>,
    ) -> io::Result<()> {
        let total: f32 = table.col_widths.iter().sum();
        if !total.is_finite() || total <= 0. {
            return Err(invalid("表格欄寬無效"));
        }
        let scale = (section.width / total).min(1.);
        let widths = table
            .col_widths
            .iter()
            .map(|w| twip(w * scale).map(|width| width.max(1)))
            .collect::<io::Result<Vec<_>>>()?;
        xml.start("w:tbl", &[])?;
        xml.start("w:tblPr", &[])?;
        let total = sum_width(&widths)?.to_string();
        xml.empty("w:tblW", &[("w:w", &total), ("w:type", "dxa")])?;
        let indent = twip(table.bbox.x0 - section.frame().left)?.to_string();
        xml.empty("w:tblInd", &[("w:w", &indent), ("w:type", "dxa")])?;
        xml.empty("w:tblLayout", &[("w:type", "fixed")])?;
        xml.start("w:tblCellMar", &[])?;
        for (side, width) in [
            ("top", "0"),
            ("left", "40"),
            ("bottom", "0"),
            ("right", "40"),
        ] {
            xml.empty(&format!("w:{side}"), &[("w:w", width), ("w:type", "dxa")])?;
        }
        xml.end("w:tblCellMar")?;
        xml.end("w:tblPr")?;
        xml.start("w:tblGrid", &[])?;
        for width in &widths {
            xml.empty("w:gridCol", &[("w:w", &width.to_string())])?;
        }
        xml.end("w:tblGrid")?;
        for (index, row) in table.rows.iter().enumerate() {
            check_cancel(self.cancel)?;
            xml.start("w:tr", &[])?;
            xml.start("w:trPr", &[])?;
            let height = twip(row.height)?.max(0).to_string();
            xml.empty(
                "w:trHeight",
                &[("w:val", height.as_str()), ("w:hRule", "atLeast")],
            )?;
            if index < table.header_rows {
                xml.empty("w:tblHeader", &[])?;
            }
            xml.end("w:trPr")?;
            let mut col = 0_usize;
            for cell in &row.cells {
                let end = col
                    .checked_add(cell.col_span)
                    .filter(|&end| end > col && end <= widths.len())
                    .ok_or_else(|| invalid("儲存格跨欄超出表格網格"))?;
                self.cell(xml, cell, sum_width(&widths[col..end])?)?;
                col = end;
            }
            if col != widths.len() {
                return Err(invalid("表格列未覆蓋預期欄位"));
            }
            xml.end("w:tr")?;
        }
        xml.end("w:tbl")
    }

    fn cell(&mut self, xml: &mut Xml<impl Write>, cell: &Cell, width: i32) -> io::Result<()> {
        xml.start("w:tc", &[])?;
        xml.start("w:tcPr", &[])?;
        xml.empty("w:tcW", &[("w:w", &width.to_string()), ("w:type", "dxa")])?;
        if cell.col_span > 1 {
            val(xml, "w:gridSpan", &cell.col_span.to_string())?;
        }
        match cell.vmerge {
            VMerge::Restart => val(xml, "w:vMerge", "restart")?,
            VMerge::Continue => val(xml, "w:vMerge", "continue")?,
            VMerge::None => {}
        }
        cell_borders(xml, &cell.borders)?;
        if let Some(color) = cell.shading {
            shading(xml, color)?;
        }
        if cell.valign_center {
            val(xml, "w:vAlign", "center")?;
        }
        xml.end("w:tcPr")?;
        let mut written = false;
        for p in &cell.paragraphs {
            let frame = Frame {
                left: p.origin,
                right: p.right,
            };
            written |= self.paragraph(xml, p, frame, &Opening::default())?;
        }
        if !written {
            tiny(xml, TINY)?;
        }
        xml.end("w:tc")
    }

    /// 寫出圖片與圖上的文字。固定位置的圖片以頁面為基準。
    fn figure(&mut self, xml: &mut Xml<impl Write>, figure: &Figure, raise: f32) -> io::Result<()> {
        let framed = !figure.blocks.is_empty();
        if figure.picture.is_none() && figure.labels.is_empty() && !framed {
            return Ok(());
        }
        let bbox = if framed {
            text_box(figure, self.page)
        } else {
            figure.bbox
        };
        let size = [emu_length(bbox.width())?, emu_length(bbox.height())?];
        let extent = [("cx", size[0].as_str()), ("cy", size[1].as_str())];
        let inline = matches!(figure.placement, Placement::Flow | Placement::Inline);
        let container = if inline { "wp:inline" } else { "wp:anchor" };
        self.drawings += 1;
        let id = self.drawings.to_string();
        xml.start("w:r", &[])?;
        if raise != 0. {
            xml.start("w:rPr", &[])?;
            position(xml, raise)?;
            xml.end("w:rPr")?;
        }
        xml.start("w:drawing", &[])?;
        let margins = [("distT", "0"), ("distB", "0")];
        if inline {
            xml.start(
                container,
                &[margins[0], margins[1], ("distL", "0"), ("distR", "0")],
            )?;
        } else {
            let behind = if figure.placement == Placement::Behind {
                "1"
            } else {
                "0"
            };
            let gap = if figure.placement == Placement::Beside {
                "38100"
            } else {
                "0"
            };
            xml.start(
                container,
                &[
                    margins[0],
                    margins[1],
                    ("distL", gap),
                    ("distR", gap),
                    ("simplePos", "0"),
                    ("relativeHeight", &id),
                    ("behindDoc", behind),
                    ("locked", "0"),
                    ("layoutInCell", "1"),
                    ("allowOverlap", "1"),
                ],
            )?;
            xml.empty("wp:simplePos", &[("x", "0"), ("y", "0")])?;
            for (name, offset) in [("wp:positionH", bbox.x0), ("wp:positionV", bbox.y0)] {
                xml.start(name, &[("relativeFrom", "page")])?;
                xml.start("wp:posOffset", &[])?;
                xml.text(&emu(offset)?)?;
                xml.end("wp:posOffset")?;
                xml.end(name)?;
            }
        }
        xml.empty("wp:extent", &extent)?;
        xml.empty(
            "wp:effectExtent",
            &[("l", "0"), ("t", "0"), ("r", "0"), ("b", "0")],
        )?;
        match figure.placement {
            Placement::Beside => xml.empty("wp:wrapSquare", &[("wrapText", "bothSides")])?,
            Placement::Behind | Placement::Front => xml.empty("wp:wrapNone", &[])?,
            Placement::Flow | Placement::Inline => {}
        }
        let name = format!("Figure {id}");
        xml.empty("wp:docPr", &[("id", &id), ("name", &name)])?;
        xml.empty("wp:cNvGraphicFramePr", &[])?;
        xml.start("a:graphic", &[])?;
        if framed {
            xml.start("a:graphicData", &[("uri", SHAPE)])?;
            self.text_box(xml, figure, &size)?;
        } else if let (Some(picture), true) = (figure.picture, figure.labels.is_empty()) {
            xml.start("a:graphicData", &[("uri", PICTURE)])?;
            self.picture(xml, picture, &size)?;
        } else {
            xml.start("a:graphicData", &[("uri", GROUP)])?;
            self.group(xml, figure, &size)?;
        }
        xml.end("a:graphicData")?;
        xml.end("a:graphic")?;
        xml.end(container)?;
        xml.end("w:drawing")?;
        xml.end("w:r")
    }

    /// 含有完整段落的文字框，沒有底色與外框。
    fn text_box(
        &mut self,
        xml: &mut Xml<impl Write>,
        figure: &Figure,
        size: &[String; 2],
    ) -> io::Result<()> {
        xml.start("wps:wsp", &[])?;
        xml.empty("wps:cNvSpPr", &[("txBox", "1")])?;
        xml.start("wps:spPr", &[])?;
        transform(xml, ["0", "0"], size, 0.)?;
        invisible(xml)?;
        xml.end("wps:spPr")?;
        xml.start("wps:txbx", &[])?;
        xml.start("w:txbxContent", &[])?;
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
                        left: figure.bbox.x0,
                        right: text_box(figure, self.page).x1,
                    };
                    rule(xml, separator, frame, 0.)?;
                    written = true;
                }
                Block::Table(_) => return Err(invalid("文字框不可含有表格")),
            }
        }
        if !written {
            tiny(xml, TINY)?;
        }
        xml.end("w:txbxContent")?;
        xml.end("wps:txbx")?;
        body_properties(xml, "square", "t")?;
        xml.end("wps:wsp")
    }

    fn picture(
        &mut self,
        xml: &mut Xml<impl Write>,
        index: usize,
        size: &[String; 2],
    ) -> io::Result<()> {
        if index >= self.document.pictures.len() {
            return Err(invalid("版面引用不存在的圖片"));
        }
        self.drawings += 1;
        let id = self.drawings.to_string();
        xml.start("pic:pic", &[])?;
        xml.start("pic:nvPicPr", &[])?;
        let name = format!("Picture {id}");
        xml.empty("pic:cNvPr", &[("id", &id), ("name", &name)])?;
        xml.empty("pic:cNvPicPr", &[])?;
        xml.end("pic:nvPicPr")?;
        xml.start("pic:blipFill", &[])?;
        xml.empty("a:blip", &[("r:embed", &format!("image{index}"))])?;
        xml.start("a:stretch", &[])?;
        xml.empty("a:fillRect", &[])?;
        xml.end("a:stretch")?;
        xml.end("pic:blipFill")?;
        xml.start("pic:spPr", &[])?;
        transform(xml, ["0", "0"], size, 0.)?;
        rectangle(xml)?;
        xml.end("pic:spPr")?;
        xml.end("pic:pic")
    }

    fn group(
        &mut self,
        xml: &mut Xml<impl Write>,
        figure: &Figure,
        size: &[String; 2],
    ) -> io::Result<()> {
        xml.start("wpg:wgp", &[])?;
        xml.empty("wpg:cNvGrpSpPr", &[])?;
        xml.start("wpg:grpSpPr", &[])?;
        xml.start("a:xfrm", &[])?;
        let extent = [("cx", size[0].as_str()), ("cy", size[1].as_str())];
        xml.empty("a:off", &[("x", "0"), ("y", "0")])?;
        xml.empty("a:ext", &extent)?;
        xml.empty("a:chOff", &[("x", "0"), ("y", "0")])?;
        xml.empty("a:chExt", &extent)?;
        xml.end("a:xfrm")?;
        xml.end("wpg:grpSpPr")?;
        if let Some(picture) = figure.picture {
            self.picture(xml, picture, size)?;
        }
        for label in &figure.labels {
            self.label(xml, label, figure.bbox)?;
        }
        xml.end("wpg:wgp")
    }

    fn label(&mut self, xml: &mut Xml<impl Write>, label: &Label, area: Rect) -> io::Result<()> {
        let bbox = label_area(label);
        let offset = [emu(bbox.x0 - area.x0)?, emu(bbox.y0 - area.y0)?];
        let size = [emu_length(bbox.width())?, emu_length(bbox.height())?];
        self.drawings += 1;
        let id = self.drawings.to_string();
        xml.start("wps:wsp", &[])?;
        let name = format!("Label {id}");
        xml.empty("wps:cNvPr", &[("id", &id), ("name", &name)])?;
        xml.empty("wps:cNvSpPr", &[("txBox", "1")])?;
        xml.start("wps:spPr", &[])?;
        transform(xml, [&offset[0], &offset[1]], &size, label.angle)?;
        invisible(xml)?;
        xml.end("wps:spPr")?;
        xml.start("wps:txbx", &[])?;
        xml.start("w:txbxContent", &[])?;
        xml.start("w:p", &[])?;
        xml.start("w:pPr", &[])?;
        let line = twip(bbox.height().max(TINY))?.to_string();
        xml.empty(
            "w:spacing",
            &[("w:line", line.as_str()), ("w:lineRule", "exact")],
        )?;
        val(xml, "w:jc", "center")?;
        xml.end("w:pPr")?;
        let runs: Vec<Run> = label
            .runs
            .iter()
            .map(|run| Run {
                link: None,
                ..run.clone()
            })
            .collect();
        self.runs(xml, &runs)?;
        xml.end("w:p")?;
        xml.end("w:txbxContent")?;
        xml.end("wps:txbx")?;
        body_properties(xml, "none", "ctr")?;
        xml.end("wps:wsp")
    }
}

/// 左右略為放寬，容許替代字型較寬。
pub(super) fn label_area(label: &Label) -> Rect {
    let pad = 2. + 0.05 * label.bbox.width();
    Rect::new(
        label.bbox.x0 - pad,
        label.bbox.y0,
        label.bbox.x1 + pad,
        label.bbox.y1,
    )
}

fn transform(
    xml: &mut Xml<impl Write>,
    [x, y]: [&str; 2],
    size: &[String; 2],
    angle: f32,
) -> io::Result<()> {
    // 單位為六萬分之一度，範圍 0 至 360 度。
    let rotation = scaled(angle.rem_euclid(360.), 60000.)?.to_string();
    if rotation == "0" {
        xml.start("a:xfrm", &[])?;
    } else {
        xml.start("a:xfrm", &[("rot", &rotation)])?;
    }
    xml.empty("a:off", &[("x", x), ("y", y)])?;
    xml.empty("a:ext", &[("cx", &size[0]), ("cy", &size[1])])?;
    xml.end("a:xfrm")
}

/// 沒有底色與外框的矩形。
fn invisible(xml: &mut Xml<impl Write>) -> io::Result<()> {
    rectangle(xml)?;
    xml.empty("a:noFill", &[])?;
    xml.start("a:ln", &[])?;
    xml.empty("a:noFill", &[])?;
    xml.end("a:ln")
}

/// 文字框的換行與垂直對齊方式。
fn body_properties(xml: &mut Xml<impl Write>, wrap: &str, anchor: &str) -> io::Result<()> {
    xml.start(
        "wps:bodyPr",
        &[
            ("rot", "0"),
            ("wrap", wrap),
            ("lIns", "0"),
            ("tIns", "0"),
            ("rIns", "0"),
            ("bIns", "0"),
            ("anchor", anchor),
        ],
    )?;
    xml.empty("a:noAutofit", &[])?;
    xml.end("wps:bodyPr")
}

fn rectangle(xml: &mut Xml<impl Write>) -> io::Result<()> {
    xml.start("a:prstGeom", &[("prst", "rect")])?;
    xml.empty("a:avLst", &[])?;
    xml.end("a:prstGeom")
}

fn section_properties(
    xml: &mut Xml<impl Write>,
    section: &Section<'_>,
    edges: Option<usize>,
) -> io::Result<()> {
    xml.start("w:sectPr", &[])?;
    if let Some(index) = edges {
        for kind in ["header", "footer"] {
            xml.empty(
                &format!("w:{kind}Reference"),
                &[("w:type", "default"), ("r:id", &format!("{kind}{index}"))],
            )?;
            if section.plain_first {
                xml.empty(
                    &format!("w:{kind}Reference"),
                    &[("w:type", "first"), ("r:id", &format!("{kind}0"))],
                )?;
            }
        }
    }
    let (width, height) = (
        twip(section.width)?.max(1).to_string(),
        twip(section.height)?.max(1).to_string(),
    );
    let mut size = vec![("w:w", width.as_str()), ("w:h", height.as_str())];
    if section.width > section.height {
        size.push(("w:orient", "landscape"));
    }
    xml.empty("w:pgSz", &size)?;
    let [top, right, bottom, left] = section.margins;
    let [header, footer] = section.distances;
    let values = [top, right, bottom, left, header, footer]
        .map(|value| twip(value).map(|value| value.to_string()));
    let names = [
        "w:top", "w:right", "w:bottom", "w:left", "w:header", "w:footer",
    ];
    let mut margins = Vec::new();
    for (name, value) in names.into_iter().zip(values) {
        margins.push((name, value?));
    }
    let mut margins: Vec<(&str, &str)> = margins.iter().map(|(n, v)| (*n, v.as_str())).collect();
    margins.push(("w:gutter", "0"));
    xml.empty("w:pgMar", &margins)?;
    if let Some(number) = section.number {
        xml.empty("w:pgNumType", &[("w:start", &number.to_string())])?;
    }
    if section.plain_first {
        xml.empty("w:titlePg", &[])?;
    }
    xml.end("w:sectPr")
}

fn tiny_spacing(xml: &mut Xml<impl Write>, height: f32) -> io::Result<()> {
    // 行高上限為 1584 pt。
    let line = twip(height.clamp(TINY, 1500.))?.to_string();
    xml.empty(
        "w:spacing",
        &[("w:line", line.as_str()), ("w:lineRule", "exact")],
    )
}

fn tiny_mark(xml: &mut Xml<impl Write>) -> io::Result<()> {
    xml.start("w:rPr", &[])?;
    val(xml, "w:sz", "2")?;
    val(xml, "w:szCs", "2")?;
    xml.end("w:rPr")
}

/// 高度固定的空白段落。
fn tiny(xml: &mut Xml<impl Write>, height: f32) -> io::Result<()> {
    xml.start("w:p", &[])?;
    xml.start("w:pPr", &[])?;
    tiny_spacing(xml, height)?;
    tiny_mark(xml)?;
    xml.end("w:pPr")?;
    xml.end("w:p")
}

fn indents(xml: &mut Xml<impl Write>, sides: [f32; 2], first: f32) -> io::Result<()> {
    let [left, right] = sides;
    let (left, right) = (twip(left)?.to_string(), twip(right)?.to_string());
    let first = twip(first)?;
    let indent = first.unsigned_abs().to_string();
    let mut attributes = vec![("w:left", left.as_str()), ("w:right", right.as_str())];
    match first {
        0 => {}
        1.. => attributes.push(("w:firstLine", &indent)),
        _ => attributes.push(("w:hanging", &indent)),
    }
    xml.empty("w:ind", &attributes)
}

/// 以段落上框線表示的分隔線。
fn rule(
    xml: &mut Xml<impl Write>,
    separator: &Separator,
    frame: Frame,
    lead: f32,
) -> io::Result<()> {
    let ruling = separator.ruling;
    xml.start("w:p", &[])?;
    xml.start("w:pPr", &[])?;
    xml.start("w:pBdr", &[])?;
    border(xml, "w:top", ruling.line)?;
    xml.end("w:pBdr")?;
    let line = twip(ruling.line.width.max(TINY))?.to_string();
    let before = twip(separator.space_before + lead)?.max(0).to_string();
    xml.empty(
        "w:spacing",
        &[
            ("w:before", before.as_str()),
            ("w:line", &line),
            ("w:lineRule", "exact"),
        ],
    )?;
    indents(xml, [ruling.x0 - frame.left, frame.right - ruling.x1], 0.)?;
    tiny_mark(xml)?;
    xml.end("w:pPr")?;
    xml.end("w:p")
}

fn border(xml: &mut Xml<impl Write>, name: &str, line: Line) -> io::Result<()> {
    // 單位為八分之一點，範圍 2 至 96。
    let size = scaled(line.width.clamp(0.25, 12.), 8.)?.to_string();
    xml.empty(
        name,
        &[
            ("w:val", "single"),
            ("w:sz", &size),
            ("w:space", "0"),
            ("w:color", &hex(line.color)),
        ],
    )
}

fn cell_borders(xml: &mut Xml<impl Write>, borders: &Borders) -> io::Result<()> {
    xml.start("w:tcBorders", &[])?;
    for (name, line) in [
        ("w:top", borders.top),
        ("w:left", borders.left),
        ("w:bottom", borders.bottom),
        ("w:right", borders.right),
    ] {
        match line {
            Some(line) => border(xml, name, line)?,
            None => val(xml, name, "nil")?,
        }
    }
    xml.end("w:tcBorders")
}

fn shading(xml: &mut Xml<impl Write>, color: [u8; 3]) -> io::Result<()> {
    xml.empty(
        "w:shd",
        &[
            ("w:val", "clear"),
            ("w:color", "auto"),
            ("w:fill", &hex(color)),
        ],
    )
}

/// 相對於基線的高度，單位為半點。
fn position(xml: &mut Xml<impl Write>, raise: f32) -> io::Result<()> {
    let raise = scaled(raise.clamp(-100., 100.), 2.)?.to_string();
    val(xml, "w:position", &raise)
}

fn run_properties(xml: &mut Xml<impl Write>, r: &Run) -> io::Result<()> {
    xml.start("w:rPr", &[])?;
    let (latin, east) = map_font(&r.font);
    fonts(xml, &latin, &east)?;
    if r.bold {
        xml.empty("w:b", &[])?;
        xml.empty("w:bCs", &[])?;
    }
    if r.italic {
        xml.empty("w:i", &[])?;
        xml.empty("w:iCs", &[])?;
    }
    if r.strike {
        xml.empty("w:strike", &[])?;
    }
    if r.color != [0; 3] {
        val(xml, "w:color", &hex(r.color))?;
    }
    if r.raise != 0. {
        position(xml, r.raise)?;
    }
    let size = half_points(r.size, 2, 3276)?;
    val(xml, "w:sz", &size)?;
    val(xml, "w:szCs", &size)?;
    if r.underline {
        val(xml, "w:u", "single")?;
    }
    if let Some(color) = r.shade {
        shading(xml, color)?;
    }
    xml.end("w:rPr")
}

fn sum_width(widths: &[i32]) -> io::Result<i32> {
    widths
        .iter()
        .try_fold(0_i32, |total, &w| total.checked_add(w))
        .ok_or_else(|| invalid("表格寬度超出範圍"))
}
