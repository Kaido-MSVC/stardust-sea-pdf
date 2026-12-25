//! 不需密碼即可開啟的加密檔案，結果與未加密的原始檔相同。
#![forbid(unsafe_code)]

use std::sync::atomic::AtomicBool;

use stardust_sea_pdf_engine::candidate::{Dpi, Page};
use stardust_sea_pdf_engine::content::{Event, WarningCause};
use stardust_sea_pdf_engine::document::{PdfDocument, ReadError};
use stardust_sea_pdf_engine::{Error, Limits};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("fixtures/encrypted/", $name, ".pdf")).as_slice()
    };
}

const PLAIN: &[u8] = fixture!("plain");

fn supported() -> [(&'static str, &'static [u8]); 9] {
    [
        ("rc4-40", fixture!("rc4-40")),
        ("rc4-64", fixture!("rc4-64")),
        ("rc4-104", fixture!("rc4-104")),
        ("rc4-128", fixture!("rc4-128")),
        ("rc4-crypt", fixture!("rc4-crypt")),
        ("rc4-128-v4", fixture!("rc4-128-v4")),
        ("aes-128", fixture!("aes-128")),
        ("aes-128-objects", fixture!("aes-128-objects")),
        ("aes-128-metadata", fixture!("aes-128-metadata")),
    ]
}

#[derive(Debug, PartialEq)]
struct Outcome {
    pixels: Vec<u8>,
    links: Vec<String>,
    jpegs: Vec<Vec<u8>>,
}

/// 頁面像素、連結位址，以及可直接取用的 JPEG。
fn outcome(pdf: &[u8]) -> Result<Outcome, ReadError> {
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(pdf, Limits::default(), &cancel)?;
    let scene = document.read_scene(0)?;
    let links = scene.links.iter().map(|link| link.uri.clone()).collect();
    let images = scene.events.iter().filter_map(|event| match event {
        Event::Image(image) => Some(&image.asset),
        _ => None,
    });
    let jpegs = images
        .filter_map(|asset| Some(asset.jpeg_data(pdf)?.to_vec()))
        .collect();
    let mut pixels = Vec::new();
    let page = Page::read(&mut document, 0, Dpi::D144).expect("頁面");
    let image = page.render(&cancel).expect("渲染");
    let rows = image.rows(&cancel, |row| {
        pixels.extend_from_slice(row);
        Ok(())
    });
    rows.expect("像素");
    Ok(Outcome {
        pixels,
        links,
        jpegs,
    })
}

fn refusal(pdf: &[u8]) -> ReadError {
    let cancel = AtomicBool::new(false);
    PdfDocument::open(pdf, Limits::default(), &cancel).expect_err("應拒絕")
}

/// 把第一個 `from` 換成同樣長度的 `to`，不影響物件位移。
fn replaced(pdf: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len(), "長度須相同");
    let at = pdf
        .windows(from.len())
        .position(|part| part == from)
        .expect("要替換的內容");
    let mut output = pdf.to_vec();
    output[at..at + to.len()].copy_from_slice(to);
    output
}

#[test]
fn files_without_a_password_match_the_original() {
    let expected = outcome(PLAIN).expect("原始檔");
    assert_eq!(expected.links, ["https://example.com/(a)"]);
    assert_eq!(expected.jpegs.len(), 1);
    assert!(expected.jpegs[0].starts_with(&[0xff, 0xd8]));
    for (name, pdf) in supported() {
        let actual = outcome(pdf).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(actual == expected, "{name}");
        let cancel = AtomicBool::new(false);
        let document = PdfDocument::open(pdf, Limits::default(), &cancel).expect("文件");
        assert!(document.allows_copying(), "{name}");
        assert_eq!(document.warnings(), [], "{name}");
    }
}

#[test]
fn passwords_and_unsupported_methods_are_told_apart() {
    for pdf in [fixture!("password-rc4"), fixture!("password-aes")] {
        let error = refusal(pdf);
        assert_eq!(error.code, Error::Password);
        assert!(error.to_string().starts_with("PDF 需要密碼"), "{error}");
    }
    let public_key = replaced(
        fixture!("aes-128"),
        b"/Filter /Standard",
        b"/Filter /Personal",
    );
    for pdf in [fixture!("aes-256"), &public_key] {
        let error = refusal(pdf);
        assert_eq!(error.code, Error::Encryption);
        assert!(
            error.to_string().starts_with("尚不支援此加密方式"),
            "{error}"
        );
    }
}

#[test]
fn copying_restrictions_are_reported() {
    for pdf in [fixture!("text-no-copy"), fixture!("text-no-copy-40")] {
        let cancel = AtomicBool::new(false);
        let document = PdfDocument::open(pdf, Limits::default(), &cancel).expect("文件");
        assert!(!document.allows_copying());
        let [warning] = document.warnings() else {
            panic!("{:?}", document.warnings());
        };
        assert_eq!(warning.cause, WarningCause::CopyingProhibited);
        // 權限參與金鑰推導，竄改後無法開啟。
        let forged = replaced(pdf, b"/P -20", b"/P -4 ");
        assert_eq!(refusal(&forged).code, Error::Password);
    }
}

/// 交叉引用損壞時不重建加密的檔案，也不誤報為需要密碼。
#[test]
fn damaged_encrypted_files_are_not_rebuilt() {
    for (name, pdf) in supported() {
        let end = pdf.iter().position(|byte| *byte == b'\n').expect("標頭") + 1;
        let shifted = [&pdf[..end], b"%shifted\n", &pdf[end..]].concat();
        let error = refusal(&shifted);
        assert_eq!(error.code, Error::Malformed, "{name}");
        assert!(error.to_string().contains("加密"), "{error}");
    }
}

/// 加密字典的欄位錯誤，以及個別位元組損壞，都不可造成 panic。
#[test]
fn damaged_dictionaries_and_data_are_errors() {
    let pdf = fixture!("aes-128");
    for (from, to) in [
        (&b"/StmF /StdCF"[..], &b"/StmF /Other"[..]),
        (b"/CFM /AESV2", b"/CFM /AESV9"),
        (b"/V 4", b"/V 9"),
        (b"/R 4", b"/R 9"),
    ] {
        assert_eq!(refusal(&replaced(pdf, from, to)).code, Error::Encryption);
    }
    assert_eq!(
        refusal(&replaced(pdf, b"/P -4", b"/P /a")).code,
        Error::Malformed
    );
    for (index, (_, pdf)) in supported().into_iter().enumerate() {
        for at in (index..pdf.len()).step_by(31) {
            let mut damaged = pdf.to_vec();
            damaged[at] ^= 0x15;
            let cancel = AtomicBool::new(false);
            let limits = Limits {
                buffers: 4 << 20,
                ..Limits::default()
            };
            if let Ok(mut document) = PdfDocument::open(&damaged, limits, &cancel) {
                let _ = document.read_scene(0);
                let usage = document.buffer_usage();
                assert!(usage.peak <= usage.limit + (1 << 16), "{usage:?}");
            }
        }
    }
}
