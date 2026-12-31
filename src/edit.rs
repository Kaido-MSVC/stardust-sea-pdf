//! 以頁面清單描述要輸出的 PDF：合併、分割、刪除、重排、重複與旋轉。
//!
//! 先以 [`Sources::open`] 開啟來源，再組成 [`PageItem`] 的清單，最後以
//! [`output::commit_pages`](crate::output::commit_pages) 或
//! [`output::commit_parts`](crate::output::commit_parts) 輸出。內容不會重新壓縮或轉成圖片，來源
//! 檔不會修改。沒有保留的內容會以 [`Warning`] 回報，請顯示給使用者。
//!
//! # Examples
//!
//! 合併兩個檔案，再加上第一個檔案的第 1 頁，並順時針旋轉 90 度：
//!
//! ```
//! use std::sync::atomic::AtomicBool;
//! use stardust_sea_pdf::edit::{PageItem, Rotation, Source, Sources};
//! use stardust_sea_pdf::output;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let first = include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");
//! # let second = first;
//! # let folder = std::env::temp_dir().join(format!("stardust-sea-pdf-doc-edit-{}", std::process::id()));
//! # std::fs::create_dir_all(&folder)?;
//! # let target = folder.join("out.pdf");
//! let cancel = AtomicBool::new(false);
//! let sources = vec![
//!     Source::from_bytes("first.pdf", first),
//!     Source::from_bytes("second.pdf", second),
//! ];
//! let mut sources = Sources::open(sources, &cancel)?;
//! let mut pages = sources.all_pages();
//! pages.push(PageItem::new(0, 1).rotated(Rotation::R90));
//! for warning in output::commit_pages(&target, &mut sources, &pages, |_| {})? {
//!     eprintln!("{}：{warning}", sources.name(warning.source).display());
//! }
//! # assert!(target.is_file());
//! # std::fs::remove_dir_all(&folder)?;
//! # Ok(())
//! # }
//! ```

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs::{self, File, Metadata};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;
use std::{fmt, mem};

use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Assembler, EditError, Limits, MAX_INPUT_BYTES, Placement, Profile};

pub use stardust_sea_pdf_engine::{EditWarning, MAX_OUTPUT_PAGES, Rotation};

use crate::{Error, Password, Progress, Result};

/// 來源的數量上限。
pub const MAX_SOURCES: usize = 1024;

/// 讀取一般檔案。最多讀取輸入上限加一個位元組，超過時由解析器拒絕。
///
/// # Errors
///
/// 不是一般檔案、無法讀取或記憶體不足。
pub fn read_pdf(path: &Path) -> io::Result<Vec<u8>> {
    read_stamped(path).map(|(bytes, _)| bytes)
}

/// 檔案的大小與修改時間。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    length: u64,
    /// 檔案系統不提供時為 `None`。
    modified: Option<SystemTime>,
}

impl From<Metadata> for Stamp {
    fn from(metadata: Metadata) -> Self {
        Self {
            length: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
}

/// 檔案的內容，以及讀取之前的大小與修改時間。
fn read_stamped(path: &Path) -> io::Result<(Vec<u8>, Stamp)> {
    let read_limit = u64::try_from(MAX_INPUT_BYTES + 1).unwrap_or(u64::MAX);
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "需要一般檔案"));
    }
    let mut input = Vec::new();
    // 先配置所需的大小，讀取大檔時不必反覆搬移。
    let size = usize::try_from(metadata.len().min(read_limit)).unwrap_or(0);
    input.try_reserve_exact(size.saturating_add(1))?;
    file.take(read_limit).read_to_end(&mut input)?;
    Ok((input, metadata.into()))
}

