//! 文件資訊、書籤、目的地、頁面標籤與附件。規則見 ADR-033。
//!
//! 所有資料都來自檔案，不可信任。損壞的部分略過並列為警告，只有取消會停止讀取。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use crate::buffers::Lease;
use crate::content::annotation::{HIDDEN, NO_VIEW, address};
use crate::document::PageSpec;
use crate::font::{lookup, name, with_value};
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field, push};
use crate::syntax::resolver::{Presence, Resolver};
use crate::{Error, Geometry, Result, Rotation};

mod string;

pub(crate) use string::text;
pub use string::{Date, DateTime};

/// 書籤的數量與階層。
const MAX_BOOKMARKS: usize = 1 << 16;
const MAX_DEPTH: usize = 64;
/// 名稱樹與數字樹的節點與項目合計。
const MAX_ENTRIES: usize = 1 << 18;
const MAX_ATTACHMENTS: usize = 1 << 12;
/// 一頁的註解數。
const MAX_ANNOTATIONS: usize = 1 << 16;
/// 標題、檔名與頁面標籤的字元數。
const MAX_NAME: usize = 1 << 12;
/// 文件資訊與附件說明的字元數。
const MAX_TEXT: usize = 1 << 16;
/// 一次讀取的所有文字。同一個字串可被多次引用。
const MAX_TOTAL_TEXT: usize = 16 << 20;
/// 一次讀取的語法單位，見 [`Resolver::recycle`]。
const MAX_WORK: usize = 8_000_000;
/// XMP 的位元組數。
const MAX_XMP: usize = 1 << 20;

/// 文件的資訊。XMP 尚未解析。
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct DocumentInfo {
    /// 文件資訊字典（`Info`）的內容。
    pub fields: Fields,
    /// XMP 的原始內容，已解密並解壓縮。
    pub xmp: Option<Vec<u8>>,
    /// PDF 2.0 不建議使用文件資訊字典，以 XMP 為先。
    pub prefers_xmp: bool,
    pub bookmarks: Vec<Bookmark>,
    /// 每一頁的標籤。檔案沒有設定時是空的。
    pub page_labels: Vec<String>,
    pub attachments: Vec<Attachment>,
    pub warnings: Vec<InfoWarning>,
}

/// 文件資訊的欄位。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Fields {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    /// 建立原始文件的程式。
    pub creator: Option<String>,
    /// 產生 PDF 的程式。
    pub producer: Option<String>,
    pub created: Option<Date>,
    pub modified: Option<Date>,
}

/// 一個書籤與它的下層。
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Bookmark {
    /// 標題。
    pub title: String,
    /// 預設展開下層。沒有下層時為 `false`。
    pub is_open: bool,
    /// 沒有設定目的地時為 `None`。
    pub target: Option<Target>,
    /// 下層的書籤。
    pub children: Vec<Bookmark>,
}

/// 書籤或連結的目標。
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Target {
    /// 這份文件內的位置。
    Page(Destination),
    /// 外部位址，只含可見的 ASCII 字元。是否安全由呼叫端判斷。
    Uri(String),
    /// 沒有執行的動作。只列出種類，不含內容。
    Action(ActionKind),
    /// 找不到頁面或名稱，或內容無效。
    Missing,
}

/// 文件內的位置。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Destination {
    /// 由 1 起算的頁碼。
    pub page: usize,
    /// 左緣的顯示座標，單位為 pt。沒有指定時為 `None`，表示維持目前的位置。
    pub x: Option<f64>,
    /// 上緣的顯示座標，單位為 pt。沒有指定時為 `None`，表示維持目前的位置。
    pub y: Option<f64>,
    /// 顯示方式。
    pub view: View,
}

/// 目的地的縮放方式，名稱與 PDF 規格相同。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum View {
    /// 指定倍率，1 為實際大小。沒有指定時為 `None`，表示維持目前的倍率。
    #[non_exhaustive]
    Xyz {
        /// 縮放倍率。`None` 表示維持目前的倍率。
        zoom: Option<f64>,
    },
    /// 整頁。
    Fit,
    /// 頁寬。
    FitH,
    /// 頁高。
    FitV,
    /// 顯示座標的矩形 `[左, 上, 右, 下]`。
    FitR([f64; 4]),
    /// 頁面內容的外框。
    FitB,
    /// 頁面內容的寬度。
    FitBH,
    /// 頁面內容的高度。
    FitBV,
}

/// 沒有執行的動作種類，名稱與 PDF 規格相同。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ActionKind {
    /// 開啟另一份 PDF。
    GoToR,
    /// 開啟附件內的 PDF。
    GoToE,
    /// 啟動程式或開啟檔案。
    Launch,
    /// 執行 JavaScript。
    JavaScript,
    /// 檢視器的內建指令，例如下一頁。
    Named,
    /// 送出表單。
    SubmitForm,
    /// 清除表單。
    ResetForm,
    /// 匯入表單資料。
    ImportData,
    /// 顯示或隱藏註解。
    Hide,
    /// 前往文章串。
    Thread,
    /// 播放聲音。
    Sound,
    /// 播放影片。
    Movie,
    /// 播放多媒體。
    Rendition,
    /// 其他種類，或沒有寫明。
    Other,
}

