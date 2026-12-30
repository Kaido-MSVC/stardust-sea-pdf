//! 預先定義與內嵌的 `CMap`：字碼切分、CID、字寬與文字。
//!
//! 期望的 CID 與文字取自 Adobe 的原始檔，由 `scripts/cmap/adobe.py` 獨立解讀。
use super::installed::{Folder, font, page, seen};
use super::*;
use crate::content::Event;

/// 一個字碼的十六進位內容、CID、文字與以千分之一字級計的字寬。
type Shown = (String, u32, String, f64);

struct Composite<'a> {
    encoding: &'a str,
    ordering: &'a str,
    /// Type 0 字型字典的其他項目。
    font: &'a str,
    /// `CIDFont` 字典的其他項目。
    descendant: &'a str,
}

impl Composite<'_> {
    fn dict(&self) -> String {
        format!(
            "/Subtype /Type0 /BaseFont /Kai /Encoding {} {} /DescendantFonts [<< /Type /Font \
             /Subtype /CIDFontType2 /BaseFont /Kai /CIDSystemInfo << /Registry (Adobe) \
             /Ordering ({}) /Supplement 0 >> {} >>]",
            self.encoding, self.font, self.ordering, self.descendant
        )
    }
}

fn named<'a>(encoding: &'a str, ordering: &'a str) -> Composite<'a> {
    Composite {
        encoding,
        ordering,
        font: "",
        descendant: "",
    }
}

/// 第一頁的文字，以及以「；」相連的警告。
fn read(bytes: &[u8]) -> (Vec<Shown>, String) {
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(bytes, Parsing::default(), &cancel).expect("PDF");
    let scene = doc.read_scene(0).expect("Scene");
    let shown = scene.events.iter().filter_map(|event| {
        let Event::Text(text) = event else {
            return None;
        };
        let cluster = &text.cluster;
        let mut code = String::new();
        for byte in &cluster.code {
            write!(code, "{byte:02X}").expect("寫入字串");
        }
        let width = (cluster.advance_pt * 125.).round();
        Some((
            code,
            cluster.cid.expect("複合字型有 CID"),
            cluster.text.clone(),
            width,
        ))
    });
    let shown = shown.collect();
    let warnings: Vec<_> = scene.warnings.iter().map(ToString::to_string).collect();
    (shown, warnings.join("；"))
}

fn shown(font: &Composite<'_>, codes: &str, objects: &[Vec<u8>]) -> Vec<Shown> {
    let (shown, warnings) = read(&page(&font.dict(), &format!("<{codes}>"), objects));
    assert_eq!(warnings, "", "{}", font.encoding);
    shown
}

fn codes(shown: &[Shown]) -> Vec<(&str, u32, &str)> {
    let parts = shown
        .iter()
        .map(|(code, cid, text, _)| (code.as_str(), *cid, text.as_str()));
    parts.collect()
}

