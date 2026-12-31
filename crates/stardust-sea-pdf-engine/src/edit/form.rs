//! 表單欄位：由輸出頁面上的欄位往上建立，並合併預設資源。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::rc::Rc;

use super::copy::{Copier, Place, Scope};
use super::names::{Unique, fingerprint, rename_resources, sorted};
use super::{EditWarning, link};
use crate::Result;
use crate::font::name;
use crate::info::text;
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field, push};
use crate::syntax::resolver::Presence;
use crate::tolerate;
use crate::writer::Outcome;

/// 欄位的上層深度。
const MAX_DEPTH: usize = 32;
/// 計算沒有保留的欄位時，最多走訪的節點數。
const MAX_FIELDS: usize = 1 << 18;

/// 一類預設資源，例如 `Font`。
#[derive(Debug)]
enum Category {
    /// 名稱、內容與雜湊值。
    Named(BTreeMap<Vec<u8>, (Value, Option<[u8; 16]>)>),
    /// 不是字典，例如 `ProcSet`。
    Whole(Value),
}

/// 輸出檔的表單。
#[derive(Debug, Default)]
pub(super) struct Shared {
    fields: Vec<u32>,
    names: Unique,
    resources: BTreeMap<Vec<u8>, Category>,
    needs_appearances: bool,
    has_signature: bool,
}

impl Shared {
    /// `AcroForm` 的內容。沒有欄位與資源時為 `None`。
    pub(super) fn finish(self) -> Option<Value> {
        if self.fields.is_empty() && self.resources.is_empty() {
            return None;
        }
        let fields = self.fields.into_iter().map(link).collect();
        let mut form = Dict::from([(b"Fields".to_vec(), Value::Array(fields))]);
        let resources = self.resources.into_iter().map(|(key, category)| {
            let value = match category {
                Category::Named(items) => {
                    let items = items.into_iter().map(|(name, (value, _))| (name, value));
                    Value::Dict(Rc::new(items.collect()))
                }
                Category::Whole(value) => value,
            };
            (key, value)
        });
        let resources: Dict = resources.collect();
        if !resources.is_empty() {
            form.insert(b"DR".to_vec(), Value::Dict(Rc::new(resources)));
        }
        if self.needs_appearances {
            form.insert(b"NeedAppearances".to_vec(), Value::True);
        }
        if self.has_signature {
            form.insert(b"SigFlags".to_vec(), Value::Int(1));
        }
        Some(Value::Dict(Rc::new(form)))
    }
}

/// 一個來源的表單。
#[derive(Debug, Default)]
pub(super) struct Source {
    form: Option<Rc<Value>>,
    /// `Fields` 列出的欄位。
    listed: Vec<Value>,
    roots: HashSet<ObjectRef>,
    nodes: Vec<Node>,
    /// 頁面第幾次出現與來源欄位對應的節點。
    index: HashMap<(usize, ObjectRef), usize>,
    /// 最上層的名稱在輸出中的名稱。
    renamed: HashMap<(usize, Vec<u8>), Vec<u8>>,
    /// 至少有一個註解在輸出中的欄位。
    kept: HashSet<ObjectRef>,
    has_merged: bool,
    /// 改名的字型資源。
    fonts: HashMap<Vec<u8>, Vec<u8>>,
    /// 補給外觀串流的 `DR`。
    resources: Option<Value>,
}

/// 沒有自己的註解的欄位。
#[derive(Debug)]
struct Node {
    id: ObjectRef,
    number: u32,
    parent: Option<u32>,
    kids: Vec<u32>,
    /// 改名後的 `T`。
    name: Option<Vec<u8>>,
    kind: Option<Vec<u8>>,
    /// 本身或上層已有名稱。
    is_named: bool,
    /// 屬於 `AcroForm` 的 `Fields`。
    is_listed: bool,
}

impl<W: Write> Copier<'_, '_, W> {
    pub(super) fn open_form(&mut self, catalog: &Dict) -> Outcome<()> {
        let Some(value) = self.present(catalog, b"AcroForm") else {
            return Ok(());
        };
        let direct = self.resolver.direct_value(value)?;
        let form = direct.unwrap_or_else(|| Rc::new(value.clone()));
        let Value::Dict(dict) = &*form else {
            return Ok(());
        };
        if self.present(dict, b"XFA").is_some() {
            self.tally.note(EditWarning::XfaRemoved);
        }
        if let Some(value) = self.present(dict, b"Fields") {
            let direct = self.resolver.direct_value(value)?;
            if let Value::Array(items) = direct.as_deref().unwrap_or(value) {
                self.form.listed.clone_from(items);
                let ids = items.iter().filter_map(|item| item.reference().ok());
                self.form.roots = ids.collect();
            }
        }
        self.form.form = Some(form);
        Ok(())
    }

