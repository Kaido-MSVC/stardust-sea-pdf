//! 依頁面清單組成新的 PDF：合併、分割、刪除、重排、重複與旋轉。規則見 ADR-034。
//!
//! 來源逐一加入 [`Assembler`]，寫完即可釋放。物件原樣複製並重新編號，只有頁面、註解、欄位與文件
//! 層級的資料依規則改寫。

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io::{self, Write};
use std::rc::Rc;

use crate::document::{PdfDocument, ReadError, object_error};
use crate::password::Access;
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field};
use crate::syntax::xref::MAX_ENTRIES;
use crate::writer::{self, Failure, Found, Outcome, Output};
use crate::{Error, Result, Rotation};

mod copy;
mod form;
mod names;
mod navigate;
mod parts;

use copy::Copier;
use names::{Unique, fingerprint};
use navigate::Bookmark;
use parts::Label;

/// 輸出檔的大小上限（2 GiB）。
pub const MAX_EDITED_BYTES: u64 = 2 << 30;
/// 輸出檔的頁數上限，與開啟檔案的上限相同。日後可能提高。
pub const MAX_OUTPUT_PAGES: usize = 4096;

/// 頁面樹與名稱樹每個節點的項目數。
const FANOUT: usize = 64;
/// 留在記憶體的書籤、名稱與欄位資料。
const MAX_KEPT: usize = 64 << 20;
/// Catalog 的編號。
const CATALOG: u32 = 1;
/// 頁面樹最上層的編號。
const ROOT: u32 = 2;

/// 無法編輯頁面的原因。
#[derive(Debug)]
#[non_exhaustive]
pub enum EditError {
    /// 檔案設有限制，而且沒有以輸入的密碼開啟。
    Restricted,
    /// 檔案由物件重建，無法確認內容完整。
    Rebuilt,
    /// 沒有這一頁。由 1 起算。
    NoSuchPage(usize),
    /// 沒有頁面、有位置沒有指定頁面，或同一個位置指定了兩次。
    IncompletePages,
    /// 超過數量或大小的上限。
    Limit(&'static str),
    /// 用到的物件無法讀取、超過上限或已取消。
    Read(ReadError),
    /// 無法寫入。超過 [`MAX_EDITED_BYTES`] 時為 [`io::ErrorKind::FileTooLarge`]。
    Write(io::Error),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Restricted => f.write_str("檔案設有使用限制，需要輸入密碼才能編輯頁面"),
            Self::Rebuilt => {
                f.write_str("檔案的結構損壞，只能由殘留的物件重建，無法確認內容完整，因此不輸出")
            }
            Self::NoSuchPage(page) => write!(f, "沒有第 {page} 頁"),
            Self::IncompletePages => f.write_str("頁面清單是空的，或位置重複、缺漏"),
            Self::Limit(what) => f.write_str(what),
            Self::Read(error) => error.fmt(f),
            Self::Write(error) => write!(f, "無法寫入（{}）", error.kind()),
        }
    }
}

impl std::error::Error for EditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(error) => Some(error),
            Self::Write(error) => Some(error),
            _ => None,
        }
    }
}

