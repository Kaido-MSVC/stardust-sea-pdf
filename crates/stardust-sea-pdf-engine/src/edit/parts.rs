//! 文件層級的資料：頁面標籤、圖層、附件，以及 Catalog 的其他項目。

use std::collections::HashSet;
use std::io::Write;
use std::rc::Rc;

use super::copy::{Copier, Scope};
use super::{EditWarning, Placement, dictionary, integer, link};
use crate::content::Layers;
use crate::info::{InfoCause, InfoPart, Range, Walker};
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field, push};
use crate::writer::Outcome;
use crate::{Error, Result, tolerate};

/// 圖層設定的項目數與巢狀深度。
const MAX_LAYERS: usize = 1 << 16;
const MAX_LAYER_DEPTH: usize = 32;

/// 一頁的標籤。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Label {
    style: Option<&'static [u8]>,
    prefix: Rc<str>,
    number: usize,
}

impl Label {
    fn plain(number: usize) -> Self {
        Self {
            style: Some(b"D"),
            prefix: "".into(),
            number,
        }
    }

    /// 接在 `earlier` 之後，屬於同一個範圍。
    fn follows(&self, earlier: &Self) -> bool {
        self.style == earlier.style
            && self.prefix == earlier.prefix
            && (self.style.is_none() || earlier.number.checked_add(1) == Some(self.number))
    }

    fn value(&self) -> Value {
        let mut entries = Dict::new();
        if let Some(style) = self.style {
            entries.insert(b"S".to_vec(), Value::Name(style.to_vec()));
            entries.insert(b"St".to_vec(), integer(self.number));
        }
        if !self.prefix.is_empty() {
            let mut bytes = b"\xfe\xff".to_vec();
            if self.prefix.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
                bytes = self.prefix.as_bytes().to_vec();
            } else {
                bytes.extend(self.prefix.encode_utf16().flat_map(u16::to_be_bytes));
            }
            entries.insert(b"P".to_vec(), Value::Bytes(bytes));
        }
        Value::Dict(Rc::new(entries))
    }
}

/// `PageLabels` 的內容，連續的標籤合併成一個範圍。
pub(super) fn label_tree(labels: &[Option<Label>]) -> Value {
    let mut items = Vec::new();
    let mut previous: Option<&Label> = None;
    for (at, label) in labels.iter().enumerate() {
        let Some(label) = label else { continue };
        if previous.is_none_or(|earlier| !label.follows(earlier)) {
            items.push(integer(at));
            items.push(label.value());
        }
        previous = Some(label);
    }
    dictionary([(b"Nums", Value::Array(items))])
}

/// 輸出檔的圖層設定。
#[derive(Debug, Default)]
pub(super) struct Layering {
    all: Vec<Value>,
    hidden: Vec<Value>,
    order: Vec<Value>,
    groups: Vec<Value>,
    locked: Vec<Value>,
    states: Vec<Value>,
}

impl Layering {
    /// `OCProperties` 的內容。沒有圖層時為 `None`。
    pub(super) fn finish(self) -> Option<Value> {
        if self.all.is_empty() {
            return None;
        }
        let mut config = Dict::from([(b"BaseState".to_vec(), Value::Name(b"ON".to_vec()))]);
        for (key, items) in [
            (b"OFF".as_slice(), self.hidden),
            (b"Order", self.order),
            (b"RBGroups", self.groups),
            (b"Locked", self.locked),
            (b"AS", self.states),
        ] {
            if !items.is_empty() {
                config.insert(key.to_vec(), Value::Array(items));
            }
        }
        Some(dictionary([
            (b"OCGs", Value::Array(self.all)),
            (b"D", Value::Dict(Rc::new(config))),
        ]))
    }
}

impl<W: Write> Copier<'_, '_, W> {
    pub(super) fn document_level(
        &mut self,
        catalog: &Dict,
        placements: &[Placement],
    ) -> Outcome<()> {
        self.resolver.next_object();
        self.labels(catalog, placements)?;
        self.bookmarks(catalog)?;
        self.files(catalog)?;
        self.settings(catalog)?;
        self.removals(catalog)?;
        Ok(())
    }