/// 內容的雜湊值，用來發現檔案在開啟後改變。
///
/// 每 32 個位元組分成 4 組同時計算，大檔的時間遠小於讀取。起始值由 `state` 隨機決定。每一步都可逆，
/// 因此只改變一組 8 個位元組時一定不同，其他情況相同的機率約為 2 的 64 次方分之一。
fn digest(state: &RandomState, bytes: &[u8]) -> u64 {
    // 任意的大奇數，乘法才可逆。
    const FACTOR: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut lanes = [0_u64, 1, 2, 3].map(|lane| state.hash_one(lane));
    let mut mix = |block: &[u8]| {
        for (lane, word) in lanes.iter_mut().zip(block.chunks_exact(8)) {
            let word = u64::from_le_bytes(word.try_into().unwrap_or_default());
            *lane = (*lane ^ word).wrapping_mul(FACTOR).rotate_left(29);
        }
    };
    let blocks = bytes.chunks_exact(32);
    let rest = blocks.remainder();
    blocks.for_each(&mut mix);
    let mut last = [0; 32];
    last[..rest.len()].copy_from_slice(rest);
    mix(&last);
    state.hash_one((lanes, bytes.len()))
}

/// 一個來源檔與它的密碼。
pub struct Source<'a> {
    name: PathBuf,
    /// 沒有內容時由 `name` 讀取。
    bytes: Option<&'a [u8]>,
    password: Option<Password>,
}

/// 不顯示檔案的內容。
impl fmt::Debug for Source<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Source")
            .field("name", &self.name)
            .field("bytes", &self.bytes.map(<[u8]>::len))
            .field("password", &self.password)
            .finish()
    }
}

impl<'a> Source<'a> {
    /// 用到時才讀取的檔案。合併時同時只有一個檔案留在記憶體。
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self {
            name: path.into(),
            bytes: None,
            password: None,
        }
    }

    /// 已在記憶體的檔案。`name` 只用於訊息。
    pub fn from_bytes(name: impl Into<PathBuf>, bytes: &'a [u8]) -> Self {
        Self {
            name: name.into(),
            bytes: Some(bytes),
            password: None,
        }
    }

    /// 指定開啟的密碼。
    #[must_use]
    pub fn with_password(mut self, password: Option<Password>) -> Self {
        self.password = password;
        self
    }

    /// 內容，以及由路徑讀取時的大小與修改時間。
    fn read(&self) -> Result<(Cow<'a, [u8]>, Option<Stamp>)> {
        if let Some(bytes) = self.bytes {
            return Ok((Cow::Borrowed(bytes), None));
        }
        let (bytes, stamp) = read_stamped(&self.name).map_err(|error| self.unreadable(error))?;
        Ok((Cow::Owned(bytes), Some(stamp)))
    }

    /// 目前的大小與修改時間。內容已在記憶體時為 `None`。
    fn stamp(&self) -> Result<Option<Stamp>> {
        if self.bytes.is_some() {
            return Ok(None);
        }
        let metadata = fs::metadata(&self.name).map_err(|error| self.unreadable(error))?;
        Ok(Some(metadata.into()))
    }

    fn unreadable(&self, source: io::Error) -> Error {
        Error::Input {
            path: self.name.clone(),
            source,
        }
    }
}

/// 輸出中的一頁。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PageItem {
    /// 來源的索引，由 0 起算，順序同 [`Sources::open`]。
    pub source: usize,
    /// 頁碼，由 1 起算。
    pub page: usize,
    /// 額外的順時針旋轉，與頁面原有的角度相加。
    pub rotation: Rotation,
}

impl PageItem {
    /// 沒有額外旋轉的頁面。
    #[must_use]
    pub fn new(source: usize, page: usize) -> Self {
        Self {
            source,
            page,
            rotation: Rotation::R0,
        }
    }

    /// 改用指定的旋轉角度。
    #[must_use]
    pub fn rotated(self, rotation: Rotation) -> Self {
        Self { rotation, ..self }
    }
}

/// 輸出檔與某個來源的差別。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Warning {
    /// 來源的索引，由 0 起算。
    pub source: usize,
    /// 沒有保留或已改變的內容。
    pub cause: EditWarning,
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.cause.fmt(f)
    }
}

/// 最後讀取的來源。
struct Loaded<'a> {
    index: usize,
    bytes: Cow<'a, [u8]>,
    stamp: Option<Stamp>,
}

