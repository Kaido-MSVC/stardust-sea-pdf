//! 漸層、重複圖樣、透明群組、軟遮罩與混合模式。頁面為 16×16 pt，每點一像素。
use super::*;

const RAMP: &str = "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >>";

fn show(content: &str, extra: &str, objects: &[Vec<u8>]) -> Output {
    let bytes = resourced(content, 16., extra, objects);
    opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |_| {})
}

/// 解析失敗的代碼。
fn refused(content: &str, extra: &str, objects: &[Vec<u8>]) -> Error {
    let bytes = resourced(content, 16., extra, objects);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
    doc.read_scene(0).expect_err("應拒絕").code
}

/// 照常輸出時附上的警告。
fn damaged(content: &str, extra: &str, objects: &[Vec<u8>]) -> String {
    warned(&resourced(content, 16., extra, objects))
}

fn near(actual: [u8; 4], expected: [u8; 4], what: &str) {
    let close = actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1);
    assert!(close, "{what}: {actual:?} 不是 {expected:?}");
}

fn object(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

fn form(entries: &str, content: &str) -> Vec<u8> {
    let head = format!("/Type /XObject /Subtype /Form /BBox [0 0 16 16] {entries}");
    stream(&head, content.as_bytes())
}

/// 位置 `at` 的漸層顏色。
fn ramp(at: f64) -> [u8; 4] {
    let level = |v: f64| crate::color::quantize(v * 255., 255);
    [level(1. - at), 0, level(at), 255]
}

#[test]
fn axial_shadings_follow_extend_box_and_matrix() {
    let shading = |extra: &str| {
        format!(
            "/Shading << /S << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [4 0 12 0] {RAMP} \
             {extra} >> >>"
        )
    };
    let page = show("/S sh", &shading(""), &[]);
    assert_eq!((at(&page, 3, 8), at(&page, 12, 8)), ([0; 4], [0; 4]));
    for x in 4..12_u8 {
        let expected = ramp((f64::from(x) + 0.5 - 4.) / 8.);
        near(at(&page, x.into(), 8), expected, "漸層");
    }
    let page = show("/S sh", &shading("/Extend [true false]"), &[]);
    assert_eq!((at(&page, 0, 8), at(&page, 13, 8)), (ramp(0.), [0; 4]));
    // sh 不套用背景色，外框以漸層座標表示。
    let page = show(
        "0 1 -1 0 16 0 cm /S sh",
        &shading("/Extend [true true] /Background [0 1 0] /BBox [0 2 16 6]"),
        &[],
    );
    assert_eq!(at(&page, 8, 2), [0; 4]);
    assert_eq!((at(&page, 12, 1), at(&page, 12, 14)), (ramp(0.), ramp(1.)));
    // 分段函式的接點左右各屬一段。
    let stitched = "/Shading << /S << /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 16 0] \
        /Function << /FunctionType 3 /Domain [0 1] /Bounds [.5] /Encode [0 1 0 1] /Functions [ \
        << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [0] /N 1 >> \
        << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [1] /N 1 >> ] >> >> >>";
    let page = show("/S sh", stitched, &[]);
    assert_eq!((at(&page, 7, 8)[0], at(&page, 8, 8)[0]), (0, 255));
}

#[test]
fn radial_shadings_pick_the_larger_circle() {
    let shading = |coordinates: &str, extra: &str| {
        format!(
            "/Shading << /S << /ShadingType 3 /ColorSpace /DeviceRGB /Coords [{coordinates}] \
             {RAMP} {extra} >> >>"
        )
    };
    let page = show("/S sh", &shading("8 8 0 8 8 6", ""), &[]);
    for (x, y) in [(8_u8, 8_u8), (11, 8), (5, 10)] {
        let (dx, dy) = (f64::from(x) - 7.5, f64::from(y) - 7.5);
        near(
            at(&page, x.into(), y.into()),
            ramp(dx.hypot(dy) / 6.),
            "同心圓",
        );
    }
    assert_eq!(at(&page, 0, 0), [0; 4]);
    // 向外延伸填滿整頁，向內延伸填滿起始圓。
    let page = show("/S sh", &shading("8 8 3 8 8 6", "/Extend [true true]"), &[]);
    assert_eq!((at(&page, 0, 0), at(&page, 8, 8)), (ramp(1.), ramp(0.)));
    let page = show("/S sh", &shading("8 8 3 8 8 6", ""), &[]);
    assert_eq!(at(&page, 8, 8), [0; 4]);
    // 半徑相同時是一條帶子，圓錐之外沒有顏色。
    let page = show("/S sh", &shading("4 8 3 12 8 3", ""), &[]);
    assert_eq!(at(&page, 8, 1), [0; 4]);
    assert_eq!(at(&page, 8, 8)[3], 255);
    let page = show(
        "/S sh",
        &shading("4 8 0 12 8 3", "/Extend [true true]"),
        &[],
    );
    assert_eq!(at(&page, 1, 8), [0; 4]);
}

/// 漸層圖樣用於填色、描邊與文字。矩陣以頁面為準，不受 `cm` 影響。
#[test]
fn shading_patterns_paint_fills_strokes_and_text() {
    let extra = format!("/Pattern << /P 8 0 R >> /ColorSpace << /C /Pattern >> /X << {RAMP} >>");
    let pattern = object(&format!(
        "<< /PatternType 2 /Matrix [16 0 0 16 0 0] /Shading << /ShadingType 2 /ColorSpace \
         /DeviceRGB /Coords [0 0 1 0] /Background [0 1 0] {RAMP} >> >>"
    ));
    let objects = [pattern];
    let expected = |x: u8| ramp((f64::from(x) + 0.5) / 16.);
    let fill = show("/C cs /P scn 2 0 0 2 0 0 cm 1 1 6 6 re f", &extra, &objects);
    near(at(&fill, 5, 8), expected(5), "填色");
    assert_eq!(at(&fill, 1, 8), [0; 4]);
    let stroke = show("/C CS /P SCN 4 w 0 8 m 16 8 l S", &extra, &objects);
    near(at(&stroke, 11, 8), expected(11), "描邊");
    assert_eq!(at(&stroke, 11, 12), [0; 4]);
    // 單色填色在前，圖樣描邊在後。
    let both = show("0 1 0 rg /C CS /P SCN 2 w 4 4 8 8 re B", &extra, &objects);
    assert_eq!(at(&both, 8, 8), [0, 255, 0, 255]);
    near(at(&both, 4, 8), expected(4), "描邊在上");
    // 填色圖樣在前，單色描邊在後。
    let both = show("/C cs /P scn 0 1 0 RG 2 w 4 4 8 8 re B", &extra, &objects);
    near(at(&both, 8, 8), expected(8), "填色");
    assert_eq!(at(&both, 4, 8), [0, 255, 0, 255]);
    let plain = draw("BT /F 160 Tf <0001> Tj ET");
    let text = show("/C cs /P scn BT /F 160 Tf <0001> Tj ET", &extra, &objects);
    let mut inked = 0;
    for (x, y) in (0..16_u8).flat_map(|x| (0..16).map(move |y| (x, y))) {
        let alpha = at(&plain, x.into(), y)[3];
        assert_eq!(at(&text, x.into(), y)[3], alpha, "字形範圍 {x} {y}");
        if alpha == 255 {
            near(at(&text, x.into(), y), expected(x), "文字");
            inked += 1;
        }
    }
    assert!(inked > 10, "{inked}");
    // 漸層參數反轉時，範圍之外使用背景色。改用裝置色彩後不再使用圖樣。
    let solid = show("/C cs /P scn 0 0 1 rg 0 0 16 16 re f", &extra, &objects);
    assert_eq!(at(&solid, 3, 3), [0, 0, 255, 255]);
}

fn tiling(entries: &str, content: &str) -> Vec<u8> {
    let head = format!("/PatternType 1 /TilingType 1 /Resources << >> {entries}");
    stream(&head, content.as_bytes())
}

#[test]
fn tilings_repeat_without_seams() {
    let extra = "/Pattern << /P 8 0 R >> /ColorSpace << /U [/Pattern /DeviceRGB] /C /Pattern >>";
    let checker = tiling(
        "/PaintType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4",
        "1 0 0 rg 0 0 2 4 re f 0 0 1 rg 2 0 2 4 re f",
    );
    let page = show("/C cs /P scn 0 0 16 16 re f", extra, &[checker]);
    for x in 0..16 {
        let expected = if x % 4 < 2 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        };
        assert_eq!(at(&page, x, 9), expected, "第 {x} 欄");
    }
    // 無色圖樣使用 scn 的顏色，內容中的顏色運算子不生效。
    let dots = tiling(
        "/PaintType 2 /BBox [0 0 2 2] /XStep 8 /YStep -8 /Matrix [1 0 0 1 3 3]",
        "1 0 0 rg 0 0 2 2 re f",
    );
    let page = show("/U cs 0 1 0 /P scn 0 0 16 16 re f", extra, &[dots]);
    assert_eq!(
        [3, 4, 11, 12].map(|x| at(&page, x, 11)),
        [[0, 255, 0, 255]; 4]
    );
    assert_eq!([2, 5, 10, 13].map(|x| at(&page, x, 11)), [[0; 4]; 4]);
    assert_eq!(at(&page, 3, 5), [0; 4]);
    // 間距不是整數像素時，相接的磚之間沒有細縫。轉 90 度也一樣。
    for matrix in ["1 0 0 1 .3 .7", "0 1 -1 0 .3 .7"] {
        let solid = tiling(
            &format!("/PaintType 1 /BBox [0 0 3.3 2.7] /XStep 3.3 /YStep 2.7 /Matrix [{matrix}]"),
            "0 0 3.3 2.7 re f",
        );
        let page = show("/C cs /P scn 0 0 16 16 re f", extra, &[solid]).expect("頁面");
        assert!(
            page.iter().all(|&pixel| pixel == [0, 0, 0, 255]),
            "{matrix}"
        );
    }
    // 整體透明度只套用一次，重疊的內容不會變深。
    let overlap = tiling(
        "/PaintType 1 /BBox [0 0 16 16] /XStep 16 /YStep 16",
        "0 0 16 16 re f 0 0 16 16 re f",
    );
    let page = show("/H gs /C cs /P scn 0 0 16 16 re f", extra, &[overlap]);
    near(at(&page, 8, 8), [0, 0, 0, 128], "透明圖樣");
}

