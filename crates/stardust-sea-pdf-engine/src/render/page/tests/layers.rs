//! 選用內容圖層的預設顯示狀態。
use super::*;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const EMPTY: [u8; 4] = [0; 4];

/// 圖層為物件 8（A）與 9（B），`config` 是預設設定的內容，`property` 是資源 `/L`。
fn page(config: &str, property: &str, content: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    let layer = |name: &str| format!("<< /Type /OCG /Name ({name}) >>").into_bytes();
    let mut objects = vec![layer("A"), layer("B")];
    objects.extend_from_slice(extra);
    let resources = format!("/Properties << /L {property} >> /XObject << /X 10 0 R /Y 11 0 R >>");
    let catalog = format!("/OCProperties << /OCGs [8 0 R 9 0 R] /D << {config} >> >>");
    let form = stream(
        &format!("/Subtype /Form /BBox [0 0 16 16] /Resources << {resources} >>"),
        content.as_bytes(),
    );
    objects.push(form);
    let draw = format!("/X{} Do", objects.len() - 1);
    page_with(&draw, 16., "", [&catalog, ""], &objects)
}

/// 左下角起算的像素，或警告的說明。
fn pixels(pdf: &[u8]) -> std::result::Result<Output, String> {
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(pdf, Parsing::default(), &cancel).expect("PDF");
    let warnings = doc.read_scene(0).expect("頁面").warnings;
    if !warnings.is_empty() {
        let warnings: Vec<_> = warnings.iter().map(ToString::to_string).collect();
        return Err(warnings.join("；"));
    }
    Ok(opened(pdf, 16, PRODUCT, &cancel, |_| {}))
}

fn pixel(pdf: &[u8]) -> std::result::Result<[u8; 4], String> {
    pixels(pdf).map(|page| at(&page, 8, 8))
}

const MARKED: &str = "0 1 0 rg 0 0 16 16 re f /OC /L BDC 1 0 0 rg 0 0 16 16 re f EMC";

#[test]
fn groups_follow_the_default_configuration() {
    for (config, expected) in [
        ("", RED),
        ("/OFF [8 0 R]", GREEN),
        ("/OFF [9 0 R]", RED),
        ("/ON [8 0 R] /OFF [8 0 R]", GREEN),
        ("/BaseState /OFF", GREEN),
        ("/BaseState /OFF /ON [8 0 R]", RED),
        ("/BaseState /OFF /ON [8 0 R] /OFF [8 0 R]", GREEN),
        ("/BaseState /Unchanged", RED),
    ] {
        assert_eq!(
            pixel(&page(config, "8 0 R", MARKED, &[])),
            Ok(expected),
            "{config}"
        );
    }
    assert!(pixel(&page("/BaseState /Maybe", "8 0 R", MARKED, &[])).is_err());
}

#[test]
fn membership_policies_combine_groups() {
    let shown = |members: &str, policy: &str| {
        let dict = format!("<< /Type /OCMD /OCGs {members} {policy} >>");
        let pdf = page("/OFF [9 0 R]", "10 0 R", MARKED, &[dict.into_bytes()]);
        pixel(&pdf).map(|color| color == RED)
    };
    let both = "[8 0 R 9 0 R]";
    for (members, policy, expected) in [
        (both, "", true),
        (both, "/P /AnyOn", true),
        (both, "/P /AllOn", false),
        (both, "/P /AnyOff", true),
        (both, "/P /AllOff", false),
        ("9 0 R", "", false),
        ("[9 0 R null]", "/P /AllOff", true),
        ("8 0 R", "/P /AllOn", true),
        // 沒有有效的圖層時不影響顯示。
        ("[]", "/P /AllOff", true),
        ("[null 99 0 R]", "", true),
    ] {
        assert_eq!(shown(members, policy), Ok(expected), "{members} {policy}");
    }
    let error = shown(both, "/VE [/Not 8 0 R]").expect_err("運算式");
    assert!(error.contains("VE"), "{error}");
}

/// 隱藏內容的座標、色彩與裁切仍影響後面的內容。
#[test]
fn hidden_content_keeps_its_side_effects() {
    let off = |content: &str| pixels(&page("/OFF [8 0 R]", "8 0 R", content, &[]));
    let shown = off("/OC /L BDC 1 0 0 1 8 0 cm 1 0 0 rg 0 0 4 16 re f \
         0 0 4 8 re W n EMC 0 0 16 16 re f")
    .expect("頁面");
    assert_eq!(at(&shown, 9, 3), RED);
    assert_eq!(at(&shown, 9, 12), EMPTY);
    assert_eq!(at(&shown, 13, 3), EMPTY);
    assert_eq!(at(&shown, 3, 3), EMPTY);
    // 巢狀的可見標記仍隨外層隱藏，結束後恢復顯示。
    let nested = off("/OC /L BDC /P BMC 1 0 0 rg 0 0 8 16 re f EMC \
         /OC /L BDC 0 0 8 16 re f EMC 0 0 8 16 re f EMC 0 1 0 rg 8 0 8 16 re f")
    .expect("頁面");
    assert_eq!((at(&nested, 3, 8), at(&nested, 12, 8)), (EMPTY, GREEN));
}

#[test]
fn objects_and_annotations_can_belong_to_a_layer() {
    let form = |layer: &str| {
        stream(
            &format!("/Subtype /Form /BBox [0 0 16 16] /OC {layer}"),
            b"1 0 0 rg 0 0 16 16 re f",
        )
    };
    let image = stream(
        "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB /OC 8 0 R",
        &[255, 0, 0],
    );
    let run = |content: &str, objects: &[Vec<u8>]| {
        pixel(&page("/OFF [8 0 R]", "8 0 R", content, objects))
    };
    let forms = [form("8 0 R"), form("9 0 R")];
    assert_eq!(run("/X Do", &forms), Ok(EMPTY));
    assert_eq!(run("/Y Do", &forms), Ok(RED));
    assert_eq!(run("16 0 0 16 0 0 cm /X Do", &[image]), Ok(EMPTY));
    // 隱藏段落內的外部物件不需能夠解譯。
    let broken = [stream("/Subtype /PS", b"")];
    assert_eq!(run("/OC /L BDC /X Do EMC", &broken), Ok(EMPTY));
    assert!(run("/X Do", &broken).is_err());

    let annotated = |layer: &str| {
        let annotation = format!(
            "/Annots [<< /Subtype /Stamp /F 4 /Rect [0 0 16 16] /OC {layer} /AP << /N 10 0 R >> >>]"
        );
        let group = b"<< /Type /OCG /Name (A) >>".to_vec();
        let plain = stream(
            "/Subtype /Form /BBox [0 0 16 16]",
            b"1 0 0 rg 0 0 16 16 re f",
        );
        let catalog = "/OCProperties << /OCGs [8 0 R 9 0 R] /D << /OFF [8 0 R] >> >>";
        let objects = [group.clone(), group, plain];
        pixel(&page_with("", 16., "", [catalog, &annotation], &objects))
    };
    assert_eq!(annotated("8 0 R"), Ok(EMPTY));
    assert_eq!(annotated("9 0 R"), Ok(RED));
}