/// 已確認可以編輯的來源。
///
/// 以路徑指定的檔案在寫出時會重讀，並與 [`Self::open`] 時的內容比對。改變時以 [`Error::Source`] 與
/// [`Error::SourceChanged`] 指出是哪一個檔案，不會輸出錯的頁面：
///
/// - 重讀的檔案比對全部內容，因此大小與修改時間都相同的修改也能發現。內容相同時不視為改變，例如
///   只更新修改時間，或換成一份相同的檔案。
/// - 最後讀取的檔案留在記憶體，寫出時只查看大小與修改時間，不同才重讀比對。兩者都沒有改變的修改不會
///   發現，但輸出的仍是 [`Self::open`] 時的內容。
/// - 每個檔案只在寫出它的頁面之前檢查一次。之後才改變時不會發現，也不影響這次的輸出。
/// - 比對使用 64 位元的雜湊值，不是防止惡意竄改的密碼學檢查。
pub struct Sources<'a> {
    items: Vec<Source<'a>>,
    profiles: Vec<Profile>,
    cancel: &'a AtomicBool,
    /// 分割同一個檔案時不必重讀。
    loaded: Option<Loaded<'a>>,
    state: RandomState,
    /// 開啟時的內容，順序與 `items` 相同。已在記憶體的檔案為 `None`。
    digests: Vec<Option<u64>>,
}

impl fmt::Debug for Sources<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sources")
            .field("items", &self.items)
            .field("profiles", &self.profiles)
            .finish_non_exhaustive()
    }
}

impl<'a> Sources<'a> {
    /// 依序檢查所有來源能否開啟與編輯。
    ///
    /// # Errors
    ///
    /// 沒有來源或超過 [`MAX_SOURCES`]、無法讀取、需要密碼、設有限制而需要密碼、結構損壞或已取消。
    /// 來源超過一個時，以 [`Error::Source`] 指出是哪一個。
    pub fn open(items: Vec<Source<'a>>, cancel: &'a AtomicBool) -> Result<Self> {
        if items.is_empty() {
            return Err(Error::NoPages);
        }
        if items.len() > MAX_SOURCES {
            return Err(Error::limit("來源超過 1,024 個"));
        }
        let mut sources = Self {
            items,
            profiles: Vec::new(),
            cancel,
            loaded: None,
            state: RandomState::new(),
            digests: Vec::new(),
        };
        for index in 0..sources.items.len() {
            let profile = sources.with_document(index, |mut document| {
                document.profile().map_err(Error::edit)
            });
            let profile = profile.map_err(|error| sources.blame(index, error))?;
            sources.profiles.push(profile);
        }
        Ok(sources)
    }

    /// 來源的數量。
    #[must_use]
    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// 來源的名稱或路徑。沒有這個來源時是空的。
    #[must_use]
    pub fn name(&self, source: usize) -> &Path {
        let item = self.items.get(source);
        item.map_or(Path::new(""), |item| &item.name)
    }

    /// 來源的頁數。沒有這個來源時為 0。
    #[must_use]
    pub fn page_count(&self, source: usize) -> usize {
        self.profiles.get(source).map_or(0, Profile::page_count)
    }

    /// 一個來源的所有頁面。
    #[must_use]
    pub fn pages(&self, source: usize) -> Vec<PageItem> {
        let pages = 1..=self.page_count(source);
        pages.map(|page| PageItem::new(source, page)).collect()
    }

    /// 所有來源的所有頁面，依來源的順序。用來合併。
    #[must_use]
    pub fn all_pages(&self) -> Vec<PageItem> {
        (0..self.count())
            .flat_map(|source| self.pages(source))
            .collect()
    }

