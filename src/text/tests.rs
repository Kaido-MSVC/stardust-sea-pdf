use std::sync::atomic::AtomicBool;

use stardust_sea_pdf_engine::Mapping;

use super::{Char, Invisible, Options, PageText, Query, Span};
use crate::reader::Reader;
use crate::testing::{assemble, stream};
use crate::{Error, convert, output};

/// 每個字寬為半個字級，字身由基線下 0.2 至上 0.8。沒有嵌入，也不是標準字型。
const LATIN: &str = "/F << /Type /Font /Subtype /TrueType /BaseFont /Missing /FirstChar 32 \
    /LastChar 126 /Widths 6 0 R /Encoding /WinAnsiEncoding /FontDescriptor << /Type \
    /FontDescriptor /FontName /Missing /Flags 32 /Ascent 800 /Descent -200 >> >>";

/// `W` 以十六進位的 Unicode 為字碼，`V` 相同但為直排，`B` 為 Big5，`U` 沒有對照。
const WIDE: &str = "/W << /Type /Font /Subtype /Type0 /BaseFont /Wide /Encoding /Identity-H \
    /ToUnicode 5 0 R /DescendantFonts [7 0 R] >> \
    /V << /Type /Font /Subtype /Type0 /BaseFont /Wide /Encoding /Identity-V \
    /ToUnicode 5 0 R /DescendantFonts [7 0 R] >> \
    /B << /Type /Font /Subtype /Type0 /BaseFont /Wide /Encoding /ETen-B5-H \
    /DescendantFonts [8 0 R] >> \
    /U << /Type /Font /Subtype /Type0 /BaseFont /Wide /Encoding /Identity-H \
    /DescendantFonts [7 0 R] >>";

fn pdf(page: &str, content: &str) -> Vec<u8> {
    let cmap = "/CIDInit /ProcSet findresource begin begincmap\n\
        1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
        1 beginbfrange <0000> <DFFF> <0000> endbfrange\n\
        7 beginbfchar <FB01> <FB01> <F001> <00660069> <F002> <D842DFB7> <F003> <00650301> <F004> <FFFD>\n\
        <F005> <0000> <F006> <0009> endbfchar\n\
        endcmap end";
    let wide = |ordering: &str| {
        format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Wide /CIDSystemInfo << /Registry \
             (Adobe) /Ordering ({ordering}) /Supplement 0 >> /FontDescriptor << /Type \
             /FontDescriptor /FontName /Wide /Flags 4 /Ascent 800 /Descent -200 >> >>"
        )
        .into_bytes()
    };
    assemble(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R {page} /Contents 4 0 R \
             /Resources << /Font << {LATIN} {WIDE} >> /XObject << /I 9 0 R >> >> >>"
        )
        .into_bytes(),
        stream("", content.as_bytes()),
        stream("", cmap.as_bytes()),
        format!("[{}]", "500 ".repeat(95)).into_bytes(),
        wide("Identity"),
        wide("CNS1"),
        // 資料無法解碼。
        stream(
            "/Type /XObject /Subtype /Image /Width 9 /Height 9 /BitsPerComponent 8 \
             /ColorSpace /DeviceRGB /Filter /DCTDecode",
            b"broken",
        ),
    ])
}

fn page_text(pdf: &[u8], options: &Options) -> PageText {
    let cancel = AtomicBool::new(false);
    let mut reader = Reader::open(pdf, None, &cancel).expect("PDF");
    reader.page_text(1, options).expect("文字")
}

/// 600 × 800 的頁面。
fn read(content: &str) -> PageText {
    page_text(
        &pdf("/MediaBox [0 0 600 800]", content),
        &Options::default(),
    )
}

/// 每一行各自放在 `y` 的內容。
fn lines(rows: &[(i32, i32, &str)]) -> String {
    let rows = rows.iter().map(|(x, y, text)| {
        // 中文以 `W` 字型寫出。
        if text.is_ascii() {
            format!("BT /F 10 Tf {x} {y} Td ({text}) Tj ET\n")
        } else {
            let units: Vec<_> = text.encode_utf16().collect();
            let code = units
                .iter()
                .fold(String::new(), |code, unit| format!("{code}{unit:04X}"));
            format!("BT /W 10 Tf {x} {y} Td <{code}> Tj ET\n")
        }
    });
    rows.collect()
}

fn rounded(points: [[f64; 2]; 4]) -> [[f64; 2]; 4] {
    points.map(|point| point.map(|value| (value * 100.).round() / 100. + 0.))
}

fn found(page: &PageText, query: &Query) -> Vec<String> {
    page.find(query).map(|span| span.text).collect()
}

