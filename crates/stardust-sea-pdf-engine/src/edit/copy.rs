//! 由一個來源複製物件：來源物件加上變更。頁面與註解在此改寫，其餘照原樣複製並重新編號。

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::rc::Rc;

use super::names::sorted;
use super::{EditError, EditWarning, Placement, Shared, link, reference};
use crate::document::{PageSpec, PdfDocument, object_error};
use crate::font::name;
use crate::password::Access;
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field, push};
use crate::syntax::resolver::{Object, Presence, Resolver};
use crate::syntax::security::Usage;
use crate::writer::{Attachments, Failure, Found, Outcome, Output, Queue, Turn, remove_crypt};
use crate::{Error, Result, Rotation, tolerate};

/// 一頁與整份輸出的註解數。
const MAX_PAGE_ANNOTATIONS: usize = 1 << 16;
const MAX_ANNOTATIONS: usize = 1 << 18;

/// 來源物件改用的輸出物件，優先於一般的對照。用於同一頁內的註解。
pub(super) type Scope = HashMap<ObjectRef, u32>;

/// 沒有保留的內容，用來產生警告。
#[derive(Debug, Default)]
pub(super) struct Tally {
    pub(super) bookmarks: usize,
    pub(super) links: usize,
    pub(super) destinations: usize,
    pub(super) renamed_destinations: usize,
    pub(super) fields: usize,
    pub(super) renamed_fields: usize,
    pub(super) actions: usize,
    pub(super) files: usize,
    pub(super) renamed_files: usize,
    /// 只需要說明有沒有發生的項目。
    pub(super) notes: Vec<EditWarning>,
}

impl Tally {
    pub(super) fn note(&mut self, warning: EditWarning) {
        if !self.notes.contains(&warning) {
            self.notes.push(warning);
        }
    }

    fn finish(self) -> Vec<EditWarning> {
        let counted = [
            (
                self.bookmarks,
                EditWarning::BookmarksRemoved {
                    count: self.bookmarks,
                },
            ),
            (self.links, EditWarning::LinksRemoved { count: self.links }),
            (
                self.destinations,
                EditWarning::DestinationsRemoved {
                    count: self.destinations,
                },
            ),
            (
                self.renamed_destinations,
                EditWarning::DestinationsRenamed {
                    count: self.renamed_destinations,
                },
            ),
            (
                self.fields,
                EditWarning::FieldsRemoved { count: self.fields },
            ),
            (
                self.renamed_fields,
                EditWarning::FieldsRenamed {
                    count: self.renamed_fields,
                },
            ),
            (
                self.actions,
                EditWarning::ActionsRemoved {
                    count: self.actions,
                },
            ),
            (
                self.files,
                EditWarning::AttachmentsRemoved { count: self.files },
            ),
            (
                self.renamed_files,
                EditWarning::AttachmentsRenamed {
                    count: self.renamed_files,
                },
            ),
        ];
        let counted = counted.into_iter().filter(|(count, _)| *count > 0);
        let mut warnings = self.notes;
        warnings.extend(counted.map(|(_, warning)| warning));
        warnings
    }
}

/// 一個註解與它的輸出編號。
struct Note {
    /// 直接寫在 `Annots` 內的註解沒有編號。
    id: Option<ObjectRef>,
    value: Option<Rc<Value>>,
    number: u32,
}

/// 輸出中的一頁。
struct Sheet {
    placement: Placement,
    number: u32,
    /// 同一頁第幾次出現，由 0 起算。
    copy: usize,
    notes: Vec<Note>,
    /// `Annots` 列出的編號。
    listed: Vec<u32>,
    scope: Scope,
}

