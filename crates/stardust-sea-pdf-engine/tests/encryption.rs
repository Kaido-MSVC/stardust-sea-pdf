//! 加密檔案的結果與未加密的原始檔相同，並依使用的密碼決定權限。
#![forbid(unsafe_code)]

use std::sync::atomic::AtomicBool;

use stardust_sea_pdf_engine::candidate::{Dpi, Page};
use stardust_sea_pdf_engine::content::{Event, WarningCause};
use stardust_sea_pdf_engine::document::{PdfDocument, ReadError};
use stardust_sea_pdf_engine::{Access, Error, Limits, Password};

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
    outcome_with(pdf, None)
}

fn outcome_with(pdf: &[u8], password: Option<&str>) -> Result<Outcome, ReadError> {
    let cancel = AtomicBool::new(false);
    let mut document = open(pdf, password, &cancel)?;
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
    let causes = document
        .warnings()
        .iter()
        .map(|warning| warning.cause.clone());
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

fn open<'a>(
    pdf: &'a [u8],
    password: Option<&str>,
    cancel: &'a AtomicBool,
) -> Result<PdfDocument<'a>, ReadError> {
    let password = password.map(|text| Password::new(text).expect("密碼"));
    PdfDocument::open_with_password(pdf, Limits::default(), cancel, password.as_ref())
}

/// 開啟方式、能否複製與文件層級的警告。
fn opened(pdf: &[u8], password: Option<&str>) -> Result<(Access, bool, Vec<WarningCause>), Error> {
    let cancel = AtomicBool::new(false);
    let document = open(pdf, password, &cancel).map_err(|error| error.code)?;
    let causes = document
        .warnings()
        .iter()
        .map(|warning| warning.cause.clone());
    Ok((
        document.access(),
        document.allows_copying(),
        causes.collect(),
    ))
}

/// 五種加密方式，各以使用者、擁有者、中文、錯誤與空白密碼開啟。
#[test]
fn passwords_open_every_method() {
    const USER: &str = "這是一個用來測試的使用者密碼";
    let expected = outcome(PLAIN).expect("原始檔");
    for (name, ascii, chinese) in [
        (
            "RC4 40",
            fixture!("password-rc4-40"),
            fixture!("chinese-rc4-40"),
        ),
        ("RC4 128", fixture!("password-rc4"), fixture!("chinese-rc4")),
        ("AES-128", fixture!("password-aes"), fixture!("chinese-aes")),
        (
            "AES-256 R5",
            fixture!("password-aes-256-r5"),
            fixture!("chinese-aes-256-r5"),
        ),
        (
            "AES-256 R6",
            fixture!("password-aes-256"),
            fixture!("chinese-aes-256"),
        ),
    ] {
        for (pdf, password, access) in [
            (ascii, "user", Access::User),
            (ascii, "owner", Access::Owner),
            (chinese, USER, Access::User),
            (chinese, "擁有者密碼", Access::Owner),
        ] {
            let result = opened(pdf, Some(password));
            assert_eq!(result, Ok((access, true, vec![])), "{name} {access:?}");
            let actual = outcome_with(pdf, Some(password)).expect(name);
            assert!(actual == expected, "{name} {access:?}");
        }
        for pdf in [ascii, chinese] {
            for wrong in ["User", "user ", " owner", "密碼", "\0"] {
                let refused = opened(pdf, Some(wrong));
                assert_eq!(refused, Err(Error::IncorrectPassword), "{name}");
            }
            for missing in [None, Some("")] {
                assert_eq!(opened(pdf, missing), Err(Error::Password), "{name}");
            }
        }
    }
}

#[test]
fn password_encodings_follow_the_method() {
    // RC4 與 AES-128 只採用前 32 位元組，也接受 Latin-1。
    let latin = fixture!("latin-aes");
    for (password, access) in [("café", Access::User), ("propriété", Access::Owner)] {
        assert_eq!(opened(latin, Some(password)), Ok((access, true, vec![])));
    }
    let tail = "這是一個用來測試的使用者密碼（後面不計）";
    let access = opened(fixture!("chinese-aes"), Some(tail)).map(|opened| opened.0);
    assert_eq!(access, Ok(Access::User));
    let refused = opened(fixture!("chinese-aes-256"), Some(tail));
    assert_eq!(refused, Err(Error::IncorrectPassword));
    // AES-256 超過 127 位元組。
    let expected = outcome(PLAIN).expect("原始檔");
    for pdf in [fixture!("long-aes-256-r5"), fixture!("long-aes-256")] {
        for (word, access) in [("長密碼", Access::User), ("擁有者", Access::Owner)] {
            let password = word.repeat(20);
            assert_eq!(password.len(), 180);
            assert_eq!(opened(pdf, Some(&password)), Ok((access, true, vec![])));
            let actual = outcome_with(pdf, Some(&password)).expect("長密碼");
            assert!(actual == expected, "{access:?}");
            // 只有前 127 位元組相同時不可通過。
            let other = format!("{}其他", word.repeat(18));
            assert_eq!(opened(pdf, Some(&other)), Err(Error::IncorrectPassword));
        }
    }
    // 最長的密碼也能在合理時間內拒絕。
    let longest = "x".repeat(Password::MAX_BYTES);
    let refused = opened(fixture!("password-aes-256"), Some(&longest));
    assert_eq!(refused, Err(Error::IncorrectPassword));
}