#[test]
fn groups_composite_as_one_object() {
    let state = "/Resources << /ExtGState << /H << /ca .5 >> /M << /BM /Multiply >> >> >>";
    let twice = "0 0 16 16 re f 0 0 16 16 re f";
    let single = [form("/Group << /S /Transparency >>", twice)];
    // 群組透明度套用於整體，沒有群組時逐一套用。
    near(
        at(&show("/H gs /X0 Do", "", &single), 8, 8),
        [0, 0, 0, 128],
        "群組",
    );
    let plain = [form("", twice)];
    near(
        at(&show("/H gs /X0 Do", "", &plain), 8, 8),
        [0, 0, 0, 191],
        "沒有群組",
    );
    // 內容的混合模式：非隔離群組與背景作用，隔離群組不與背景作用。
    let multiply = "/M gs 1 1 0 rg 0 0 16 16 re f";
    let below = "0 1 1 rg 0 0 16 16 re f";
    for (attributes, before, expected) in [
        ("", "", [0, 255, 0, 255]),
        ("/I true", "", [255, 255, 0, 255]),
        // 半透明的非隔離群組：結果是背景與混合結果各半。
        ("", "/H gs", [0, 255, 128, 255]),
        ("/I true", "/H gs", [128, 255, 128, 255]),
    ] {
        let group = format!("/Group << /S /Transparency {attributes} >> {state}");
        let page = show(
            &format!("{below} {before} /X0 Do"),
            "",
            &[form(&group, multiply)],
        );
        near(at(&page, 8, 8), expected, attributes);
    }
    // 非隔離群組本身也使用混合模式：先移除背景再混合。青乘黃得綠，再乘上青仍是綠。
    let group = format!("/Group << /S /Transparency >> {state}");
    let page = show(
        &format!("{below} /M gs /X0 Do"),
        "",
        &[form(&group, multiply)],
    );
    near(at(&page, 8, 8), [0, 255, 0, 255], "混合兩次");
    // 透明的地方不受影響。
    let small = format!("{below} /H gs 0 0 4 16 re W n /X0 Do");
    let page = show(&small, "", &[form(&group, multiply)]);
    assert_eq!(at(&page, 8, 8), [0, 255, 255, 255]);
    near(at(&page, 2, 8), [0, 255, 128, 255], "裁切內");
}

