//! 從 Catalog 建立頁面索引，並依 PDF 陣列順序提供內容串流。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{Interpreter, Scene, Warning, WarningCause};
use crate::filters::Decoded;
use crate::font::installed::InstalledFonts;
use crate::font::name;
use crate::info::{Attachment, DocumentInfo, Names, PageLinks, Walker};
use crate::password::{Access, Password};
use crate::render::numeric::Trace;
use crate::syntax::number::Decimal;
use crate::syntax::object::{Dict, Value, field, push, required};
use crate::syntax::resolver::{Presence, Resolver, Totals};
use crate::syntax::xref::MAX_ENTRIES;
use crate::syntax::{self, FileStructure, ObjectRef, StructureError};
use crate::text::{Cell, TextScene};
use crate::{Buffer, BufferUsage, Error, Geometry, Limits, Result, Rotation, tolerate};

/// 讀取失敗時所在的階段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Header,
    Xref,
    PageTree,
    Contents,
}

/// 讀取失敗的原因與位置。
#[derive(Debug)]
pub struct ReadError {
    pub stage: Stage,
    pub code: Error,
    pub page_index: Option<usize>,
    pub object: Option<ObjectRef>,
    pub offset: Option<usize>,
    /// 未支援的功能名稱。只含功能、運算子或字型的名稱，不含文件正文。
    pub feature: Option<String>,
    header: Option<StructureError>,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(header) = self.header {
            return write!(f, "{header}");
        }
        let reason = match self.code {
            Error::Password => "PDF 需要密碼才能開啟",
            Error::IncorrectPassword => "密碼不正確，無法開啟 PDF",
            Error::Encryption => "尚不支援此加密方式",
            Error::Cancelled => "已取消",
            Error::Malformed => "PDF 結構或串流無效",
            Error::Unsupported => "PDF 使用未支援的功能",
            Error::Limit => "檔案過大或過於複雜，超過處理上限",
            Error::Render => "無法繪製頁面",
            Error::InvalidGeometry => "PDF 頁框或座標無效",
            Error::Allocation(_) => "JPEG 配置失敗",
            Error::PageIndex => "頁面索引無效",
        };
        write!(f, "{reason}")?;
        if let Some(feature) = &self.feature {
            write!(f, "：{feature}")?;
        }
        write!(f, "（{:?}/{:?}", self.stage, self.code)?;
        if let Some(index) = self.page_index {
            write!(f, "，第 {} 頁", index.saturating_add(1))?;
        }
        if let Some(id) = self.object {
            write!(f, "，物件 {} {}", id.number, id.generation)?;
        }
        if let Some(offset) = self.offset {
            write!(f, "，位移 {offset}")?;
        }
        write!(f, "）")
    }
}

impl std::error::Error for ReadError {}

#[derive(Debug, Clone)]
enum Resources {
    Direct(Rc<Value>),
    Indirect(Rc<Value>),
}

impl Resources {
    fn dict(&self) -> Result<&Dict> {
        match self {
            Self::Direct(owner) => required(owner.dict()?, b"Resources")?.dict(),
            Self::Indirect(value) => value.dict(),
        }
    }
}

/// 交叉引用的錯誤，不屬於特定頁面。
fn read_error(code: Error, offset: usize) -> ReadError {
    ReadError {
        stage: Stage::Xref,
        code,
        page_index: None,
        object: None,
        offset: Some(offset),
        feature: None,
        header: None,
    }
}

/// 物件無法讀取，不屬於特定頁面。
pub(crate) fn object_error(resolver: &mut Resolver<'_>, id: ObjectRef, code: Error) -> ReadError {
    let feature = resolver.take_feature();
    ReadError {
        stage: Stage::Contents,
        object: Some(id),
        offset: resolver.offset(id),
        feature: match code {
            Error::Unsupported => feature,
            Error::Limit => resolver.take_exceeded(),
            _ => None,
        },
        ..read_error(code, 0)
    }
}

/// 頁面實際採用的值來自哪個節點。頁面本身或上層都有可能，沒有有效的值時為 `None`。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Origins {
    pub(crate) media: Option<ObjectRef>,
    pub(crate) crop: Option<ObjectRef>,
    pub(crate) resources: Option<ObjectRef>,
}

/// 一頁的頁框、資源與內容串流。
#[derive(Debug)]
pub struct PageSpec {
    pub object: ObjectRef,
    pub media_box: [f64; 4],
    pub crop_box: [f64; 4],
    pub geometry: Geometry,
    resources: Option<Resources>,
    contents: Vec<ObjectRef>,
    contents_visited: bool,
    /// 可見框四邊的十進位來源，順序同 `geometry.visible`。
    visible: Option<[Decimal; 4]>,
    /// 頁面本身的瑕疵。
    warnings: Vec<Warning>,
    /// 頁面物件或內容參照無法讀取，沒有可用的內容。
    pub(crate) failure: Option<Error>,
    pub(crate) origins: Origins,
}

impl PageSpec {
    /// 資源字典的項目數。
    pub fn resource_count(&self) -> usize {
        self.resources
            .as_ref()
            .and_then(|resources| resources.dict().ok())
            .map_or(0, Dict::len)
    }

    /// 內容串流的物件編號，依繪製順序排列。
    pub fn contents(&self) -> &[ObjectRef] {
        &self.contents
    }
}

/// 存放在檔案內、尚未解碼的圖片。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct StoredImage {
    /// 原始資料的雜湊值，相同的資料有相同的值。
    pub digest: u64,
    /// 壓縮方式、位元數與遮罩都相同的圖片有相同的值。
    pub kind: u64,
    /// 檔案內的位元組數。
    pub bytes: usize,
}

/// 已開啟的 PDF。共用上限、快取與取消旗標。
#[derive(Debug)]
pub struct PdfDocument<'a> {
    structure: FileStructure,
    resolver: Resolver<'a>,
    pages: Vec<PageSpec>,
    shared_contents: SharedContents<'a>,
    cached_content_bytes: usize,
    limits: Limits,
    warnings: Vec<Warning>,
    /// 頁面清單指到索引沒有列出的物件數。
    unlisted: usize,
    /// 具名目的地，首次使用時讀取。
    names: Option<Rc<Names>>,
    /// 各頁讀取文字時計入整份文件的用量。
    spent: HashMap<usize, Totals>,
}

type SharedContents<'a> = HashMap<ObjectRef, SharedContent<'a>>;

#[derive(Debug, Default)]
struct SharedContent<'a> {
    remaining: usize,
    decoded: Option<(ObjectRef, Decoded<'a>)>,
    /// 解碼的資料不完整。
    partial: bool,
}

/// 依索引讀取失敗的原因，以及由物件重建後能否改善。
struct Failed<'a> {
    error: Box<ReadError>,
    structure: Option<FileStructure>,
    /// 部分頁面仍可讀取，重建不成功時使用。
    usable: Option<Box<PdfDocument<'a>>>,
}

impl<'a> PdfDocument<'a> {
    /// 讀取有效的物件索引與頁樹，保留頁面順序、繼承資料及內容串流參照。
    ///
    /// 交叉引用損壞時，由檔案內的物件重建一次，並列於 [`Self::warnings`]。加密的檔案不重建。
    ///
    /// 不需密碼的 RC4 與 AES 檔案自動解密，權限見 [`Self::allows_copying`]。
    /// 需要密碼的檔案請用 [`Self::open_with_password`]。
    ///
    /// # Errors
    ///
    /// 格式無效、需要密碼、加密方式未支援、超限、已取消或遇到必要且未支援的格式。
    pub fn open(
        input: &'a [u8],
        limits: Limits,
        cancel: &'a AtomicBool,
    ) -> std::result::Result<Self, ReadError> {
        Self::open_with_password(input, limits, cancel, None)
    }

    /// 與 [`Self::open`] 相同，並以 `password` 開啟加密的檔案。
    ///
    /// 密碼先當擁有者密碼，再當使用者密碼，都不符時再試空密碼。採用的是哪一種見
    /// [`Self::access`]。沒有加密的檔案不使用密碼。
    ///
    /// # Errors
    ///
    /// 與 [`Self::open`] 相同。密碼不符，而且空密碼也不能開啟時為
    /// [`Error::IncorrectPassword`]。
    pub fn open_with_password(
        input: &'a [u8],
        limits: Limits,
        cancel: &'a AtomicBool,
        password: Option<&Password>,
    ) -> std::result::Result<Self, ReadError> {
        // 標頭之前有多餘位元組時，位移可能由標頭或檔案開頭起算。
        let lead = syntax::header(input).map_or(0, |(lead, _)| lead);
        let first = Self::attempt(input, lead, limits, cancel, password);
        let mut failed = match first {
            Ok(document) => return Ok(document),
            Err(failed) => failed,
        };
        if lead > 0 && failed.usable.is_none() && failed.error.code == Error::Malformed {
            match Self::attempt(input, 0, limits, cancel, password) {
                Ok(document) => return Ok(document),
                Err(other) if other.usable.is_some() => failed = other,
                Err(_) => {}
            }
        }
        let Some(structure) = failed.structure else {
            return Err(*failed.error);
        };
        let rebuilt = Resolver::rebuild(&input[lead..], limits, cancel)
            .map_err(|code| read_error(code, structure.startxref))
            .and_then(|mut resolver| {
                resolver.base = lead;
                Self::index(structure, resolver, limits)
            });
        let error = match (rebuilt, failed.usable) {
            (Ok(rebuilt), Some(usable)) if rebuilt.lost() >= usable.lost() => return Ok(*usable),
            (Ok(rebuilt), _) => return Ok(rebuilt),
            (Err(error), Some(usable)) if error.code != Error::Cancelled => return Ok(*usable),
            (Err(error), _) => error,
        };
        // 重建後仍無效時，回報原本的錯誤。
        Err(match error.code {
            Error::Malformed => *failed.error,
            // 加密的檔案不重建。此時不知道是否需要密碼。
            Error::Password => ReadError {
                feature: Some("檔案已加密，無法重建".into()),
                ..read_error(Error::Malformed, structure.startxref)
            },
            _ => error,
        })
    }

