//! 由合成 PDF 轉成兩種格式，核對內容與結構。

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use crate::convert::{Options, Prepared, WarningCause, prepare};
use crate::output::{write_docx, write_odt};
use crate::testing::{assemble, parts, stream};

/// 英文字型、以 `ToUnicode` 對照中文的字型，以及沒有對照的字型。
const FONTS: &str = "/Font << /F 4 0 R /B 5 0 R /C 6 0 R /U 7 0 R >>";
const CMAP: &str = "/CIDInit /ProcSet findresource begin begincmap 1 begincodespacerange <00> <FF> \
     endcodespacerange 3 beginbfchar <61> <4E2D> <62> <6587> <63> <FFFE> endbfchar endcmap end";

/// 每頁為內容、額外資源與額外項目。`objects` 由編號 10 開始。
fn document(pages: &[(&str, &str, &str)], objects: Vec<Vec<u8>>) -> Vec<u8> {
    let font = |name: &str, extra: &str| {
        format!("<< /Type /Font /Subtype /Type1 /BaseFont /{name} {extra} >>").into_bytes()
    };
    let first = 10 + objects.len();
    let numbers: Vec<String> = (0..pages.len())
        .map(|index| format!("{} 0 R", first + 2 * index))
        .collect();
    let widths = "1000 ".repeat(26);
    let mut bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!(
            "<< /Type /Pages /Count {} /Kids [{}] >>",
            pages.len(),
            numbers.join(" ")
        )
        .into_bytes(),
        b"null".to_vec(),
        font("Helvetica", "/Encoding /WinAnsiEncoding"),
        font("Helvetica-Bold", "/Encoding /WinAnsiEncoding"),
        font(
            "MingLiU",
            &format!("/FirstChar 97 /LastChar 122 /Widths [{widths}] /ToUnicode 8 0 R"),
        ),
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
             /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 97 /LastChar 97 /Widths [1000] \
             /Encoding << /Differences [97 /shape] >> /CharProcs << /shape 9 0 R >> \
             /Resources << >> >>"
            .into(),
        stream("", CMAP.as_bytes()),
        stream("", b"1000 0 0 0 800 800 d1 0 0 800 800 re f"),
    ];
    bodies.extend(objects);
    for (index, (content, resources, extra)) in pages.iter().enumerate() {
        bodies.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] /Contents {} 0 R \
                 /Resources << {FONTS} {resources} >> {extra} >>",
                first + 2 * index + 1
            )
            .into_bytes(),
        );
        bodies.push(stream("", content.as_bytes()));
    }
    assemble(&bodies)
}

struct Output {
    prepared: Prepared,
    docx: BTreeMap<String, Vec<u8>>,
    odt: BTreeMap<String, Vec<u8>>,
}

impl Output {
    fn part<'a>(parts: &'a BTreeMap<String, Vec<u8>>, name: &str) -> &'a str {
        let data = parts.get(name).unwrap_or_else(|| panic!("缺少 {name}"));
        std::str::from_utf8(data).expect("UTF-8")
    }

    fn word(&self) -> &str {
        Self::part(&self.docx, "word/document.xml")
    }

    fn open(&self) -> &str {
        Self::part(&self.odt, "content.xml")
    }

    /// 兩種格式都依序含有這些文字。
    fn in_order(&self, words: &[&str]) {
        for text in [plain(self.word()), plain(self.open())] {
            let mut rest = text.as_str();
            for word in words {
                let at = rest
                    .find(word)
                    .unwrap_or_else(|| panic!("{text} 缺少或錯序：{word}"));
                rest = &rest[at + word.len()..];
            }
        }
    }

    fn pictures(&self) -> [Vec<&[u8]>; 2] {
        [(&self.docx, "word/media/"), (&self.odt, "Pictures/")].map(|(parts, folder)| {
            parts
                .iter()
                .filter(|(name, _)| name.starts_with(folder))
                .map(|(_, data)| data.as_slice())
                .collect()
        })
    }
}

