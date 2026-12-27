//! 以任意位元組分析版面，並寫出 DOCX、ODT 與 Markdown。
#![no_main]

use std::io::sink;
use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf::convert::{Options, prepare};
use stardust_sea_pdf::output::{write_docx, write_markdown, write_odt};

fuzz_target!(|data: &[u8]| {
    let cancel = AtomicBool::new(false);
    let Ok(document) = prepare(data, &Options::default(), &cancel, |_| {}) else {
        return;
    };
    // Markdown 沒有座標與 XML 字元的限制，能分析就必須寫得出來。
    let markdown = write_markdown(&document, Vec::new(), "a (1).files", &cancel);
    let markdown = markdown.expect("Markdown");
    let text = std::str::from_utf8(&markdown).expect("UTF-8");
    assert!(text.chars().all(|ch| ch == '\n' || !ch.is_control()));
    // DOCX 與 ODT 都是 XML，結果必須一致。
    let docx = write_docx(&document, sink(), &cancel);
    let odt = write_odt(&document, sink(), &cancel);
    assert_eq!(docx.is_ok(), odt.is_ok(), "{docx:?} {odt:?}");
});
