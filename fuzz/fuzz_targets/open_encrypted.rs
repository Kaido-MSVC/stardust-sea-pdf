//! 金鑰有效的加密文件，內容為任意密文；或由任意位元組組成加密字典。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::document::PdfDocument;

const ID: &str = "<000102030405060708090a0b0c0d0e0f>";
const OWNER: &str = "<000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f>";
/// 空密碼的驗證值，與 `scripts/encryption/fixtures.py` 產生的測資相同。
const USERS: [&str; 2] = [
    "<cc91bc5a327f9690fffc958974998c0600000000000000000000000000000000>",
    "<cf8fbebf7e094e114577a5b4a8b2fd5c00000000000000000000000000000000>",
];

fn limits() -> Limits {
    Limits {
        stream: 1 << 20,
        expanded: 8 << 20,
        buffers: 16 << 20,
        ops_per_page: 4_096,
        ..Limits::default()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<< {entries} /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

/// 第一個位元組選擇加密方式，第二個決定字串長度，其餘依序為字串與串流的密文。
fn build(mode: u8, text: &[u8], data: &[u8]) -> Vec<u8> {
    let common = format!("/Filter /Standard /P -4 /O {OWNER}");
    let encrypt = match mode % 5 {
        0 => format!("{common} /V 2 /R 3 /Length 64 /U {}", USERS[0]).into_bytes(),
        kind @ 1..=3 => {
            let method = if kind == 1 { "V2" } else { "AESV2" };
            format!(
                "{common} /V 4 /R 4 /U {} /StmF /A /StrF /A /CF << /A << /CFM /{method} >> >>",
                USERS[1]
            )
            .into_bytes()
        }
        _ => text.to_vec(),
    };
    let filter = match mode / 5 % 4 {
        0 => "",
        1 => "/Filter /FlateDecode",
        2 => "/Filter /Crypt /DecodeParms << /Name /A >>",
        _ => "/Filter [/Crypt /FlateDecode] /DecodeParms [<< /Name /Identity >> null]",
    };
    let text = hex(text);
    let image = format!(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 \
         /ColorSpace [/Indexed /DeviceRGB 1 <{text}>] {filter}"
    );
    let bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 100 100] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents [5 0 R 4 0 R] /Annots [7 0 R] \
          /Resources << /XObject << /X 6 0 R >> >> >>"
            .to_vec(),
        stream(filter, data),
        stream(
            "/Filter [/Crypt] /DecodeParms [<< /Name /Identity >>]",
            b"/X Do",
        ),
        stream(&image, data),
        format!("<< /Subtype /Link /Rect [0 0 9 9] /A << /S /URI /URI <{text}> >> >>").into_bytes(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut table = String::new();
    for (index, body) in bodies.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
    }
    let (start, size) = (pdf.len(), bodies.len() + 1);
    pdf.extend(format!("xref\n0 {size}\n0000000000 65535 f \n{table}").bytes());
    pdf.extend(
        format!("trailer\n<< /Size {size} /Root 1 0 R /ID [{ID} {ID}] /Encrypt << ").bytes(),
    );
    pdf.extend(encrypt);
    pdf.extend(format!(" >> >>\nstartxref\n{start}\n%%EOF\n").bytes());
    pdf
}

fuzz_target!(|data: &[u8]| {
    let [mode, split, rest @ ..] = data else {
        return;
    };
    let (text, data) = rest.split_at(rest.len().min(usize::from(*split)));
    let pdf = build(*mode, text, data);
    let cancel = AtomicBool::new(false);
    let mut doc = match PdfDocument::open(&pdf, limits(), &cancel) {
        Ok(doc) => doc,
        // 固定的加密字典必須能以空密碼開啟。
        Err(error) => {
            assert!(
                mode % 5 == 4 || error.code != stardust_sea_pdf_engine::Error::Password,
                "{error}"
            );
            return;
        }
    };
    let _ = doc.read_scene(0);
    let usage = doc.buffer_usage();
    assert!(
        usage.live <= usage.limit,
        "存活的受管緩衝區超過上限：{usage:?}"
    );
});
