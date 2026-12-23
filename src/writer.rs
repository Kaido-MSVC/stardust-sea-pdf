//! 將相容版面以可編輯的 `WordprocessingML` 寫出。

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use quick_xml::Writer;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use rawzip::ZipArchiveWriter;

use crate::fonts::{DEFAULT_EAST_ASIA, DEFAULT_LATIN, map_font};
use crate::model::{Align, Block, PageLayout, Paragraph, Rect, Run, Table, VMerge};

const WORD_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const TYPES:&[u8]=br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#;
const ROOT_RELS:&[u8]=br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
const DOC_RELS:&[u8]=br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;

#[derive(Debug)]
struct Capped<W> {
    inner: W,
    left: usize,
}

impl<W: Write> Write for Capped<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.left {
            return Err(io::Error::other("DOCX 超出輸出大小上限"));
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

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(io::ErrorKind::Interrupted, "已取消"))
    } else {
        Ok(())
    }
}

/// 把頁面版面串流至大小有上限的 DOCX 封裝，包含主文件、樣式及關聯。
///
/// # Errors
///
/// 內容超出可表示範圍、已取消，或寫入／封裝失敗。
pub(crate) fn write_docx<W: Write>(
    pages: &[PageLayout],
    body_size: f32,
    out: W,
    cancel: &AtomicBool,
) -> io::Result<W> {
    if pages.is_empty() {
        return Err(invalid("沒有可寫出的頁面"));
    }
    check_cancel(cancel)?;
    let mut remaining = 128 << 20;
    let mut zip = ZipArchiveWriter::new(Capped {
        inner: out,
        left: 128 << 20,
    });
    part(&mut zip, &mut remaining, "[Content_Types].xml", |out| {
        out.write_all(TYPES)
    })?;
    part(&mut zip, &mut remaining, "_rels/.rels", |out| {
        out.write_all(ROOT_RELS)
    })?;
    part(
        &mut zip,
        &mut remaining,
        "word/_rels/document.xml.rels",
        |out| out.write_all(DOC_RELS),
    )?;
    part(&mut zip, &mut remaining, "word/styles.xml", |out| {
        styles(out, body_size)
    })?;
    part(&mut zip, &mut remaining, "word/document.xml", |out| {
        document(out, pages, cancel)
    })?;
    check_cancel(cancel)?;
    let mut output = zip.finish().map_err(io::Error::other)?;
    output.flush()?;
    Ok(output.inner)
}

fn part<W: Write>(
    zip: &mut ZipArchiveWriter<W>,
    remaining: &mut usize,
    name: &str,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let (mut entry, config) = zip
        .new_file(name)
        .compression_method(rawzip::CompressionMethod::DEFLATE)
        .start()
        .map_err(io::Error::other)?;
    let encoder = flate2::write::DeflateEncoder::new(&mut entry, flate2::Compression::default());
    let mut stream = config.wrap(encoder);
    let mut out = Capped {
        inner: &mut stream,
        left: *remaining,
    };
    write(&mut out)?;
    *remaining = out.left;
    let (encoder, descriptor) = stream.finish().map_err(io::Error::other)?;
    encoder.finish()?;
    entry.finish(descriptor).map_err(io::Error::other)?;
    Ok(())
}

struct Xml<W: Write>(Writer<W>);

impl<W: Write> Xml<W> {
    fn start(&mut self, name: &str, attrs: &[(&str, &str)]) -> io::Result<()> {
        let mut element = BytesStart::new(name);
        element.extend_attributes(attrs.iter().copied());
        self.0.write_event(Event::Start(element))
    }
    fn end(&mut self, name: &str) -> io::Result<()> {
        self.0.write_event(Event::End(BytesEnd::new(name)))
    }
    fn empty(&mut self, name: &str, attrs: &[(&str, &str)]) -> io::Result<()> {
        let mut element = BytesStart::new(name);
        element.extend_attributes(attrs.iter().copied());
        self.0.write_event(Event::Empty(element))
    }
    fn val(&mut self, name: &str, value: &str) -> io::Result<()> {
        self.empty(name, &[("w:val", value)])
    }
    fn text(&mut self, text: &str) -> io::Result<()> {
        if !valid_xml(text) {
            return Err(invalid("內容含無效 XML 字元"));
        }
        self.0.write_event(Event::Text(BytesText::new(text)))
    }
}

