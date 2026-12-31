//! 將結果寫到檔案或任何 [`Write`]。
//!
//! | 函式 | 輸出 | 失敗或取消時 |
//! |---|---|---|
//! | `write_*` | 任何 [`Write`] | 可能已寫出一部分 |
//! | `commit_*` | 新檔案，副檔名須相符 | 不留下這次建立的檔案 |
//!
//! `commit_*` 先寫到同一個資料夾的暫存檔，完整後才建立目標。目標已存在時回報
//! [`Error::AlreadyExists`]，不會覆寫，也不會修改來源。
//!
//! # 不支援硬連結的磁碟
//!
//! 一般的磁碟以硬連結建立目標，一次完成。exFAT、FAT32 與部分網路磁碟不支援，改為建立新檔再複製內容。
//! 同樣不會覆寫，但有以下差別：
//!
//! - 程式被強制結束或斷電時，可能留下不完整的目標與 `.stardust-sea-pdf-*.tmp` 暫存檔。
//! - 複製期間看得到目標。在 Windows 上，其他程式這時不能開啟它。
//! - 內容寫入兩次，需要兩倍的可用空間。
//!
//! # Examples
//!
//! 目標已存在時換一個檔名：
//!
//! ```
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::{Error, convert, output};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let pdf = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! # let folder = std::env::temp_dir().join(format!("stardust-sea-pdf-doc-output-{}", std::process::id()));
//! # std::fs::create_dir_all(&folder)?;
//! let cancel = AtomicBool::new(false);
//! let document = convert::prepare(pdf, &convert::Options::default(), &cancel, |_| {})?;
//! let target = folder.join("報告.docx");
//! # std::fs::write(&target, "既有的檔案")?;
//! match output::commit_docx(&target, &document, &cancel) {
//!     Err(Error::AlreadyExists(_)) => {
//!         output::commit_docx(&folder.join("報告 (2).docx"), &document, &cancel)?;
//!     }
//!     result => result?,
//! }
//! # assert_eq!(std::fs::read(&target)?, "既有的檔案".as_bytes());
//! # assert!(folder.join("報告 (2).docx").is_file());
//! # std::fs::remove_dir_all(&folder)?;
//! # Ok(())
//! # }
//! ```

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use stardust_sea_pdf_engine::DecryptWarning;
use stardust_sea_pdf_engine::document::PdfDocument;

use crate::convert::{Prepared, Warning, WarningCause};
use crate::edit::{self, PageItem, Sources};
use crate::error::open;
use crate::reader::Reader;
use crate::text;
use crate::writer::markdown::{self, Pictures};
use crate::writer::{docx, odt};
use crate::{Error, Password, Progress};

/// 圖片的檔案格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PictureFormat {
    /// PNG。
    Png,
    /// JPEG。
    Jpeg,
}

/// 文件內的圖片檔。相同內容只有一份。
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Picture {
    /// 檔案格式。
    pub format: PictureFormat,
    /// 完整的檔案內容。
    pub data: Vec<u8>,
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempFile(PathBuf);

impl TempFile {
    fn create(parent: &Path) -> io::Result<(Self, File)> {
        for _ in 0..64 {
            let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                ".stardust-sea-pdf-{}-{serial}.tmp",
                std::process::id()
            ));
            match OpenOptions::new().create_new(true).write(true).open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other("無法取得唯一暫存檔"))
    }
}
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// 將 DOCX 寫入 `out`。失敗時 `out` 可能已有部分內容，寫入檔案請用 [`commit_docx`]。
///
/// # Errors
///
/// 取消、版面無法表示、超過大小上限或寫入失敗。寫入失敗時，[`Error::Write`] 沒有路徑。
pub fn write_docx<W: Write>(document: &Prepared, out: W, cancel: &AtomicBool) -> crate::Result<W> {
    docx::write(document, out, cancel).map_err(|error| Error::write(None, error))
}

/// 將 ODT 寫入 `out`，說明同 [`write_docx`]。
///
/// # Errors
///
/// 取消、版面無法表示、超過大小上限或寫入失敗。寫入失敗時，[`Error::Write`] 沒有路徑。
pub fn write_odt<W: Write>(document: &Prepared, out: W, cancel: &AtomicBool) -> crate::Result<W> {
    odt::write(document, out, cancel).map_err(|error| Error::write(None, error))
}

