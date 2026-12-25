//! 交叉引用損壞時，由物件標頭重建索引。
#![forbid(unsafe_code)]

use std::io::Write;
use std::sync::atomic::AtomicBool;

use flate2::{Compression, write::ZlibEncoder};
use stardust_sea_pdf_engine::content::{Event, WarningCause};
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Error, Limits};

const CATALOG: &[u8] = b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n";
const PAGES: &[u8] = b"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n";
const PAGE: &[u8] = b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
    /Contents 4 0 R >>\nendobj\n";
const TRAILER: &[u8] = b"trailer\n<< /Size 9 /Root 1 0 R >>\n";
/// 位移一律錯誤的表格與結尾。
const END: &[u8] = b"startxref\n12\n%%EOF\n";

fn compress(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("寫入記憶體");
    encoder.finish().expect("壓縮")
}

fn stream(id: u32, entries: &str, length: usize, data: &[u8]) -> Vec<u8> {
    let head = format!("{id} 0 obj\n<< {entries} /Length {length} >>\nstream\n");
    [head.as_bytes(), data, b"\nendstream\nendobj\n"].concat()
}

fn squares(count: usize) -> Vec<u8> {
    stream(4, "", 13 * count, &b"1 1 5 5 re f\n".repeat(count))
}

fn file(parts: &[&[u8]]) -> Vec<u8> {
    [&[b"%PDF-1.7\n".as_slice()], parts].concat().concat()
}

/// 頁面的路徑數，以及是否回報重建。
fn read(pdf: &[u8], limits: Limits) -> Result<(usize, bool), Error> {
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(pdf, limits, &cancel).map_err(|error| error.code)?;
    let rebuilt = document
        .warnings()
        .iter()
        .any(|warning| warning.cause == WarningCause::Rebuilt);
    let scene = document.read_scene(0).map_err(|error| error.code)?;
    let paths = |event: &&Event| matches!(event, Event::Path(_));
    Ok((scene.events.iter().filter(paths).count(), rebuilt))
}

fn paths(pdf: &[u8]) -> Result<(usize, bool), Error> {
    read(pdf, Limits::default())
}

#[test]
fn damaged_xref_is_rebuilt_from_object_headers() {
    let content = squares(1);
    let body = [CATALOG, PAGES, PAGE, &content];
    let whole = file(&[&body.concat(), TRAILER, END]);
    assert_eq!(paths(&whole), Ok((1, true)));
    // 檔案在結尾之前截斷，沒有 trailer 時由 Catalog 找到根物件。
    assert_eq!(paths(&file(&body)), Ok((1, true)));
    // 表格格式正確，但位移都偏了一個位元組。
    let offset = |part: usize| 9 + body[..part].iter().map(|part| part.len()).sum::<usize>();
    for (shift, rebuilt) in [(0, false), (1, true)] {
        let rows: Vec<_> = (0..4)
            .map(|part| format!("{:010} 00000 n \n", offset(part) - shift))
            .collect();
        let table = format!("xref\n0 5\n0000000000 65535 f \n{}", rows.concat());
        let end = format!("startxref\n{}\n%%EOF\n", offset(4));
        let pdf = file(&[&body.concat(), table.as_bytes(), TRAILER, end.as_bytes()]);
        assert_eq!(paths(&pdf), Ok((1, rebuilt)), "偏移 {shift}");
    }
}

/// 索引漏列的頁面若仍在檔案中，由重建取回。已釋放或確實不存在的物件則略過。
#[test]
fn pages_missing_from_the_index_are_looked_up_in_the_file() {
    let pages = b"2 0 obj\n<< /Type /Pages /Count 2 /Kids [3 0 R 5 0 R] >>\nendobj\n";
    let content = squares(1);
    let second = PAGE.to_vec();
    let second = [b"5".as_slice(), &second[1..]].concat();
    let free = "0000000000 00001 f \n";
    for (row, extra, expected) in [
        ("", second.as_slice(), (2, true)),
        ("", b"", (1, false)),
        (free, second.as_slice(), (1, false)),
    ] {
        let body = [CATALOG, pages, PAGE, &content, extra];
        let offset = |part: usize| 9 + body[..part].iter().map(|part| part.len()).sum::<usize>();
        let rows: Vec<_> = (0..4)
            .map(|part| format!("{:010} 00000 n \n", offset(part)))
            .collect();
        let count = 5 + usize::from(!row.is_empty());
        let rows = rows.concat();
        let table = format!("xref\n0 {count}\n0000000000 65535 f \n{rows}{row}");
        let end = format!("startxref\n{}\n%%EOF\n", offset(5));
        let pdf = file(&[&body.concat(), table.as_bytes(), TRAILER, end.as_bytes()]);
        let cancel = AtomicBool::new(false);
        let document = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("可開啟");
        let found = (document.pages().len(), !document.warnings().is_empty());
        assert_eq!(found, expected);
    }
}

#[test]
fn the_last_object_with_the_same_number_is_used() {
    let (old, new) = (squares(1), squares(3));
    let pdf = file(&[CATALOG, &old, PAGES, PAGE, TRAILER, &new, END]);
    assert_eq!(paths(&pdf), Ok((3, true)));
    // 串流資料中看似物件的文字不是物件。
    let fake = stream(8, "", 24, b"4 0 obj\n<< >>\nendobj\n....");
    let pdf = file(&[CATALOG, &new, PAGES, PAGE, &fake, TRAILER, END]);
    assert_eq!(paths(&pdf), Ok((3, true)));
}