pub(super) struct Copier<'c, 'a, W: Write> {
    pub(super) resolver: Resolver<'a>,
    pub(super) out: &'c mut Output<W>,
    pub(super) shared: &'c mut Shared,
    pub(super) specs: Vec<PageSpec>,
    /// 來源的所有頁面物件。
    pub(super) originals: HashSet<ObjectRef>,
    pub(super) tally: Tally,
    /// 照原樣複製的物件。
    numbers: HashMap<ObjectRef, u32>,
    /// 變更：改用指定的輸出物件，或等同 null。
    pub(super) changes: HashMap<ObjectRef, Option<u32>>,
    queue: Queue,
    pub(super) attachments: Attachments,
    /// 由上層繼承的值，以所在的節點與名稱為鍵。大型頁面樹的節點不必每頁重讀。
    inherited: HashMap<(ObjectRef, &'static [u8]), Value>,
    /// 沒有自己的資源，需要補上 `DR` 的外觀串流。
    pub(super) bare: HashSet<ObjectRef>,
    pub(super) form: super::form::Source,
    pub(super) names: super::navigate::Names,
    /// 標記結構原樣保留。
    pub(super) keeps_structure: bool,
    annotations_left: usize,
    /// 正在處理的物件與頁面，供回報錯誤。
    pub(super) current: ObjectRef,
    page: Option<usize>,
    header: u64,
}

impl<'c, 'a, W: Write> Copier<'c, 'a, W> {
    pub(super) fn new(
        out: &'c mut Output<W>,
        shared: &'c mut Shared,
        document: PdfDocument<'a>,
    ) -> Self {
        let mut tally = Tally::default();
        if document.access() == Access::User && document.resolver().has_restrictions() {
            tally.note(EditWarning::RestrictionsRemoved);
        }
        let count = document.unlisted();
        if count > 0 {
            tally.note(EditWarning::MissingPages { count });
        }
        let (resolver, specs) = document.into_parts();
        Self {
            current: resolver.root(),
            header: u64::try_from(out.count()).unwrap_or(u64::MAX),
            resolver,
            out,
            shared,
            originals: specs.iter().map(|spec| spec.object).collect(),
            specs,
            tally,
            numbers: HashMap::new(),
            changes: HashMap::new(),
            queue: Queue::default(),
            attachments: Attachments::default(),
            inherited: HashMap::new(),
            bare: HashSet::new(),
            form: super::form::Source::default(),
            names: super::navigate::Names::default(),
            keeps_structure: false,
            annotations_left: MAX_ANNOTATIONS,
            page: None,
        }
    }

    pub(super) fn run(
        mut self,
        placements: &[Placement],
        mut on_progress: impl FnMut(usize),
    ) -> std::result::Result<Vec<EditWarning>, EditError> {
        match self.copy(placements, &mut on_progress) {
            Ok(()) => {
                self.shared.is_started = true;
                Ok(self.tally.finish())
            }
            Err(Failure::Write(error)) => Err(EditError::Write(error)),
            Err(Failure::Read(code)) => {
                let mut error = object_error(&mut self.resolver, self.current, code);
                error.page_index = self.page;
                Err(EditError::Read(error))
            }
        }
    }

    fn copy(
        &mut self,
        placements: &[Placement],
        on_progress: &mut impl FnMut(usize),
    ) -> Outcome<()> {
        let before = self.out.count();
        let root = self.resolver.root();
        self.resolver.next_object();
        let catalog = self.resolver.dereference(root)?;
        let catalog = catalog.value.dict()?;
        let is_whole = placements.len() == self.specs.len()
            && placements
                .iter()
                .enumerate()
                .all(|(at, placement)| placement.page == at && placement.position == at);
        self.keeps_structure =
            is_whole && !self.shared.is_merge && field(catalog, b"StructTreeRoot").is_some();
        self.digest(placements);
        self.open_form(catalog)?;
        let sheets = self.prepare(placements)?;
        // 頁面都有編號之後，才能判斷目的地是否仍在。
        self.read_destinations()?;
        for sheet in sheets {
            self.page = Some(sheet.placement.page);
            self.sheet(sheet)?;
            on_progress(self.out.count() - before);
        }
        self.page = None;
        self.current = root;
        self.close_form()?;
        self.current = root;
        self.document_level(catalog, placements)?;
        while let Some((id, turn)) = self.queue.next() {
            self.current = id;
            self.object(id, turn)?;
            on_progress(self.out.count() - before);
        }
        self.current = root;
        // 用到的圖層在所有內容複製之後才知道。
        self.layers(catalog)?;
        Ok(())
    }

    /// 輸出的識別碼由來源的識別碼與頁面清單決定。
    fn digest(&mut self, placements: &[Placement]) {
        let mut parts = self.shared.digest.to_vec();
        if let Some([first, second]) = self.resolver.file_id() {
            parts.extend_from_slice(first);
            parts.extend_from_slice(second);
            self.shared.original_id = Some(first.clone());
        }
        parts.extend(self.header.to_be_bytes());
        for placement in placements {
            let turns = quarters(placement.rotation);
            for number in [placement.position, placement.page, turns] {
                parts.extend(u64::try_from(number).unwrap_or(u64::MAX).to_be_bytes());
            }
        }
        self.shared.digest = crate::crypto::md5(&[&parts]);
    }

