//! 由合成 PDF 轉成各種格式，核對內容與結構。

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use crate::convert::{Options, Prepared, WarningCause, prepare};
use crate::output::{write_docx, write_markdown, write_odt};
use crate::testing::{assemble, parts, pixels, stream};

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
    markdown: String,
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
    let markdown = write_markdown(&prepared, Vec::new(), "a", &cancel).expect("Markdown");
    let output = Output {
        markdown: String::from_utf8(markdown).expect("UTF-8"),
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
    let markdown = &output.markdown;
    assert!(
        markdown.starts_with("# Title\n\na \\<b> & \"c\""),
        "{markdown}"
    );
    assert!(markdown.contains("[safe](https://example.com/?a=1&b=%3C2%3E)"));
    assert!(!markdown.contains("javascript"));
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

/// 色彩空間、位元數、高度、資料、遮罩、解碼後的 RGB、PNG 的位元數與色彩類型。
type Picture = (
    &'static str,
    u8,
    usize,
    Vec<u8>,
    Option<u8>,
    Vec<u8>,
    [u8; 2],
);

/// 轉換寬 10 像素的圖片，核對像素與 PNG 的格式。
fn check_picture((space, bits, height, data, alpha, expected, format): Picture) {
    let mask = alpha.map_or("", |_| "/SMask 11 0 R");
    let size = format!("/Type /XObject /Subtype /Image /Width 10 /Height {height}");
    let image = stream(
        &format!("{size} /BitsPerComponent {bits} /ColorSpace {space} {mask}"),
        &data,
    );
    let mask = stream(
        &format!("{size} /BitsPerComponent 8 /ColorSpace /DeviceGray"),
        &vec![alpha.unwrap_or(0); 10 * height],
    );
    // 第二次使用左右相反，必須重新排列像素。
    let content = "q 100 0 0 60 40 500 cm /I Do Q q -100 0 0 60 340 400 cm /I Do Q";
    let resources = "/XObject << /I 10 0 R >>";
    let output = convert(&document(&[(content, resources, "")], vec![image, mask]));
    let expected: Vec<[u8; 4]> = expected
        .chunks_exact(3)
        .map(|rgb| [rgb[0], rgb[1], rgb[2], alpha.unwrap_or(255)])
        .collect();
    let mirrored: Vec<[u8; 4]> = expected
        .chunks(10)
        .flat_map(|row| row.iter().rev().copied())
        .collect();
    for pictures in output.pictures() {
        assert_eq!(pictures.len(), 2);
        let found: Vec<_> = pictures.iter().map(|png| pixels(png).1).collect();
        assert!(
            found.contains(&expected) && found.contains(&mirrored),
            "{format:?}"
        );
        for png in pictures {
            assert_eq!([png[24], png[25]], format, "{space} {bits}");
        }
    }
}

/// 圖片以最小的無損格式寫出，像素不變。
#[test]
fn pictures_use_the_smallest_exact_format() {
    // 每列 10 像素，不是整數個位元組。
    let gray = |value: fn(usize) -> usize| -> Vec<u8> {
        (0..30)
            .map(|at| u8::try_from(value(at) % 256).expect("位元組"))
            .collect()
    };
    let tinted = |count: usize, total: usize| -> Vec<u8> {
        let color = |at: usize| [at % count % 251, at % count / 251 + 7, 90];
        let all = (0..total).flat_map(color);
        all.map(|value| u8::try_from(value).expect("位元組"))
            .collect()
    };
    let spread = |data: &[u8]| -> Vec<u8> { data.iter().flat_map(|&v| [v, v, v]).collect() };
    let shades = gray(|at| at * 8);
    let binary = gray(|at| at / 3 % 2 * 255);
    let bits: Vec<u8> = binary
        .chunks(10)
        .flat_map(|row| row.chunks(8))
        .map(|group| {
            let bits = group.iter().zip((0..8).rev());
            bits.fold(0, |byte, (value, bit)| byte | (value & 1) << bit)
        })
        .collect();
    let gray = "/DeviceGray";
    let twice = [&binary, &shades].map(|data| spread(data));
    check_picture((gray, 1, 3, bits, None, twice[0].clone(), [1, 0]));
    for (alpha, format) in [(None, [1, 0]), (Some(128), [8, 6])] {
        check_picture((gray, 8, 3, binary.clone(), alpha, twice[0].clone(), format));
    }
    check_picture((gray, 8, 3, shades, None, twice[1].clone(), [8, 0]));
    let colors = [
        (2, 3, None, [1, 3]),
        (4, 3, None, [2, 3]),
        (5, 3, Some(255), [4, 3]),
        (17, 3, None, [8, 3]),
        (256, 30, None, [8, 3]),
        (257, 30, None, [8, 2]),
    ];
    let colors = colors
        .map(|(count, height, alpha, format)| (height, tinted(count, height * 10), alpha, format));
    for (height, data, alpha, format) in colors {
        check_picture(("/DeviceRGB", 8, height, data.clone(), alpha, data, format));
    }
    let [_, shades] = twice;
    check_picture(("/DeviceRGB", 8, 3, shades.clone(), None, shades, [8, 0]));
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

/// 側欄寫成一個文字框，段落完整，不夾在正文之間。
#[test]
fn sidebar_is_written_as_one_editable_box() {
    let body = [
        "the quick brown fox jumps over the lazy dog and then",
        "keeps running through the quiet field until the long",
        "evening light fades behind the hills and every other",
        "animal has already gone back home to sleep while the",
        "river continues to carry small leaves toward the big",
        "lake where the old boats rest.",
    ];
    let notes = [
        "Notes explain the",
        "background of the",
        "study in short",
        "words.",
    ];
    let mut content = "0.8 0.9 1 rg 290 0 110 600 re f 0 g\n".to_owned();
    for (y, line) in (0..).map(|index| 500 - 14 * index).zip(body) {
        content.push_str(&text("F", 10, 30, y, line));
    }
    for (y, line) in (0..).map(|index| 497 - 11 * index).zip(notes) {
        content.push_str(&text("F", 8, 300, y, line));
    }
    // 側欄第一行是連結。
    let link = "/Annots [<< /Type /Annot /Subtype /Link /Rect [298 494 390 506] \
                /A << /S /URI /URI (https://example.com/) >> >>]";
    let output = convert(&document(&[(&content, "", link)], Vec::new()));
    let (word, open) = (output.word(), output.open());
    for text in [plain(word), plain(open)] {
        assert!(text.contains(&body.concat().replace(' ', "")), "{text}");
        assert!(text.contains(&notes.concat().replace(' ', "")), "{text}");
    }
    assert_eq!(word.matches("<w:txbxContent>").count(), 1);
    assert_eq!(open.matches("<draw:text-box>").count(), 1);
    let framed = |xml: &str, open: &str, close: &str| {
        let start = xml.find(open).expect("文字框");
        let end = xml.find(close).expect("文字框結尾");
        xml[start..end].to_owned()
    };
    let inside = framed(word, "<w:txbxContent>", "</w:txbxContent>");
    assert_eq!(inside.matches("<w:p>").count(), 1, "{inside}");
    let inside = framed(open, "<draw:text-box>", "</draw:text-box>");
    assert_eq!(inside.matches("<text:p ").count(), 1, "{inside}");
    // LibreOffice 在圖形文字內只讀取連結直屬的文字。
    assert!(inside.contains("\">Notes explain the"), "{inside}");
    assert!(inside.contains("</text:a></text:span>"), "{inside}");
    // Markdown 的側欄自成一段，底圖與正文都完整。
    let body = body.join(" ");
    let expected = format!(
        "![image-001](a/image-001.png)\n\n[Notes explain the](https://example.com/) \
         background of the study in short words.\n\n{body}\n"
    );
    assert_eq!(output.markdown, expected);
    // 底圖不受影響。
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
    assert!(write_markdown(&output.prepared, Vec::new(), "", &cancel).is_err());
    assert!(prepare(&pdf, &Options::default(), &cancel, |_| {}).is_err());
}

/// 標記與內容以很寬的間距分開時仍是清單。
#[test]
fn markers_followed_by_a_tab_become_native_lists() {
    let mut content = String::new();
    let mut y = 560;
    let mut line = |marker: &str, body: &str| {
        y -= 20;
        content.push_str(&text("F", 10, 40, y, marker));
        content.push_str(&text("F", 10, 76, y, body));
    };
    line("1.", "first item");
    line("2.", "second item");
    line("3.", "third item");
    line("\\225", "round");
    line("\\225", "square");
    // 數值與單獨的編號不是清單。
    line("1.5", "ratio");
    line("2.5", "other");
    content.push_str(&text("F", 10, 40, 380, "4."));
    content.push_str(&text("F", 10, 40, 350, "5."));
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    output.in_order(&[
        "firstitem",
        "seconditem",
        "thirditem",
        "round",
        "square",
        "1.5",
        "ratio",
        "2.5",
        "4.",
        "5.",
    ]);
    let (word, open) = (output.word(), output.open());
    assert_eq!(word.matches("<w:numPr>").count(), 5, "{word}");
    assert_eq!(open.matches("<text:list-item").count(), 5, "{open}");
    for text in [plain(word), plain(open)] {
        assert!(
            text.starts_with("firstitemseconditem"),
            "標記不重複：{text}"
        );
    }
    let lead = word.split("first item").next().expect("第一項");
    assert!(!lead.contains("<w:tab/>"), "標記後的定位點由清單取代");
}

/// 定位後換行的內容仍屬於同一項。
#[test]
fn wrapped_text_stays_in_its_list_item() {
    let long = "words that fill the whole line of this item until the edge";
    let content = [
        text("F", 10, 40, 560, "1."),
        text("F", 10, 76, 560, long),
        text("F", 10, 76, 546, "wrapped"),
        text("F", 10, 40, 532, "2."),
        text("F", 10, 76, 532, long),
    ]
    .concat();
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    assert_eq!(output.word().matches("<w:numPr>").count(), 2);
    assert_eq!(output.word().matches("<w:p>").count(), 2);
}

/// 標題層級，依 DOCX 與 ODT 的順序核對。
fn levels(rows: &[(&str, u32, &str)]) -> Vec<usize> {
    let mut content = String::new();
    let mut y = 580;
    for (font, size, value) in rows {
        y -= 30;
        content.push_str(&text(font, *size, 40, y, value));
    }
    for _ in 0..8 {
        y -= 13;
        content.push_str(&text(
            "F",
            11,
            40,
            y,
            "body text body text body text body text body text",
        ));
    }
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    let read = |xml: &str, mark: &str| -> Vec<usize> {
        let found = xml.split(mark).skip(1);
        found.map(|rest| rest[..1].parse().expect("層級")).collect()
    };
    let word = read(output.word(), "<w:pStyle w:val=\"Heading");
    assert_eq!(word, read(output.open(), "text:outline-level=\""));
    word
}

#[test]
fn heading_levels_follow_the_sizes_in_the_document() {
    assert_eq!(
        levels(&[
            ("B", 14, "Chapter"),
            ("B", 13, "Section"),
            ("B", 14, "Next")
        ]),
        [1, 2, 1]
    );
    assert_eq!(
        levels(&[
            ("B", 30, "Title"),
            ("B", 29, "Similar"),
            ("B", 20, "Chapter"),
            ("B", 16, "Section"),
            ("B", 13, "Detail"),
        ]),
        [1, 1, 2, 3, 3]
    );
    // 一般粗細的稍大文字與粗體的內文都不是標題。
    assert_eq!(levels(&[("F", 13, "Larger"), ("B", 11, "Bold")]), []);
}

/// 頁底與其上的表格。`paint` 畫在最前面，內容都在 `clip` 之內。
fn sheet(clip: &str, paint: &str) -> Output {
    let content = [
        clip.to_owned(),
        paint.to_owned(),
        " 0 g 0 G\n".to_owned(),
        text("F", 10, 40, 560, "Above"),
        rules(&[
            [40, 500, 340, 500],
            [40, 460, 340, 460],
            [40, 420, 340, 420],
            [40, 420, 40, 500],
            [190, 420, 190, 500],
            [340, 420, 340, 500],
        ]),
        text("F", 10, 50, 475, "Cell"),
    ]
    .concat();
    convert(&document(&[(&content, "", "")], Vec::new()))
}

/// 多出一筆回到起點的線，仍是矩形裁切。
const CLOSED: &str = "5 5 m 395 5 l 395 595 l 5 595 l 5 5 l h W* n\n";

#[test]
fn a_white_page_base_is_not_a_picture() {
    let base = "1 g 0 0 400 600 re f";
    // 圓角的裁切不能以矩形表達。
    let rounded = "20 5 m 395 5 l 395 595 l 5 595 l 5 20 l 5 10 10 5 20 5 c h W n\n";
    for (clip, paint) in [("", base), (CLOSED, base)] {
        let output = sheet(clip, paint);
        assert_eq!(output.pictures().map(|list| list.len()), [0, 0], "{clip}");
        assert_eq!(output.prepared.warnings, []);
        output.in_order(&["Above", "Cell"]);
        assert_eq!(output.word().matches("<w:tbl>").count(), 1);
        assert_eq!(output.open().matches("<table:table ").count(), 1);
    }
    let content = format!("q {rounded} {base} Q {}", text("F", 10, 40, 500, "Only"));
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    assert_eq!(output.pictures().map(|list| list.len()), [0, 0]);
}

#[test]
fn colored_bases_and_white_covers_are_kept() {
    for clip in ["", CLOSED] {
        let output = sheet(clip, "0.9 1 0.9 rg 0 0 400 600 re f");
        assert_eq!(output.pictures().map(|list| list.len()), [1, 1], "{clip}");
    }
    // 白色方塊蓋住紅色的一半，圖片仍須畫出方塊。
    let shapes = "1 0 0 rg 100 200 m 300 200 l 200 380 l f 1 g 100 200 200 60 re f";
    let output = sheet("", shapes);
    let [word, open] = output.pictures();
    assert_eq!([word.len(), open.len()], [1, 1]);
    let (_, pixels) = crate::testing::pixels(word[0]);
    assert!(pixels.contains(&[255; 4]), "白色方塊仍在圖片內");
    // 白底不在最下層時也保留。
    let output = sheet("", &format!("{shapes} 1 g 0 0 400 600 re f"));
    assert_eq!(output.pictures().map(|list| list.len()), [1, 1]);
}

/// 縮放會混入透明像素的顏色，因此不能是黑色。
#[test]
fn transparent_pixels_take_the_color_beside_them() {
    let image = |colors: &str, data: &[u8]| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 4 /Height 1 /BitsPerComponent 8 {colors}"
            ),
            data,
        )
    };
    let red = [255, 0, 0];
    let objects = vec![
        image(
            "/ColorSpace /DeviceRGB /SMask 11 0 R",
            &[red, [0; 3], [0; 3], [0; 3]].concat(),
        ),
        image("/ColorSpace /DeviceGray", &[255, 0, 0, 0]),
    ];
    let content = "q 100 0 0 50 40 500 cm /I Do Q 1 0 0 rg 100 200 m 300 200 l 200 380 l f";
    let output = convert(&document(
        &[(content, "/XObject << /I 10 0 R >>", "")],
        objects,
    ));
    for pictures in output.pictures() {
        assert_eq!(pictures.len(), 2);
        for picture in pictures {
            let (width, pixels) = crate::testing::pixels(picture);
            assert!(pixels.iter().any(|pixel| pixel[3] == 0));
            for (index, pixel) in pixels.iter().enumerate() {
                assert!(pixel[0] > 200, "{width} {index} {pixel:?}");
                let beside = index % width > 0 && pixels[index - 1] == [255, 0, 0, 255];
                if pixel[3] == 0 && beside {
                    assert_eq!(pixel, &[255, 0, 0, 0]);
                }
            }
        }
    }
}

