//! 將任意位元組當成複合字型內嵌的 CMap，切分字串並取出文字。
//!
//! 第一個位元組決定字集、書寫方向與上層 CMap，第二個位元組是字串的長度。其餘是 CMap
//! 內容，字串取自結尾。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::content::Event;
use stardust_sea_pdf_engine::document::PdfDocument;

const ORDERINGS: [&str; 4] = ["CNS1", "GB1", "Japan1", "Identity"];
/// 沒有上層、名稱、另一個串流，以及引用自己。
const PARENTS: [&str; 4] = [
    "",
    "/UseCMap /ETen-B5-V",
    "/UseCMap 8 0 R",
    "/UseCMap 7 0 R",
];

fn document(flags: u8, map: &[u8], parent: &[u8], text: &[u8]) -> Vec<u8> {
    let stream = |entries: &str, data: &[u8]| {
        let head = format!("<< {entries} /Length {} >>\nstream\n", data.len());
        [head.as_bytes(), data, b"\nendstream"].concat()
    };
    let ordering = ORDERINGS[usize::from(flags & 3)];
    let above = PARENTS[usize::from(flags >> 2 & 3)];
    let mode = if flags & 16 == 0 { "" } else { "/WMode 1" };
    let codes: String = text.iter().map(|byte| format!("{byte:02x}")).collect();
    let content = format!("BT /F 8 Tf 0 4 Td <{codes}> Tj ET");
    let bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 16 16] /Contents 4 0 R /Resources << /Font << /F 5 0 R >> >> >>".to_vec(),
        stream("", content.as_bytes()),
        b"<< /Type /Font /Subtype /Type0 /BaseFont /Synthetic /Encoding 7 0 R /DescendantFonts [6 0 R] >>".to_vec(),
        format!("<< /Subtype /CIDFontType2 /CIDSystemInfo << /Registry (Adobe) /Ordering ({ordering}) >> /W [0 [250 500] 34 90 600] >>").into_bytes(),
        stream(&format!("{above} {mode}"), map),
        stream("/UseCMap /UniCNS-UTF16-H", parent),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut entries = String::new();
    for (index, body) in bodies.iter().enumerate() {
        entries += &format!("{:010} 00000 n \n", pdf.len());
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend(
        format!(
            "xref\n0 9\n0000000000 65535 f \n{entries}trailer\n<< /Size 9 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .bytes(),
    );
    pdf
}

fuzz_target!(|data: &[u8]| {
    let [flags, length, rest @ ..] = data else {
        return;
    };
    let length = usize::from(*length).min(rest.len());
    let (map, text) = rest.split_at(rest.len() - length);
    let (map, parent) = if flags & 32 == 0 {
        (map, &[][..])
    } else {
        map.split_at(map.len() / 2)
    };
    let pdf = document(*flags, map, parent, text);
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("文件結構固定");
    let Ok(scene) = document.read_scene(0) else {
        return;
    };
    let mut codes: Vec<u8> = Vec::new();
    for event in &scene.events {
        if let Event::Text(text) = event {
            assert!((1..=4).contains(&text.cluster.code.len()));
            assert!(text.cluster.cid.is_some_and(|cid| cid <= 0xffff));
            codes.extend(&text.cluster.code);
        }
    }
    // 字型可用時，每個位元組恰好屬於一個字碼。
    assert!(codes.is_empty() || codes == text, "{codes:?} {text:?}");
});