    /// 登記一個欄位註解，並回傳它的上層在輸出中的編號。
    pub(super) fn widget(&mut self, dict: &mut Dict, place: &Place) -> Outcome<Option<u32>> {
        let parent = match field(dict, b"Parent") {
            Some(Value::Ref(id)) => self.node(*id, place.copy)?,
            _ => None,
        };
        let above = parent.map(|at| &mut self.form.nodes[at]);
        let own = tolerate(name(&mut self.resolver, dict, b"FT"))?.flatten();
        let (number, kind, is_named, is_listed) = if let Some(node) = above {
            push(&mut node.kids, place.number)?;
            let kind = own.or_else(|| node.kind.clone());
            (Some(node.number), kind, node.is_named, node.is_listed)
        } else {
            let is_listed = place.id.is_some_and(|id| self.form.roots.contains(&id));
            (None, own, false, is_listed)
        };
        if is_listed {
            self.merge_resources()?;
            if number.is_none() {
                push(&mut self.shared.form.fields, place.number)?;
                self.add_defaults(dict);
            }
            if let Some(id) = place.id {
                self.form.kept.insert(id);
            }
            if !is_named {
                if let Some(name) = self.rename(dict, place.copy)? {
                    dict.insert(b"T".to_vec(), Value::Bytes(name));
                }
            }
        }
        self.shared.form.has_signature |= is_listed && kind.as_deref() == Some(b"Sig");
        self.unsign(dict, kind.as_deref());
        Ok(number)
    }

    /// 移除簽章的值，保留欄位。
    fn unsign(&mut self, dict: &mut Dict, kind: Option<&[u8]>) {
        if kind != Some(b"Sig") {
            return;
        }
        dict.remove(b"DV".as_slice());
        if dict
            .remove(b"V".as_slice())
            .is_some_and(|value| !matches!(value, Value::Null))
        {
            self.tally.note(EditWarning::SignaturesRemoved);
        }
    }

    /// 將表單的 `DA` 與 `Q` 寫到最上層的欄位。
    fn add_defaults(&self, dict: &mut Dict) {
        let Some(Ok(form)) = self.form.form.as_deref().map(Value::dict) else {
            return;
        };
        for key in [b"DA".as_slice(), b"Q"] {
            if let Some(value) = field(form, key).filter(|_| field(dict, key).is_none()) {
                dict.insert(key.to_vec(), value.clone());
            }
        }
    }

    /// 欄位節點的索引，連同所有上層一起建立。
    fn node(&mut self, id: ObjectRef, copy: usize) -> Outcome<Option<usize>> {
        let mut chain: Vec<(ObjectRef, Rc<Value>)> = Vec::new();
        let mut next = Some(id);
        let mut above = None;
        while let Some(id) = next.take() {
            if let Some(&at) = self.form.index.get(&(copy, id)) {
                above = Some(at);
                break;
            }
            // 頁面不是欄位。
            if self.changes.contains_key(&id) || self.resolver.presence(id) != Presence::Listed {
                break;
            }
            if chain.len() >= MAX_DEPTH || chain.iter().any(|(seen, _)| *seen == id) {
                let message = "表單欄位的上層超過 32 層，或互相參照";
                return Err(self.resolver.exceed(message).into());
            }
            let object = self.resolver.dereference(id)?;
            let Value::Dict(dict) = &*object.value else {
                break;
            };
            next = field(dict, b"Parent").and_then(|parent| parent.reference().ok());
            chain.push((id, object.value));
        }
        for (id, value) in chain.into_iter().rev() {
            let dict = value.dict()?;
            let parent = above.map(|at| &self.form.nodes[at]);
            let kind = parent.and_then(|parent| parent.kind.clone());
            let was_named = parent.is_some_and(|parent| parent.is_named);
            let is_listed =
                parent.map_or_else(|| self.form.roots.contains(&id), |parent| parent.is_listed);
            let parent = parent.map(|parent| parent.number);
            let own = tolerate(name(&mut self.resolver, dict, b"FT"))?.flatten();
            let number = self.allocate()?;
            let mut node = Node {
                id,
                number,
                parent,
                kids: Vec::new(),
                name: None,
                kind: own.or(kind),
                is_named: was_named || field(dict, b"T").is_some(),
                is_listed,
            };
            if is_listed && !was_named {
                node.name = self.rename(dict, copy)?;
            }
            match above {
                Some(at) => push(&mut self.form.nodes[at].kids, number)?,
                None if is_listed => push(&mut self.shared.form.fields, number)?,
                None => {}
            }
            let at = self.form.nodes.len();
            push(&mut self.form.nodes, node)?;
            self.form.index.insert((copy, id), at);
            self.form.kept.insert(id);
            above = Some(at);
        }
        Ok(above)
    }