const LINE: &str = "words that fill the whole line of this paragraph to the edge";

/// 由 `top` 起每 14 pt 一行的內文，回傳內容與下一行的高度。
fn body(font: &str, x: u32, top: u32, lines: &[&str]) -> String {
    let rows = lines.iter().zip((0..).map(|row| top - 14 * row));
    rows.map(|(line, y)| text(font, 10, x, y, line)).collect()
}

/// 各頁的段落文字。接續上一頁的部分屬於前面的頁。
fn flowing(pages: &[String]) -> Vec<Vec<String>> {
    let pages: Vec<_> = pages.iter().map(|page| (page.as_str(), "", "")).collect();
    let output = convert(&document(&pages, Vec::new()));
    let layout = &output.prepared.pages;
    let breaks = layout.iter().skip(1).filter(|page| !page.continues).count();
    assert_eq!(
        output.word().matches("<w:pageBreakBefore/>").count(),
        breaks
    );
    assert_eq!(
        output
            .open()
            .matches("fo:break-before=\"page\"")
            .count()
            .min(1),
        breaks.min(1)
    );
    let words = |page: &crate::model::PageLayout| {
        let blocks = page.blocks.iter();
        blocks
            .filter_map(|block| match block {
                crate::model::Block::Paragraph(paragraph) => Some(paragraph.text()),
                _ => None,
            })
            .collect()
    };
    layout.iter().map(words).collect()
}