impl ActionKind {
    fn from_name(name: &[u8]) -> Self {
        match name {
            b"GoToR" => Self::GoToR,
            b"GoToE" => Self::GoToE,
            b"Launch" => Self::Launch,
            b"JavaScript" => Self::JavaScript,
            b"Named" => Self::Named,
            b"SubmitForm" => Self::SubmitForm,
            b"ResetForm" => Self::ResetForm,
            b"ImportData" => Self::ImportData,
            b"Hide" => Self::Hide,
            b"Thread" => Self::Thread,
            b"Sound" => Self::Sound,
            b"Movie" => Self::Movie,
            b"Rendition" => Self::Rendition,
            _ => Self::Other,
        }
    }
}

impl fmt::Display for ActionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Other => f.write_str("其他動作"),
            // 變體的名稱就是規格的名稱。
            kind => write!(f, "{kind:?}"),
        }
    }
}

/// 頁面上的連結。
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PageLink {
    /// 顯示座標的範圍 `[左, 上, 右, 下]`，單位為 pt。
    pub bounds: [f64; 4],
    /// 連結的目標。
    pub target: Target,
}

/// 一頁的連結。
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct PageLinks {
    /// 依檔案中的順序排列。
    pub links: Vec<PageLink>,
    /// 略過或只列出一部分的內容。
    pub warnings: Vec<InfoWarning>,
}

/// 附件的說明。內容另外讀取。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Attachment {
    /// 檔案提供的名稱，原樣回傳。
    ///
    /// **不可直接當作路徑。** 可能含有 `..`、磁碟代號、路徑分隔符號或控制字元。
    pub name: String,
    /// 說明文字。
    pub description: Option<String>,
    /// 檔案宣告的內容種類，例如 `text/plain`。
    pub media_type: Option<String>,
    /// 檔案宣告的大小，單位為位元組。可能與實際內容不同。
    pub size: Option<u64>,
    /// 建立時間。
    pub created: Option<Date>,
    /// 修改時間。
    pub modified: Option<Date>,
    /// 來自頁面註解時，由 1 起算的頁碼。
    pub page: Option<usize>,
    pub(crate) stream: ObjectRef,
}

/// 沒有完整列出的部分。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InfoWarning {
    /// 沒有完整列出的是哪一部分。
    pub part: InfoPart,
    /// 沒有完整列出的原因。
    pub cause: InfoCause,
}

/// 文件資訊的種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InfoPart {
    /// 標題、作者等欄位。
    Fields,
    /// XMP 中繼資料。
    Xmp,
    /// 書籤。
    Bookmarks,
    /// 具名目的地。
    Destinations,
    /// 連結。
    Links,
    /// 頁面標籤。
    PageLabels,
    /// 附件。
    Attachments,
}

/// 沒有完整列出的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InfoCause {
    /// 損壞、循環參照或使用未支援的功能，該處已略過。
    #[non_exhaustive]
    Skipped {
        /// 略過的數量。
        count: usize,
    },
    /// 超過數量、長度或工作量的上限，只有前面的部分。
    Truncated,
}

impl InfoWarning {
    pub(crate) fn new(part: InfoPart, cause: InfoCause) -> Self {
        Self { part, cause }
    }

    /// 供主套件附加略過的內容，不屬於穩定介面。
    #[doc(hidden)]
    #[must_use]
    pub fn skipped(part: InfoPart, count: usize) -> Self {
        Self::new(part, InfoCause::Skipped { count })
    }
}

impl fmt::Display for InfoWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.part {
            InfoPart::Fields => "文件資訊",
            InfoPart::Xmp => "XMP 中繼資料",
            InfoPart::Bookmarks => "書籤",
            InfoPart::Destinations => "具名目的地",
            InfoPart::Links => "連結",
            InfoPart::PageLabels => "頁面標籤",
            InfoPart::Attachments => "附件",
        })?;
        match self.cause {
            InfoCause::Skipped { count } => write!(f, "有 {count} 處無法解讀，已略過"),
            InfoCause::Truncated => f.write_str("超過處理上限，只列出前面的部分"),
        }
    }
}

/// 記下略過或截斷的部分，相同的合併計算。
fn note_info(warnings: &mut Vec<InfoWarning>, part: InfoPart, cause: InfoCause) {
    for warning in warnings.iter_mut().filter(|warning| warning.part == part) {
        match (&mut warning.cause, cause) {
            (InfoCause::Skipped { count }, InfoCause::Skipped { count: more }) => {
                *count = count.saturating_add(more);
                return;
            }
            (InfoCause::Truncated, InfoCause::Truncated) => return,
            _ => {}
        }
    }
    warnings.push(InfoWarning::new(part, cause));
}

/// 具名目的地。整份文件只讀取一次。
#[derive(Debug, Default)]
pub(crate) struct Names {
    /// `Names` 樹，以字串為鍵。
    pub(crate) strings: HashMap<Vec<u8>, Value>,
    /// 舊式的 `Dests` 字典，以名稱為鍵。
    pub(crate) legacy: HashMap<Vec<u8>, Value>,
    pub(crate) warnings: Vec<InfoWarning>,
    lease: Option<Lease>,
}