/// 將 Markdown 寫入 `out`，不含圖片檔。
///
/// `pictures` 是圖片資料夾相對於 Markdown 檔的路徑，以 `/` 分隔，不需要編碼。空字串表示同一個
/// 資料夾。資料夾應有的檔案見 [`markdown_pictures`]。
///
/// # Errors
///
/// 取消、版面無法表示、與圖片合計超過大小上限或寫入失敗。寫入失敗時，[`Error::Write`] 沒有路徑。
pub fn write_markdown<W: Write>(
    document: &Prepared,
    out: W,
    pictures: &str,
    cancel: &AtomicBool,
) -> crate::Result<W> {
    let written = markdown::write(document, out, pictures, cancel);
    written.map_err(|error| Error::write(None, error))
}

/// Markdown 引用的圖片，依序為檔名與內容。
#[must_use]
pub fn markdown_pictures(document: &Prepared) -> Vec<(String, &Picture)> {
    Pictures::new(document, "").stored().collect()
}

/// 寫出 DOCX。先寫到同一個資料夾的暫存檔，完整後才建立目標，不覆寫既有檔案。
///
/// # Errors
///
/// 副檔名不是 `.docx`、取消、目標已存在、版面無法表示或寫入失敗。
pub fn commit_docx(target: &Path, document: &Prepared, cancel: &AtomicBool) -> crate::Result<()> {
    commit_as(target, "docx", cancel, |file| {
        docx::write(document, file, cancel).map(drop)
    })
}

/// 寫出 ODT。內容與 [`commit_docx`] 相同，提交方式也相同。
///
/// # Errors
///
/// 副檔名不是 `.odt`、取消、目標已存在、版面無法表示或寫入失敗。
pub fn commit_odt(target: &Path, document: &Prepared, cancel: &AtomicBool) -> crate::Result<()> {
    commit_as(target, "odt", cancel, |file| {
        odt::write(document, file, cancel).map(drop)
    })
}

/// 寫出 Markdown。圖片存到旁邊的 `<檔名>.files`，沒有圖片時不建立這個資料夾。
///
/// 圖片先寫，`.md` 最後提交。失敗或取消時只刪除這次建立的檔案。
///
/// # Errors
///
/// 副檔名不是 `.md`、取消、目標或圖片資料夾已存在、版面無法表示、超過大小上限
/// 或寫入失敗。
pub fn commit_markdown(
    target: &Path,
    document: &Prepared,
    cancel: &AtomicBool,
) -> crate::Result<()> {
    check_extension(target, "md")?;
    let mut name = target.file_stem().unwrap_or_default().to_owned();
    name.push(".files");
    let folder = target.with_file_name(&name);
    for path in [target, &folder] {
        // 無法讀取時留給後面的寫入回報。
        if fs::symlink_metadata(path).is_ok() {
            return Err(Error::AlreadyExists(path.into()));
        }
    }
    let mut created = Created::new(folder);
    let result = commit(target, cancel, |out| {
        let name = name
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "檔名含有無法表示的字元"))?;
        markdown::write(document, out, name, cancel)?;
        let pictures = markdown_pictures(document);
        if pictures.is_empty() {
            return Ok(());
        }
        created.store(pictures, cancel)
    });
    if let Err(error) = result {
        return Err(Error::write(
            Some(created.place.as_deref().unwrap_or(target)),
            error,
        ));
    }
    created.keep();
    Ok(())
}

