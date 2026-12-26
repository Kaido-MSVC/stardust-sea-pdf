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

fn supported() -> [(&'static str, &'static [u8]); 17] {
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
        ("aes-256", fixture!("aes-256")),
        ("aes-256-objects", fixture!("aes-256-objects")),
        ("aes-256-metadata", fixture!("aes-256-metadata")),
        ("aes-256-owner", fixture!("aes-256-owner")),
        ("aes-256-r5", fixture!("aes-256-r5")),
        ("aes-256-r5-objects", fixture!("aes-256-r5-objects")),
        ("aes-256-r5-metadata", fixture!("aes-256-r5-metadata")),
        ("aes-256-r5-owner", fixture!("aes-256-r5-owner")),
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

fn position(pdf: &[u8], text: &[u8]) -> usize {
    pdf.windows(text.len())
        .position(|part| part == text)
        .expect("要尋找的內容")
}

/// 把第一個 `from` 換成同樣長度的 `to`，不影響物件位移。
fn replaced(pdf: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len(), "長度須相同");
    let at = position(pdf, from);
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
    for pdf in [
        fixture!("password-rc4"),
        fixture!("password-aes"),
        fixture!("password-aes-256"),
        fixture!("password-aes-256-r5"),
    ] {
        let error = refusal(pdf);
        assert_eq!(error.code, Error::Password);
        assert!(error.to_string().starts_with("PDF 需要密碼"), "{error}");
    }
    for pdf in [fixture!("aes-128"), fixture!("aes-256")] {
        // 公開金鑰與自訂的安全處理程式。
        let error = refusal(&replaced(pdf, b"/Filter /Standard", b"/Filter /Personal"));
        assert_eq!(error.code, Error::Encryption);
        assert!(
            error.to_string().starts_with("尚不支援此加密方式"),
            "{error}"
        );
    }
}

/// 開啟後是否允許複製，以及文件層級的警告。
fn permissions(pdf: &[u8]) -> (bool, Vec<WarningCause>) {
    let cancel = AtomicBool::new(false);
    let document = PdfDocument::open(pdf, Limits::default(), &cancel).expect("文件");
    let causes = document.warnings().iter().map(|warning| warning.cause);
    (document.allows_copying(), causes.collect())
}

/// AES-256 的 `P` 可以竄改而不影響金鑰，因此以 `Perms` 核對並採用較嚴格的設定。
#[test]
fn aes_256_permissions_are_verified() {
    use WarningCause::{CopyingProhibited, PermissionsMismatch};
    for pdf in [
        fixture!("text-no-copy-256"),
        fixture!("text-no-copy-256-r5"),
    ] {
        assert_eq!(permissions(pdf), (false, vec![CopyingProhibited]));
        let forged = replaced(pdf, b"/P -20", b"/P -4 ");
        let expected = (false, vec![PermissionsMismatch, CopyingProhibited]);
        assert_eq!(permissions(&forged), expected);
        // 連同 `Perms` 一起破壞或移除時，同樣不能取得權限。
        let at = position(&forged, b"/Perms <") + b"/Perms <".len();
        let mut broken = forged.clone();
        broken[at] = if broken[at] == b'0' { b'1' } else { b'0' };
        assert_eq!(permissions(&broken), expected);
        let missing = replaced(&forged, b"/Perms <", b"/Other <");
        assert_eq!(permissions(&missing), expected);
    }
    for pdf in [fixture!("aes-256"), fixture!("aes-256-r5")] {
        assert_eq!(permissions(pdf), (true, vec![]));
        let stricter = replaced(pdf, b"/P -4", b"/P -5");
        assert_eq!(permissions(&stricter), (true, vec![PermissionsMismatch]));
        let stricter = replaced(pdf, b"/P -4", b"/P 0 ");
        let expected = (false, vec![PermissionsMismatch, CopyingProhibited]);
        assert_eq!(permissions(&stricter), expected);
    }
    // 只有中繼資料的旗標不同時，權限不變。
    for pdf in [
        fixture!("aes-256-metadata"),
        fixture!("aes-256-r5-metadata"),
    ] {
        let flag = replaced(pdf, b"/EncryptMetadata false", b"/EncryptMetadata true ");
        assert_eq!(permissions(&flag), (true, vec![PermissionsMismatch]));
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
    let pdf = fixture!("aes-256");
    for (from, to) in [
        (&b"/CFM /AESV3"[..], &b"/CFM /AESV2"[..]),
        (b"/V 5", b"/V 6"),
        (b"/R 6", b"/R 7"),
    ] {
        assert_eq!(refusal(&replaced(pdf, from, to)).code, Error::Encryption);
    }
    for key in [&b"/UE <"[..], b"/OE <"] {
        let other = [b"/XX <", &key[5..]].concat();
        let pdf = if key == b"/UE <" {
            pdf
        } else {
            fixture!("aes-256-owner")
        };
        assert_eq!(refusal(&replaced(pdf, key, &other)).code, Error::Malformed);
    }
    for (index, (name, pdf)) in supported().into_iter().enumerate() {
        // R6 每次開啟都要計算至少 64 回合的雜湊，取樣較少。
        let step = if name.starts_with("aes-256") { 211 } else { 31 };
        for at in (index..pdf.len()).step_by(step) {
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
