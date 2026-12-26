//! 把任意位元組當作 JPEG 2000 圖片解碼。種子是引擎的 JPEG 2000 測試樣本。
//!
//! 最後一個位元組選擇圖片字典的色彩空間與透明度。
#![no_main]

use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::document::PdfDocument;

fn wrap(data: &[u8], entries: &str) -> Vec<u8> {
    let image =
        format!("/Type /XObject /Subtype /Image /Width 90 /Height 60 /Filter /JPXDecode {entries}");
    let objects: [(&str, &[u8]); 5] = [
        ("/Type /Catalog /Pages 2 0 R", b""),
        (
            "/Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 90 60]",
            b"",
        ),
        (
            "/Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /I 5 0 R >> >>",
            b"",
        ),
        ("", b"90 0 0 60 0 0 cm /I Do"),
        (&image, data),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut table = String::from("xref\n0 6\n0000000000 65535 f \n");
    for (index, (dict, stream)) in objects.into_iter().enumerate() {
        writeln!(table, "{:010} 00000 n ", pdf.len()).expect("可寫入字串");
        let id = index + 1;
        if stream.is_empty() && index != 4 {
            pdf.extend_from_slice(format!("{id} 0 obj\n<< {dict} >>\nendobj\n").as_bytes());
        } else {
            let head = format!(
                "{id} 0 obj\n<< {dict} /Length {} >>\nstream\n",
                stream.len()
            );
            pdf.extend_from_slice(head.as_bytes());
            pdf.extend_from_slice(stream);
            pdf.extend_from_slice(b"\nendstream\nendobj\n");
        }
    }
    let end = pdf.len();
    pdf.extend_from_slice(table.as_bytes());
    let trailer = format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{end}\n%%EOF\n");
    pdf.extend_from_slice(trailer.as_bytes());
    pdf
}

fuzz_target!(|data: &[u8]| {
    let entries = match data.last().map_or(0, |byte| byte % 8) {
        1 => "/SMaskInData 1",
        2 => "/SMaskInData 2",
        3 => "/ColorSpace /DeviceGray",
        4 => "/ColorSpace /DeviceRGB /Mask [0 9 0 9 0 9]",
        5 => "/ColorSpace /DeviceCMYK /SMaskInData 1",
        6 => "/ColorSpace [/Indexed /DeviceRGB 1 <FF00000000FF>]",
        // 自己當作自己的遮罩，不可遞迴。
        7 => "/SMask 5 0 R",
        _ => "",
    };
    let pdf = wrap(data, entries);
    let limits = Limits {
        buffers: 32 << 20,
        ..Limits::default()
    };
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, limits, &cancel).expect("外層 PDF 結構固定有效");
    drop(doc.read_scene(0));
    let usage = doc.buffer_usage();
    assert_eq!(usage.live, 0, "圖片解碼後應歸還受管緩衝區：{usage:?}");
});