/// 將所有頁面的純文字寫入 `out`。編碼為 UTF-8，以 `\n` 換行，頁與頁之間空一行。
///
/// 無法讀取的頁面留空並列入警告。每寫完一頁呼叫一次 `on_progress`。寫入檔案請用 [`commit_text`]。
///
/// # Errors
///
/// 見 [`commit_text`]。寫入失敗時，[`Error::Write`] 沒有路徑。
pub fn write_text<W: Write>(
    reader: &mut Reader<'_>,
    options: &text::Options,
    mut out: W,
    mut on_progress: impl FnMut(Progress),
) -> crate::Result<(W, Vec<Warning>)> {
    if !reader.allows_copying() {
        return Err(Error::CopyingProhibited);
    }
    let failed = |error| Error::write(None, error);
    let document = reader.warnings().iter().cloned();
    let mut warnings: Vec<_> = document
        .map(|warning| Warning {
            page: None,
            cause: WarningCause::Document(warning),
        })
        .collect();
    let mut first_error = None;
    let mut unread = 0_usize;
    let total = reader.page_count();
    for page in 1..=total {
        if page > 1 {
            out.write_all(b"\n").map_err(failed)?;
        }
        let causes = match reader.page_text(page, options) {
            Ok(text) => {
                writeln!(out, "{}", text.text()).map_err(failed)?;
                let unmapped = Some(text.unmapped()).filter(|&count| count > 0);
                let causes = text.warnings().iter().cloned();
                let causes = causes.map(WarningCause::of_page);
                causes
                    .chain(unmapped.map(|count| WarningCause::UnmappedText { count }))
                    .collect()
            }
            // 只有這一頁損壞或未支援。
            Err(error @ (Error::Damaged(_) | Error::Unsupported(_))) => {
                out.write_all(b"\n").map_err(failed)?;
                first_error.get_or_insert(error);
                unread += 1;
                let causes = reader.unread_page_warnings(page)?.into_iter();
                causes.map(WarningCause::of_page).collect::<Vec<_>>()
            }
            Err(error) => return Err(error),
        };
        warnings.extend(causes.into_iter().map(|cause| Warning {
            page: Some(page),
            cause,
        }));
        on_progress(Progress::new(page, total));
    }
    match first_error {
        Some(error) if unread == total => Err(error),
        _ => Ok((out, warnings)),
    }
}

/// 寫出純文字，內容同 [`write_text`]，提交方式同 [`commit_docx`]。
///
/// # Errors
///
/// 權限設定禁止複製、所有頁面都無法讀取、超過資源上限、副檔名不是 `.txt`、取消、目標已存在
/// 或寫入失敗。失敗時不留下任何檔案。
pub fn commit_text(
    target: &Path,
    reader: &mut Reader<'_>,
    options: &text::Options,
    on_progress: impl FnMut(Progress),
) -> crate::Result<Vec<Warning>> {
    commit_with(target, "txt", reader.cancel(), |out| {
        write_text(reader, options, out, on_progress).map(|(_, warnings)| warnings)
    })
}