/// 輸出檔與來源的差別，需要告知使用者。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EditWarning {
    /// 來源設有限制，輸出檔沒有。
    RestrictionsRemoved,
    /// 來源的頁面清單指到不存在的物件，可能缺頁。
    #[non_exhaustive]
    MissingPages {
        /// 數量。
        count: usize,
    },
    /// 數位簽章失效，簽章值已移除，外觀保留。
    SignaturesRemoved,
    /// 書籤的目標不在輸出中，或無法解讀。
    #[non_exhaustive]
    BookmarksRemoved {
        /// 數量。
        count: usize,
    },
    /// 連結或按鈕的目標不在輸出中。
    #[non_exhaustive]
    LinksRemoved {
        /// 數量。
        count: usize,
    },
    /// 具名目的地的頁面不在輸出中，或無法解讀。
    #[non_exhaustive]
    DestinationsRemoved {
        /// 數量。
        count: usize,
    },
    /// 具名目的地與其他來源同名，已改名。
    #[non_exhaustive]
    DestinationsRenamed {
        /// 數量。
        count: usize,
    },
    /// 表單欄位不在輸出的頁面上。
    #[non_exhaustive]
    FieldsRemoved {
        /// 數量。
        count: usize,
    },
    /// 表單欄位與其他來源或重複的頁面同名，已改名。
    #[non_exhaustive]
    FieldsRenamed {
        /// 數量。
        count: usize,
    },
    /// 自動執行的 JavaScript 與動作，包含欄位的自動計算與格式。
    ScriptsRemoved,
    /// 註解與書籤上執行程式碼、送出或重設表單等動作。
    #[non_exhaustive]
    ActionsRemoved {
        /// 數量。
        count: usize,
    },
    /// XFA 表單，一般的表單欄位保留。
    XfaRemoved,
    /// 標記結構，供輔助工具使用。
    StructureRemoved,
    /// 圖層的其他設定組，或無法解讀的圖層設定。
    LayerSettingsRemoved,
    /// 附件與其他來源同名，識別名稱已更改，檔名不變。
    #[non_exhaustive]
    AttachmentsRenamed {
        /// 數量。
        count: usize,
    },
    /// 附件清單有無法解讀的部分。
    #[non_exhaustive]
    AttachmentsRemoved {
        /// 數量。
        count: usize,
    },
    /// 標題、作者等資訊採用第一個來源，這個來源的沒有保留。
    MetadataRemoved,
    /// 標題、作者等資訊損壞，沒有保留。
    MetadataUnreadable,
    /// 各來源的語言或網址基底不同。
    LanguageRemoved,
    /// 各來源的輸出色彩設定不同。
    OutputIntentsRemoved,
    /// 文章串、文件集或頁面範本。
    ExtrasRemoved,
    /// 來源宣告符合 PDF/A 或 PDF/UA，輸出檔沒有驗證。
    ConformanceUnverified,
}

impl fmt::Display for EditWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RestrictionsRemoved => "輸出檔不再有原本的使用限制，請確認你有權這樣使用其內容",
            Self::SignaturesRemoved => {
                "數位簽章已失效，簽章值已移除。頁面上仍看得到簽名的圖樣，不代表簽章有效"
            }
            Self::ScriptsRemoved => "已移除自動執行的程式與動作，表單不再自動計算與檢查",
            Self::XfaRemoved => "已移除 XFA 表單，只保留一般的表單欄位",
            Self::StructureRemoved => "已移除標記結構，螢幕報讀等輔助工具可用的資訊會減少",
            Self::LayerSettingsRemoved => "已移除部分圖層設定，圖層的預設顯示狀態保留",
            Self::MetadataRemoved => "標題、作者等資訊採用第一個檔案，這個檔案的沒有保留",
            Self::MetadataUnreadable => "標題、作者等資訊損壞，沒有保留",
            Self::LanguageRemoved => "各檔案的語言或網址基底不同，沒有保留",
            Self::OutputIntentsRemoved => "各檔案的輸出色彩設定不同，沒有保留",
            Self::ExtrasRemoved => "已移除文章串、文件集或頁面範本",
            Self::ConformanceUnverified => {
                "原檔宣告符合 PDF/A 或 PDF/UA，輸出檔沒有驗證是否仍然符合"
            }
            Self::MissingPages { count } => {
                return write!(f, "原檔的頁面清單有 {count} 項不存在，可能缺頁");
            }
            Self::BookmarksRemoved { count } => {
                return write!(f, "{count} 個書籤的目標不在輸出檔中，已移除目標或書籤");
            }
            Self::LinksRemoved { count } => {
                return write!(f, "{count} 個連結的目標不在輸出檔中，已移除");
            }
            Self::DestinationsRemoved { count } => {
                return write!(f, "{count} 個具名目的地不在輸出檔中，已移除");
            }
            Self::DestinationsRenamed { count } => {
                return write!(f, "{count} 個具名目的地與其他檔案同名，已改名");
            }
            Self::FieldsRemoved { count } => {
                return write!(f, "{count} 個表單欄位不在輸出的頁面上，已移除");
            }
            Self::FieldsRenamed { count } => {
                return write!(f, "{count} 個表單欄位同名，已改名以免互相連動");
            }
            Self::ActionsRemoved { count } => {
                return write!(f, "已移除 {count} 個執行程式碼、送出或重設表單等動作");
            }
            Self::AttachmentsRenamed { count } => {
                return write!(f, "{count} 個附件的識別名稱重複，已更改，檔名不變");
            }
            Self::AttachmentsRemoved { count } => {
                return write!(f, "附件清單有 {count} 處無法解讀，已移除");
            }
        })
    }
}