    /// 每一頁保留在來源顯示的標籤。
    fn labels(&mut self, catalog: &Dict, placements: &[Placement]) -> Outcome<()> {
        if !self.shared.has_labels {
            return Ok(());
        }
        let (specs, mut cache) = (&self.specs, None);
        let ranges = self.resolver.detached(|resolver| {
            let mut walker = Walker::new(resolver, specs, &mut cache);
            walker.label_ranges(catalog)
        })?;
        let ranges: Vec<(Range, Rc<str>)> = ranges
            .into_iter()
            .map(|range| {
                let prefix = range.prefix.as_str().into();
                (range, prefix)
            })
            .collect();
        for placement in placements {
            let after = ranges.partition_point(|(range, _)| range.first <= placement.page);
            let label = match after.checked_sub(1).and_then(|at| ranges.get(at)) {
                None => Label::plain(placement.page + 1),
                Some((range, prefix)) => {
                    let styles = [b"D".as_slice(), b"R", b"r", b"A", b"a"];
                    Label {
                        style: styles.into_iter().find(|style| *style == range.style),
                        prefix: Rc::clone(prefix),
                        number: range.start.saturating_add(placement.page - range.first),
                    }
                }
            };
            self.shared.labels[placement.position] = Some(label);
        }
        Ok(())
    }

    /// 文件層級的附件。
    fn files(&mut self, catalog: &Dict) -> Outcome<()> {
        let (specs, mut cache) = (&self.specs, None);
        let (files, warnings) = self.resolver.detached(|resolver| {
            let mut walker = Walker::new(resolver, specs, &mut cache);
            let files = walker.named(catalog, b"EmbeddedFiles", InfoPart::Attachments)?;
            Ok::<_, Error>((files, walker.warnings))
        })?;
        for warning in warnings {
            match warning.cause {
                InfoCause::Truncated => return Err(self.resolver.exceed("附件過多").into()),
                InfoCause::Skipped { count } => self.tally.files += count,
            }
        }
        for (key, value) in files {
            self.resolver.next_object();
            // 名稱樹的值一定是檔案規格，即使省略了 `Type`。
            let direct = self.resolver.direct_value(&value)?;
            let Value::Dict(dict) = direct.as_deref().unwrap_or(&value) else {
                self.tally.files += 1;
                continue;
            };
            self.attach(dict)?;
            let value = self.translate(&value, &Scope::new())?;
            let (name, is_changed) = self.shared.file_names.claim(&key);
            self.tally.renamed_files += usize::from(is_changed);
            self.keep(&value)?;
            self.keep(&Value::Array(vec![Value::Bytes(name.clone()); 3]))?;
            self.shared.files.insert(name, value);
        }
        if let Some(value) = self.present(catalog, b"AF") {
            let direct = self.resolver.direct_value(value)?;
            if let Value::Array(items) = direct.as_deref().unwrap_or(value) {
                for item in items {
                    let item = self.translate(item, &Scope::new())?;
                    self.keep(&item)?;
                    push(&mut self.shared.associated, item)?;
                }
            }
        }
        Ok(())
    }

    /// 語言、色彩、標題與作者等設定。
    fn settings(&mut self, catalog: &Dict) -> Outcome<()> {
        let is_first = !self.shared.is_started;
        for (key, warning) in [
            (b"Lang".as_slice(), EditWarning::LanguageRemoved),
            (b"URI", EditWarning::LanguageRemoved),
            (b"OutputIntents", EditWarning::OutputIntentsRemoved),
        ] {
            if self.present(catalog, key).is_some() && !self.shared.common.contains(&key) {
                self.tally.note(warning);
            } else if is_first {
                self.adopt(catalog, key)?;
            }
        }
        let info = self.resolver.info().cloned();
        let info = info.filter(|value| match value {
            Value::Ref(id) => {
                self.resolver.presence(*id) == crate::syntax::resolver::Presence::Listed
            }
            value => matches!(value, Value::Dict(_)),
        });
        if !is_first {
            if info.is_some() || self.present(catalog, b"Metadata").is_some() {
                self.tally.note(EditWarning::MetadataRemoved);
            }
            return Ok(());
        }
        if let Some(info) = info {
            // 舊的產生器會重複寫出標題等欄位，此時採用最後一個。只有資訊損壞時，頁面仍可輸出。
            let direct = self
                .resolver
                .detached(|resolver| resolver.direct_value(&info));
            match tolerate(direct)? {
                Some(direct) => {
                    let info = direct.as_deref().unwrap_or(&info);
                    let value = self.translate(info, &Scope::new())?;
                    self.shared.info = Some(link(self.write(&value)?));
                }
                None => self.tally.note(EditWarning::MetadataUnreadable),
            }
        }
        for key in [
            b"Metadata".as_slice(),
            b"PageLayout",
            b"PageMode",
            b"Extensions",
        ] {
            self.adopt(catalog, key)?;
        }
        if let Some(value) = self.present(catalog, b"ViewerPreferences") {
            let direct = self.resolver.direct_value(value)?;
            if let Value::Dict(dict) = direct.as_deref().unwrap_or(value) {
                let mut dict = Dict::clone(dict);
                // 頁碼已經改變。
                dict.remove(b"PrintPageRange".as_slice());
                let value = self.translate(&Value::Dict(Rc::new(dict)), &Scope::new())?;
                self.keep(&value)?;
                self.shared
                    .catalog
                    .insert(b"ViewerPreferences".to_vec(), value);
            }
        }
        if self.claims_conformance(catalog)? {
            self.tally.note(EditWarning::ConformanceUnverified);
        }
        if self.keeps_structure {
            for key in [b"StructTreeRoot".as_slice(), b"MarkInfo"] {
                self.adopt(catalog, key)?;
            }
        }
        Ok(())
    }

