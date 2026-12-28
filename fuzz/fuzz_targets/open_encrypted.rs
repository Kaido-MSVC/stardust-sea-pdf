//! 金鑰有效的加密文件，內容為任意密文；或由任意位元組組成加密字典。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Access, Error, Limits, Password};

const ID: &str = "<000102030405060708090a0b0c0d0e0f>";
const OWNER: &str = "<000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f>";
/// 空密碼的驗證值，與 `scripts/encryption/fixtures.py` 產生的測資相同。
const USERS: [&str; 2] = [
    "<cc91bc5a327f9690fffc958974998c0600000000000000000000000000000000>",
    "<cf8fbebf7e094e114577a5b4a8b2fd5c00000000000000000000000000000000>",
];

/// R6 與 R5 的驗證值與加密的檔案金鑰，取自測資 `aes-256` 與 `aes-256-r5`。
const LONG: [(u8, &str); 2] = [
    (6, "/O <cab9dfe1b264b93d6d124c6ff5e0bf24e4950159cc87bb64e68a42a20c481853f2748eb5d5f8ffd13f093c5bf71d01c1> /OE <e3bf41261c99c6a18f21c6a3a7fb87a200afda100db33c164add81b39345bb99> /U <a3664731afb53a39875b2fa7e1e95f0b25df83d7402d6edcd441e9c48979190f501d1799c0857de3b48ec3f9fc9dd363> /UE <0b3d604553baaaacd0e8c50b25340ddb5a1748af4a38200d19dd9d85a0b6b938> /Perms <bc1a526e3068cd3e2ba777bdad95fc58>"),
    (5, "/O <14fb577dab977b1ba2242613cb3016140074a0a8be7f6d6c0931d135c2fd4345268f2e4cbe02e3102981e2dfca9889c0> /OE <129f9391e6177a53daffca215366366547761ce0ff55501cde4e0b780b427070> /U <219ba578a8a4f2a02a34b6bdcaf04763ec9b5b0a421efa43ecc70618a50919d3299a4386d1d7041ef7c2deb3ff173013> /UE <58ba5adaaf01aa3f5671f61516b74d4f472e9eaa2c41c663c752f2f653258ca0> /Perms <98cd4a034d20a93cf857baba1fecf2dd>"),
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
    let encrypt = match mode % 7 {
        0 => format!("{common} /V 2 /R 3 /Length 64 /U {}", USERS[0]).into_bytes(),
        kind @ 1..=3 => {
            let method = if kind == 1 { "V2" } else { "AESV2" };
            format!(
                "{common} /V 4 /R 4 /U {} /StmF /A /StrF /A /CF << /A << /CFM /{method} >> >>",
                USERS[1]
            )
            .into_bytes()
        }
        kind @ 5..=6 => {
            let (revision, values) = LONG[usize::from(kind - 5)];
            format!(
                "/Filter /Standard /P -4 /V 5 /R {revision} {values} \
                 /StmF /A /StrF /A /CF << /A << /CFM /AESV3 >> >>"
            )
            .into_bytes()
        }
        _ => text.to_vec(),
    };
    let filter = match mode / 7 % 4 {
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

/// 沒有密碼、測資 `aes-256` 與 `aes-256-r5` 的擁有者密碼，或任意文字。
fn password(mode: u8, text: &[u8], data: &[u8]) -> Option<Password> {
    let text = match mode / 28 % 4 {
        0 => return None,
        1 => "owner".to_owned(),
        2 => String::from_utf8_lossy(text).into_owned(),
        _ => String::from_utf8_lossy(data).into_owned(),
    };
    let valid = text.len() <= Password::MAX_BYTES;
    let password = Password::new(text);
    assert_eq!(password.is_ok(), valid);
    password.ok()
}

fuzz_target!(|data: &[u8]| {
    let [mode, split, rest @ ..] = data else {
        return;
    };
    let (text, data) = rest.split_at(rest.len().min(usize::from(*split)));
    let pdf = build(*mode, text, data);
    let cancel = AtomicBool::new(false);
    let password = password(*mode, text, data);
    let opened = PdfDocument::open_with_password(&pdf, limits(), &cancel, password.as_ref());
    let mut doc = match opened {
        Ok(doc) => doc,
        // 固定的加密字典必須能以空密碼開啟，輸入錯誤的密碼也一樣。
        Err(error) => {
            let refused = matches!(error.code, Error::Password | Error::IncorrectPassword);
            assert!(mode % 7 == 4 || !refused, "{error}");
            return;
        }
    };
    if mode % 7 > 4 && mode / 28 % 4 == 1 {
        assert_eq!(doc.access(), Access::Owner);
        assert_eq!(doc.warnings(), []);
    }
    let _ = doc.read_scene(0);
    let usage = doc.buffer_usage();
    assert!(
        usage.live <= usage.limit,
        "存活的受管緩衝區超過上限：{usage:?}"
    );
});