    pub(crate) fn cancel(&self) -> &'a AtomicBool {
        self.cancel
    }

    /// 開啟一個來源並交給 `run`。
    fn with_document<T>(
        &mut self,
        index: usize,
        run: impl FnOnce(PdfDocument<'_>) -> Result<T>,
    ) -> Result<T> {
        self.load(index)?;
        let input = self.loaded.as_ref().map_or(&[][..], |file| &file.bytes);
        let password = self.items[index].password.as_ref();
        let limits = Limits::default();
        run(PdfDocument::open_with_password(
            input,
            limits,
            self.cancel,
            password,
        )?)
    }

    /// 讀取一個來源。第一次讀取時記下內容的雜湊值，之後確認沒有改變。
    fn load(&mut self, index: usize) -> Result<()> {
        let item = &self.items[index];
        if let Some(file) = self.loaded.as_ref().filter(|file| file.index == index) {
            if file.stamp == item.stamp()? {
                return Ok(());
            }
        }
        // 先釋放前一個檔案。
        self.loaded = None;
        let (bytes, stamp) = item.read()?;
        let found = stamp.map(|_| digest(&self.state, &bytes));
        match self.digests.get(index) {
            Some(known) if *known != found => return Err(Error::SourceChanged),
            Some(_) => {}
            // 開啟時依序讀取。
            None => self.digests.push(found),
        }
        self.loaded = Some(Loaded {
            index,
            bytes,
            stamp,
        });
        Ok(())
    }

    /// 有多個來源，或檔案在開啟後改變時，指出是哪一個。
    fn blame(&self, index: usize, error: Error) -> Error {
        let is_clear = self.count() == 1 && !matches!(error, Error::SourceChanged);
        if is_clear || matches!(error, Error::Cancelled | Error::Write { .. }) {
            return error;
        }
        Error::Source {
            index,
            name: self.name(index).into(),
            error: Box::new(error),
        }
    }

    /// 依 `pages` 將 PDF 寫入 `out`。
    pub(crate) fn write<W: Write>(
        &mut self,
        pages: &[PageItem],
        out: W,
        mut on_progress: impl FnMut(Progress),
    ) -> Result<(W, Vec<Warning>)> {
        // 依第一次出現的順序。
        let mut groups: Vec<(usize, Vec<Placement>)> = Vec::new();
        let mut places = vec![None; self.count()];
        for (position, item) in pages.iter().enumerate() {
            let place = places.get_mut(item.source);
            let place = place.ok_or(Error::NoSuchSource(item.source))?;
            if item.page == 0 || item.page > self.page_count(item.source) {
                return Err(self.blame(item.source, Error::NoSuchPage(item.page)));
            }
            let at = *place.get_or_insert_with(|| {
                groups.push((item.source, Vec::new()));
                groups.len() - 1
            });
            groups[at].1.push(Placement {
                position,
                page: item.page - 1,
                rotation: item.rotation,
            });
        }
        let profiles: Vec<_> = groups
            .iter()
            .map(|(source, _)| &self.profiles[*source])
            .collect();
        let total = profiles
            .iter()
            .map(|profile| profile.object_count())
            .sum::<usize>()
            .max(1);
        let mut assembler = Assembler::new(out, pages.len(), &profiles).map_err(Error::edit)?;
        let mut warnings = Vec::new();
        let mut before = 0;
        for (source, placements) in groups {
            let objects = self.profiles[source].object_count();
            let mut report = |count: usize| {
                // 沒有用到的物件不寫出，重複的頁面則會增加，因此只是估計。
                let completed = before + count.min(objects);
                on_progress(Progress::new(completed.min(total - 1), total));
            };
            let added = self.with_document(source, |document| {
                Ok(assembler.add(document, &placements, &mut report))
            });
            let found = match added {
                Ok(Ok(found)) => found,
                // 與特定的來源無關。
                Ok(Err(error @ (EditError::Write(_) | EditError::Limit(_)))) => {
                    return Err(Error::edit(error));
                }
                Ok(Err(error)) => return Err(self.blame(source, Error::edit(error))),
                Err(error) => return Err(self.blame(source, error)),
            };
            let found = found.into_iter().map(|cause| Warning { source, cause });
            warnings.extend(found);
            before += objects;
        }
        let out = assembler.finish().map_err(Error::edit)?;
        on_progress(Progress::new(total, total));
        warnings.sort_by_key(|warning| warning.source);
        Ok((out, warnings))
    }
}

