//! 由欄位值產生的外觀。
use super::installed::{Folder, font as face};
use super::*;
use crate::content::{Event, WarningCause};

const HELV: &str = "/DA (/Helv 10 Tf 1 0 0 rg) /MK << /BC [0] /BG [.9] >>";
const FORM: &str = "/DR << /Font << /Helv 8 0 R >> >>";

/// 座標以左下角為原點。
fn at(page: &[[u8; 4]], x: usize, y: usize) -> [u8; 4] {
    page[(99 - y) * 100 + x]
}

fn helvetica() -> Vec<u8> {
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec()
}

/// 有表單的文件，頁面為 100×100 pt。物件 8 是 Helvetica，其餘由 9 起編號。
fn file(annots: &str, acro: &str, objects: &[Vec<u8>]) -> Vec<u8> {
    let catalog = format!("/AcroForm << {FORM} {acro} >>");
    let page = format!("/Annots [{annots}]");
    let mut all = vec![helvetica()];
    all.extend_from_slice(objects);
    page_with("", 100., "", [&catalog, &page], &all)
}

fn field(entries: &str) -> String {
    format!("<< /Subtype /Widget /Rect [10 10 90 40] {HELV} {entries} >>")
}

/// 畫出的文字、警告，以及是否有任何像素。
struct Drawn {
    text: String,
    warnings: Vec<String>,
    causes: Vec<WarningCause>,
    /// 沒有字形的字型數，最多十六。
    missing: usize,
    /// 現有的外觀使用未嵌入的字型時，整頁無法渲染，這裡是空的。
    pixels: Vec<[u8; 4]>,
}

fn drawn(bytes: &[u8]) -> Drawn {
    let (mut text, mut warnings, mut causes) = (String::new(), Vec::new(), Vec::new());
    let mut missing = 0;
    let pixels = opened(bytes, 100, PRODUCT, &AtomicBool::new(false), |scene| {
        for event in &scene.events {
            if let Event::Text(event) = event {
                text.push_str(&event.cluster.text);
            }
        }
        missing = scene.missing.len();
        warnings = scene.warnings.iter().map(ToString::to_string).collect();
        causes = scene
            .warnings
            .iter()
            .map(|warning| warning.cause.clone())
            .collect();
    });
    Drawn {
        text,
        warnings,
        causes,
        missing,
        pixels: pixels.unwrap_or_default(),
    }
}

/// 文字 API 取得的文字。
fn extracted(bytes: &[u8]) -> String {
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(bytes, Parsing::default(), &cancel).expect("PDF");
    let page = doc.read_text_scene(0).expect("文字");
    let texts = page.scene.events.iter().filter_map(|event| match event {
        Event::Text(text) => Some(text.cluster.text.as_str()),
        _ => None,
    });
    texts.collect()
}

fn utf16(text: &str) -> String {
    let units = text.encode_utf16().map(|unit| format!("{unit:04X}"));
    format!("<FEFF{}>", units.collect::<String>())
}

const OPTIONS: &str = "/Opt [(Alpha) [(b) (Beta)] (Gamma)]";

#[test]
fn every_kind_of_field_shows_its_value() {
    for (entries, expected) in [
        ("/FT /Tx /V (Hello)".to_owned(), "Hello"),
        ("/FT /Tx /V (a\\rb)".to_owned(), "a b"),
        ("/FT /Tx /Ff 4096 /V (one\\rtwo)".to_owned(), "onetwo"),
        ("/FT /Tx /Ff 16777216 /MaxLen 3 /V (ABCD)".to_owned(), "ABC"),
        ("/FT /Tx /Ff 8192 /V (secret)".to_owned(), "******"),
        (format!("/FT /Tx /V {}", utf16("中文")), "中文"),
        // PDFDocEncoding 的特殊字元。
        ("/FT /Tx /V (\\200\\240)".to_owned(), "•€"),
        ("/FT /Tx /V 9 0 R".to_owned(), "stream"),
        (format!("/FT /Ch /Ff 131072 /V (b) {OPTIONS}"), "Beta"),
        (format!("/FT /Ch /Ff 393216 /V (own) {OPTIONS}"), "own"),
        (format!("/FT /Ch /V (b) {OPTIONS}"), "AlphaBetaGamma"),
        (format!("/FT /Ch /TI 1 /V (b) {OPTIONS}"), "BetaGamma"),
        ("/FT /Btn /AS /On".to_owned(), "✔"),
        ("/FT /Btn /V /On".to_owned(), "✔"),
        ("/FT /Btn /Ff 32768 /AS /On".to_owned(), "●"),
        ("/FT /Btn /AS /Off".to_owned(), ""),
        ("/FT /Tx".to_owned(), ""),
    ] {
        let bytes = file(&field(&entries), "", &[stream("", b"stream")]);
        let page = drawn(&bytes);
        assert_eq!(page.text, expected, "{entries}");
        // 邊框與底色都會畫出。
        assert_eq!(at(&page.pixels, 50, 10)[3], 255, "{entries}");
        assert_eq!(
            extracted(&bytes).replace(['\n', '\r'], ""),
            expected,
            "{entries}"
        );
        // 沒有已安裝字型時，除了核取符號之外只有文字，並且要警告。
        let has_glyphs = matches!(expected, "" | "✔" | "●");
        assert_eq!(
            (page.missing == 0, page.causes),
            (has_glyphs, vec![]),
            "{entries}"
        );
        assert!(!page.warnings.concat().contains("secret"));
    }
    // 不知道哪個按鈕代表整組的值，以及按下式按鈕與簽章，都維持警告。
    for entries in [
        "/FT /Btn /Ff 32768 /V /A",
        "/FT /Btn /Ff 65536 /MK << /CA (OK) /BC [0] >>",
        "/FT /Sig /V << /Type /Sig >>",
    ] {
        let annotation = format!("<< /Subtype /Widget /Rect [10 10 90 40] {entries} >>");
        let page = drawn(&file(&annotation, "", &[]));
        assert_eq!(page.causes, [WarningCause::MissingAppearance], "{entries}");
    }
}