    /// 分配頁面與註解的編號。
    fn prepare(&mut self, placements: &[Placement]) -> Outcome<Vec<Sheet>> {
        for spec in &self.specs {
            self.changes.insert(spec.object, None);
        }
        let mut copies: HashMap<usize, usize> = HashMap::new();
        let mut sheets = Vec::new();
        for &placement in placements {
            let spec = &self.specs[placement.page];
            let id = spec.object;
            (self.current, self.page) = (id, Some(placement.page));
            if let Some(code) = spec.failure {
                return Err(code.into());
            }
            let copy = copies.entry(placement.page).or_default();
            let mut sheet = Sheet {
                placement,
                number: 0,
                copy: *copy,
                notes: Vec::new(),
                listed: Vec::new(),
                scope: Scope::new(),
            };
            *copy += 1;
            sheet.number = self.allocate()?;
            self.shared.pages[placement.position] = Some(sheet.number);
            if sheet.copy == 0 {
                self.changes.insert(id, Some(sheet.number));
            }
            self.notes(id, &mut sheet)?;
            push(&mut sheets, sheet)?;
        }
        // 由頁面以外的地方參照註解時，指向第一次出現的那一份。
        for sheet in &sheets {
            for (&id, &number) in &sheet.scope {
                self.changes.entry(id).or_insert(Some(number));
            }
        }
        Ok(sheets)
    }

    /// 列出一頁的註解。沒有列出但由註解指到的彈出視窗也包含在內。
    fn notes(&mut self, page: ObjectRef, sheet: &mut Sheet) -> Outcome<()> {
        self.resolver.next_object();
        let object = self.resolver.resolve(page)?;
        let dict = object.value.dict()?;
        let Some(value) = self.present(dict, b"Annots") else {
            return Ok(());
        };
        let direct = self.resolver.direct_value(value)?;
        let Value::Array(items) = direct.as_deref().unwrap_or(value) else {
            return Ok(());
        };
        if items.len() > MAX_PAGE_ANNOTATIONS {
            return Err(self.resolver.exceed("一頁的註解超過 65,536 個").into());
        }
        let mut popups = Vec::new();
        for item in items {
            self.resolver.next_object();
            let value = match item {
                Value::Ref(id) if self.resolver.presence(*id) == Presence::Listed => {
                    if let Some(&number) = sheet.scope.get(id) {
                        push(&mut sheet.listed, number)?;
                        continue;
                    }
                    self.current = *id;
                    let object = self.resolver.dereference(*id)?;
                    if object.has_stream() {
                        continue;
                    }
                    object.value
                }
                Value::Dict(_) => Rc::new(item.clone()),
                _ => continue,
            };
            let Value::Dict(dict) = &*value else { continue };
            if let Some(Value::Ref(popup)) = self.present(dict, b"Popup") {
                push(&mut popups, *popup)?;
            }
            let id = item.reference().ok();
            let value = id.is_none().then_some(value);
            let number = self.annotate(id, value, sheet)?;
            push(&mut sheet.listed, number)?;
        }
        for popup in popups {
            if !sheet.scope.contains_key(&popup) {
                self.annotate(Some(popup), None, sheet)?;
            }
        }
        Ok(())
    }

    fn annotate(
        &mut self,
        id: Option<ObjectRef>,
        value: Option<Rc<Value>>,
        sheet: &mut Sheet,
    ) -> Outcome<u32> {
        let left = self.annotations_left.checked_sub(1);
        self.annotations_left =
            left.ok_or_else(|| self.resolver.exceed("輸出的註解超過 262,144 個"))?;
        let number = self.allocate()?;
        if let Some(id) = id {
            sheet.scope.insert(id, number);
        }
        push(&mut sheet.notes, Note { id, value, number })?;
        Ok(number)
    }