fn valid_xml(value: &str) -> bool {
    value.chars().all(|ch| matches!(ch,'\t'|'\n'|'\r'|'\u{0020}'..='\u{d7ff}'|'\u{e000}'..='\u{fffd}'|'\u{10000}'..='\u{10ffff}'))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "先驗證 XML 座標位於 i32 範圍再取整"
)]
fn twip(points: f32) -> io::Result<i32> {
    let value = (f64::from(points) * 20.).round();
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value) {
        return Err(invalid("座標超出 twip 範圍"));
    }
    Ok(value as i32)
}

fn half_points(size: f32, min: i32, max: i32) -> io::Result<String> {
    if !size.is_finite() {
        return Err(invalid("字級無效"));
    }
    Ok(format!(
        "{:.0}",
        (f64::from(size) * 2.)
            .round()
            .clamp(f64::from(min), f64::from(max))
    ))
}

fn fonts(xml: &mut Xml<impl Write>, latin: &str, east: &str) -> io::Result<()> {
    if !valid_xml(latin) || !valid_xml(east) {
        return Err(invalid("字型名稱含無效 XML 字元"));
    }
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
    let mut xml = Xml(Writer::new(out));
    xml.start("w:styles", &[("xmlns:w", WORD_NS)])?;
    xml.start("w:docDefaults", &[])?;
    xml.start("w:rPrDefault", &[])?;
    xml.start("w:rPr", &[])?;
    fonts(&mut xml, DEFAULT_LATIN, DEFAULT_EAST_ASIA)?;
    let size = half_points(body_size, 8, 144)?;
    xml.val("w:sz", &size)?;
    xml.val("w:szCs", &size)?;
    xml.end("w:rPr")?;
    xml.end("w:rPrDefault")?;
    xml.start("w:pPrDefault", &[])?;
    xml.start("w:pPr", &[])?;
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
    xml.val("w:name", "Normal")?;
    xml.end("w:style")?;
    for level in 1..=3 {
        xml.start(
            "w:style",
            &[
                ("w:type", "paragraph"),
                ("w:styleId", &format!("Heading{level}")),
            ],
        )?;
        xml.val("w:name", &format!("heading {level}"))?;
        xml.val("w:basedOn", "Normal")?;
        xml.start("w:pPr", &[])?;
        xml.val("w:outlineLvl", &(level - 1).to_string())?;
        xml.end("w:pPr")?;
        xml.end("w:style")?;
    }
    xml.end("w:styles")
}

struct Section {
    width: f32,
    height: f32,
    margins: [f32; 4],
    text_width: f32,
}

impl Section {
    fn new(pages: &[PageLayout]) -> io::Result<Self> {
        let page = pages.first().ok_or_else(|| invalid("DOCX 分節為空"))?;
        for page in pages {
            if twip(page.width)? <= 0 || twip(page.height)? <= 0 {
                return Err(invalid("頁面尺寸必須大於零"));
            }
        }
        let width = page.width;
        let height = page.height;
        let content = pages
            .iter()
            .filter(|p| !p.blocks.is_empty())
            .map(|p| p.content)
            .reduce(|a, b| a.union(&b))
            .unwrap_or_else(|| Rect::new(72., 72., width - 72., height - 72.));
        let margins = [
            content.y0,
            width - content.x1,
            height - content.y1,
            content.x0,
        ]
        .map(|p| p.clamp(18., 144.));
        Ok(Self {
            width,
            height,
            margins,
            text_width: (width - margins[1] - margins[3]).max(72.),
        })
    }

    fn write(&self, xml: &mut Xml<impl Write>) -> io::Result<()> {
        xml.start("w:sectPr", &[])?;
        let width = twip(self.width)?.to_string();
        let height = twip(self.height)?.to_string();
        let mut size = vec![("w:w", width.as_str()), ("w:h", height.as_str())];
        if self.width > self.height {
            size.push(("w:orient", "landscape"));
        }
        xml.empty("w:pgSz", &size)?;
        let [top, right, bottom, left] = self.margins;
        xml.empty(
            "w:pgMar",
            &[
                ("w:top", &twip(top)?.to_string()),
                ("w:right", &twip(right)?.to_string()),
                ("w:bottom", &twip(bottom)?.to_string()),
                ("w:left", &twip(left)?.to_string()),
                ("w:header", &twip(top / 2.)?.to_string()),
                ("w:footer", &twip(bottom / 2.)?.to_string()),
                ("w:gutter", "0"),
            ],
        )?;
        xml.end("w:sectPr")
    }
}