/// 將加密的 `input` 輸出為內容相同、沒有加密的 PDF。失敗時 `out` 可能已有部分內容，
/// 寫入檔案請用 [`commit_decrypted`]。
///
/// `on_progress` 收到已寫出的物件數。沒有用到的物件不寫出，因此最後一次呼叫才會到達總數。
///
/// # Errors
///
/// 見 [`commit_decrypted`]。寫入失敗時，[`Error::Write`] 沒有路徑。
pub fn write_decrypted<W: Write>(
    input: &[u8],
    out: W,
    password: Option<&Password>,
    cancel: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> crate::Result<(W, Vec<DecryptWarning>)> {
    let document = open(input, password, cancel)?;
    decrypt(document, None, out, on_progress)
}

/// 將加密的 `input` 解密後寫入 `target`。提交方式同 [`commit_docx`]。
///
/// 不需密碼就能開啟，但設有使用限制的檔案，必須輸入正確的密碼。以使用者密碼輸出設有限制的檔案，
/// 或檔案含有數位簽章時，會回傳對應的警告，請顯示給使用者。
///
/// # Errors
///
/// 檔案沒有加密、需要密碼、密碼不正確、設有限制而需要密碼、加密方式未支援、結構損壞、超過上限、
/// 副檔名不是 `.pdf`、取消、目標已存在或寫入失敗。失敗時不留下任何檔案。
pub fn commit_decrypted(
    target: &Path,
    input: &[u8],
    password: Option<&Password>,
    cancel: &AtomicBool,
    on_progress: impl FnMut(Progress),
) -> crate::Result<Vec<DecryptWarning>> {
    check_target(target, "pdf")?;
    let document = open(input, password, cancel)?;
    let check = document.check_decryptable();
    check.map_err(|error| Error::decrypt(Some(target), error))?;
    commit_with(target, "pdf", cancel, |out| {
        decrypt(document, Some(target), out, on_progress).map(|(_, warnings)| warnings)
    })
}

/// 依 `pages` 的順序將 PDF 寫入 `out`。失敗時 `out` 可能已有部分內容，寫入檔案請用
/// [`commit_pages`]。
///
/// `on_progress` 收到已寫出的物件數。沒有用到的物件不寫出，因此最後一次呼叫才會到達總數。
///
/// # Errors
///
/// 見 [`commit_pages`]。寫入失敗時，[`Error::Write`] 沒有路徑。
pub fn write_pages<W: Write>(
    sources: &mut Sources<'_>,
    pages: &[PageItem],
    out: W,
    on_progress: impl FnMut(Progress),
) -> crate::Result<(W, Vec<edit::Warning>)> {
    sources.write(pages, out, on_progress)
}

/// 依 `pages` 的順序輸出成 `target`。提交方式同 [`commit_docx`]，來源不會修改。
///
/// 輸出檔沒有加密。沒有保留的內容會回傳警告，請顯示給使用者。
///
/// # Errors
///
/// 沒有頁面、來源或頁碼不存在、來源檔在開啟後改變、頁面用到的內容無法讀取、超過上限、副檔名不是 `.pdf`、取消、
/// 目標已存在或寫入失敗。失敗時不留下任何檔案。
pub fn commit_pages(
    target: &Path,
    sources: &mut Sources<'_>,
    pages: &[PageItem],
    on_progress: impl FnMut(Progress),
) -> crate::Result<Vec<edit::Warning>> {
    commit_with(target, "pdf", sources.cancel(), |out| {
        let written = write_pages(sources, pages, out, on_progress);
        written.map(|(_, warnings)| warnings)
    })
}

/// 將每一份頁面清單輸出成一個檔案，依序回傳各檔的警告。
///
/// `on_progress` 收到已完成的份數。
///
/// # Errors
///
/// 與 [`commit_pages`] 相同。任何一份失敗或取消時，刪除這次已建立的檔案。
pub fn commit_parts(
    sources: &mut Sources<'_>,
    parts: &[(PathBuf, Vec<PageItem>)],
    mut on_progress: impl FnMut(Progress),
) -> crate::Result<Vec<Vec<edit::Warning>>> {
    if parts.is_empty() {
        return Err(Error::NoPages);
    }
    for (target, _) in parts {
        check_target(target, "pdf")?;
    }
    let mut created = Created::new(PathBuf::new());
    let mut warnings = Vec::new();
    for (index, (target, pages)) in parts.iter().enumerate() {
        warnings.push(commit_pages(target, sources, pages, |_| {})?);
        created.files.push(target.clone());
        on_progress(Progress::new(index + 1, parts.len()));
        // 最後一份完成後才取消時，也視為取消。
        if sources.cancel().load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
    }
    created.keep();
    Ok(warnings)
}

/// 大檔的處理較久，先檢查目標。無法讀取時留給後面的寫入回報。
fn check_target(target: &Path, extension: &str) -> crate::Result<()> {
    check_extension(target, extension)?;
    if fs::symlink_metadata(target).is_ok() {
        return Err(Error::AlreadyExists(target.into()));
    }
    Ok(())
}

/// 提交 `write` 的輸出，並保留它自己的錯誤與結果。
fn commit_with<T: Default>(
    target: &Path,
    extension: &str,
    cancel: &AtomicBool,
    write: impl FnOnce(&mut BufWriter<File>) -> crate::Result<T>,
) -> crate::Result<T> {
    check_target(target, extension)?;
    let mut outcome = None;
    let committed = commit(target, cancel, |out| {
        let result = write(out);
        let is_ok = result.is_ok();
        outcome = Some(result);
        if is_ok {
            Ok(())
        } else {
            Err(io::Error::other("無法輸出"))
        }
    });
    match (outcome, committed) {
        // 寫入時還不知道路徑。
        (Some(Err(Error::Write { source, .. })), _) => Err(Error::write(Some(target), source)),
        (Some(Err(error)), _) => Err(error),
        (_, Err(error)) => Err(Error::write(Some(target), error)),
        (found, Ok(())) => found.unwrap_or_else(|| Ok(T::default())),
    }
}

fn decrypt<W: Write>(
    document: PdfDocument<'_>,
    target: Option<&Path>,
    out: W,
    mut on_progress: impl FnMut(Progress),
) -> crate::Result<(W, Vec<DecryptWarning>)> {
    let on_progress = |completed, total| on_progress(Progress::new(completed, total));
    let result = document.decrypt(out, on_progress);
    result.map_err(|error| Error::decrypt(target, error))
}

/// 這次建立的檔案。沒有保留時刪除，其他人放入的檔案不受影響。
struct Created {
    folder: PathBuf,
    made: bool,
    files: Vec<PathBuf>,
    /// 正在寫入的圖片或資料夾，供回報錯誤。
    place: Option<PathBuf>,
}

impl Created {
    fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            made: false,
            files: Vec::new(),
            place: None,
        }
    }

    /// 建立資料夾並寫入圖片，兩者都不覆寫。
    fn store(&mut self, pictures: Vec<(String, &Picture)>, cancel: &AtomicBool) -> io::Result<()> {
        self.place = Some(self.folder.clone());
        fs::create_dir(&self.folder)?;
        self.made = true;
        for (name, picture) in pictures {
            if cancel.load(Ordering::Relaxed) {
                return Err(cancelled());
            }
            let path = self.folder.join(name);
            self.place = Some(path.clone());
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)?;
            self.files.push(path);
            file.write_all(&picture.data)?;
            file.sync_all()?;
        }
        self.place = None;
        Ok(())
    }

    fn keep(mut self) {
        self.made = false;
        self.files.clear();
    }
}

