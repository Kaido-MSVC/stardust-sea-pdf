//! 有效物件定位、間接長度及物件串流。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::is_pdf_whitespace;
use super::object::{
    Dict, MAX_TOKENS, Meter, ObjectRef, Parser, Value, cancelled, digits, field, push, required,
    stream_bytes,
};
use super::rebuild::{self, Found};
use super::security::{Cipher, Method, Usage};
use super::xref::{Entry, MAX_ENTRIES, Xref};
use crate::buffers::{BufferPool, BufferUsage, ManagedVec};
use crate::content::FontStyle;
use crate::content::Layers;
use crate::filters::Decoded;
use crate::font::cmaps::Library;
use crate::font::installed::{self, InstalledFonts};
use crate::password::{Access, Password};
use crate::{Budget, Error, Limits, Result, filters, jpx};

const MAX_CACHED_STREAM_BYTES: usize = 64 << 20;
/// 解開一個陣列內的間接元素時，最多複製的項目與字串位元組數。
const MAX_SETTLED: usize = 1 << 20;
/// 一份文件尋找 `endstream` 時，最多掃描的位元組數。
const MAX_SEARCH: usize = 2 << 30;
/// 一份文件復原串流時，試解壓縮的輸入與輸出合計上限。
const MAX_REPAIR: usize = 256 << 20;

#[derive(Debug, Clone)]
pub(crate) struct Object<'a> {
    pub(crate) id: ObjectRef,
    pub(crate) value: Rc<Value>,
    raw: Option<&'a [u8]>,
}

impl Object<'_> {
    pub(crate) fn has_stream(&self) -> bool {
        self.raw.is_some()
    }

    /// 串流在檔案內的資料，沒有解密，也沒有套用濾鏡。
    pub(crate) fn raw(&self) -> Option<&[u8]> {
        self.raw
    }
}

#[derive(Debug)]
struct ObjectStream<'a> {
    bytes: Decoded<'a>,
    slots: ManagedVec<(u32, usize)>,
}

#[derive(Debug)]
pub(crate) struct Resolver<'a> {
    input: &'a [u8],
    /// `input` 在原始檔案中的起點。標頭之前有多餘位元組時不為零。
    pub(crate) base: usize,
    xref: Xref,
    meter: Meter<'a>,
    budget: Budget,
    pool: Rc<BufferPool>,
    active: Vec<ObjectRef>,
    decoding: Vec<u32>,
    objects: HashMap<ObjectRef, Object<'a>>,
    streams: HashMap<u32, ObjectStream<'a>>,
    cached_bytes: usize,
    slots_left: usize,
    depth: usize,
    /// 最近一次拒絕的功能名稱，供錯誤訊息使用。
    feature: RefCell<Option<String>>,
    /// 有串流因資料損壞而只解出一部分。
    partial: Cell<bool>,
    /// 未嵌入字型的替代來源。沒有啟用時為 `None`。
    installed: Option<Arc<InstalledFonts>>,
    font_files: installed::Files,
    /// 已解開的預先定義 `CMap` 與字集對照。
    cmaps: Rc<Library>,
    /// 首次用到圖層時讀入的預設狀態。
    pub(crate) layers: Option<Rc<Layers>>,
    /// 由物件標頭重建索引時的串流終點。正常開啟的文件為 `None`。
    rebuilt: Option<Rebuilt>,
    /// 索引指向的位置不是該物件。
    misplaced: bool,
    /// 還能用於尋找 `endstream` 的位元組數。
    search: usize,
    /// 由此位置起已沒有 `endstream`。
    endless: usize,
    /// 加密文件的金鑰。未加密時為 `None`。
    cipher: Option<Rc<Cipher>>,
    /// 加密字典本身的物件。其中的字串沒有加密。
    pub(crate) encryption: Option<ObjectRef>,
    /// 物件串流的快取已滿時清空，而不是失敗。只用於逐一寫出物件。
    recycles: bool,
}

/// 整份文件累計的額度，用完後就不能再讀取。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Totals {
    /// 讀取與解碼的位元組數。
    pub(crate) left: u64,
    /// 尋找 `endstream` 的位元組數。
    pub(crate) search: usize,
    /// 復原串流的工作量。
    pub(crate) repair: usize,
}

impl Totals {
    /// 逐項計算。
    fn with(
        self,
        other: Self,
        large: fn(u64, u64) -> u64,
        small: fn(usize, usize) -> usize,
    ) -> Self {
        Self {
            left: large(self.left, other.left),
            search: small(self.search, other.search),
            repair: small(self.repair, other.repair),
        }
    }

    fn plus(self, other: Self) -> Self {
        self.with(other, u64::saturating_add, usize::saturating_add)
    }

    fn minus(self, other: Self) -> Self {
        self.with(other, u64::saturating_sub, usize::saturating_sub)
    }

    fn max(self, other: Self) -> Self {
        self.with(other, u64::max, usize::max)
    }
}

/// 另外計算用量期間，暫時保存的狀態。
#[derive(Debug)]
pub(crate) struct Aside<'a> {
    objects: HashMap<ObjectRef, Object<'a>>,
    recycles: bool,
    /// 語法用量。
    usage: [usize; 2],
    totals: Totals,
}

/// 重建索引的文件才需要的資料。
#[derive(Debug)]
struct Rebuilt {
    /// 物件標頭位移與 `endstream` 的位置。
    ends: HashMap<usize, usize>,
    /// 還能用於復原串流的工作量，單位為位元組。
    work: usize,
}

