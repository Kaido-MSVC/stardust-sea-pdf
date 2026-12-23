//! 將任意位元組當成 Type 1 字型，包進 PDF 後渲染整頁。
//!
//! 第一個位元組選擇容器與繪製方式，接著兩個位元組是明文段長度，其餘依序是
//! 明文段與尚未加密的私有段。加密由此處代勞，輸入才能走到字典與字形指令。
//! 種子使用 `/lenIV -1`，字形指令因此也是明文。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::candidate::{Dpi, Page};
use stardust_sea_pdf_engine::document::PdfDocument;

const EEXEC_SEED: u16 = 55_665;

fn encrypt(plain: impl Iterator<Item = u8>) -> Vec<u8> {
    let mut state = EEXEC_SEED;
    plain
        .map(|byte| {
            let cipher = byte ^ state.to_be_bytes()[0];
            state = u16::from(cipher)
                .wrapping_add(state)
                .wrapping_mul(52_845)
                .wrapping_add(22_719);
            cipher
        })
        .collect()
}

fn font(container: u8, clear: &[u8], private: &[u8]) -> Vec<u8> {
    let clear = [clear, b"\ncurrentfile eexec\n"].concat();
    let cipher = encrypt(b"seed".iter().chain(private).copied());
    match container {
        // 不加工，直接當成字型檔。
        0 => [clear, private.to_vec()].concat(),
        // 十六進位的私有段。
        1 => {
            let hex = cipher
                .iter()
                .flat_map(|byte| format!("{byte:02x}").into_bytes());
            clear.into_iter().chain(hex).collect()
        }
        // PFB 分段。
        2 => {
            let mut out = Vec::new();
            for (kind, part) in [(1, &clear), (2, &cipher)] {
                let length = u32::try_from(part.len()).expect("輸入長度有上限");
                out.extend([0x80, kind]);
                out.extend(length.to_le_bytes());
                out.extend(part);
            }
            out.extend([0x80, 3]);
            out
        }
        _ => [clear, cipher].concat(),
    }
}

fn stream(data: &[u8]) -> Vec<u8> {
    let head = format!("<< /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

fn document(font: &[u8], content: &[u8], encoding: &str) -> Vec<u8> {
    let bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 16 16] /Contents 4 0 R /Resources << /Font << /F 5 0 R >> >> >>".to_vec(),
        stream(content),
        format!("<< /Type /Font /Subtype /Type1 /BaseFont /Synthetic /FirstChar 65 /LastChar 67 /Widths [500 500 500] {encoding} /FontDescriptor << /FontName /Synthetic /Flags 4 /FontFile 6 0 R >> >>").into_bytes(),
        stream(font),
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
            "xref\n0 7\n0000000000 65535 f \n{entries}trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .bytes(),
    );
    pdf
}

fuzz_target!(|data: &[u8]| {
    let [options, high, low, code @ ..] = data else {
        return;
    };
    if code.len() > 4096 {
        return;
    }
    let cut = usize::from(u16::from_be_bytes([*high, *low])).min(code.len());
    let (clear, private) = code.split_at(cut);
    let font = font(options % 8, clear, private);
    let encoding = if options & 0x40 == 0 {
        ""
    } else {
        "/Encoding << /Differences [65 /A /B /Agrave] >>"
    };
    let content: &[u8] = if options & 0x80 == 0 {
        b"BT /F 12 Tf 2 2 Td (ABC) Tj ET"
    } else {
        b"BT /F 12 Tf 2 2 Td 2 Tr .5 w (ABC) Tj ET"
    };
    let pdf = document(&font, content, encoding);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("合成文件有效");
    if let Ok(page) = Page::read(&mut doc, 0, Dpi::D144) {
        let _ = page.render(&cancel);
    }
    assert_eq!(doc.buffer_usage().live, 0, "緩衝區未歸還");
});