    /// 最上層的 `T` 在輸出中的名稱。沒有名稱時為 `None`。
    fn rename(&mut self, dict: &Dict, copy: usize) -> Outcome<Option<Vec<u8>>> {
        let Some(value) = self.present(dict, b"T") else {
            return Ok(None);
        };
        let direct = self.resolver.direct_value(value)?;
        let Value::Bytes(original) = direct.as_deref().unwrap_or(value) else {
            return Ok(None);
        };
        // 同一份頁面內原本就同名的欄位維持相連。
        let key = (copy, original.clone());
        if let Some(name) = self.form.renamed.get(&key) {
            return Ok(Some(name.clone()));
        }
        // 名稱會保留三份：來源、輸出與比較用的文字。
        let kept = self.shared.charge(original.len().saturating_mul(4) + 256);
        kept.ok_or_else(|| self.resolver.exceed("表單欄位的名稱過長"))?;
        let decoded = |name: &[u8]| text(name, usize::MAX).0.into_bytes();
        let (name, is_changed) = self.shared.form.names.claim_by(original, decoded);
        self.tally.renamed_fields += usize::from(is_changed);
        self.form.renamed.insert(key, name.clone());
        Ok(Some(name))
    }

    /// 寫出欄位節點，並計算沒有保留的欄位。
    pub(super) fn close_form(&mut self) -> Outcome<()> {
        if let Some(Ok(form)) = self.form.form.clone().as_deref().map(Value::dict) {
            if !self.form.kept.is_empty() {
                let needs = tolerate(
                    self.resolver
                        .settled(field(form, b"NeedAppearances").unwrap_or(&Value::Null)),
                )?
                .flatten();
                let needs = needs.as_deref().or(field(form, b"NeedAppearances"));
                self.shared.form.needs_appearances |= matches!(needs, Some(Value::True));
            }
        }
        for node in std::mem::take(&mut self.form.nodes) {
            self.current = node.id;
            self.resolver.next_object();
            let object = self.resolver.dereference(node.id)?;
            let mut dict = object.value.dict()?.clone();
            for key in [b"Kids".as_slice(), b"Parent", b"P"] {
                dict.remove(key);
            }
            self.remove_triggers(&mut dict);
            self.unsign(&mut dict, node.kind.as_deref());
            if node.is_listed && node.parent.is_none() {
                self.add_defaults(&mut dict);
            }
            self.default_appearance(&mut dict)?;
            if let Some(name) = node.name {
                dict.insert(b"T".to_vec(), Value::Bytes(name));
            }
            let mut output = self.entries(&dict, &Scope::new())?;
            let kids = node.kids.into_iter().map(link).collect();
            output.insert(b"Kids".to_vec(), Value::Array(kids));
            if let Some(parent) = node.parent {
                output.insert(b"Parent".to_vec(), link(parent));
            }
            self.put(node.number, &Value::Dict(Rc::new(output)))?;
        }
        self.count_lost()
    }

    /// 計算 `Fields` 內沒有任何註解在輸出中的欄位。
    fn count_lost(&mut self) -> Outcome<()> {
        let mut waiting = std::mem::take(&mut self.form.listed);
        let mut seen = HashSet::new();
        while let Some(value) = waiting.pop() {
            let Value::Ref(id) = value else {
                self.tally.fields += usize::from(matches!(value, Value::Dict(_)));
                continue;
            };
            if !seen.insert(id) || self.resolver.presence(id) != Presence::Listed {
                continue;
            }
            if seen.len() > MAX_FIELDS {
                return Err(self.resolver.exceed("表單欄位過多").into());
            }
            self.current = id;
            self.resolver.next_object();
            let kept = self.form.kept.contains(&id);
            let Some(object) = tolerate(self.resolver.dereference(id))? else {
                self.tally.fields += usize::from(!kept);
                continue;
            };
            let Value::Dict(dict) = &*object.value else {
                continue;
            };
            let fields = tolerate(self.child_fields(dict))?.unwrap_or_default();
            if fields.is_empty() {
                self.tally.fields += usize::from(!kept);
                if !kept && matches!(field(dict, b"FT"), Some(Value::Name(kind)) if kind == b"Sig")
                {
                    self.unsign(&mut Dict::clone(dict), Some(b"Sig"));
                }
            } else if waiting.len().saturating_add(fields.len()) > MAX_FIELDS {
                return Err(self.resolver.exceed("表單欄位過多").into());
            }
            waiting.extend(fields);
        }
        Ok(())
    }

