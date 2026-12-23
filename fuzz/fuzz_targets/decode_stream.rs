//! 把任意位元組包成有效 PDF 的內容串流，集中測試濾鏡與預測器。
//!
//! 前兩個位元組選擇濾鏡組合與預測器參數，其餘是串流資料。
#![no_main]

use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::document::PdfDocument;

const FILTERS: [&str; 8] = [
    "",
    "/Filter /FlateDecode",
    "/Filter /ASCIIHexDecode",
    "/Filter /ASCII85Decode",
    "/Filter /RunLengthDecode",
    "/Filter [/ASCIIHexDecode /FlateDecode]",
    "/Filter [/ASCII85Decode /RunLengthDecode]",
    "/Filter /FlateDecode /DecodeParms << PARAMS >>",
];
const PREDICTORS: [u8; 7] = [2, 10, 11, 12, 13, 14, 15];
const BITS: [u8; 5] = [1, 2, 4, 8, 16];

fn dictionary(selector: u8, params: u8) -> String {
    let filter = FILTERS[usize::from(selector) % FILTERS.len()];
    let predictor = PREDICTORS[usize::from(params) % PREDICTORS.len()];
    let bits = BITS[usize::from(params / 8) % BITS.len()];
    let colors = 1 + (params >> 6);
    let columns = 1 + (selector >> 3);
    filter.replace(
        "PARAMS",
        &format!(
            "/Predictor {predictor} /BitsPerComponent {bits} /Colors {colors} /Columns {columns}"
        ),
    )
}

fn wrap(dict: &str, stream: &[u8]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for object in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 10 10] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>",
    ] {
        offsets.push(pdf.len());
        let id = offsets.len();
        pdf.extend_from_slice(format!("{id} 0 obj\n{object}\nendobj\n").as_bytes());
    }
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        format!("4 0 obj\n<< {dict} /Length {} >>\nstream\n", stream.len()).as_bytes(),
    );
    pdf.extend_from_slice(stream);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let xref = pdf.len();
    let mut table = String::from("xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        writeln!(table, "{offset:010} 00000 n ").expect("可寫入字串");
    }
    write!(
        table,
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    )
    .expect("可寫入字串");
    pdf.extend_from_slice(table.as_bytes());
    pdf
}

fuzz_target!(|data: &[u8]| {
    let [selector, params, stream @ ..] = data else {
        return;
    };
    let pdf = wrap(&dictionary(*selector, *params), stream);
    let limits = Limits {
        stream: 1 << 20,
        expanded: 8 << 20,
        buffers: 16 << 20,
        ..Limits::default()
    };
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, limits, &cancel).expect("外層 PDF 結構固定有效");
    // 解碼失敗是預期結果之一；這裡只檢查不 panic、不越界，且受管緩衝區都已歸還。
    let _ = doc.visit_page_contents(0, |_| {});
    let usage = doc.buffer_usage();
    assert_eq!(usage.live, 0, "內容串流解碼後應歸還受管緩衝區：{usage:?}");
});