/// 輸出中的一頁。索引都由 0 起算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// 在輸出中的位置。
    pub position: usize,
    /// 來源的頁面。
    pub page: usize,
    /// 額外的順時針旋轉，與原有的角度相加。
    pub rotation: Rotation,
}

/// 套用到整份文件，因此所有來源都相同才能保留的 Catalog 項目。
const SETTINGS: [&[u8]; 3] = [b"Lang", b"URI", b"OutputIntents"];

/// 套用到整份文件的設定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Setting {
    Absent,
    /// 內容的雜湊值。
    Known([u8; 16]),
    /// 無法比較，視為與任何設定都不同。
    Unknown,
}

impl Setting {
    fn of(
        resolver: &mut crate::syntax::resolver::Resolver<'_>,
        value: Option<&Value>,
    ) -> Result<Self> {
        Ok(match value {
            None => Self::Absent,
            Some(value) => fingerprint(resolver, value)?.map_or(Self::Unknown, Self::Known),
        })
    }

    /// 所有來源的設定相同，可以套用到整份輸出。
    fn is_shared(settings: impl Iterator<Item = Self>) -> bool {
        let settings: Vec<_> = settings.collect();
        settings.len() <= 1
            || (settings.first() != Some(&Self::Unknown)
                && settings.windows(2).all(|pair| pair[0] == pair[1]))
    }
}

/// 合併之前需要知道的來源資訊，由 [`PdfDocument::profile`] 取得。
#[derive(Debug, Clone)]
pub struct Profile {
    pages: usize,
    objects: usize,
    version: [u8; 2],
    /// 順序同 [`SETTINGS`]。
    settings: [Setting; 3],
    has_labels: bool,
}

impl Profile {
    /// 頁數。
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages
    }

    /// 檔案內的物件數，用來估計進度。
    #[must_use]
    pub fn object_count(&self) -> usize {
        self.objects
    }
}

impl PdfDocument<'_> {
    /// 檢查能否加入 [`Assembler`]，不讀取內容。
    ///
    /// # Errors
    ///
    /// [`EditError::Restricted`] 或 [`EditError::Rebuilt`]。
    pub fn check_editable(&self) -> std::result::Result<(), EditError> {
        if self.access() == Access::Empty && self.resolver().has_restrictions() {
            return Err(EditError::Restricted);
        }
        if self.resolver().is_rebuilt() {
            return Err(EditError::Rebuilt);
        }
        Ok(())
    }

    /// 檢查能否編輯，並讀取合併需要的資訊。
    ///
    /// # Errors
    ///
    /// 與 [`Self::check_editable`] 相同，或 Catalog 無法讀取、超過上限、已取消。
    pub fn profile(&mut self) -> std::result::Result<Profile, EditError> {
        self.check_editable()?;
        let (pages, header) = (self.pages().len(), self.structure().version);
        let resolver = self.resolver_mut();
        let root = resolver.root();
        let read = resolver.detached(|resolver| {
            let version = writer::version(resolver, header)?;
            let catalog = resolver.dereference(root)?;
            let catalog = catalog.value.dict()?;
            let mut settings = [Setting::Absent; 3];
            for (setting, key) in settings.iter_mut().zip(SETTINGS) {
                *setting = Setting::of(resolver, field(catalog, key))?;
            }
            Ok(Profile {
                pages,
                objects: resolver.listed(),
                version,
                settings,
                has_labels: field(catalog, b"PageLabels").is_some(),
            })
        });
        read.map_err(|code| EditError::Read(object_error(resolver, root, code)))
    }
}

