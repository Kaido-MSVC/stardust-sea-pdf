//! 從 Catalog 建立頁面索引，並依 PDF 陣列順序提供內容串流。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::ManagedVec;
use crate::content::{Interpreter, Scene};
use crate::filters::Decoded;
use crate::syntax::object::{Dict, Value, field, push, required};
use crate::syntax::resolver::Resolver;
use crate::syntax::xref::MAX_ENTRIES;
use crate::syntax::{self, FileStructure, ObjectRef, StructureError};
use crate::{BufferUsage, Error, Geometry, Limits, Result, Rotation};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Header,
    Xref,
    PageTree,
    Contents,
}

#[derive(Debug)]
pub struct ReadError {
    pub stage: Stage,
    pub code: Error,
    pub page_index: Option<usize>,
    pub object: Option<ObjectRef>,
    pub offset: Option<usize>,
    header: Option<StructureError>,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(header) = self.header {
            return write!(f, "{header}");
        }
        let reason = match self.code {
            Error::Password => "PDF 已加密",
            Error::Cancelled => "已取消",
            Error::Malformed => "PDF 結構或串流無效",
            Error::Unsupported => "PDF 使用未支援的功能",
            Error::Limit => "超出解析資源上限",
            Error::Render => "無法繪製頁面",
            Error::InvalidGeometry => "PDF 頁框或座標無效",
            Error::Allocation(_) => "JPEG 配置失敗",
            Error::PageIndex => "頁面索引無效",
        };
        write!(f, "{reason}（{:?}/{:?}", self.stage, self.code)?;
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

#[derive(Debug)]
pub struct PageSpec {
    pub object: ObjectRef,
    pub media_box: [f64; 4],
    pub crop_box: [f64; 4],
    pub geometry: Geometry,
    resources: Option<Resources>,
    contents: Vec<ObjectRef>,
    contents_visited: bool,
}

impl PageSpec {
    pub fn resource_count(&self) -> usize {
        self.resources
            .as_ref()
            .and_then(|resources| resources.dict().ok())
            .map_or(0, Dict::len)
    }

    pub fn contents(&self) -> &[ObjectRef] {
        &self.contents
    }
}

#[derive(Debug)]
pub struct PdfDocument<'a> {
    structure: FileStructure,
    resolver: Resolver<'a>,
    pages: Vec<PageSpec>,
    shared_contents: HashMap<ObjectRef, SharedContent<'a>>,
    cached_content_bytes: usize,
    limits: Limits,
}

#[derive(Debug, Default)]
struct SharedContent<'a> {
    remaining: usize,
    decoded: Option<(ObjectRef, Decoded<'a>)>,
}

impl<'a> PdfDocument<'a> {
    /// 讀取有效的物件索引與頁樹，保留頁面順序、繼承資料及內容串流參照。
    ///
    /// # Errors
    ///
    /// 格式無效、加密、超限、已取消或遇到必要且未支援的格式。
    pub fn open(
        input: &'a [u8],
        limits: Limits,
        cancel: &'a AtomicBool,
    ) -> std::result::Result<Self, ReadError> {
        let structure = syntax::inspect(input, limits, cancel).map_err(|header| ReadError {
            stage: Stage::Header,
            code: match header {
                StructureError::Cancelled => Error::Cancelled,
                StructureError::InputLimit { .. } => Error::Limit,
                _ => Error::Malformed,
            },
            page_index: None,
            object: None,
            offset: None,
            header: Some(header),
        })?;
        let resolver =
            Resolver::new(input, structure.startxref, limits, cancel).map_err(|code| {
                ReadError {
                    stage: Stage::Xref,
                    code,
                    page_index: None,
                    object: None,
                    offset: Some(structure.startxref),
                    header: None,
                }
            })?;
        let mut tree = PageTree {
            resolver,
            pages: Vec::new(),
            content_refs_left: MAX_ENTRIES,
            visited: HashSet::new(),
            limits,
        };
        let root = tree.resolver.root();
        let pages = tree.catalog(root).map_err(|code| tree.error(root, code))?;
        tree.walk(pages, None, &Inherited::default(), 0)?;
        if tree.pages.is_empty() {
            return Err(tree.error(pages, Error::Malformed));
        }
        let mut shared_contents = HashMap::<_, SharedContent<'a>>::new();
        for &id in tree.pages.iter().flat_map(|page| &page.contents) {
            shared_contents
                .try_reserve(1)
                .map_err(|_| tree.error(id, Error::Limit))?;
            shared_contents.entry(id).or_default().remaining += 1;
        }
        shared_contents.retain(|_, stream| stream.remaining > 1);
        Ok(Self {
            structure,
            resolver: tree.resolver,
            pages: tree.pages,
            shared_contents,
            cached_content_bytes: 0,
            limits,
        })
    }

    pub fn structure(&self) -> FileStructure {
        self.structure
    }

    pub fn pages(&self) -> &[PageSpec] {
        &self.pages
    }