#[test]
fn stream_length_falls_back_to_the_end_marker() {
    for length in [0, 5, 11, 13, 4000] {
        let content = stream(4, "", length, b"1 1 5 5 re f");
        let pdf = file(&[CATALOG, PAGES, PAGE, &content, TRAILER, END]);
        assert_eq!(paths(&pdf), Ok((1, true)), "長度 {length}");
    }
}

#[test]
fn compressed_objects_follow_file_order() {
    let header = format!("2 0 3 {} ", 60);
    let pages = format!("{:<60}", "<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>";
    let data = compress(format!("{header}{pages}{page}").as_bytes());
    let entries = format!(
        "/Type /ObjStm /N 2 /First {} /Filter /FlateDecode",
        header.len()
    );
    let objects = stream(5, &entries, data.len(), &data);
    let index = stream(6, "/Type /XRef /Size 7 /Root 1 0 R", 3, b"bad");
    let content = squares(1);
    let empty = b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>\nendobj\n";
    let pdf = file(&[CATALOG, empty, &objects, &content, &index, END]);
    assert_eq!(paths(&pdf), Ok((1, true)), "物件串流在後");
    let pdf = file(&[CATALOG, &objects, empty, &content, &index, END]);
    assert_eq!(paths(&pdf), Ok((0, true)), "單獨的物件在後");
}

/// 以文字模式複製檔案會把 CR LF 改成 LF。只在檢查碼相符時補回。
#[test]
fn a_lost_carriage_return_is_restored_only_with_a_matching_checksum() {
    let (data, at) = (1_u32..)
        .find_map(|seed| {
            let text: Vec<_> = (0..400_u32)
                .map(|i| {
                    format!(
                        "{} {} 5 5 re f\n",
                        (i * seed * 7919) % 97,
                        (i * i * seed) % 89
                    )
                })
                .collect();
            let data = compress(text.concat().as_bytes());
            let at = data.windows(2).position(|pair| pair == b"\r\n")?;
            Some((data, at))
        })
        .expect("含有 CR LF 的壓縮資料");
    let mut lost = data.clone();
    lost.remove(at);
    let content = |data: &[u8]| stream(4, "/Filter /FlateDecode", data.len() + 1, data);
    let pdf = file(&[CATALOG, PAGES, PAGE, &content(&lost), TRAILER, END]);
    assert_eq!(paths(&pdf), Ok((400, true)));
    let mut broken = data;
    broken[at + 4] ^= 0x55;
    let pdf = file(&[CATALOG, PAGES, PAGE, &content(&broken), TRAILER, END]);
    // 補不回時保留能解出的部分。
    let (count, rebuilt) = paths(&pdf).expect("部分內容");
    assert!(rebuilt && (1..400).contains(&count), "{count}");
}

#[test]
fn rebuilding_does_not_bypass_encryption() {
    let content = squares(1);
    let body = [CATALOG, PAGES, PAGE, &content].concat();
    let handler = b"7 0 obj\n<< /Filter /Standard /V 1 /R 2 /O (a) /U (b) /P -4 >>\nendobj\n";
    let xref = stream(
        6,
        "/Type /XRef /Size 7 /Root 1 0 R /Encr#79pt 7 0 R",
        3,
        b"bad",
    );
    for parts in [
        &[
            &body,
            &b"trailer\n<< /Root 1 0 R /Encrypt 7 0 R >>\n"[..],
            END,
        ][..],
        // 較舊的修訂已加密。
        &[
            &b"trailer\n<< /Root 1 0 R /Encrypt 7 0 R >>\n"[..],
            &body,
            TRAILER,
            END,
        ],
        // trailer 本身損壞或遺失。
        &[&body, b"trailer\n<< /Root 1 0 R /Encrypt 7 0", END],
        &[&body, handler, END],
        &[&body, &xref, END],
    ] {
        let pdf = file(parts);
        assert_eq!(paths(&pdf), Err(Error::Malformed));
        let cancel = AtomicBool::new(false);
        let error = PdfDocument::open(&pdf, Limits::default(), &cancel);
        let message = error.expect_err("已加密").to_string();
        assert!(message.contains("檔案已加密，無法重建"), "{message}");
    }
}

#[test]
fn rebuilt_documents_keep_limits_cancellation_and_page_checks() {
    let content = squares(1);
    let body = [CATALOG, PAGES, PAGE, &content].concat();
    let pdf = file(&[&body, TRAILER, END]);
    let limits = Limits {
        pages: 0,
        ..Limits::default()
    };
    assert_eq!(read(&pdf, limits), Err(Error::Limit));
    let cancel = AtomicBool::new(true);
    let error = PdfDocument::open(&pdf, Limits::default(), &cancel).expect_err("已取消");
    assert_eq!(error.code, Error::Cancelled);
    // 頁面樹不完整，或只有垃圾資料時，回報原本的錯誤。
    let missing = file(&[CATALOG, PAGES, &content, TRAILER, END]);
    assert_eq!(paths(&missing), Err(Error::Malformed));
    let cancel = AtomicBool::new(false);
    let error = PdfDocument::open(&missing, Limits::default(), &cancel).expect_err("缺頁");
    assert_eq!(error.offset, Some(12));
    assert_eq!(
        paths(b"%PDF-1.7\n1 0 obj obj 2 obj stream"),
        Err(Error::Malformed)
    );
}