fn query(text: &str) -> Query {
    Query::new(text).expect("查詢")
}

fn bounds(span: &Span) -> Vec<[f64; 4]> {
    let quads = span.quads.iter();
    quads
        .map(|quad| quad.bounds().map(|value| (value * 100.).round() / 100.))
        .collect()
}

#[test]
fn corners_follow_page_rotation_crop_and_user_unit() {
    let content = "BT /F 10 Tf 20 30 Td (A) Tj ET";
    let cases = [
        (
            0,
            [200., 100.],
            [[20., 62.], [25., 62.], [25., 72.], [20., 72.]],
            [1., 0.],
        ),
        (
            90,
            [100., 200.],
            [[38., 20.], [38., 25.], [28., 25.], [28., 20.]],
            [0., 1.],
        ),
        (
            180,
            [200., 100.],
            [[180., 38.], [175., 38.], [175., 28.], [180., 28.]],
            [-1., 0.],
        ),
        (
            270,
            [100., 200.],
            [[62., 180.], [62., 175.], [72., 175.], [72., 180.]],
            [0., -1.],
        ),
    ];
    for (rotation, size, corners, direction) in cases {
        let page = format!("/MediaBox [0 0 200 100] /Rotate {rotation}");
        let page = page_text(&pdf(&page, content), &Options::default());
        assert_eq!(page.size(), size);
        let [char] = page.chars() else {
            panic!("{:?}", page.chars());
        };
        assert_eq!(rounded(char.quad.0), corners, "旋轉 {rotation}");
        assert_eq!(char.direction, direction, "旋轉 {rotation}");
        assert_eq!((char.ch, char.visible), ('A', true));
    }

    let page = "/MediaBox [0 0 200 100] /CropBox [10 20 110 70] /UserUnit 2";
    let page = page_text(&pdf(page, content), &Options::default());
    assert_eq!(page.size(), [200., 100.]);
    let char = page.chars()[0];
    let expected = [[20., 64.], [30., 64.], [30., 84.], [20., 84.]];
    assert_eq!(rounded(char.quad.0), expected);
    assert_eq!(rounded([char.origin; 4])[0], [20., 80.]);
    assert_eq!(char.size, 20.);
    assert_eq!(page.to_pixels([20., 80.], [400, 300]), [40., 240.]);
}

#[test]
fn rotated_and_slanted_text_keeps_its_shape() {
    // 逆時針 30 度。
    let (sin, cos) = 30_f64.to_radians().sin_cos();
    let page = read(&format!(
        "BT /F 10 Tf {cos} {sin} {} {cos} 100 100 Tm (AB) Tj ET",
        -sin
    ));
    assert_eq!(page.text(), "AB");
    let first = page.chars()[0];
    assert!((first.direction[0] - cos).abs() < 1e-6 && (first.direction[1] + sin).abs() < 1e-6);
    let place =
        |along: f64, up: f64| [100. + along * cos - up * sin, 700. - along * sin - up * cos];
    let expected = [place(0., 8.), place(5., 8.), place(5., -2.), place(0., -2.)];
    assert_eq!(rounded(first.quad.0), rounded(expected));
    let whole = page.quads(0..2);
    let expected = [
        place(0., 8.),
        place(10., 8.),
        place(10., -2.),
        place(0., -2.),
    ];
    assert_eq!(whole.len(), 1);
    assert_eq!(rounded(whole[0].0), rounded(expected));

    // 傾斜的字維持平行四邊形。
    let page = read("BT /F 10 Tf 1 0 0.5 1 100 100 Tm (AB) Tj ET");
    let expected = [[104., 692.], [114., 692.], [109., 702.], [99., 702.]];
    assert_eq!(rounded(page.quads(0..2)[0].0), expected);
}

#[test]
fn vertical_text_reads_down_and_selects_in_order() {
    // 兩行直排，右邊的先讀。
    let page = read(
        "BT /V 10 Tf 300 700 Td <4E2D65875B57> Tj ET BT /V 10 Tf 280 700 Td <4E0B4E00884C> Tj ET",
    );
    assert_eq!(page.text(), "中文字\n下一行");
    let first = page.chars()[0];
    assert_eq!(first.direction, [0., 1.]);
    // 起點在上方，字身以基線為中心。先右後左。
    let [a, b, c, d] = rounded(first.quad.0);
    assert_eq!([a[0], b[0], c[0], d[0]], [305., 305., 295., 295.]);
    assert_eq!([b[1] - a[1], c[1] - d[1]], [10., 10.]);
    let top = a[1];

    let nearest = page.nearest([301., top + 12.]).expect("字元");
    assert_eq!((nearest.index, nearest.caret), (1, 1));
    assert_eq!(nearest.distance, 0.);
    assert_eq!(page.nearest([301., top + 18.]).expect("字元").caret, 2);

    let span = page
        .select([301., top + 12.], [281., top + 18.])
        .expect("範圍");
    assert_eq!(span.text, "文字\n下一");
    assert_eq!(
        bounds(&span),
        [
            [295., top + 10., 305., top + 30.],
            [275., top, 285., top + 20.]
        ]
    );
    let across = query("字下");
    assert_eq!(found(&page, &across), ["字\n下"]);
}