    /// 依檔案的索引讀取。`base` 之前的位元組不計入位移。
    fn attempt(
        input: &'a [u8],
        base: usize,
        limits: Limits,
        cancel: &'a AtomicBool,
        password: Option<&Password>,
    ) -> std::result::Result<Self, Failed<'a>> {
        let failed = |error, structure| Failed {
            error: Box::new(error),
            structure,
            usable: None,
        };
        let structure = syntax::inspect(input, limits, cancel).map_err(|header| {
            let error = ReadError {
                stage: Stage::Header,
                offset: None,
                header: Some(header),
                ..read_error(
                    match header {
                        StructureError::Cancelled => Error::Cancelled,
                        StructureError::InputLimit { .. } => Error::Limit,
                        _ => Error::Malformed,
                    },
                    0,
                )
            };
            failed(error, syntax::rebuildable(input, header))
        })?;
        let start = structure.startxref;
        let mut resolver =
            Resolver::new(&input[base..], start, limits, cancel, password).map_err(|code| {
                let again = (code == Error::Malformed).then_some(structure);
                failed(read_error(code, start), again)
            })?;
        resolver.base = base;
        let mut tree = PageTree::new(resolver, limits);
        match tree.read() {
            Err(error) => {
                let again = error.code == Error::Malformed
                    && (tree.resolver.is_misplaced() || tree.unlisted > 0);
                Err(failed(error, again.then_some(structure)))
            }
            Ok(shared) => {
                let misplaced = tree.resolver.is_misplaced();
                let document = tree.finish(structure, shared);
                let lost = document
                    .pages
                    .iter()
                    .find_map(|page| page.failure.map(|code| (Some(page.object), code)))
                    .filter(|_| misplaced)
                    .or((document.unlisted > 0).then_some((None, Error::Malformed)));
                // 索引的位移錯誤或有缺漏，重建後可能取回更多頁面。
                let Some((object, code)) = lost else {
                    return Ok(document);
                };
                let error = ReadError {
                    stage: Stage::PageTree,
                    object,
                    ..read_error(code, start)
                };
                Err(Failed {
                    usable: Some(Box::new(document)),
                    ..failed(error, Some(structure))
                })
            }
        }
    }

    fn index(
        structure: FileStructure,
        resolver: Resolver<'a>,
        limits: Limits,
    ) -> std::result::Result<Self, ReadError> {
        let mut tree = PageTree::new(resolver, limits);
        let shared = tree.read()?;
        Ok(tree.finish(structure, shared))
    }

    /// 無法讀取或找不到的頁數。
    fn lost(&self) -> usize {
        let broken = self.pages.iter().filter(|page| page.failure.is_some());
        broken.count() + self.unlisted
    }

    /// 與特定頁面無關的警告。
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// 可以輸出可編輯或可擷取的內容。
    ///
    /// 只有以空密碼開啟，而且權限設定禁止複製時為 `false`。以輸入的密碼開啟時一律為
    /// `true`，不代表檔案沒有限制，請顯示 [`Self::warnings`]。
    #[must_use]
    pub fn allows_copying(&self) -> bool {
        self.resolver.allows_copying()
    }

    /// 以擁有者密碼、使用者密碼或空密碼開啟。
    #[must_use]
    pub fn access(&self) -> Access {
        self.resolver.access()
    }

    /// 檔案版本與 `startxref` 位移。
    pub fn structure(&self) -> FileStructure {
        self.structure
    }

    /// 依順序列出所有頁面。
    pub fn pages(&self) -> &[PageSpec] {
        &self.pages
    }

    /// 未嵌入的字型改用名稱相符的已安裝字型繪製。預設不使用。
    ///
    /// 字型檔計入文件的緩衝區上限，替代的字型列於 [`Scene::substitutions`]。
    pub fn use_installed_fonts(&mut self, fonts: Arc<InstalledFonts>) {
        self.resolver.use_installed_fonts(fonts);
    }

    /// 建立計入本文件上限的輸出緩衝區。
    #[must_use]
    pub fn buffer(&self) -> Buffer {
        Buffer::new(&self.resolver.pool())
    }

    /// 開啟文件時指定的取消旗標。
    #[must_use]
    pub fn cancel_flag(&self) -> &'a AtomicBool {
        self.resolver.cancel_flag()
    }

    pub(crate) fn resolver(&self) -> &Resolver<'a> {
        &self.resolver
    }

    /// 釋放頁面資料，只保留物件的讀取。
    pub(crate) fn into_resolver(self) -> Resolver<'a> {
        self.resolver
    }

    /// 拆成物件的讀取與頁面清單。
    pub(crate) fn into_parts(self) -> (Resolver<'a>, Vec<PageSpec>) {
        (self.resolver, self.pages)
    }

    pub(crate) fn resolver_mut(&mut self) -> &mut Resolver<'a> {
        &mut self.resolver
    }

    /// 頁面清單指到索引沒有列出的物件數。
    pub(crate) fn unlisted(&self) -> usize {
        self.unlisted
    }

    pub(crate) fn pool(&self) -> Rc<BufferPool> {
        self.resolver.pool()
    }

    /// 解譯頁面內容並保留繪製順序與來源證據。
    ///
    /// # Errors
    ///
    /// 取消、資源超限、頁面索引錯誤，或整頁都無法讀取。只有部分內容損壞時，
    /// 保留已取得的內容並列於 [`Scene::warnings`]。
    pub fn read_scene(&mut self, index: usize) -> std::result::Result<Scene, ReadError> {
        let read = self.read_scene_inner(index, None);
        read.map_err(|error| self.explained(error))
    }

    /// 只解譯頁面的文字，不建立輪廓，也不解碼圖片。差別見 [`TextScene`]。
    ///
    /// 不檢查 [`Self::allows_copying`]，由呼叫端決定。重讀同一頁不會再次計入整份文件的解碼總量。
    ///
    /// # Errors
    ///
    /// 與 [`Self::read_scene`] 相同。
    pub fn read_text_scene(&mut self, index: usize) -> std::result::Result<TextScene, ReadError> {
        let mut cells = ManagedVec::new(&self.resolver.pool());
        let spent = self.spent.get(&index).copied().unwrap_or_default();
        let aside = self.resolver.set_aside(spent);
        let read = self.read_page(index, None, Some(&mut cells));
        let read = read.map_err(|error| self.explained(error));
        let spent = self.resolver.spent_since(&aside, spent);
        self.resolver.restore(aside, spent);
        if index < self.pages.len() {
            self.spent.insert(index, spent);
        }
        Ok(TextScene {
            scene: read?,
            cells,
        })
    }

    /// 讀取標題、書籤、頁面標籤與附件清單等資訊。
    ///
    /// 損壞或超過上限的部分略過，並列於 [`DocumentInfo::warnings`]。不受
    /// [`Self::allows_copying`] 限制。
    ///
    /// # Errors
    ///
    /// 已取消。
    pub fn info(&mut self) -> std::result::Result<DocumentInfo, ReadError> {
        let (pages, names, version) = (&self.pages, &mut self.names, self.structure.version);
        let read = self
            .resolver
            .detached(|resolver| Walker::new(resolver, pages, names).document(version));
        read.map_err(|code| read_error(code, self.structure.startxref))
    }

    /// 讀取一頁的所有連結，包含文件內的目的地。損壞的部分略過並警告。
    ///
    /// # Errors
    ///
    /// 沒有這一頁，或已取消。
    pub fn links(&mut self, index: usize) -> std::result::Result<PageLinks, ReadError> {
        let (pages, names) = (&self.pages, &mut self.names);
        let read = if index < pages.len() {
            self.resolver
                .detached(|resolver| Walker::new(resolver, pages, names).links(index))
        } else {
            Err(Error::PageIndex)
        };
        read.map_err(|code| ReadError {
            page_index: Some(index),
            ..read_error(code, self.structure.startxref)
        })
    }

    /// 讀取附件的內容，已解密並解壓縮，最多 `limit` 個位元組。
    ///
    /// `attachment` 須來自同一份文件的 [`Self::info`]。不檢查 [`Self::allows_copying`]，由呼叫端
    /// 決定。
    ///
    /// # Errors
    ///
    /// 內容損壞或不完整、使用未支援的功能、超過上限或已取消。
    pub fn read_attachment(
        &mut self,
        attachment: &Attachment,
        limit: usize,
    ) -> std::result::Result<Vec<u8>, ReadError> {
        let id = attachment.stream;
        self.resolver.detached(|resolver| {
            let read = resolver.attachment(id, limit).and_then(|data| {
                let mut bytes = Vec::new();
                let reserved = bytes.try_reserve_exact(data.len());
                reserved.map_err(|_| Error::Limit)?;
                bytes.extend_from_slice(&data);
                Ok(bytes)
            });
            read.map_err(|code| {
                let mut error = object_error(resolver, id, code);
                if code == Error::Limit {
                    resolver.take_exceeded();
                    error.feature = Some(format!("附件超過 {limit} 個位元組"));
                }
                error
            })
        })
    }

    /// 超過上限時附上項目名稱。
    fn explained(&mut self, mut error: ReadError) -> ReadError {
        if error.code == Error::Limit {
            error.feature = self.resolver.take_exceeded();
        }
        error
    }

    /// 無法讀取的頁面以空白頁代替，保留頁面尺寸並附上警告。
    ///
    /// # Errors
    ///
    /// 頁碼無效。
    pub fn blank_scene(&self, index: usize) -> std::result::Result<Scene, ReadError> {
        let page = self.pages.get(index).ok_or_else(|| ReadError {
            stage: Stage::Contents,
            offset: None,
            page_index: Some(index),
            ..read_error(Error::PageIndex, 0)
        })?;
        let mut warnings = page.warnings.clone();
        warnings.push(Warning::of(WarningCause::PartialPage));
        Ok(Scene::blank(page.geometry, warnings))
    }

    pub(crate) fn read_scene_inner(
        &mut self,
        index: usize,
        source: Option<&mut Option<Trace>>,
    ) -> std::result::Result<Scene, ReadError> {
        self.read_page(index, source, None)
    }

    /// 解譯一頁。有 `cells` 時只取文字，並記錄每個字的字身。
    fn read_page(
        &mut self,
        index: usize,
        source: Option<&mut Option<Trace>>,
        cells: Option<&mut ManagedVec<Cell>>,
    ) -> std::result::Result<Scene, ReadError> {
        let error = |code, object, offset| ReadError {
            stage: Stage::Contents,
            code,
            page_index: Some(index),
            object,
            offset,
            feature: None,
            header: None,
        };
        let mut data = ManagedVec::new(&self.resolver.pool());
        let mut spans = ManagedVec::new(&self.resolver.pool());
        let mut first = None;
        let (mut read, mut lost) = (0_usize, 0_usize);
        self.resolver.next_page();
        self.resolver.take_partial();
        let partial = self.visit_contents(index, |result| {
            let (object, bytes) = match result {
                Ok((object, _, bytes)) => (object, bytes),
                Err(failure) if failure.code.is_recoverable() => {
                    lost += 1;
                    first.get_or_insert(failure);
                    return Ok(());
                }
                Err(failure) => return Err(failure),
            };
            read += 1;
            let mut append = || {
                if !bytes.is_empty() {
                    spans.push((data.len(), object))?;
                    let needed = data.len().checked_add(bytes.len()).ok_or(Error::Limit)?;
                    data.grow_to(needed, data.capacity().saturating_mul(2))?;
                    data.extend_from_slice(bytes)?;
                }
                Ok(())
            };
            append().map_err(|code| error(code, Some(object), None))
        })?;
        if let Some(failure) = first.filter(|_| read == 0) {
            return Err(failure);
        }
        let page = &self.pages[index];
        let mut warnings = page.warnings.clone();
        warnings.extend(partial.then(|| Warning::of(WarningCause::PartialContent)));
        warnings.extend((lost > 0).then(|| Warning::of(WarningCause::PartialPage)));
        let empty = Dict::new();
        let resources = page
            .resources
            .as_ref()
            .map(Resources::dict)
            .transpose()
            .map_err(|code| error(code, Some(page.object), None))?
            .unwrap_or(&empty);
        let page_number =
            u32::try_from(index).map_err(|_| error(Error::Limit, Some(page.object), None))?;
        let mut interpreter = Interpreter::new(&mut self.resolver, self.limits, page_number);
        if cells.is_some() {
            interpreter.cells = Some(ManagedVec::new(data.pool()));
        }
        if source.is_some() {
            interpreter.trace = Trace::new(data.pool(), page.visible);
        }
        let mut scene = interpreter
            .read(page.object, &data, &spans, resources, page.geometry)
            .map_err(|code| {
                let (object, offset) = interpreter
                    .current
                    .map_or((page.object, None), |(object, offset)| {
                        (object, Some(offset))
                    });
                let feature = interpreter.take_feature();
                ReadError {
                    feature: feature.filter(|_| code == Error::Unsupported),
                    ..error(code, Some(object), offset)
                }
            })?;
        if let Some(slot) = cells {
            if let Some(found) = interpreter.cells.take() {
                *slot = found;
            }
        }
        if let Some(slot) = source {
            *slot = interpreter
                .trace
                .finish(scene.events.len(), scene.clips.len());
        }
        if !warnings.is_empty() {
            warnings.append(&mut scene.warnings);
            scene.warnings = warnings;
        }
        Ok(scene)
    }

    /// 頁面資源直接列出的壓縮圖片，不解碼，也不含表單內的圖片。無法讀取的項目略過。
    ///
    /// 用來估計輸出的大小。列出的圖片不一定會畫在頁面上。
    pub fn page_images(&mut self, index: usize) -> Vec<StoredImage> {
        let resources = self
            .pages
            .get(index)
            .and_then(|page| page.resources.as_ref());
        let Some(Ok(resources)) = resources.map(Resources::dict) else {
            return Vec::new();
        };
        let Some(objects) = field(resources, b"XObject") else {
            return Vec::new();
        };
        let direct = self.resolver.direct_value(objects).unwrap_or_default();
        let Ok(objects) = direct.as_deref().unwrap_or(objects).dict() else {
            return Vec::new();
        };
        let resolver = &mut self.resolver;
        let images = objects.values().filter_map(|value| match value {
            Value::Ref(id) => crate::image::stored(resolver, *id).ok().flatten(),
            _ => None,
        });
        images.collect()
    }

    /// 本文件受管緩衝區的目前用量、峰值與上限，包含物件與共用內容串流快取。
    pub fn buffer_usage(&self) -> BufferUsage {
        self.resolver.buffer_usage()
    }

    /// 依序交付同一頁的解碼內容片段。呼叫者可用同一個讀取狀態消費所有片段。
    ///
    /// # Errors
    ///
    /// 頁碼無效，或內容參照、長度、濾鏡、預算或取消檢查失敗。
    pub fn visit_page_contents(
        &mut self,
        index: usize,
        mut visit: impl FnMut(&[u8]),
    ) -> std::result::Result<(), ReadError> {
        self.try_visit_page_contents(index, |_, _, bytes| {
            visit(bytes);
            Ok(())
        })
    }

    /// 依內容順序提供實際串流物件、檔案內物件標頭位移與解碼片段。
    ///
    /// # Errors
    ///
    /// 取消、解析或回呼失敗時停止走訪，並附上頁面與可用的物件位置。
    pub fn try_visit_page_contents(
        &mut self,
        index: usize,
        mut visit: impl FnMut(ObjectRef, Option<usize>, &[u8]) -> Result<()>,
    ) -> std::result::Result<(), ReadError> {
        self.visit_contents(index, |result| {
            let (object, offset, bytes) = result?;
            visit(object, offset, bytes).map_err(|code| ReadError {
                stage: Stage::Contents,
                page_index: Some(index),
                object: Some(object),
                offset,
                ..read_error(code, 0)
            })
        })
        .map(drop)
    }

    /// 依序交付各內容串流或其錯誤。`visit` 回傳錯誤時停止，回傳值為是否有解碼不完整的串流。
    fn visit_contents(
        &mut self,
        index: usize,
        mut visit: impl FnMut(
            std::result::Result<(ObjectRef, Option<usize>, &[u8]), ReadError>,
        ) -> std::result::Result<(), ReadError>,
    ) -> std::result::Result<bool, ReadError> {
        let error = |code, object, offset| ReadError {
            stage: Stage::Contents,
            code,
            page_index: Some(index),
            object,
            offset,
            feature: None,
            header: None,
        };
        let page = self
            .pages
            .get_mut(index)
            .ok_or_else(|| error(Error::PageIndex, None, None))?;
        self.resolver
            .check_cancel()
            .map_err(|code| error(code, Some(page.object), None))?;
        if let Some(code) = page.failure {
            visit(Err(ReadError {
                stage: Stage::PageTree,
                ..error(code, Some(page.object), None)
            }))?;
            return Ok(false);
        }
        let mut partial = false;
        for &id in &page.contents {
            let failure = |code, object, offset| error(code, Some(object), offset);
            let shared = self.shared_contents.get_mut(&id);
            if let Some((object, bytes)) =
                shared.as_ref().and_then(|stream| stream.decoded.as_ref())
            {
                partial |= shared.as_ref().is_some_and(|stream| stream.partial);
                visit(Ok((*object, self.resolver.offset(*object), bytes)))?;
                continue;
            }
            let object = match self.resolver.dereference(id) {
                Ok(object) => object,
                Err(code) => {
                    visit(Err(failure(code, id, self.resolver.offset(id))))?;
                    continue;
                }
            };
            let offset = self.resolver.offset(object.id);
            let bytes = match self.resolver.decode(&object) {
                Ok(bytes) => bytes,
                Err(code) => {
                    visit(Err(failure(code, object.id, offset)))?;
                    continue;
                }
            };
            let damaged = self.resolver.take_partial();
            partial |= damaged;
            let charged = bytes.charged();
            let cache_limit = self.resolver.buffer_usage().limit / 4;
            if let Some(stream) =
                shared.filter(|_| charged <= cache_limit.saturating_sub(self.cached_content_bytes))
            {
                self.cached_content_bytes += charged;
                stream.partial = damaged;
                let entry = stream.decoded.insert((object.id, bytes));
                visit(Ok((object.id, offset, &entry.1)))?;
            } else {
                visit(Ok((object.id, offset, &bytes)))?;
            }
        }
        if !page.contents_visited {
            for id in &page.contents {
                if let Some(stream) = self.shared_contents.get_mut(id) {
                    stream.remaining -= 1;
                    if stream.remaining == 0 {
                        if let Some((_, bytes)) = stream.decoded.take() {
                            self.cached_content_bytes -= bytes.charged();
                        }
                        self.shared_contents.remove(id);
                    }
                }
            }
            page.contents_visited = true;
        }
        Ok(partial)
    }
}