    /// 將 Catalog 的項目寫入輸出。
    fn adopt(&mut self, catalog: &Dict, key: &[u8]) -> Outcome<()> {
        if let Some(value) = field(catalog, key) {
            let value = self.translate(value, &Scope::new())?;
            if !matches!(value, Value::Null) {
                self.keep(&value)?;
                self.shared.catalog.insert(key.to_vec(), value);
            }
        }
        Ok(())
    }

    /// XMP 含有 PDF/A 或 PDF/UA 的宣告。無法讀取時視為沒有。
    fn claims_conformance(&mut self, catalog: &Dict) -> Result<bool> {
        let Some(Value::Ref(id)) = self.present(catalog, b"Metadata").cloned() else {
            return Ok(false);
        };
        let Some(object) = tolerate(self.resolver.dereference(id))? else {
            return Ok(false);
        };
        if !object.has_stream() {
            return Ok(false);
        }
        let data = tolerate(self.resolver.decode(&object))?;
        Ok(data.is_some_and(|data| {
            [b"pdfaid".as_slice(), b"pdfuaid"]
                .iter()
                .any(|name| data.windows(name.len()).any(|part| part == *name))
        }))
    }

    /// 列出沒有保留的內容。
    fn removals(&mut self, catalog: &Dict) -> Outcome<()> {
        let names = match self.present(catalog, b"Names") {
            Some(value) => {
                let direct = tolerate(self.resolver.direct_value(value))?.flatten();
                match direct.as_deref().unwrap_or(value) {
                    Value::Dict(dict) => Dict::clone(dict),
                    _ => Dict::new(),
                }
            }
            None => Dict::new(),
        };
        let has = |dict: &Dict, keys: &[&[u8]]| {
            let mut keys = keys.iter();
            keys.any(|key| self.present(dict, key).is_some())
        };
        let structure: &[&[u8]] = if self.keeps_structure {
            &[]
        } else {
            &[b"StructTreeRoot"]
        };
        let found = [
            (
                has(catalog, &[b"OpenAction", b"AA"]) || has(&names, &[b"JavaScript"]),
                EditWarning::ScriptsRemoved,
            ),
            (
                has(catalog, &[b"Perms", b"DSS", b"Legal"]),
                EditWarning::SignaturesRemoved,
            ),
            (has(catalog, structure), EditWarning::StructureRemoved),
            (
                has(catalog, &[b"Threads", b"Collection"])
                    || has(&names, &[b"Pages", b"Templates"]),
                EditWarning::ExtrasRemoved,
            ),
        ];
        for (is_found, warning) in found {
            if is_found {
                self.tally.note(warning);
            }
        }
        Ok(())
    }

    /// 頁面用到的圖層與預設狀態。
    pub(super) fn layers(&mut self, catalog: &Dict) -> Outcome<()> {
        let Some(value) = self.present(catalog, b"OCProperties") else {
            return Ok(());
        };
        self.resolver.next_object();
        let read = self.read_layers(value);
        if tolerate(read)?.is_none() {
            self.tally.note(EditWarning::LayerSettingsRemoved);
        }
        Ok(())
    }