/// 物件在索引中的狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presence {
    Listed,
    /// 已釋放，或只有其他世代。
    Freed,
    Unlisted,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(
        input: &'a [u8],
        start: usize,
        limits: Limits,
        cancel: &'a AtomicBool,
        password: Option<&Password>,
    ) -> Result<Self> {
        let mut resolver = Self::with(input, limits, cancel, |meter, budget, pool| {
            Xref::read(input, start, meter, budget, pool)
        })?;
        if let Some((value, id)) = resolver.xref.encryption.take() {
            // 此時還沒有金鑰，因此加密字典本身的字串保持原樣。
            let object = resolver.direct_value(&value)?;
            let dict = object.as_deref().unwrap_or(&value).dict()?;
            let cipher = Cipher::open(dict, &id, password, |value| resolver.direct_value(value))?;
            resolver.cipher = Some(Rc::new(cipher));
            resolver.encryption = value.reference().ok();
        }
        Ok(resolver)
    }

    /// 文件以哪一種密碼開啟。
    pub(crate) fn access(&self) -> Access {
        self.cipher
            .as_ref()
            .map_or(Access::Unencrypted, |cipher| cipher.access())
    }

    /// 以使用者密碼開啟，而且檔案設有限制。
    pub(crate) fn is_restricted(&self) -> bool {
        self.cipher
            .as_ref()
            .is_some_and(|cipher| cipher.access() == Access::User && cipher.is_restricted())
    }

    /// 目前的開啟方式仍受限制，不論使用哪一種密碼。權限設定互相矛盾時視為有限制。
    pub(crate) fn has_restrictions(&self) -> bool {
        self.cipher
            .as_ref()
            .is_some_and(|cipher| cipher.is_restricted() || !cipher.is_confirmed())
    }

    /// 附件的加密方式與其他串流不同。
    pub(crate) fn separates_attachments(&self) -> bool {
        self.cipher
            .as_ref()
            .is_some_and(|cipher| cipher.separates_attachments())
    }

    /// 可以輸出能複製的內容。未加密的文件一律允許。
    pub(crate) fn allows_copying(&self) -> bool {
        self.cipher
            .as_ref()
            .is_none_or(|cipher| cipher.allows_copying())
    }

    /// 權限設定沒有互相矛盾。未加密的文件一律相符。
    pub(crate) fn has_confirmed_permissions(&self) -> bool {
        self.cipher
            .as_ref()
            .is_none_or(|cipher| cipher.is_confirmed())
    }

    /// 不使用交叉引用，由檔案內的物件標頭建立索引。
    pub(crate) fn rebuild(input: &'a [u8], limits: Limits, cancel: &'a AtomicBool) -> Result<Self> {
        let mut found = Found::default();
        let mut resolver = Self::with(input, limits, cancel, |meter, _, _| {
            found = rebuild::scan(input, meter)?;
            Ok(Xref {
                entries: std::mem::take(&mut found.entries),
                root: *found.roots.last().ok_or(Error::Malformed)?,
                encryption: None,
                info: None,
                id: None,
            })
        })?;
        resolver.rebuilt = Some(Rebuilt {
            ends: found.ends,
            work: MAX_REPAIR,
        });
        for (offset, number) in found.containers {
            resolver.adopt(offset, number)?;
        }
        let known = |id: &&ObjectRef| resolver.xref.entries.contains_key(&id.number);
        resolver.xref.root = *found.roots.iter().rfind(known).ok_or(Error::Malformed)?;
        Ok(resolver)
    }

    /// 登錄物件串流內的物件。位於 `offset` 之後的同編號物件較新，不取代。
    fn adopt(&mut self, offset: usize, number: u32) -> Result<()> {
        let at = |entry: Option<&Entry>| match entry {
            Some(Entry::Direct { offset, .. }) => Some(*offset),
            _ => None,
        };
        // 已被同編號的物件取代。
        if at(self.xref.entries.get(&number)) != Some(offset) {
            return Ok(());
        }
        if !self.streams.contains_key(&number) {
            match self.load_stream(number) {
                Err(code @ (Error::Cancelled | Error::Limit)) => return Err(code),
                // 無法讀取的物件串流不提供物件，用到時會回報缺少物件。
                Err(_) => return Ok(()),
                Ok(()) => {}
            }
        }
        let Some(container) = self.streams.get(&number) else {
            return Ok(());
        };
        for (index, &(inner, _)) in container.slots.iter().enumerate() {
            if inner == number || at(self.xref.entries.get(&inner)) > Some(offset) {
                continue;
            }
            self.xref.entries.try_reserve(1).map_err(|_| Error::Limit)?;
            let entry = Entry::Compressed {
                stream: number,
                index,
            };
            self.xref.entries.insert(inner, entry);
        }
        Ok(())
    }

    fn with(
        input: &'a [u8],
        mut limits: Limits,
        cancel: &'a AtomicBool,
        read: impl FnOnce(&mut Meter<'_>, &mut Budget, &Rc<BufferPool>) -> Result<Xref>,
    ) -> Result<Self> {
        let depth = limits.ref_depth.min(64);
        limits.stream = limits.stream.min(128 << 20);
        limits.expanded = limits.expanded.min(512 << 20);
        let mut meter = Meter::new(cancel, depth);
        let mut budget = Budget::for_input(limits, input.len());
        let pool = BufferPool::new(limits.buffers);
        let cmaps = Library::new(&pool);
        let xref = read(&mut meter, &mut budget, &pool)?;
        Ok(Self {
            input,
            base: 0,
            xref,
            meter: meter.retaining(&pool),
            budget,
            pool,
            active: Vec::new(),
            decoding: Vec::new(),
            objects: HashMap::new(),
            streams: HashMap::new(),
            cached_bytes: 0,
            slots_left: MAX_ENTRIES,
            depth,
            feature: RefCell::default(),
            partial: Cell::new(false),
            installed: None,
            font_files: HashMap::new(),
            cmaps,
            layers: None,
            rebuilt: None,
            misplaced: false,
            search: MAX_SEARCH,
            endless: usize::MAX,
            cipher: None,
            encryption: None,
            recycles: false,
        })
    }

    /// 索引由物件標頭重建。
    pub(crate) fn is_rebuilt(&self) -> bool {
        self.rebuilt.is_some()
    }

    /// 曾依索引讀取物件，但該位置不是那個物件。
    pub(crate) fn is_misplaced(&self) -> bool {
        self.misplaced
    }

    pub(crate) fn use_installed_fonts(&mut self, fonts: Arc<InstalledFonts>) {
        self.installed = Some(fonts);
        self.font_files.clear();
    }

    pub(crate) fn cmaps(&self) -> Rc<Library> {
        Rc::clone(&self.cmaps)
    }

    pub(crate) fn uses_installed_fonts(&self) -> bool {
        self.installed.is_some()
    }

    /// 依 PDF 的字型名稱讀入已安裝的字型。
    pub(crate) fn installed_font(
        &mut self,
        name: &[u8],
        declared: FontStyle,
    ) -> Result<Option<installed::Loaded>> {
        let Some(fonts) = &self.installed else {
            return Ok(None);
        };
        match fonts.load(
            name,
            declared,
            &mut self.font_files,
            &self.pool,
            self.meter.cancel,
        ) {
            Err(Error::Render) => {
                Err(self.unsupported(format!("無法讀取的已安裝字型 {}", printable(name))))
            }
            loaded => loaded,
        }
    }

    /// 記下未支援的功能名稱，並回傳對應的錯誤。
    pub(crate) fn unsupported(&self, feature: impl Into<String>) -> Error {
        self.feature.replace(Some(feature.into()));
        Error::Unsupported
    }

    /// 以 PDF 名稱說明未支援的功能。
    pub(crate) fn unsupported_name(&self, kind: &str, name: &[u8]) -> Error {
        self.unsupported(format!("{kind} {}", printable(name)))
    }

    /// 上次取用後是否有解碼不完整的串流。
    pub(crate) fn take_partial(&self) -> bool {
        self.partial.take()
    }

    /// 記下有資料遺漏的串流。
    pub(crate) fn note_partial(&self) {
        self.partial.set(true);
    }

    pub(crate) fn take_feature(&self) -> Option<String> {
        self.feature.take()
    }

    pub(crate) fn root(&self) -> ObjectRef {
        self.xref.root
    }

    pub(crate) fn info(&self) -> Option<&Value> {
        self.xref.info.as_ref()
    }

    pub(crate) fn file_id(&self) -> Option<&[Vec<u8>; 2]> {
        self.xref.id.as_ref()
    }

    /// 索引列出的物件數。
    pub(crate) fn listed(&self) -> usize {
        let entries = self.xref.entries.values();
        entries
            .filter(|entry| !matches!(entry, Entry::Absent))
            .count()
    }

    /// 存放這個物件的物件串流。
    pub(crate) fn container(&self, id: ObjectRef) -> Option<u32> {
        match self.xref.entries.get(&id.number) {
            Some(Entry::Compressed { stream, .. }) => Some(*stream),
            _ => None,
        }
    }

    /// 開始處理下一個物件：釋放已讀取的物件，並重新計算語法與解碼的用量。
    ///
    /// 整份文件的解碼總量仍然累計。只用於處理完即捨棄的文件。
    pub(crate) fn next_object(&mut self) {
        self.recycles = true;
        // 清空既有的表仍要走訪全部容量，因此換成新的。
        self.objects = HashMap::new();
        self.meter.renew();
        self.next_page();
    }

    /// 執行與頁面內容無關的讀取。用量另外計算，讀取過的物件不保留，之後讀取頁面不受影響。
    pub(crate) fn detached<T>(&mut self, read: impl FnOnce(&mut Self) -> T) -> T {
        let budget = self.budget.clone();
        let aside = self.set_aside(Totals::default());
        // 舊的產生器會在資訊字典重複寫出標題等欄位。
        self.meter.takes_last = true;
        self.next_page();
        let output = read(self);
        self.meter.takes_last = false;
        self.budget = budget;
        self.restore(aside, Totals::default());
        self.take_feature();
        self.take_partial();
        self.next_page();
        output
    }

    /// 開始讀取可能重複讀取的內容，直到 [`Self::restore`]。
    ///
    /// 語法用量另外計算，讀取過的物件不保留。`spent` 是同樣的內容先前計入的用量，先行歸還，
    /// 因此重讀時可用的額度與第一次相同。
    pub(crate) fn set_aside(&mut self, spent: Totals) -> Aside<'a> {
        let aside = Aside {
            objects: std::mem::take(&mut self.objects),
            recycles: std::mem::replace(&mut self.recycles, true),
            usage: self.meter.usage(),
            totals: self.totals().plus(spent),
        };
        self.meter.renew();
        self.set_totals(aside.totals);
        aside
    }

    /// 回到 [`Self::set_aside`] 之前的狀態，並由整份文件的額度扣除 `spent`。
    pub(crate) fn restore(&mut self, aside: Aside<'a>, spent: Totals) {
        self.objects = aside.objects;
        self.recycles = aside.recycles;
        self.meter.resume(aside.usage);
        self.set_totals(aside.totals.minus(spent));
    }

    /// [`Self::set_aside`] 之後的用量，至少為 `spent`。
    pub(crate) fn spent_since(&self, aside: &Aside<'a>, spent: Totals) -> Totals {
        aside.totals.minus(self.totals()).max(spent)
    }

    /// 還剩下的額度。
    pub(crate) fn totals(&self) -> Totals {
        Totals {
            left: self.budget.left,
            search: self.search,
            repair: self.rebuilt.as_ref().map_or(0, |rebuilt| rebuilt.work),
        }
    }

    pub(crate) fn set_totals(&mut self, totals: Totals) {
        self.budget.left = totals.left;
        self.search = totals.search;
        if let Some(rebuilt) = &mut self.rebuilt {
            rebuilt.work = totals.repair;
        }
    }

    /// 用量較多時釋放已讀取的物件，並重新計算。回傳釋放的語法單位。
    pub(crate) fn recycle(&mut self) -> usize {
        const MAX_KEPT: usize = 1 << 14;
        if self.meter.spent() < MAX_TOKENS / 2 && self.objects.len() < MAX_KEPT {
            return 0;
        }
        self.renew()
    }

    /// 釋放已讀取的物件，並重新計算用量。回傳釋放的語法單位。
    pub(crate) fn renew(&mut self) -> usize {
        let used = self.meter.spent();
        self.next_object();
        used
    }

    /// 附件的內容，最多 `limit` 個位元組。只能解出一部分時視為損壞。
    pub(crate) fn attachment(&mut self, id: ObjectRef, limit: usize) -> Result<Decoded<'a>> {
        let object = self.dereference(id)?;
        let whole = self.budget.limits.stream;
        self.budget.limits.stream = whole.min(limit);
        self.take_partial();
        let decoded = self.filtered(&object, Usage::Attachment, None);
        self.budget.limits.stream = whole;
        let decoded = decoded?;
        if self.take_partial() {
            return Err(Error::Malformed);
        }
        // 沒有濾鏡的內容不計入解壓縮的用量。
        if decoded.len() > limit {
            return Err(Error::Limit);
        }
        Ok(decoded)
    }

    pub(crate) fn resolve(&mut self, id: ObjectRef) -> Result<Object<'a>> {
        cancelled(self.meter.cancel)?;
        if let Some(object) = self.objects.get(&id) {
            return Ok(object.clone());
        }
        if self.active.contains(&id) {
            return Err(Error::Malformed);
        }
        if self.active.len() >= self.depth {
            return Err(self.exceed("物件互相參照超過 64 層"));
        }
        push(&mut self.active, id)?;
        let object = self.load(id);
        self.active.pop();
        let object = object?;
        self.objects.try_reserve(1).map_err(|_| Error::Limit)?;
        self.objects.insert(id, object.clone());
        Ok(object)
    }

    /// 索引是否列出這個物件。規格規定沒有列出或已釋放的物件視為 null。
    pub(crate) fn presence(&self, id: ObjectRef) -> Presence {
        match self.xref.entries.get(&id.number) {
            None => Presence::Unlisted,
            Some(Entry::Direct { generation, .. }) if *generation == id.generation => {
                Presence::Listed
            }
            Some(Entry::Compressed { .. }) if id.generation == 0 => Presence::Listed,
            Some(_) => Presence::Freed,
        }
    }

    fn load(&mut self, id: ObjectRef) -> Result<Object<'a>> {
        match self.xref.entries.get(&id.number).copied() {
            Some(Entry::Direct { offset, generation }) if generation == id.generation => {
                self.direct(id, offset)
            }
            Some(Entry::Compressed { stream, index }) if id.generation == 0 => {
                self.compressed(id.number, stream, index)
            }
            _ => Err(Error::Malformed),
        }
    }

    fn direct(&mut self, id: ObjectRef, offset: usize) -> Result<Object<'a>> {
        let mut parser = Parser::new(self.input, offset, &mut self.meter);
        let (actual, value, start) = match parser.indirect() {
            Ok(object) => object,
            Err(code) => {
                self.misplaced |= code == Error::Malformed && !heads(self.input, offset, id);
                return Err(code);
            }
        };
        if id != actual {
            self.misplaced = true;
            return Err(Error::Malformed);
        }
        let raw = start
            .map(|start| match self.sized(value.dict()?, start) {
                Err(Error::Malformed) => self.delimited(offset, start),
                bytes => bytes,
            })
            .transpose()?;
        let value = match &self.cipher {
            Some(cipher) => cipher.strings(id, value)?,
            None => value,
        };
        Ok(Object {
            id,
            value: Rc::new(value),
            raw,
        })
    }

    /// 依 `Length` 取出串流資料。
    fn sized(&mut self, dict: &Dict, start: usize) -> Result<&'a [u8]> {
        let length = required(dict, b"Length")?;
        let resolved = self.direct_value(length)?;
        let length = resolved.as_deref().unwrap_or(length).unsigned()?;
        stream_bytes(self.input, start, length, &mut self.meter)
    }

    /// `Length` 無效時，以 `endstream` 決定串流的終點。
    fn delimited(&mut self, offset: usize, start: usize) -> Result<&'a [u8]> {
        let ends = self.rebuilt.as_ref().map(|rebuilt| &rebuilt.ends);
        let end = match ends.and_then(|ends| ends.get(&offset)) {
            Some(&end) => end,
            None => self.search_end(start)?.ok_or(Error::Malformed)?,
        };
        let bytes = self.input.get(start..end).ok_or(Error::Malformed)?;
        let line = [b"\r\n".as_slice(), b"\n", b"\r"]
            .into_iter()
            .find_map(|end| bytes.strip_suffix(end));
        Ok(line.unwrap_or(bytes))
    }

    fn search_end(&mut self, start: usize) -> Result<Option<usize>> {
        if start >= self.endless {
            return Ok(None);
        }
        let found = rebuild::find(self.input, start, b"endstream", self.meter.cancel)?;
        let scanned = found.unwrap_or(self.input.len()).saturating_sub(start);
        self.search = self.search.checked_sub(scanned).ok_or(Error::Limit)?;
        if found.is_none() {
            self.endless = start;
        }
        Ok(found)
    }

    fn compressed(&mut self, number: u32, stream: u32, index: usize) -> Result<Object<'a>> {
        if !self.streams.contains_key(&stream) {
            if self.decoding.contains(&stream) {
                return Err(Error::Malformed);
            }
            push(&mut self.decoding, stream)?;
            let parsed = self.load_stream(stream);
            self.decoding.pop();
            parsed?;
        }
        let container = self.streams.get(&stream).ok_or(Error::Malformed)?;
        let &(actual, start) = container.slots.get(index).ok_or(Error::Malformed)?;
        if actual != number {
            return Err(Error::Malformed);
        }
        let end = container
            .slots
            .get(index + 1)
            .map_or(container.bytes.len(), |slot| slot.1);
        let mut parser = Parser::new(&container.bytes[start..end], 0, &mut self.meter);
        let value = parser.value()?;
        parser.finish()?;
        Ok(Object {
            id: ObjectRef {
                number,
                generation: 0,
            },
            value: Rc::new(value),
            raw: None,
        })
    }

    fn load_stream(&mut self, number: u32) -> Result<()> {
        if !matches!(
            self.xref.entries.get(&number),
            Some(Entry::Direct { generation: 0, .. })
        ) {
            return Err(Error::Malformed);
        }
        let object = self.resolve(ObjectRef {
            number,
            generation: 0,
        })?;
        let dict = object.value.dict()?;
        if required(dict, b"Type")?.name()? != b"ObjStm" {
            return Err(Error::Malformed);
        }
        let count = self.unsigned_field(dict, b"N")?;
        let first = self.unsigned_field(dict, b"First")?;
        let bytes = self.decode(&object)?;
        // 每個物件的編號與位移至少占 4 個位元組，放不下的數量是錯誤的宣告。
        if count > bytes.len().div_ceil(4) {
            return Err(Error::Malformed);
        }
        let is_full = self.cached_bytes.saturating_add(bytes.charged()) > MAX_CACHED_STREAM_BYTES
            || count > self.slots_left;
        if self.recycles && is_full {
            self.streams.clear();
            self.cached_bytes = 0;
            self.slots_left = MAX_ENTRIES;
        }
        self.slots_left = self.slots_left.checked_sub(count).ok_or(Error::Limit)?;
        let cached = self
            .cached_bytes
            .checked_add(bytes.charged())
            .ok_or(Error::Limit)?;
        if cached > MAX_CACHED_STREAM_BYTES {
            return Err(Error::Limit);
        }
        let slots = object_slots(&bytes, count, first, &mut self.meter, &self.pool)?;
        self.streams.try_reserve(1).map_err(|_| Error::Limit)?;
        self.streams.insert(number, ObjectStream { bytes, slots });
        self.cached_bytes = cached;
        Ok(())
    }

    fn unsigned_field(&mut self, dict: &Dict, key: &[u8]) -> Result<usize> {
        let value = required(dict, key)?;
        self.direct_value(value)?
            .as_deref()
            .unwrap_or(value)
            .unsigned()
    }

    pub(crate) fn dereference(&mut self, mut id: ObjectRef) -> Result<Object<'a>> {
        let mut seen = Vec::new();
        loop {
            if seen.contains(&id) {
                return Err(Error::Malformed);
            }
            if self.active.len() + seen.len() >= self.depth {
                return Err(Error::Limit);
            }
            let object = self.resolve(id)?;
            if let Value::Ref(next) = *object.value {
                push(&mut seen, id)?;
                id = next;
            } else {
                return Ok(object);
            }
        }
    }

    pub(crate) fn direct_value(&mut self, value: &Value) -> Result<Option<Rc<Value>>> {
        let Value::Ref(id) = value else {
            return Ok(None);
        };
        let object = self.dereference(*id)?;
        if object.has_stream() {
            return Err(Error::Malformed);
        }
        Ok(Some(object.value))
    }

    /// 解開間接的值，以及陣列內（至多兩層）間接的元素。串流保留參照。
    /// 沒有任何間接參照時回傳 `None`，不複製內容。
    pub(crate) fn settled(&mut self, value: &Value) -> Result<Option<Rc<Value>>> {
        let direct = self.direct_value(value)?;
        let Value::Array(items) = direct.as_deref().unwrap_or(value) else {
            return Ok(direct);
        };
        let indirect = items.iter().any(|item| match item {
            Value::Ref(_) => true,
            Value::Array(items) => items.iter().any(|item| matches!(item, Value::Ref(_))),
            _ => false,
        });
        if !indirect {
            return Ok(direct);
        }
        let mut left = MAX_SETTLED;
        let items = self.settled_items(items, 1, &mut left)?;
        Ok(Some(Rc::new(Value::Array(items))))
    }

    fn settled_items(
        &mut self,
        items: &[Value],
        depth: usize,
        left: &mut usize,
    ) -> Result<Vec<Value>> {
        let mut output = Vec::new();
        for item in items {
            let object = match item {
                Value::Ref(id) => Some(self.dereference(*id)?).filter(|item| !item.has_stream()),
                _ => None,
            };
            let item = object.as_ref().map_or(item, |object| &*object.value);
            // 同一物件可被多次引用，複製量另設上限。
            let cost = match item {
                Value::Name(bytes) | Value::Bytes(bytes) => bytes.len() + 1,
                _ => 1,
            };
            *left = left.checked_sub(cost).ok_or(Error::Limit)?;
            let item = match item {
                Value::Array(items) if depth > 0 => {
                    Value::Array(self.settled_items(items, depth - 1, left)?)
                }
                Value::Array(_) => return Err(Error::Malformed),
                item => item.clone(),
            };
            push(&mut output, item)?;
        }
        Ok(output)
    }

    /// 串流的原始資料，已解密但尚未套用濾鏡。未加密時借用輸入。
    pub(crate) fn data(&mut self, object: &Object<'a>) -> Result<Decoded<'a>> {
        self.opened(object, Usage::Content)
    }

    /// 與 [`Self::data`] 相同。`usage` 表示檔案規格字典是否把這個串流列為附件。
    pub(crate) fn opened(&mut self, object: &Object<'a>, usage: Usage) -> Result<Decoded<'a>> {
        let raw = object.raw.ok_or(Error::Malformed)?;
        let Some(cipher) = self.cipher.clone() else {
            return Ok(Decoded::Borrowed(raw));
        };
        let dict = object.value.dict()?;
        let crypt = filters::crypt(dict, |value| self.direct_value(value))?;
        let method = cipher.method(dict, crypt.as_deref(), usage)?;
        if method == Method::Identity {
            return Ok(Decoded::Borrowed(raw));
        }
        let cancel = self.meter.cancel;
        self.budget.charge_encoded(raw.len(), cancel)?;
        let data = cipher.stream(object.id, method, raw, &self.pool, cancel)?;
        Ok(Decoded::Owned(data))
    }

    fn pipeline(&mut self, dict: &Dict) -> Result<Vec<filters::Filter>> {
        let allowed = match self.cipher {
            Some(_) => filters::Crypt::Named,
            None => filters::Crypt::Identity,
        };
        let pipeline = filters::pipeline(dict, allowed, |value| self.direct_value(value));
        if pipeline.as_ref().err() == Some(&Error::Unsupported) {
            if field(dict, b"F").is_some() {
                return Err(self.unsupported("存放在外部檔案的串流"));
            }
            let filter = field(dict, b"Filter");
            let resolved = filter.map(|value| self.direct_value(value)).transpose()?;
            let resolved = resolved.flatten();
            let names = match resolved.as_deref().or(filter) {
                Some(Value::Array(items)) => items.iter().filter_map(|v| v.name().ok()).collect(),
                Some(Value::Name(name)) => vec![name.as_slice()],
                _ => Vec::new(),
            };
            let names: Vec<_> = names.into_iter().map(printable).collect();
            return Err(self.unsupported(format!("串流濾鏡 {}", names.join("、"))));
        }
        pipeline
    }

    /// 濾鏡，以及 `JBIG2Globals` 的內容。
    fn loaded_pipeline(&mut self, dict: &Dict) -> Result<Vec<filters::Filter>> {
        let mut pipeline = self.pipeline(dict)?;
        for filter in &mut pipeline {
            if let filters::Filter::Jbig2(globals) = filter {
                if let filters::Globals::Reference(id) = *globals {
                    *globals = match self.globals(id) {
                        // 不依賴共用區段的部分仍可解碼。
                        Err(Error::Malformed) => {
                            self.note_partial();
                            filters::Globals::None
                        }
                        bytes => filters::Globals::Loaded(bytes?),
                    };
                }
            }
        }
        Ok(pipeline)
    }

    fn globals(&mut self, id: ObjectRef) -> Result<ManagedVec<u8>> {
        let object = self.dereference(id)?;
        let pipeline = self.pipeline(object.value.dict()?)?;
        // 共用區段本身不是圖片，也避免互相引用。
        if pipeline
            .iter()
            .any(|filter| matches!(filter, filters::Filter::Jbig2(_)))
        {
            return Err(Error::Malformed);
        }
        match self.decode(&object)? {
            Decoded::Owned(bytes) => Ok(bytes),
            Decoded::Borrowed(bytes) => {
                let mut copy = ManagedVec::new(&self.pool);
                copy.extend_from_slice(bytes)?;
                Ok(copy)
            }
        }
    }

    pub(crate) fn decode(&mut self, object: &Object<'a>) -> Result<Decoded<'a>> {
        self.decoded(object, None)
    }

    fn decoded(
        &mut self,
        object: &Object<'a>,
        expected: Option<(usize, usize)>,
    ) -> Result<Decoded<'a>> {
        let decoded = self.filtered(object, Usage::Content, expected);
        // 不支援的濾鏡已有說明，其餘只會來自圖片本身的編碼。
        if matches!(decoded, Err(Error::Unsupported)) && self.feature.borrow().is_none() {
            return Err(self.unsupported("JBIG2 的延伸編碼"));
        }
        decoded
    }

    fn filtered(
        &mut self,
        object: &Object<'a>,
        usage: Usage,
        expected: Option<(usize, usize)>,
    ) -> Result<Decoded<'a>> {
        let raw = match self.opened(object, usage)? {
            Decoded::Borrowed(raw) => raw,
            Decoded::Owned(data) => return self.decrypted(object, data, expected),
        };
        let pipeline = self.loaded_pipeline(object.value.dict()?)?;
        let cancel = self.meter.cancel;
        let decoded = filters::decode_bounded(
            raw,
            &pipeline,
            &mut self.budget,
            &self.pool,
            cancel,
            expected,
        );
        if !matches!(decoded, Err(Error::Malformed)) {
            return decoded;
        }
        let lost = match &mut self.rebuilt {
            Some(rebuilt) => filters::lost_return(raw, &pipeline, &mut rebuilt.work, cancel)?,
            None => None,
        };
        let Some(at) = lost else {
            let (decoded, partial) = filters::salvage(
                raw,
                &pipeline,
                &mut self.budget,
                &self.pool,
                cancel,
                expected,
            )?;
            self.partial.set(self.partial.get() | partial);
            return Ok(decoded);
        };
        let mut whole = ManagedVec::new(&self.pool);
        whole.reserve_total(raw.len() + 1)?;
        whole.extend_from_slice(&raw[..at])?;
        whole.push(b'\r')?;
        whole.extend_from_slice(&raw[at..])?;
        let decoded = filters::decode_bounded(
            &whole,
            &pipeline,
            &mut self.budget,
            &self.pool,
            cancel,
            expected,
        )?;
        match decoded {
            Decoded::Owned(bytes) => Ok(Decoded::Owned(bytes)),
            Decoded::Borrowed(_) => Err(Error::Malformed),
        }
    }

    /// 對已解密的資料套用濾鏡。
    fn decrypted(
        &mut self,
        object: &Object<'a>,
        data: ManagedVec<u8>,
        expected: Option<(usize, usize)>,
    ) -> Result<Decoded<'a>> {
        let pipeline = self.loaded_pipeline(object.value.dict()?)?;
        let cancel = self.meter.cancel;
        let (budget, pool) = (&mut self.budget, &self.pool);
        let mut decoded = filters::decode_bounded(&data, &pipeline, budget, pool, cancel, expected);
        if matches!(decoded, Err(Error::Malformed)) {
            let (found, partial) =
                filters::salvage(&data, &pipeline, budget, pool, cancel, expected)?;
            self.partial.set(self.partial.get() | partial);
            decoded = Ok(found);
        }
        let kept = match decoded? {
            Decoded::Owned(bytes) => return Ok(Decoded::Owned(bytes)),
            Decoded::Borrowed(bytes) => bytes.len(),
        };
        // 沒有濾鏡，解密後就是內容。
        let mut data = data;
        data.truncate(kept);
        Ok(Decoded::Owned(data))
    }

    /// 解開 JPEG 2000 圖片。`JPXDecode` 之前的濾鏡先行套用。
    pub(crate) fn decode_jpx(
        &mut self,
        object: &Object<'a>,
        request: &jpx::Request,
    ) -> Result<jpx::Picture> {
        let data = self.encoded_image(object)?;
        let cancel = self.meter.cancel;
        self.budget.charge_encoded(data.len(), cancel)?;
        jpx::decode(&data, request, &mut self.budget, &self.pool, cancel).map_err(|failure| {
            match failure {
                jpx::Failure::Malformed => Error::Malformed,
                jpx::Failure::Unsupported(what) => self.unsupported(format!("JPEG 2000 的{what}")),
                // 只影響這張圖片，不讓整份文件失敗。
                jpx::Failure::Engine(Error::Limit) => {
                    self.pool.take_exceeded();
                    self.unsupported("過大或過於複雜的 JPEG 2000 圖片")
                }
                jpx::Failure::Engine(error) => error,
            }
        })
    }

    /// 已套用最後一個濾鏡以外的所有濾鏡。最後一個濾鏡是圖片本身的編碼。
    fn encoded_image(&mut self, object: &Object<'a>) -> Result<Decoded<'a>> {
        let mut dict = object.value.dict()?.clone();
        for key in [b"Filter".as_slice(), b"DecodeParms"] {
            let Some(value) = dict.get(key) else { continue };
            let resolved = self.direct_value(value)?;
            let kept = match resolved.as_deref().unwrap_or(value) {
                Value::Array(items) => items.split_last().map_or(&[][..], |(_, items)| items),
                _ => &[],
            };
            let kept = Value::Array(kept.to_vec());
            dict.insert(key.to_vec(), kept);
        }
        let is_bare = |value: Option<&Value>| match value {
            Some(Value::Array(items)) => items.is_empty(),
            value => value.is_none(),
        };
        if is_bare(dict.get(b"Filter".as_slice())) {
            return self.data(object);
        }
        if is_bare(dict.get(b"DecodeParms".as_slice())) {
            dict.remove(b"DecodeParms".as_slice());
        }
        let object = Object {
            value: Rc::new(Value::Dict(Rc::new(dict))),
            ..object.clone()
        };
        self.decode(&object)
    }

    pub(crate) fn decode_samples(
        &mut self,
        object: &Object<'a>,
        expected: usize,
        rows: usize,
    ) -> Result<Decoded<'a>> {
        self.decoded(object, Some((expected, rows)))
    }

    pub(crate) fn decode_inline_image<'s>(
        &mut self,
        dict: &Dict,
        bytes: &'s [u8],
        expected: usize,
        rows: usize,
    ) -> Result<(Decoded<'s>, usize)> {
        let pipeline = self.pipeline(dict)?;
        filters::decode_inline(
            bytes,
            &pipeline,
            expected,
            rows,
            &mut self.budget,
            &self.pool,
            self.meter.cancel,
        )
    }

    /// 開始處理下一頁，重新計算每頁的解碼用量。
    pub(crate) fn next_page(&mut self) {
        self.budget.next_page();
        self.pool.next_page();
    }

    /// 記下超過的上限，並回傳對應的錯誤。
    pub(crate) fn exceed(&self, what: &'static str) -> Error {
        self.pool.exceed(what)
    }

    /// 最近一次超過的上限。
    pub(crate) fn take_exceeded(&mut self) -> Option<String> {
        let what = self.budget.take_exceeded();
        what.or(self.pool.take_exceeded()).map(str::to_owned)
    }

    pub(crate) fn stream_limit(&self) -> usize {
        self.budget.limits.stream
    }

    pub(crate) fn charge_image(&mut self, encoded: usize, pixels: usize) -> Result<()> {
        self.budget.charge_encoded(encoded, self.meter.cancel)?;
        self.budget.charge(&mut 0, pixels, self.meter.cancel)
    }

    #[cfg(test)]
    pub(crate) fn syntax_usage(&self) -> [usize; 2] {
        self.meter.usage()
    }

    /// 已快取的物件與物件串流。
    #[cfg(test)]
    pub(crate) fn cached(&self) -> [usize; 2] {
        [self.objects.len(), self.streams.len()]
    }

    pub(crate) fn buffer_usage(&self) -> BufferUsage {
        self.pool.usage()
    }

    pub(crate) fn pool(&self) -> Rc<BufferPool> {
        Rc::clone(&self.pool)
    }

    pub(crate) fn cancel_flag(&self) -> &'a AtomicBool {
        self.meter.cancel
    }

    /// 取自輸入的片段在原始檔案中的範圍。
    pub(crate) fn position(&self, bytes: &[u8]) -> Option<std::ops::Range<usize>> {
        let start = bytes
            .as_ptr()
            .addr()
            .checked_sub(self.input.as_ptr().addr())?;
        let end = start.checked_add(bytes.len())?;
        (end <= self.input.len()).then_some(start + self.base..end + self.base)
    }

    pub(crate) fn check_cancel(&self) -> Result<()> {
        cancelled(self.meter.cancel)
    }

    pub(crate) fn offset(&self, id: ObjectRef) -> Option<usize> {
        let entry = self.xref.entries.get(&id.number)?;
        match entry {
            Entry::Direct { offset, .. } => Some(*offset),
            Entry::Compressed { stream, .. } => match self.xref.entries.get(stream)? {
                Entry::Direct { offset, .. } => Some(*offset),
                _ => None,
            },
            Entry::Absent => None,
        }
    }
}

