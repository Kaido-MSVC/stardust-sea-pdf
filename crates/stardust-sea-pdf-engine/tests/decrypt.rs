//! 解密後的檔案與原檔內容相同，並依開啟方式決定能否輸出。
#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use stardust_sea_pdf_engine::candidate::{Dpi, Page};
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Access, DecryptError, DecryptWarning, Error, Limits, Password};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("fixtures/encrypted/", $name, ".pdf")).as_slice()
    };
}

type Outcome = Result<(Vec<u8>, Vec<DecryptWarning>), DecryptError>;

fn decrypt(pdf: &[u8], password: Option<&str>) -> Outcome {
    decrypt_into(pdf, password, Vec::new(), &AtomicBool::new(false))
}

fn decrypt_into<W: Write>(
    pdf: &[u8],
    password: Option<&str>,
    out: W,
    cancel: &AtomicBool,
) -> Result<(W, Vec<DecryptWarning>), DecryptError> {
    let password = password.map(|text| Password::new(text).expect("密碼"));
    let limits = Limits::default();
    let document = PdfDocument::open_with_password(pdf, limits, cancel, password.as_ref())
        .map_err(DecryptError::Read)?;
    document.decrypt(out, |_, _| {})
}

/// 第一頁的像素與連結。輸入必須沒有加密。
fn page(pdf: &[u8]) -> (Vec<u8>, Vec<String>) {
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(pdf, Limits::default(), &cancel).expect("文件");
    assert_eq!(document.access(), Access::Unencrypted, "不可再加密");
    assert_eq!(document.warnings(), [], "不可有警告");
    let scene = document.read_scene(0).expect("內容");
    let links = scene.links.iter().map(|link| link.uri.clone()).collect();
    let mut pixels = Vec::new();
    let page = Page::read(&mut document, 0, Dpi::D144).expect("頁面");
    let image = page.render(&cancel).expect("渲染");
    let rows = image.rows(&cancel, |row| {
        pixels.extend_from_slice(row);
        Ok(())
    });
    rows.expect("像素");
    (pixels, links)
}

fn contains(pdf: &[u8], text: &[u8]) -> bool {
    pdf.windows(text.len()).any(|part| part == text)
}

fn replaced(pdf: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len(), "長度須相同");
    let at = pdf.windows(from.len()).position(|part| part == from);
    let at = at.expect("要取代的內容");
    let mut output = pdf.to_vec();
    output[at..at + to.len()].copy_from_slice(to);
    output
}

#[test]
fn every_method_matches_the_original() {
    let expected = page(fixture!("plain"));
    for (name, pdf, password) in [
        ("rc4-40", fixture!("password-rc4-40"), "user"),
        ("rc4-40", fixture!("password-rc4-40"), "owner"),
        ("rc4-128", fixture!("password-rc4"), "user"),
        ("rc4-128", fixture!("password-rc4"), "owner"),
        ("aes-128", fixture!("password-aes"), "user"),
        ("aes-128", fixture!("password-aes"), "owner"),
        ("aes-256-r5", fixture!("password-aes-256-r5"), "user"),
        ("aes-256-r5", fixture!("password-aes-256-r5"), "owner"),
        ("aes-256", fixture!("password-aes-256"), "user"),
        ("aes-256", fixture!("password-aes-256"), "owner"),
        ("中文密碼", fixture!("chinese-aes-256"), "擁有者密碼"),
        ("rc4-64", fixture!("rc4-64"), ""),
        ("crypt", fixture!("rc4-crypt"), ""),
        ("objects", fixture!("aes-128-objects"), ""),
        ("objects 256", fixture!("aes-256-objects"), ""),
        ("metadata", fixture!("aes-128-metadata"), ""),
        ("metadata 256", fixture!("aes-256-metadata"), ""),
        ("空的擁有者密碼", fixture!("aes-256-owner"), ""),
    ] {
        let (output, warnings) = decrypt(pdf, Some(password)).expect(name);
        assert_eq!(warnings, [], "{name}");
        assert!(page(&output) == expected, "{name} {password}");
        for removed in [
            b"/Encrypt".as_slice(),
            b"/Crypt",
            b"/ObjStm",
            b"/XRef",
            b"/Prev",
        ] {
            assert!(!contains(&output, removed), "{name}");
        }
        // 中繼資料原本就沒有加密時不可再解密一次。
        if name.starts_with("metadata") {
            assert!(contains(&output, b"<x:xmpmeta"), "{name}");
        }
        let again = decrypt(pdf, Some(password)).expect(name).0;
        assert!(again == output, "{name}：重做的結果須相同");
    }
}