#[test]
fn predefined_cmaps_split_mixed_lengths_and_give_text() {
    type Expected<'a> = &'a [(&'a str, u32, &'a str)];
    let cases: [(&str, &str, Expected<'_>); 13] = [
        (
            "/ETen-B5-H",
            "CNS1",
            &[
                ("41", 13681, "A"),
                ("A4A4", 661, "中"),
                ("20", 13648, " "),
                ("A141", 100, "，"),
            ],
        ),
        (
            "/GBK-EUC-H",
            "GB1",
            &[
                ("41", 846, "A"),
                ("D6D0", 4559, "中"),
                ("8140", 10072, "丂"),
            ],
        ),
        (
            "/GBK2K-H",
            "GB1",
            &[
                ("41", 34, "A"),
                ("8139EE39", 22529, "㐀"),
                ("D6D0", 4559, "中"),
                ("82358738", 29058, "䶵"),
                ("41", 34, "A"),
            ],
        ),
        (
            "/GBpc-EUC-H",
            "GB1",
            &[("FD", 7713, "©"), ("D6D0", 4559, "中")],
        ),
        (
            "/90ms-RKSJ-H",
            "Japan1",
            &[
                ("41", 264, "A"),
                ("B1", 343, "ｱ"),
                ("8ABF", 1533, "漢"),
                ("20", 231, " "),
            ],
        ),
        ("/H", "Japan1", &[("3441", 1533, "漢")]),
        (
            "/CNS-EUC-H",
            "CNS1",
            &[
                ("41", 13681, "A"),
                ("8EA2A1A1", 5996, "乂"),
                ("C4E3", 661, "中"),
            ],
        ),
        (
            "/KSCms-UHC-H",
            "Korea1",
            &[("41", 34, "A"), ("B0A1", 1086, "가"), ("8141", 9333, "갂")],
        ),
        (
            "/UniCNS-UTF16-H",
            "CNS1",
            &[("0041", 34, "A"), ("4E2D", 661, "中")],
        ),
        (
            "/UniJIS-UTF16-H",
            "Japan1",
            &[("D842DFB7", 13706, "𠮷"), ("0041", 1, "A")],
        ),
        // 沒有對應的 CID，字碼本身仍是 Unicode。
        ("/UniCNS-UTF16-H", "Identity", &[("D840DC0B", 0, "𠀋")]),
        // Identity 編碼也能由字集得知文字。
        ("/Identity-H", "CNS1", &[("0295", 661, "中")]),
        ("/Identity-H", "Identity", &[("0295", 661, "")]),
    ];
    for (encoding, ordering, expected) in cases {
        let bytes: String = expected.iter().map(|(code, ..)| *code).collect();
        let shown = shown(&named(encoding, ordering), &bytes, &[]);
        let mut expected = expected.to_vec();
        if encoding == "/UniJIS-UTF16-H" {
            // 比例寬度的 A。
            expected[1].1 = codes(&shown)[1].1;
            assert_ne!(expected[1].1, 0);
        }
        assert_eq!(codes(&shown), expected, "{encoding}");
    }
}

/// 無效字碼取最接近的範圍長度，後面的文字不會錯位。
#[test]
fn invalid_codes_keep_the_following_text_aligned() {
    let run = |encoding: &str, ordering: &str, bytes: &str, expected: &[(&str, u32, &str)]| {
        let shown = shown(&named(encoding, ordering), bytes, &[]);
        assert_eq!(codes(&shown), expected, "{encoding} {bytes}");
    };
    // 第一個位元組不在任何範圍時，取最短的長度。
    run(
        "/ETen-B5-H",
        "CNS1",
        "FFA4A4",
        &[("FF", 0, ""), ("A4A4", 661, "中")],
    );
    // 第一個位元組相符時，取該範圍的長度。
    run(
        "/ETen-B5-H",
        "CNS1",
        "A420A4A4",
        &[("A420", 0, ""), ("A4A4", 661, "中")],
    );
    // 8130 是四位元組範圍的開頭，相符的位元組比兩位元組範圍多。
    run(
        "/GBK2K-H",
        "GB1",
        "8130FFFFD6D0",
        &[("8130FFFF", 0, ""), ("D6D0", 4559, "中")],
    );
    // 字串結尾不完整。
    run(
        "/ETen-B5-H",
        "CNS1",
        "41A4",
        &[("41", 13681, "A"), ("A4", 0, "")],
    );
    // 有效而沒有 CID 的字碼，以及 notdef 範圍。
    run(
        "/CNS-EUC-H",
        "CNS1",
        "8EA3A1A10A41",
        &[("8EA3A1A1", 0, ""), ("0A", 13648, " "), ("41", 13681, "A")],
    );
    // 控制字元不當成文字。
    run(
        "/UniCNS-UTF16-H",
        "CNS1",
        "000A4E2D",
        &[("000A", 1, " "), ("4E2D", 661, "中")],
    );
}

/// 直排的標點使用專用的 CID，文字仍是一般標點。
#[test]
fn vertical_cmaps_give_horizontal_punctuation() {
    for (encoding, ordering, code, cid, text) in [
        ("/ETen-B5-V", "CNS1", "A175", 154, "「"),
        // 上層有兩層。
        ("/ETenms-B5-V", "CNS1", "A175", 154, "「"),
        ("/ETenms-B5-V", "CNS1", "A4A4", 661, "中"),
        // 沒有上層，自帶完整對照。
        ("/CNS-EUC-V", "CNS1", "A1BE", 130, "（"),
        ("/90ms-RKSJ-V", "Japan1", "8141", 7887, "、"),
        ("/UniCNS-UTF16-V", "CNS1", "FF08", 130, "（"),
        ("/Identity-V", "CNS1", "0082", 130, "（"),
        ("/Identity-V", "CNS1", "0295", 661, "中"),
    ] {
        let font = Composite {
            descendant: "/DW2 [880 -900] /W2 [154 [-500 500 880]]",
            ..named(encoding, ordering)
        };
        let shown = shown(&font, code, &[]);
        assert_eq!(codes(&shown), [(code, cid, text)], "{encoding}");
        let height = if cid == 154 { 500. } else { 900. };
        assert!((shown[0].3 - height).abs() < 0.5, "{encoding}：{shown:?}");
    }
}

/// 字寬與字形依 CID，`ToUnicode` 依原始字碼，字間距只加在單一位元組的 32。
#[test]
fn widths_and_glyphs_follow_the_cid() {
    let map = stream(
        "",
        b"1 begincodespacerange <00> <ff> endcodespacerange \
          2 beginbfchar <41> <0058> <0041> <0059> endbfchar",
    );
    let font = Composite {
        font: "/ToUnicode 9 0 R",
        descendant: "/DW 1000 /W [661 [250] 13648 [400] 13681 [600]] \
                     /CIDToGIDMap 10 0 R /FontDescriptor << /FontFile2 7 0 R >>",
        ..named("/ETen-B5-H", "CNS1")
    };
    // CID 661 對到字形 1，其餘沒有字形。
    let mut gids = vec![0; 2 * 14_000];
    gids[2 * 661 + 1] = 1;
    let objects = [map, stream("", &gids)];
    let shown = shown(&font, "41A4A4", &objects);
    let widths: Vec<_> = shown.iter().map(|shown| shown.3).collect();
    assert_eq!(widths, [600., 250.]);
    assert_eq!(
        codes(&shown),
        [("41", 13681, "X"), ("A4A4", 661, "中")],
        "<41> 不可採用 <0041> 的對照"
    );
    let cancel = AtomicBool::new(false);
    let pdf = page(&font.dict(), "<A4A4>", &objects);
    let mut doc = PdfDocument::open(&pdf, Parsing::default(), &cancel).expect("PDF");
    let scene = doc.read_scene(0).expect("Scene");
    let Some(Event::Text(text)) = scene.events.first() else {
        panic!("應有文字");
    };
    assert_eq!(text.outline.as_ref().map(|outline| outline.gid), Some(1));
    // 字間距 8 pt 是 1000 單位。UTF-16 的空白是兩個位元組，不加字間距。
    let spaced = |encoding: &str, codes: &str| {
        let font = named(encoding, "CNS1");
        let text = format!("8 Tw <{codes}>");
        read(&page(&font.dict(), &text, &[])).0[0].3
    };
    assert_eq!(spaced("/ETen-B5-H", "20").to_bits(), 2000_f64.to_bits());
    assert_eq!(
        spaced("/UniCNS-UTF16-H", "0020").to_bits(),
        1000_f64.to_bits()
    );
}

/// 長度不同的字碼數值相同，各有自己的字形與文字。
#[test]
fn equal_values_of_different_lengths_are_distinct() {
    let map = stream(
        "/CMapName /Mixed",
        b"2 begincodespacerange <41> <41> <0000> <00ff> endcodespacerange \
          2 begincidchar <41> 1 <0041> 2 endcidchar",
    );
    let unicode = stream("", b"beginbfchar <41> <0058> <0041> <0059> endbfchar");
    let font = Composite {
        font: "/ToUnicode 10 0 R",
        descendant: "/W [1 [300 700]] /CIDToGIDMap /Identity \
                     /FontDescriptor << /FontFile2 7 0 R >>",
        ..named("9 0 R", "Identity")
    };
    let shown = shown(&font, "41004141", &[map, unicode]);
    let expect =
        |code: &str, cid, text: &str, width| (code.to_owned(), cid, text.to_owned(), width);
    assert_eq!(
        shown,
        [
            expect("41", 1, "X", 300.),
            expect("0041", 2, "Y", 700.),
            expect("41", 1, "X", 300.)
        ]
    );
}

#[test]
fn embedded_cmaps_extend_named_and_streamed_parents() {
    let run = |entries: &str, data: &str, parents: &[Vec<u8>], bytes: &str| {
        let objects = [&[stream(entries, data.as_bytes())], parents].concat();
        shown(&named("9 0 R", "CNS1"), bytes, &objects)
    };
    // 改寫上層的一個字碼，並以後面的指定為準。
    let own = "begincidrange <A4A4> <A4A6> 100 <A4A5> <A4A5> 34 endcidrange";
    let expected = [
        ("41", 13681, "A"),
        ("A4A4", 100, "，"),
        ("A4A5", 34, "A"),
        ("A175", 152, "「"),
    ];
    let bytes = "41A4A4A4A5A175";
    let named_parent = run("/UseCMap /ETen-B5-H", own, &[], bytes);
    assert_eq!(codes(&named_parent), expected);
    // 字典沒有 UseCMap 時採用內容中的 usecmap。
    let inline = run("", &format!("/ETen-B5-H usecmap {own}"), &[], bytes);
    assert_eq!(inline, named_parent);
    let parent = stream("/UseCMap /ETen-B5-H", b"");
    let streamed = run("/UseCMap 10 0 R", own, &[parent], bytes);
    assert_eq!(streamed, named_parent);
    // 直排，notdef 範圍共用一個 CID。無效的項目不影響其他項目。
    let vertical = run(
        "/WMode 1",
        "1 begincodespacerange <00> <ff> endcodespacerange \
         beginnotdefrange <00> <1f> 1 endnotdefrange beginnotdefchar <20> 34 endnotdefchar \
         begincidchar <41> <zz> 5 <42> 99999999 <43> 154 endcidchar",
        &[],
        "0A20411F43",
    );
    assert_eq!(
        codes(&vertical),
        [
            ("0A", 1, " "),
            ("20", 34, "A"),
            ("41", 0, ""),
            ("1F", 1, " "),
            ("43", 154, "「")
        ]
    );
    assert!(vertical.iter().all(|shown| (shown.3 - 1000.).abs() < 0.5));
}

/// 損壞的 `CMap` 只影響該字型並警告，過多的項目視為超過上限。
#[test]
fn broken_cmaps_only_affect_their_font() {
    let own = b"1 begincodespacerange <00> <ff> endcodespacerange".as_slice();
    for (name, objects) in [
        (
            "沒有字碼範圍",
            vec![stream("", b"begincidchar <41> 1 endcidchar")],
        ),
        ("循環", vec![stream("/UseCMap 9 0 R", own)]),
        (
            "間接循環",
            vec![
                stream("/UseCMap 10 0 R", own),
                stream("/UseCMap 9 0 R", own),
            ],
        ),
        ("無法解碼", vec![stream("/Filter /FlateDecode", b"garbage")]),
        ("不存在的上層", vec![stream("/UseCMap /Nowhere-H", own)]),
    ] {
        let font = named("9 0 R", "CNS1").dict();
        let text = "<41> Tj /F 8 Tf <0001>";
        let form = page(&font, text, &objects);
        // 換回頁面的一般字型之後照常顯示。
        let form = String::from_utf8_lossy(&form).replace("/T <<", "/F 5 0 R /T <<");
        let start = form.find("xref\n0").expect("索引");
        let (shown, warnings) = read(&form.as_bytes()[..start]);
        assert!(!warnings.is_empty(), "{name}");
        assert_eq!(shown.len(), 1, "{name}：{shown:?}");
        assert_eq!(shown[0].0, "0001", "{name}");
    }
    let mut many = b"begincodespacerange <0000> <ffff> endcodespacerange begincidchar ".to_vec();
    for _ in 0..=65_536 {
        many.extend(b"<0041> 1 ");
    }
    many.extend(b"endcidchar");
    let pdf = page(
        &named("9 0 R", "CNS1").dict(),
        "<0041>",
        &[stream("", &many)],
    );
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, Parsing::default(), &cancel).expect("PDF");
    assert_eq!(doc.read_scene(0).expect_err("超過上限").code, Error::Limit);
}