    /// 寫出一頁與它的註解。
    fn sheet(&mut self, sheet: Sheet) -> Outcome<()> {
        let Sheet {
            placement,
            number,
            copy,
            notes,
            mut listed,
            mut scope,
        } = sheet;
        let mut dropped = HashSet::new();
        for note in notes {
            self.resolver.next_object();
            let value = match (note.id, note.value) {
                (Some(id), _) => {
                    self.current = id;
                    self.resolver.dereference(id)?.value
                }
                (None, Some(value)) => value,
                (None, None) => continue,
            };
            let value = match &*value {
                Value::Dict(dict) => {
                    let place = Place {
                        page: number,
                        id: note.id,
                        number: note.number,
                        copy,
                    };
                    self.annotation(dict, &place, &mut scope)?
                }
                _ => None,
            };
            if value.is_none() {
                dropped.insert(note.number);
            }
            self.put(note.number, &value.unwrap_or(Value::Null))?;
        }
        listed.retain(|number| !dropped.contains(number));

        let spec = &self.specs[placement.page];
        let (id, origins, base) = (spec.object, spec.origins, spec.geometry.rotation);
        self.current = id;
        self.resolver.next_object();
        let object = self.resolver.resolve(id)?;
        let mut dict = object.value.dict()?.clone();
        for key in [
            b"Parent".as_slice(),
            b"Annots",
            b"MediaBox",
            b"CropBox",
            b"Resources",
            b"Rotate",
            b"B",
            b"SeparationInfo",
            b"DPart",
            b"PresSteps",
        ] {
            dict.remove(key);
        }
        self.remove_triggers(&mut dict);
        let mut page = self.entries(&dict, &scope)?;
        page.insert(b"Type".to_vec(), Value::Name(b"Page".to_vec()));
        let parent = self.shared.nodes.get(placement.position / super::FANOUT);
        page.insert(b"Parent".to_vec(), link(*parent.unwrap_or(&super::ROOT)));
        let media = match origins.media {
            Some(origin) => self.inherited_box(id, origin, b"MediaBox")?,
            None => Value::Array([0, 0, 612, 792].map(Value::Int).to_vec()),
        };
        page.insert(b"MediaBox".to_vec(), media);
        if let Some(origin) = origins.crop {
            let value = self.inherited_box(id, origin, b"CropBox")?;
            page.insert(b"CropBox".to_vec(), value);
        }
        let resources = self.resources(id, origins.resources)?;
        page.insert(b"Resources".to_vec(), resources);
        let turns = (quarters(base) + quarters(placement.rotation)) % 4;
        if turns > 0 {
            page.insert(b"Rotate".to_vec(), super::integer(turns * 90));
        }
        if !listed.is_empty() {
            let items = listed.into_iter().map(link).collect();
            page.insert(b"Annots".to_vec(), Value::Array(items));
        }
        self.put(number, &Value::Dict(Rc::new(page)))
    }

    /// `page` 採用的頁框，來自 `origin` 節點。解開間接的數值。
    fn inherited_box(
        &mut self,
        page: ObjectRef,
        origin: ObjectRef,
        key: &'static [u8],
    ) -> Result<Value> {
        if let Some(value) = self.inherited.get(&(origin, key)) {
            return Ok(value.clone());
        }
        let owner = self.resolver.resolve(origin)?;
        let value = field(owner.value.dict()?, key).ok_or(Error::Malformed)?;
        let settled = self.resolver.settled(value)?;
        let value = settled.as_deref().unwrap_or(value).clone();
        if origin != page {
            self.inherited.insert((origin, key), value.clone());
        }
        Ok(value)
    }

    fn resources(&mut self, page: ObjectRef, origin: Option<ObjectRef>) -> Outcome<Value> {
        const KEY: &[u8] = b"Resources";
        let Some(origin) = origin else {
            return Ok(Value::Dict(Rc::default()));
        };
        if let Some(value) = self.inherited.get(&(origin, KEY)) {
            return Ok(value.clone());
        }
        let owner = self.resolver.resolve(origin)?;
        let value = field(owner.value.dict()?, KEY).ok_or(Error::Malformed)?;
        let mut value = self.translate(value, &Scope::new())?;
        if origin != page {
            if !matches!(value, Value::Ref(_)) {
                // 上層的直接字典由各頁共用。
                value = link(self.write(&value)?);
            }
            self.inherited.insert((origin, KEY), value.clone());
        }
        Ok(value)
    }