/// 本文的文字，不含標記與空白。
fn plain(xml: &str) -> String {
    let body = xml.find("body>").expect("本文");
    let mut inside = false;
    let text: String = xml[body..]
        .chars()
        .filter(|&ch| {
            inside = inside || ch == '<';
            let keep = !inside && !ch.is_whitespace();
            inside = inside && ch != '>';
            keep
        })
        .collect();
    text[5.min(text.len())..].to_owned()
}

fn convert(pdf: &[u8]) -> Output {
    let cancel = AtomicBool::new(false);
    let prepared = prepare(pdf, &Options::default(), &cancel, |_| {}).expect("版面");
    let docx = write_docx(&prepared, Vec::new(), &cancel).expect("DOCX");
    let odt = write_odt(&prepared, Vec::new(), &cancel).expect("ODT");
    let output = Output {
        docx: parts(&docx),
        odt: parts(&odt),
        prepared,
    };
    for (name, data) in output.docx.iter().chain(&output.odt) {
        if data.starts_with(b"<?xml") {
            well_formed(name, data);
        }
    }
    output
}

fn well_formed(name: &str, data: &[u8]) {
    let mut reader = quick_xml::Reader::from_reader(data);
    let mut depth = 0_usize;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(_)) => depth += 1,
            Ok(quick_xml::events::Event::End(_)) => depth -= 1,
            Ok(quick_xml::events::Event::Eof) => break,
            Ok(_) => {}
            Err(error) => panic!("{name}：{error}"),
        }
    }
    assert_eq!(depth, 0, "{name} 的元素沒有結束");
}

fn text(font: &str, size: u32, x: u32, y: u32, value: &str) -> String {
    format!("BT /{font} {size} Tf {x} {y} Td ({value}) Tj ET\n")
}

#[test]
fn mixed_text_styles_links_and_markup_are_kept() {
    let content = [
        text("B", 24, 40, 540, "Title"),
        text("F", 12, 40, 500, "a <b> & \"c\""),
        text("C", 12, 40, 480, "ab"),
        text("F", 12, 66, 480, "mixed"),
        text("F", 12, 40, 440, "safe"),
        text("F", 12, 40, 400, "unsafe"),
        // U+FFFE 不能寫入 XML。
        text("C", 12, 40, 360, "ac"),
    ]
    .concat();
    let link = |y: u32, target: &str| {
        format!(
            "<< /Type /Annot /Subtype /Link /Rect [38 {y} 90 {}] /A << /S /URI /URI ({target}) >> >>",
            y + 16
        )
    };
    let extra = format!(
        "/Annots [{} {}]",
        link(436, "https://example.com/?a=1&b=<2>"),
        link(396, "javascript:alert\\(1\\)")
    );
    let output = convert(&document(&[(&content, "", &extra)], Vec::new()));
    output.in_order(&["Title", "a&lt;b&gt;&amp;", "中文mixed", "safe", "unsafe"]);
    assert!(output.word().contains("Heading1") && output.word().contains("<w:b/>"));
    assert!(output.open().contains("text:outline-level=\"1\""));
    let relations = Output::part(&output.docx, "word/_rels/document.xml.rels");
    for xml in [relations, output.open()] {
        assert!(xml.contains("https://example.com/?a=1&amp;b="), "{xml}");
        assert!(!xml.contains("javascript"));
    }
}

