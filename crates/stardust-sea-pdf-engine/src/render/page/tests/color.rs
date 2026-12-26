//! 色彩空間、PDF 函式、可忽略的項目與未支援功能的名稱。頁面為 16×16 pt，每點一像素。
use super::*;
use crate::candidate::{Dpi, Page};

/// 將 0 至 1 的分色換成紅色漸淡，1 為純紅。
const TINT: &str = "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>";

fn show(content: &str, spaces: &str, objects: &[Vec<u8>]) -> Output {
    let bytes = resourced(
        content,
        16.,
        &format!("/ColorSpace << {spaces} >>"),
        objects,
    );
    opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |_| {})
}

/// 照常輸出時附上的警告。
fn damaged(content: &str, extra: &str, objects: &[Vec<u8>]) -> String {
    warned(&resourced(content, 16., extra, objects))
}

#[test]
fn every_space_converts_and_resets_to_its_initial_color() {
    let duotone = stream(
        "/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]",
        b"{ exch 1 exch sub exch 0 }",
    );
    let objects = [
        stream("/N 4 /Alternate /DeviceCMYK", b""),
        stream("/N 3", b""),
        duotone,
    ];
    let spaces = format!(
        "/C4 [/ICCBased 8 0 R] /C3 [/ICCBased 9 0 R] /CG [/CalGray << /WhitePoint [1 1 1] >>] \
         /CR [/CalRGB << /WhitePoint [1 1 1] >>] /I [/Indexed /DeviceRGB 1 <0000FF00FF00>] \
         /S [/Separation /Spot /DeviceRGB {TINT}] /N2 [/DeviceN [/A /B] /DeviceRGB 10 0 R]"
    );
    for (operators, expected) in [
        ("/DeviceGray cs .2 sc", [51, 51, 51]),
        ("/DeviceRGB cs 1 .2 0 scn", [255, 51, 0]),
        ("/DeviceCMYK cs 0 1 0 0 sc", [255, 0, 255]),
        ("/C4 cs 0 0 1 0 scn", [255, 255, 0]),
        ("/C3 cs 0 1 0 scn", [0, 255, 0]),
        ("/CG cs .4 sc", [102, 102, 102]),
        ("/CR cs 0 0 1 sc", [0, 0, 255]),
        ("/I cs 1 sc", [0, 255, 0]),
        ("/S cs .2 scn", [255, 204, 204]),
        ("/N2 cs .2 .6 scn", [204, 153, 0]),
        // 切換色彩空間後重設為初始色，不沿用前一個顏色。
        ("1 0 0 rg /DeviceGray cs", [0, 0, 0]),
        ("1 0 0 rg /DeviceCMYK cs", [0, 0, 0]),
        ("1 0 0 rg /C4 cs", [255, 255, 255]),
        ("1 0 0 rg /I cs", [0, 0, 255]),
        ("0 0 1 rg /S cs", [255, 0, 0]),
        // 裝置色彩運算子也會切換色彩空間。
        ("/S cs 0 0 1 rg .2 .4 .6 sc", [51, 102, 153]),
        ("/S cs q /DeviceRGB cs Q .2 sc", [255, 204, 204]),
        // 描邊與填色互不影響。
        ("/S cs .2 sc /DeviceRGB CS 0 1 0 SC", [255, 204, 204]),
    ] {
        let page = show(&format!("{operators} 0 0 16 16 re f"), &spaces, &objects);
        let [r, g, b] = expected;
        assert_eq!(at(&page, 8, 8), [r, g, b, 255], "{operators}");
    }
    let stroked = show("/S CS .2 SCN 8 w 0 8 m 16 8 l S", &spaces, &objects);
    assert_eq!(at(&stroked, 8, 8), [255, 204, 204, 255]);
    for operators in [
        "/S cs .1 .2 sc",
        "/I cs 2 0 sc",
        "/DeviceRGB cs .1 sc",
        "/S cs /P scn",
    ] {
        let extra = format!("/ColorSpace << {spaces} >>");
        assert_ne!(damaged(operators, &extra, &objects), "", "{operators}");
    }
}