    /// 改寫一個註解。不需要保留時為 `None`。
    fn annotation(
        &mut self,
        source: &Dict,
        place: &Place,
        scope: &mut Scope,
    ) -> Outcome<Option<Value>> {
        let kind = tolerate(name(&mut self.resolver, source, b"Subtype"))?.flatten();
        let is_widget = kind.as_deref() == Some(b"Widget");
        let mut dict = source.clone();
        for key in [b"P".as_slice(), b"A", b"Dest", b"AP"] {
            dict.remove(key);
        }
        self.remove_triggers(&mut dict);
        let mut parent = None;
        if is_widget {
            parent = self.widget(&mut dict, place)?;
            dict.remove(b"Parent".as_slice());
            dict.remove(b"Kids".as_slice());
        }
        self.default_appearance(&mut dict)?;
        let mut dict = self.entries(&dict, scope)?;
        if let Some(number) = parent {
            dict.insert(b"Parent".to_vec(), link(number));
        }
        dict.insert(b"P".to_vec(), link(place.page));
        if let Some(value) = field(source, b"AP") {
            let style = Style {
                is_widget,
                is_separate: place.copy > 0,
            };
            let looks = self.appearance(value, style, scope)?;
            dict.insert(b"AP".to_vec(), looks);
        }
        let has_target = field(source, b"A").or(field(source, b"Dest")).is_some();
        let goal = self.target(source, scope)?;
        self.tally.links += usize::from(goal.is_lost);
        if let Some((key, value)) = goal.kept {
            dict.insert(key.to_vec(), value);
        } else if has_target
            && kind.as_deref() == Some(b"Link")
            && !dict.contains_key(b"AP".as_slice())
        {
            // 沒有作用也沒有外觀的連結。
            return Ok(None);
        }
        Ok(Some(Value::Dict(Rc::new(dict))))
    }

    /// 重建外觀字典。外觀串流是否各自複製見 [`Style`]。
    fn appearance(&mut self, value: &Value, style: Style, scope: &mut Scope) -> Outcome<Value> {
        let direct = self.resolver.direct_value(value)?;
        let Value::Dict(modes) = direct.as_deref().unwrap_or(value) else {
            return Ok(Value::Null);
        };
        let mut output = Dict::new();
        for (key, value) in sorted(modes) {
            let states = match value {
                Value::Ref(id) if self.resolver.presence(*id) == Presence::Listed => {
                    let object = self.resolver.dereference(*id)?;
                    if object.has_stream() {
                        let look = self.look(*id, &object, style, scope)?;
                        output.insert(key.clone(), look);
                        continue;
                    }
                    object.value
                }
                value => Rc::new(value.clone()),
            };
            let Value::Dict(states) = &*states else {
                continue;
            };
            let mut looks = Dict::new();
            for (state, value) in sorted(states) {
                if let Value::Ref(id) = value {
                    if self.resolver.presence(*id) == Presence::Listed {
                        let object = self.resolver.dereference(*id)?;
                        let look = self.look(*id, &object, style, scope)?;
                        looks.insert(state.clone(), look);
                        continue;
                    }
                }
                // 無效的狀態仍可能有意義，例如以 null 表示空白的 `Off`。
                looks.insert(state.clone(), Value::Null);
            }
            output.insert(key.clone(), Value::Dict(Rc::new(looks)));
        }
        Ok(Value::Dict(Rc::new(output)))
    }

    fn look(
        &mut self,
        id: ObjectRef,
        object: &Object<'a>,
        style: Style,
        scope: &mut Scope,
    ) -> Outcome<Value> {
        if !object.has_stream() {
            return Ok(Value::Null);
        }
        if style.is_widget && field(object.value.dict()?, b"Resources").is_none() {
            self.bare.insert(object.id);
        }
        if !style.is_separate {
            return Ok(self.reference(id, &Scope::new())?);
        }
        if let Some(&number) = scope.get(&id) {
            return Ok(link(number));
        }
        let number = self.allocate()?;
        scope.insert(id, number);
        self.stream(object, number)?;
        Ok(link(number))
    }

    /// 移除自動執行的動作。
    pub(super) fn remove_triggers(&mut self, dict: &mut Dict) {
        if dict
            .remove(b"AA".as_slice())
            .is_some_and(|value| !matches!(value, Value::Null))
        {
            self.tally.note(EditWarning::ScriptsRemoved);
        }
    }