    fn read_layers(&mut self, value: &Value) -> Result<()> {
        let direct = self.resolver.direct_value(value)?;
        let properties = direct.as_deref().unwrap_or(value).dict()?;
        let configs = self.list(properties, b"Configs")?;
        if !configs.is_empty() {
            self.tally.note(EditWarning::LayerSettingsRemoved);
        }
        let states = Layers::read(&mut self.resolver)?;
        let mut config = Dict::new();
        if let Some(value) = self.present(properties, b"D") {
            let direct = self.resolver.direct_value(value)?;
            config = direct.as_deref().unwrap_or(value).dict()?.clone();
        }
        let mut left = MAX_LAYERS;
        let mut seen: HashSet<ObjectRef> = HashSet::new();
        let mut all = self.list(properties, b"OCGs")?;
        for key in [b"ON".as_slice(), b"OFF"] {
            all.extend(self.list(&config, key)?);
        }
        for item in all {
            let Value::Ref(id) = item else { continue };
            let Some(number) = self.copied(id).filter(|_| seen.insert(id)) else {
                continue;
            };
            left = self.spend(left)?;
            push(&mut self.shared.layers.all, link(number))?;
            if !states.is_shown(id) {
                push(&mut self.shared.layers.hidden, link(number))?;
            }
        }
        let order = self.list(&config, b"Order")?;
        let order = self.remaining(&order, 0, &mut left)?;
        self.shared.layers.order.extend(order);
        let locked = self.list(&config, b"Locked")?;
        let locked = self.remaining(&locked, 0, &mut left)?;
        self.shared.layers.locked.extend(locked);
        for group in self.list(&config, b"RBGroups")? {
            let direct = self.resolver.direct_value(&group)?;
            if let Value::Array(items) = direct.as_deref().unwrap_or(&group) {
                let kept = self.remaining(items, 0, &mut left)?;
                if !kept.is_empty() {
                    push(&mut self.shared.layers.groups, Value::Array(kept))?;
                }
            }
        }
        for usage in self.list(&config, b"AS")? {
            let direct = self.resolver.direct_value(&usage)?;
            let Value::Dict(usage) = direct.as_deref().unwrap_or(&usage) else {
                continue;
            };
            let items = self.list(usage, b"OCGs")?;
            let kept = self.remaining(&items, 0, &mut left)?;
            if kept.is_empty() {
                continue;
            }
            let mut output = Dict::from([(b"OCGs".to_vec(), Value::Array(kept))]);
            for key in [b"Event".as_slice(), b"Category"] {
                if let Some(value) = self.present(usage, key) {
                    let settled = self.resolver.settled(value)?;
                    let value = settled.as_deref().unwrap_or(value).clone();
                    self.keep(&value)?;
                    output.insert(key.to_vec(), value);
                }
            }
            push(&mut self.shared.layers.states, Value::Dict(Rc::new(output)))?;
        }
        Ok(())
    }

    fn spend(&self, left: usize) -> Result<usize> {
        let rest = left.checked_sub(1);
        rest.ok_or_else(|| self.resolver.exceed("圖層設定過多"))
    }

    /// 陣列欄位的元素。沒有或不是陣列時是空的。
    fn list(&mut self, dict: &Dict, key: &[u8]) -> Result<Vec<Value>> {
        let Some(value) = self.present(dict, key) else {
            return Ok(Vec::new());
        };
        let direct = self.resolver.direct_value(value)?;
        Ok(match direct.as_deref().unwrap_or(value) {
            Value::Array(items) => items.clone(),
            _ => Vec::new(),
        })
    }

    /// 只留下仍存在的圖層。沒有圖層的子陣列與它的標題一併移除。
    fn remaining(&mut self, items: &[Value], depth: usize, left: &mut usize) -> Result<Vec<Value>> {
        if depth > MAX_LAYER_DEPTH {
            return Err(self.resolver.exceed("圖層的階層超過 32 層"));
        }
        let mut output = Vec::new();
        let mut has_layer = false;
        for item in items {
            *left = self.spend(*left)?;
            if let Value::Ref(id) = item {
                if let Some(number) = self.copied(*id) {
                    has_layer = true;
                    output.push(link(number));
                    continue;
                }
            }
            let direct = match item {
                Value::Ref(_) => tolerate(self.resolver.direct_value(item))?.flatten(),
                _ => None,
            };
            match direct.as_deref().unwrap_or(item) {
                Value::Array(items) => {
                    let kept = self.remaining(items, depth + 1, left)?;
                    if !kept.is_empty() {
                        has_layer = true;
                        output.push(Value::Array(kept));
                    }
                }
                title @ Value::Bytes(_) => {
                    self.keep(title)?;
                    output.push(title.clone());
                }
                _ => {}
            }
        }
        if !has_layer {
            output.clear();
        }
        Ok(output)
    }
}
