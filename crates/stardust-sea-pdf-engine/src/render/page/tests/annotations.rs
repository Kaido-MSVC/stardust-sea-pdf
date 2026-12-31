//! 註解與表單欄位的外觀。頁面為 16×16 pt，每點一像素，裝置座標的 y 向下。
use super::*;
use crate::content::{AnnotationKind, Warning, WarningCause};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const CLEAR: [u8; 4] = [0; 4];

fn at(page: &[[u8; 4]], x: usize, y: usize) -> [u8; 4] {
    page[y * 16 + x]
}

/// 有 `annots` 與 `AcroForm` 的文件。物件由 8 起編號。
fn file(annots: &str, acro: &str, page: &str, objects: &[Vec<u8>]) -> Vec<u8> {
    let catalog = format!("/AcroForm << {acro} >>");
    let page = format!("/Annots [{annots}] {page}");
    page_with("", 16., "", [&catalog, &page], objects)
}

fn scene(bytes: &[u8]) -> std::result::Result<Scene, Error> {
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(bytes, Parsing::default(), &cancel).expect("PDF");
    doc.read_scene(0).map_err(|error| error.code)
}

/// 渲染結果與警告。
fn show(annots: &str, acro: &str, page: &str, objects: &[Vec<u8>]) -> (Vec<[u8; 4]>, Vec<Warning>) {
    let bytes = file(annots, acro, page, objects);
    let mut warnings = Vec::new();
    let pixels = opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |scene| {
        warnings.clone_from(&scene.warnings);
    });
    (pixels.expect("渲染"), warnings)
}

/// 註解的警告，都有類型與次數。
fn summary(warnings: &[Warning]) -> Vec<(WarningCause, AnnotationKind, usize)> {
    warnings
        .iter()
        .map(|warning| {
            let kind = warning.kind.expect("註解的類型");
            (warning.cause.clone(), kind, warning.count.expect("次數"))
        })
        .collect()
}

/// 塗滿 `BBox` 的表單。
fn fill(bbox: &str, entries: &str, color: &str) -> Vec<u8> {
    stream(
        &format!("/Type /XObject /Subtype /Form /BBox [{bbox}] {entries}"),
        format!("{color} rg -99 -99 999 999 re f").as_bytes(),
    )
}

/// 有顏色的像素範圍 `[左, 上, 右, 下]`，不含右與下。
fn extent(pixels: &[[u8; 4]]) -> [usize; 4] {
    let mut extent = [16, 16, 0, 0];
    for (index, _) in pixels.iter().enumerate().filter(|(_, p)| p[3] > 0) {
        let (x, y) = (index % 16, index / 16);
        extent = [
            extent[0].min(x),
            extent[1].min(y),
            extent[2].max(x + 1),
            extent[3].max(y + 1),
        ];
    }
    extent
}

#[test]
fn appearances_are_fitted_to_the_rectangle_in_page_order() {
    let first = fill("0 0 2 1", "", "1 0 0");
    let annotation =
        |rect: &str, id: u8| format!("<< /Subtype /Stamp /Rect [{rect}] /AP << /N {id} 0 R >> >>");
    // 矩形的對角順序不拘，內容依比例放大。
    let (page, warnings) = show(
        &annotation("12 8 4 4", 8),
        "",
        "",
        std::slice::from_ref(&first),
    );
    assert_eq!(extent(&page), [4, 8, 12, 12]);
    assert_eq!(warnings, []);
    // Matrix 將 BBox 轉 90 度，對應的是轉換後的外接矩形。
    let turned = stream(
        "/Subtype /Form /BBox [0 0 4 2] /Matrix [0 1 -1 0 7 7]",
        b"1 0 0 rg 0 0 1 2 re f",
    );
    let (page, _) = show(&annotation("4 4 8 12", 8), "", "", &[turned]);
    assert_eq!(extent(&page), [4, 10, 8, 12]);
    // 後面的註解蓋在前面的上方。
    let both = format!("{} {}", annotation("0 0 8 8", 8), annotation("4 0 16 8", 9));
    let (page, _) = show(&both, "", "", &[first, fill("0 0 1 1", "", "0 1 0")]);
    assert_eq!((at(&page, 3, 12), at(&page, 4, 12)), (RED, GREEN));
}