    /// `Kids` 內自己有名稱的欄位。其餘是同一個欄位的註解。
    fn child_fields(&mut self, dict: &Dict) -> Result<Vec<Value>> {
        let Some(value) = self.present(dict, b"Kids") else {
            return Ok(Vec::new());
        };
        let direct = self.resolver.direct_value(value)?;
        let Value::Array(items) = direct.as_deref().unwrap_or(value) else {
            return Ok(Vec::new());
        };
        let mut fields = Vec::new();
        for item in items {
            self.resolver.next_object();
            let Value::Ref(id) = item else { continue };
            if self.resolver.presence(*id) != Presence::Listed {
                continue;
            }
            let object = tolerate(self.resolver.dereference(*id))?;
            let is_field = object.is_some_and(
                |object| matches!(&*object.value, Value::Dict(kid) if field(kid, b"T").is_some()),
            );
            if is_field {
                push(&mut fields, item.clone())?;
            }
        }
        Ok(fields)
    }

    /// `DA` 改用合併後的字型名稱。
    pub(super) fn default_appearance(&mut self, dict: &mut Dict) -> Outcome<()> {
        let Some(value) = self.present(dict, b"DA").cloned() else {
            return Ok(());
        };
        self.merge_resources()?;
        if self.form.fonts.is_empty() {
            return Ok(());
        }
        let direct = self.resolver.direct_value(&value)?;
        if let Value::Bytes(text) = direct.as_deref().unwrap_or(&value) {
            let text = rename_resources(text, &self.form.fonts);
            dict.insert(b"DA".to_vec(), Value::Bytes(text));
        }
        Ok(())
    }

    /// 這個來源的 `DR`，供沒有資源的外觀串流使用。
    pub(super) fn default_resources(&mut self) -> Outcome<Option<Value>> {
        if self.form.resources.is_none() {
            let Some(form) = self.form.form.clone() else {
                return Ok(None);
            };
            let Some(value) = self.present(form.dict()?, b"DR") else {
                return Ok(None);
            };
            let mut value = self.translate(value, &Scope::new())?;
            if !matches!(value, Value::Ref(_)) {
                value = link(self.write(&value)?);
            }
            self.form.resources = Some(value);
        }
        Ok(self.form.resources.clone())
    }

    /// 將這個來源的 `DR` 併入輸出。內容不同而同名的資源改名。
    fn merge_resources(&mut self) -> Outcome<()> {
        if std::mem::replace(&mut self.form.has_merged, true) {
            return Ok(());
        }
        let Some(form) = self.form.form.clone() else {
            return Ok(());
        };
        let Some(value) = self.present(form.dict()?, b"DR") else {
            return Ok(());
        };
        let direct = self.resolver.direct_value(value)?;
        let Value::Dict(resources) = direct.as_deref().unwrap_or(value) else {
            return Ok(());
        };
        for (key, value) in sorted(resources) {
            let Some(direct) = tolerate(self.resolver.direct_value(value))? else {
                continue;
            };
            match direct.as_deref().unwrap_or(value) {
                Value::Dict(items) => self.merge_category(key, items)?,
                Value::Null => {}
                _ => {
                    if !self.shared.form.resources.contains_key(key) {
                        let value = self.translate(value, &Scope::new())?;
                        self.keep(&value)?;
                        let whole = Category::Whole(value);
                        self.shared.form.resources.insert(key.clone(), whole);
                    }
                }
            }
        }
        Ok(())
    }

    fn merge_category(&mut self, key: &[u8], items: &Dict) -> Outcome<()> {
        for (name, value) in sorted(items) {
            // 只有一個來源時不會同名，不必比較。
            let digest = if self.shared.is_merge {
                fingerprint(&mut self.resolver, value)?
            } else {
                None
            };
            let resources = &self.shared.form.resources;
            let known = match resources.get(key) {
                Some(Category::Named(known)) => Some(known),
                Some(Category::Whole(_)) => return Ok(()),
                None => None,
            };
            let is_used = |name: &[u8]| known.is_some_and(|known| known.contains_key(name));
            let mut output = name.clone();
            if let Some((_, other)) = known.and_then(|known| known.get(name)) {
                if digest.is_some() && digest == *other {
                    continue;
                }
                // 新名稱也不可與這個來源的其他資源相同。
                let mut number = 2_usize;
                while is_used(&output) || items.contains_key(&output) {
                    output = [name.as_slice(), format!("-{number}").as_bytes()].concat();
                    number += 1;
                }
                if key == b"Font" {
                    self.form.fonts.insert(name.clone(), output.clone());
                }
            }
            let value = self.translate(value, &Scope::new())?;
            self.keep(&value)?;
            let named = Category::Named(BTreeMap::new());
            let category = self.shared.form.resources.entry(key.to_vec());
            if let Category::Named(known) = category.or_insert(named) {
                known.insert(output, (value, digest));
            }
        }
        Ok(())
    }
}