/// 信任輸入密碼的人。只有空密碼開啟的檔案依權限限制複製。
#[test]
fn access_depends_on_the_password_used() {
    use WarningCause::{CopyingProhibited, PermissionsMismatch, UsageRestricted};
    for pdf in [
        fixture!("locked-rc4-40"),
        fixture!("locked-rc4"),
        fixture!("locked-aes"),
        fixture!("locked-aes-256-r5"),
        fixture!("locked-aes-256"),
    ] {
        let user = opened(pdf, Some("user"));
        assert_eq!(user, Ok((Access::User, true, vec![UsageRestricted])));
        let owner = opened(pdf, Some("owner"));
        assert_eq!(owner, Ok((Access::Owner, true, vec![])));
        assert_eq!(opened(pdf, Some("wrong")), Err(Error::IncorrectPassword));
    }
    // 兩種密碼相同時視為擁有者密碼。
    for pdf in [
        fixture!("same-rc4-40"),
        fixture!("same-rc4"),
        fixture!("same-aes"),
        fixture!("same-aes-256-r5"),
        fixture!("same-aes-256"),
    ] {
        assert_eq!(opened(pdf, Some("same")), Ok((Access::Owner, true, vec![])));
    }
    // 不需密碼的檔案，只有正確的擁有者密碼能解除限制。
    let padding: String = [
        0x28, 0xbf, 0x4e, 0x5e, 0x4e, 0x75, 0x8a, 0x41, 0x64, 0x00, 0x4e, 0x56, 0xff, 0xfa, 0x01,
        0x08, 0x2e, 0x2e, 0x00, 0xb6, 0xd0, 0x68, 0x3e, 0x80, 0x2f, 0x0c, 0xa9, 0xfe, 0x64, 0x53,
        0x69, 0x7a,
    ]
    .map(char::from)
    .iter()
    .collect();
    for pdf in [
        fixture!("text-no-copy-40"),
        fixture!("text-no-copy"),
        fixture!("text-no-copy-256-r5"),
        fixture!("text-no-copy-256"),
    ] {
        for password in [None, Some(""), Some("wrong"), Some(padding.as_str())] {
            let empty = opened(pdf, password);
            assert_eq!(empty, Ok((Access::Empty, false, vec![CopyingProhibited])));
        }
        let owner = opened(pdf, Some("owner"));
        assert_eq!(owner, Ok((Access::Owner, true, vec![])));
    }
    // 擁有者密碼為空的檔案，空密碼照原規則。
    for pdf in [fixture!("aes-256-owner"), fixture!("aes-256-r5-owner")] {
        let strict = replaced(pdf, b"/P -4", b"/P 0 ");
        for password in [None, Some("wrong")] {
            let found = opened(&strict, password);
            let causes = vec![PermissionsMismatch, CopyingProhibited];
            assert_eq!(found, Ok((Access::Empty, false, causes)));
        }
        let causes = vec![PermissionsMismatch, UsageRestricted];
        let user = opened(&strict, Some("user"));
        assert_eq!(user, Ok((Access::User, true, causes)));
    }
    // 以擁有者密碼開啟時不核對權限。
    let forged = replaced(fixture!("text-no-copy-256"), b"/P -20", b"/P -4 ");
    let owner = opened(&forged, Some("owner"));
    assert_eq!(owner, Ok((Access::Owner, true, vec![])));
    // 沒有加密的檔案不使用密碼。
    let plain = opened(PLAIN, Some("any"));
    assert_eq!(plain, Ok((Access::Unencrypted, true, vec![])));
}

/// 密碼不出現在錯誤、警告與文件的 `Debug`；損壞的檔案即使密碼正確也不重建。
#[test]
fn passwords_are_not_disclosed_and_do_not_allow_rebuilding() {
    let secret = "hunter2-秘密";
    let cancel = AtomicBool::new(false);
    let error = open(fixture!("password-aes-256"), Some(secret), &cancel).expect_err("不符");
    let shown = format!("{error} {error:?} {error:#?}");
    assert!(shown.contains("密碼不正確"));
    assert!(
        !shown.contains("hunter2") && !shown.contains("秘密"),
        "{shown}"
    );
    let document = open(fixture!("locked-aes"), Some("owner"), &cancel).expect("文件");
    assert!(!format!("{:?}", document.warnings()).contains("owner"));

    for (pdf, password) in [
        (fixture!("password-rc4"), "user"),
        (fixture!("password-aes-256"), "owner"),
        (fixture!("password-aes-256"), "wrong"),
    ] {
        let end = pdf.iter().position(|byte| *byte == b'\n').expect("標頭") + 1;
        let shifted = [&pdf[..end], b"%shifted\n", &pdf[end..]].concat();
        let error = open(&shifted, Some(password), &cancel).expect_err("不重建");
        assert_eq!(error.code, Error::Malformed);
        assert!(error.to_string().contains("加密"), "{error}");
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
