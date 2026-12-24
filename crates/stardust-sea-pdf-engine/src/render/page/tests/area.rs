//! 區域渲染、略過的事件，以及供轉換使用的連結與 JPEG 位置。
use super::*;
use crate::candidate::Area;

const PHOTO: &[u8] = include_bytes!("../../../../tests/fixtures/p3-image/photo.jpg");

type Cut = (Vec<[u8; 4]>, [usize; 2], [f64; 4]);

/// 每點兩像素，回傳像素、尺寸與實際範圍。
#[expect(clippy::panic_in_result_fn, reason = "測試輔助函式順帶檢查資源歸還")]
fn cut(bytes: &[u8], bounds: [f64; 4], skip: &[bool]) -> std::result::Result<Cut, String> {
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(bytes, Parsing::default(), &cancel).expect("PDF");
    let scene = doc.read_scene(0).expect("Scene");
    let live = doc.pool().usage().live;
    let area = Area {
        bounds,
        dpi: 144.,
        skip,
    };
    let result = doc
        .render_area(&scene, &area)
        .map_err(|failure| failure.to_string())
        .map(|(image, bounds)| {
            let size = image.size();
            let mut pixels = Vec::new();
            image
                .rows(&cancel, |row| {
                    pixels.extend(row.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]));
                    Ok(())
                })
                .expect("輸出");
            (pixels, size, bounds)
        });
    assert_eq!(doc.pool().usage().live, live, "暫存須全部歸還");
    result
}

/// 區域與整頁渲染後裁下的像素相同，範圍向外取整並限制在頁面內。
#[test]
fn area_matches_the_same_part_of_the_whole_page() {
    let content = "1 0 0 rg 1.3 2.2 9.1 7.7 re f 0 0 1 RG 2 w 0 0 m 16 16 l S \
                   /H gs 0 1 0 rg 4 4 m 12 5 l 7 13 l h f BT /F 60 Tf 5 5 Td <0001> Tj ET";
    let bytes = pdf(content);
    let (page, [width, _], _) = cut(&bytes, [0., 0., 16., 16.], &[]).expect("整頁");
    let (part, size, bounds) = cut(&bytes, [3.2, 4.9, 20., 11.1], &[]).expect("區域");
    assert_eq!((size, bounds), ([26, 14], [3., 4.5, 16., 11.5]));
    for (y, row) in part.chunks_exact(26).enumerate() {
        let start = (y + 9) * width + 6;
        // 原點移動後，座標的捨入可能差一階。
        for (part, page) in row.iter().zip(&page[start..start + 26]) {
            let close = part.iter().zip(page).all(|(a, b)| a.abs_diff(*b) <= 1);
            assert!(close, "第 {y} 列：{part:?} 與 {page:?}");
        }
    }
    for bounds in [[5., 5., 5., 9.], [20., 0., 30., 9.], [f64::NAN, 0., 9., 9.]] {
        assert!(cut(&bytes, bounds, &[]).is_err());
    }
}

/// 略過的文字不留下墨色，仍可作為裁切來源。
#[test]
fn skipped_events_leave_no_ink_but_still_clip() {
    let glyph = "BT /F 160 Tf <0001> Tj ET";
    let bytes = pdf(&format!("0 0 1 rg 0 0 4 4 re f {glyph}"));
    let whole = [0., 0., 16., 16.];
    let (pixels, ..) = cut(&bytes, whole, &[false, true]).expect("略過文字");
    let blue = pixels.iter().filter(|p| **p == [0, 0, 255, 255]).count();
    assert_eq!((blue, pixels.iter().filter(|p| p[3] > 0).count()), (64, 64));

    let clipped = pdf("BT /F 160 Tf 7 Tr <0001> Tj ET 0 0 16 16 re f");
    let (all, ..) = cut(&clipped, whole, &[]).expect("裁切");
    let (skipped, ..) = cut(&clipped, whole, &[true]).expect("略過裁切字形");
    assert!(all.iter().any(|p| p[3] == 255));
    assert_eq!(all, skipped);
}

/// 只收外部位址，文件內目的地與格式不符的位址不列入，也不影響其他內容。
#[test]
fn external_links_are_listed() {
    let link =
        |action: &str| format!("<< /Subtype /Link /Rect [9 2 1 8] /Border [0 0 0] {action} >> ");
    let annots = [
        link("/A << /S /URI /URI (https://example.com/a?b=1&c=2) >>"),
        link("/A << /S /URI /URI <687474703a2f2fe4b8ad> >>"),
        link("/A << /S /URI /URI (a b) >>"),
        link("/A << /S /GoTo /D [3 0 R /Fit] >>"),
        link("/A 5"),
        link("/Dest [3 0 R /Fit]"),
    ]
    .concat();
    let page = format!("/Annots [{annots}]");
    let bytes = page_with("0 0 1 1 re f", 16., "", ["", &page], &[]);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
    let scene = doc.read_scene(0).expect("Scene");
    let found: Vec<_> = scene
        .links
        .iter()
        .map(|link| (link.rect, &*link.uri))
        .collect();
    let rect = [1., 2., 9., 8.];
    assert_eq!(
        found,
        [
            (rect, "https://example.com/a?b=1&c=2"),
            (rect, "http://%E4%B8%AD")
        ]
    );
    assert_eq!((scene.warnings.len(), scene.events.len()), (0, 1));
}

/// 直接解碼就得到相同色彩的 JPEG 才提供原始資料的位置。
#[test]
fn plain_jpeg_files_can_be_reused() {
    for (entries, reusable) in [
        ("/ColorSpace /DeviceRGB", true),
        ("/ColorSpace /DeviceRGB /Decode [1 0 1 0 1 0]", false),
        ("/ColorSpace /DeviceRGB /Mask [0 9 0 9 0 9]", false),
        ("/ColorSpace [/Indexed /DeviceRGB 1 <000000FFFFFF>]", false),
    ] {
        let entries = format!(
            "/Type /XObject /Subtype /Image /Width 512 /Height 512 /BitsPerComponent 8 \
             /Filter /DCTDecode {entries}"
        );
        let bytes = document("16 0 0 16 0 0 cm /X0 Do", 16., &[stream(&entries, PHOTO)]);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
        let Ok(scene) = doc.read_scene(0) else {
            assert!(!reusable);
            continue;
        };
        let [Event::Image(placement)] = scene.events.as_slice() else {
            panic!("預期單一圖片")
        };
        let found = placement.asset.jpeg().map(|range| &bytes[range]);
        assert_eq!(found, reusable.then_some(PHOTO));
    }
}