#[test]
fn knockout_is_approximated_only_when_it_matters() {
    let group = "/Group << /S /Transparency /K true >> /Resources << /ExtGState << /H << /ca .5 \
                 >> >> >>";
    let opaque = [form(group, "0 0 16 16 re f 1 0 0 rg 0 0 8 16 re f")];
    assert_eq!(at(&show("/X0 Do", "", &opaque), 2, 2), [255, 0, 0, 255]);
    let single = [form(group, "/H gs 0 0 16 16 re f")];
    near(
        at(&show("/X0 Do", "", &single), 2, 2),
        [0, 0, 0, 128],
        "單一物件",
    );
    let soft = [form(group, "0 0 16 16 re f /H gs 1 0 0 rg 0 0 8 16 re f")];
    assert!(damaged("/X0 Do", "", &soft).contains("近似方式表示：含半透明重疊的 knockout"));
    assert_eq!(damaged("/X0 Do", "", &opaque), "");
}

#[test]
fn soft_masks_scale_the_following_objects() {
    let mask = |entries: &str| {
        format!("/ExtGState << /S << /SMask << {entries} >> >> /N << /SMask /None >> >>")
    };
    let group = "/Group << /S /Transparency /CS /DeviceGray >>";
    // 左半為 0.5 灰，右下四分之一為白，其餘沒有內容。
    let gray = [form(group, ".5 g 0 0 8 16 re f 1 g 8 0 8 8 re f")];
    let page = show(
        "/S gs 0 0 16 16 re f",
        &mask("/S /Luminosity /G 8 0 R"),
        &gray,
    );
    near(at(&page, 2, 2), [0, 0, 0, 128], "半亮");
    assert_eq!((at(&page, 12, 2)[3], at(&page, 12, 12)[3]), (255, 0));
    // 背景色為白時，沒有內容的地方完全顯示。
    let page = show(
        "/S gs 0 0 16 16 re f",
        &mask("/S /Luminosity /G 8 0 R /BC [1]"),
        &gray,
    );
    assert_eq!(at(&page, 12, 12)[3], 255);
    let page = show(
        "/S gs 0 0 16 16 re f",
        &mask("/S /Alpha /G 8 0 R /TR /Identity"),
        &gray,
    );
    assert_eq!((at(&page, 2, 2)[3], at(&page, 12, 12)[3]), (255, 0));
    // 取消遮罩、之後的裁切，以及以設定當時的座標系解讀遮罩。
    let luminosity = mask("/S /Luminosity /G 8 0 R");
    let page = show(
        "q /S gs 0 0 4 16 re W n 0 0 16 16 re f Q /S gs /N gs 1 0 0 rg 12 12 4 4 re f",
        &luminosity,
        &gray,
    );
    near(at(&page, 2, 2), [0, 0, 0, 128], "遮罩與裁切");
    assert_eq!(
        (at(&page, 6, 2)[3], at(&page, 13, 13)),
        (0, [255, 0, 0, 255])
    );
    let page = show(
        "1 0 0 1 8 0 cm /S gs 1 0 0 1 -8 0 cm 0 0 16 16 re f",
        &luminosity,
        &gray,
    );
    assert_eq!(at(&page, 2, 2)[3], 0);
    near(at(&page, 12, 2), [0, 0, 0, 128], "位移後的遮罩");
    // 遮罩套用於整個群組，不逐一套用。
    let objects = [
        gray[0].clone(),
        form(
            "/Group << /S /Transparency >>",
            "0 0 16 16 re f 0 0 16 16 re f",
        ),
    ];
    let page = show("/S gs /X1 Do", &luminosity, &objects);
    near(at(&page, 2, 2), [0, 0, 0, 128], "群組遮罩");
    for (entries, expected) in [
        (
            "/S /Luminosity /G 8 0 R /TR << /FunctionType 2 /Domain [0 1] /N 2 >>",
            "軟遮罩的轉換函式 TR",
        ),
        ("/S /Other /G 8 0 R", "軟遮罩類型 Other"),
        ("/S /Luminosity", "近似方式表示"),
        ("/S /Luminosity /G 8 0 R /BC [1 1]", "近似方式表示"),
    ] {
        // 無法解讀的遮罩不套用，內容仍完整顯示。
        let warning = damaged("/S gs", &mask(entries), &gray);
        assert!(warning.contains(expected), "{entries}：{warning}");
        let page = show("/S gs 0 0 16 16 re f", &mask(entries), &gray);
        assert_eq!(at(&page, 12, 12), [0, 0, 0, 255], "{entries}");
    }
}