#[test]
fn unrelated_pages_are_not_joined() {
    // 每頁只有一短行，位於頁面上方、下方，或上一頁在下方而下一頁在上方。
    for heights in [[540, 540, 540], [70, 70, 70], [70, 540, 70]] {
        let pages = heights.map(|y| text("F", 10, 40, y, "short line"));
        assert_eq!(
            flowing(&pages),
            [["short line"], ["short line"], ["short line"]],
            "{heights:?}"
        );
    }
    let full = [LINE; 34];
    // 最後一行很短，沒有句號。
    let mut short = full;
    short[33] = "short end";
    let pages = flowing(&[body("F", 40, 540, &short), body("F", 40, 540, &full)]);
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1]);
    // 上一頁在頁面中間結束，或下一頁由中間開始。
    for (lines, top) in [(12, 540), (34, 300)] {
        let first = body("F", 40, 540, &full[..lines]);
        let pages = flowing(&[first, body("F", 40, top, &full[..12])]);
        assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1]);
    }
}

#[test]
fn text_filling_the_page_continues_on_the_next() {
    let chinese = "ab".repeat(16);
    for (font, line) in [("F", LINE), ("C", chinese.as_str())] {
        let full = [line; 34];
        // 中間一頁全部屬於同一段。
        let pages = flowing(&[
            body(font, 40, 540, &full),
            body(font, 40, 540, &full),
            body(font, 40, 540, &[line, "ab"]),
        ]);
        assert_eq!(
            pages.iter().map(Vec::len).collect::<Vec<_>>(),
            [1, 0, 0],
            "{font}"
        );
    }
    // 不齊右的英文，最後一行放不下下一頁的第一個詞。
    let mut ragged = [LINE; 34];
    ragged[33] = "words that fill the whole line of this paragraph to";
    let next = ["extraordinarily long words follow here", "and"];
    let pages = flowing(&[body("F", 40, 540, &ragged), body("F", 40, 540, &next)]);
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [1, 0]);
}