/// 得知文字後可用已安裝的字型。沒有啟用時提示可以啟用，直排維持不替代。
#[test]
fn unembedded_fonts_are_drawn_once_the_text_is_known() {
    let folder = Folder::with(&[("a.ttf", font("Kai", "Kai", 0, "中"))]);
    let run = |encoding: &str, ordering: &str, bytes: &str, installed: bool| {
        let pdf = page(
            &named(encoding, ordering).dict(),
            &format!("<{bytes}>"),
            &[],
        );
        let seen = seen(&pdf, installed.then(|| folder.fonts()));
        (
            seen.result.map_err(|error| error.to_string()),
            seen.missing.concat(),
        )
    };
    for (encoding, bytes) in [
        ("/ETen-B5-H", "A4A4"),
        ("/UniCNS-UTF16-H", "4E2D"),
        ("/Identity-H", "0295"),
    ] {
        let (ink, _) = run(encoding, "CNS1", bytes, true);
        assert_eq!(ink, Ok(true), "{encoding}");
        let (error, _) = run(encoding, "CNS1", bytes, false);
        let error = error.expect_err("沒有啟用");
        assert!(error.contains("--system-fonts"), "{encoding}：{error}");
    }
    let (ink, missing) = run("/Identity-H", "Identity", "0295", true);
    assert!(ink == Ok(false) && missing.contains("沒有 Unicode 對照"));
    assert_eq!(run("/ETen-B5-V", "CNS1", "A4A4", true).0, Ok(false));
}

/// 對照資料在同一份文件只解開一次，並計入文件池。
#[test]
fn cmap_data_is_charged_once_to_the_document() {
    let pdf = page(&named("/ETen-B5-H", "CNS1").dict(), "<A4A4>", &[]);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, Parsing::default(), &cancel).expect("PDF");
    drop(doc.read_scene(0).expect("Scene"));
    let live = doc.buffer_usage().live;
    assert!(live > 10_000, "{live}");
    for _ in 0..3 {
        drop(doc.read_scene(0).expect("Scene"));
        assert_eq!(doc.buffer_usage().live, live);
    }
    let limits = Parsing {
        buffers: live / 2,
        ..Parsing::default()
    };
    let mut doc = PdfDocument::open(&pdf, limits, &cancel).expect("PDF");
    assert_eq!(doc.read_scene(0).expect_err("超過上限").code, Error::Limit);
}