#[test]
fn every_blend_mode_matches_the_specification() {
    let state = |mode: &str| format!("/ExtGState << /B << /BM {mode} >> >>");
    // 背景 (.2, .4, .8)，來源 (.6, .2, .4)，兩者都不透明。期望值依規格公式手算。
    for (mode, expected) in [
        ("Normal", [0.6, 0.2, 0.4]),
        ("Multiply", [0.12, 0.08, 0.32]),
        ("Screen", [0.68, 0.52, 0.88]),
        ("Overlay", [0.24, 0.16, 0.76]),
        ("Darken", [0.2, 0.2, 0.4]),
        ("Lighten", [0.6, 0.4, 0.8]),
        ("ColorDodge", [0.5, 0.5, 1.]),
        ("ColorBurn", [0., 0., 0.5]),
        ("HardLight", [0.36, 0.16, 0.64]),
        ("SoftLight", [0.2496, 0.256, 0.768]),
        ("Difference", [0.4, 0.2, 0.4]),
        ("Exclusion", [0.56, 0.44, 0.56]),
        // 亮度：背景 .384、來源 .342。
        ("Color", [0.642, 0.242, 0.442]),
        ("Luminosity", [0.158, 0.358, 0.758]),
        // 飽和度：背景 .6、來源 .4。
        ("Hue", [0.771, 0.171, 0.471]),
        ("Saturation", [0.261_333, 0.394_667, 0.661_333]),
    ] {
        let content = ".2 .4 .8 rg 0 0 16 16 re f /B gs .6 .2 .4 rg 0 0 16 8 re f";
        let page = show(content, &state(&format!("/{mode}")), &[]);
        let [r, g, b] = expected.map(|level: f64| crate::color::quantize(level * 255., 255));
        near(at(&page, 8, 4), [r, g, b, 255], mode);
        // 沒有背景的地方只有來源的顏色。
        let page = show(
            "/B gs .6 .2 .4 rg 0 0 16 16 re f",
            &state(&format!("/{mode}")),
            &[],
        );
        assert_eq!(at(&page, 8, 8), [153, 51, 102, 255], "{mode}");
    }
    // 陣列取第一個認得的模式。
    let page = show(
        "1 1 0 rg 0 0 16 16 re f /B gs 0 1 1 rg 0 0 16 16 re f",
        &state("[/Future /Multiply /Normal]"),
        &[],
    );
    assert_eq!(at(&page, 8, 8), [0, 255, 0, 255]);
}