/// 已排序的頁框及其十進位來源。
#[derive(Debug, Clone, Copy)]
struct PageBox {
    value: [f64; 4],
    exact: Option<[Decimal; 4]>,
}

/// 依原始十進位值選取，不受 binary64 相等影響。
fn pick(a: Decimal, b: Decimal, wanted: Ordering) -> Option<Decimal> {
    a.compare(b)
        .map(|order| if order == wanted { a } else { b })
}

#[derive(Debug, Default, Clone)]
struct Inherited {
    media: Option<PageBox>,
    crop: Option<PageBox>,
    rotate: Option<Rotation>,
    /// 角度不是 90 的倍數，視為不旋轉。
    odd_rotation: bool,
    resources: Option<Resources>,
    origins: Origins,
}

struct PageTree<'a> {
    resolver: Resolver<'a>,
    pages: Vec<PageSpec>,
    visited: HashSet<ObjectRef>,
    content_refs_left: usize,
    limits: Limits,
    unlisted: usize,
}

impl<'a> PageTree<'a> {
    fn new(resolver: Resolver<'a>, limits: Limits) -> Self {
        Self {
            resolver,
            pages: Vec::new(),
            content_refs_left: MAX_ENTRIES,
            visited: HashSet::new(),
            limits,
            unlisted: 0,
        }
    }

    fn finish(
        self,
        structure: FileStructure,
        shared_contents: SharedContents<'a>,
    ) -> PdfDocument<'a> {
        let rebuilt = self.resolver.is_rebuilt().then(Warning::rebuilt);
        let mismatched = !self.resolver.has_confirmed_permissions();
        let mismatched = mismatched.then(|| Warning::of(WarningCause::PermissionsMismatch));
        let prohibited = !self.resolver.allows_copying();
        let prohibited = prohibited.then(Warning::copying_prohibited);
        let restricted = self.resolver.is_restricted();
        let restricted = restricted.then(|| Warning::of(WarningCause::UsageRestricted));
        PdfDocument {
            structure,
            resolver: self.resolver,
            pages: self.pages,
            shared_contents,
            cached_content_bytes: 0,
            limits: self.limits,
            warnings: [rebuilt, mismatched, prohibited, restricted]
                .into_iter()
                .flatten()
                .collect(),
            unlisted: self.unlisted,
            names: None,
            spent: HashMap::new(),
        }
    }

    /// 列出所有頁面，並找出多頁共用的內容串流。
    fn read(&mut self) -> std::result::Result<SharedContents<'a>, ReadError> {
        let root = self.resolver.root();
        let pages = self.catalog(root).map_err(|code| self.error(root, code))?;
        self.walk(pages, &Inherited::default(), 0)?;
        if self.pages.is_empty() {
            return Err(self.error(pages, Error::Malformed));
        }
        // 所有頁面都無法讀取時才算整份失敗。
        if self.pages.iter().all(|page| page.failure.is_some()) {
            let page = &self.pages[0];
            let mut error = self.error(page.object, page.failure.unwrap_or(Error::Malformed));
            error.page_index = Some(0);
            return Err(error);
        }
        let mut shared = SharedContents::new();
        for &id in self.pages.iter().flat_map(|page| &page.contents) {
            if shared.try_reserve(1).is_err() {
                return Err(self.error(id, Error::Limit));
            }
            shared.entry(id).or_default().remaining += 1;
        }
        shared.retain(|_, stream| stream.remaining > 1);
        Ok(shared)
    }

    fn error(&mut self, id: ObjectRef, code: Error) -> ReadError {
        let feature = self.resolver.take_feature();
        ReadError {
            stage: Stage::PageTree,
            code,
            page_index: None,
            object: Some(id),
            offset: self.resolver.offset(id),
            feature: match code {
                Error::Unsupported => feature,
                Error::Limit => self.resolver.take_exceeded(),
                _ => None,
            },
            header: None,
        }
    }

    fn catalog(&mut self, id: ObjectRef) -> Result<ObjectRef> {
        let catalog = self.resolver.dereference(id)?;
        let dict = catalog.value.dict()?;
        if catalog.has_stream() {
            return Err(Error::Malformed);
        }
        required(dict, b"Pages")?.reference()
    }

    fn walk(
        &mut self,
        id: ObjectRef,
        inherited: &Inherited,
        depth: usize,
    ) -> std::result::Result<(), ReadError> {
        let (owner, fields) = self
            .node(id, inherited, depth)
            .map_err(|code| self.error(id, code))?;
        let dict = owner.dict().map_err(|code| self.error(id, code))?;
        let kind = tolerate(name(&mut self.resolver, dict, b"Type"))
            .map_err(|code| self.error(id, code))?
            .flatten();
        // 類型缺少或錯誤時，由是否有 `Kids` 判斷。
        let is_branch = match kind.as_deref() {
            Some(b"Pages") => true,
            Some(b"Page") => false,
            _ => field(dict, b"Kids").is_some(),
        };
        if is_branch {
            return self.branch(id, dict, &fields, depth);
        }
        self.leaf(id, dict, fields).map_err(|code| {
            let mut error = self.error(id, code);
            error.page_index = Some(self.pages.len());
            error
        })
    }

    fn node(
        &mut self,
        id: ObjectRef,
        inherited: &Inherited,
        depth: usize,
    ) -> Result<(Rc<Value>, Inherited)> {
        self.resolver.check_cancel()?;
        if self.visited.contains(&id) {
            return Err(Error::Malformed);
        }
        if depth >= self.limits.ref_depth.min(64) {
            return Err(Error::Limit);
        }
        self.visited.try_reserve(1).map_err(|_| Error::Limit)?;
        self.visited.insert(id);
        let node = self.resolver.resolve(id)?;
        let dict = node.value.dict()?;
        if node.has_stream() {
            return Err(Error::Malformed);
        }
        let fields = self.inherit(id, &node.value, dict, inherited)?;
        Ok((node.value, fields))
    }

    fn branch(
        &mut self,
        id: ObjectRef,
        dict: &Dict,
        fields: &Inherited,
        depth: usize,
    ) -> std::result::Result<(), ReadError> {
        // `Count` 可能有誤，以實際走訪的頁面為準。
        let kids = required(dict, b"Kids")
            .and_then(|kids| self.resolver.direct_value(kids))
            .map_err(|code| self.error(id, code))?;
        let kids = kids
            .as_deref()
            .or_else(|| dict.get(b"Kids".as_slice()))
            .ok_or_else(|| self.error(id, Error::Malformed))?;
        for child in kids.array().map_err(|code| self.error(id, code))? {
            if self.is_absent(child) {
                continue;
            }
            let (child, walked) = match child.reference() {
                Ok(child) => (child, self.walk(child, fields, depth + 1)),
                Err(code) => (id, Err(self.error(id, code))),
            };
            match walked {
                // 以空白頁保留位置，其他頁的頁碼才不會改變。
                Err(error) if error.code.is_recoverable() => {
                    self.lose(child, error.code, fields)
                        .map_err(|code| self.error(child, code))?;
                }
                walked => walked?,
            }
        }
        Ok(())
    }

    /// 加入一個無法讀取的頁面。
    fn lose(&mut self, id: ObjectRef, code: Error, fields: &Inherited) -> Result<()> {
        self.page(id, fields.clone(), 1., Err(code))
    }

    /// 清單中的 null 與不存在的物件不是頁面。存在但損壞的不在此列。
    fn is_absent(&mut self, child: &Value) -> bool {
        let id = match child {
            Value::Null => return true,
            Value::Ref(id) => *id,
            _ => return false,
        };
        match self.resolver.presence(id) {
            Presence::Listed => {
                let object = self.resolver.resolve(id);
                object.is_ok_and(|object| matches!(*object.value, Value::Null))
            }
            Presence::Freed => true,
            Presence::Unlisted => {
                self.unlisted += 1;
                true
            }
        }
    }

    fn leaf(&mut self, id: ObjectRef, dict: &Dict, fields: Inherited) -> Result<()> {
        let unit = tolerate(self.field_with(dict, b"UserUnit", Value::number))?;
        let contents = self.contents(dict);
        let unit = unit.flatten().filter(|unit| unit.is_finite() && *unit > 0.);
        self.page(id, fields, unit.unwrap_or(1.), contents)
    }

    /// 加入一頁。頁框無效時改用預設尺寸，`contents` 無法讀取時只保留頁面的位置。
    fn page(
        &mut self,
        id: ObjectRef,
        fields: Inherited,
        unit: f64,
        contents: Result<(Vec<ObjectRef>, bool)>,
    ) -> Result<()> {
        if self.pages.len() >= self.limits.pages.min(4096) {
            return Err(self.resolver.exceed("頁數超過 4,096 頁"));
        }
        let (contents, complete, failure) = match contents {
            Ok((contents, complete)) => (contents, complete, None),
            Err(code) if code.is_recoverable() => (Vec::new(), true, Some(code)),
            Err(code) => return Err(code),
        };
        let mut warnings = Vec::new();
        let rotation = fields.rotate.unwrap_or(Rotation::R0);
        let mut origins = fields.origins;
        let boxes = fields.media.and_then(|media| {
            let crop = fields.crop.unwrap_or(media);
            // 裁切框無效或與媒體框沒有交集時不裁切。
            [(media, crop, origins.crop), (media, media, None)]
                .into_iter()
                .find_map(|(media, crop, origin)| {
                    let geometry = geometry(media.value, crop.value, unit, rotation)?;
                    origins.crop = origin;
                    Some((media, crop, geometry))
                })
        });
        let (media, crop, geometry) = if let Some(found) = boxes {
            found
        } else {
            warnings.push(Warning::of(WarningCause::DefaultPageSize));
            (origins.media, origins.crop) = (None, None);
            let value = [0., 0., 612., 792.];
            let letter = PageBox { value, exact: None };
            let geometry = geometry(value, value, 1., rotation).ok_or(Error::Malformed)?;
            (letter, letter, geometry)
        };
        if fields.odd_rotation {
            warnings.push(Warning::of(WarningCause::IgnoredRotation));
        }
        if !complete {
            warnings.push(Warning::of(WarningCause::PartialPage));
        }
        let visible = media.exact.zip(crop.exact).and_then(|(m, c)| {
            Some([
                pick(m[0], c[0], Ordering::Greater)?,
                pick(m[1], c[1], Ordering::Greater)?,
                pick(m[2], c[2], Ordering::Less)?,
                pick(m[3], c[3], Ordering::Less)?,
            ])
        });
        push(
            &mut self.pages,
            PageSpec {
                object: id,
                media_box: media.value,
                crop_box: crop.value,
                geometry,
                resources: fields.resources,
                contents,
                contents_visited: false,
                visible,
                warnings,
                failure,
                origins,
            },
        )
    }

    /// 內容串流的參照，以及是否全部有效。
    fn contents(&mut self, dict: &Dict) -> Result<(Vec<ObjectRef>, bool)> {
        let mut contents = Vec::new();
        let mut complete = true;
        let Some(value) = field(dict, b"Contents") else {
            return Ok((contents, true));
        };
        let resolved = if let Value::Ref(id) = value {
            let object = self.resolver.dereference(*id)?;
            if object.has_stream() {
                self.charge_content_refs(1)?;
                push(&mut contents, *id)?;
                return Ok((contents, true));
            }
            Some(object.value)
        } else {
            None
        };
        match resolved.as_deref().unwrap_or(value) {
            Value::Null => {}
            array => {
                let array = array.array()?;
                self.charge_content_refs(array.len())?;
                for value in array {
                    match value.reference() {
                        Ok(id) => push(&mut contents, id)?,
                        Err(_) => complete &= matches!(value, Value::Null),
                    }
                }
            }
        }
        Ok((contents, complete))
    }

    fn charge_content_refs(&mut self, count: usize) -> Result<()> {
        self.content_refs_left = self
            .content_refs_left
            .checked_sub(count)
            .ok_or(Error::Limit)?;
        Ok(())
    }

    fn inherit(
        &mut self,
        id: ObjectRef,
        owner: &Rc<Value>,
        dict: &Dict,
        previous: &Inherited,
    ) -> Result<Inherited> {
        let media = tolerate(self.field_box(dict, b"MediaBox"))?.flatten();
        let crop = tolerate(self.field_box(dict, b"CropBox"))?.flatten();
        let (rotate, odd_rotation) = match self.field_with(dict, b"Rotate", rotation) {
            Ok(None) => (previous.rotate, previous.odd_rotation),
            Ok(rotate) => (rotate, false),
            Err(code) if code.is_recoverable() => (Some(Rotation::R0), true),
            Err(code) => return Err(code),
        };
        let resources = match field(dict, b"Resources") {
            // 無法讀取時視為沒有資源，引用到的內容各自回報。
            Some(value) => {
                let direct = tolerate(self.resolver.direct_value(value))?;
                direct
                    .map(|direct| match direct {
                        Some(value) => Resources::Indirect(value),
                        None => Resources::Direct(Rc::clone(owner)),
                    })
                    .filter(|resources| resources.dict().is_ok())
            }
            None => previous.resources.clone(),
        };
        let origins = Origins {
            media: media.map(|_| id).or(previous.origins.media),
            crop: crop.map(|_| id).or(previous.origins.crop),
            resources: match field(dict, b"Resources") {
                Some(_) => resources.as_ref().map(|_| id),
                None => previous.origins.resources,
            },
        };
        Ok(Inherited {
            origins,
            media: media.or(previous.media),
            crop: crop.or(previous.crop),
            rotate,
            odd_rotation,
            resources,
        })
    }

    fn field_box(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<PageBox>> {
        let Some(value) = field(dict, key) else {
            return Ok(None);
        };
        let resolved = self.resolver.direct_value(value)?;
        let [a, b, c, d] = resolved.as_deref().unwrap_or(value).array()? else {
            return Err(Error::Malformed);
        };
        let [x0, y0, x1, y1] = [a, b, c, d].map(|value| {
            self.resolver.direct_value(value).and_then(|direct| {
                let value = direct.as_deref().unwrap_or(value);
                Ok((value.number()?, value.decimal()))
            })
        });
        let ((x0, a), (y0, b), (x1, c), (y1, d)) = (x0?, y0?, x1?, y1?);
        let exact = a.zip(b).zip(c.zip(d)).and_then(|((a, b), (c, d))| {
            Some([
                pick(a, c, Ordering::Less)?,
                pick(b, d, Ordering::Less)?,
                pick(a, c, Ordering::Greater)?,
                pick(b, d, Ordering::Greater)?,
            ])
        });
        Ok(Some(PageBox {
            value: [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)],
            exact,
        }))
    }

    fn field_with<T>(
        &mut self,
        dict: &Dict,
        key: &[u8],
        parse: impl FnOnce(&Value) -> Result<T>,
    ) -> Result<Option<T>> {
        field(dict, key)
            .map(|value| {
                let resolved = self.resolver.direct_value(value)?;
                parse(resolved.as_deref().unwrap_or(value))
            })
            .transpose()
    }
}