/// 解讀 `1-3,5,8-` 形式的頁碼，回傳由 1 起算的頁碼，順序與寫法相同。
///
/// 每一項是一頁、一段範圍，或到最後一頁的 `8-`。`5-3` 表示反向，同一頁可以重複。
///
/// # Errors
///
/// 寫法無法辨識、頁碼超過 `count`，或合計超過 [`MAX_OUTPUT_PAGES`] 頁。
///
/// # Examples
///
/// ```
/// use stardust_sea_pdf::edit::parse_pages;
///
/// assert_eq!(parse_pages("1-3,5,8-", 9), Ok(vec![1, 2, 3, 5, 8, 9]));
/// assert_eq!(parse_pages("3-1", 3), Ok(vec![3, 2, 1]));
/// let error = parse_pages("2,12", 9).map_err(|error| error.to_string());
/// assert_eq!(error, Err("頁碼「12」無效：檔案只有 9 頁".to_owned()));
/// ```
pub fn parse_pages(text: &str, count: usize) -> std::result::Result<Vec<usize>, PageListError> {
    let mut pages = Vec::new();
    for item in text.split(',').map(str::trim) {
        let fail = |reason| PageListError {
            item: item.chars().take(32).collect(),
            reason,
        };
        let number = |text: &str| {
            let text = text.trim();
            if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(fail(Reason::Syntax));
            }
            // 位數過多時一定超過頁數。
            match text.parse().unwrap_or(usize::MAX) {
                0 => Err(fail(Reason::Zero)),
                page if page > count => Err(fail(Reason::Missing(count))),
                page => Ok(page),
            }
        };
        let (first, last) = match item.split_once('-') {
            None if item.is_empty() => return Err(fail(Reason::Empty)),
            None => (number(item)?, number(item)?),
            Some((first, last)) => {
                let first = number(first)?;
                let last = if last.trim().is_empty() {
                    count
                } else {
                    number(last)?
                };
                (first, last)
            }
        };
        if pages.len() + first.abs_diff(last) >= MAX_OUTPUT_PAGES {
            return Err(fail(Reason::TooMany));
        }
        if first <= last {
            pages.extend(first..=last);
        } else {
            pages.extend((last..=first).rev());
        }
    }
    Ok(pages)
}

/// 頁碼的寫法無效。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageListError {
    /// 有問題的那一項。
    item: String,
    reason: Reason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    Empty,
    Syntax,
    Zero,
    /// 檔案的頁數。
    Missing(usize),
    TooMany,
}

impl fmt::Display for PageListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.reason == Reason::Empty {
            return f.write_str("頁碼有空白的項目，請寫成 1-3,5,8- 的形式");
        }
        write!(f, "頁碼「{}」無效：", self.item)?;
        match self.reason {
            Reason::Empty | Reason::Syntax => f.write_str("請寫成 5、1-3 或 8- 的形式"),
            Reason::Zero => f.write_str("頁碼由 1 起算"),
            Reason::Missing(count) => write!(f, "檔案只有 {count} 頁"),
            Reason::TooMany => write!(f, "合計超過 {MAX_OUTPUT_PAGES} 頁"),
        }
    }
}

impl std::error::Error for PageListError {}

/// 移除 `source` 的指定頁碼，其餘維持原順序。其他來源的頁面不受影響。
#[must_use]
pub fn without_pages(items: Vec<PageItem>, source: usize, pages: &[usize]) -> Vec<PageItem> {
    let removed: HashSet<_> = pages.iter().copied().collect();
    let mut items = items;
    items.retain(|item| item.source != source || !removed.contains(&item.page));
    items
}

/// 將 `source` 的指定頁碼設為 `rotation`，其餘不變。其他來源的頁面不受影響。
pub fn rotate_pages(items: &mut [PageItem], source: usize, pages: &[usize], rotation: Rotation) {
    let rotated: HashSet<_> = pages.iter().copied().collect();
    for item in items {
        if item.source == source && rotated.contains(&item.page) {
            item.rotation = rotation;
        }
    }
}