    /// 解譯頁面內容並保留繪製順序與來源證據。
    ///
    /// # Errors
    ///
    /// 取消、內容錯誤、不支援、資源超限或頁面索引錯誤。
    pub fn read_scene(&mut self, index: usize) -> std::result::Result<Scene, ReadError> {
        let error = |code, object, offset| ReadError {
            stage: Stage::Contents,
            code,
            page_index: Some(index),
            object,
            offset,
            header: None,
        };
        let mut data = ManagedVec::new(&self.resolver.pool());
        let mut spans = ManagedVec::new(&self.resolver.pool());
        self.try_visit_page_contents(index, |object, _, bytes| {
            if !bytes.is_empty() {
                spans.push((data.len(), object))?;
                let needed = data.len().checked_add(bytes.len()).ok_or(Error::Limit)?;
                data.grow_to(needed, data.capacity().saturating_mul(2))?;
                data.extend_from_slice(bytes)?;
            }
            Ok(())
        })?;
        let page = &self.pages[index];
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
        interpreter
            .read(&data, &spans, resources, page.geometry)
            .map_err(|code| {
                let (object, offset) = interpreter
                    .current
                    .map_or((page.object, None), |(object, offset)| {
                        (object, Some(offset))
                    });
                error(code, Some(object), offset)
            })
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
        let error = |code, object, offset| ReadError {
            stage: Stage::Contents,
            code,
            page_index: Some(index),
            object,
            offset,
            header: None,
        };
        let page = self
            .pages
            .get_mut(index)
            .ok_or_else(|| error(Error::PageIndex, None, None))?;
        self.resolver
            .check_cancel()
            .map_err(|code| error(code, Some(page.object), None))?;
        for &id in &page.contents {
            let failure = |code, object, offset| error(code, Some(object), offset);
            self.resolver
                .check_cancel()
                .map_err(|code| failure(code, id, self.resolver.offset(id)))?;
            let shared = self.shared_contents.get_mut(&id);
            if let Some((object, bytes)) =
                shared.as_ref().and_then(|stream| stream.decoded.as_ref())
            {
                let offset = self.resolver.offset(*object);
                visit(*object, offset, bytes).map_err(|code| failure(code, *object, offset))?;
                continue;
            }
            let object = self
                .resolver
                .dereference(id)
                .map_err(|code| failure(code, id, self.resolver.offset(id)))?;
            let offset = self.resolver.offset(object.id);
            let bytes = self
                .resolver
                .decode(&object)
                .map_err(|code| failure(code, object.id, offset))?;
            let charged = bytes.charged();
            let cache_limit = self.resolver.buffer_usage().limit / 4;
            if let Some(stream) =
                shared.filter(|_| charged <= cache_limit.saturating_sub(self.cached_content_bytes))
            {
                self.cached_content_bytes += charged;
                let entry = stream.decoded.insert((object.id, bytes));
                visit(object.id, offset, &entry.1)
                    .map_err(|code| failure(code, object.id, offset))?;
            } else {
                visit(object.id, offset, &bytes)
                    .map_err(|code| failure(code, object.id, offset))?;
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
        Ok(())
    }
}

#[derive(Debug, Default, Clone)]
struct Inherited {
    media: Option<[f64; 4]>,
    crop: Option<[f64; 4]>,
    rotate: Option<Rotation>,
    resources: Option<Resources>,
}

struct PageTree<'a> {
    resolver: Resolver<'a>,
    pages: Vec<PageSpec>,
    visited: HashSet<ObjectRef>,
    content_refs_left: usize,
    limits: Limits,
}

impl PageTree<'_> {
    fn error(&self, id: ObjectRef, code: Error) -> ReadError {
        ReadError {
            stage: Stage::PageTree,
            code,
            page_index: None,
            object: Some(id),
            offset: self.resolver.offset(id),
            header: None,
        }
    }

    fn catalog(&mut self, id: ObjectRef) -> Result<ObjectRef> {
        let catalog = self.resolver.dereference(id)?;
        let dict = catalog.value.dict()?;
        if catalog.has_stream() || required(dict, b"Type")?.name()? != b"Catalog" {
            return Err(Error::Malformed);
        }
        required(dict, b"Pages")?.reference()
    }

    fn walk(
        &mut self,
        id: ObjectRef,
        parent: Option<ObjectRef>,
        inherited: &Inherited,
        depth: usize,
    ) -> std::result::Result<(), ReadError> {
        let (owner, fields) = self
            .node(id, parent, inherited, depth)
            .map_err(|code| self.error(id, code))?;
        let dict = owner.dict().map_err(|code| self.error(id, code))?;
        match required(dict, b"Type").and_then(Value::name) {
            Ok(b"Pages") => self.branch(id, dict, &fields, depth),
            Ok(b"Page") if parent.is_some() => self.leaf(id, dict, fields).map_err(|code| {
                let mut error = self.error(id, code);
                error.page_index = Some(self.pages.len());
                error
            }),
            _ => Err(self.error(id, Error::Malformed)),
        }
    }