/// 六種符號都有輪廓，不需要已安裝字型。
#[test]
fn marks_are_drawn_without_fonts() {
    let mut seen = Vec::new();
    for (code, text) in [
        ("4", "✔"),
        ("l", "●"),
        ("8", "✘"),
        ("u", "◆"),
        ("n", "■"),
        ("H", "★"),
        // 不是符號的說明文字使用預設的符號。
        ("Yes", "✔"),
    ] {
        let annotation = format!(
            "<< /Subtype /Widget /Rect [10 10 90 90] /FT /Btn /AS /On /MK << /CA ({code}) >> \
             /DA (/ZaDb 0 Tf 0 0 1 rg) >>"
        );
        let page = drawn(&file(&annotation, "", &[]));
        assert_eq!(page.text, text);
        assert_eq!(page.warnings, Vec::<String>::new());
        let covered = page.pixels.iter().filter(|pixel| pixel[2] == 255).count();
        assert!((500..5000).contains(&covered), "{code}：{covered}");
        seen.push(page.pixels);
    }
    let default = seen.pop();
    assert!(default.is_some_and(|page| page == seen[0]));
    assert!((1..seen.len()).all(|index| !seen[..index].contains(&seen[index])));
}

/// `DA` 的字型沒有的字由替代字型顯示，並列在替代清單。
#[test]
fn missing_glyphs_come_from_the_next_font() {
    let folder = Folder::with(&[
        ("a.ttf", face("Arial", "ArialMT", 0, "AB")),
        (
            "b.ttf",
            face("Microsoft JhengHei", "MicrosoftJhengHei", 0, "中A"),
        ),
        ("c.ttf", face("Yu Gothic", "YuGothic", 0, "あ")),
    ]);
    let value = format!("/FT /Tx /V {}", utf16("A中あ龜"));
    let bytes = file(&field(&value), "", &[]);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
    doc.use_installed_fonts(folder.fonts());
    let scene = doc.read_scene(0).expect("Scene");
    let glyphs: Vec<_> = scene
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Text(text) => Some((text.cluster.text.as_str(), text.outline.is_some())),
            _ => None,
        })
        .collect();
    assert_eq!(
        glyphs,
        [("A", true), ("中", true), ("あ", true), ("龜", false)]
    );
    let mut used: Vec<_> = scene
        .substitutions
        .iter()
        .map(|used| used.installed.as_str())
        .collect();
    used.sort_unstable();
    assert_eq!(used, ["ArialMT", "MicrosoftJhengHei", "YuGothic"]);
    // 缺少的字形不使整頁失敗。
    assert!(!scene.installable);
}

fn appearance(text: &str) -> Vec<u8> {
    stream(
        "/Subtype /Form /BBox [0 0 80 30]",
        format!("/Tx BMC BT /Helv 10 Tf 3 8 Td ({text}) Tj ET EMC").as_bytes(),
    )
}