/// 讀取文件資訊期間的狀態。
pub(crate) struct Walker<'r, 'a> {
    resolver: &'r mut Resolver<'a>,
    pages: &'r [PageSpec],
    /// 頁面物件的索引。
    index: HashMap<ObjectRef, usize>,
    names: &'r mut Option<Rc<Names>>,
    pub(crate) warnings: Vec<InfoWarning>,
    work: usize,
    text: usize,
}

impl<'r, 'a> Walker<'r, 'a> {
    pub(crate) fn new(
        resolver: &'r mut Resolver<'a>,
        pages: &'r [PageSpec],
        names: &'r mut Option<Rc<Names>>,
    ) -> Self {
        let mut index = HashMap::new();
        for (at, page) in pages.iter().enumerate() {
            index.entry(page.object).or_insert(at);
        }
        Self {
            resolver,
            pages,
            index,
            names,
            warnings: Vec::new(),
            work: MAX_WORK,
            text: MAX_TOTAL_TEXT,
        }
    }

    /// 讀取整份文件的資訊。只有取消會失敗。
    pub(crate) fn document(mut self, version: [u8; 2]) -> Result<DocumentInfo> {
        let mut info = DocumentInfo {
            fields: self.fields()?,
            ..DocumentInfo::default()
        };
        let root = self.resolver.root();
        let catalog = self.resolver.dereference(root);
        let Some(catalog) = self.attempt(InfoPart::Bookmarks, catalog)? else {
            info.warnings = self.warnings;
            return Ok(info);
        };
        let Ok(catalog) = catalog.value.dict() else {
            return Ok(info);
        };
        let newer = lookup(self.resolver, catalog, b"Version", |value| {
            Ok(value.name()?.starts_with(b"2"))
        });
        let newer = self.attempt(InfoPart::Fields, newer)?.flatten();
        info.prefers_xmp = version[0] >= 2 || newer == Some(true);

        let xmp = self.xmp(catalog);
        info.xmp = self.attempt(InfoPart::Xmp, xmp)?.flatten();
        self.bookmarks(catalog, &mut info.bookmarks)?;
        info.page_labels = self.page_labels(catalog)?;
        info.attachments = self.attachments(catalog)?;
        info.warnings = self.warnings;
        Ok(info)
    }

    /// 讀取一頁的連結。只有取消會失敗。
    pub(crate) fn links(mut self, page: usize) -> Result<PageLinks> {
        let mut links = Vec::new();
        let geometry = self.pages[page].geometry;
        for item in self.annotations(page, InfoPart::Links)? {
            let link = self.link(&item, geometry);
            match self.attempt(InfoPart::Links, link)? {
                Some(link) => links.extend(link),
                None if self.is_spent() => break,
                None => {}
            }
        }
        Ok(PageLinks {
            links,
            warnings: self.warnings,
        })
    }