/// 頁面的可見範圍。沒有面積或數值無效時為 `None`。
fn geometry(media: [f64; 4], crop: [f64; 4], unit: f64, rotation: Rotation) -> Option<Geometry> {
    let geometry = Geometry {
        visible: [
            media[0].max(crop[0]),
            media[1].max(crop[1]),
            media[2].min(crop[2]),
            media[3].min(crop[3]),
        ],
        unit,
        rotation,
    };
    let [left, bottom, ..] = geometry.visible;
    geometry.display([left, bottom]).is_ok().then_some(geometry)
}

fn rotation(value: &Value) -> Result<Rotation> {
    match value.int()?.rem_euclid(360) {
        0 => Ok(Rotation::R0),
        90 => Ok(Rotation::R90),
        180 => Ok(Rotation::R180),
        270 => Ok(Rotation::R270),
        _ => Err(Error::InvalidGeometry),
    }
}

#[cfg(test)]
mod repeat_tests;

#[cfg(test)]
mod replay_tests {
    use super::PdfDocument;
    use crate::render::decimal::RenderScene;
    use crate::render::replay;
    use crate::{Error, Limits};
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    mod certified;

    fn settings(width: usize, height: usize) -> replay::Settings {
        replay::Settings {
            width,
            height,
            background: [0; 4],
            work: 1_000_000_000,
            per_paint: 196_608,
            edges: 4096,
            levels: 128,
            stroke_tolerance: 1. / 65536.,
        }
    }

    fn pdf(content: &str, rotation: usize) -> Vec<u8> {
        pdf_with_resources(content, rotation, "", &[])
    }