#[test]
fn recursive_content_stops_at_the_repeat() {
    let pattern = "/Pattern << /P 8 0 R >> /ColorSpace << /C /Pattern >>";
    let own = tiling(
        "/PaintType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4",
        "/C cs /P scn 0 0 4 4 re f",
    );
    let text = String::from_utf8(own).expect("ASCII");
    let own = text.replace("/Resources << >>", &format!("/Resources << {pattern} >>"));
    let fill = "/C cs /P scn 0 0 16 16 re f";
    assert_ne!(damaged(fill, pattern, &[own.into_bytes()]), "");
    let group = "/Group << /S /Transparency >> /Resources << /XObject << /X0 8 0 R >> >>";
    assert_ne!(damaged("/X0 Do", "", &[form(group, "/X0 Do")]), "");
    let mask = "/ExtGState << /S << /SMask << /S /Alpha /G 8 0 R >> >> >>";
    let own = form(
        &format!("/Group << /S /Transparency >> /Resources << {mask} >>"),
        "/S gs",
    );
    assert_ne!(damaged("/S gs", mask, &[own]), "");
}

#[test]
fn abusive_patterns_and_groups_hit_their_limits() {
    let extra = "/Pattern << /P 8 0 R >> /ColorSpace << /C /Pattern >>";
    let fill = "/C cs /P scn 0 0 16 16 re f";
    let failure =
        |objects: &[Vec<u8>], content: &str| show(content, extra, objects).expect_err("應拒絕").0;
    let tiny = tiling(
        "/PaintType 1 /BBox [0 0 1 1] /XStep .001 /YStep .001",
        "0 0 1 1 re f",
    );
    assert_eq!(failure(&[tiny], fill), Error::Limit);
    // 磚數在上限內，但內容很多。
    let busy = tiling(
        "/PaintType 1 /BBox [0 0 .1 .1] /XStep .1 /YStep .1",
        &"0 0 .1 .1 re f ".repeat(100),
    );
    assert_eq!(failure(&[busy], fill), Error::Limit);
    for bad in [
        "/XStep 0 /YStep 4",
        "/XStep 4",
        "/XStep 4 /YStep 4 /PaintType 3",
    ] {
        let bad = tiling(&format!("/BBox [0 0 4 4] {bad}"), "");
        // 無法解讀的圖樣不塗色，以免蓋住其他內容。
        let bad = [bad];
        assert_ne!(damaged(fill, extra, &bad), "");
        assert_eq!(at(&show(fill, extra, &bad), 8, 8), [0; 4]);
    }
    // 沒有面積的矩陣沒有可見內容。
    let flat = tiling(
        "/PaintType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4 /Matrix [0 0 0 0 0 0]",
        "0 0 4 4 re f",
    );
    assert_eq!(at(&show(fill, extra, &[flat]), 8, 8), [0; 4]);
    // 逐層巢狀的半透明群組。
    let nested =
        |depth: usize| -> Vec<Vec<u8>> {
            (0..depth)
            .map(|index| {
                let (names, content) = if index + 1 == depth {
                    (String::new(), "0 0 16 16 re f")
                } else {
                    (format!("/XObject << /N {} 0 R >>", index + 9), "/H gs /N Do")
                };
                form(
                    &format!(
                        "/Group << /S /Transparency >> /Resources << {names} /ExtGState << /H << \
                         /ca .9 >> >> >>"
                    ),
                    content,
                )
            })
            .collect()
        };
    assert!(show("/H gs /X0 Do", "", &nested(16)).is_ok());
    assert_eq!(failure(&nested(18), "/H gs /X0 Do"), Error::Limit);
    assert_eq!(refused("/X0 Do", "", &nested(40)), Error::Limit);
}