    fn node(
        &mut self,
        id: ObjectRef,
        parent: Option<ObjectRef>,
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
        if node.has_stream() || field(dict, b"Parent").map(Value::reference).transpose()? != parent
        {
            return Err(Error::Malformed);
        }
        let fields = self.inherit(&node.value, dict, inherited)?;
        Ok((node.value, fields))
    }

    fn branch(
        &mut self,
        id: ObjectRef,
        dict: &Dict,
        fields: &Inherited,
        depth: usize,
    ) -> std::result::Result<(), ReadError> {
        let (count, kids) = self
            .branch_values(dict)
            .map_err(|code| self.error(id, code))?;
        if count > self.limits.pages.min(4096) {
            return Err(self.error(id, Error::Limit));
        }
        let kids = kids
            .as_deref()
            .or_else(|| dict.get(b"Kids".as_slice()))
            .ok_or_else(|| self.error(id, Error::Malformed))?;
        let start = self.pages.len();
        for child in kids.array().map_err(|code| self.error(id, code))? {
            let child = child.reference().map_err(|code| self.error(id, code))?;
            self.walk(child, Some(id), fields, depth + 1)?;
        }
        if self.pages.len() - start != count {
            return Err(self.error(id, Error::Malformed));
        }
        Ok(())
    }

    fn branch_values(&mut self, dict: &Dict) -> Result<(usize, Option<Rc<Value>>)> {
        let count = self
            .field_with(dict, b"Count", Value::unsigned)?
            .ok_or(Error::Malformed)?;
        let kids = self.resolver.direct_value(required(dict, b"Kids")?)?;
        Ok((count, kids))
    }

    fn leaf(&mut self, id: ObjectRef, dict: &Dict, fields: Inherited) -> Result<()> {
        if self.pages.len() >= self.limits.pages.min(4096) {
            return Err(Error::Limit);
        }
        let media_box = fields.media.ok_or(Error::Malformed)?;
        let crop_box = fields.crop.unwrap_or(media_box);
        let geometry = Geometry {
            visible: [
                media_box[0].max(crop_box[0]),
                media_box[1].max(crop_box[1]),
                media_box[2].min(crop_box[2]),
                media_box[3].min(crop_box[3]),
            ],
            unit: self
                .field_with(dict, b"UserUnit", Value::number)?
                .unwrap_or(1.0),
            rotation: fields.rotate.unwrap_or(Rotation::R0),
        };
        geometry.display([geometry.visible[0], geometry.visible[1]])?;
        let contents = self.contents(dict)?;
        push(
            &mut self.pages,
            PageSpec {
                object: id,
                media_box,
                crop_box,
                geometry,
                resources: fields.resources,
                contents,
                contents_visited: false,
            },
        )
    }

    fn contents(&mut self, dict: &Dict) -> Result<Vec<ObjectRef>> {
        let mut contents = Vec::new();
        let Some(value) = field(dict, b"Contents") else {
            return Ok(contents);
        };
        let resolved = if let Value::Ref(id) = value {
            let object = self.resolver.dereference(*id)?;
            if object.has_stream() {
                self.charge_content_refs(1)?;
                push(&mut contents, *id)?;
                return Ok(contents);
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
                    push(&mut contents, value.reference()?)?;
                }
            }
        }
        Ok(contents)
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
        owner: &Rc<Value>,
        dict: &Dict,
        previous: &Inherited,
    ) -> Result<Inherited> {
        let media = self.field_box(dict, b"MediaBox")?.or(previous.media);
        let crop = self.field_box(dict, b"CropBox")?.or(previous.crop);
        let rotate = self
            .field_with(dict, b"Rotate", rotation)?
            .or(previous.rotate);
        let resources = match field(dict, b"Resources") {
            Some(value) => {
                let resources = match self.resolver.direct_value(value)? {
                    Some(value) => Resources::Indirect(value),
                    None => Resources::Direct(Rc::clone(owner)),
                };
                resources.dict()?;
                Some(resources)
            }
            None => previous.resources.clone(),
        };
        Ok(Inherited {
            media,
            crop,
            rotate,
            resources,
        })
    }

    fn field_box(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<[f64; 4]>> {
        let Some(value) = field(dict, key) else {
            return Ok(None);
        };
        let resolved = self.resolver.direct_value(value)?;
        let [a, b, c, d] = resolved.as_deref().unwrap_or(value).array()? else {
            return Err(Error::Malformed);
        };
        let [x0, y0, x1, y1] = [a, b, c, d].map(|value| {
            self.resolver
                .direct_value(value)
                .and_then(|direct| direct.as_deref().unwrap_or(value).number())
        });
        let (x0, y0, x1, y1) = (x0?, y0?, x1?, y1?);
        Ok(Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]))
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

fn rotation(value: &Value) -> Result<Rotation> {
    match value.int()?.rem_euclid(360) {
        0 => Ok(Rotation::R0),
        90 => Ok(Rotation::R90),
        180 => Ok(Rotation::R180),
        270 => Ok(Rotation::R270),
        _ => Err(Error::InvalidGeometry),
    }
}