#[test]
fn codes_with_several_characters_share_the_width() {
    let page = read("BT /W 10 Tf 100 100 Td <0041F001F002F0030042> Tj ET");
    assert_eq!(page.text(), "Afi𠮷e\u{301}B");
    let left = |index: usize| page.chars()[index].quad.bounds();
    assert_eq!([left(1)[0], left(1)[2]], [110., 115.]);
    assert_eq!([left(2)[0], left(2)[2]], [115., 120.]);
    // 兩個 UTF-16 單位是同一個字元。
    assert_eq!([left(3)[0], left(3)[2]], [120., 130.]);
    // 附加符號與基底同位置，游標不落在兩者之間。
    assert_eq!(left(4), left(5));
    assert_eq!(page.nearest([139., 700.]).expect("字元").caret, 6);
    assert_eq!(page.chars()[1].source, Mapping::ToUnicode);
}

#[test]
fn replacement_text_spreads_over_the_original_glyphs() {
    let page = read(
        "BT /F 10 Tf 100 700 Td /Span << /ActualText (wxyz) >> BDC (ab) Tj 0 -20 Td (cd) Tj EMC \
         (e) Tj ET",
    );
    assert_eq!(page.text(), "wx\nyze");
    let place = |index: usize| {
        let [left, top, ..] = page.chars()[index].quad.bounds();
        [left, top]
    };
    assert_eq!(place(1), [105., 92.]);
    assert_eq!(place(3), [100., 112.]);
    assert_eq!(page.chars()[0].source, Mapping::ActualText);
    assert_eq!(page.chars()[5].source, Mapping::Encoding);
}

#[test]
fn spaces_and_breaks_are_added_and_marked() {
    let page = read(&lines(&[
        (100, 700, "one"),
        (120, 700, "two "),
        (140, 700, "three"),
        (100, 680, "four"),
    ]));
    assert_eq!(page.text(), "one two three\nfour");
    let added: Vec<usize> = page
        .chars()
        .iter()
        .enumerate()
        .filter_map(|(index, char)| char.is_generated().then_some(index))
        .collect();
    assert_eq!(added, [3, 13]);
    // 補上的空白填滿間距，反白時連成一片。
    assert_eq!(page.chars()[3].quad.bounds(), [115., 92., 120., 102.]);
    assert_eq!(page.quads(0..13).len(), 1);
    assert_eq!(page.quads(0..18).len(), 2);
    assert_eq!(page.quads(13..14), []);
    assert_eq!(page.text_in(8..99), "three\nfour");
    let past = 99..120;
    assert_eq!(page.text_in(past.clone()), "");
    assert_eq!(page.quads(past), []);
}

#[test]
fn columns_and_tables_follow_the_layout_order() {
    let mut rows = Vec::new();
    let names: Vec<[String; 2]> = (0..12)
        .map(|row| {
            [
                format!("left column line {row}"),
                format!("right column line {row}"),
            ]
        })
        .collect();
    for ([left, right], row) in names.iter().zip(0..) {
        rows.push((50, 700 - row * 14, left.as_str()));
        rows.push((330, 700 - row * 14, right.as_str()));
    }
    let text = read(&lines(&rows)).text();
    let expected: Vec<&str> = names
        .iter()
        .map(|row| row[0].as_str())
        .chain(names.iter().map(|row| row[1].as_str()))
        .collect();
    assert_eq!(text, expected.join("\n"));

    // 儲存格內有兩行時，先讀完整格。
    let grid = "50 600 m 350 600 l 50 650 m 350 650 l 50 700 m 350 700 l \
                50 600 m 50 700 l 200 600 m 200 700 l 350 600 m 350 700 l S\n";
    let cells = lines(&[
        (55, 685, "a1"),
        (55, 670, "a2"),
        (205, 685, "b1"),
        (205, 670, "b2"),
        (55, 630, "c1"),
        (205, 630, "d1"),
    ]);
    let text = read(&format!("{grid}{cells}")).text();
    assert_eq!(text, "a1\na2\nb1\nb2\nc1 d1");
}