#[test]
fn headers_and_footers_do_not_stop_the_continuation() {
    let pages: Vec<String> = (1..=3)
        .map(|number| {
            let lines = if number == 3 { 4 } else { 32 };
            [
                text("F", 9, 40, 575, "Annual report"),
                body("F", 40, 530, &[LINE; 32][..lines]),
                text("F", 9, 190, 25, &format!("Page {number} of 3")),
            ]
            .concat()
        })
        .collect();
    let pages = flowing(&pages);
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [1, 0, 0]);
}

#[test]
fn columns_continue_on_the_next_page() {
    let line = "words filling a narrow column";
    let page = |lines: usize| {
        let rows = &[line; 34][..lines];
        [body("F", 40, 540, rows), body("F", 220, 540, rows)].concat()
    };
    let pages = flowing(&[page(34), page(34)]);
    // 第二頁的左欄接到第一頁的右欄之後。
    let counts: Vec<_> = pages.iter().map(Vec::len).collect();
    assert_eq!(counts, [2, 1]);
    // 右欄在中間結束時不接。
    let pages = flowing(&[page(12), page(34)]);
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2]);
}

/// 清單標記有自己的字型，字級與項目的文字相同。
#[test]
fn list_markers_have_a_font_and_the_size_of_the_text() {
    let content = [
        text("F", 11, 40, 540, "\\225 round"),
        text("F", 11, 40, 525, "\\225 square"),
        text("F", 9, 40, 500, "1. first"),
        text("F", 9, 40, 488, "2. second"),
        body("F", 40, 460, &[LINE; 6]),
    ]
    .concat();
    let output = convert(&document(&[(&content, "", "")], Vec::new()));
    let numbering = Output::part(&output.docx, "word/numbering.xml");
    let levels: Vec<_> = numbering.split("<w:lvl ").skip(1).collect();
    assert_eq!(levels.len(), 2);
    for (level, size) in levels.iter().zip([22, 18]) {
        let level = level.split("</w:lvl>").next().expect("層級");
        assert!(
            level.contains(&format!("<w:sz w:val=\"{size}\"/>")),
            "{level}"
        );
        assert!(level.contains("w:hAnsi=\"Arial\""), "{level}");
        assert!(level.find("<w:rPr>") > level.find("<w:lvlJc"));
    }
    let styles: Vec<_> = output.open().split("<text:list-style ").skip(1).collect();
    assert_eq!(styles.len(), 2);
    for (style, size) in styles.iter().zip(["11.00pt", "9.00pt"]) {
        let style = style.split("</text:list-style>").next().expect("清單");
        assert!(
            style.contains(&format!("fo:font-size=\"{size}\"")),
            "{style}"
        );
        assert!(style.contains("fo:font-family=\"Arial\""), "{style}");
    }
}
