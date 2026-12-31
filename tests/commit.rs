//! 由公開介面檢查提交檔案的規則：不覆寫，失敗與取消時不留下檔案。
//!
//! 以 `STARDUST_OUTPUT_DIR` 指定資料夾時，可在 exFAT 等不支援硬連結的磁碟執行。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use stardust_sea_pdf::convert::{self, Prepared};
use stardust_sea_pdf::edit::{PageItem, Source, Sources};
use stardust_sea_pdf::reader::Reader;
use stardust_sea_pdf::{Error, Password, Result, output, pages, text};

const PLAIN: &[u8] =
    include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
const ENCRYPTED: &[u8] = include_bytes!(
    "../crates/stardust-sea-pdf-engine/tests/fixtures/encrypted/password-aes-256.pdf"
);

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let root =
            std::env::var_os("STARDUST_OUTPUT_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let path = root.join(format!(
            "stardust-sea-pdf-commit-{name}-{}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("建立資料夾");
        Self(path)
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).expect("資料夾");
        let mut names: Vec<_> = entries
            .map(|entry| {
                entry
                    .expect("項目")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn prepared() -> Prepared {
    let options = convert::Options::default();
    convert::prepare(PLAIN, &options, &AtomicBool::new(false), |_| {}).expect("版面")
}

/// 依副檔名選用各個 `commit_*`。
fn commit(target: &Path, document: &Prepared, cancel: &AtomicBool) -> Result<()> {
    let extension = target.extension().and_then(|found| found.to_str());
    match extension.expect("副檔名") {
        "docx" => output::commit_docx(target, document, cancel),
        "odt" => output::commit_odt(target, document, cancel),
        "md" => output::commit_markdown(target, document, cancel),
        "txt" => {
            let mut reader = Reader::open(PLAIN, None, cancel)?;
            output::commit_text(target, &mut reader, &text::Options::default(), |_| {}).map(drop)
        }
        _ if target.file_stem() == Some("plain".as_ref()) => {
            let password = Password::new("owner").expect("密碼");
            output::commit_decrypted(target, ENCRYPTED, Some(&password), cancel, |_| {}).map(drop)
        }
        _ => {
            let mut sources = Sources::open(vec![Source::from_bytes("a.pdf", PLAIN)], cancel)?;
            let pages = sources.all_pages();
            output::commit_pages(target, &mut sources, &pages, |_| {}).map(drop)
        }
    }
}

const NAMES: [&str; 6] = ["a.docx", "a.md", "a.odt", "a.pdf", "a.txt", "plain.pdf"];

#[test]
fn every_format_is_written_once_and_never_overwritten() {
    let folder = Folder::new("formats");
    let (document, cancel) = (prepared(), AtomicBool::new(false));
    for name in NAMES {
        commit(&folder.0.join(name), &document, &cancel).unwrap_or_else(|e| panic!("{name}：{e}"));
        assert!(fs::metadata(folder.0.join(name)).expect("輸出").len() > 0);
    }
    assert_eq!(folder.names(), NAMES, "沒有暫存檔");
    for name in NAMES {
        let target = folder.0.join(name);
        fs::write(&target, "原有內容").expect("既有檔案");
        let error = commit(&target, &document, &cancel).expect_err("不可覆寫");
        assert!(matches!(error, Error::AlreadyExists(path) if path == target));
        assert_eq!(fs::read_to_string(&target).expect("既有"), "原有內容");
    }
    assert_eq!(folder.names(), NAMES);
}

#[test]
fn cancelled_commits_leave_nothing() {
    let folder = Folder::new("cancelled");
    let document = prepared();
    for name in NAMES {
        let error = commit(&folder.0.join(name), &document, &AtomicBool::new(true));
        assert!(matches!(error, Err(Error::Cancelled)), "{name}");
    }
    // 內容寫完、還沒建立目標時取消。
    let cancel = AtomicBool::new(false);
    let mut sources =
        Sources::open(vec![Source::from_bytes("a.pdf", PLAIN)], &cancel).expect("來源");
    let pages = sources.all_pages();
    let stop = |_| cancel.store(true, Ordering::Relaxed);
    let error = output::commit_pages(&folder.0.join("a.pdf"), &mut sources, &pages, stop);
    assert!(matches!(error, Err(Error::Cancelled)));
    assert_eq!(folder.names(), [""; 0]);
}

#[test]
fn a_failed_part_removes_the_parts_before_it() {
    let folder = Folder::new("parts");
    let cancel = AtomicBool::new(false);
    let mut sources =
        Sources::open(vec![Source::from_bytes("a.pdf", PLAIN)], &cancel).expect("來源");
    fs::write(folder.0.join("別人的.pdf"), "原有內容").expect("既有檔案");
    let part = |name: &str, page| (folder.0.join(name), vec![PageItem::new(0, page)]);

    let mut finished = 0;
    let parts = [part("1.pdf", 1), part("2.pdf", 1), part("3.pdf", 99)];
    let error = output::commit_parts(&mut sources, &parts, |done| finished = done.completed);
    assert!(matches!(error, Err(Error::NoSuchPage(99))));
    assert_eq!(finished, 2, "前兩份已經寫出");
    assert_eq!(folder.names(), ["別人的.pdf"]);

    // 目標在寫到一半時才出現。
    let taken = folder.0.join("2.pdf");
    let parts = [part("1.pdf", 1), part("2.pdf", 1)];
    let error = output::commit_parts(&mut sources, &parts, |_| {
        fs::write(&taken, "原有內容").expect("別人的檔案");
    });
    assert!(matches!(error, Err(Error::AlreadyExists(path)) if path == taken));
    assert_eq!(folder.names(), ["2.pdf", "別人的.pdf"]);
    assert_eq!(fs::read_to_string(&taken).expect("既有"), "原有內容");

    fs::remove_file(&taken).expect("清理");
    let stop = |_| cancel.store(true, Ordering::Relaxed);
    let error = output::commit_parts(&mut sources, &parts, stop);
    assert!(matches!(error, Err(Error::Cancelled)));
    assert_eq!(folder.names(), ["別人的.pdf"]);

    cancel.store(false, Ordering::Relaxed);
    output::commit_parts(&mut sources, &parts, |_| {}).expect("輸出");
    assert_eq!(folder.names(), ["1.pdf", "2.pdf", "別人的.pdf"]);
}

#[test]
fn exported_pages_are_never_overwritten() {
    let folder = Folder::new("export");
    let cancel = AtomicBool::new(false);
    let options = pages::Options::default();
    let export = || pages::export(PLAIN, &folder.0, "a".as_ref(), &options, &cancel, |_, _| {});
    assert_eq!(pages::failed(&export().expect("輸出")), 0);
    let target = folder.0.join("a-001.jpg");
    assert_eq!(fs::read(&target).expect("JPG")[..2], [0xff, 0xd8]);
    fs::write(&target, "原有內容").expect("既有檔案");
    let reports = export().expect("單頁失敗不影響函式的結果");
    assert!(matches!(&reports[0].result, Err(Error::AlreadyExists(path)) if *path == target));
    assert_eq!(fs::read_to_string(&target).expect("既有"), "原有內容");
    fs::remove_file(&target).expect("清理");
    cancel.store(true, Ordering::Relaxed);
    assert!(matches!(export(), Err(Error::Cancelled)));
    assert_eq!(folder.names(), [""; 0]);
}
