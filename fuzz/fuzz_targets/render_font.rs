//! 將任意位元組當成 TrueType 指令，包進合成字型與 PDF，執行後渲染整頁。
//!
//! 前四個位元組決定點數、堆疊大小與三段程式的分界，其餘依序是字型程式、控制值程式
//! 與字形程式。字型家族名稱取自 skrifa 的內建清單，讓引擎判定為需要執行指令。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::candidate::{Dpi, Page};
use stardust_sea_pdf_engine::document::PdfDocument;

const FAMILY: &str = "DFKaiSho-SB";

fn words(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn short(value: usize) -> u16 {
    u16::try_from(value).expect("輸入長度有上限")
}

fn long(value: usize) -> [u8; 4] {
    u32::try_from(value).expect("輸入長度有上限").to_be_bytes()
}

fn font(points: u16, stack: u16, font: &[u8], control: &[u8], glyph: &[u8]) -> Vec<u8> {
    let mut glyf = words(&[1, 0, 0, 1000, 1000, points - 1, short(glyph.len())]);
    glyf.extend(glyph);
    // 旗標 0x36 與 0x37 交錯：線外與線上點，座標為正的單位元組位移。
    glyf.extend((0..points).map(|i| if i % 3 == 1 { 0x36 } else { 0x37 }));
    glyf.extend((0..points).map(|i| if i % 2 == 0 { 40 } else { 3 }));
    glyf.extend((0..points).map(|i| if i % 3 == 0 { 50 } else { 5 }));
    glyf.resize(glyf.len().next_multiple_of(4), 0);
    let mut head = vec![0; 54];
    head[18..20].copy_from_slice(&1024_u16.to_be_bytes());
    head[51] = 1;
    let mut hhea = vec![0; 36];
    hhea[35] = 1;
    let family: Vec<u8> = FAMILY.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let mut name = words(&[0, 1, 18, 3, 1, 0x409, 1, short(family.len()), 0]);
    name.extend(family);
    let tables: [(&[u8; 4], Vec<u8>); 10] = [
        (b"cvt ", words(&[64, 128, 256, 512])),
        (b"fpgm", font.to_vec()),
        (b"glyf", glyf.clone()),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", words(&[500, 0])),
        (b"loca", [long(0), long(glyf.len())].concat()),
        (
            b"maxp",
            words(&[1, 0, 1, points, 1, 0, 0, 2, 16, 16, 16, 0, stack, 0, 0, 0]),
        ),
        (b"name", name),
        (b"prep", control.to_vec()),
    ];
    let mut out = vec![0, 1, 0, 0];
    out.extend(words(&[10, 128, 3, 32]));
    let mut payload = Vec::new();
    for (tag, data) in &tables {
        out.extend(*tag);
        out.extend([0; 4]);
        out.extend(long(12 + 16 * tables.len() + payload.len()));
        out.extend(long(data.len()));
        payload.extend(data);
        payload.resize(payload.len().next_multiple_of(4), 0);
    }
    out.extend(payload);
    out
}

fn document(font: &[u8], content: &[u8]) -> Vec<u8> {
    let stream = |data: &[u8]| {
        let head = format!("<< /Length {} >>\nstream\n", data.len());
        [head.as_bytes(), data, b"\nendstream"].concat()
    };
    let bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 16 16] /Contents 4 0 R /Resources << /Font << /F 5 0 R >> >> >>".to_vec(),
        stream(content),
        b"<< /Type /Font /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H /DescendantFonts [6 0 R] >>".to_vec(),
        b"<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor << /FontFile2 7 0 R >> >>".to_vec(),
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
            "xref\n0 8\n0000000000 65535 f \n{entries}trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .bytes(),
    );
    pdf
}

fuzz_target!(|data: &[u8]| {
    let [points, stack, first, second, code @ ..] = data else {
        return;
    };
    if code.len() > 1024 {
        return;
    }
    let first = usize::from(*first).min(code.len());
    let second = (first + usize::from(*second)).min(code.len());
    let font = font(
        u16::from(points % 48) + 3,
        u16::from(*stack) + 1,
        &code[..first],
        &code[first..second],
        &code[second..],
    );
    // 最高位元決定是否再加上描邊。
    let content: &[u8] = if points & 0x80 == 0 {
        b"BT /F 12 Tf 2 2 Td <0000> Tj ET"
    } else {
        b"BT /F 12 Tf 2 2 Td 2 Tr .5 w <0000> Tj ET"
    };
    let pdf = document(&font, content);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("合成文件有效");
    if let Ok(page) = Page::read(&mut doc, 0, Dpi::D144) {
        if let Ok(image) = page.render(&cancel) {
            let [width, height] = image.size();
            let mut bytes = 0;
            image
                .rows(&cancel, |row| {
                    bytes += row.len();
                    Ok(())
                })
                .expect("已完成的頁面可以輸出");
            assert_eq!(bytes, width * height * 4);
        }
    }
    assert_eq!(doc.buffer_usage().live, 0, "緩衝區未歸還");
});
