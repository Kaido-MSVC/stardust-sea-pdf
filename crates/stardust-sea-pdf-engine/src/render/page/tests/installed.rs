//! 以已安裝字型替代未嵌入的字型。
//!
//! 字型檔由固定的合成字型 `test.ttf` 加上名稱與字元對照而成，不讀取本機安裝的字型。
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use super::*;
use crate::candidate::{Dpi, Failure, Page};
use crate::content::Text;
use crate::{FontSubstitution, InstalledFonts};

pub(super) const BOLD: u16 = 1;
pub(super) const ITALIC: u16 = 2;

pub(super) struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("stardust-sea-pdf-fonts-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).expect("測試資料夾");
        Self(path)
    }

    pub(super) fn with(files: &[(&str, Vec<u8>)]) -> Self {
        let folder = Self::new();
        for (name, bytes) in files {
            std::fs::write(folder.0.join(name), bytes).expect("測試字型");
        }
        folder
    }

    pub(super) fn fonts(&self) -> Arc<InstalledFonts> {
        Arc::new(InstalledFonts::from_folders(vec![self.0.clone()]))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Tables = Vec<([u8; 4], Vec<u8>)>;

fn be(values: &[u16]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn long(value: usize) -> [u8; 4] {
    u32::try_from(value).expect("位移").to_be_bytes()
}

/// 合成字型的表格。
fn tables(font: &[u8]) -> Tables {
    let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
    font[12..12 + 16 * count]
        .chunks_exact(16)
        .map(|record| {
            let at = |k: usize| {
                let bytes = [record[k], record[k + 1], record[k + 2], record[k + 3]];
                usize::try_from(u32::from_be_bytes(bytes)).expect("位移")
            };
            let tag = [record[0], record[1], record[2], record[3]];
            (tag, font[at(8)..at(8) + at(12)].to_vec())
        })
        .collect()
}

/// 所有名稱都以 Windows 的 Unicode 編碼寫入。
fn name_table(names: &[(u16, &str)]) -> Vec<u8> {
    let count = u16::try_from(names.len()).expect("名稱數");
    let mut table = be(&[0, count, 6 + 12 * count]);
    let mut text = Vec::new();
    for (id, name) in names {
        let units = be(&name.encode_utf16().collect::<Vec<_>>());
        let at = |length: usize| u16::try_from(length).expect("名稱長度");
        table.extend(be(&[3, 1, 0x409, *id, at(units.len()), at(text.len())]));
        text.extend(units);
    }
    table.extend(text);
    table
}

/// 格式 4 的對照，每個字元都對到字形 1。`encoding` 為 1 是 Unicode，0 是符號。
fn cmap_table(encoding: u16, codes: &[u16]) -> Vec<u8> {
    let mut codes = codes.to_vec();
    codes.sort_unstable();
    codes.push(0xffff);
    let count = u16::try_from(codes.len()).expect("區段數");
    let mut table = be(&[0, 1, 3, encoding, 0, 12]);
    table.extend(be(&[4, 16 + 8 * count, 0, count * 2, 0, 0, 0]));
    table.extend(be(&codes));
    table.extend(be(&[0]));
    table.extend(be(&codes));
    let delta = |code: &u16| 1_u16.wrapping_sub(*code);
    table.extend(be(&codes.iter().map(delta).collect::<Vec<_>>()));
    table.extend(be(&vec![0; codes.len()]));
    table
}

/// 由 `base` 起算位移的單一字型。
fn sfnt(base: usize, tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let count = u16::try_from(tables.len()).expect("表格數");
    let mut font = vec![0, 1, 0, 0];
    font.extend(be(&[count, 0, 0, 0]));
    let mut body = Vec::new();
    for (tag, data) in tables {
        font.extend(tag);
        font.extend([0; 4]);
        font.extend(long(base + 12 + 16 * tables.len() + body.len()));
        font.extend(long(data.len()));
        body.extend(data);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    font.extend(body);
    font
}

fn face(names: &[(u16, &str)], style: u16, cmap: Vec<u8>) -> Tables {
    face_of(FONT, names, style, cmap)
}

fn face_of(source: &[u8], names: &[(u16, &str)], style: u16, cmap: Vec<u8>) -> Tables {
    let mut tables = tables(source);
    let head = tables.iter_mut().find(|(tag, _)| tag == b"head");
    head.expect("head").1[44..46].copy_from_slice(&style.to_be_bytes());
    tables.push((*b"cmap", cmap));
    tables.push((*b"name", name_table(names)));
    tables
}

/// 家族名稱與 PostScript 名稱都已知的一般字型。
pub(super) fn font(family: &str, postscript: &str, style: u16, characters: &str) -> Vec<u8> {
    let codes: Vec<_> = characters.encode_utf16().collect();
    let names = [(1, family), (6, postscript)];
    sfnt(0, &face(&names, style, cmap_table(1, &codes)))
}

/// 指定輪廓來源與 `OS/2` 字重的字型。
pub(super) fn weighted(source: &[u8], family: &str, weight: u16) -> Vec<u8> {
    let mut tables = face_of(source, &[(1, family), (6, family)], 0, cmap_table(1, &[65]));
    let mut table = vec![0; 78];
    table[4..6].copy_from_slice(&weight.to_be_bytes());
    tables.push((*b"OS/2", table));
    sfnt(0, &tables)
}

/// 字型資源為 `/T` 的 16×16 pt 單頁。
pub(super) fn page(font: &str, text: &str, objects: &[Vec<u8>]) -> Vec<u8> {
    let form = stream(
        &format!(
            "/Subtype /Form /BBox [0 0 16 16] /Resources << /Font << /T << /Type /Font {font} >> \
             >> >>"
        ),
        format!("BT /T 8 Tf 0 4 Td {text} Tj ET").as_bytes(),
    );
    let objects = [&[form], objects].concat();
    document("/X0 Do", 16., &objects)
}

pub(super) struct Seen {
    pub(super) result: std::result::Result<bool, Failure>,
    /// 沒有字形而未畫出的字數。
    pub(super) blanks: usize,
    /// 缺少字形的字型。
    pub(super) missing: Vec<String>,
    substitutions: Vec<(String, String)>,
    advances: Vec<f64>,
}

/// 渲染第一頁。成功時的值表示有沒有墨色。
pub(super) fn seen(pdf: &[u8], fonts: Option<Arc<InstalledFonts>>) -> Seen {
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(pdf, Parsing::default(), &cancel).expect("PDF");
    if let Some(fonts) = fonts {
        doc.use_installed_fonts(fonts);
    }
    let mut advances = Vec::new();
    let (mut blanks, mut missing) = (0, Vec::new());
    if let Ok(scene) = doc.read_scene(0) {
        missing.clone_from(&scene.missing);
        advances.extend(scene.events.iter().filter_map(|event| match event {
            crate::content::Event::Text(Text { cluster, .. }) => Some(cluster.advance_pt),
            _ => None,
        }));
    }
    let page = match Page::read(&mut doc, 0, Dpi::D144) {
        Ok(page) => page,
        Err(error) => {
            return Seen {
                result: Err(error),
                blanks,
                missing,
                substitutions: Vec::new(),
                advances,
            };
        }
    };
    let list = page.font_substitutions().iter();
    let substitutions = list
        .map(
            |FontSubstitution {
                 requested,
                 installed,
                 ..
             }| (requested.clone(), installed.clone()),
        )
        .collect();
    let result = page.render(&cancel).map(|image| {
        blanks = image.skipped();
        let mut ink = false;
        for y in 0..image.size()[1] {
            ink |= image
                .over_white(y)
                .expect("列")
                .any(|pixel| pixel != [255; 3]);
        }
        ink
    });
    Seen {
        result,
        blanks,
        missing,
        substitutions,
        advances,
    }
}

const WIDTHS: &str = "/FirstChar 65 /LastChar 66 /Widths [500 750]";

fn simple(name: &str) -> String {
    format!("/Subtype /TrueType /BaseFont /{name} /Encoding /WinAnsiEncoding {WIDTHS}")
}

#[test]
fn only_exact_names_and_the_fixed_aliases_match() {
    let folder = Folder::with(&[
        ("a.ttf", font("Some Sans", "SomeSans-Regular", 0, "AB")),
        ("b.ttf", font("Some Sans", "SomeSans-Bd", BOLD, "AB")),
        (
            "c.ttf",
            font("Some Sans", "SomeSans-BdIt", BOLD | ITALIC, "AB"),
        ),
        ("d.TTF", font("標楷體", "Kai", 0, "AB")),
        ("e.ttf", font("PMingLiU", "Ming", 0, "AB")),
        ("notes.txt", font("Other", "Other", 0, "AB")),
    ]);
    let fonts = folder.fonts();
    assert_eq!(fonts.scan(), None);
    let used = |name: &str| {
        let seen = seen(&page(&simple(name), "(AB)", &[]), Some(Arc::clone(&fonts)));
        match seen.result {
            Ok(true) => {
                assert_eq!((seen.substitutions.len(), seen.blanks), (1, 0), "{name}");
                Some(seen.substitutions[0].1.clone())
            }
            // 找不到時略過這些字，並可得知字型名稱。
            Ok(false) => {
                assert_eq!(seen.blanks, 2, "{name}");
                assert!(seen.missing[0].contains("未嵌入也未安裝的字型"), "{name}");
                None
            }
            Err(error) => panic!("{name}：{error}"),
        }
    };
    for (name, expected) in [
        ("SomeSans", Some("SomeSans-Regular")),
        ("Some#20Sans", Some("SomeSans-Regular")),
        ("SomeSans-Regular", Some("SomeSans-Regular")),
        ("ABCDEF+SomeSans", Some("SomeSans-Regular")),
        ("SomeSans,Bold", Some("SomeSans-Bd")),
        ("SomeSans,BoldItalic", Some("SomeSans-BdIt")),
        ("SomeSans,Italic", Some("SomeSans-Regular")),
        ("SomeSansNarrow", None),
        ("somesans", None),
        ("Other", None),
        // UTF-8、Big5 與英文名稱指向同一個字型。
        ("#E6#A8#99#E6#A5#B7#E9#AB#94", Some("Kai")),
        ("#BC#D0#B7#A2#C5#E9", Some("Kai")),
        ("DFKai-SB", Some("Kai")),
        ("#B7s#B2#D3#A9#FA#C5#E9", Some("Ming")),
        ("MingLiU", None),
    ] {
        assert_eq!(used(name).as_deref(), expected, "{name}");
    }
    let scan = fonts.scan().expect("已掃描");
    assert_eq!((scan.files, scan.faces), (5, 5));
}

#[test]
fn substitution_is_off_by_default_and_the_error_names_the_option() {
    let pdf = page(&simple("SomeSans"), "(A)", &[]);
    let error = seen(&pdf, None).result.expect_err("預設不替代").to_string();
    assert!(error.contains("未嵌入的字型 SomeSans"), "{error}");
    assert!(error.contains("--system-fonts"), "{error}");
    // 啟用後仍找不到時略過該字，不影響其他內容。
    let folder = Folder::new();
    let seen = seen(&pdf, Some(folder.fonts()));
    assert_eq!((seen.result.ok(), seen.blanks), (Some(false), 1));
}

#[test]
fn advances_come_from_the_pdf_or_the_standard_metrics() {
    let folder = Folder::with(&[
        ("a.ttf", font("Arial", "ArialMT", 0, "AB é")),
        ("b.ttf", font("Arial", "Arial-BoldMT", BOLD, "AB é")),
        ("c.ttf", font("Times New Roman", "TNR", ITALIC, "AB é")),
        ("d.ttf", font("Courier New", "CN", 0, "AB é")),
    ]);
    let fonts = folder.fonts();
    let run = |font: &str, text: &str| {
        let seen = seen(&page(font, text, &[]), Some(Arc::clone(&fonts)));
        let ink = seen
            .result
            .unwrap_or_else(|error| panic!("{font}: {error}"));
        assert!(ink, "{font}");
        let widths = seen.advances.iter().map(|width| width * 125.);
        (
            widths.map(|width| (width * 10.).round() / 10.).collect(),
            seen.substitutions[0].1.clone(),
        )
    };
    let expect = |widths: &[f64], name: &str| (widths.to_vec(), name.to_owned());
    let standard = |name: &str| format!("/Subtype /Type1 /BaseFont /{name}");
    // 合成字型的字寬是 540，不可取代 PDF 的字寬。
    let widths = format!("{} {WIDTHS}", standard("Helvetica"));
    assert_eq!(run(&widths, "(AB)"), expect(&[500., 750.], "ArialMT"));
    let helvetica = standard("Helvetica");
    assert_eq!(
        run(&helvetica, "(A B)"),
        expect(&[667., 278., 667.], "ArialMT")
    );
    let bold = standard("Helvetica-Bold");
    assert_eq!(run(&bold, "(A)"), expect(&[722.], "Arial-BoldMT"));
    let encoded = format!("{} /Encoding /WinAnsiEncoding", standard("Times-Italic"));
    assert_eq!(run(&encoded, "(A\\351)"), expect(&[611., 444.], "TNR"));
    let renamed = format!(
        "{} /Encoding << /Differences [1 /eacute] >>",
        standard("Courier")
    );
    assert_eq!(run(&renamed, "(A\\001)"), expect(&[600., 600.], "CN"));
    // 其他字型沒有字寬時不猜測。
    let unknown = "/Subtype /TrueType /BaseFont /Arial /Encoding /WinAnsiEncoding";
    let seen = seen(&page(unknown, "(A)", &[]), Some(fonts));
    assert_eq!((seen.result.ok(), seen.blanks), (Some(false), 1));
}

#[test]
fn dingbats_cover_only_the_listed_form_symbols() {
    let marks = "✓✔✕✖✗✘★●❍■◆ ";
    let folder = Folder::with(&[
        ("a.ttf", font("Segoe UI Symbol", "SegoeUISymbol", 0, marks)),
        (
            "s.ttf",
            sfnt(
                0,
                &face(
                    &[(6, "SymbolMT"), (1, "Symbol")],
                    0,
                    cmap_table(0, &[0xf061]),
                ),
            ),
        ),
    ]);
    let fonts = folder.fonts();
    let run = |font: &str, text: &str| seen(&page(font, text, &[]), Some(Arc::clone(&fonts)));
    let font = "/Subtype /Type1 /BaseFont /ZapfDingbats";
    let found = run(font, "(345678Hlmnu)");
    assert_eq!(found.result.ok(), Some(true));
    assert_eq!(found.advances[..2], [755. / 125., 846. / 125.]);
    let named = format!("{font} /Encoding << /Differences [1 /a20] >>");
    assert_eq!(run(&named, "(\\001)").result.ok(), Some(true));
    let partly = run(font, "(4\\101)");
    assert_eq!((partly.result.ok(), partly.blanks), (Some(true), 1));
    assert!(partly.missing[0].contains("缺少部分字形"));
    // 符號字型以字碼查詢，字寬取自規格。
    let symbol = run("/Subtype /Type1 /BaseFont /Symbol", "(a)");
    assert_eq!(symbol.result.ok(), Some(true));
    assert_eq!(symbol.advances, [631. / 125.]);
}

/// 複合字型只在有 Unicode 對照時替代。內嵌的字型一律不替代。
#[test]
fn composite_fonts_need_a_unicode_mapping() {
    let folder = Folder::with(&[("a.ttf", font("標楷體", "Kai", 0, "漢"))]);
    let composite = |entries: &str| {
        format!(
            "/Subtype /Type0 /BaseFont /DFKai-SB /DescendantFonts [<< /Type /Font \
             /Subtype /CIDFontType2 /BaseFont /DFKai-SB >>] {entries}"
        )
    };
    let map = stream(
        "",
        b"1 begincodespacerange <0000> <ffff> endcodespacerange \
          1 beginbfchar <0007> <6F22> endbfchar",
    );
    let run = |entries: &str| {
        let pdf = page(&composite(entries), "<0007>", std::slice::from_ref(&map));
        let seen = seen(&pdf, Some(folder.fonts()));
        (seen.result.ok(), seen.missing.concat())
    };
    assert_eq!(
        run("/Encoding /Identity-H /ToUnicode 9 0 R"),
        (Some(true), String::new())
    );
    let (ink, missing) = run("/Encoding /Identity-H");
    assert!(ink == Some(false) && missing.contains("沒有 Unicode 對照"));
    assert_eq!(run("/Encoding /Identity-V /ToUnicode 9 0 R").0, Some(false));
    let embedded = format!(
        "{} /FontDescriptor << /FontFile3 9 0 R >>",
        simple("DFKai-SB")
    );
    let seen = seen(&page(&embedded, "(A)", &[map]), Some(folder.fonts()));
    assert_eq!((seen.result.ok(), seen.blanks), (Some(false), 1));
    assert!(seen.missing[0].contains("缺少字形的字型 DFKai-SB"));
}

#[test]
fn collections_and_variable_fonts_are_indexed_by_face() {
    let cmap = || cmap_table(1, &[0x41]);
    let first = face(&[(1, "First"), (6, "First")], 0, cmap());
    let second = face(&[(1, "Second"), (6, "Second")], 0, cmap());
    let start = 20;
    let first = sfnt(start, &first);
    let next = start + first.len();
    let second = sfnt(next, &second);
    let mut collection = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
    collection.extend(long(start));
    collection.extend(long(next));
    collection.extend(first);
    collection.extend(second);
    let mut variable = face(&[(1, "Vary"), (6, "Vary-Thin")], 0, cmap());
    variable.push((*b"fvar", vec![0; 16]));
    let folder = Folder::with(&[("a.ttc", collection), ("v.ttf", sfnt(0, &variable))]);
    let fonts = folder.fonts();
    let used = |name: &str| {
        let seen = seen(&page(&simple(name), "(A)", &[]), Some(Arc::clone(&fonts)));
        assert!(seen.result.is_ok(), "{name}");
        seen.substitutions.first().map(|used| used.1.clone())
    };
    assert_eq!(used("First").as_deref(), Some("First"));
    assert_eq!(used("Second").as_deref(), Some("Second"));
    // 可變字型的預設粗細不明，家族名稱不算相符。
    assert_eq!(used("Vary"), None);
}

/// 損壞或惡意的字型檔只會略過或回報錯誤。
#[test]
fn hostile_font_files_never_panic() {
    let valid = font("Evil", "Evil", 0, "AB");
    let pdf = page(&simple("Evil"), "(AB)", &[]);
    let run = |bytes: Vec<u8>| {
        let folder = Folder::with(&[("evil.ttf", bytes)]);
        seen(&pdf, Some(folder.fonts())).result
    };
    assert_eq!(run(valid.clone()).ok(), Some(true));
    let mut directory = valid.clone();
    directory[4..6].fill(0xff);
    let mut collection = b"ttcf\0\x01\0\0\xff\xff\xff\xff".to_vec();
    collection.extend([0; 256]);
    for bytes in [
        Vec::new(),
        b"\0\x01".to_vec(),
        directory,
        collection,
        vec![0xff; 4096],
    ] {
        assert_eq!(run(bytes).ok(), Some(false));
    }
    for length in (0..valid.len()).step_by(37) {
        let _ = run(valid[..length].to_vec());
    }
    // 逐一改壞位元組，名稱仍可辨識時會走到繪圖。
    for at in (0..valid.len()).step_by(5) {
        for value in [0, 0x7f, 0xff] {
            let mut bytes = valid.clone();
            bytes[at] = value;
            let _ = run(bytes);
        }
    }
    // 字型內容無效時指出是哪個字型。
    let mut tables = face(&[(6, "Evil")], 0, cmap_table(1, &[0x41, 0x42]));
    tables.retain(|(tag, _)| tag != b"glyf");
    let folder = Folder::with(&[("evil.ttf", sfnt(0, &tables))]);
    let seen = seen(&pdf, Some(folder.fonts()));
    assert_eq!((seen.result.ok(), seen.blanks), (Some(false), 2));
    assert!(seen.missing[0].contains("Evil"), "{:?}", seen.missing);
}

/// 相同檔案在同一份文件只讀入一次，並計入文件池。
#[test]
fn font_files_are_charged_once_to_the_document() {
    let folder = Folder::with(&[("a.ttf", font("Some Sans", "SomeSans", 0, "AB"))]);
    let size = std::fs::metadata(folder.0.join(Path::new("a.ttf")));
    let size = usize::try_from(size.expect("字型").len()).expect("大小");
    let pdf = page(&simple("SomeSans"), "(A)", &[]);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, Parsing::default(), &cancel).expect("PDF");
    doc.use_installed_fonts(folder.fonts());
    for _ in 0..3 {
        drop(doc.read_scene(0).expect("Scene"));
        assert_eq!(doc.buffer_usage().live, size);
    }
    let limits = Parsing {
        buffers: size / 2,
        ..Parsing::default()
    };
    let mut doc = PdfDocument::open(&pdf, limits, &cancel).expect("PDF");
    doc.use_installed_fonts(folder.fonts());
    assert_eq!(doc.read_scene(0).expect_err("超過上限").code, Error::Limit);
}

/// 內嵌字型標示的粗體：有 `OS/2` 字重時以字重為準，描述子的 `ForceBold` 仍然有效。
#[test]
fn embedded_weight_takes_precedence_over_the_mac_style() {
    const FORCE_BOLD: u32 = 1 << 18;
    let bold = |weight: Option<u16>, style: u16, flags: u32| {
        let mut tables = face(&[(1, "Some Sans")], style, cmap_table(1, &[65, 66]));
        if let Some(weight) = weight {
            let mut table = vec![0; 78];
            table[4..6].copy_from_slice(&weight.to_be_bytes());
            tables.push((*b"OS/2", table));
        }
        tables.sort_by_key(|(tag, _)| *tag);
        let font = format!(
            "{} /FontDescriptor << /Type /FontDescriptor /FontName /SomeSans /Flags {} \
             /FontFile2 9 0 R >>",
            simple("SomeSans"),
            32 | flags
        );
        let pdf = page(&font, "(A)", &[stream("", &sfnt(0, &tables))]);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&pdf, Parsing::default(), &cancel).expect("PDF");
        let scene = doc.read_scene(0).expect("Scene");
        let mut styles = scene.events.iter().filter_map(|event| match event {
            crate::content::Event::Text(text) => Some(text.style.bold),
            _ => None,
        });
        styles.next().expect("文字")
    };
    for (weight, style, flags, expected) in [
        (Some(400), BOLD, 0, false),
        (Some(400), 0, 0, false),
        (Some(700), BOLD, 0, true),
        (Some(700), 0, 0, true),
        // 沒有字重，或字重為無效的零。
        (None, BOLD, 0, true),
        (None, 0, 0, false),
        (Some(0), BOLD, 0, true),
        (Some(400), 0, FORCE_BOLD, true),
    ] {
        assert_eq!(
            bold(weight, style, flags),
            expected,
            "{weight:?} {style} {flags}"
        );
    }
}
