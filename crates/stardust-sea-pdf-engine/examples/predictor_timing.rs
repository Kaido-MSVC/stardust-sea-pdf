//! 量測單一 64 MiB 等級內容串流的預測器還原耗時。
//!
//! 以 `cargo run --release --offline --locked -p stardust-sea-pdf-engine --example predictor_timing` 執行。
//! 每個情境建立一份合成 PDF，交錯執行 `ROUNDS` 輪，計時範圍只含 `visit_page_contents`。
#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::document::PdfDocument;

const ROUNDS: usize = 7;
const ROW_BYTES: usize = 8192;

struct Case {
    name: &'static str,
    params: String,
    raw_len: usize,
    decoded_len: usize,
    pdf: Vec<u8>,
}

/// 固定種子的線性同餘產生器，讓壓縮後大小與內容可重現。
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state.to_be_bytes()[0]
        })
        .collect()
}

fn compress(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).expect("可壓縮合成資料");
    encoder.finish().expect("可結束壓縮")
}

fn pdf_with_stream(dict: &str, stream: &[u8]) -> Vec<u8> {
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

fn case(name: &'static str, params: &str, raw: &[u8], decoded_len: usize) -> Case {
    let dict = format!("/Filter /FlateDecode /DecodeParms << {params} >>");
    Case {
        name,
        params: params.to_owned(),
        raw_len: raw.len(),
        decoded_len,
        pdf: pdf_with_stream(&dict, &compress(raw)),
    }
}

fn png_rows(rows: usize, kind: u8) -> Vec<u8> {
    let mut raw = Vec::with_capacity(rows * (ROW_BYTES + 1));
    for chunk in noise(rows * ROW_BYTES, 7).chunks(ROW_BYTES) {
        raw.push(kind);
        raw.extend_from_slice(chunk);
    }
    raw
}

fn measure(case: &Case) -> Duration {
    let flag = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&case.pdf, Limits::default(), &flag).expect("合成 PDF 有效");
    let mut length = 0;
    let started = Instant::now();
    doc.visit_page_contents(0, |part| length += part.len())
        .expect("預測器還原成功");
    let elapsed = started.elapsed();
    assert_eq!(length, case.decoded_len, "{} 解碼長度", case.name);
    elapsed
}

fn main() {
    let tiff_rows = 8192;
    let png_row_count = 8000;
    let flat = noise(tiff_rows * ROW_BYTES, 3);
    let cases = [
        case("Flate 無預測器", "/Predictor 1", &flat, flat.len()),
        case(
            "TIFF 1 位元",
            "/Predictor 2 /BitsPerComponent 1 /Columns 65536",
            &flat,
            flat.len(),
        ),
        case(
            "TIFF 8 位元",
            "/Predictor 2 /BitsPerComponent 8 /Columns 8192",
            &flat,
            flat.len(),
        ),
        case(
            "TIFF 16 位元",
            "/Predictor 2 /BitsPerComponent 16 /Columns 4096",
            &flat,
            flat.len(),
        ),
        case(
            "PNG Up 8 位元",
            "/Predictor 15 /Columns 8192",
            &png_rows(png_row_count, 2),
            png_row_count * ROW_BYTES,
        ),
        case(
            "PNG Paeth 8 位元",
            "/Predictor 15 /Columns 8192",
            &png_rows(png_row_count, 4),
            png_row_count * ROW_BYTES,
        ),
    ];
    let mut samples = vec![Vec::new(); cases.len()];
    for _ in 0..ROUNDS {
        for (case, times) in cases.iter().zip(&mut samples) {
            times.push(measure(case));
        }
    }
    println!("輪數 {ROUNDS}，交錯執行；計時只含 visit_page_contents");
    println!("情境 | DecodeParms | 解壓輸出 | 還原後 | 中位數 ms | 最小 ms | 最大 ms | MiB/s");
    for (case, times) in cases.iter().zip(&mut samples) {
        times.sort();
        let median = times[times.len() / 2];
        let mib =
            f64::from(u32::try_from(case.decoded_len).expect("小於 4 GiB")) / f64::from(1 << 20);
        println!(
            "{} | {} | {} | {} | {:.1} | {:.1} | {:.1} | {:.0}",
            case.name,
            case.params,
            case.raw_len,
            case.decoded_len,
            median.as_secs_f64() * 1e3,
            times[0].as_secs_f64() * 1e3,
            times[times.len() - 1].as_secs_f64() * 1e3,
            mib / median.as_secs_f64(),
        );
    }
}