/// 可安全顯示的 PDF 名稱，過長時截斷。不是 UTF-8 時，非 ASCII 位元組寫成 `#` 與十六進位。
pub(crate) fn printable(name: &[u8]) -> String {
    let Ok(text) = std::str::from_utf8(name) else {
        let mut output = String::new();
        for &byte in name.iter().take(32) {
            if byte.is_ascii_graphic() {
                output.push(byte.into());
            } else {
                output.push('#');
                for digit in [byte >> 4, byte & 15] {
                    output.extend(char::from_digit(digit.into(), 16));
                }
            }
        }
        return output;
    };
    text.chars()
        .take(64)
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .collect()
}

/// `offset` 是物件 `id` 的標頭。
fn heads(data: &[u8], offset: usize, id: ObjectRef) -> bool {
    let mut words = data
        .get(offset..)
        .unwrap_or_default()
        .split(|&byte| is_pdf_whitespace(byte))
        .filter(|word| !word.is_empty());
    let mut number = || words.next().and_then(|word| digits(word).ok());
    number().and_then(|value| u32::try_from(value).ok()) == Some(id.number)
        && number().and_then(|value| u16::try_from(value).ok()) == Some(id.generation)
        && words.next().is_some_and(|word| word.starts_with(b"obj"))
}

fn object_slots(
    data: &[u8],
    count: usize,
    first: usize,
    meter: &mut Meter<'_>,
    pool: &Rc<BufferPool>,
) -> Result<ManagedVec<(u32, usize)>> {
    let header = data.get(..first).ok_or(Error::Malformed)?;
    let mut parser = Parser::new(header, 0, meter);
    let mut slots = ManagedVec::new(pool);
    let mut ids = HashSet::new();
    for _ in 0..count {
        let id = u32::try_from(parser.unsigned()?).map_err(|_| Error::Malformed)?;
        let start = first
            .checked_add(parser.unsigned()?)
            .ok_or(Error::Malformed)?;
        if id == 0
            || (slots.is_empty() && start != first)
            || start >= data.len()
            || slots.last().is_some_and(|(_, previous)| start <= *previous)
        {
            return Err(Error::Malformed);
        }
        ids.try_reserve(1).map_err(|_| Error::Limit)?;
        if !ids.insert(id) {
            return Err(Error::Malformed);
        }
        slots.push((id, start))?;
    }
    parser.finish()?;
    Ok(slots)
}
