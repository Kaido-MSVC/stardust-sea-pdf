//! 輸出解密檔的錯誤種類、警告與檔案處理。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use stardust_sea_pdf::output::{commit_decrypted, write_decrypted};
use stardust_sea_pdf::{DecryptWarning, Error, Password};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!(
            "../crates/stardust-sea-pdf-engine/tests/fixtures/encrypted/",
            $name,
            ".pdf"
        ))
        .as_slice()
    };
}

/// 測試用的資料夾，結束時刪除。
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("stardust-sea-pdf-{name}-{}", std::process::id());
        let root =
            std::env::var_os("STARDUST_OUTPUT_DIR").map_or_else(std::env::temp_dir, Into::into);
        let path = root.join(name);
        fs::create_dir(&path).expect("建立資料夾");
        Self(path)
    }

    fn files(&self) -> usize {
        fs::read_dir(&self.0).expect("資料夾").count()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn password(text: &str) -> Password {
    Password::new(text).expect("密碼")
}

#[test]
fn refusals_leave_no_files() {
    let folder = Folder::new("decrypt-refusals");
    let target = folder.0.join("輸出.pdf");
    let cancel = AtomicBool::new(false);
    let refuse = |pdf: &[u8], text: Option<&str>| {
        let password = text.map(password);
        let result = commit_decrypted(&target, pdf, password.as_ref(), &cancel, |_| {});
        let error = result.expect_err("應拒絕");
        assert_eq!(folder.files(), 0, "{error}");
        for shown in [format!("{error}"), format!("{error:?}")] {
            assert!(text.is_none_or(|text| !shown.contains(text)), "{shown}");
        }
        error
    };
    let error = refuse(fixture!("plain"), None);
    assert!(matches!(error, Error::NotEncrypted));
    assert_eq!(error.to_string(), "檔案沒有加密");
    let locked = fixture!("password-aes-256");
    assert!(matches!(refuse(locked, None), Error::PasswordRequired));
    let wrong = Some("wrong-secret");
    assert!(matches!(refuse(locked, wrong), Error::IncorrectPassword));
    for text in [None, wrong] {
        let error = refuse(fixture!("text-no-copy-256"), text);
        assert!(matches!(error, Error::RestrictionsNeedPassword));
        assert!(error.to_string().contains("需要輸入密碼"), "{error}");
    }
    // 開始寫出後才發現損壞。
    let mut broken = fixture!("aes-128").to_vec();
    let at = broken.windows(7).position(|part| part == b"8 0 obj");
    broken[at.expect("物件") + 4] = b'x';
    assert!(matches!(refuse(&broken, None), Error::Damaged(_)));

    let source = fixture!("aes-128");
    let stopped = commit_decrypted(&target, source, None, &cancel, |_| {
        cancel.store(true, Ordering::Relaxed);
    });
    assert!(matches!(stopped, Err(Error::Cancelled)));
    assert_eq!(folder.files(), 0);
}

#[test]
fn output_is_committed_without_overwriting() {
    let folder = Folder::new("decrypt-commit");
    let target = folder.0.join("輸出.pdf");
    let cancel = AtomicBool::new(false);
    let source = fixture!("locked-aes");
    let user = password("user");
    let mut last = 0.;
    let warnings = commit_decrypted(&target, source, Some(&user), &cancel, |progress| {
        last = progress.fraction();
    });
    assert_eq!(
        warnings.expect("輸出"),
        [DecryptWarning::RestrictionsRemoved]
    );
    assert!((last - 1.).abs() < f32::EPSILON);
    let written = fs::read(&target).expect("輸出檔");
    let (bytes, _) =
        write_decrypted(source, Vec::new(), Some(&user), &cancel, |_| {}).expect("寫入記憶體");
    assert!(bytes == written, "兩種介面的內容須相同");

    let again = commit_decrypted(&target, source, Some(&user), &cancel, |_| {});
    assert!(matches!(again, Err(Error::AlreadyExists(path)) if path == target));
    assert!(fs::read(&target).expect("輸出檔") == written);
    let other = folder.0.join("輸出.docx");
    let refused = commit_decrypted(&other, source, Some(&user), &cancel, |_| {});
    assert!(matches!(refused, Err(Error::Write { .. })));
    assert_eq!(folder.files(), 1);
}
