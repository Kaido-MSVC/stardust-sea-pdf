//! 以已安裝的一般字型合成粗體。

use std::sync::Arc;

use super::installed::{BOLD, Folder, ITALIC, font, page, weighted};
use super::*;
use crate::InstalledFonts;
use crate::content::{Event, PathSegment};

const OTF: &[u8] = include_bytes!("../../../../tests/fixtures/p3-font/test.otf");
const FORCE_BOLD: u32 = 1 << 18;

/// 一個字的結果。
#[derive(Debug, PartialEq)]
struct Drawn {
    installed: String,
    synthetic: bool,
    /// 輪廓的左、下、右、上，單位為千分之一字身。
    bounds: [f64; 4],
    advance: f64,
}

/// 畫出第一個字。找不到字型時為 `None`。
fn drawn(
    font: &str,
    text: &str,
    objects: &[Vec<u8>],
    fonts: &Arc<InstalledFonts>,
) -> Option<Drawn> {
    let cancel = AtomicBool::new(false);
    let pdf = page(font, text, objects);
    let mut doc = PdfDocument::open(&pdf, Parsing::default(), &cancel).expect("PDF");
    doc.use_installed_fonts(Arc::clone(fonts));
    let scene = doc.read_scene(0).expect("Scene");
    let used = scene.substitutions.first()?;
    let text = scene.events.iter().find_map(|event| match event {
        Event::Text(text) => Some(text),
        _ => None,
    })?;
    let outline = text.outline.as_ref()?;
    let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for segment in outline.segments() {
        let points = match segment {
            PathSegment::Move(point) | PathSegment::Line(point) => vec![*point],
            PathSegment::Cubic(points) => points.to_vec(),
            PathSegment::Close => Vec::new(),
        };
        for point in points {
            for axis in 0..2 {
                let value = point[axis] * 1000. / outline.units_per_em;
                bounds[axis] = bounds[axis].min(value);
                bounds[axis + 2] = bounds[axis + 2].max(value);
            }
        }
    }
    Some(Drawn {
        installed: used.installed.clone(),
        synthetic: used.synthetic_bold,
        bounds,
        advance: text.cluster.advance_pt,
    })
}

fn simple(name: &str, descriptor: &str) -> String {
    format!(
        "/Subtype /TrueType /BaseFont /{name} /Encoding /WinAnsiEncoding /FirstChar 65 \
         /LastChar 65 /Widths [500] {descriptor}"
    )
}

fn descriptor(flags: u32, weight: u32) -> String {
    format!(
        "/FontDescriptor << /Type /FontDescriptor /FontName /Any /Flags {} /FontWeight {weight} >>",
        32 | flags
    )
}

#[test]
fn missing_bold_names_fall_back_to_the_regular_face() {
    let folder = Folder::with(&[
        ("a.ttf", font("Some Sans", "SomeSans-Regular", 0, "A")),
        ("b.ttf", font("Real Sans", "RealSans-Regular", 0, "A")),
        ("c.ttf", font("Real Sans", "RealSans-Bd", BOLD, "A")),
        ("d.ttf", font("Lean Sans", "LeanSans-It", ITALIC, "A")),
        ("e.ttf", font("標楷體", "Kai", 0, "A")),
        ("f.ttf", font("PMingLiU", "Ming", 0, "A")),
        ("g.ttf", font("Arial", "ArialMT", 0, "A")),
        ("h.ttf", font("Arial", "Arial-BoldMT", BOLD, "A")),
    ]);
    let fonts = folder.fonts();
    for (name, expected) in [
        ("SomeSans", Some(("SomeSans-Regular", false))),
        ("SomeSans,Bold", Some(("SomeSans-Regular", true))),
        ("ABCDEF+SomeSans,Bold", Some(("SomeSans-Regular", true))),
        // 有真正的粗體時不合成。
        ("RealSans,Bold", Some(("RealSans-Bd", false))),
        ("Helvetica,Bold", Some(("Arial-BoldMT", false))),
        // 粗斜體只由斜體合成，斜體不合成。
        ("LeanSans,BoldItalic", Some(("LeanSans-It", true))),
        ("SomeSans,BoldItalic", None),
        ("SomeSans,Italic", None),
        ("LeanSans,Bold", None),
        ("Unknown,Bold", None),
        // 字尾在 Big5 與別名比對之前去掉。
        ("#BC#D0#B7#A2#C5#E9,Bold", Some(("Kai", true))),
        ("#E6#A8#99#E6#A5#B7#E9#AB#94,Bold", Some(("Kai", true))),
        ("DFKai-SB,Bold", Some(("Kai", true))),
        ("PMingLiU,Bold", Some(("Ming", true))),
        ("#B7s#B2#D3#A9#FA#C5#E9,Bold", Some(("Ming", true))),
    ] {
        let found = drawn(&simple(name, ""), "(A)", &[], &fonts);
        let found = found.as_ref();
        let found = found.map(|drawn| (drawn.installed.as_str(), drawn.synthetic));
        assert_eq!(found, expected, "{name}");
    }
    // 別名與字尾一起比對時，也先使用真正的粗體。
    let real = Folder::with(&[
        ("a.ttf", font("DFKai-SB", "Kai", 0, "A")),
        ("b.ttf", font("DFKai-SB", "KaiBd", BOLD, "A")),
    ]);
    let name = simple("#BC#D0#B7#A2#C5#E9,Bold", "");
    let found = drawn(&name, "(A)", &[], &real.fonts()).expect("字型");
    assert_eq!(
        (found.installed.as_str(), found.synthetic),
        ("KaiBd", false)
    );
}