fn document(out: &mut dyn Write, pages: &[PageLayout], cancel: &AtomicBool) -> io::Result<()> {
    let mut xml = Xml(Writer::new(out));
    xml.start("w:document", &[("xmlns:w", WORD_NS)])?;
    xml.start("w:body", &[])?;
    let mut rest = pages;
    while let Some(first) = rest.first() {
        let count = rest
            .iter()
            .take_while(|page| {
                (page.width - first.width).abs() < 2. && (page.height - first.height).abs() < 2.
            })
            .count()
            .max(1);
        let (group, remaining) = rest.split_at(count);
        let section = Section::new(group)?;
        let mut written = false;
        for page in group {
            check_cancel(cancel)?;
            for block in &page.blocks {
                check_cancel(cancel)?;
                match block {
                    Block::Paragraph(p) => {
                        written |= paragraph(&mut xml, p)?;
                    }
                    Block::Table(t) => {
                        table(&mut xml, t, &section, cancel)?;
                        xml.empty("w:p", &[])?;
                        written = true;
                    }
                    Block::Image(_) => return Err(invalid("相容寫出需要尚未支援的點陣圖")),
                }
            }
        }
        if remaining.is_empty() {
            if !written {
                xml.empty("w:p", &[])?;
            }
            section.write(&mut xml)?;
        } else {
            xml.start("w:p", &[])?;
            xml.start("w:pPr", &[])?;
            section.write(&mut xml)?;
            xml.end("w:pPr")?;
            xml.end("w:p")?;
        }
        rest = remaining;
    }
    xml.end("w:body")?;
    xml.end("w:document")
}

fn run(xml: &mut Xml<impl Write>, r: &Run) -> io::Result<()> {
    xml.start("w:r", &[])?;
    if r.tab {
        xml.empty("w:tab", &[])?;
    } else {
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
        if r.color != [0; 3] {
            let [red, green, blue] = r.color;
            xml.val("w:color", &format!("{red:02X}{green:02X}{blue:02X}"))?;
        }
        let size = half_points(r.size, 2, 3276)?;
        xml.val("w:sz", &size)?;
        xml.val("w:szCs", &size)?;
        if r.underline {
            xml.val("w:u", "single")?;
        }
        xml.end("w:rPr")?;
        xml.start("w:t", &[("xml:space", "preserve")])?;
        xml.text(&r.text)?;
        xml.end("w:t")?;
    }
    xml.end("w:r")
}

fn paragraph(xml: &mut Xml<impl Write>, p: &Paragraph) -> io::Result<bool> {
    if p.runs.iter().all(|r| !r.tab && r.text.trim().is_empty()) {
        return Ok(false);
    }
    xml.start("w:p", &[])?;
    xml.start("w:pPr", &[])?;
    if let Some(level) = p.heading {
        if !(1..=3).contains(&level) {
            return Err(invalid("標題層級超出範圍"));
        }
        xml.val("w:pStyle", &format!("Heading{level}"))?;
    }
    xml.empty(
        "w:spacing",
        &[
            ("w:before", &twip(p.space_before)?.max(0).to_string()),
            ("w:after", "0"),
        ],
    )?;
    let left = twip(p.indent_left)?.max(0).to_string();
    let first = twip(p.indent_first)?;
    let indent = first.unsigned_abs().to_string();
    let mut ind = vec![("w:left", left.as_str())];
    if first != 0 {
        ind.push((
            if first > 0 {
                "w:firstLine"
            } else {
                "w:hanging"
            },
            &indent,
        ));
    }
    xml.empty("w:ind", &ind)?;
    xml.val(
        "w:jc",
        match p.align {
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
            Align::Justify => "both",
        },
    )?;
    if let Some(level) = p.heading {
        xml.val("w:outlineLvl", &(level - 1).to_string())?;
    }
    xml.end("w:pPr")?;
    for piece in &p.runs {
        run(xml, piece)?;
    }
    xml.end("w:p")?;
    Ok(true)
}