#[test]
fn images_share_the_color_spaces() {
    let image = |space: &str, bits: u8, extra: &str, data: &[u8]| {
        let head = format!(
            "/Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent {bits} \
             /ColorSpace {space} {extra}"
        );
        stream(&head, data)
    };
    let tint = format!("[/Separation /Spot /DeviceRGB {TINT}]");
    let indexed = format!("[/Indexed {tint} 1 <00FF>]");
    let white = [255; 4];
    let red = [255, 0, 0, 255];
    for (object, expected) in [
        (image(&tint, 8, "", &[0, 255]), [white, red]),
        (image(&tint, 8, "/Decode [1 0]", &[0, 255]), [red, white]),
        (image(&indexed, 1, "", &[0x40]), [white, red]),
        (
            image("[/CalGray << /WhitePoint [1 1 1] >>]", 8, "", &[255, 51]),
            [white, [51, 51, 51, 255]],
        ),
        (
            image(
                "[/CalRGB << /WhitePoint [1 1 1] >>]",
                8,
                "",
                &[255, 255, 255, 255, 0, 0],
            ),
            [white, red],
        ),
        // 一維傳真：白 1（000111）、黑 1（010）。
        (
            image(
                "/DeviceGray",
                1,
                "/Filter /CCITTFaxDecode /DecodeParms << /K 0 /Columns 2 /Rows 1 >>",
                &[0b0001_1101, 0],
            ),
            [white, [0, 0, 0, 255]],
        ),
    ] {
        let page = show("16 0 0 16 0 0 cm /X0 Do", "", std::slice::from_ref(&object));
        let text = String::from_utf8_lossy(&object).into_owned();
        assert_eq!([4, 12].map(|x| at(&page, x, 8)), expected, "{text}");
    }
}

#[test]
fn harmless_operators_and_state_entries_are_skipped() {
    let state = "<< /OP true /op true /OPM 1 /SM .02 /FL 1 /RI /Perceptual /HT /Default \
                 /BG2 /Default /UCR2 /Default /TR /Identity /TR2 /Default /SMask /None >>";
    let extra = format!(
        "/Properties << /P << /MCID 0 >> /Q 8 0 R >> /ColorSpace << /S [/Separation /A \
         /DeviceRGB {TINT}] >>"
    );
    let content = "/H gs 1 i /Perceptual ri BX 1 2 future BX EX /Name later EX \
                   /Span /P BDC 0 1 0 rg 0 0 16 16 re f EMC /Span /Q DP";
    let bytes = resourced(content, 16., &extra, &[b"<< /Kind 1 >>".to_vec()]);
    let page = opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |_| {});
    assert_eq!(at(&page, 8, 8)[3], 128);
    for (entry, name) in [
        (state, None),
        ("<< /TR 8 0 R >>", Some("轉換函式 TR")),
        ("<< /Zz 1 >>", Some("圖形狀態參數 Zz")),
        ("<< /BM /Weird >>", Some("混合模式 Weird")),
    ] {
        let form = format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 16 16] /Resources << /ExtGState << /G \
             {entry} >> >>"
        );
        let objects = [stream(&form, b"/G gs 0 0 16 16 re f")];
        match name {
            None => assert_eq!(at(&show("/X0 Do", "", &objects), 8, 8)[3], 255),
            Some(name) => {
                let message = damaged("/X0 Do", "", &objects);
                assert!(message.contains(name), "{message}");
            }
        }
    }
    // EX 之後的未知運算子才需要警告，多餘的 EX 不影響結果。
    assert!(damaged("BX a EX launch", "", &[]).starts_with("1 處"));
    assert_eq!(damaged("EX", "", &[]), "");
}