#[test]
fn search_matches_case_words_and_wrapped_lines() {
    let page = read(&lines(&[
        (100, 700, "The PDF and PDFs, pdf_x"),
        (100, 680, "an exam-"),
        (100, 660, "ple of long"),
        (100, 640, "words"),
        (100, 620, "使用PDF檔的中"),
        (100, 600, "文字型"),
    ]));
    assert_eq!(found(&page, &query("pdf")).len(), 4);
    assert_eq!(found(&page, &query("PDF").case_sensitive()).len(), 3);
    assert_eq!(found(&page, &query("pdf").whole_words()), ["PDF", "PDF"]);
    assert_eq!(found(&page, &query("example")), ["exam-\nple"]);
    assert_eq!(found(&page, &query("exam-ple")), ["exam-\nple"]);
    assert_eq!(found(&page, &query("long  words")), ["long\nwords"]);
    assert_eq!(found(&page, &query("longwords")), [""; 0]);
    assert_eq!(found(&page, &query("中文").whole_words()), ["中\n文"]);
    // 全形、異體字不視為相同。
    assert_eq!(found(&page, &query("ＰＤＦ")), [""; 0]);
    for empty in ["", "  \n"] {
        assert_eq!(found(&page, &query(empty)), [""; 0]);
    }
    assert!(Query::new(&"字".repeat(Query::MAX_CHARS)).is_ok());
    assert!(Query::new(&"字".repeat(Query::MAX_CHARS + 1)).is_err());

    let split = page.find(&query("long words")).next().expect("跨行");
    assert_eq!(
        bounds(&split),
        [[135., 132., 155., 142.], [100., 152., 125., 162.]]
    );
    // 連續空白只由開頭比對一次，否則時間隨空白數的平方增加。
    let wide = read(&lines(&[(10, 700, &" ".repeat(200_000)), (10, 680, "x")]));
    assert_eq!(found(&wide, &query(" y")), [""; 0]);
    let ligature = read("BT /W 10 Tf 100 700 Td <FB01006E0061006C> Tj ET");
    assert_eq!(found(&ligature, &query("final")), ["ﬁnal"]);
    assert_eq!(found(&ligature, &query("final").case_sensitive()), [""; 0]);
    // 結果不重疊。
    let page = read(&lines(&[(100, 700, "aaaaa Stra\\337e")]));
    assert_eq!(found(&page, &query("aa")).len(), 2);
    assert_eq!(found(&page, &query("STRASSE")), ["Straße"]);
}

#[test]
fn selection_uses_the_nearest_characters() {
    let page = read(&lines(&[(100, 700, "abcd"), (100, 680, "efgh")]));
    let at = |point| page.nearest(point).map(|found| (found.index, found.caret));
    assert_eq!(at([106., 95.]), Some((1, 1)));
    assert_eq!(at([109., 95.]), Some((1, 2)));
    // 行尾之外仍選到該行最後一個字。
    assert_eq!(at([500., 95.]), Some((3, 4)));
    assert_eq!(at([0., 120.]), Some((5, 5)));
    let span = page.select([106., 95.], [112., 120.]).expect("範圍");
    assert_eq!(span.text, "bcd\nef");
    assert_eq!(page.select([112., 120.], [106., 95.]), Some(span));
    assert_eq!(
        page.select([106., 95.], [107., 95.]).expect("空").range,
        1..1
    );
    assert_eq!(read("").nearest([0., 0.]), None);
    assert_eq!(read("").text(), "");
}

#[test]
fn invisible_text_is_marked_and_can_be_left_out() {
    let content = "BT /F 10 Tf 100 700 Td (seen) Tj 3 Tr 0 -20 Td (scan) Tj ET \
                   BT 0 Tr /F 10 Tf 100 600 Td (under) Tj ET 1 g 90 590 60 30 re f";
    let page = read(content);
    assert_eq!(page.text(), "seen\nscan\nunder");
    let visible = |ch| {
        let found = page.chars().iter().find(|char| char.ch == ch);
        found.map(|char| char.visible)
    };
    assert_eq!([visible('n'), visible('u')], [Some(true), Some(false)]);
    assert_eq!(visible('c'), Some(false));

    let pdf = pdf("/MediaBox [0 0 600 800]", content);
    let options = Options {
        invisible: Invisible::Exclude,
        ..Options::default()
    };
    assert_eq!(page_text(&pdf, &options).text(), "seen");

    let cancel = AtomicBool::new(false);
    let document = convert::prepare(&pdf, &convert::Options::default(), &cancel, |_| {});
    let markdown = output::write_markdown(&document.expect("版面"), Vec::new(), "", &cancel);
    let markdown = String::from_utf8(markdown.expect("MD")).expect("UTF-8");
    assert_eq!(markdown.trim(), "seen");
}