    /// 可略過的錯誤與超過上限記為警告，取消則往外傳。
    fn attempt<T>(&mut self, part: InfoPart, result: Result<T>) -> Result<Option<T>> {
        let cause = match result {
            Ok(value) => {
                let used = self.resolver.recycle();
                self.work = self.work.saturating_sub(used);
                return Ok(Some(value));
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(Error::Limit) => InfoCause::Truncated,
            Err(_) => InfoCause::Skipped { count: 1 },
        };
        if cause == InfoCause::Truncated {
            // 其他部分重新計算用量，但計入總量。
            let used = self.resolver.renew();
            self.work = self.work.saturating_sub(used);
        }
        note_info(&mut self.warnings, part, cause);
        Ok(None)
    }

    /// 已用完一次讀取的工作量。
    fn is_spent(&self) -> bool {
        self.work == 0
    }

    fn note(&mut self, part: InfoPart, cause: InfoCause) {
        note_info(&mut self.warnings, part, cause);
    }

    fn check(&self) -> Result<()> {
        self.resolver.check_cancel()?;
        if self.is_spent() {
            Err(Error::Limit)
        } else {
            Ok(())
        }
    }

    /// 指向不存在的物件，依規格視為 null。
    fn present<'d>(&self, dict: &'d Dict, key: &[u8]) -> Option<&'d Value> {
        field(dict, key).filter(|value| match value {
            Value::Ref(id) => self.resolver.presence(*id) == Presence::Listed,
            _ => true,
        })
    }

    /// 字串欄位，過長時截斷。
    fn string(
        &mut self,
        dict: &Dict,
        key: &[u8],
        part: InfoPart,
        limit: usize,
    ) -> Result<Option<String>> {
        let Some(value) = self.present(dict, key) else {
            return Ok(None);
        };
        let direct = self.resolver.direct_value(value);
        let Some(direct) = self.attempt(part, direct)? else {
            return Ok(None);
        };
        match direct.as_deref().unwrap_or(value) {
            Value::Bytes(bytes) => {
                let (text, is_cut) = string::text(bytes, limit.min(self.text));
                self.text -= text.chars().count();
                if is_cut {
                    self.note(part, InfoCause::Truncated);
                }
                Ok(Some(text))
            }
            Value::Null => Ok(None),
            _ => {
                self.note(part, InfoCause::Skipped { count: 1 });
                Ok(None)
            }
        }
    }

    fn date(&mut self, dict: &Dict, key: &[u8], part: InfoPart) -> Result<Option<Date>> {
        Ok(self.string(dict, key, part, MAX_NAME)?.map(Date::new))
    }

    fn fields(&mut self) -> Result<Fields> {
        const PART: InfoPart = InfoPart::Fields;
        let Some(value) = self.resolver.info().cloned() else {
            return Ok(Fields::default());
        };
        if matches!(&value, Value::Ref(id) if self.resolver.presence(*id) != Presence::Listed) {
            return Ok(Fields::default());
        }
        let direct = self.resolver.direct_value(&value);
        let Some(direct) = self.attempt(PART, direct)? else {
            return Ok(Fields::default());
        };
        let Value::Dict(dict) = direct.as_deref().unwrap_or(&value) else {
            return Ok(Fields::default());
        };
        Ok(Fields {
            title: self.string(dict, b"Title", PART, MAX_TEXT)?,
            author: self.string(dict, b"Author", PART, MAX_TEXT)?,
            subject: self.string(dict, b"Subject", PART, MAX_TEXT)?,
            keywords: self.string(dict, b"Keywords", PART, MAX_TEXT)?,
            creator: self.string(dict, b"Creator", PART, MAX_TEXT)?,
            producer: self.string(dict, b"Producer", PART, MAX_TEXT)?,
            created: self.date(dict, b"CreationDate", PART)?,
            modified: self.date(dict, b"ModDate", PART)?,
        })
    }

    fn xmp(&mut self, catalog: &Dict) -> Result<Option<Vec<u8>>> {
        let Some(value) = self.present(catalog, b"Metadata") else {
            return Ok(None);
        };
        let object = self.resolver.dereference(value.reference()?)?;
        if !object.has_stream() {
            return Err(Error::Malformed);
        }
        let data = self.resolver.decode(&object)?;
        if data.len() > MAX_XMP {
            return Err(Error::Limit);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(data.len())
            .map_err(|_| Error::Limit)?;
        bytes.extend_from_slice(&data);
        Ok(Some(bytes))
    }

    fn bookmarks(&mut self, catalog: &Dict, output: &mut Vec<Bookmark>) -> Result<()> {
        const PART: InfoPart = InfoPart::Bookmarks;
        let Some(value) = self.present(catalog, b"Outlines") else {
            return Ok(());
        };
        let outline = self.resolver.direct_value(value);
        let Some(outline) = self.attempt(PART, outline)? else {
            return Ok(());
        };
        let Value::Dict(outline) = outline.as_deref().unwrap_or(value) else {
            return Ok(());
        };
        let mut seen = HashSet::new();
        if let Value::Ref(id) = value {
            seen.insert(*id);
        }
        if let Some(first) = self.present(outline, b"First") {
            *output = self.siblings(first.clone(), 1, &mut seen)?;
        }
        Ok(())
    }

    /// 同一層的書籤，以及各自的下層。
    fn siblings(
        &mut self,
        first: Value,
        depth: usize,
        seen: &mut HashSet<ObjectRef>,
    ) -> Result<Vec<Bookmark>> {
        const PART: InfoPart = InfoPart::Bookmarks;
        let mut output = Vec::new();
        let mut next = Some(first);
        while let Some(value) = next.take() {
            let checked = self.check();
            let is_full = depth > MAX_DEPTH || seen.len() > MAX_BOOKMARKS;
            if self.attempt(PART, checked)?.is_none() {
                break;
            }
            if is_full {
                self.note(PART, InfoCause::Truncated);
                break;
            }
            // 循環參照，或不是間接物件而無法判斷是否重複。
            if !value.reference().is_ok_and(|id| seen.insert(id)) {
                self.note(PART, InfoCause::Skipped { count: 1 });
                break;
            }
            let object = self.resolver.direct_value(&value);
            let object = self.attempt(PART, object)?.flatten();
            let Some(Value::Dict(dict)) = object.as_deref() else {
                self.note(PART, InfoCause::Skipped { count: 1 });
                break;
            };
            let title = self.string(dict, b"Title", PART, MAX_NAME)?;
            let target = self.target(dict);
            let target = self.attempt(PART, target)?;
            let count = lookup(self.resolver, dict, b"Count", Value::int);
            let count = self.attempt(PART, count)?.flatten();
            let children = match self.present(dict, b"First") {
                Some(first) => self.siblings(first.clone(), depth + 1, seen)?,
                None => Vec::new(),
            };
            output.push(Bookmark {
                title: title.unwrap_or_default(),
                is_open: count.is_some_and(|count| count > 0) && !children.is_empty(),
                target: target.unwrap_or(Some(Target::Missing)),
                children,
            });
            next = self.present(dict, b"Next").cloned();
        }
        Ok(output)
    }

    /// 書籤或連結的 `Dest` 與 `A`。
    fn target(&mut self, dict: &Dict) -> Result<Option<Target>> {
        if let Some(value) = field(dict, b"Dest") {
            return self.destination(value).map(Some);
        }
        let Some(value) = field(dict, b"A") else {
            return Ok(None);
        };
        let direct = self.resolver.direct_value(value)?;
        let action = match direct.as_deref().unwrap_or(value) {
            Value::Dict(action) => action,
            Value::Null => return Ok(None),
            _ => return Err(Error::Malformed),
        };
        let kind = name(self.resolver, action, b"S")?.unwrap_or_default();
        Ok(Some(match kind.as_slice() {
            b"GoTo" => match field(action, b"D") {
                Some(value) => self.destination(value)?,
                None => Target::Missing,
            },
            b"URI" => {
                let found = lookup(self.resolver, action, b"URI", |value| {
                    Ok(address(value.bytes()?))
                })?;
                found.flatten().map_or(Target::Missing, Target::Uri)
            }
            kind => Target::Action(ActionKind::from_name(kind)),
        }))
    }

    /// 明確或具名的目的地。
    fn destination(&mut self, value: &Value) -> Result<Target> {
        let direct = self.resolver.direct_value(value)?;
        let value = direct.as_deref().unwrap_or(value);
        let (Value::Name(key) | Value::Bytes(key)) = value else {
            return self.explicit(value);
        };
        let names = self.names()?;
        let [first, second] = if matches!(value, Value::Name(_)) {
            [&names.legacy, &names.strings]
        } else {
            [&names.strings, &names.legacy]
        };
        match first.get(key).or_else(|| second.get(key)) {
            Some(value) => {
                let direct = self.resolver.direct_value(value)?;
                self.explicit(direct.as_deref().unwrap_or(value))
            }
            None => Ok(Target::Missing),
        }
    }

    /// `[頁面 /XYZ 左 上 倍率]` 等陣列，或內含這個陣列的字典。
    fn explicit(&mut self, value: &Value) -> Result<Target> {
        let inner = match value {
            Value::Dict(dict) => match field(dict, b"D") {
                Some(value) => match self.resolver.direct_value(value)? {
                    Some(value) => Some(value),
                    None => Some(Rc::new(value.clone())),
                },
                None => None,
            },
            _ => None,
        };
        let Value::Array(items) = inner.as_deref().unwrap_or(value) else {
            return Ok(Target::Missing);
        };
        let page = match items.first() {
            Some(Value::Ref(id)) => self.index.get(id).copied(),
            Some(value) => value.unsigned().ok(),
            None => None,
        };
        let Some((page, spec)) = page.and_then(|page| Some((page, self.pages.get(page)?))) else {
            return Ok(Target::Missing);
        };
        let geometry = spec.geometry;
        let kind = match items.get(1) {
            Some(value) => with_value(self.resolver, value, |_, value| {
                Ok(value.name().unwrap_or_default().to_vec())
            })?,
            None => Vec::new(),
        };
        let mut numbers = [None; 4];
        for (number, value) in numbers.iter_mut().zip(items.iter().skip(2)) {
            // null 與無效的值都視為沒有指定。
            *number = with_value(self.resolver, value, |_, value| {
                Ok(value.number().ok().filter(|value| value.is_finite()))
            })?;
        }
        Ok(Target::Page(placed(page, geometry, &kind, numbers)))
    }

    /// 具名目的地，第一次使用時讀取。
    pub(crate) fn names(&mut self) -> Result<Rc<Names>> {
        if self.names.is_none() {
            let found = self.read_names()?;
            *self.names = Some(Rc::new(found));
        }
        let names = self.names.clone().unwrap_or_default();
        for warning in &names.warnings {
            if !self.warnings.contains(warning) {
                self.warnings.push(warning.clone());
            }
        }
        Ok(names)
    }

    fn read_names(&mut self) -> Result<Names> {
        const PART: InfoPart = InfoPart::Destinations;
        let outer = std::mem::take(&mut self.warnings);
        let mut names = Names::default();
        let root = self.resolver.root();
        let catalog = self.resolver.dereference(root)?;
        let catalog = catalog.value.dict()?;
        if let Some(value) = self.present(catalog, b"Dests") {
            let direct = self.resolver.direct_value(value);
            let direct = self.attempt(PART, direct)?.flatten();
            if let Value::Dict(dict) = direct.as_deref().unwrap_or(value) {
                let entries = dict.iter().take(MAX_ENTRIES);
                names.legacy = entries
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                if dict.len() > MAX_ENTRIES {
                    self.note(PART, InfoCause::Truncated);
                }
            }
        }
        for (key, value) in self.named(catalog, b"Dests", PART)? {
            // 重複的名稱以前面的為準。
            names.strings.entry(key).or_insert(value);
        }
        let keys = names.legacy.keys().chain(names.strings.keys());
        // 每一項另計雜湊表與目的地陣列的大小。
        let bytes = keys.map(|key| key.len() + 512).sum();
        let lease = Lease::reserve(&self.resolver.pool(), bytes);
        names.lease = self.attempt(PART, lease)?;
        if names.lease.is_none() {
            names = Names::default();
        }
        names.warnings = std::mem::replace(&mut self.warnings, outer);
        Ok(names)
    }

    /// `Names` 字典內以字串為鍵的樹。
    pub(crate) fn named(
        &mut self,
        catalog: &Dict,
        key: &[u8],
        part: InfoPart,
    ) -> Result<Vec<(Vec<u8>, Value)>> {
        let Some(value) = self.present(catalog, b"Names") else {
            return Ok(Vec::new());
        };
        let direct = self.resolver.direct_value(value);
        let Some(direct) = self.attempt(part, direct)? else {
            return Ok(Vec::new());
        };
        let Value::Dict(dict) = direct.as_deref().unwrap_or(value) else {
            return Ok(Vec::new());
        };
        let Some(tree) = self.present(dict, key) else {
            return Ok(Vec::new());
        };
        self.tree(tree.clone(), b"Names", part, |key| {
            key.bytes().map(<[u8]>::to_vec)
        })
    }

    /// 依序列出樹的所有項目。不使用 `Limits`，因此範圍寫錯的樹仍可讀取。
    fn tree<K>(
        &mut self,
        root: Value,
        entries: &[u8],
        part: InfoPart,
        parse: impl Fn(&Value) -> Result<K>,
    ) -> Result<Vec<(K, Value)>> {
        let mut output = Vec::new();
        let mut seen = HashSet::new();
        let mut waiting = vec![(root, 1_usize)];
        let mut nodes = 1_usize;
        while let Some((node, depth)) = waiting.pop() {
            let checked = self.check();
            if self.attempt(part, checked)?.is_none() {
                break;
            }
            if matches!(&node, Value::Ref(id) if !seen.insert(*id)) {
                self.note(part, InfoCause::Skipped { count: 1 });
                continue;
            }
            let direct = self.resolver.direct_value(&node);
            let Some(direct) = self.attempt(part, direct)? else {
                continue;
            };
            let Value::Dict(dict) = direct.as_deref().unwrap_or(&node) else {
                self.note(part, InfoCause::Skipped { count: 1 });
                continue;
            };
            for pair in self.items(dict, entries, part)?.chunks(2) {
                let direct = self.resolver.direct_value(&pair[0]);
                let direct = self.attempt(part, direct)?.flatten();
                let key = parse(direct.as_deref().unwrap_or(&pair[0]));
                let (Ok(key), Some(value)) = (key, pair.get(1)) else {
                    self.note(part, InfoCause::Skipped { count: 1 });
                    continue;
                };
                if output.len() >= MAX_ENTRIES {
                    self.note(part, InfoCause::Truncated);
                    return Ok(output);
                }
                output.push((key, value.clone()));
            }
            let kids = self.items(dict, b"Kids", part)?;
            nodes = nodes.saturating_add(kids.len());
            if !kids.is_empty() && (depth >= MAX_DEPTH || nodes > MAX_ENTRIES) {
                self.note(part, InfoCause::Truncated);
                continue;
            }
            waiting.extend(kids.into_iter().rev().map(|kid| (kid, depth + 1)));
        }
        Ok(output)
    }

    /// 陣列欄位的元素。
    fn items(&mut self, dict: &Dict, key: &[u8], part: InfoPart) -> Result<Vec<Value>> {
        let Some(value) = self.present(dict, key) else {
            return Ok(Vec::new());
        };
        let items = with_value(self.resolver, value, |_, value| match value {
            Value::Null => Ok(Vec::new()),
            value => value.array().map(<[Value]>::to_vec),
        });
        Ok(self.attempt(part, items)?.unwrap_or_default())
    }

    /// 頁面標籤的範圍，依第一頁排序。
    pub(crate) fn label_ranges(&mut self, catalog: &Dict) -> Result<Vec<Range>> {
        const PART: InfoPart = InfoPart::PageLabels;
        let Some(tree) = self.present(catalog, b"PageLabels") else {
            return Ok(Vec::new());
        };
        let entries = self.tree(tree.clone(), b"Nums", PART, Value::unsigned)?;
        let mut ranges = Vec::new();
        for (first, value) in entries {
            let direct = self.resolver.direct_value(&value);
            let Some(direct) = self.attempt(PART, direct)? else {
                continue;
            };
            let Value::Dict(dict) = direct.as_deref().unwrap_or(&value) else {
                self.note(PART, InfoCause::Skipped { count: 1 });
                continue;
            };
            let style = name(self.resolver, dict, b"S");
            let start = lookup(self.resolver, dict, b"St", Value::unsigned);
            let range = Range {
                first,
                style: self.attempt(PART, style)?.flatten().unwrap_or_default(),
                prefix: self.string(dict, b"P", PART, MAX_NAME)?.unwrap_or_default(),
                start: self.attempt(PART, start)?.flatten().unwrap_or(1).max(1),
            };
            ranges.push(range);
        }
        ranges.sort_by_key(|range| range.first);
        Ok(ranges)
    }

    fn page_labels(&mut self, catalog: &Dict) -> Result<Vec<String>> {
        const PART: InfoPart = InfoPart::PageLabels;
        let ranges = self.label_ranges(catalog)?;
        if ranges.is_empty() {
            return Ok(Vec::new());
        }
        let mut labels = Vec::new();
        for page in 0..self.pages.len() {
            let after = ranges.partition_point(|range| range.first <= page);
            let label = match after.checked_sub(1).and_then(|index| ranges.get(index)) {
                Some(range) => range.label(page),
                None => (page + 1).to_string(),
            };
            let length = label.chars().count();
            let Some(left) = self.text.checked_sub(length) else {
                self.note(PART, InfoCause::Truncated);
                return Ok(Vec::new());
            };
            self.text = left;
            labels.push(label);
        }
        Ok(labels)
    }

    fn attachments(&mut self, catalog: &Dict) -> Result<Vec<Attachment>> {
        const PART: InfoPart = InfoPart::Attachments;
        let mut output: Vec<Attachment> = Vec::new();
        let mut known: HashMap<ObjectRef, usize> = HashMap::new();
        let mut files = Vec::new();
        for (key, value) in self.named(catalog, b"EmbeddedFiles", PART)? {
            files.push((Some(key), value, None));
        }
        for page in 0..self.pages.len() {
            if self.is_spent() {
                self.note(PART, InfoCause::Truncated);
                break;
            }
            for item in self.annotations(page, PART)? {
                let file = with_value(self.resolver, &item, |resolver, value| {
                    let Value::Dict(dict) = value else {
                        return Ok(None);
                    };
                    let kind = name(resolver, dict, b"Subtype")?;
                    let is_file = kind.as_deref() == Some(b"FileAttachment");
                    Ok(field(dict, b"FS").filter(|_| is_file).cloned())
                });
                if let Some(file) = self.attempt(PART, file)?.flatten() {
                    files.push((None, file, Some(page + 1)));
                }
            }
        }
        for (key, value, page) in files {
            let checked = self.check();
            if self.attempt(PART, checked)?.is_none() {
                break;
            }
            let Some(mut found) = self.attachment(key.as_deref(), &value)? else {
                continue;
            };
            found.page = page;
            if let Some(&index) = known.get(&found.stream) {
                let earlier = &mut output[index];
                earlier.page = earlier.page.or(page);
                continue;
            }
            if output.len() >= MAX_ATTACHMENTS {
                self.note(PART, InfoCause::Truncated);
                break;
            }
            known.insert(found.stream, output.len());
            output.push(found);
        }
        Ok(output)
    }

    /// 檔案規格字典。指向外部檔案時沒有內容，因此不列出。
    fn attachment(&mut self, key: Option<&[u8]>, value: &Value) -> Result<Option<Attachment>> {
        const PART: InfoPart = InfoPart::Attachments;
        let direct = self.resolver.direct_value(value);
        let Some(direct) = self.attempt(PART, direct)? else {
            return Ok(None);
        };
        let Value::Dict(dict) = direct.as_deref().unwrap_or(value) else {
            return Ok(None);
        };
        let Some(files) = self.present(dict, b"EF") else {
            return Ok(None);
        };
        let stream = with_value(self.resolver, files, |_, value| {
            let files = value.dict()?;
            let keys = [b"UF".as_slice(), b"F", b"Unix", b"Mac", b"DOS"];
            let mut found = keys.into_iter().filter_map(|key| field(files, key));
            found.next().ok_or(Error::Malformed)?.reference()
        });
        let Some(stream) = self.attempt(PART, stream)? else {
            return Ok(None);
        };
        let mut file_name = None;
        for key in [b"UF".as_slice(), b"F", b"Unix", b"Mac", b"DOS"] {
            if file_name.is_none() {
                let found = self.string(dict, key, PART, MAX_NAME)?;
                file_name = found.filter(|name| !name.is_empty());
            }
        }
        let mut found = Attachment {
            name: match (file_name, key) {
                (Some(name), _) => name,
                (None, Some(key)) => string::text(key, MAX_NAME).0,
                (None, None) => String::new(),
            },
            description: self.string(dict, b"Desc", PART, MAX_TEXT)?,
            media_type: None,
            size: None,
            created: None,
            modified: None,
            page: None,
            stream,
        };
        let object = self.resolver.dereference(stream);
        // 內容無法讀取時仍列出名稱。
        let Some(object) = self.attempt(PART, object)? else {
            return Ok(Some(found));
        };
        let Value::Dict(dict) = &*object.value else {
            self.note(PART, InfoCause::Skipped { count: 1 });
            return Ok(Some(found));
        };
        let media = name(self.resolver, dict, b"Subtype");
        let media = self.attempt(PART, media)?.flatten();
        found.media_type = media.map(|name| string::text(&name, 256).0);
        if let Some(params) = self.present(dict, b"Params") {
            let direct = self.resolver.direct_value(params);
            let direct = self.attempt(PART, direct)?.flatten();
            if let Value::Dict(params) = direct.as_deref().unwrap_or(params) {
                let size = lookup(self.resolver, params, b"Size", Value::int);
                let size = self.attempt(PART, size)?.flatten();
                found.size = size.and_then(|size| u64::try_from(size).ok());
                found.created = self.date(params, b"CreationDate", PART)?;
                found.modified = self.date(params, b"ModDate", PART)?;
            }
        }
        Ok(Some(found))
    }

    /// 一頁的註解，未解開參照。
    fn annotations(&mut self, page: usize, part: InfoPart) -> Result<Vec<Value>> {
        let object = self.resolver.dereference(self.pages[page].object);
        let Some(object) = self.attempt(part, object)? else {
            return Ok(Vec::new());
        };
        let Value::Dict(dict) = &*object.value else {
            return Ok(Vec::new());
        };
        let mut items = self.items(dict, b"Annots", part)?;
        if items.len() > MAX_ANNOTATIONS {
            items.truncate(MAX_ANNOTATIONS);
            self.note(part, InfoCause::Truncated);
        }
        items.retain(|item| match item {
            Value::Ref(id) => self.resolver.presence(*id) == Presence::Listed,
            _ => true,
        });
        Ok(items)
    }

    fn link(&mut self, item: &Value, geometry: Geometry) -> Result<Option<PageLink>> {
        self.check()?;
        let direct = self.resolver.direct_value(item)?;
        let Value::Dict(dict) = direct.as_deref().unwrap_or(item) else {
            return Ok(None);
        };
        if name(self.resolver, dict, b"Subtype")?.as_deref() != Some(b"Link") {
            return Ok(None);
        }
        let flags = lookup(self.resolver, dict, b"F", Value::int)?.unwrap_or(0);
        if flags & (HIDDEN | NO_VIEW) != 0 {
            return Ok(None);
        }
        let Some(target) = self.target(dict)? else {
            return Ok(None);
        };
        let rect = lookup(self.resolver, dict, b"Rect", |value| {
            let mut rect = [0.; 4];
            let items = value.array()?;
            if items.len() != 4 {
                return Err(Error::Malformed);
            }
            for (number, item) in rect.iter_mut().zip(items) {
                *number = item.number()?;
            }
            Ok(rect)
        })?;
        let bounds = displayed(geometry, rect.ok_or(Error::Malformed)?)?;
        let mut links = Vec::new();
        push(&mut links, PageLink { bounds, target })?;
        Ok(links.pop())
    }
}