#[test]
fn page_rotation_applies_unless_the_annotation_opts_out() {
    let annotation = |flags: u8| {
        format!("<< /Subtype /Stamp /F {flags} /Rect [2 10 6 12] /AP << /N 8 0 R >> >>")
    };
    let form = fill("0 0 4 2", "", "1 0 0");
    // 順時針 90 度：來源 (x, y) 落在裝置 (y, x)。
    let (page, _) = show(
        &annotation(4),
        "",
        "/Rotate 90",
        std::slice::from_ref(&form),
    );
    assert_eq!(extent(&page), [10, 2, 12, 6]);
    // NoRotate 保持直立，左上角 (2, 12) 不動。
    let (page, _) = show(
        &annotation(20),
        "",
        "/Rotate 90",
        std::slice::from_ref(&form),
    );
    assert_eq!(extent(&page), [12, 2, 16, 4]);
    let (page, _) = show(&annotation(20), "", "/Rotate 180", &[form]);
    assert_eq!(extent(&page), [14, 12, 16, 14]);
}

#[test]
fn buttons_follow_the_appearance_state() {
    let objects = [fill("0 0 1 1", "", "1 0 0"), fill("0 0 1 1", "", "0 1 0")];
    let button = |entries: &str, states: &str| {
        let annotation = format!(
            "<< /Subtype /Widget /FT /Btn /Rect [0 0 8 8] {entries} /AP << /N << {states} >> >> >>"
        );
        let (page, warnings) = show(&annotation, "", "", &objects);
        (at(&page, 4, 12), summary(&warnings))
    };
    let both = "/Yes 8 0 R /Off 9 0 R";
    assert_eq!(button("/AS /Yes", both), (RED, vec![]));
    assert_eq!(button("/AS /Off", both), (GREEN, vec![]));
    assert_eq!(button("/AS /Off /V /Yes", both), (GREEN, vec![]));
    // 沒有 AS 時依欄位值，兩者皆無則為 Off。
    assert_eq!(button("/V /Yes", both), (RED, vec![]));
    assert_eq!(button("", both), (GREEN, vec![]));
    // 沒有 Off 的外觀代表空白。
    assert_eq!(button("/AS /Off", "/Yes 8 0 R"), (CLEAR, vec![]));
    // 沒有對應的外觀時產生黑色的勾號。
    let mark = button("/AS /On", "/Yes 8 0 R");
    assert_eq!((mark.0[0], mark.1), (0, vec![]));
}

/// 單選鈕的種類與值寫在上層欄位，每個選項各有狀態。
#[test]
fn radio_groups_inherit_from_the_parent_field() {
    let kid = |x: u8, state: &str| {
        format!(
            "<< /Subtype /Widget /Parent 10 0 R /Rect [{x} 0 {} 8] /AS /{state} \
             /AP << /N << /{} 8 0 R >> >> >>",
            x + 8,
            if x == 0 { "A" } else { "B" },
        )
    };
    let objects = [
        fill("0 0 1 1", "", "1 0 0"),
        b"null".to_vec(),
        b"<< /FT /Btn /Ff 32768 /V /B >>".to_vec(),
    ];
    let annots = format!("{} {}", kid(0, "Off"), kid(8, "B"));
    let (page, warnings) = show(&annots, "", "", &objects);
    assert_eq!((at(&page, 4, 12), at(&page, 12, 12)), (CLEAR, RED));
    assert_eq!(warnings, []);
}

#[test]
fn hidden_annotations_and_popups_are_skipped_silently() {
    for entries in [
        "/Subtype /Widget /FT /Tx /V (x) /F 2",
        "/Subtype /Stamp /F 32",
        "/Subtype /Popup",
        "/Subtype /Unknown /F 1",
        "/Subtype /Link",
        // 沒有值也沒有裝飾的欄位本來就看不見。
        "/Subtype /Widget /FT /Tx",
        "/Subtype /Widget /FT /Tx /V ()",
        "/Subtype /Widget /FT /Btn /AS /Off /MK << /CA (4) >>",
        "/Subtype /Widget /FT /Ch /MK << /BG [] >>",
    ] {
        let (page, warnings) = show(&format!("<< {entries} /Rect [0 0 8 8] >>"), "", "", &[]);
        assert_eq!((extent(&page), warnings.len()), ([16, 16, 0, 0], 0));
    }
    let appearance = "/AP << /N 8 0 R >>";
    let form = [fill("0 0 1 1", "", "1 0 0")];
    for (entries, seen) in [("/F 2", false), ("/F 32", false), ("/F 4", true)] {
        let annotation = format!("<< /Subtype /Stamp {entries} /Rect [0 0 8 8] {appearance} >>");
        let (page, warnings) = show(&annotation, "", "", &form);
        assert_eq!((at(&page, 4, 12) == RED, warnings.len()), (seen, 0));
    }
}