/// 可用的外觀保留，只有要求重建而且內容不同時才取代。
#[test]
fn usable_appearances_are_kept() {
    let border = stream(
        "/Subtype /Form /BBox [0 0 80 30]",
        b"0 0 1 RG 1 1 78 28 re S",
    );
    let curves = stream(
        "/Subtype /Form /BBox [0 0 80 30]",
        b"0 0 m 1 1 9 9 20 20 c f",
    );
    let choice = format!("/FT /Ch /Ff 131072 /V (b) {OPTIONS}");
    let list = format!("/FT /Ch /V (b) {OPTIONS}");
    let needs = "/NeedAppearances true";
    for (entries, form, acro, expected) in [
        ("/FT /Tx /V (new)", appearance("old"), "", "old"),
        ("/FT /Tx /V (new)", appearance("old"), needs, "new"),
        ("/FT /Tx /V (a b)", appearance("ab"), needs, "ab"),
        // 清空的值不取代現有的外觀。
        ("/FT /Tx", appearance("old"), needs, "old"),
        // 顯示的是選項文字，不是匯出值。
        (&choice, appearance("Beta"), needs, "Beta"),
        (&choice, appearance("b"), needs, "Beta"),
        (&list, appearance("x Beta x"), needs, "x Beta x"),
        (&list, appearance("Alpha"), needs, "AlphaBetaGamma"),
        // 只有邊框時補上文字，以外框表示的文字無法比對。
        ("/FT /Tx /V (new)", border.clone(), "", "new"),
        ("/FT /Tx /V (new)", curves, needs, ""),
    ] {
        let entries = format!("{entries} /AP << /N 9 0 R >>");
        let page = drawn(&file(&field(&entries), acro, &[form]));
        assert_eq!(page.text, expected, "{entries}");
        assert!(!page.causes.contains(&WarningCause::StaleAppearance));
        assert!(!page.causes.contains(&WarningCause::MissingAppearance));
    }
    // 補上文字時不再畫邊框與底色。
    let entries = "/FT /Tx /V (new) /AP << /N 9 0 R >>";
    let page = drawn(&file(&field(entries), "", &[border]));
    assert_eq!(at(&page.pixels, 80, 30), [0; 4]);
    // 值無法解讀時保留現有的外觀並警告。
    let entries = "/FT /Tx /V 5 /AP << /N 9 0 R >>";
    let page = drawn(&file(&field(entries), needs, &[appearance("old")]));
    assert_eq!(page.text, "old");
    assert!(page.causes.contains(&WarningCause::StaleAppearance));
}

/// 密碼不論由值或現有的外觀都不能出現在任何輸出。
#[test]
fn passwords_never_leave_the_file() {
    let image = stream(
        "/Subtype /Form /BBox [0 0 80 30]",
        b"q 80 0 0 30 0 0 cm BI /W 1 /H 1 /BPC 8 /CS /G ID \x00 EI Q",
    );
    let actual = stream(
        "/Subtype /Form /BBox [0 0 80 30]",
        b"/Span << /ActualText (secret) >> BDC BT /Helv 10 Tf (******) Tj ET EMC",
    );
    for (value, form, expected) in [
        ("/V (secret)", None, "******"),
        ("/V (secret)", Some(appearance("secret")), "******"),
        ("/V (secret)", Some(appearance("***")), "***"),
        ("/V (secret)", Some(image), "******"),
        ("/V (secret)", Some(actual), "******"),
        // 值已清空，外觀還留著內容。
        ("", Some(appearance("secret")), ""),
        ("/V 9 0 R", None, "******"),
    ] {
        for acro in ["", "/NeedAppearances true"] {
            let (link, object) = match &form {
                Some(form) => ("/AP << /N 9 0 R >>", form.clone()),
                None => ("", stream("", b"secret")),
            };
            let entries = format!("/FT /Tx /Ff 8192 {value} {link}");
            let bytes = file(&field(&entries), acro, &[object]);
            let page = drawn(&bytes);
            assert_eq!(page.text, expected, "{entries}");
            assert_eq!(extracted(&bytes).trim_end(), expected, "{entries}");
            assert!(!page.warnings.concat().contains("secret"));
        }
    }
    // 無法產生遮罩時也不保留。
    let entries = "/FT /Tx /Ff 8192 /V 5 /AP << /N 9 0 R >>";
    let page = drawn(&file(&field(entries), "", &[appearance("secret")]));
    assert_eq!(page.text, "");
    assert_eq!(page.causes, [WarningCause::MissingAppearance]);
}

