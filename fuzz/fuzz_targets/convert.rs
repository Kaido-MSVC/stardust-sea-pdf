//! 以任意位元組分析版面，並寫出 DOCX 與 ODT。
#![no_main]

use std::io::sink;
use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf::convert::{Options, prepare};
use stardust_sea_pdf::output::{write_docx, write_odt};

fuzz_target!(|data: &[u8]| {
    let cancel = AtomicBool::new(false);
    let Ok(document) = prepare(data, &Options::default(), &cancel, |_| {}) else {
        return;
    };
    // 能分析的文件，兩種格式的結果必須一致。
    let docx = write_docx(&document, sink(), &cancel);
    let odt = write_odt(&document, sink(), &cancel);
    assert_eq!(docx.is_ok(), odt.is_ok(), "{docx:?} {odt:?}");
});
