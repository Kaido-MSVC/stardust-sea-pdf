//! 反覆讀取同一份文件時，整份文件的額度與記憶體不會持續消耗。

use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use super::PdfDocument;
use crate::syntax::resolver::Totals;
use crate::{Error, Limits};

/// 物件 1 是 Catalog，2 是頁面樹，3 與 4 是頁面，內容分別是物件 5 與 6，7 是字型。
///
/// 物件 8 損壞，每次讀取都會重新解析。物件 9 沒有正確的 `Length`，必須尋找終點。
fn sample() -> Vec<u8> {
    let page = |contents: usize| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {contents} 0 R \
             /Resources << /Font << /F 7 0 R /X 8 0 R >> >> /Annots 9 0 R >>"
        )
    };
    let content = |text: &str| {
        let mut hex = String::new();
        for byte in format!("BT /F 10 Tf ({text}) Tj /X 10 Tf ({text}) Tj ET").bytes() {
            write!(hex, "{byte:02x}").expect("字串");
        }
        hex.push('>');
        format!(
            "<< /Length {} /Filter /ASCIIHexDecode >>\nstream\n{hex}\nendstream",
            hex.len()
        )
    };
    let bodies = [
        "<< /Type /Catalog /Pages 2 0 R /Names 9 0 R >>".to_owned(),
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>".to_owned(),
        page(5),
        page(6),
        content("one"),
        content("two"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 32 /LastChar 126 \
         /Widths 10 0 R /Encoding /WinAnsiEncoding >>"
            .to_owned(),
        "<< /Type /Font /A [1 2 3 4 5 6 7 8 9 >>".to_owned(),
        "<< /Length 1 >>\nstream\n0123456789\nendstream".to_owned(),
        format!("[{}]", "500 ".repeat(95)),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut table = String::new();
    for (index, body) in bodies.iter().enumerate() {
        writeln!(table, "{:010} 00000 n ", pdf.len()).expect("字串");
        pdf.extend(format!("{} 0 obj\n{body}\nendobj\n", index + 1).bytes());
    }
    let (start, size) = (pdf.len(), bodies.len() + 1);
    pdf.extend(
        format!(
            "xref\n0 {size}\n0000000000 65535 f \n{table}trailer\n\
             << /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
        )
        .bytes(),
    );
    pdf
}

fn text(document: &mut PdfDocument<'_>, index: usize) -> Result<usize, Error> {
    let read = document.read_text_scene(index);
    read.map(|scene| scene.cells.len())
        .map_err(|error| error.code)
}

#[test]
fn reading_a_page_again_uses_no_more_of_the_document_total() {
    let (pdf, cancel) = (sample(), AtomicBool::new(false));
    let mut document = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("開啟");
    let whole = document.resolver.totals();
    let found = text(&mut document, 0).expect("第 1 頁");
    let after = document.resolver.totals();
    let cost = whole.left - after.left;
    assert!(cost > 0, "第一次讀取要計入");

    // 只夠兩頁各讀一次。
    let mut document = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("開啟");
    document.resolver.set_totals(Totals {
        left: cost * 2,
        ..whole
    });
    for _ in 0..50 {
        assert_eq!(text(&mut document, 0), Ok(found));
    }
    assert_eq!(document.resolver.totals().left, cost);
    for _ in 0..50 {
        assert_eq!(text(&mut document, 1), Ok(found));
        assert_eq!(text(&mut document, 0), Ok(found));
    }
    assert_eq!(document.resolver.totals().left, 0);
}

#[test]
fn the_document_total_still_stops_the_first_reading() {
    let (pdf, cancel) = (sample(), AtomicBool::new(false));
    let mut document = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("開啟");
    let whole = document.resolver.totals();
    let found = text(&mut document, 0).expect("第 1 頁");
    let cost = whole.left - document.resolver.totals().left;

    let mut document = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("開啟");
    document.resolver.set_totals(Totals {
        left: cost * 2 - 1,
        ..whole
    });
    assert_eq!(text(&mut document, 0), Ok(found));
    // 重讀第 1 頁不會讓第 2 頁得到更多額度，失敗後也不會越試越少。
    for _ in 0..5 {
        assert_eq!(text(&mut document, 1), Err(Error::Limit));
        assert_eq!(text(&mut document, 0), Ok(found));
    }
    let error = document.read_text_scene(1).expect_err("超過總量");
    assert!(error.to_string().contains("總量過大"), "{error}");

    // 每頁的上限不因重讀而放寬。
    let limits = Limits {
        expanded: 8,
        ..Limits::default()
    };
    let mut document = PdfDocument::open(&pdf, limits, &cancel).expect("開啟");
    for _ in 0..3 {
        assert_eq!(text(&mut document, 0), Err(Error::Limit));
    }
}

#[test]
fn repeated_calls_leave_every_total_and_the_memory_unchanged() {
    let (pdf, cancel) = (sample(), AtomicBool::new(false));
    let mut document = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("開啟");
    let round = |document: &mut PdfDocument<'_>| {
        for index in 0..2 {
            text(document, index).expect("文字");
            document.links(index).expect("連結");
        }
        document.info().expect("資訊");
        // 取消後重試也不重複計入。
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(text(document, 0), Err(Error::Cancelled));
        cancel.store(false, Ordering::Relaxed);
        let resolver = &document.resolver;
        (
            resolver.totals(),
            resolver.syntax_usage(),
            resolver.buffer_usage(),
            resolver.cached(),
        )
    };
    let first = round(&mut document);
    for _ in 0..50 {
        assert_eq!(round(&mut document), first);
    }
}
