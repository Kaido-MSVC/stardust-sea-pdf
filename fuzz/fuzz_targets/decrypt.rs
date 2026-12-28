//! 輸出解密檔。成功時必須能重新開啟，頁數相同，而且結果穩定。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Access, DecryptError, Limits};

const ID: &str = "<000102030405060708090a0b0c0d0e0f>";
/// 空密碼的驗證值，與 `scripts/encryption/fixtures.py` 產生的測資相同。
const USER: &str = "<cf8fbebf7e094e114577a5b4a8b2fd5c00000000000000000000000000000000>";
const OWNER: &str = "<000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f>";

fn limits() -> Limits {
    Limits {
        stream: 1 << 20,
        expanded: 8 << 20,
        buffers: 16 << 20,
        ..Limits::default()
    }
}

/// 第一個位元組選擇加密方式與物件的存放方式，其餘以 0xFF 分隔成物件內容。
fn build(mode: u8, data: &[u8]) -> Vec<u8> {
    let filters = match mode % 5 {
        0 => "/StmF /Identity /StrF /Identity",
        1 => "/StmF /A /StrF /A",
        2 => "/StmF /Identity /StrF /Identity /EFF /A",
        3 => "/StmF /A /StrF /Identity /EFF /Identity",
        _ => "/StmF /Identity /StrF /A",
    };
    let method = if mode / 5 % 2 == 0 { "V2" } else { "AESV2" };
    let is_packed = mode / 10 % 2 == 1;
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut entries = vec![[0_usize, 0, 65535]];
    let mut add = |pdf: &mut Vec<u8>, body: &[u8]| {
        let number = entries.len();
        entries.push([1, pdf.len(), 0]);
        pdf.extend(format!("{number} 0 obj\n").bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
        number
    };
    add(
        &mut pdf,
        b"<< /Type /Catalog /Pages 2 0 R /A 4 0 R /B 5 0 R /C 6 0 R >>",
    );
    add(
        &mut pdf,
        b"<< /Type /Pages /Kids [3 0 R 7 0 R] /MediaBox [0 0 9 9] >>",
    );
    add(&mut pdf, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>");
    let parts: Vec<&[u8]> = data.split(|&byte| byte == 0xff).take(8).collect();
    if is_packed {
        let (mut index, mut body) = (String::new(), Vec::new());
        for (at, part) in parts.iter().enumerate() {
            index.push_str(&format!("{} {} ", 4 + at, body.len()));
            body.extend(*part);
            body.push(b'\n');
        }
        let container = 4 + parts.len();
        // 編號 4 起的物件都在容器內。
        let offset = pdf.len();
        let head = format!(
            "{container} 0 obj\n<< /Type /ObjStm /N {} /First {} /Filter /Crypt /Length {} >>\nstream\n{index}",
            parts.len(),
            index.len(),
            index.len() + body.len()
        );
        pdf.extend(head.bytes());
        pdf.extend(body);
        pdf.extend(b"\nendstream\nendobj\n");
        entries.extend((0..parts.len()).map(|at| [2, container, at]));
        entries.push([1, offset, 0]);
    } else {
        for part in &parts {
            add(&mut pdf, part);
        }
    }
    let start = pdf.len();
    let (size, mut rows) = (entries.len() + 1, Vec::new());
    entries.push([1, start, 0]);
    for [kind, second, third] in entries {
        rows.push(u8::try_from(kind).unwrap_or(0));
        rows.extend(u32::try_from(second).unwrap_or(0).to_be_bytes());
        rows.extend(u16::try_from(third).unwrap_or(0).to_be_bytes());
    }
    let head = format!(
        "{} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 2] /Root 1 0 R /ID [{ID} {ID}] /Length {} \
         /Encrypt << /Filter /Standard /V 4 /R 4 /P -4 /O {OWNER} /U {USER} {filters} \
         /CF << /A << /CFM /{method} >> >> >> >>\nstream\n",
        size - 1,
        rows.len()
    );
    pdf.extend(head.bytes());
    pdf.extend(rows);
    pdf.extend(format!("\nendstream\nendobj\nstartxref\n{start}\n%%EOF\n").bytes());
    pdf
}

fn decrypt(pdf: &[u8]) -> Option<(usize, Vec<u8>)> {
    let cancel = AtomicBool::new(false);
    let document = PdfDocument::open(pdf, limits(), &cancel).ok()?;
    let pages = document.pages().len();
    match document.decrypt(Vec::new(), |completed, total| assert!(completed <= total)) {
        Ok((output, _)) => Some((pages, output)),
        Err(DecryptError::Write(error)) => panic!("寫入記憶體不會失敗：{error}"),
        Err(_) => None,
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((mode, rest)) = data.split_first() else {
        return;
    };
    // 其中一種方式直接讀取整份 PDF。
    let pdf = if data.starts_with(b"%PDF") {
        data.to_vec()
    } else {
        build(*mode, rest)
    };
    let Some((pages, output)) = decrypt(&pdf) else {
        return;
    };
    let cancel = AtomicBool::new(false);
    let document = PdfDocument::open(&output, limits(), &cancel).expect("重新開啟");
    assert_eq!(document.access(), Access::Unencrypted);
    assert_eq!(document.pages().len(), pages, "頁數");
    assert_eq!(
        decrypt(&pdf).map(|(_, again)| again),
        Some(output),
        "結果穩定"
    );
});
