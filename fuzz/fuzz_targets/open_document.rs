//! 以任意位元組開啟文件，並依序解譯每一頁的內容串流。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::document::PdfDocument;

/// 縮小解碼上限讓每次執行維持在毫秒級；上限判斷走的是同一段程式。
fn limits() -> Limits {
    Limits {
        stream: 1 << 20,
        expanded: 8 << 20,
        buffers: 16 << 20,
        ops_per_page: 4_096,
        ..Limits::default()
    }
}

fuzz_target!(|data: &[u8]| {
    let cancel = AtomicBool::new(false);
    let Ok(mut doc) = PdfDocument::open(data, limits(), &cancel) else {
        return;
    };
    for index in 0..doc.pages().len() {
        if doc.read_scene(index).is_err() {
            break;
        }
    }
    let usage = doc.buffer_usage();
    assert!(
        usage.live <= usage.limit,
        "存活的受管緩衝區超過上限：{usage:?}"
    );
});
