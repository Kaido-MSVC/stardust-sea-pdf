//! 放寬後仍然有效的上限：巢狀、JPEG 附加資料與圖片尺寸。
use super::*;

const PHOTO: &[u8] = include_bytes!("../../../../tests/fixtures/p3-image/photo.jpg");

/// 頁面上唯一一張圖片的尺寸與像素。
fn pixels(entries: &str, data: &[u8]) -> ([usize; 2], Vec<u8>) {
    let entries = format!("/Type /XObject /Subtype /Image {entries}");
    let bytes = document("16 0 0 16 0 0 cm /X0 Do", 16., &[stream(&entries, data)]);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
    let scene = doc.read_scene(0).expect("Scene");
    let [Event::Image(placement)] = scene.events.as_slice() else {
        panic!("預期單一圖片")
    };
    let asset = &placement.asset;
    ([asset.width, asset.height], asset.rgba().to_vec())
}

/// 漏寫結束運算子的頁面會持續累積圖形狀態與標記內容。
#[test]
fn unclosed_states_accumulate_up_to_a_limit() {
    let show = |content: &str| {
        let bytes = document(content, 16., &[]);
        opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |_| {})
    };
    let square = "0 0 16 16 re f";
    for repeated in [
        "q ",
        "/Span BMC ",
        "q .999 0 0 .999 0 0 cm ",
        "q 0 0 m 16 0 l 16 16 l 0 16 l W n ",
        "q 0 0 m 40 0 l 0 40 l W n ",
    ] {
        let page = show(&format!("{} {square}", repeated.repeat(1000)));
        assert_eq!(at(&page, 2, 2)[3], 255, "{repeated}");
    }
    for repeated in ["q ", "/Span BMC "] {
        let page = show(&format!("{} {square}", repeated.repeat(60_000)));
        assert_eq!(at(&page, 8, 8)[3], 255, "{repeated}");
        let bytes = document(&repeated.repeat(70_000), 16., &[]);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
        let error = doc.read_scene(0).expect_err("超過巢狀上限");
        assert_eq!(error.code, Error::Limit, "{repeated}");
    }
}

/// 色彩描述檔、相片資訊與註解不影響像素，也沒有總量限制。
#[test]
fn bulky_jpeg_metadata_is_skipped() {
    let entries = "/Width 512 /Height 512 /BitsPerComponent 8 /ColorSpace /DeviceRGB \
                   /Filter /DCTDecode";
    let plain = pixels(entries, PHOTO);
    let segment = |marker: u8, head: &[u8]| {
        let mut segment = vec![0xff, marker, 0xff, 0xff];
        segment.extend_from_slice(head);
        segment.resize(2 + 0xffff, 0xd9);
        segment
    };
    let mut bulky = PHOTO[..2].to_vec();
    for index in 0..60 {
        bulky.extend(segment(
            0xe2,
            &[b"ICC_PROFILE\0", &[index + 1, 60][..]].concat(),
        ));
        bulky.extend(segment(0xe1, b"Exif\0\0"));
        bulky.extend(segment(0xed, b"Photoshop 3.0\0"));
        bulky.extend(segment(0xfe, b""));
    }
    assert!(bulky.len() > 15 << 20);
    bulky.extend_from_slice(&PHOTO[2..]);
    let (size, rgba) = pixels(entries, &bulky);
    assert_eq!(size, plain.0);
    assert!(rgba == plain.1, "像素應相同");
}

/// 邊長超過 4,096 的圖片縮小一半，每格取平均。
#[test]
fn long_images_are_averaged_down() {
    let entries = |rest: &str| format!("/Width 5001 /Height 3 {rest}");
    // 一位元：每兩行一黑一白，最後一行是黑色。
    let row = [&[0x55; 625][..], &[0x00]].concat();
    let bits = "/BitsPerComponent 1 /ColorSpace /DeviceGray";
    let (size, rgba) = pixels(&entries(bits), &row.repeat(3));
    assert_eq!(size, [2501, 2]);
    assert_eq!(rgba[..4], [128, 128, 128, 255]);
    assert_eq!(rgba[2500 * 4..][..4], [0, 0, 0, 255]);
    // 模板的透明度取平均，顏色不變。
    let entries = "/Width 5001 /Height 3 /BitsPerComponent 1 /ImageMask true";
    let (_, rgba) = pixels(entries, &row.repeat(3));
    assert_eq!(rgba[..4], [0, 0, 0, 128]);
    // 色鍵只平均留下的像素。
    let row: Vec<u8> = (0..5001_usize)
        .map(|x| if x % 2 == 0 { 7 } else { 200 })
        .collect();
    let entries = "/Width 5001 /Height 3 /BitsPerComponent 8 /ColorSpace /DeviceGray /Mask [7 7]";
    let (_, rgba) = pixels(entries, &row.repeat(3));
    assert_eq!(rgba[..4], [200, 200, 200, 128]);
    assert_eq!(rgba[2500 * 4..][..4], [0; 4]);
}

/// 600 DPI 的 A4 彩色頁為 99.6 MiB，原本超過單一圖片的上限。
#[test]
fn a_600_dpi_color_page_fits() {
    use std::io::Write as _;
    let mut data = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for y in 0..7016_u32 {
        let level = u8::try_from(y / 2 % 256).expect("小於 256");
        data.write_all(&[level, 10, 200].repeat(4960))
            .expect("壓縮");
    }
    let data = data.finish().expect("壓縮");
    let entries = "/Width 4960 /Height 7016 /BitsPerComponent 8 /ColorSpace /DeviceRGB \
                   /Filter /FlateDecode";
    let (size, rgba) = pixels(entries, &data);
    assert_eq!(size, [2480, 3508]);
    for (y, row) in rgba.chunks(2480 * 4).enumerate() {
        let level = u8::try_from(y % 256).expect("小於 256");
        assert_eq!(row[..4], [level, 10, 200, 255]);
        assert_eq!(row[2479 * 4..], [level, 10, 200, 255]);
    }
}