fn table(
    xml: &mut Xml<impl Write>,
    table: &Table,
    section: &Section,
    cancel: &AtomicBool,
) -> io::Result<()> {
    let total: f32 = table.col_widths.iter().sum();
    let offset = (table.bbox.x0 - section.margins[3]).max(0.);
    let available = (section.text_width - offset).max(section.text_width * 0.5);
    if !total.is_finite() || total <= 0. {
        return Err(invalid("表格欄寬無效"));
    }
    let scale = (available / total).min(1.);
    let indent = if total * scale + offset > section.text_width {
        0.
    } else {
        offset
    };
    let widths = table
        .col_widths
        .iter()
        .map(|w| twip(w * scale).map(|width| width.max(1)))
        .collect::<io::Result<Vec<_>>>()?;
    let total_width = sum_width(&widths)?.to_string();
    xml.start("w:tbl", &[])?;
    xml.start("w:tblPr", &[])?;
    xml.empty("w:tblW", &[("w:w", &total_width), ("w:type", "dxa")])?;
    if indent > 1. {
        xml.empty(
            "w:tblInd",
            &[("w:w", &twip(indent)?.to_string()), ("w:type", "dxa")],
        )?;
    }
    xml.start("w:tblBorders", &[])?;
    for edge in [
        "w:top",
        "w:left",
        "w:bottom",
        "w:right",
        "w:insideH",
        "w:insideV",
    ] {
        xml.empty(
            edge,
            &[("w:val", "single"), ("w:sz", "2"), ("w:color", "000000")],
        )?;
    }
    xml.end("w:tblBorders")?;
    xml.empty("w:tblLayout", &[("w:type", "fixed")])?;
    xml.end("w:tblPr")?;
    xml.start("w:tblGrid", &[])?;
    for width in &widths {
        xml.empty("w:gridCol", &[("w:w", &width.to_string())])?;
    }
    xml.end("w:tblGrid")?;
    for row in &table.rows {
        check_cancel(cancel)?;
        xml.start("w:tr", &[])?;
        xml.start("w:trPr", &[])?;
        xml.empty(
            "w:trHeight",
            &[
                ("w:val", &twip(row.height)?.max(0).to_string()),
                ("w:hRule", "atLeast"),
            ],
        )?;
        xml.end("w:trPr")?;
        let mut col = 0_usize;
        for cell in &row.cells {
            let end = col
                .checked_add(cell.col_span)
                .filter(|&end| end > col && end <= widths.len())
                .ok_or_else(|| invalid("儲存格跨欄超出表格網格"))?;
            let width = sum_width(&widths[col..end])?;
            col = end;
            table_cell(xml, cell, width)?;
        }
        if col != widths.len() {
            return Err(invalid("表格列未覆蓋預期欄位"));
        }
        xml.end("w:tr")?;
    }
    xml.end("w:tbl")
}

fn sum_width(widths: &[i32]) -> io::Result<i32> {
    widths.iter().try_fold(0_i32, |total, &w| {
        total
            .checked_add(w)
            .ok_or_else(|| invalid("表格寬度超出範圍"))
    })
}

fn table_cell(xml: &mut Xml<impl Write>, cell: &crate::model::Cell, width: i32) -> io::Result<()> {
    xml.start("w:tc", &[])?;
    xml.start("w:tcPr", &[])?;
    xml.empty("w:tcW", &[("w:w", &width.to_string()), ("w:type", "dxa")])?;
    if cell.col_span > 1 {
        xml.val("w:gridSpan", &cell.col_span.to_string())?;
    }
    match cell.vmerge {
        VMerge::Restart => xml.val("w:vMerge", "restart")?,
        VMerge::Continue => xml.val("w:vMerge", "continue")?,
        VMerge::None => {}
    }
    if let Some([r, g, b]) = cell.shading {
        xml.empty(
            "w:shd",
            &[
                ("w:val", "clear"),
                ("w:color", "auto"),
                ("w:fill", &format!("{r:02X}{g:02X}{b:02X}")),
            ],
        )?;
    }
    if cell.valign_center {
        xml.val("w:vAlign", "center")?;
    }
    xml.end("w:tcPr")?;
    let mut written = false;
    for p in &cell.paragraphs {
        written |= paragraph(xml, p)?;
    }
    if !written {
        xml.empty("w:p", &[])?;
    }
    xml.end("w:tc")
}

#[cfg(test)]
mod package_tests {
    use super::*;

    #[test]
    fn deflate_limits_plaintext_across_parts() {
        let mut zip = ZipArchiveWriter::new(Vec::new());
        let mut left = 5;
        part(&mut zip, &mut left, "a", |w| w.write_all(b"aaaa")).expect("首部件");
        assert_eq!(left, 1);
        assert!(part(&mut zip, &mut left, "b", |w| w.write_all(b"bb")).is_err());
    }

    #[test]
    fn deflate_propagates_output_limit() {
        let mut zip = ZipArchiveWriter::new(Capped {
            inner: Vec::new(),
            left: 32,
        });
        let mut left = 1024;
        assert!(part(&mut zip, &mut left, "a", |w| w.write_all(b"abc")).is_err());
    }
}
