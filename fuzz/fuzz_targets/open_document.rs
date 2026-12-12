//! 以任意位元組開啟文件，並依序讀取每一頁的內容串流。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use pdfword_engine::Limits;
use pdfword_engine::document::PdfDocument;

/// 縮小解碼上限讓每次執行維持在毫秒級；上限判斷走的是同一段程式。
fn limits() -> Limits {
    Limits {
        stream: 1 << 20,
        expanded: 8 << 20,
        buffers: 16 << 20,
        ..Limits::default()
    }
}

fuzz_target!(|data: &[u8]| {
    let cancel = AtomicBool::new(false);
    let Ok(mut doc) = PdfDocument::open(data, limits(), &cancel) else {
        return;
    };
    for index in 0..doc.pages().len() {
        if doc.visit_page_contents(index, |_| {}).is_err() {
            break;
        }
    }
    let usage = doc.buffer_usage();
    assert!(
        usage.live <= usage.limit,
        "存活的受管緩衝區超過上限：{usage:?}"
    );
});