#[test]
fn visible_content_without_an_appearance_is_reported() {
    let text = AnnotationKind::TextField;
    for (entries, kind) in [
        // 值的種類不正確，無法產生外觀。
        ("/Subtype /Widget /FT /Tx /V 5", text),
        (
            "/Subtype /Widget /FT /Ch /V << >>",
            AnnotationKind::ChoiceField,
        ),
        (
            "/Subtype /Widget /FT /Btn /Ff 65536 /MK << /CA (OK) >>",
            AnnotationKind::ButtonField,
        ),
        (
            "/Subtype /FreeText /Contents (secret)",
            AnnotationKind::FreeText,
        ),
        ("/Subtype /Highlight", AnnotationKind::Highlight),
        ("/Subtype /Ink /AP << >>", AnnotationKind::Ink),
        ("/Subtype /Stamp /AP << /N 99 0 R >>", AnnotationKind::Stamp),
    ] {
        let annotation = format!("<< {entries} /Rect [0 0 8 8] >>");
        let (_, warnings) = show(&format!("{annotation} {annotation}"), "", "", &[]);
        let expected = vec![(WarningCause::MissingAppearance, kind, 2)];
        assert_eq!(summary(&warnings), expected, "{entries}");
        assert!(!warnings[0].to_string().contains("secret"));
    }
    // 頁面之外看不到，不必告知。
    let outside = "<< /Subtype /FreeText /Rect [20 20 30 30] >>";
    assert_eq!(show(outside, "", "", &[]).1, []);
}

/// 欄位有值但外觀沒有文字，或文件要求重建外觀而內容不同。
#[test]
fn field_values_are_compared_with_the_drawn_text() {
    let unicode = stream(
        "",
        b"1 begincodespacerange <0000> <ffff> endcodespacerange \
          1 beginbfchar <0001> <0041> endbfchar",
    );
    let objects = [
        stream(
            "/Subtype /Form /BBox [0 0 8 8] /Resources << /Font << /F 9 0 R >> >>",
            b"/Tx BMC BT /F 8 Tf <0001> Tj ET EMC",
        ),
        b"<< /Type /Font /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H \
          /DescendantFonts [6 0 R] /ToUnicode 10 0 R >>"
            .to_vec(),
        unicode,
        fill("0 0 8 8", "", "1 0 0"),
    ];
    let field = |value: &str, form: u8, acro: &str| {
        let annotation = format!(
            "<< /Subtype /Widget /FT /Tx /V {value} /Rect [0 0 8 8] /AP << /N {form} 0 R >> >>"
        );
        summary(&show(&annotation, acro, "", &objects).1)
    };
    let warning = |cause| vec![(cause, AnnotationKind::TextField, 1)];
    let needs = "/NeedAppearances true";
    assert_eq!(field("(A)", 8, ""), []);
    assert_eq!(field("(B)", 8, ""), []);
    assert_eq!(field("(A)", 8, needs), []);
    assert_eq!(field("<FEFF0041000D>", 8, needs), []);
    // 無法解讀的值不能取代現有的外觀。
    assert_eq!(field("5", 8, needs), warning(WarningCause::StaleAppearance));
    assert_eq!(field("5", 11, ""), warning(WarningCause::MissingAppearance));
}