#[test]
fn unreadable_images_do_not_affect_the_text() {
    // 掃描頁：圖片在下，辨識文字在上。
    let page = read("q 600 0 0 800 0 0 cm /I Do Q BT /F 10 Tf 3 Tr 100 700 Td (scan) Tj ET");
    assert_eq!(page.text(), "scan");
    assert_eq!(page.warnings(), []);
    // 圖片蓋住先前的文字。
    let page = read("BT /F 10 Tf 100 700 Td (under) Tj ET q 600 0 0 800 0 0 cm /I Do Q");
    assert!(page.chars().iter().all(|char| !char.visible));
}

#[test]
fn characters_without_a_mapping_are_only_counted() {
    let page = read(
        "BT /U 10 Tf 100 700 Td <00010002> Tj ET BT /W 10 Tf 100 680 Td <0041F004F005F0060042> Tj ET",
    );
    // 定位字元改為空白。
    assert_eq!(page.text(), "A B");
    assert_eq!(page.unmapped(), 4);
    assert_eq!(page.warnings(), []);
}

#[test]
fn big5_text_needs_no_font_file() {
    // 「中文」的 Big5 字碼。
    let page = read("BT /B 10 Tf 100 700 Td <A4A4A4E5> Tj ET");
    assert_eq!(page.text(), "中文");
    let char: &Char = &page.chars()[1];
    assert_eq!(char.quad.bounds(), [110., 92., 120., 102.]);
}

#[test]
fn permissions_and_page_numbers_are_checked() {
    macro_rules! fixture {
        ($name:literal) => {
            include_bytes!(concat!(
                "../../crates/stardust-sea-pdf-engine/tests/fixtures/encrypted/",
                $name,
                ".pdf"
            ))
            .as_slice()
        };
    }
    let cancel = AtomicBool::new(false);
    let options = Options::default();
    let mut reader = Reader::open(fixture!("text-no-copy-256"), None, &cancel).expect("PDF");
    assert!(!reader.allows_copying());
    let refused = reader.page_text(1, &options);
    assert!(matches!(refused, Err(Error::CopyingProhibited)));
    let refused = output::write_text(&mut reader, &options, Vec::new(), |_| {});
    assert!(matches!(refused, Err(Error::CopyingProhibited)));

    let password = crate::Password::new("owner").expect("密碼");
    let locked = fixture!("text-no-copy-256");
    let mut reader = Reader::open(locked, Some(&password), &cancel).expect("PDF");
    let text = reader.page_text(1, &options).expect("文字").text();
    let mut plain = Reader::open(fixture!("text-256"), None, &cancel).expect("PDF");
    assert_eq!(text, plain.page_text(1, &options).expect("文字").text());
    assert!(text.chars().count() > 1, "{text}");
    for page in [0, 2, usize::MAX] {
        let error = plain.page_text(page, &options).expect_err("沒有這一頁");
        assert!(matches!(error, Error::NoSuchPage(found) if found == page));
    }
}

#[test]
fn text_files_are_utf8_and_never_overwritten() {
    let pdf = pdf(
        "/MediaBox [0 0 600 800]",
        "BT /U 10 Tf 100 700 Td <0001> Tj ET BT /W 10 Tf 100 680 Td <4E2D6587> Tj ET",
    );
    let cancel = AtomicBool::new(false);
    let options = Options::default();
    let mut reader = Reader::open(&pdf, None, &cancel).expect("PDF");
    let (bytes, warnings) =
        output::write_text(&mut reader, &options, Vec::new(), |_| {}).expect("純文字");
    assert_eq!(bytes, "中文\n".as_bytes());
    let warnings: Vec<_> = warnings.iter().map(ToString::to_string).collect();
    assert_eq!(warnings, ["1 個字元沒有對應的文字，未納入"]);

    let name = format!("stardust-sea-text-{}.txt", std::process::id());
    let target = std::env::temp_dir().join(name);
    output::commit_text(&target, &mut reader, &options, |_| {}).expect("寫出");
    let again = output::commit_text(&target, &mut reader, &options, |_| {});
    let written = std::fs::read(&target);
    std::fs::remove_file(&target).expect("清理");
    assert!(matches!(again, Err(Error::AlreadyExists(path)) if path == target));
    assert_eq!(written.expect("內容"), bytes);
    let wrong = output::commit_text(&target.with_extension("md"), &mut reader, &options, |_| {});
    assert!(matches!(wrong, Err(Error::Write { .. })));
}