    fn pdf_with_resources(
        content: &str,
        rotation: usize,
        resources: &str,
        objects: &[String],
    ) -> Vec<u8> {
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 4 4] /CropBox [1 1 3 3] /Rotate {rotation} /UserUnit 2 /Contents 4 0 R /Resources << /ExtGState << /M << /BM /Multiply /ca .5 >> /A << /ca .5 /CA .5 >> >> {resources} >> >>"
            ),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
        ];
        let mut offsets = Vec::new();
        for (index, body) in bodies.iter().chain(objects).enumerate() {
            offsets.push(pdf.len());
            writeln!(pdf, "{} 0 obj\n{body}\nendobj", index + 1).expect("物件");
        }
        let xref = pdf.len();
        let size = offsets.len() + 1;
        writeln!(pdf, "xref\n0 {size}\n0000000000 65535 f ").expect("xref");
        for offset in offsets {
            writeln!(pdf, "{offset:010} 00000 n ").expect("xref entry");
        }
        writeln!(
            pdf,
            "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
        )
        .expect("trailer");
        pdf
    }

    #[test]
    fn page_debits_are_shared_and_delivery_is_reserved() {
        let bytes = pdf("1 0 0 rg 1 1 2 2 re f /M gs 0 1 1 rg 1 1 1 2 re f", 0);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("合成 PDF");
        let scene = doc.read_scene(0).expect("重疊事件");
        let pool = doc.resolver.pool();
        let base = pool.usage().live;
        for n in [128, 512, 2048, 4096] {
            let mut limits = settings(n, n);
            let page = replay::page(&scene, limits, &pool, &cancel).expect("重疊區間");
            let total = page.cost.total();
            assert_eq!(page.cost.init, n * n + n);
            assert_eq!(page.cost.delivery, n * n);
            assert_eq!(page.cost.blended, n * n + n * n / 2);
            assert_eq!(page.cost.events, 2);
            assert_eq!(page.cost.runs, n * 2);
            let mut expected = vec![0; n * 4];
            for (i, pixel) in expected.chunks_exact_mut(4).enumerate() {
                pixel.copy_from_slice(if i < n / 2 {
                    &[128, 0, 0, 255]
                } else {
                    &[255, 0, 0, 255]
                });
            }
            let mut rows = 0;
            println!("overlaps n={n} {:?} total={total}", page.cost);
            page.rows(&pool, &cancel, |row| {
                assert_eq!(row, &expected);
                rows += 1;
                Ok(())
            })
            .expect("直通輸出");
            assert_eq!(rows, n);
            println!("peak n={n} bytes={}", pool.usage().peak);
            assert_eq!(pool.usage().live, base);
            if n == 128 {
                limits.work = total - 1;
                assert!(matches!(
                    replay::page(&scene, limits, &pool, &cancel),
                    Err(Error::Limit)
                ));
                assert_eq!(pool.usage().live, base);
                limits.work = total;
                let page = replay::page(&scene, limits, &pool, &cancel).expect("剛好足額");
                let mut signal = Instant::now();
                let mut calls = 0;
                let result = page.rows(&pool, &cancel, |_| {
                    calls += 1;
                    signal = Instant::now();
                    cancel.store(true, Ordering::Relaxed);
                    Ok(())
                });
                println!("row cancellation ns={}", signal.elapsed().as_nanos());
                assert_eq!(result, Err(Error::Cancelled));
                assert_eq!(calls, 1);
                assert_eq!(pool.usage().live, base);
                cancel.store(false, Ordering::Relaxed);
            }
        }
    }

    /// 圓盤 x²+y²≤r² 位於 [0,x]×[0,y] 的面積，只接受非負參數。
    fn disc_corner(x: f64, y: f64, r: f64) -> f64 {
        let half = |t: f64| {
            let t = t.min(r);
            f64::midpoint(t * (r * r - t * t).max(0.).sqrt(), r * r * (t / r).asin())
        };
        let x = x.min(r);
        let flat = if y >= r {
            0.
        } else {
            (r * r - y * y).sqrt().min(x)
        };
        flat * y + half(x) - half(flat)
    }

    /// 圓角矩形與 [0,x]×[0,y] 的交集面積。原點在矩形左下角的圓心。
    fn round_box(x: f64, y: f64, size: [f64; 2], r: f64) -> f64 {
        // 以對稱性把每一象限改寫為圓心起算的矩形，再補上直邊帶。
        let axis = |v: f64, side: f64| {
            [
                (-v).clamp(0., r),
                v.clamp(0., side),
                (v - side).clamp(0., r),
            ]
        };
        let [xl, xm, xr] = axis(x, size[0]);
        let [yl, ym, yr] = axis(y, size[1]);
        let left = |v: f64, low: f64| if v < 0. { r - low } else { r };
        let (wl, hl) = (left(x, xl), left(y, yl));
        let corner = |a: f64, b: f64| disc_corner(a, b, r);
        let ll = corner(r, r) - corner(r - wl, r) - corner(r, r - hl) + corner(r - wl, r - hl);
        let lr = corner(xr, r) - corner(xr, r - hl);
        let rl = corner(r, yr) - corner(r - wl, yr);
        ll + lr + rl + corner(xr, yr) + xm * (hl + yr) + ym * (wl + xr) + xm * ym
    }

    #[test]
    fn round_joined_rectangle_matches_closed_form_area() {
        let cancel = AtomicBool::new(false);
        // 頁框 2×2 單位。矩形左下角、寬高與線寬皆為使用者單位。
        let [left, bottom, wide, high, pen] = [1.3125, 1.4375, 0.75, 0.5, 0.0625];
        let bytes = pdf(
            &format!("1 j {pen} w {left} {bottom} {wide} {high} re S"),
            0,
        );
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("圓接角 PDF");
        let scene = doc.read_scene(0).expect("矩形");
        let pool = doc.resolver.pool();
        let base = pool.usage().live;
        for n in [16_u32, 128, 333] {
            let k = f64::from(n) / 2.;
            let r = pen / 2. * k;
            let size = [wide * k, high * k];
            let origin = [(left - 1.) * k, (3. - bottom - high) * k];
            let pixels = usize::try_from(n).expect("測試尺寸");
            let page =
                replay::page(&scene, settings(pixels, pixels), &pool, &cancel).expect("圓接角");
            println!("round n={n} {:?}", page.cost);
            let mut y = 0.;
            page.rows(&pool, &cancel, |row| {
                let mut x = 0.;
                for pixel in row.chunks_exact(4) {
                    let cell = |f: &dyn Fn(f64, f64) -> f64| {
                        f(x + 1., y + 1.) - f(x, y + 1.) - f(x + 1., y) + f(x, y)
                    };
                    let outer = cell(&|x, y| round_box(x - origin[0], y - origin[1], size, r));
                    let overlap =
                        |v: f64, o: f64, s: f64| ((v + 1.).min(o + s - r) - v.max(o + r)).max(0.);
                    let inner = overlap(x, origin[0], size[0]) * overlap(y, origin[1], size[1]);
                    let expected = (outer - inner) * 255.;
                    // 弧邊距離 1/65,536 px 對單格面積的影響低於 0.01 階。
                    assert!(
                        (f64::from(pixel[3]) - expected).abs() <= 0.51,
                        "n={n} x={x} y={y} actual={} expected={expected}",
                        pixel[3]
                    );
                    x += 1.;
                }
                y += 1.;
                Ok(())
            })
            .expect("逐列比較");
            assert_eq!(pool.usage().live, base);
        }
    }
    /// 圓端帽直線等於到中心線距離不超過半徑的點集，可由距離函數獨立取樣。
    #[test]
    fn round_strokes_fit_page_sizes_and_match_distance_samples() {
        const N: u32 = 128;
        const GRID: u32 = 32;
        let cancel = AtomicBool::new(false);
        let (from, to, pen) = ([1.1, 1.1], [1.6, 1.3], 0.05);
        let k = f64::from(N) / 2.;
        let [a, b] = [from, to].map(|[x, y]: [f64; 2]| [(x - 1.) * k, (3. - y) * k]);
        let side = [b[0] - a[0], b[1] - a[1]];
        let square = side[0] * side[0] + side[1] * side[1];
        let inside = |x: f64, y: f64| {
            let t = (((x - a[0]) * side[0] + (y - a[1]) * side[1]) / square).clamp(0., 1.);
            (x - a[0] - t * side[0]).hypot(y - a[1] - t * side[1]) <= pen / 2. * k
        };
        let bytes = pdf("1 J 0.05 w 1.1 1.1 m 1.6 1.3 l S", 0);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("圓端帽 PDF");
        let scene = doc.read_scene(0).expect("斜線");
        let pool = doc.resolver.pool();
        let page = replay::page(&scene, settings(128, 128), &pool, &cancel).expect("斜線圓端帽");
        let (mut y, mut total) = (0_u32, 0_u32);
        page.rows(&pool, &cancel, |row| {
            for (x, pixel) in (0_u32..).zip(row.chunks_exact(4)) {
                let sample = |origin: u32, i: u32| {
                    f64::from(origin) + (f64::from(i) + 0.5) / f64::from(GRID)
                };
                let hits = (0..GRID * GRID)
                    .filter(|i| inside(sample(x, i % GRID), sample(y, i / GRID)))
                    .count();
                let expected =
                    255. * f64::from(u32::try_from(hits).expect("樣本數")) / f64::from(GRID * GRID);
                // 每格至多兩條邊界。取樣格距造成的面積誤差低於 2√2/32。
                assert!(
                    (f64::from(pixel[3]) - expected).abs() <= 23.,
                    "x={x} y={y} actual={} expected={expected}",
                    pixel[3]
                );
                total += u32::from(pixel[3]);
            }
            y += 1;
            Ok(())
        })
        .expect("逐列比較");
        // 量化誤差逐格至多半階，抵銷後總面積仍須接近解析值。
        let radius = pen / 2. * k;
        let area = square.sqrt() * 2. * radius + std::f64::consts::PI * radius * radius;
        assert!(
            (f64::from(total) / 255. - area).abs() < 0.1,
            "total={total} area={area}"
        );

        for (content, size) in [
            ("1 j 0.005 w 1.01 1.01 1.98 1.98 re S", 1684),
            ("1 j 0.05 w 1.1 1.1 1.8 1.8 re S", 1684),
            ("1 J 0.05 w 1.1 1.1 m 1.6 1.1 l S", 1684),
        ] {
            let bytes = pdf(content, 0);
            let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
            let scene = doc.read_scene(0).expect("描邊");
            let pool = doc.resolver.pool();
            let base = pool.usage().live;
            drop(
                replay::page(&scene, settings(size, size), &pool, &cancel)
                    .unwrap_or_else(|error| panic!("{content} 應在既有額度內完成 {error:?}")),
            );
            assert_eq!(pool.usage().live, base);
        }
    }

    #[test]
    fn mode_two_preserves_alpha_and_paint_order() {
        let objects=[
            "<< /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H /DescendantFonts [6 0 R] >>".to_owned(),
            "<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor << /FontFile2 7 0 R >> >>".to_owned(),
            font_stream(include_bytes!("../tests/fixtures/p3-font/test.ttf"),""),
        ];
        let bytes = pdf_with_resources(
            "1 0 0 rg 0 0 1 RG 2 w /A gs BT /F 10 Tf 2 Tr 1 0 0 1 1 1 Tm <0001> Tj ET",
            0,
            "/Font << /F 5 0 R >>",
            &objects,
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("合成 PDF");
        let scene = doc.read_scene(0).expect("填色再描邊");
        let pool = doc.resolver.pool();
        let base = pool.usage().live;
        let page = replay::page(&scene, settings(2, 2), &pool, &cancel).expect("模式二");
        let mut pixels = Vec::new();
        page.rows(&pool, &cancel, |row| {
            pixels.extend_from_slice(row);
            Ok(())
        })
        .expect("輸出");
        // 三角形面積 1/2，填色預乘紅 64，底邊描邊覆蓋整格，半透明藍疊上後為 32、0、128、160。
        assert_eq!(&pixels[8..12], &[51, 0, 204, 160]);
        assert_eq!(pool.usage().live, base);
    }

    #[test]
    fn rotated_cropped_pages_multiply_and_yield_complete_rows() {
        for (rotation, red_index) in [(0, 2), (90, 0), (180, 1), (270, 3)] {
            let contents =
                "1 1 1 rg 1 1 2 2 re f 1 0 0 rg 1 1 1 1 re f q /M gs 0 1 1 rg 1 1 1 1 re f Q";
            let bytes = pdf(contents, rotation);
            let cancel = AtomicBool::new(false);
            let mut doc =
                PdfDocument::open(&bytes, Limits::default(), &cancel).expect("開啟合成 PDF");
            let scene = doc.read_scene(0).expect("解析 Scene");
            let pool = doc.resolver.pool();
            let base = pool.usage().live;
            let image = replay::page(&scene, settings(2, 2), &pool, &cancel).expect("整頁重放");
            let mut rgba = Vec::new();
            let mut rows = 0;
            image
                .rows(&pool, &cancel, |row| {
                    rows += 1;
                    assert_eq!(row.len(), 8);
                    rgba.extend_from_slice(row);
                    Ok(())
                })
                .expect("交付兩列");
            assert_eq!(rows, 2);
            let mut reference = [[255u8; 4]; 4];
            reference[red_index] = [128, 0, 0, 255];
            assert_eq!(rgba, reference.concat());
            assert_eq!(pool.usage().live, base);
            let error = replay::page(&scene, settings(4097, 2), &pool, &cancel);
            assert!(matches!(error, Err(Error::Limit)));
            cancel.store(true, Ordering::Relaxed);
            assert!(matches!(
                replay::page(&scene, settings(2, 2), &pool, &cancel),
                Err(Error::Cancelled)
            ));
            assert_eq!(pool.usage().live, base);
        }
    }

    #[test]
    fn inline_picture_replays_through_complete_pixel_rows() {
        let content = "q 2 0 0 2 1 1 cm BI /W 2 /H 2 /BPC 8 /CS /RGB ID R000G000BWWW EI Q";
        let bytes = pdf(content, 0);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("圖片 PDF");
        let scene = doc.read_scene(0).expect("解碼圖片並保存放置");
        let pool = doc.resolver.pool();
        let before = pool.usage().live;
        let image = replay::page(&scene, settings(2, 2), &pool, &cancel).expect("整頁圖片");
        let mut output = Vec::new();
        image
            .rows(&pool, &cancel, |row| {
                output.extend_from_slice(row);
                Ok(())
            })
            .expect("兩列");
        assert_eq!(
            output,
            [
                82, 48, 48, 255, 48, 71, 48, 255, 48, 48, 66, 255, 87, 87, 87, 255
            ]
        );
        assert_eq!(pool.usage().live, before);
    }

    #[test]
    fn external_masks_replay_from_their_own_sample_grid() {
        use crate::content::Event;

        for (key, mask, alphas) in [
            (
                "SMask",
                "/ColorSpace /DeviceGray /BitsPerComponent 8 /Interpolate true /Length 5 >>\nstream\nFF00>",
                [0, 32, 96, 0],
            ),
            (
                "Mask",
                "/ImageMask true /BitsPerComponent 1 /Length 3 >>\nstream\n80>",
                [128, 128, 0, 0],
            ),
        ] {
            let images = [
                format!(
                    "<< /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB /Interpolate true /{key} 6 0 R /Filter /ASCIIHexDecode /Length 7 >>\nstream\n00FF00>\nendstream"
                ),
                format!(
                    "<< /Subtype /Image /Width 2 /Height 1 /Decode [1 0] /Filter /ASCIIHexDecode {mask}\nendstream"
                ),
            ];
            let bytes = pdf_with_resources(
                "q /M gs 1 1 1.5 2 re W n 2 0 0 2 1 1 cm /Im Do Q q 2 0 0 2 9 1 cm /Im Do Q",
                0,
                "/XObject << /Im 5 0 R >>",
                &images,
            );
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
            let pool = doc.resolver.pool();
            let scene = doc.read_scene(0).expect("Scene");
            let [Event::Image(first), Event::Image(second)] = scene.events.as_slice() else {
                panic!("同一圖片有兩個放置事件");
            };
            assert!(std::rc::Rc::ptr_eq(&first.asset, &second.asset));
            let baseline = pool.usage().live;
            let canvas = replay::page(&scene, settings(4, 1), &pool, &cancel).expect("外部遮罩");
            let expected = alphas.map(|a| if a == 0 { [0; 4] } else { [0, 255, 0, a] });
            let mut rows = 0;
            canvas
                .rows(&pool, &cancel, |row| {
                    rows += 1;
                    assert_eq!(row, expected.as_flattened(), "{key}");
                    Ok(())
                })
                .expect("交付遮罩列");
            assert_eq!(rows, 1);
            assert_eq!(pool.usage().live, baseline);
            drop(scene);
            drop(doc);
            assert_eq!(pool.usage().live, 0);
        }
    }

    fn font_stream(font: &[u8], attributes: &str) -> String {
        use std::fmt::Write as _;
        let mut program = format!(
            "<< {attributes} /Filter /ASCIIHexDecode /Length {} >>\nstream\n",
            font.len() * 2 + 1
        );
        for byte in font {
            write!(&mut program, "{byte:02X}").expect("合成字型");
        }
        program.push_str(">\nendstream");
        program
    }

    #[test]
    fn text_clip_applies_nonzero_to_combined_straight_glyph_subpaths() {
        let font = include_bytes!("../tests/fixtures/p3-font/test.ttf");
        let objects = [
            "<< /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H /DescendantFonts [6 0 R] >>".to_owned(),
            "<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor << /FontFile2 7 0 R >> >>".to_owned(),
            font_stream(font, ""),
        ];
        // 第二個 Tm 交換三角形底邊兩端，保留頂點，形狀相同而繞向相反。
        for (second, ink) in [("1 0 0 1 1 1", [255, 0, 0, 128]), ("-1 0 1 1 2 1", [0; 4])] {
            let contents = format!(
                "BT /F 10 Tf 7 Tr 1 0 0 1 1 1 Tm <0001> Tj {second} Tm <0001> Tj ET 1 0 0 rg 1 1 2 2 re f"
            );
            let bytes = pdf_with_resources(&contents, 0, "/Font << /F 5 0 R >>", &objects);
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
            let scene = doc.read_scene(0).expect("保留 ET 的兩個字形");
            let pool = doc.resolver.pool();
            let baseline = pool.usage().live;
            let canvas =
                replay::page(&scene, settings(2, 2), &pool, &cancel).expect("文字幾何裁切");
            let mut rgba = Vec::new();
            canvas
                .rows(&pool, &cancel, |row| {
                    rgba.extend_from_slice(row);
                    Ok(())
                })
                .expect("交付兩列");
            assert_eq!(rgba, [[0; 4], [0; 4], ink, [0; 4]].as_flattened());
            assert_eq!(pool.usage().live, baseline);
        }
    }

    #[test]
    fn quadratic_truetype_outline_replays_with_vertical_displacement() {
        let mut font = *include_bytes!("../tests/fixtures/p3-font/test.ttf");
        assert_eq!(&font[12..16], b"glyf");
        let address: [u8; 4] = font[20..24].try_into().expect("glyf 位址");
        let glyph = usize::try_from(u32::from_be_bytes(address)).expect("合成字型位置");
        // 合成 glyf 的第二點由 on-curve 改成 off-curve，GID 保持不變。
        assert_eq!(font[glyph + 15], 51);
        font[glyph + 15] = 50;
        let objects = [
            "<< /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-V /DescendantFonts [6 0 R] >>".to_owned(),
            "<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor << /FontFile2 7 0 R >> /DW2 [0 -100] /W2 [1 [-100 0 0]] >>".to_owned(),
            font_stream(&font, ""),
        ];
        let bytes = pdf_with_resources(
            "1 0 0 rg BT /F 10 Tf 1 0 0 1 1 2 Tm <00010001> Tj ET",
            0,
            "/Font << /F 5 0 R >>",
            &objects,
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("垂直文字 PDF");
        let scene = doc.read_scene(0).expect("二次字形與垂直位移");
        let pool = doc.resolver.pool();
        let baseline = pool.usage().live;
        let image = replay::page(&scene, settings(2, 2), &pool, &cancel).expect("垂直曲邊重放");
        let mut pixels = Vec::new();
        image
            .rows(&pool, &cancel, |row| {
                pixels.extend_from_slice(row);
                Ok(())
            })
            .expect("交付垂直文字像素");
        // 兩個字各在一個像素，二次曲線與斜弦的解析面積為 5/6−1/2。
        assert_eq!(
            pixels,
            [[255, 0, 0, 85], [0; 4], [255, 0, 0, 85], [0; 4]].as_flattened()
        );
        assert_eq!(pool.usage().live, baseline);
    }

    #[test]
    fn cff_cubic_charstring_replays_its_integrated_ink() {
        let mut font = include_bytes!("../tests/fixtures/p3-font/cid.cff").to_vec();
        let end = font.len();
        assert_eq!(
            &font[end - 14..],
            [14, 14, 28, 1, 244, 139, 139, 21, 239, 139, 139, 239, 5, 14]
        );
        // 將合成 charstring 的相對直線換成 (0,0) 起筆的 rrcurveto，
        // 控制點 (100,0)、(100,100)，終點 (0,100)。
        font[end - 14] += 2;
        font.truncate(end - 6);
        font.extend_from_slice(&[239, 139, 139, 239, 39, 139, 8, 14]);
        let objects = [
            "<< /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H /DescendantFonts [6 0 R] >>".to_owned(),
            "<< /Subtype /CIDFontType0 /FontDescriptor << /FontFile3 7 0 R >> >>".to_owned(),
            font_stream(&font, "/Subtype /CIDFontType0C"),
        ];
        let bytes = pdf_with_resources(
            "0 0 1 rg BT /F 10 Tf 1 0 0 1 1 1 Tm <002A> Tj ET",
            0,
            "/Font << /F 5 0 R >>",
            &objects,
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("CFF PDF");
        let scene = doc.read_scene(0).expect("解析三次字形");
        let pool = doc.resolver.pool();
        let baseline = pool.usage().live;
        let image = replay::page(&scene, settings(2, 2), &pool, &cancel).expect("CFF 曲線重放");
        let mut rgba = Vec::new();
        image
            .rows(&pool, &cancel, |row| {
                rgba.extend_from_slice(row);
                Ok(())
            })
            .expect("交付 CFF 曲邊像素");
        assert_eq!(
            rgba,
            [[0; 4], [0; 4], [0, 0, 255, 153], [0; 4]].as_flattened()
        );
        assert_eq!(pool.usage().live, baseline);
    }

    #[test]
    fn empty_glyph_is_complete_but_missing_outline_is_not() {
        let font = include_bytes!("../tests/fixtures/p3-font/test.ttf");
        // loca 的 GID 0 起訖相同，是字型程式明示的空輪廓。GID 1 有墨色，GID 2 不存在。
        let embedded = [
            "<< /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H /DescendantFonts [6 0 R] >>".to_owned(),
            "<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor << /FontFile2 7 0 R >> >>".to_owned(),
            font_stream(font, ""),
        ];
        // Differences 改寫了字碼，未嵌入字型的空白字碼不能證明墨色為空。
        let external = [
            "<< /Subtype /TrueType /BaseFont /External /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [32 /A] >> /FirstChar 32 /LastChar 32 /Widths [250] /FontDescriptor << /Flags 32 /Ascent 891 /Descent -216 >> >>".to_owned(),
        ];
        let cancel = AtomicBool::new(false);
        for mode in [0, 1, 2] {
            for (code, objects) in [("<0000>", &embedded[..]), ("<20>", &external[..])] {
                let bytes = pdf_with_resources(
                    &format!("0.1 w BT /F 10 Tf {mode} Tr 1 0 0 1 1 1 Tm {code} Tj ET"),
                    0,
                    "/Font << /F 5 0 R >>",
                    objects,
                );
                let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
                let scene = doc.read_scene(0).expect("保留文字事件");
                let pool = doc.resolver.pool();
                let base = pool.usage().live;
                let outcome = replay::page_with_failure(&scene, settings(2, 2), &pool, &cancel)
                    .map(|page| {
                        assert_eq!(page.cost.geometry, 0);
                        assert_eq!(page.cost.blended, 0);
                    });
                if code == "<0000>" {
                    outcome.expect("空輪廓沒有可繪製的幾何");
                } else {
                    let failure = outcome.expect_err("缺少字型程式");
                    assert_eq!(failure.code, Error::Unsupported);
                    assert_eq!(failure.event, Some(0));
                }
                assert_eq!(pool.usage().live, base);
            }
        }
        let bytes = pdf_with_resources(
            "BT /F 10 Tf <0002> Tj ET",
            0,
            "/Font << /F 5 0 R >>",
            &embedded,
        );
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        // 不存在的字形保留文字，但不當成空白。
        let scene = doc.read_scene(0).expect("保留文字事件");
        assert_eq!(scene.missing, ["缺少字形的字型 Synthetic"]);
    }

    const SPACE_ENCODING: &str = "/Encoding /WinAnsiEncoding";
    const SPACE_WIDTHS: &str = "/FirstChar 32 /LastChar 32 /Widths [250]";
    const SPACE_DESCRIPTOR: &str = "/Flags 32 /Ascent 891 /Descent -216";

    fn external_font(encoding: &str, widths: &str, descriptor: &str) -> String {
        format!(
            "<< /Subtype /TrueType /BaseFont /External {encoding} {widths} /FontDescriptor << {descriptor} >> >>"
        )
    }

    /// 回傳替代事件數，以及整頁重放是否成功。
    fn replay_code(font: &str, code: &str, mode: u8) -> (usize, Result<usize, Error>) {
        let extra = [
            font.to_owned(),
            "<< /Length 0 >>\nstream\n\nendstream".to_owned(),
            font_stream(
                b"1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <20> <0041> endbfchar",
                "",
            ),
            font_stream(
                b"1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <20> <0020> endbfchar",
                "",
            ),
        ];
        let content = format!("0.1 w BT /F 10 Tf {mode} Tr 1 0 0 1 1 1 Tm {code} Tj ET");
        let bytes = pdf_with_resources(&content, 0, "/Font << /F 5 0 R >>", &extra);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let scene = doc.read_scene(0).expect("保留文字事件");
        let pool = doc.resolver.pool();
        let live = pool.usage().live;
        let outcome = replay::page(&scene, settings(2, 2), &pool, &cancel).map(|page| {
            assert_eq!((page.cost.geometry, page.cost.blended), (0, 0));
            page.substitutions
        });
        assert_eq!(pool.usage().live, live);
        (scene.blank_substitutions().total, outcome)
    }

    #[test]
    fn unembedded_standard_space_is_counted_without_ink() {
        for encoding in [
            SPACE_ENCODING,
            "/Encoding /MacRomanEncoding",
            "/Encoding << /BaseEncoding /WinAnsiEncoding >>",
            "/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /B] >>",
            "/Encoding /WinAnsiEncoding /ToUnicode 8 0 R",
        ] {
            let font = external_font(encoding, SPACE_WIDTHS, SPACE_DESCRIPTOR);
            for mode in [0, 1, 2] {
                assert_eq!(replay_code(&font, "<2020>", mode), (2, Ok(2)), "{encoding}");
            }
        }
        // 明示的零寬仍是可確定的度量。
        let zero = external_font(
            SPACE_ENCODING,
            "/FirstChar 32 /LastChar 32 /Widths [0]",
            SPACE_DESCRIPTOR,
        );
        assert_eq!(replay_code(&zero, "<20>", 0), (1, Ok(1)));
    }

    #[test]
    fn substitution_requires_every_dictionary_condition() {
        let valid = [SPACE_ENCODING, SPACE_WIDTHS, SPACE_DESCRIPTOR];
        for (index, value) in [
            // 編碼不明，或字碼被改寫。即使改寫後仍叫 space 也不推定。
            (0, ""),
            (0, "/Encoding /MacExpertEncoding"),
            (0, "/Encoding << /Differences [65 /B] >>"),
            (
                0,
                "/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [32 /A] >>",
            ),
            (
                0,
                "/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [30 /A /B /space] >>",
            ),
            // ToUnicode 指出不是空白。
            (0, "/Encoding /WinAnsiEncoding /ToUnicode 7 0 R"),
            // 沒有此字碼的明示寬度，或寬度無效。
            (1, ""),
            (1, "/FirstChar 33 /LastChar 33 /Widths [250]"),
            (1, "/FirstChar 32 /LastChar 32 /Widths [-250]"),
            // 有字型程式但格式未支援，不算未嵌入。
            (2, "/Flags 32 /FontFile3 6 0 R"),
            // 符號字型，或沒有宣告字集。
            (2, "/Flags 4"),
            (2, "/Flags 36"),
            (2, "/Ascent 891"),
        ] {
            let mut parts = valid;
            parts[index] = value;
            let font = external_font(parts[0], parts[1], parts[2]);
            let outcome = replay_code(&font, "<20>", 0);
            assert_eq!(outcome, (0, Err(Error::Unsupported)), "{value}");
        }
        let valid = external_font(valid[0], valid[1], valid[2]);
        // 只接受 0x20，不延伸到不換行空白或其他字碼。
        for code in ["<21>", "<41>", "<A0>"] {
            assert_eq!(
                replay_code(&valid, code, 0),
                (0, Err(Error::Unsupported)),
                "{code}"
            );
        }
        // 有一個缺失輪廓就不能交付，前面的替代不改變結果。
        assert_eq!(
            replay_code(&valid, "<2041>", 0),
            (1, Err(Error::Unsupported))
        );
        let bare = "<< /Subtype /TrueType /BaseFont /External /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 32 /Widths [250] >>";
        assert_eq!(replay_code(bare, "<20>", 0), (0, Err(Error::Unsupported)));
        // 空的 Type 1 字型程式是損壞，不是未嵌入。
        let broken = external_font(SPACE_ENCODING, SPACE_WIDTHS, "/Flags 32 /FontFile 6 0 R");
        let bytes = pdf_with_resources(
            "BT /F 10 Tf <20> Tj ET",
            0,
            "/Font << /F 5 0 R >>",
            &[broken, "<< /Length 0 >>\nstream\n\nendstream".to_owned()],
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let scene = doc.read_scene(0).expect("保留文字事件");
        assert_eq!(scene.blank_substitutions().total, 0);
        assert_eq!(scene.missing, ["缺少字形的字型 External"]);
    }

    #[test]
    fn substituted_space_keeps_text_displacement() {
        let font = external_font(SPACE_ENCODING, SPACE_WIDTHS, SPACE_DESCRIPTOR);
        let bytes = pdf_with_resources(
            "BT /F 10 Tf .5 Tc 2 Tw 50 Tz 2 0 0 1 1 3 Tm <2020> Tj [<20> -100 <20>] TJ ET",
            0,
            "/Font << /F 5 0 R >>",
            &[font],
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let scene = doc.read_scene(0).expect("四個空白");
        let origins: Vec<_> = scene
            .events
            .iter()
            .map(|event| match event {
                crate::content::Event::Text(text) => {
                    assert!(text.outline.is_none(), "替代不得偽裝成輪廓");
                    text.origin
                }
                _ => panic!("只有文字事件"),
            })
            .collect();
        // 每字位移 (0.25×10 + 0.5 + 2)×0.5×2 = 5，TJ 的 −100 另加 1×0.5×2 = 1。
        assert_eq!(origins, [[1., 3.], [6., 3.], [11., 3.], [17., 3.]]);
    }

    #[test]
    fn synthetic_blanks_follow_rotation_and_shear() {
        // 每次位移的文字空間長度為 (0.25×10 + 0.5 + 2)×0.5 = 2.5，再乘矩陣的第一欄。
        for (matrix, step) in [
            ("0 1 -1 0 2 1", [0., 2.5]),
            ("-2 0 0 1 2 1", [-5., 0.]),
            ("2 4 -1 .5 2 1", [5., 10.]),
        ] {
            let blank = external_font(SPACE_ENCODING, SPACE_WIDTHS, SPACE_DESCRIPTOR);
            let content = format!(
                "q 1 0 0 1 1 1 cm BT /F 10 Tf .5 Tc 2 Tw 50 Tz 1 Ts {matrix} Tm <2020> Tj [<20> -200 <20>] TJ ET Q"
            );
            let bytes = pdf_with_resources(&content, 0, "/Font << /F 5 0 R >>", &[blank]);
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
            let scene = doc.read_scene(0).expect("仿射空白");
            let origins: Vec<_> = scene
                .events
                .iter()
                .map(|event| match event {
                    crate::content::Event::Text(text) => text.origin,
                    _ => panic!("只有文字事件"),
                })
                .collect();
            // TJ 的 −200 另推進 0.2×10×0.5 = 1，等於 0.4 個字位移。
            for (origin, count) in origins.iter().zip([0., 1., 2., 3.4]) {
                for axis in 0..2 {
                    let moved = origin[axis] - origins[0][axis];
                    assert!((moved - step[axis] * count).abs() < 1e-12, "{matrix}");
                }
            }
            let pool = doc.resolver.pool();
            let page = replay::page(&scene, settings(2, 2), &pool, &cancel).expect("無墨色");
            assert_eq!((page.substitutions, page.cost.geometry), (4, 0));
        }
    }

    #[test]
    fn blank_report_is_structured_and_bounded() {
        use std::fmt::Write as _;

        use crate::content::{BlankEncoding, BlankReport};
        let win = external_font(SPACE_ENCODING, SPACE_WIDTHS, SPACE_DESCRIPTOR);
        let mac = external_font(
            "/Encoding /MacRomanEncoding",
            "/FirstChar 32 /LastChar 32 /Widths [300]",
            SPACE_DESCRIPTOR,
        );
        let cancel = AtomicBool::new(false);
        let bytes = pdf_with_resources(
            "0 0 1 1 re f BT 1 0 0 1 1 2 Tm /F 1 Tf <2020> Tj /G 1 Tf <20> Tj /F 1 Tf <20> Tj ET",
            0,
            "/Font << /F 5 0 R /G 6 0 R >>",
            &[win, mac],
        );
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let report = doc.read_scene(0).expect("兩種字型").blank_substitutions();
        assert_eq!((report.total, report.unlisted), (4, 0));
        let [first, second] = report.records.as_slice() else {
            panic!("依字型與度量彙總")
        };
        assert_eq!(&*first.font, b"External");
        assert_eq!(first.glyph.encoding, BlankEncoding::WinAnsi);
        assert_eq!((first.glyph.code, first.glyph.width), (32, 250.));
        assert_eq!((first.event, first.count, first.origin), (1, 3, [1., 2.]));
        assert!(first.source.is_some());
        assert_eq!(second.glyph.encoding, BlankEncoding::MacRoman);
        assert_eq!(
            (second.glyph.width, second.event, second.count),
            (300., 3, 1)
        );

        // 種類超過上限時停止列出，次數仍完整。
        let kinds = BlankReport::MAX_RECORDS + 3;
        let (mut content, mut names) = (String::from("BT "), String::from("/Font << "));
        let mut fonts = Vec::new();
        for index in 0..kinds {
            write!(content, "/F{index} 1 Tf <20> Tj ").expect("內容");
            write!(names, "/F{index} {} 0 R ", index + 5).expect("資源");
            fonts.push(external_font(
                SPACE_ENCODING,
                &format!("/FirstChar 32 /LastChar 32 /Widths [{index}]"),
                SPACE_DESCRIPTOR,
            ));
        }
        content.push_str("/F0 1 Tf <20> Tj ET");
        names.push_str(">>");
        let bytes = pdf_with_resources(&content, 0, &names, &fonts);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let report = doc.read_scene(0).expect("多種度量").blank_substitutions();
        assert_eq!(report.records.len(), BlankReport::MAX_RECORDS);
        assert_eq!((report.total, report.unlisted), (kinds + 1, 3));
        assert_eq!(report.records[0].count, 2);
    }

    #[test]
    fn synthetic_blank_leaves_underline_and_background_untouched() {
        let pixels = |text: &str| {
            let font = external_font(SPACE_ENCODING, SPACE_WIDTHS, SPACE_DESCRIPTOR);
            // 先畫背景色塊，再放文字，最後以矩形與線段各畫一條底線。
            let content = format!(
                "1 1 0 rg 1 1 2 2 re f {text} 0 0 1 rg 1 1.25 2 .25 re f 1 0 0 RG .1 w 1 2 m 3 2 l S"
            );
            let bytes = pdf_with_resources(&content, 0, "/Font << /F 5 0 R >>", &[font]);
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
            let scene = doc.read_scene(0).expect("色塊與底線");
            let pool = doc.resolver.pool();
            let page = replay::page(&scene, settings(16, 16), &pool, &cancel).expect("重放");
            let count = page.substitutions;
            let mut rgba = Vec::new();
            page.rows(&pool, &cancel, |row| {
                rgba.extend_from_slice(row);
                Ok(())
            })
            .expect("輸出");
            (count, rgba)
        };
        let (none, reference) = pixels("");
        assert_eq!(none, 0);
        assert!(reference.chunks_exact(4).any(|p| p == [0, 0, 255, 255]));
        assert!(reference.chunks_exact(4).any(|p| p == [255, 255, 0, 255]));
        for mode in [0, 1, 2] {
            let text = format!("q BT /F 4 Tf {mode} Tr 1 0 0 1 1 1 Tm <202020> Tj ET Q");
            assert_eq!(pixels(&text), (3, reference.clone()), "mode {mode}");
        }
    }

    #[test]
    fn substituted_space_does_not_clip() {
        let font = external_font(SPACE_ENCODING, SPACE_WIDTHS, SPACE_DESCRIPTOR);
        for mode in 4..=7 {
            let bytes = pdf_with_resources(
                &format!("BT /F 10 Tf {mode} Tr <20> Tj ET 1 1 2 2 re f"),
                0,
                "/Font << /F 5 0 R >>",
                std::slice::from_ref(&font),
            );
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
            let scene = doc.read_scene(0).expect("保留文字事件");
            assert_eq!(scene.warnings, []);
            assert!(scene.clips.is_empty(), "空白沒有裁切範圍");
        }
    }

    #[test]
    fn unresolved_text_clip_is_reported_even_for_byte_twenty_hex() {
        let bytes = pdf_with_resources(
            "BT /F 10 Tf 7 Tr <20> Tj ET 1 1 2 2 re f",
            0,
            "/Font << /F 5 0 R >>",
            &["<< /Subtype /TrueType /BaseFont /Unresolved /Encoding << /Differences [32 /A] >> >>".to_owned()],
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let scene = doc.read_scene(0).expect("保留文字與圖形");
        let causes: Vec<_> = scene
            .warnings
            .iter()
            .map(|warning| warning.cause.clone())
            .collect();
        assert_eq!(causes, [crate::content::WarningCause::MissingGlyphs]);
    }

    #[test]
    fn type3_charproc_replay_respects_font_matrix_and_order() {
        let glyph = "1 0 d0 0 1 0 rg 0 0 1 1 re f";
        let objects = [
            "<< /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [.1 0 0 .1 .02 0] /Encoding << /Differences [65 /A] >> /CharProcs << /A 6 0 R >> /FirstChar 65 /LastChar 65 /Widths [1] >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{glyph}\nendstream", glyph.len()),
        ];
        let bytes = pdf_with_resources(
            "1 0 0 rg 1 1 2 1 re f BT /F 10 Tf 1 0 0 1 1 1 Tm (A) Tj ET 0 0 1 rg 2 1 1 1 re f",
            0,
            "/Font << /F 5 0 R >>",
            &objects,
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("Type 3 PDF");
        let scene = doc.read_scene(0).expect("保存 CharProc 事件");
        let pool = doc.resolver.pool();
        let baseline = pool.usage().live;
        let canvas = replay::page(&scene, settings(2, 2), &pool, &cancel).expect("重放 CharProc");
        let mut rgba = Vec::new();
        canvas
            .rows(&pool, &cancel, |row| {
                rgba.extend_from_slice(row);
                Ok(())
            })
            .expect("交付兩列");
        assert_eq!(
            rgba,
            [0, 0, 0, 0, 0, 0, 0, 0, 51, 204, 0, 255, 0, 0, 255, 255]
        );
        assert_eq!(pool.usage().live, baseline);
    }

    #[test]
    fn late_render_failure_returns_scene_budget() {
        let bytes = pdf_with_resources(
            "1 0 0 rg 1 1 1 1 re f BT /F 10 Tf <41> Tj ET",
            0,
            "/Font << /F 5 0 R >>",
            &[
                "<< /Subtype /TrueType /BaseFont /Unresolved /Encoding /WinAnsiEncoding >>"
                    .to_owned(),
            ],
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let scene = doc.read_scene(0).expect("Scene");
        let pool = doc.resolver.pool();
        let baseline = pool.usage().live;
        assert!(matches!(
            replay::page(&scene, settings(2, 2), &pool, &cancel),
            Err(Error::Unsupported)
        ));
        assert_eq!(pool.usage().live, baseline);
        let tiny = crate::buffers::BufferPool::new(15);
        assert!(matches!(
            replay::page(&scene, settings(2, 2), &tiny, &cancel),
            Err(Error::Limit)
        ));
        assert_eq!(tiny.usage().live, 0);
    }

    #[test]
    fn curved_type3_charproc_is_integrated_inside_a_pixel() {
        // x=3t(1−t)、y=3t²−2t³，沿右側曲線的精確面積是 3/5。
        let glyph = "1 0 d0 0 0 1 rg 0 0 m 1 0 1 1 0 1 c h f";
        let objects = [
            "<< /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [.1 0 0 .1 0 0] /Encoding << /Differences [65 /A] >> /CharProcs << /A 6 0 R >> /FirstChar 65 /LastChar 65 /Widths [1] >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{glyph}\nendstream", glyph.len()),
        ];
        let bytes = pdf_with_resources(
            "BT /F 10 Tf 1 0 0 1 1 1 Tm (A) Tj ET",
            0,
            "/Font << /F 5 0 R >>",
            &objects,
        );
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("Type 3 PDF");
        let scene = doc.read_scene(0).expect("保留曲邊 CharProc");
        let pool = doc.resolver.pool();
        let baseline = pool.usage().live;
        let canvas = replay::page(&scene, settings(2, 2), &pool, &cancel).expect("曲邊面積");
        let mut rgba = Vec::new();
        canvas
            .rows(&pool, &cancel, |row| {
                rgba.extend_from_slice(row);
                Ok(())
            })
            .expect("交付兩列");
        assert_eq!(
            rgba,
            [[0; 4], [0; 4], [0, 0, 255, 153], [0; 4]].as_flattened()
        );
        assert_eq!(pool.usage().live, baseline);
    }

    /// 同一個覆蓋率以不同來源寫入。每筆依序為內容、資源及附加物件。
    fn decimal_cases(raw: &str) -> Vec<(String, &'static str, Vec<String>)> {
        let rest = format!("-{raw}");
        let form = |matrix: &str, bbox: &str| {
            let content = "0 0 1 1 re f";
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [{bbox}] /Matrix [{matrix}] /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            )
        };
        // 以 CharProc 的單位方塊把字型度量、文字位移及文字矩陣帶到同一像素。
        let glyph = "1 0 d0 0 0 1 1 re f";
        let type3 = |width: &str, matrix: &str| {
            vec![
                format!(
                    "<< /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [{matrix}] /Encoding << /Differences [65 /N /A] >> /CharProcs << /N 7 0 R /A 6 0 R >> /FirstChar 65 /LastChar 66 /Widths [{width} 1] /FontDescriptor << >> >>"
                ),
                format!("<< /Length {} >>\nstream\n{glyph}\nendstream", glyph.len()),
                "<< /Length 6 >>\nstream\n1 0 d0\nendstream".to_owned(),
            ]
        };
        let font = "/Font << /F 5 0 R >>";
        vec![
            (format!("1 1 {raw} 1 re f"), "", vec![]),
            (format!("{raw} w 1 1.5 m 2 1.5 l S"), "", vec![]),
            (format!("{raw} w 1.5 2 m 1.5 1 l S"), "", vec![]),
            (format!("{raw} 0 0 1 1 1 cm 0 0 1 1 re f"), "", vec![]),
            (format!("0 {raw} 1 0 1 1 cm 0 0 1 1 re f"), "", vec![]),
            (
                format!("2 0 0 1 3 0 cm {raw} 0 0 1 -1 1 cm 0 0 .5 1 re f"),
                "",
                vec![],
            ),
            (format!("1 1 {raw} 1 re W n 1 1 1 1 re f"), "", vec![]),
            (
                "/L gs 1 1.5 m 2 1.5 l S".to_owned(),
                "/ExtGState 5 0 R",
                vec![format!("<< /L << /LW {raw} >> >>")],
            ),
            (
                "/X Do".to_owned(),
                "/XObject << /X 5 0 R >>",
                vec![form(&format!("{raw} 0 0 1 1 1"), "0 0 1 1")],
            ),
            (
                "1 0 0 1 1 1 cm /X Do".to_owned(),
                "/XObject << /X 5 0 R >>",
                vec![form("1 0 0 1 0 0", &format!("0 0 {raw} 1"))],
            ),
            (
                "BT /F 1 Tf 1 0 0 1 1 1 Tm (B) Tj ET".to_owned(),
                font,
                type3("1", &format!("{raw} 0 0 1 0 0")),
            ),
            (
                format!("BT /F 1 Tf {raw} 0 0 1 1 1 Tm (B) Tj ET"),
                font,
                type3("1", "1 0 0 1 0 0"),
            ),
            (
                format!("1 1 1 1 re W n BT /F 1 Tf {raw} 1 Td (B) Tj ET"),
                font,
                type3("1", "1 0 0 1 0 0"),
            ),
            (
                format!("1 1 1 1 re W n BT /F 1 Tf {raw} Tc 0 1 Td (AB) Tj ET"),
                font,
                type3("0", "1 0 0 1 0 0"),
            ),
            (
                format!("1 1 1 1 re W n BT /F 1 Tf {raw} Ts 1 0 Td (B) Tj ET"),
                font,
                type3("1", "1 0 0 1 0 0"),
            ),
            (
                format!("1 1 1 1 re W n BT /F 1000 Tf 0 1 Td [{rest} (B)] TJ ET"),
                font,
                type3("1", ".001 0 0 .001 0 0"),
            ),
            (
                "1 1 1 1 re W n BT /F 1 Tf 0 1 Td (AB) Tj ET".to_owned(),
                font,
                type3(raw, "1 0 0 1 0 0"),
            ),
        ]
    }

    #[test]
    fn source_decimal_pixels() {
        let cancel = AtomicBool::new(false);
        for (raw, alpha) in [
            ("0.49999999999999999", 127),
            ("0.5", 128),
            ("0.50000000000000001", 128),
            ("0.25", 64),
        ] {
            for (ops, resources, objects) in decimal_cases(raw) {
                let mut data = pdf_with_resources(&ops, 0, resources, &objects);
                if resources == "/ExtGState 5 0 R" {
                    let inline =
                        b"/ExtGState << /M << /BM /Multiply /ca .5 >> /A << /ca .5 /CA .5 >> >>";
                    let at = data
                        .windows(inline.len())
                        .position(|window| window == inline)
                        .unwrap();
                    data[at..at + inline.len()].fill(b' ');
                }
                let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
                let input = RenderScene::read(&mut doc, 0).unwrap();
                let pool = doc.resolver.pool();
                let page = certified(&input, settings(2, 2), &pool, &cancel);
                // 字寬表不保存超過 15 位的來源。此時拒絕，不退回 binary64。
                if ops.contains("(AB)") && !ops.contains("Tc") && raw.len() > 16 {
                    assert!(matches!(page, Err(Error::Unsupported)), "{ops}");
                    continue;
                }
                let page = page.unwrap_or_else(|error| panic!("{ops} {resources} {error:?}"));
                let mut out = Vec::new();
                page.rows(&pool, &cancel, |row| {
                    out.extend_from_slice(row);
                    Ok(())
                })
                .unwrap();
                assert_eq!(
                    out,
                    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, alpha, 0, 0, 0, 0],
                    "{raw} {ops} {resources}"
                );
            }
        }
    }

    #[test]
    fn numeric_sources_cover_scene_coordinates() {
        use crate::render::decimal::audit;
        let objects = [
            "<< /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-V /DescendantFonts [6 0 R] >>".to_owned(),
            "<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor << /FontFile2 7 0 R >> /DW 700.5 /DW2 [880.25 -100.125] /W2 [0 [-250.5 12.5 33.75]] >>".to_owned(),
            font_stream(include_bytes!("../tests/fixtures/p3-font/test.ttf"), ""),
        ];
        let content = ".3 w [.1 .2] .05 d q .8 .6 -.6 .8 .1 .7 cm 1.1 1.2 m 1.3 1.4 1.5 1.6 1.7 1.8 c \
            1.9 2.1 2.2 2.3 v 2.4 2.5 2.6 2.7 y 2.8 2.9 l h S 1.1 1.2 .3 .4 re f Q \
            1.05 1.15 m 2.9 1.2 l 2 2.8 l h W n \
            BT /F 1.7 Tf .13 Tc 85 Tz .4 TL .21 Ts .9 .1 -.1 .9 1.2 1.3 Tm <00010000> Tj \
            [<0001> -120.5 <0000>] TJ .1 .2 TD <0001> ' .01 .02 <0001> \" T* <0001> Tj ET";
        let bytes = pdf_with_resources(content, 0, "/Font << /F 5 0 R >>", &objects);
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&bytes, Limits::default(), &cancel).expect("PDF");
        let input = RenderScene::read(&mut doc, 0).expect("數值來源");
        let (scene, trace) = input.parts();
        let [nodes, _, records, charged, _] = trace.expect("運算圖").usage();
        assert_eq!(records, scene.events.len());
        assert!(nodes > 50 && charged > 0);
        let (missing, error) = audit(&input, [1191, 1684]).expect("逐事件比較");
        assert_eq!(missing, 0);
        // 兩者算式相同，只差各步驟的 binary64 捨入。
        assert!(error < 1e-9, "error={error}");

        // 追蹤只旁觀，不得改變 Scene。
        let plain = doc.read_scene(0).expect("一般讀取");
        assert_eq!(format!("{scene:?}"), format!("{plain:?}"));
    }

    #[test]
    fn decimal_page_limits() {
        let cancel = AtomicBool::new(false);
        let data = pdf("1 1 .49999999999999999 1 re f", 0);
        let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
        let pool = doc.resolver.pool();
        let input = RenderScene::read(&mut doc, 0).unwrap();
        let base = pool.usage().live;
        let mut limits = settings(2, 2);
        let used = certified(&input, limits, &pool, &cancel)
            .unwrap()
            .cost
            .total();
        limits.work = used - 1;
        assert!(matches!(
            certified(&input, limits, &pool, &cancel),
            Err(Error::Limit)
        ));
        limits.work = used;
        assert!(certified(&input, limits, &pool, &cancel).is_ok());
        limits.per_paint = 320;
        assert!(matches!(
            certified(&input, limits, &pool, &cancel),
            Err(Error::Limit)
        ));
        assert_eq!(pool.usage().live, base);
    }

    /// 以原始數值來源重放，失敗時只保留錯誤碼。
    fn certified(
        input: &crate::render::decimal::RenderScene,
        settings: replay::Settings,
        pool: &std::rc::Rc<crate::buffers::BufferPool>,
        cancel: &AtomicBool,
    ) -> crate::Result<replay::Canvas> {
        replay::render_scene(input, settings, pool, cancel).map_err(|failure| failure.code)
    }

    /// 實檔驗收預設走帶來源的正式流程。設定 `P3_BINARY64` 時改走舊流程以供比對。
    fn replay_real(
        input: &crate::render::decimal::RenderScene,
        settings: replay::Settings,
        pool: &std::rc::Rc<crate::buffers::BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<replay::Canvas, replay::Failure> {
        if std::env::var_os("P3_BINARY64").is_some() {
            replay::page_with_failure(input.parts().0, settings, pool, cancel)
        } else {
            replay::render_scene(input, settings, pool, cancel)
        }
    }

    fn ordered_real_inputs() -> Vec<std::path::PathBuf> {
        let location = std::env::var_os("P3_PDF_FIXTURES").expect("指定實檔資料夾");
        let mut inputs: Vec<_> = std::fs::read_dir(location)
            .expect("資料夾")
            .map(|entry| entry.expect("項目").path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
            })
            .collect();
        inputs.sort();
        assert_eq!(inputs.len(), 6, "P2 基準文件");
        inputs
    }

    #[test]
    #[ignore = "P3_PDF_FIXTURES 與 P3_OFFSET_DIR 指定唯讀輸入及空白輸出目錄"]
    fn real_offset_envelopes() {
        let inputs = ordered_real_inputs();
        let root = std::path::PathBuf::from(std::env::var_os("P3_OFFSET_DIR").expect("輸出目錄"));
        for (file, event) in [(1, 268), (2, 249), (3, 1), (5, 0)] {
            let data = std::fs::read(&inputs[file]).expect("讀取 PDF");
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).expect("實檔結構");
            let pool = doc.resolver.pool();
            let scene = doc.read_scene(0).expect("建立 Scene");
            let live = pool.usage().live;
            for size in [128, 512, 2048, 4096] {
                let dir = root.join(format!("{file}-{size}"));
                std::fs::create_dir(&dir).expect("獨立證據目錄");
                print!("file={file} event={event} size={size} ");
                let fill =
                    replay::inspect_glyph_fill(&scene, event, settings(size, size), &pool, &cancel)
                        .map(|_| ());
                print!("fill={fill:?} ");
                let local = replay::inspect_local(
                    &dir,
                    &scene,
                    event,
                    settings(size, size),
                    &pool,
                    &cancel,
                )
                .map(|map| {
                    let crate::content::Event::Text(text) = &scene.events[event] else {
                        panic!("文字事件")
                    };
                    write_geometry(
                        std::fs::File::create_new(dir.join("glyph.path")).expect("新檔"),
                        size,
                        text,
                        map,
                    );
                });
                print!("local={local:?} ");
                assert_eq!(pool.usage().live, live);
                replay::probe_offset(&scene, event, size, &dir, &pool, &cancel);
                assert_eq!(pool.usage().live, live);
            }
            drop(scene);
            assert_eq!(pool.usage().live, 0);
        }
    }

    #[test]
    #[ignore = "P3_PDF_FIXTURES 與 P3_OFFSET_DIR 指定唯讀輸入及空白輸出目錄"]
    fn real_indexed_paints() {
        let inputs = ordered_real_inputs();
        let root = std::path::PathBuf::from(std::env::var_os("P3_OFFSET_DIR").expect("輸出目錄"));
        for (file, event) in [(1, 268), (2, 249), (3, 1), (5, 0)] {
            let data = std::fs::read(&inputs[file]).expect("讀取 PDF");
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).expect("實檔結構");
            let pool = doc.resolver.pool();
            let scene = doc.read_scene(0).expect("建立 Scene");
            let live = pool.usage().live;
            for size in [128, 512, 2048, 4096] {
                let dir = root.join(format!("{file}-{size}"));
                std::fs::create_dir(&dir).expect("獨立證據目錄");
                print!("file={file} event={event} size={size} ");
                let local = replay::inspect_indexed(
                    &dir,
                    &scene,
                    event,
                    settings(size, size),
                    &pool,
                    &cancel,
                )
                .map(|map| {
                    let crate::content::Event::Text(text) = &scene.events[event] else {
                        panic!("文字事件")
                    };
                    write_geometry(
                        std::fs::File::create_new(dir.join("glyph.path")).expect("新檔"),
                        size,
                        text,
                        map,
                    );
                });
                println!("indexed={local:?}");
                assert_eq!(pool.usage().live, live);
                replay::probe_tree(&scene, event, size, &dir, &pool, &cancel);
                assert_eq!(pool.usage().live, live);
            }
            drop(scene);
            assert_eq!(pool.usage().live, 0);
        }
    }

    #[test]
    #[ignore = "P3_PDF_FIXTURES 指定唯讀輸入，C3 邊界積分成本"]
    fn real_green_events() {
        let inputs = ordered_real_inputs();
        let selection = std::env::var("P3_EXPOSED").unwrap_or_default();
        let cases = if selection == "priority" {
            [(5, 0), (3, 1), (1, 268)]
        } else {
            [(1, 268), (3, 1), (5, 0)]
        };
        for (file, event) in cases {
            for (w, h) in [
                (128, 128),
                (512, 512),
                (1191, 1684),
                (2048, 2048),
                (4096, 4096),
            ] {
                if let Ok(filter) = std::env::var("P3_SECTION_CASES") {
                    if !filter.split(',').any(|key| key == format!("{file}-{w}")) {
                        continue;
                    }
                }
                let priority = file != 1 && w == 4096;
                if (selection == "priority" && !priority) || (selection == "rest" && priority) {
                    continue;
                }
                let data = std::fs::read(&inputs[file]).expect("PDF");
                let cancel = AtomicBool::new(false);
                let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).expect("開啟");
                let pool = doc.resolver.pool();
                let input = RenderScene::read(&mut doc, 0).expect("Scene");
                let live = pool.usage().live;
                replay::green_event(&input, event, settings(w, h), &pool, &cancel);
                assert_eq!(pool.usage().live, live);
                drop(input);
                assert_eq!(pool.usage().live, 0);
            }
        }
    }

    #[test]
    #[ignore = "以 P3_PDF_FIXTURES 指定唯讀輸入，檢查規格 4.3 的頁寬兩倍輸出"]
    fn real_product_dimensions() {
        let cancel = AtomicBool::new(false);
        let mut total = 0;
        for (file, input) in ordered_real_inputs().iter().enumerate() {
            let data = std::fs::read(input).expect("PDF");
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).expect("開啟");
            let pool = doc.resolver.pool();
            for page in 0..doc.pages().len() {
                let input = RenderScene::read(&mut doc, page).expect("Scene");
                let scene = input.parts().0;
                let base = pool.usage().live;
                let g = scene.geometry;
                let [left, bottom, right, top] = g.visible;
                let mut dims = [(right - left) * g.unit, (top - bottom) * g.unit];
                if matches!(g.rotation, crate::Rotation::R90 | crate::Rotation::R270) {
                    dims.swap(0, 1);
                }
                let scale = (4096. / dims[0].max(dims[1])).min(2.);
                #[expect(
                    clippy::as_conversions,
                    clippy::cast_sign_loss,
                    clippy::cast_possible_truncation,
                    reason = "頁面尺寸驗證後限制於 1 至 4096"
                )]
                let [w, h] = dims.map(|x| (x * scale).round().clamp(1., 4096.) as usize);
                let started = Instant::now();
                let result = replay_real(&input, settings(w, h), &pool, &cancel).map(|canvas| {
                    assert_eq!(canvas.substitutions, scene.blank_substitutions().total);
                    print_charges(file, page, scene, &canvas);
                    let mut bytes = 0;
                    let mut artifact = std::env::var_os("P3_PRODUCT_OUTPUT").map(|dir| {
                        std::fs::File::create_new(
                            std::path::PathBuf::from(dir)
                                .join(format!("file-{file}-page-{page}.rgba")),
                        )
                        .expect("建立正式尺寸證據")
                    });
                    canvas
                        .rows(&pool, &cancel, |row| {
                            if let Some(file) = &mut artifact {
                                file.write_all(row).expect("輸出正式尺寸列");
                            }
                            bytes += row.len();
                            Ok(())
                        })
                        .expect("完整輸出");
                    assert_eq!(bytes, w * h * 4);
                    bytes
                });
                println!(
                    "product file={file} page={page} size={w}x{h} result={result:?} peak={} us={}",
                    pool.usage().peak,
                    started.elapsed().as_micros()
                );
                if let Err(e) = result {
                    if let Some(event) = e.event.and_then(|index| scene.events.get(index)) {
                        replay_event_details(event);
                    }
                }
                assert_eq!(pool.usage().live, base);
                drop(input);
                assert_eq!(pool.usage().live, 0);
                total += 1;
            }
        }
        assert_eq!(total, 10);
    }

    #[test]
    #[ignore = "以 P3_PDF_FIXTURES 指定本機唯讀 PDF 目錄"]
    fn real_document_replay_inventory() {
        let inputs = ordered_real_inputs();
        let output = std::env::var_os("P3_RGBA_OUTPUT").map(std::path::PathBuf::from);
        let probe = glyph_probe_location();
        let mut pages = 0;
        let mut scenes = 0;
        let mut complete = 0;
        for (file, path) in inputs.iter().enumerate() {
            println!(
                "file={file} input={:?}",
                path.file_name().expect("輸入檔名")
            );
            let data = std::fs::read(path).expect("讀取 PDF");
            let cancel = AtomicBool::new(false);
            let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).expect("實檔結構");
            let pool = doc.resolver.pool();
            for page in 0..doc.pages().len() {
                pages += 1;
                let started = Instant::now();
                let parsed = RenderScene::read(&mut doc, page);
                let scene_us = started.elapsed().as_micros();
                let render_us = match parsed {
                    Ok(input) => {
                        let scene = input.parts().0;
                        scenes += 1;
                        let before = pool.usage().live;
                        if let Some((dir, probe_file, probe_page, event)) = &probe {
                            if (*probe_file, *probe_page) == (file, page) {
                                write_glyph_probe(dir, scene, *event, &pool, &cancel);
                                assert_eq!(pool.usage().live, before);
                            }
                        }
                        let started = Instant::now();
                        let result = replay_real(&input, settings(128, 128), &pool, &cancel);
                        match result {
                            Ok(canvas) => {
                                assert_eq!(canvas.substitutions, scene.blank_substitutions().total);
                                print_charges(file, page, scene, &canvas);
                                let mut artifact = output.as_ref().map(|dir| {
                                    std::fs::OpenOptions::new()
                                        .create_new(true)
                                        .write(true)
                                        .open(dir.join(format!("file-{file}-page-{page}.rgba")))
                                        .expect("建立逐頁 RGBA8 證據")
                                });
                                let mut rows = 0;
                                canvas
                                    .rows(&pool, &cancel, |row| {
                                        assert_eq!(row.len(), 512);
                                        if let Some(file) = &mut artifact {
                                            file.write_all(row).expect("寫入 RGBA8 列");
                                        }
                                        rows += 1;
                                        Ok(())
                                    })
                                    .expect("完整實檔像素");
                                assert_eq!(rows, 128);
                                complete += 1;
                                println!(
                                    "file={file} page={page} scene={before} peak={} complete",
                                    pool.usage().peak
                                );
                            }
                            Err(error) => {
                                println!(
                                    "file={file} page={page} scene={before} peak={} event={:?} {:?}",
                                    pool.usage().peak,
                                    error.event,
                                    error.code
                                );
                                if let Some(event) = error.event.and_then(|i| scene.events.get(i)) {
                                    replay_event_details(event);
                                }
                            }
                        }
                        assert_eq!(pool.usage().live, before);
                        Some(started.elapsed().as_micros())
                    }
                    Err(error) => {
                        println!("file={file} page={page} parse={:?}", error.code);
                        None
                    }
                };
                println!(
                    "file={file} page={page} scene_us={scene_us} render_us={render_us:?} live_after_scene={}",
                    pool.usage().live
                );
            }
            drop(doc);
            assert_eq!(pool.usage().live, 0, "實檔池最終歸還");
        }
        assert_eq!(pages, 10, "P2 基準頁數");
        println!(
            "real_files={} pages={pages} scenes={scenes} complete={complete}",
            inputs.len()
        );
    }

    fn print_charges(
        file: usize,
        page: usize,
        scene: &crate::content::Scene,
        canvas: &replay::Canvas,
    ) {
        println!(
            "charges file={file} page={page} events={} substitutions={} rechecks={} total={} {:?}",
            scene.events.len(),
            canvas.substitutions,
            canvas.rechecks,
            canvas.cost.total(),
            canvas.cost
        );
    }

    fn glyph_probe_location() -> Option<(std::path::PathBuf, usize, usize, usize)> {
        std::env::var_os("P3_GLYPH_PROBE").map(|dir| {
            let location = std::env::var("P3_GLYPH_INDEX").expect("指定檔案、頁、事件索引");
            let index = location
                .split(',')
                .map(|i| i.parse::<usize>().expect("索引是整數"))
                .collect::<Vec<_>>();
            let [file, page, event]: [usize; 3] = index.try_into().expect("三個索引");
            (std::path::PathBuf::from(dir), file, page, event)
        })
    }

    fn write_glyph_probe(
        dir: &std::path::Path,
        scene: &crate::content::Scene,
        index: usize,
        pool: &std::rc::Rc<crate::buffers::BufferPool>,
        cancel: &AtomicBool,
    ) {
        use crate::content::Event;

        let Some(Event::Text(text)) = scene.events.get(index) else {
            panic!("探針須指定文字事件");
        };
        let start = Instant::now();
        let (mask, map) =
            replay::inspect_glyph_fill(scene, index, settings(128, 128), pool, cancel)
                .expect("字形覆蓋");
        println!(
            "glyph_probe event={index} elapsed_us={} live={} peak={}",
            start.elapsed().as_micros(),
            pool.usage().live,
            pool.usage().peak
        );
        let create = |name| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dir.join(name))
                .expect("建立字形參考資料")
        };
        create("glyph.a8").write_all(&mask).expect("儲存遮罩");
        write_geometry(create("glyph.path"), 128, text, map);
    }

    fn write_geometry(
        mut geometry: std::fs::File,
        size: usize,
        text: &crate::content::Text,
        map: crate::content::Matrix,
    ) {
        use crate::content::PathSegment;
        writeln!(geometry, "{size} {size}").expect("畫布尺寸");
        let output_point = |out: &mut std::fs::File, [x, y]: [f64; 2]| {
            write!(out, " {x:.17e} {y:.17e}").expect("輸出裝置座標");
        };
        if let Some([l, b, r, t]) = text.clip {
            write!(geometry, "R").expect("寫入矩形標記");
            for p in [[l, b], [r, t]] {
                output_point(&mut geometry, map.point(p).expect("映射矩形"));
            }
            writeln!(geometry).expect("矩形列結束");
        }
        let outline = text.outline.as_ref().expect("已取得輪廓");
        for segment in outline.segments() {
            let (kind, points) = match segment {
                PathSegment::Move(p) => ("M", std::slice::from_ref(p)),
                PathSegment::Line(p) => ("L", std::slice::from_ref(p)),
                PathSegment::Cubic(p) => ("C", p.as_slice()),
                PathSegment::Close => ("Z", &[][..]),
            };
            write!(geometry, "{kind}").expect("輪廓指令");
            for &point in points {
                let page = text.glyph_transform.point(point).expect("映射字形輪廓");
                output_point(&mut geometry, map.point(page).expect("映射裝置座標"));
            }
            writeln!(geometry).expect("輪廓列結束");
        }
    }

    fn replay_event_details(event: &crate::content::Event) {
        use crate::content::{Event, PathSegment};
        match event {
            Event::Shade(_) | Event::Tile(_) | Event::Group(_) | Event::Hidden(_) => {
                println!("{event:?}");
            }
            Event::Path(path) => {
                let cubics = path
                    .segments
                    .iter()
                    .filter(|segment| matches!(segment, PathSegment::Cubic(_)))
                    .count();
                println!(
                    "path source={:?} points={:?} cubics={cubics} fill={:?} stroke={:?} ctm={:?} width={} cap={} join={} miter={} dash={:?} phase={} clip={:?}/{:?} alpha={}/{} blend={:?}",
                    path.source,
                    path.segments,
                    path.fill,
                    path.stroke,
                    path.stroke_ctm,
                    path.line_width,
                    path.line_cap,
                    path.line_join,
                    path.miter_limit,
                    path.dash,
                    path.dash_phase,
                    path.clip,
                    path.clip_id,
                    path.fill_alpha,
                    path.stroke_alpha,
                    path.blend_mode,
                );
            }
            Event::Text(text) => {
                let glyph = text.outline.as_ref().map(|outline| {
                    let segments = outline.segments();
                    let cubics = segments
                        .iter()
                        .filter(|s| matches!(s, PathSegment::Cubic(_)));
                    (outline.gid, segments.len(), cubics.count())
                });
                println!(
                    "text source={:?} font={:?} cid={:?} glyph={glyph:?} char_proc={} mode={} size={} matrix={:?} glyph_matrix={:?} stroke={:?} clip={:?}/{:?} alpha={}/{} blend={:?}",
                    text.cluster.source,
                    String::from_utf8_lossy(&text.font),
                    text.cluster.cid,
                    text.char_proc,
                    text.mode,
                    text.font_size,
                    text.transform,
                    text.glyph_transform,
                    text.stroke_style,
                    text.clip,
                    text.clip_id,
                    text.fill_alpha,
                    text.stroke_alpha,
                    text.blend_mode,
                );
            }
            Event::TextClip(clip) => println!("text_clip glyphs={}", clip.glyph_events().len()),
            Event::Image(image) => println!("image source={:?}", image.source),
        }
    }
}