    /// 指向不存在的物件，依規格視為 null。
    pub(super) fn present<'d>(&self, dict: &'d Dict, key: &[u8]) -> Option<&'d Value> {
        field(dict, key).filter(|value| match value {
            Value::Ref(id) => self.resolver.presence(*id) == Presence::Listed,
            _ => true,
        })
    }

    pub(super) fn allocate(&mut self) -> Result<u32> {
        let number = self.shared.allocate();
        number.ok_or_else(|| self.resolver.exceed("輸出的物件過多"))
    }

    /// 將 `value` 計入留在記憶體的資料。
    pub(super) fn keep(&mut self, value: &Value) -> Result<()> {
        let kept = self.shared.keep(value);
        kept.ok_or_else(|| self.resolver.exceed("書籤、名稱與欄位等資料過大"))
    }

    /// 以指定的編號寫出 `value`，其中的參照已是輸出的編號。
    pub(super) fn put(&mut self, number: u32, value: &Value) -> Outcome<()> {
        self.out
            .object(reference(number), value, &mut Found::default())
    }

    pub(super) fn write(&mut self, value: &Value) -> Outcome<u32> {
        let number = self.allocate()?;
        self.put(number, value)?;
        Ok(number)
    }

    /// 來源的參照在輸出中的值。第一次用到的物件排入佇列。
    pub(super) fn reference(&mut self, id: ObjectRef, scope: &Scope) -> Result<Value> {
        if let Some(&number) = scope.get(&id) {
            return Ok(link(number));
        }
        if let Some(change) = self.changes.get(&id) {
            return Ok(change.map_or(Value::Null, link));
        }
        if self.resolver.presence(id) != Presence::Listed {
            return Ok(Value::Null);
        }
        // 加密字典不能寫出，正常的檔案只有 trailer 會參照。
        if self.resolver.encryption == Some(id) {
            return Err(Error::Malformed);
        }
        if let Some(&number) = self.numbers.get(&id) {
            return Ok(link(number));
        }
        let number = self.allocate()?;
        self.numbers.try_reserve(1).map_err(|_| Error::Limit)?;
        self.numbers.insert(id, number);
        let container = self.resolver.container(id);
        self.queue.add(id, container)?;
        Ok(link(number))
    }

    /// 物件照原樣複製時的編號。還沒有用到時為 `None`。
    pub(super) fn copied(&self, id: ObjectRef) -> Option<u32> {
        self.numbers.get(&id).copied()
    }

    /// 將來源的值改用輸出的編號。巢狀深度已由語法解析限制。
    pub(super) fn translate(&mut self, value: &Value, scope: &Scope) -> Result<Value> {
        Ok(match value {
            Value::Ref(id) => self.reference(*id, scope)?,
            Value::Array(items) => {
                let mut output = Vec::new();
                for item in items {
                    let item = self.translate(item, scope)?;
                    push(&mut output, item)?;
                }
                Value::Array(output)
            }
            Value::Dict(dict) if self.is_signature(dict) || self.is_script(dict) => Value::Null,
            Value::Dict(dict) => Value::Dict(Rc::new(self.entries(dict, scope)?)),
            value => value.clone(),
        })
    }

    /// 改用輸出的編號，並移除已不存在的項目。
    pub(super) fn entries(&mut self, dict: &Dict, scope: &Scope) -> Result<Dict> {
        self.note_files(dict)?;
        let mut output = Dict::new();
        for (key, value) in sorted(dict) {
            let is_mark = matches!(key.as_slice(), b"StructParent" | b"StructParents")
                && matches!(value, Value::Int(_));
            if is_mark && !self.keeps_structure {
                continue;
            }
            let value = self.translate(value, scope)?;
            if !matches!(value, Value::Null) {
                output.insert(key.clone(), value);
            }
        }
        Ok(output)
    }

    /// 附件的加密方式可能不同，須在寫出之前得知哪些串流是附件。
    fn note_files(&mut self, dict: &Dict) -> Result<()> {
        let is_file = matches!(
            field(dict, b"Type"),
            Some(Value::Name(name)) if matches!(name.as_slice(), b"Filespec" | b"F")
        );
        if is_file {
            self.attach(dict)?;
        }
        Ok(())
    }

    /// 記下檔案規格字典的附件。
    pub(super) fn attach(&mut self, dict: &Dict) -> Result<()> {
        if self.resolver.separates_attachments() {
            for value in [b"EF".as_slice(), b"RF"]
                .into_iter()
                .filter_map(|key| field(dict, key))
            {
                self.attachments.add(&mut self.resolver, value, 0)?;
            }
        }
        Ok(())
    }

    fn is_signature(&mut self, dict: &Dict) -> bool {
        let is_signed = dict.contains_key(b"ByteRange".as_slice())
            && matches!(field(dict, b"Contents"), Some(Value::Bytes(_)));
        if is_signed {
            self.tally.note(EditWarning::SignaturesRemoved);
        }
        is_signed
    }

    /// 由其他地方連到的程式碼動作。
    fn is_script(&mut self, dict: &Dict) -> bool {
        let is_script = dict.contains_key(b"JS".as_slice())
            && matches!(field(dict, b"S"), Some(Value::Name(name)) if name == b"JavaScript");
        self.tally.actions += usize::from(is_script);
        is_script
    }

    /// 只能由專屬的規則加入，不可沿著參照複製的物件。
    fn is_reserved(&self, dict: &Dict) -> bool {
        if let Some(Value::Name(kind)) = field(dict, b"Type") {
            match kind.as_slice() {
                b"Page" | b"Pages" | b"Catalog" | b"Template" | b"Annot" | b"Outlines"
                | b"Thread" | b"Bead" => return true,
                b"StructTreeRoot" | b"StructElem" => return !self.keeps_structure,
                _ => {}
            }
        }
        let has = |key: &[u8]| field(dict, key).is_some();
        // 省略 `Type` 的註解與欄位。
        (has(b"Subtype") && has(b"Rect")) || (has(b"FT") && (has(b"T") || has(b"Kids")))
    }

    fn object(&mut self, id: ObjectRef, turn: Turn) -> Outcome<()> {
        let number = self.copied(id).ok_or(Error::Malformed)?;
        self.resolver.next_object();
        let object = self.resolver.resolve(id)?;
        if !object.has_stream() {
            let value = match &*object.value {
                Value::Dict(dict) if self.is_reserved(dict) => Value::Null,
                value => self.translate(value, &Scope::new())?,
            };
            return self.put(number, &value);
        }
        if turn == Turn::First
            && self.resolver.separates_attachments()
            && field(object.value.dict()?, b"Type").is_none()
            && !self.attachments.contains(id)
        {
            return Ok(self.queue.postpone(id)?);
        }
        self.stream(&object, number)
    }

    /// 複製串流。資料只解密，不重新編碼。
    fn stream(&mut self, object: &Object<'a>, number: u32) -> Outcome<()> {
        let mut dict = object.value.dict()?.clone();
        // 不能寫出，略過則會遺漏內容。只有損壞的檔案才會參照到這裡。
        if matches!(field(&dict, b"Type"), Some(Value::Name(name)) if matches!(name.as_slice(), b"ObjStm" | b"XRef"))
        {
            return Err(Error::Malformed.into());
        }
        remove_crypt(&mut self.resolver, &mut dict)?;
        dict.remove(b"Length".as_slice());
        let mut dict = self.entries(&dict, &Scope::new())?;
        if self.bare.contains(&object.id) {
            if let Some(resources) = self.default_resources()? {
                dict.insert(b"Resources".to_vec(), resources);
            }
        }
        let usage = if self.attachments.contains(object.id) {
            Usage::Attachment
        } else {
            Usage::Content
        };
        let data = self.resolver.opened(object, usage)?;
        let resolver = &self.resolver;
        let check = || resolver.check_cancel();
        let id = reference(number);
        self.out
            .stream(id, dict, &data, &mut Found::default(), check)
    }
}

/// 複製外觀串流的方式。
#[derive(Debug, Clone, Copy)]
struct Style {
    is_widget: bool,
    /// 重複的頁面，各自複製一份。
    is_separate: bool,
}

/// 註解在輸出中的位置。
pub(super) struct Place {
    pub(super) page: u32,
    pub(super) id: Option<ObjectRef>,
    pub(super) number: u32,
    /// 同一頁第幾次出現。
    pub(super) copy: usize,
}

/// 順時針旋轉幾個 90 度。
fn quarters(rotation: Rotation) -> usize {
    match rotation {
        Rotation::R0 => 0,
        Rotation::R90 => 1,
        Rotation::R180 => 2,
        Rotation::R270 => 3,
    }
}