/// 所有來源共用的狀態。這裡的值都使用輸出的編號。
struct Shared {
    /// 下一個可用的編號。
    next: u32,
    /// 還能留在記憶體的位元組數。
    kept: usize,
    is_merge: bool,
    /// 所有來源都相同，可以保留的 Catalog 項目。
    common: Vec<&'static [u8]>,
    has_labels: bool,
    /// 已加入第一個來源。
    is_started: bool,
    /// 依位置排列的頁面。
    pages: Vec<Option<u32>>,
    labels: Vec<Option<Label>>,
    /// 頁面樹中間層的編號。只有一層時是空的。
    nodes: Vec<u32>,
    /// 直接寫入 Catalog 的項目。
    catalog: Dict,
    info: Option<Value>,
    /// 原檔的識別碼，只用於單一來源。
    original_id: Option<Vec<u8>>,
    digest: [u8; 16],
    bookmarks: Vec<Bookmark>,
    destination_names: Unique,
    destinations: BTreeMap<Vec<u8>, Value>,
    file_names: Unique,
    files: BTreeMap<Vec<u8>, Value>,
    associated: Vec<Value>,
    form: form::Shared,
    layers: parts::Layering,
}

impl Shared {
    fn allocate(&mut self) -> Option<u32> {
        // 輸出的索引也要能由本專案讀取。
        let number = self.next;
        if usize::try_from(number).is_ok_and(|number| number >= MAX_ENTRIES - 1) {
            return None;
        }
        self.next += 1;
        Some(number)
    }

    /// 計入 `value` 占用的記憶體。
    fn keep(&mut self, value: &Value) -> Option<()> {
        self.charge(weight(value))
    }

    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.kept = self.kept.checked_sub(bytes)?;
        Some(())
    }
}

/// 約略的記憶體用量。
fn weight(value: &Value) -> usize {
    const EACH: usize = size_of::<Value>() * 2;
    EACH + match value {
        Value::Name(bytes) | Value::Bytes(bytes) => bytes.len(),
        Value::Array(items) => items.iter().map(weight).sum(),
        Value::Dict(dict) => dict
            .iter()
            .map(|(key, value)| key.len() + EACH + weight(value))
            .sum(),
        _ => 0,
    }
}

fn reference(number: u32) -> ObjectRef {
    ObjectRef {
        number,
        generation: 0,
    }
}

/// 參照輸出物件的值。
fn link(number: u32) -> Value {
    Value::Ref(reference(number))
}

fn integer(number: usize) -> Value {
    Value::Int(i64::try_from(number).unwrap_or(i64::MAX))
}

fn dictionary<const N: usize>(entries: [(&[u8], Value); N]) -> Value {
    Value::Dict(Rc::new(
        entries.map(|(key, value)| (key.to_vec(), value)).into(),
    ))
}

/// 將多個來源的頁面寫成一份 PDF。失敗後不可再使用，輸出也不完整。
pub struct Assembler<W: Write> {
    out: Output<W>,
    shared: Shared,
}

impl<W: Write> fmt::Debug for Assembler<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Assembler")
            .field("pages", &self.shared.pages.len())
            .field("objects", &self.out.count())
            .finish_non_exhaustive()
    }
}