#[test]
fn unsupported_shadings_and_patterns_are_skipped() {
    let shading = |entries: &str| format!("/Shading << /S << {entries} >> >>");
    for (entries, expected) in [
        (
            "/ShadingType 8 /ColorSpace /DeviceRGB".to_owned(),
            "漸層類型 8",
        ),
        (
            format!("/ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 1 0] {RAMP}"),
            "運算子 sh",
        ),
        (
            format!("/ShadingType 2 /ColorSpace /Pattern /Coords [0 0 1 0] {RAMP}"),
            "運算子 sh",
        ),
        (
            format!("/ShadingType 3 /ColorSpace /DeviceRGB /Coords [0 0 -1 0 0 1] {RAMP}"),
            "運算子 sh",
        ),
    ] {
        let warning = damaged("/S sh", &shading(&entries), &[]);
        assert!(warning.contains(expected), "{entries}：{warning}");
    }
    let extra = "/Pattern << /P 8 0 R >> /ColorSpace << /C /Pattern >>";
    let pattern = tiling(
        "/PaintType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4",
        "0 0 2 2 re f",
    );
    let stencil = stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ImageMask true /BitsPerComponent 1",
        &[0],
    );
    let objects = [pattern, stencil];
    assert_ne!(damaged("/C cs /P scn /X1 Do", extra, &objects), "");
    for operators in ["/P scn", "/C cs 1 /P scn", "/C cs /Q scn", "/C cs 1 scn"] {
        assert_ne!(damaged(operators, extra, &objects), "", "{operators}");
    }
}

/// 警告指出實際的功能，不只是「未支援」。
#[test]
fn unsupported_features_are_named() {
    let named = |content: &str, extra: &str, objects: &[Vec<u8>]| {
        let warning = damaged(content, extra, objects);
        let (_, feature) = warning.split_once('：').expect("功能名稱");
        feature.to_owned()
    };
    let unknown = "/Shading << /S << /ShadingType 8 /ColorSpace /DeviceRGB >> >>";
    assert_eq!(named("/S sh", unknown, &[]), "漸層類型 8");
    let state = "/ExtGState << /B << /BM /Future >> >>";
    assert_eq!(named("/B gs", state, &[]), "混合模式 Future");
    assert_eq!(named("1 2 foo", "", &[]), "不認得的運算子");
    let picture = |entries: &str, data: &[u8]| {
        let head = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8";
        [stream(
            &format!("{head} /ColorSpace /DeviceGray {entries}"),
            data,
        )]
    };
    let future = picture("/Filter /FutureDecode", &[0]);
    assert_eq!(named("/X0 Do", "", &future), "串流濾鏡 FutureDecode");
    let external = picture("/F (x)", &[0]);
    assert_eq!(named("/X0 Do", "", &external), "存放在外部檔案的串流");
    // 算術編碼的 JPEG。
    let arithmetic = b"\xff\xd8\xff\xc9\0\x0b\x08\0\x01\0\x01\x01\x01\x11\0\xff\xd9";
    let arithmetic = picture("/Filter /DCTDecode", arithmetic);
    assert!(named("/X0 Do", "", &arithmetic).starts_with("JPEG 的編碼方式"));
}