#[test]
fn pictures_keep_rotation_and_alpha_and_are_stored_once() {
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 \
         /ColorSpace /DeviceRGB /SMask 11 0 R",
        &[255, 0, 0, 0, 0, 255],
    );
    let mask = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 \
         /ColorSpace /DeviceGray",
        &[255, 64],
    );
    let content = "q 100 0 0 50 40 500 cm /I Do Q q 100 0 0 50 40 400 cm /I Do Q \
         q 0 100 -50 0 200 200 cm /I Do Q";
    let pdf = document(
        &[(content, "/XObject << /I 10 0 R >>", "")],
        vec![image, mask],
    );
    let output = convert(&pdf);
    assert_eq!(output.prepared.warnings, []);
    for pictures in output.pictures() {
        assert_eq!(pictures.len(), 2, "相同圖片只存一份");
        let mut sizes = Vec::new();
        for png in pictures {
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!(png[25], 6, "保留透明度");
            sizes.push([png[19], png[23]]);
        }
        sizes.sort_unstable();
        assert_eq!(sizes, [[1, 2], [2, 1]], "旋轉後的方向");
    }
    // 100 × 50 pt。
    assert_eq!(
        output
            .word()
            .matches("cx=\"1270000\" cy=\"635000\"")
            .count()
            % 2,
        0
    );
    assert!(
        output
            .open()
            .contains("svg:width=\"100.00pt\" svg:height=\"50.00pt\"")
    );
}

/// 以座標畫出框線。
fn rules(lines: &[[u32; 4]]) -> String {
    let draw = |[x0, y0, x1, y1]: &[u32; 4]| format!("{x0} {y0} m {x1} {y1} l S\n");
    lines.iter().map(draw).collect::<Vec<_>>().concat()
}

#[test]
fn merged_cells_and_shading_become_a_native_table() {
    let content = [
        "0.8 1 0.8 rg 40 460 300 40 re f 0 g\n".to_owned(),
        rules(&[
            [40, 500, 340, 500],
            [40, 460, 340, 460],
            [140, 420, 340, 420],
            [40, 380, 340, 380],
            [40, 380, 40, 500],
            [140, 380, 140, 460],
            [340, 380, 340, 500],
        ]),
        text("F", 12, 50, 475, "Wide"),
        text("F", 12, 50, 415, "Tall"),
        text("F", 12, 150, 435, "Upper"),
        text("F", 12, 150, 395, "Lower"),
    ]
    .concat();
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    output.in_order(&["Wide", "Tall", "Upper", "Lower"]);
    assert_eq!(output.prepared.warnings, [], "框線與底色不轉成圖片");
    let (word, open) = (output.word(), output.open());
    assert!(word.contains("<w:gridSpan w:val=\"2\"/>"));
    assert!(word.contains("<w:vMerge w:val=\"restart\"/>") && word.contains("CCFFCC"));
    assert!(open.contains("table:number-columns-spanned=\"2\""));
    assert!(open.contains("table:number-rows-spanned=\"2\"") && open.contains("#CCFFCC"));
}

#[test]
fn table_continues_across_pages_with_one_header_row() {
    let page = |top: u32, rows: &[&str]| {
        let mut content = String::new();
        let mut y = top;
        content += &rules(&[[40, y, 340, y]]);
        for row in rows {
            content += &text("F", 12, 50, y - 15, row);
            content += &text("F", 12, 200, y - 15, "value");
            y -= 20;
            content += &rules(&[[40, y, 340, y]]);
        }
        content.push_str(&rules(&[
            [40, y, 40, top],
            [190, y, 190, top],
            [340, y, 340, top],
        ]));
        content
    };
    let first = page(130, &["Name", "one", "two", "three"]);
    let second = page(560, &["Name", "four", "five"]);
    let output = convert(&document(
        &[(&first, "", ""), (&second, "", "")],
        Vec::new(),
    ));
    output.in_order(&["Name", "one", "two", "three", "four", "five"]);
    let (word, open) = (output.word(), output.open());
    assert_eq!(word.matches("<w:tbl>").count(), 1);
    assert_eq!(word.matches("Name").count(), 1);
    assert!(word.contains("<w:tblHeader/>"));
    assert_eq!(open.matches("<table:table ").count(), 1);
    assert!(open.contains("<table:table-header-rows>"));
}