impl Drop for Created {
    fn drop(&mut self) {
        for file in &self.files {
            let _ = fs::remove_file(file);
        }
        if self.made {
            // 資料夾內還有其他檔案時會失敗並保留。
            let _ = fs::remove_dir(&self.folder);
        }
    }
}

fn commit_as(
    target: &Path,
    extension: &str,
    cancel: &AtomicBool,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> crate::Result<()> {
    check_extension(target, extension)?;
    commit(target, cancel, write).map_err(|error| Error::write(Some(target), error))
}

fn check_extension(target: &Path, extension: &str) -> crate::Result<()> {
    if target
        .extension()
        .and_then(|found| found.to_str())
        .is_none_or(|found| !found.eq_ignore_ascii_case(extension))
    {
        let message = format!("輸出副檔名須為 .{extension}");
        let error = io::Error::new(io::ErrorKind::InvalidInput, message);
        return Err(Error::write(Some(target), error));
    }
    Ok(())
}

/// 將 `write` 的輸出寫入同目錄暫存檔，完成後才提交。不覆寫既有目標。
pub(crate) fn commit(
    target: &Path,
    cancel: &AtomicBool,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    let parent = target
        .parent()
        .filter(|part| !part.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let (temp, file) = TempFile::create(parent)?;
    let mut out = BufWriter::new(file);
    write(&mut out)?;
    let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
    file.sync_all()?;
    drop(file);
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    publish(&temp.0, target, cancel, |temp, target| {
        fs::hard_link(temp, target)
    })
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "已取消")
}

/// 以 `link` 建立目標。磁碟不支援時改為建立新檔並複製內容。兩者都不覆寫。
fn publish(
    temp: &Path,
    target: &Path,
    cancel: &AtomicBool,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    match link(temp, target) {
        // 不支援硬連結時的錯誤種類隨系統與檔案系統而異，因此其他原因都改用複製。
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            copy_new(File::open(temp)?, target, cancel)
        }
        result => result,
    }
}

/// 將 `source` 複製到新建立的 `target`。失敗或取消時刪除它，既有的檔案不受影響。
fn copy_new(source: impl Read, target: &Path, cancel: &AtomicBool) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    // 複製期間其他程式不能讀寫、刪除或替換它。
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    let file = options.open(target)?;
    // `fill` 返回時檔案已關閉，才能刪除。
    let copied = fill(file, source, cancel);
    if copied.is_err() {
        let _ = fs::remove_file(target);
    }
    copied
}