#[test]
fn unsupported_spaces_functions_and_filters_are_named() {
    let odd = "/ColorSpace << /S [/Separation /A /DeviceGray << /FunctionType 9 /Domain [0 1] \
               >>] >>";
    let future = stream(
        "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray \
         /Filter /FutureDecode",
        &[0; 4],
    );
    for (content, extra, objects, name) in [
        ("/S cs", odd, &[][..], "函式類型 9"),
        ("/X0 Do", "", &[future], "串流濾鏡 FutureDecode"),
    ] {
        let message = damaged(content, extra, objects);
        assert!(message.contains(name), "{message}");
    }
}

#[test]
fn recursive_and_oversized_color_definitions_are_refused() {
    let spaces = "/ColorSpace << /A 8 0 R /F [/Separation /X /DeviceGray 9 0 R] \
                  /W [/Separation /X /DeviceGray 10 0 R] >>";
    let wide = format!(
        "<< /FunctionType 3 /Domain [0 1] /Bounds [{}] /Encode [{}] /Functions [{}] >>",
        ".5 ".repeat(1999),
        "0 1 ".repeat(2000),
        "11 0 R ".repeat(2000)
    );
    let objects = [
        b"[/Indexed 8 0 R 0 <00>]".to_vec(),
        b"<< /FunctionType 3 /Domain [0 1] /Bounds [.5] /Encode [0 1 0 1] /Functions [9 0 R 9 0 \
          R] >>"
            .to_vec(),
        wide.into_bytes(),
        b"<< /FunctionType 2 /Domain [0 1] /N 1 >>".to_vec(),
    ];
    let cancel = AtomicBool::new(false);
    for name in ["A", "F", "W"] {
        let bytes = resourced(&format!("/{name} cs"), 16., spaces, &objects);
        let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
        // 循環參照是瑕疵。超過上限時仍須停止，不可略過。
        match doc.read_scene(0) {
            Ok(scene) => assert!(name != "W" && !scene.warnings.is_empty(), "{name}"),
            Err(error) => assert_eq!((name, error.code), ("W", Error::Limit)),
        }
    }
}

/// 期望值由 CIE L*a*b*（白點同檔案）換算到 sRGB 的公式另行計算。
#[test]
fn lab_colors_are_converted_from_their_white_point() {
    let lab = "/L [/Lab << /WhitePoint [.9642 1 .8249] /Range [-128 127 -128 127] >>]";
    for (color, expected) in [
        ("100 0 0", [255, 255, 255]),
        ("0 0 0", [0, 0, 0]),
        ("53.585 0 0", [128, 128, 128]),
        ("53.24 80.09 67.2", [255, 0, 0]),
        ("87.73 -86.18 83.18", [0, 255, 0]),
        ("32.3 79.19 -107.86", [0, 0, 255]),
    ] {
        let page = show(&format!("/L cs {color} sc 0 0 16 16 re f"), lab, &[]);
        let actual = at(&page, 8, 8);
        let close = actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1);
        assert!(close, "{color}：{actual:?}");
    }
    // 圖片樣本依 Range 展開：L 為 100、a 與 b 接近 0 時是白色。
    let image = stream(
        "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace \
         [/Lab << /WhitePoint [.9642 1 .8249] /Range [-100 100 -100 100] >>]",
        &[255, 128, 128],
    );
    let page = show("16 0 0 16 0 0 cm /X0 Do", "", &[image]);
    assert!(at(&page, 8, 8).iter().all(|&level| level >= 253));
}