impl<W: Write> Assembler<W> {
    /// 開始寫出共 `pages` 頁的文件。
    ///
    /// `profiles` 是之後會加入的所有來源，順序與 [`Self::add`] 相同。第一個來源提供標題與作者等資訊。
    ///
    /// # Errors
    ///
    /// 沒有頁面、超過頁數上限或寫入失敗。
    pub fn new(
        out: W,
        pages: usize,
        profiles: &[&Profile],
    ) -> std::result::Result<Self, EditError> {
        if pages == 0 || profiles.is_empty() {
            return Err(EditError::IncompletePages);
        }
        if pages > MAX_OUTPUT_PAGES {
            return Err(EditError::Limit("輸出超過 4,096 頁"));
        }
        let version = profiles.iter().map(|profile| profile.version).max();
        let mut out = Output::new(out, MAX_EDITED_BYTES, "輸出的檔案超過 2 GiB");
        out.header(version.unwrap_or_default())
            .map_err(EditError::Write)?;
        let common = SETTINGS.iter().enumerate().filter_map(|(at, &key)| {
            let values = profiles.iter().map(|profile| profile.settings[at]);
            Setting::is_shared(values).then_some(key)
        });
        let count = if pages > FANOUT {
            pages.div_ceil(FANOUT)
        } else {
            0
        };
        let nodes: Vec<_> = (ROOT + 1..).take(count).collect();
        Ok(Self {
            out,
            shared: Shared {
                next: nodes.last().map_or(ROOT + 1, |last| last + 1),
                kept: MAX_KEPT,
                is_merge: profiles.len() > 1,
                common: common.collect(),
                has_labels: profiles.iter().any(|profile| profile.has_labels),
                is_started: false,
                pages: vec![None; pages],
                labels: vec![None; pages],
                nodes,
                catalog: Dict::new(),
                info: None,
                original_id: None,
                digest: [0; 16],
                bookmarks: Vec::new(),
                destination_names: Unique::default(),
                destinations: BTreeMap::new(),
                file_names: Unique::default(),
                files: BTreeMap::new(),
                associated: Vec::new(),
                form: form::Shared::default(),
                layers: parts::Layering::default(),
            },
        })
    }

    /// 加入 `document` 的頁面。同一頁可以出現多次。
    ///
    /// `on_progress` 收到這個來源已寫出的物件數。
    ///
    /// # Errors
    ///
    /// 設有限制而需要密碼、檔案經過重建、頁碼或位置無效、用到的物件無法讀取、超過上限、已取消或寫入
    /// 失敗。
    pub fn add(
        &mut self,
        document: PdfDocument<'_>,
        placements: &[Placement],
        on_progress: impl FnMut(usize),
    ) -> std::result::Result<Vec<EditWarning>, EditError> {
        document.check_editable()?;
        let count = document.pages().len();
        let mut seen = HashSet::new();
        for placement in placements {
            if placement.page >= count {
                return Err(EditError::NoSuchPage(placement.page.saturating_add(1)));
            }
            let is_free = self.shared.pages.get(placement.position) == Some(&None);
            if !is_free || !seen.insert(placement.position) {
                return Err(EditError::IncompletePages);
            }
        }
        if placements.is_empty() {
            return Ok(Vec::new());
        }
        let mut placements = placements.to_vec();
        placements.sort_unstable_by_key(|placement| placement.position);
        Copier::new(&mut self.out, &mut self.shared, document).run(&placements, on_progress)
    }

    /// 寫出頁面樹、書籤與其他文件層級的資料，並取回輸出。
    ///
    /// # Errors
    ///
    /// 有位置沒有頁面、超過上限或寫入失敗。
    pub fn finish(mut self) -> std::result::Result<W, EditError> {
        let pages: Option<Vec<_>> = self.shared.pages.iter().copied().collect();
        let pages = pages.ok_or(EditError::IncompletePages)?;
        self.document(&pages).map_err(|failure| match failure {
            Failure::Write(error) => EditError::Write(error),
            Failure::Read(_) => EditError::Limit("輸出的物件過多，或文件層級的資料過大"),
        })?;
        let trailer = self.trailer();
        self.out.finish(trailer).map_err(EditError::Write)
    }