fn fill(mut file: File, mut source: impl Read, cancel: &AtomicBool) -> io::Result<()> {
    let mut buffer = vec![0; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        match source.read(&mut buffer) {
            Ok(0) => return file.sync_all(),
            Ok(count) => file.write_all(&buffer[..count])?,
            // 被系統訊號中斷，不是使用者取消。
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Block, Figure, PageLayout, Paragraph, Rect, Run};
    use crate::testing;

    fn document(text: &str) -> Prepared {
        let rect = Rect::new(40., 40., 500., 750.);
        Prepared {
            pages: vec![PageLayout {
                width: 595.,
                height: 842.,
                content: rect,
                blocks: vec![Block::Paragraph(Paragraph {
                    runs: vec![Run {
                        text: text.into(),
                        font: "Test".into(),
                        size: 12.,
                        ..Run::default()
                    }],
                    size: 12.,
                    ..Paragraph::default()
                })],
                ..PageLayout::default()
            }],
            body_size: 12.,
            pictures: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn folder() -> PathBuf {
        let base = testing::output_root().join(format!(
            "stardust-sea-pdf-tests-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base).expect("可建立獨立測試目錄");
        base
    }

    fn count(folder: &Path) -> usize {
        fs::read_dir(folder).expect("可列出目錄").count()
    }

    fn illustrated() -> Prepared {
        let mut document = document("內文");
        for (index, format) in [PictureFormat::Png, PictureFormat::Jpeg]
            .into_iter()
            .enumerate()
        {
            document.pictures.push(Picture {
                format,
                data: vec![1; 9],
            });
            document.pages[0].floats.push(Figure {
                picture: Some(index),
                ..Figure::default()
            });
        }
        document
    }

    /// 模擬 exFAT 等不支援硬連結的磁碟。
    fn unsupported(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(1))
    }

    #[test]
    fn copies_when_hard_links_are_unsupported() {
        let base = folder();
        let cancel = AtomicBool::new(false);
        let (temp, target) = (base.join("temp"), base.join("target"));
        // 超過一次讀取的大小。
        let content = vec![7; (1 << 20) + 5];
        fs::write(&temp, &content).expect("暫存檔");
        publish(&temp, &target, &cancel, unsupported).expect("複製");
        assert!(fs::read(&target).expect("輸出") == content);

        fs::write(&target, "原有內容").expect("既有檔案");
        let error = publish(&temp, &target, &cancel, unsupported).expect_err("不可覆寫");
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&target).expect("既有"), "原有內容");

        let missing = base.join("沒有").join("target");
        assert!(publish(&temp, &missing, &cancel, unsupported).is_err());
        assert_eq!(count(&base), 2);
        fs::remove_dir_all(base).expect("移除測例目錄");
    }

    /// 先給出一些內容，再執行 `then`。
    struct Interrupted<F>(bool, F);

    impl<F: FnMut() -> io::Result<usize>> Read for Interrupted<F> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                return (self.1)();
            }
            buffer[..9].fill(1);
            Ok(9)
        }
    }

    #[test]
    fn interrupted_copies_remove_only_the_new_file() {
        let base = folder();
        let target = base.join("target");
        let cancel = AtomicBool::new(false);
        let broken = Interrupted(false, || Err(io::Error::other("讀取失敗")));
        assert!(copy_new(broken, &target, &cancel).is_err());
        assert_eq!(count(&base), 0, "寫到一半的檔案已刪除");

        let stopped = Interrupted(false, || {
            assert!(target.is_file(), "正在複製");
            cancel.store(true, Ordering::Relaxed);
            Ok(1)
        });
        let error = copy_new(stopped, &target, &cancel).expect_err("已取消");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(count(&base), 0);

        // 目標是別人的檔案時，取消與失敗都不可刪除它。
        fs::write(&target, "原有內容").expect("既有檔案");
        for source in [&b"a"[..], b""] {
            let error = copy_new(source, &target, &cancel).expect_err("已存在");
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        }
        assert_eq!(fs::read_to_string(&target).expect("既有"), "原有內容");
        fs::remove_dir_all(base).expect("移除測例目錄");
    }

    #[test]
    fn markdown_keeps_pictures_beside_it_and_never_overwrites() {
        let base = folder();
        let cancel = AtomicBool::new(false);
        let target = base.join("報告 (1).md");
        let pictures = base.join("報告 (1).files");
        let page = illustrated();
        commit_markdown(&target, &page, &cancel).expect("可建立文件");
        let text = fs::read_to_string(&target).expect("可讀輸出");
        assert!(
            text.contains("](報告%20%281%29.files/image-002.jpg)"),
            "{text}"
        );
        assert!(!text.starts_with('\u{feff}') && !text.contains('\r'));
        assert_eq!(count(&base), 2, "沒有暫存檔");
        assert_eq!(
            fs::read(pictures.join("image-001.png")).expect("圖片"),
            [1; 9]
        );
        // 任一個已存在時，兩者都不改動。
        let conflict = commit_markdown(&target, &page, &cancel).expect_err("不可覆寫");
        assert!(matches!(conflict, Error::AlreadyExists(path) if path == target));
        fs::remove_file(&target).expect("移除 Markdown");
        for page in [page, document("沒有圖片")] {
            let conflict = commit_markdown(&target, &page, &cancel).expect_err("資料夾已存在");
            assert!(matches!(conflict, Error::AlreadyExists(path) if path == pictures));
            assert_eq!([count(&base), count(&pictures)], [1, 2]);
        }
        let other = base.join("b.md");
        commit_markdown(&other, &document("a\0"), &cancel).expect("略過控制字元");
        assert_eq!(fs::read(&other).expect("可讀輸出"), b"a\n");
        assert_eq!(count(&base), 2, "沒有圖片時不建立資料夾");
        let wrong = commit_markdown(&base.join("a.txt"), &document("a"), &cancel);
        assert!(matches!(wrong, Err(Error::Write { .. })));
        fs::remove_dir_all(base).expect("移除測例目錄");
    }

    #[test]
    fn failed_markdown_removes_only_its_own_files() {
        let base = folder();
        let cancel = AtomicBool::new(true);
        let page = illustrated();
        let error = commit_markdown(&base.join("a.md"), &page, &cancel).expect_err("已取消");
        assert!(matches!(error, Error::Cancelled));
        cancel.store(false, Ordering::Relaxed);
        let mut broken = illustrated();
        broken.pictures.pop();
        let error = commit_markdown(&base.join("a.md"), &broken, &cancel).expect_err("缺少圖片");
        assert!(matches!(error, Error::Unsupported(_)));
        assert_eq!(count(&base), 0);

        let begin = || Created::new(base.join("a.files"));
        // 寫入圖片的途中取消。
        cancel.store(true, Ordering::Relaxed);
        let mut created = begin();
        let result = created.store(markdown_pictures(&page), &cancel);
        assert_eq!(
            result.expect_err("已取消").kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(count(&base), 1);
        drop(created);
        assert_eq!(count(&base), 0);
        // 圖片寫完後才失敗，其他人放入的檔案不可刪除。
        cancel.store(false, Ordering::Relaxed);
        let mut created = begin();
        created
            .store(markdown_pictures(&page), &cancel)
            .expect("寫入圖片");
        let foreign = base.join("a.files").join("別人的.txt");
        fs::write(&foreign, "x").expect("放入檔案");
        drop(created);
        assert_eq!(count(&base.join("a.files")), 1);
        assert!(foreign.is_file());
        fs::remove_dir_all(base).expect("移除測例目錄");
    }

    #[test]
    fn output_is_transactional_on_conflict_bad_xml_and_cancel() {
        type Commit = fn(&Path, &Prepared, &AtomicBool) -> crate::Result<()>;
        let base = folder();
        let formats: [(&str, Commit); 2] = [("docx", commit_docx), ("odt", commit_odt)];
        for (extension, commit) in formats {
            let cancel = AtomicBool::new(false);
            let target = base.join(format!("output.{extension}"));
            let page = document("稅額 & <A>");
            commit(&target, &page, &cancel).expect("可建立文件");
            let previous = fs::read(&target).expect("可讀輸出");
            assert_eq!(&previous[..4], b"PK\x03\x04");
            let conflict = commit(&target, &page, &cancel).expect_err("不可覆寫");
            assert!(matches!(conflict, Error::AlreadyExists(path) if path == target));
            assert_eq!(fs::read(&target).expect("讀回原檔"), previous);
            let wrong = commit(&base.join("a.pdf"), &page, &cancel).expect_err("副檔名");
            assert!(matches!(wrong, Error::Write { .. }));
            let other = base.join(format!("bad.{extension}"));
            let error = commit(&other, &document("a\0"), &cancel).expect_err("無效 XML 不提交");
            assert!(matches!(error, Error::Unsupported(_)));
            cancel.store(true, Ordering::Relaxed);
            let error = commit(&other, &page, &cancel).expect_err("已取消不提交");
            assert!(matches!(error, Error::Cancelled));
            assert_eq!(fs::read_dir(&base).expect("可列出測例目錄").count(), 1);
            fs::remove_file(target).expect("移除測例輸出");
        }
        fs::remove_dir(base).expect("移除空測例目錄");
    }
}