/// 頁面座標的矩形在顯示座標的範圍 `[左, 上, 右, 下]`。
fn displayed(geometry: Geometry, [x0, y0, x1, y1]: [f64; 4]) -> Result<[f64; 4]> {
    let a = geometry.display([x0, y0])?;
    let b = geometry.display([x1, y1])?;
    Ok([
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[0].max(b[0]),
        a[1].max(b[1]),
    ])
}

fn placed(page: usize, geometry: Geometry, kind: &[u8], numbers: [Option<f64>; 4]) -> Destination {
    let [first, second, third, fourth] = numbers;
    let (left, top, view) = match kind {
        b"Fit" => (None, None, View::Fit),
        b"FitB" => (None, None, View::FitB),
        b"FitH" => (None, first, View::FitH),
        b"FitBH" => (None, first, View::FitBH),
        b"FitV" => (first, None, View::FitV),
        b"FitBV" => (first, None, View::FitBV),
        b"FitR" => {
            let rect = match (first, second, third, fourth) {
                (Some(x0), Some(y0), Some(x1), Some(y1)) => {
                    displayed(geometry, [x0, y0, x1, y1]).ok()
                }
                _ => None,
            };
            return Destination {
                page: page + 1,
                x: rect.map(|rect| rect[0]),
                y: rect.map(|rect| rect[1]),
                view: rect.map_or(View::Fit, View::FitR),
            };
        }
        // 沒有寫明時只換頁。倍率 0 表示不變。
        _ => {
            let zoom = third.filter(|&zoom| zoom > 0.);
            (first, second, View::Xyz { zoom })
        }
    };
    let [edge, _, _, ceiling] = geometry.visible;
    let point = geometry.display([left.unwrap_or(edge), top.unwrap_or(ceiling)]);
    let place = |axis: usize, given: Option<f64>| {
        let point = point.as_ref().ok()?;
        given.map(|_| point[axis])
    };
    // 旋轉 90 或 270 度時，頁面的左右成為顯示的上下。
    let (x, y) = if matches!(geometry.rotation, Rotation::R90 | Rotation::R270) {
        (place(0, top), place(1, left))
    } else {
        (place(0, left), place(1, top))
    };
    Destination {
        page: page + 1,
        x,
        y,
        view,
    }
}