    fn document(&mut self, pages: &[u32]) -> Outcome<()> {
        self.page_tree(pages)?;
        let mut catalog = std::mem::take(&mut self.shared.catalog);
        let mut names = Dict::new();
        let destinations = std::mem::take(&mut self.shared.destinations);
        let files = std::mem::take(&mut self.shared.files);
        for (key, entries) in [
            (b"Dests".as_slice(), destinations),
            (b"EmbeddedFiles", files),
        ] {
            if !entries.is_empty() {
                names.insert(key.to_vec(), link(self.name_tree(entries)?));
            }
        }
        if !names.is_empty() {
            catalog.insert(b"Names".to_vec(), Value::Dict(Rc::new(names)));
        }
        let associated = std::mem::take(&mut self.shared.associated);
        if !associated.is_empty() {
            catalog.insert(b"AF".to_vec(), Value::Array(associated));
        }
        let bookmarks = std::mem::take(&mut self.shared.bookmarks);
        if !bookmarks.is_empty() {
            let outline = self.outline(bookmarks)?;
            catalog.insert(b"Outlines".to_vec(), link(outline));
        }
        if self.shared.has_labels {
            let labels = parts::label_tree(&self.shared.labels);
            catalog.insert(b"PageLabels".to_vec(), labels);
        }
        if let Some(form) = std::mem::take(&mut self.shared.form).finish() {
            let number = self.write(&form)?;
            catalog.insert(b"AcroForm".to_vec(), link(number));
        }
        if let Some(layers) = std::mem::take(&mut self.shared.layers).finish() {
            catalog.insert(b"OCProperties".to_vec(), layers);
        }
        catalog.insert(b"Type".to_vec(), Value::Name(b"Catalog".to_vec()));
        catalog.insert(b"Pages".to_vec(), link(ROOT));
        self.put(CATALOG, &Value::Dict(Rc::new(catalog)))
    }

    fn page_tree(&mut self, pages: &[u32]) -> Outcome<()> {
        let links = |numbers: &[u32]| Value::Array(numbers.iter().copied().map(link).collect());
        let nodes = std::mem::take(&mut self.shared.nodes);
        for (&node, pages) in nodes.iter().zip(pages.chunks(FANOUT)) {
            let value = dictionary([
                (b"Type", Value::Name(b"Pages".to_vec())),
                (b"Parent", link(ROOT)),
                (b"Kids", links(pages)),
                (b"Count", integer(pages.len())),
            ]);
            self.put(node, &value)?;
        }
        let kids = if nodes.is_empty() { pages } else { &nodes };
        let value = dictionary([
            (b"Type", Value::Name(b"Pages".to_vec())),
            (b"Kids", links(kids)),
            (b"Count", integer(pages.len())),
        ]);
        self.put(ROOT, &value)
    }

    fn trailer(&self) -> Dict {
        let shared = &self.shared;
        let count = self.out.count().to_be_bytes();
        let digest = crate::crypto::md5(&[&shared.digest, &count]).to_vec();
        let first = shared.original_id.clone().filter(|_| !shared.is_merge);
        let first = first.unwrap_or_else(|| digest.clone());
        let id = vec![Value::Bytes(first), Value::Bytes(digest)];
        let mut trailer = Dict::from([
            (b"Root".to_vec(), link(CATALOG)),
            (b"ID".to_vec(), Value::Array(id)),
        ]);
        if let Some(info) = &shared.info {
            trailer.insert(b"Info".to_vec(), info.clone());
        }
        trailer
    }

    /// 以指定的編號寫出 `value`。參照已是輸出的編號。
    fn put(&mut self, number: u32, value: &Value) -> Outcome<()> {
        self.out
            .object(reference(number), value, &mut Found::default())
    }

    /// 以新的編號寫出 `value`。
    fn write(&mut self, value: &Value) -> Outcome<u32> {
        let number = self.shared.allocate().ok_or(Error::Limit)?;
        self.put(number, value)?;
        Ok(number)
    }
}