#[test]
fn access_and_restrictions_decide_the_result() {
    let removed = vec![DecryptWarning::RestrictionsRemoved];
    for pdf in [
        fixture!("locked-rc4-40"),
        fixture!("locked-rc4"),
        fixture!("locked-aes"),
        fixture!("locked-aes-256-r5"),
        fixture!("locked-aes-256"),
    ] {
        let warnings = |password| decrypt(pdf, Some(password)).map(|result| result.1);
        assert_eq!(warnings("owner").expect("擁有者"), []);
        assert_eq!(warnings("user").expect("使用者"), removed);
        for (password, code) in [
            (None, Error::Password),
            (Some("wrong"), Error::IncorrectPassword),
        ] {
            let refused = decrypt(pdf, password);
            assert!(matches!(refused, Err(DecryptError::Read(error)) if error.code == code));
        }
    }
    // 以空密碼開啟：沒有限制才輸出，錯誤的密碼不會解除限制。
    for pdf in [
        fixture!("text-no-copy-40"),
        fixture!("text-no-copy"),
        fixture!("text-no-copy-256-r5"),
        fixture!("text-no-copy-256"),
    ] {
        for password in [None, Some("wrong")] {
            let refused = decrypt(pdf, password);
            assert!(matches!(refused, Err(DecryptError::Restricted)));
        }
        assert_eq!(decrypt(pdf, Some("owner")).expect("擁有者").1, []);
    }
    for pdf in [fixture!("text"), fixture!("text-256")] {
        for password in [None, Some("wrong")] {
            assert_eq!(decrypt(pdf, password).expect("沒有限制").1, []);
        }
    }
    // 允許複製但不允許修改，也是有限制。
    let modify = replaced(fixture!("aes-256"), b"/P -4", b"/P -5");
    assert!(matches!(
        decrypt(&modify, None),
        Err(DecryptError::Restricted)
    ));
    // `P` 與 `Perms` 不一致，即使權限位元全部允許。
    let flag = replaced(
        fixture!("aes-256-metadata"),
        b"/EncryptMetadata false",
        b"/EncryptMetadata true ",
    );
    assert!(matches!(
        decrypt(&flag, None),
        Err(DecryptError::Restricted)
    ));
    assert!(matches!(
        decrypt(fixture!("plain"), Some("user")),
        Err(DecryptError::NotEncrypted)
    ));
}

#[test]
fn strings_attachments_and_signatures_are_kept() {
    for (name, pdf, password) in [
        ("rc4", fixture!("rich-rc4"), None),
        ("只加密附件", fixture!("rich-attachments"), None),
        ("aes", fixture!("rich-aes"), Some("user")),
        ("aes-256-r5", fixture!("rich-aes-256-r5"), Some("user")),
        ("aes-256", fixture!("rich-aes-256"), Some("owner")),
    ] {
        let (output, warnings) = decrypt(pdf, password).expect(name);
        assert_eq!(warnings, [DecryptWarning::SignaturesInvalidated], "{name}");
        // Catalog 的版本比標頭新。
        assert!(output.starts_with(b"%PDF-1.7\n"), "{name}");
        for text in [
            // 第一章、王小明、附件.txt、核准與新的標題。
            "/Title <feff7b2c4e007ae0>",
            "/V <feff738b5c0f660e>",
            "/UF <feff96444ef6002e007400780074>",
            "/Contents <30820001ff>",
            "/Reason <feff683851c6>",
            "/Title <feff65b076846a19984c>",
            "typed attachmen\nendstream",
            "untyped attachment\nendstream",
            r"/Text (\(\\\))",
            "/A#28b#e4 ",
            "/Na#20me",
        ] {
            assert!(contains(&output, text.as_bytes()), "{name}：{text}");
        }
        assert!(!contains(&output, b"OLD TITLE"), "{name}");
        page(&output);
    }
}

/// 空間不足的輸出。
struct Full;

impl Write for Full {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::StorageFull.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn unreadable_objects_and_cancellation_stop_the_output() {
    // 連結的動作可以到達，但轉換時會略過損壞的連結。
    let pdf = fixture!("aes-128");
    let broken = replaced(pdf, b"8 0 obj", b"8 0 xxx");
    let failed = decrypt(&broken, None);
    let Err(DecryptError::Read(error)) = failed else {
        panic!("{failed:?}");
    };
    assert_eq!(error.code, Error::Malformed);
    assert_eq!(error.object.map(|id| id.number), Some(8));

    let cancel = AtomicBool::new(false);
    let document = PdfDocument::open(pdf, Limits::default(), &cancel).expect("文件");
    let stopped = document.decrypt(io::sink(), |completed, _| {
        if completed == 2 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert!(matches!(stopped, Err(DecryptError::Read(error)) if error.code == Error::Cancelled));

    let cancel = AtomicBool::new(false);
    let refused = decrypt_into(pdf, None, Full, &cancel).map(|_| ());
    assert!(
        matches!(refused, Err(DecryptError::Write(error)) if error.kind() == io::ErrorKind::StorageFull)
    );
}

#[test]
fn progress_reaches_the_total() {
    let cancel = AtomicBool::new(false);
    let pdf = fixture!("aes-128-objects");
    let document = PdfDocument::open(pdf, Limits::default(), &cancel).expect("文件");
    let mut steps = Vec::new();
    let result = document.decrypt(io::sink(), |completed, total| {
        steps.push((completed, total));
    });
    assert!(result.is_ok(), "{result:?}");
    assert!(steps.is_sorted(), "{steps:?}");
    let (completed, total) = *steps.last().expect("進度");
    assert_eq!(completed, total);
}