/// 同一種編號方式的頁面。
pub(crate) struct Range {
    /// 由 0 起算的第一頁。
    pub(crate) first: usize,
    pub(crate) style: Vec<u8>,
    pub(crate) prefix: String,
    pub(crate) start: usize,
}

impl Range {
    fn label(&self, page: usize) -> String {
        let number = self.start.saturating_add(page - self.first);
        let prefix = &self.prefix;
        match self.style.as_slice() {
            b"D" => format!("{prefix}{number}"),
            b"R" => format!("{prefix}{}", roman(number)),
            b"r" => format!("{prefix}{}", roman(number).to_lowercase()),
            b"A" => format!("{prefix}{}", letters(number)),
            b"a" => format!("{prefix}{}", letters(number).to_lowercase()),
            // 沒有編號方式時只有字首。
            _ => prefix.clone(),
        }
    }
}

/// 羅馬數字。沒有標準寫法的大數改用阿拉伯數字。
fn roman(mut number: usize) -> String {
    const DIGITS: [(usize, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if number > 3999 {
        return number.to_string();
    }
    let mut output = String::new();
    for (value, digit) in DIGITS {
        while number >= value {
            output.push_str(digit);
            number -= value;
        }
    }
    output
}

/// A 至 Z、AA 至 ZZ、AAA 至 ZZZ，每一輪多重複一次。過長時改用阿拉伯數字。
fn letters(number: usize) -> String {
    const MOST: usize = 26 * 27;
    let place = number.saturating_sub(1);
    match (b'A'..=b'Z').nth(place % 26) {
        Some(letter) if number <= MOST => char::from(letter).to_string().repeat(place / 26 + 1),
        _ => number.to_string(),
    }
}