/// `d1` 字形的顏色由外部決定，`d0` 字形自行決定。
#[test]
fn uncolored_glyphs_ignore_color_operators() {
    let font = |metrics: &str| {
        let glyph = format!("{metrics} 1 0 0 rg /DeviceRGB cs 0 1 0 sc 0 0 1 1 re f");
        [
            b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] \
              /FirstChar 65 /LastChar 65 /Widths [1] /Encoding << /Differences [65 /a] >> \
              /CharProcs << /a 9 0 R >> >>"
                .to_vec(),
            stream("", glyph.as_bytes()),
        ]
    };
    for (metrics, expected) in [
        ("1 0 0 0 1 1 d1", [0, 0, 255, 255]),
        ("1 0 d0", [0, 255, 0, 255]),
    ] {
        let bytes = document("0 0 1 rg BT /F 16 Tf (A) Tj ET", 16., &font(metrics));
        // 將頁面字型換成物件 8。
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(text.contains("/F 5 0 R"));
        let at_font = bytes
            .windows(8)
            .position(|window| window == b"/F 5 0 R")
            .expect("字型資源");
        let mut bytes = bytes;
        bytes[at_font + 3] = b'8';
        let page = opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |_| {});
        assert_eq!(at(&page, 8, 8), expected, "{metrics}");
    }
}

#[test]
fn missing_fonts_are_listed_by_name() {
    let font = |name: &str| {
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /{name} /Encoding /WinAnsiEncoding \
             /FirstChar 65 /LastChar 65 /Widths [500] /FontDescriptor << /Flags 32 >> >>"
        )
        .into_bytes()
    };
    let form = stream(
        "/Subtype /Form /BBox [0 0 16 16] /Resources << /Font << /A 9 0 R /B 10 0 R >> >>",
        b"BT /A 8 Tf (A) Tj /B 8 Tf (A) Tj /A 8 Tf (A) Tj ET",
    );
    let objects = [form, font("#BC#D0#B7#A2#C5#E9"), font("Arial,Bold")];
    let bytes = document("/X0 Do", 16., &objects);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
    let page = Page::read(&mut doc, 0, Dpi::D144).expect("解析");
    let message = page.render(&cancel).expect_err("沒有字型").to_string();
    assert!(
        message.contains("未嵌入的字型 標楷體、未嵌入的字型 Arial,Bold（"),
        "{message}"
    );
}

/// Pillow 將釋放項的世代寫成 65536。使用中的項目不可超出範圍。
#[test]
fn free_entries_accept_the_pillow_generation() {
    let bytes = pdf("0 0 16 16 re f");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let swap = |from: &[u8], to: &[u8]| {
        let mut bytes = bytes.clone();
        let at = bytes
            .windows(from.len())
            .position(|window| window == from)
            .expect("項目");
        bytes[at..at + to.len()].copy_from_slice(to);
        bytes
    };
    assert!(text.contains("0000000000 65535 f"));
    let cancel = AtomicBool::new(false);
    let open = |bytes: &[u8]| {
        PdfDocument::open(bytes, Parsing::default(), &cancel)
            .and_then(|mut doc| doc.read_scene(0).map(|_| !doc.warnings().is_empty()))
            .map_err(|error| error.code)
    };
    // 無效的項目不採用，改由物件重建並警告。
    assert_eq!(open(&swap(b" 65535 f", b" 65536 f")), Ok(false));
    assert_eq!(open(&swap(b" 65535 f", b" 65537 f")), Ok(true));
    assert_eq!(open(&swap(b" 00000 n", b" 65536 n")), Ok(true));
}

#[test]
fn inline_images_accept_lzw() {
    // 9 位元代碼依序為 256、紅色的三個位元組、257，補零到整數位元組。
    let codes = [256_u64, 255, 0, 0, 257];
    let bits = codes.iter().fold(0, |bits, code| (bits << 9) | code) << 3;
    let mut content = b"16 0 0 16 0 0 cm BI /W 1 /H 1 /CS /RGB /BPC 8 /F /LZW ID ".to_vec();
    content.extend_from_slice(&bits.to_be_bytes()[2..]);
    content.extend_from_slice(b" EI");
    let form = stream("/Subtype /Form /BBox [0 0 16 16]", &content);
    let bytes = document("/X0 Do", 16., &[form]);
    let page = opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |_| {});
    assert_eq!(at(&page, 8, 8), [255, 0, 0, 255]);
}