#[test]
fn columns_are_read_from_left_to_right() {
    let mut content = String::new();
    // 逐列交錯繪製。
    for (index, y) in (0..10).map(|row| (row, 500 - row * 14)) {
        for (x, side) in [(40, "left"), (220, "right")] {
            content += &text("F", 12, x, y, &format!("{side} words fill column {index}"));
        }
    }
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    output.in_order(&[
        "leftwordsfillcolumn0",
        "leftwordsfillcolumn9",
        "rightwordsfillcolumn0",
        "rightwordsfillcolumn9",
    ]);
}

#[test]
fn text_beside_a_dividing_line_becomes_two_cells() {
    let mut content = rules(&[[200, 200, 200, 520]]);
    for (index, y) in (0..20).map(|row| (row, 500 - row * 14)) {
        content += &text("F", 10, 40, y, &format!("L{index}"));
        content += &text("F", 10, 220, y - 5, &format!("R{index}"));
    }
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    output.in_order(&["L0", "L19", "R0", "R19"]);
    assert_eq!(output.word().matches("<w:tc>").count(), 2);
}

#[test]
fn running_header_and_page_number_become_fields() {
    let pages: Vec<String> = (1..=3)
        .map(|number| {
            [
                text("F", 9, 40, 580, "Annual report"),
                text("F", 12, 40, 400, &format!("Body {number}.")),
                text("F", 9, 200, 20, &number.to_string()),
            ]
            .concat()
        })
        .collect();
    let pages: Vec<_> = pages.iter().map(|page| (page.as_str(), "", "")).collect();
    let output = convert(&document(&pages, Vec::new()));
    output.in_order(&["Body1.", "Body2.", "Body3."]);
    assert!(!output.word().contains("Annual"));
    let header = Output::part(&output.docx, "word/header1.xml");
    let footer = Output::part(&output.docx, "word/footer1.xml");
    assert!(header.contains("Annual report") && footer.contains("PAGE"));
    let styles = Output::part(&output.odt, "styles.xml");
    assert!(styles.contains("Annual") && styles.contains("<text:page-number"));
}

#[test]
fn unreadable_page_becomes_a_picture_and_is_reported() {
    let shapes = text("U", 12, 40, 500, &"a".repeat(25));
    let output = convert(&document(
        &[
            (&text("F", 12, 40, 500, "Readable"), "", ""),
            (&shapes, "", ""),
        ],
        Vec::new(),
    ));
    output.in_order(&["Readable"]);
    assert_eq!(output.prepared.picture_pages().collect::<Vec<_>>(), [2]);
    for pictures in output.pictures() {
        assert_eq!(pictures.len(), 1);
    }
}

#[test]
fn drawing_keeps_its_labels_editable() {
    let curve = |x: u32| {
        let (a, b, end) = (x + 5, x + 9, x + 15);
        format!("{x} 300 m {a} 400 {b} 350 {end} 300 c S\n")
    };
    let mut content = (0..10)
        .map(|index| curve(50 + index * 15))
        .collect::<Vec<_>>();
    content.push(text("F", 10, 100, 340, "Peak"));
    let content = content.concat();
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    output.in_order(&["Peak"]);
    assert_eq!(
        output.prepared.warnings[0].cause,
        WarningCause::Redrawn { count: 1 }
    );
    assert_eq!(output.pictures().map(|found| found.len()), [1, 1]);
}

#[test]
fn cancelled_writers_fail_and_output_is_reproducible() {
    let pdf = document(&[(&text("F", 12, 40, 500, "Text"), "", "")], Vec::new());
    let output = convert(&pdf);
    let again = convert(&pdf);
    assert_eq!(output.docx, again.docx);
    assert_eq!(output.odt, again.odt);
    let cancel = AtomicBool::new(true);
    assert!(write_docx(&output.prepared, Vec::new(), &cancel).is_err());
    assert!(write_odt(&output.prepared, Vec::new(), &cancel).is_err());
    assert!(prepare(&pdf, &Options::default(), &cancel, |_| {}).is_err());
}