/// 每 `size` 頁分成一份，最後一份可能較少。`size` 為 0 時視為 1。
#[must_use]
pub fn split_every(items: Vec<PageItem>, size: usize) -> Vec<Vec<PageItem>> {
    let mut parts = Vec::new();
    let mut part = Vec::new();
    for item in items {
        part.push(item);
        if part.len() >= size {
            parts.push(mem::take(&mut part));
        }
    }
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_lists_explain_what_is_wrong() {
        let parse = |text| parse_pages(text, 9).map_err(|error| error.to_string());
        for (text, expected) in [
            ("5", vec![5]),
            ("1-3,5,8-", vec![1, 2, 3, 5, 8, 9]),
            (" 2 , 4 - 3 ", vec![2, 4, 3]),
            ("9-,1,1", vec![9, 1, 1]),
        ] {
            assert_eq!(parse(text), Ok(expected), "{text}");
        }
        for (text, expected) in [
            ("", "空白的項目"),
            ("1,,2", "空白的項目"),
            ("1,", "空白的項目"),
            ("0", "「0」無效：頁碼由 1 起算"),
            ("1-10", "「1-10」無效：檔案只有 9 頁"),
            ("10-", "只有 9 頁"),
            ("99999999999999999999999", "只有 9 頁"),
            ("-3", "請寫成"),
            ("1-2-3", "請寫成"),
            ("+1", "請寫成"),
            ("a", "請寫成"),
            ("１", "請寫成"),
        ] {
            let message = parse(text).expect_err(text);
            assert!(message.contains(expected), "{text}：{message}");
        }
        let repeated = ["1-4096"; 2].join(",");
        assert_eq!(parse_pages("1-", 4096).map(|pages| pages.len()), Ok(4096));
        let error = parse_pages(&repeated, 4096).expect_err("過多");
        assert!(error.to_string().contains("超過 4096 頁"), "{error}");
    }

    #[test]
    fn lists_are_rearranged_without_a_document() {
        let items: Vec<_> = (1..=5).map(|page| PageItem::new(0, page)).collect();
        let pages = |items: &[PageItem]| items.iter().map(|item| item.page).collect::<Vec<_>>();
        assert_eq!(
            pages(&without_pages(items.clone(), 0, &[2, 4, 4])),
            [1, 3, 5]
        );
        let mut rotated = items.clone();
        rotate_pages(&mut rotated, 0, &[2, 2], Rotation::R90);
        let turned: Vec<_> = rotated.iter().map(|item| item.rotation).collect();
        assert_eq!(turned[1], Rotation::R90);
        assert_eq!(turned[2], Rotation::R0);
        let sizes = |size| {
            let parts = split_every(items.clone(), size);
            parts.iter().map(Vec::len).collect::<Vec<_>>()
        };
        assert_eq!(sizes(0), [1; 5]);
        assert_eq!(sizes(2), [2, 2, 1]);
        assert_eq!(sizes(9), [5]);
    }

    #[test]
    fn digests_cover_every_byte_and_the_length() {
        let state = RandomState::new();
        for length in [0, 1, 31, 32, 33, 100] {
            let bytes = vec![0; length];
            let expected = digest(&state, &bytes);
            assert_eq!(digest(&state, &bytes), expected);
            assert_ne!(digest(&state, &vec![0; length + 1]), expected, "{length}");
            for at in 0..length {
                let mut changed = bytes.clone();
                changed[at] = 1;
                assert_ne!(digest(&state, &changed), expected, "{length} {at}");
            }
        }
    }

    #[test]
    fn only_the_named_source_is_changed() {
        let items =
            [(0, 1), (1, 1), (0, 2), (1, 2)].map(|(source, page)| PageItem::new(source, page));
        let left = without_pages(items.to_vec(), 1, &[2]);
        assert_eq!(left, items[..3]);
        assert_eq!(without_pages(items.to_vec(), 2, &[1, 2]), items);
        let mut turned = items;
        rotate_pages(&mut turned, 1, &[1, 2], Rotation::R180);
        let expected = [Rotation::R0, Rotation::R180, Rotation::R0, Rotation::R180];
        assert_eq!(turned.map(|item| item.rotation), expected);
    }
}