#[test]
fn declared_weight_applies_only_to_lighter_faces() {
    let folder = Folder::with(&[
        ("a.ttf", weighted(FONT, "Light", 400)),
        ("b.ttf", weighted(FONT, "Heavy", 700)),
        ("c.ttf", weighted(FONT, "Some-Bold", 400)),
        ("d.ttf", font("Mac", "Mac", BOLD, "A")),
    ]);
    let fonts = folder.fonts();
    for (name, flags, weight, expected) in [
        ("Light", 0, 400, false),
        ("Light", FORCE_BOLD, 400, true),
        ("Light", 0, 600, true),
        ("Light", 0, 599, false),
        ("Heavy", FORCE_BOLD, 700, false),
        // 名稱已指定粗體，而且完全相符。
        ("Some-Bold", FORCE_BOLD, 700, false),
        ("Mac", FORCE_BOLD, 700, false),
        ("Heavy,Bold", 0, 400, false),
    ] {
        let font = simple(name, &descriptor(flags, weight));
        let found = drawn(&font, "(A)", &[], &fonts).expect(name);
        assert_eq!(found.synthetic, expected, "{name} {flags} {weight}");
    }
}

/// 兩側加粗相同的量，字寬不變。TrueType 與 CFF 結果一致。
#[test]
fn both_outline_formats_grow_evenly_and_keep_the_advance() {
    for source in [FONT, OTF] {
        let folder = Folder::with(&[("a.ttf", weighted(source, "Some", 400))]);
        let fonts = folder.fonts();
        let find = |name: &str| drawn(&simple(name, ""), "(A)", &[], &fonts).expect("字型");
        let (plain, bold) = (find("Some"), find("Some,Bold"));
        assert!(!plain.synthetic && bold.synthetic);
        assert!((plain.advance - bold.advance).abs() < 1e-9);
        // 輪廓的下緣與右緣是直邊，位移恰為加粗量。
        let below = plain.bounds[1] - bold.bounds[1];
        let right = bold.bounds[2] - plain.bounds[2];
        assert!(below > 5. && below < 20., "{plain:?} {bold:?}");
        assert!((below - right).abs() < 1e-6, "{plain:?} {bold:?}");
    }
}

/// 複合字型沿用相同的規則。內嵌字型不受影響。
#[test]
fn composite_fonts_are_emboldened_but_embedded_ones_are_not() {
    let folder = Folder::with(&[("a.ttf", font("標楷體", "Kai", 0, "漢"))]);
    let composite = "/Subtype /Type0 /BaseFont /#BC#D0#B7#A2#C5#E9,Bold /Encoding /ETen-B5-H \
        /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Any /CIDSystemInfo \
        << /Registry (Adobe) /Ordering (CNS1) /Supplement 0 >> >>]";
    let found = drawn(composite, "<BA7E>", &[], &folder.fonts()).expect("字型");
    assert!(found.synthetic && found.installed == "Kai");

    let bounds = |flags: u32| {
        let font = simple(
            "Some,Bold",
            &format!("/FontDescriptor << /Type /FontDescriptor /Flags {flags} /FontFile2 9 0 R >>"),
        );
        let program = stream("", &weighted(FONT, "Some", 400));
        let cancel = AtomicBool::new(false);
        let pdf = page(&font, "(A)", &[program]);
        let mut doc = PdfDocument::open(&pdf, Parsing::default(), &cancel).expect("PDF");
        doc.use_installed_fonts(folder.fonts());
        let scene = doc.read_scene(0).expect("Scene");
        assert_eq!(scene.substitutions.len(), 0);
        scene.events.iter().find_map(|event| match event {
            Event::Text(text) => Some(text.outline.as_ref()?.segments().to_vec()),
            _ => None,
        })
    };
    assert_eq!(bounds(32), bounds(32 | FORCE_BOLD));
}