/// 樣式由上層欄位與表單繼承，註解本身的優先。
#[test]
fn attributes_are_inherited() {
    let kid = "<< /Subtype /Widget /Rect [10 10 90 40] /Parent 9 0 R >>";
    let parent = b"<< /FT /Tx /V (AB) /Q 2 /Parent 10 0 R >>".to_vec();
    let top = b"<< /DA (/Helv 20 Tf 0 1 0 rg) /Q 1 >>".to_vec();
    let style = |bytes: &[u8]| {
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(bytes, Parsing::default(), &cancel).expect("PDF");
        let scene = doc.read_scene(0).expect("Scene");
        let found = scene.events.iter().find_map(|event| match event {
            Event::Text(text) => Some((text.font_size, text.fill, text.origin[0])),
            _ => None,
        });
        found.expect("文字")
    };
    let (size, fill, x) = style(&file(kid, "/DA (/Helv 5 Tf)", &[parent, top]));
    assert!((size - 20.).abs() < 1e-6 && x > 55., "{size} {x}");
    assert_eq!(fill, [0., 1., 0.]);
    let bare = b"<< /FT /Tx /V (AB) >>".to_vec();
    let (size, fill, x) = style(&file(kid, "/DA (0 0 1 rg /Helv 5 Tf) /Q 1", &[bare]));
    assert!(
        (size - 5.).abs() < 1e-6 && (45. ..50.).contains(&x),
        "{size} {x}"
    );
    assert_eq!(fill, [0., 0., 1.]);
}

/// 損壞的屬性使用預設值，其他欄位與頁面不受影響。
#[test]
fn damaged_attributes_use_defaults() {
    let big = "9".repeat(18);
    for entries in [
        "/DA (/Helv Tf \\( rg)".to_owned(),
        "/DA (/Nope 10 Tf 1 2 3 4 5 rg)".to_owned(),
        "/DA 5 /Q (x) /MK [1] /BS 7 /Border [1]".to_owned(),
        "/MK << /BC [1 2] /BG (x) /R 45 /CA 3 >> /BS << /W -5 /S /D /D [0 0] >>".to_owned(),
        format!("/BS << /W 1 /S /D /D [{big} -1] >> /Q {big}"),
        "/Ff 16777216 /MaxLen 99999999999".to_owned(),
        "/Ff 16777216 /MaxLen -3".to_owned(),
        format!("/DA (/Helv {big} Tf)"),
        "/DA (/Helv 0.00001 Tf)".to_owned(),
    ] {
        // 前面的項目優先，去掉預設的樣式。
        let annotation =
            format!("<< /Subtype /Widget /Rect [10 10 90 40] /FT /Tx /V (AB) {entries} >>");
        let page = drawn(&file(&annotation, "", &[]));
        assert_eq!(page.text, "AB", "{entries}");
    }
    for entries in [
        "/Opt 5",
        "/Opt [[(a)] 3]",
        "/Opt [(a) (b)] /I [-1 9 (x)] /TI -4",
        "/Opt [(a) (b)] /TI 99",
    ] {
        let page = drawn(&file(&field(&format!("/FT /Ch /V (a) {entries}")), "", &[]));
        assert_eq!(at(&page.pixels, 50, 10)[3], 255, "{entries}");
    }
    // 沒有面積、極小與極大的矩形。
    for rect in ["10 10 10 40", "10 10 10.0001 40", "-9999999 0 9999999 50"] {
        let annotation = format!("<< /Subtype /Widget /FT /Tx /V (AB) /Rect [{rect}] {HELV} >>");
        drawn(&file(&annotation, "", &[]));
    }
}

/// 欄位值、選項與整頁的字數都有上限，超過時只影響欄位。
#[test]
fn generated_content_is_bounded() {
    let long = stream("", "word ".repeat(40_000).as_bytes());
    let many = format!("/Opt [{}]", "(option) ".repeat(20_000));
    let text = "<< /Subtype /Widget /Rect [10 10 90 90] /FT /Tx /Ff 4096 /V 9 0 R \
                /DA (/Helv 1 Tf) >>";
    let list = field(&format!("/FT /Ch {many}")).into_bytes();
    let page = drawn(&file(&format!("{text} 10 0 R"), "", &[long.clone(), list]));
    let count = page.text.len();
    assert!((1000..65_536).contains(&count), "{count}");
    // 重複的欄位用盡整頁的額度之後改為警告。
    let line = field("/FT /Tx /V 9 0 R");
    let page = drawn(&file(&line.repeat(8), "", std::slice::from_ref(&long)));
    assert!(page.causes.contains(&WarningCause::MissingAppearance));
    // 大量不同的字。
    let characters = (0x4E00..0x7E00_u16).flat_map(u16::to_be_bytes);
    let value: Vec<u8> = [0xFE, 0xFF].into_iter().chain(characters).collect();
    let page = drawn(&file(text, "", &[stream("", &value)]));
    let count = page.text.chars().count();
    assert!((1..=4000).contains(&count), "{count} {:?}", page.warnings);
    let bytes = file(&line, "", &[long]);
    let result = opened(&bytes, 100, PRODUCT, &AtomicBool::new(true), |_| {});
    assert_eq!(result.expect_err("已取消").0, Error::Cancelled);
}