/// 損壞的外觀不影響頁面與其他註解。外觀內的瑕疵只略過該處，完全無法讀取時才不畫。
#[test]
fn broken_appearances_are_reported() {
    let broken = |entries: &str, content: &[u8]| {
        stream(
            &format!("/Subtype /Form /BBox [0 0 1 1] {entries}"),
            content,
        )
    };
    let objects = [
        fill("0 0 1 1", "", "1 0 0"),
        // 物件 9 執行自己。
        broken(
            "/Resources << /XObject << /Me 9 0 R >> >>",
            b"0 1 0 rg 0 0 1 1 re f /Me Do",
        ),
        broken(
            "/Resources << /ExtGState << /G << /SMask << /S /Luminosity /G 8 0 R >> >> >> >>",
            b"/G gs 0 1 0 rg 0 0 1 1 re f Q",
        ),
        broken("", b"0 1 0 rg 0 0 1 1 re f magic"),
        broken("/Filter /JPXDecode", b""),
    ];
    let stamp = |x: u8, id: u8| {
        format!(
            "<< /Subtype /Stamp /Rect [{x} 0 {} 4] /AP << /N {id} 0 R >> >>",
            x + 4
        )
    };
    let annots = [(0, 9), (4, 10), (0, 11), (0, 12), (8, 8)].map(|(x, id)| stamp(x, id));
    let (page, warnings) = show(&annots.join(" "), "", "", &objects);
    assert_eq!(extent(&page), [0, 12, 12, 16]);
    assert_eq!(at(&page, 9, 13), RED);
    let broken = WarningCause::BrokenAppearance;
    let causes: Vec<_> = warnings
        .iter()
        .map(|w| (w.cause.clone(), w.feature.as_deref(), w.kind, w.count))
        .collect();
    assert_eq!(
        causes,
        [
            (
                WarningCause::SkippedContent,
                Some("運算子 Do"),
                None,
                Some(1)
            ),
            (
                WarningCause::SkippedContent,
                Some("不認得的運算子"),
                None,
                Some(1)
            ),
            (
                broken.clone(),
                Some("串流濾鏡 JPXDecode"),
                Some(AnnotationKind::Stamp),
                Some(1)
            ),
        ]
    );
    // Parent 循環。
    let cyclic = "<< /Subtype /Widget /Parent 8 0 R /Rect [0 0 8 8] >>";
    let (_, warnings) = show(cyclic, "", "", &[b"<< /Parent 8 0 R >>".to_vec()]);
    assert_eq!(
        summary(&warnings),
        [(broken.clone(), AnnotationKind::Field, 1)]
    );
    // Annots 本身不是陣列，或項目不是字典。
    let bytes = page_with("", 16., "", ["", "/Annots 5"], &[]);
    let kinds = |bytes: &[u8]| summary(&scene(bytes).expect("Scene").warnings);
    assert_eq!(kinds(&bytes), [(broken.clone(), AnnotationKind::Other, 1)]);
    let bytes = file("7 null 99 0 R", "", "", &[]);
    assert_eq!(kinds(&bytes), [(broken, AnnotationKind::Other, 1)]);
}

/// 資源上限與取消仍會停止整頁。
#[test]
fn limits_and_unavailable_glyphs_still_stop_the_page() {
    let deep: Vec<_> = (0..40)
        .map(|index| {
            stream(
                &format!(
                    "/Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /N {} 0 R >> >>",
                    index + 9
                ),
                b"/N Do",
            )
        })
        .collect();
    let stamp = "<< /Subtype /Stamp /Rect [0 0 8 8] /AP << /N 8 0 R >> >>";
    let bytes = file(stamp, "", "", &deep);
    assert_eq!(scene(&bytes).expect_err("超過巢狀上限"), Error::Limit);
    // 缺少字形時整頁拒絕，與頁面內容相同。
    let form = stream(
        "/Subtype /Form /BBox [0 0 8 8] /Resources << /Font << /H << /Type /Font \
         /Subtype /TrueType /BaseFont /Absent /FirstChar 65 /LastChar 65 /Widths [500] >> >> >>",
        b"BT /H 8 Tf (A) Tj ET",
    );
    let bytes = file(stamp, "", "", &[form]);
    let result = opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |scene| {
        assert_eq!(scene.missing, ["未嵌入的字型 Absent"]);
    });
    assert_eq!(result.expect_err("缺少字形").0, Error::Unsupported);
}

/// 外觀沒有資源時使用 `AcroForm` 的 DR。
#[test]
fn fields_fall_back_to_the_form_resources() {
    let form = stream(
        "/Subtype /Form /BBox [0 0 8 8]",
        b"1 0 0 rg BT /Dr 8 Tf <0001> Tj ET",
    );
    let annotation = "<< /Subtype /Widget /FT /Tx /Rect [0 0 8 8] /AP << /N 8 0 R >> >>";
    let resources = "/DR << /Font << /Dr 5 0 R >> >>";
    let (page, warnings) = show(annotation, resources, "", std::slice::from_ref(&form));
    assert_eq!(warnings, []);
    assert!(page.iter().any(|pixel| pixel[3] > 0));
    assert_eq!(show(annotation, "", "", &[form]).1.len(), 1);
}
