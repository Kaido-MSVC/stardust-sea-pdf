//! 目的地、動作與書籤。

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::rc::Rc;

use super::copy::{Copier, Scope};
use super::{Assembler, link};
use crate::font::{lookup, name};
use crate::info::{InfoCause, Walker};
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field, push};
use crate::writer::Outcome;
use crate::{Error, Result, tolerate};

/// 整份輸出的書籤數與階層。
const MAX_BOOKMARKS: usize = 1 << 16;
const MAX_DEPTH: usize = 64;
/// 一個註解或書籤的動作數。
const MAX_ACTIONS: usize = 256;

/// 仍然有效的具名目的地在輸出中的名稱。
#[derive(Debug, Default)]
pub(super) struct Names {
    strings: HashMap<Vec<u8>, Vec<u8>>,
    /// 舊式的 `Dests` 字典。
    legacy: HashMap<Vec<u8>, Vec<u8>>,
}

/// 書籤或註解的目標。
#[derive(Debug, Default)]
pub(super) struct Goal {
    /// `Dest` 或 `A` 與它的值。
    pub(super) kept: Option<(&'static [u8], Value)>,
    /// 有目標不在輸出中。
    pub(super) is_lost: bool,
}

/// 輸出的書籤。
#[derive(Debug)]
pub(super) struct Bookmark {
    /// 標題、顏色與樣式，以及仍有效的目標。
    entries: Dict,
    is_open: bool,
    children: Vec<Bookmark>,
}

/// 讀取書籤期間的狀態。
#[derive(Default)]
struct Trail {
    seen: HashSet<ObjectRef>,
}

impl<W: Write> Copier<'_, '_, W> {
    /// 改寫具名目的地。頁面必須已有編號。
    pub(super) fn read_destinations(&mut self) -> Outcome<()> {
        self.current = self.resolver.root();
        let (specs, mut cache) = (&self.specs, None);
        let names = self
            .resolver
            .detached(|resolver| Walker::new(resolver, specs, &mut cache).names())?;
        for warning in &names.warnings {
            match warning.cause {
                InfoCause::Truncated => {
                    return Err(self.resolver.exceed("具名目的地過多").into());
                }
                InfoCause::Skipped { count } => self.tally.destinations += count,
            }
        }
        for (table, is_legacy) in [(&names.strings, false), (&names.legacy, true)] {
            for (key, value) in super::names::sorted(table) {
                self.resolver.next_object();
                let direct = tolerate(self.resolver.direct_value(value))?;
                let value = direct
                    .as_ref()
                    .map(|direct| direct.as_deref().unwrap_or(value));
                let found = match value {
                    Some(value) => self.explicit(value)?,
                    None => None,
                };
                let Some(value) = found else {
                    self.tally.destinations += 1;
                    continue;
                };
                let (name, is_changed) = self.shared.destination_names.claim(key);
                self.tally.renamed_destinations += usize::from(is_changed);
                self.keep(&value)?;
                // 對照表、已使用的名稱與輸出各保留一份。
                self.keep(&Value::Array(vec![Value::Bytes(name.clone()); 4]))?;
                let table = if is_legacy {
                    &mut self.names.legacy
                } else {
                    &mut self.names.strings
                };
                table.insert(key.clone(), name.clone());
                self.shared.destinations.insert(name, value);
            }
        }
        Ok(())
    }

    /// 明確或具名的目的地在輸出中的值。頁面不在輸出中時為 `None`。
    fn destination(&mut self, value: &Value) -> Result<Option<Value>> {
        let Some(direct) = tolerate(self.resolver.direct_value(value))? else {
            return Ok(None);
        };
        let value = direct.as_deref().unwrap_or(value);
        // 兩種具名方式互相備援。
        let (first, second, key) = match value {
            Value::Name(key) => (&self.names.legacy, &self.names.strings, key),
            Value::Bytes(key) => (&self.names.strings, &self.names.legacy, key),
            value => return self.explicit(value),
        };
        let found = first.get(key).or_else(|| second.get(key));
        Ok(found.cloned().map(Value::Bytes))
    }

    /// `[頁面 /XYZ 左 上 倍率]` 等陣列，或內含這個陣列的字典。
    fn explicit(&mut self, value: &Value) -> Result<Option<Value>> {
        let inner = match value {
            Value::Dict(dict) => match field(dict, b"D") {
                Some(value) => match tolerate(self.resolver.direct_value(value))? {
                    Some(direct) => Some(direct.unwrap_or_else(|| Rc::new(value.clone()))),
                    None => return Ok(None),
                },
                None => None,
            },
            _ => None,
        };
        let Value::Array(items) = inner.as_deref().unwrap_or(value) else {
            return Ok(None);
        };
        let Some((first, rest)) = items.split_first() else {
            return Ok(None);
        };
        let page = match first {
            Value::Ref(id) => Some(*id),
            // 以整數表示的頁面由 0 起算。
            value => {
                let index = value.unsigned().ok();
                index.and_then(|index| Some(self.specs.get(index)?.object))
            }
        };
        let number = page
            .and_then(|id| Some((id, self.changes.get(&id).copied().flatten()?)))
            // 註解也在對照表內，但不是頁面。
            .filter(|(id, _)| self.originals.contains(id));
        let Some((_, number)) = number else {
            return Ok(None);
        };
        let mut output = vec![link(number)];
        // 縮放方式與至多四個數值。
        for value in rest.iter().take(5) {
            let value = tolerate(self.resolver.direct_value(value))?
                .flatten()
                .map_or_else(|| value.clone(), |value| (*value).clone());
            output.push(match value {
                Value::Name(_) | Value::Int(_) | Value::Real(_) | Value::Long(_) => value,
                _ => Value::Null,
            });
        }
        if output.len() == 1 {
            output.push(Value::Name(b"Fit".to_vec()));
        }
        Ok(Some(Value::Array(output)))
    }

    /// 書籤或註解的 `Dest` 與 `A`。
    pub(super) fn target(&mut self, dict: &Dict, scope: &Scope) -> Result<Goal> {
        if let Some(value) = field(dict, b"Dest") {
            let found = self.destination(value)?;
            return Ok(Goal {
                is_lost: found.is_none(),
                kept: found.map(|value| (b"Dest".as_slice(), value)),
            });
        }
        let Some(value) = self.present(dict, b"A") else {
            return Ok(Goal::default());
        };
        let (actions, is_lost) = self.actions(value, scope)?;
        let mut actions = actions.into_iter();
        let kept = actions.next().map(|mut first| {
            let rest: Vec<_> = actions.map(|dict| Value::Dict(Rc::new(dict))).collect();
            if !rest.is_empty() {
                first.insert(b"Next".to_vec(), Value::Array(rest));
            }
            (b"A".as_slice(), Value::Dict(Rc::new(first)))
        });
        Ok(Goal { kept, is_lost })
    }

    /// 依執行順序列出要保留的動作，以及是否有目標不在輸出中。
    fn actions(&mut self, first: &Value, scope: &Scope) -> Result<(Vec<Dict>, bool)> {
        let mut output = Vec::new();
        let mut is_lost = false;
        let mut seen = HashSet::new();
        let mut waiting = vec![first.clone()];
        let mut count = 0;
        while let Some(value) = waiting.pop() {
            count += 1;
            if count > MAX_ACTIONS {
                return Err(self.resolver.exceed("一個註解或書籤的動作超過 256 個"));
            }
            if matches!(&value, Value::Ref(id) if !seen.insert(*id)) {
                continue;
            }
            let Some(direct) = tolerate(self.resolver.direct_value(&value))? else {
                is_lost = true;
                continue;
            };
            let mut dict = match direct.as_deref().unwrap_or(&value) {
                Value::Dict(dict) => Dict::clone(dict),
                Value::Array(items) => {
                    if items.len() > MAX_ACTIONS {
                        return Err(self.resolver.exceed("一個註解或書籤的動作超過 256 個"));
                    }
                    waiting.extend(items.iter().rev().cloned());
                    continue;
                }
                _ => continue,
            };
            if let Some(next) = dict.remove(b"Next".as_slice()) {
                waiting.push(next);
            }
            let kind = tolerate(name(&mut self.resolver, &dict, b"S"))?.flatten();
            match kind.as_deref() {
                Some(b"GoTo") => {
                    let found = match field(&dict, b"D") {
                        Some(value) => self.destination(value)?,
                        None => None,
                    };
                    let Some(value) = found else {
                        is_lost = true;
                        continue;
                    };
                    output.push(Dict::from([
                        (b"S".to_vec(), Value::Name(b"GoTo".to_vec())),
                        (b"D".to_vec(), value),
                    ]));
                }
                Some(
                    b"JavaScript" | b"SubmitForm" | b"ResetForm" | b"ImportData" | b"Hide"
                    | b"Thread",
                )
                | None => self.tally.actions += 1,
                Some(_) => {
                    // 播放動作可以附帶程式碼。
                    let has_script = dict.remove(b"JS".as_slice()).is_some();
                    self.tally.actions += usize::from(has_script);
                    output.push(self.entries(&dict, scope)?);
                }
            }
        }
        Ok((output, is_lost))
    }

    /// 複製目標仍在的書籤。
    pub(super) fn bookmarks(&mut self, catalog: &Dict) -> Outcome<()> {
        let Some(value) = self.present(catalog, b"Outlines") else {
            return Ok(());
        };
        let mut trail = Trail::default();
        trail.seen.extend(value.reference().ok());
        let direct = tolerate(self.resolver.direct_value(value))?.flatten();
        let Value::Dict(outline) = direct.as_deref().unwrap_or(value) else {
            self.tally.bookmarks += 1;
            return Ok(());
        };
        if let Some(first) = self.present(outline, b"First") {
            let found = self.siblings(first.clone(), 1, &mut trail)?;
            self.shared.bookmarks.extend(found);
        }
        Ok(())
    }

    /// 同一層的書籤，以及各自的下層。
    fn siblings(&mut self, first: Value, depth: usize, trail: &mut Trail) -> Result<Vec<Bookmark>> {
        if depth > MAX_DEPTH {
            return Err(self.resolver.exceed("書籤超過 64 層"));
        }
        let mut output = Vec::new();
        let mut next = Some(first);
        while let Some(value) = next.take() {
            self.resolver.next_object();
            self.resolver.check_cancel()?;
            // 循環參照，或不是間接物件而無法判斷是否重複。
            if !value.reference().is_ok_and(|id| trail.seen.insert(id)) {
                self.tally.bookmarks += 1;
                break;
            }
            if trail.seen.len() > MAX_BOOKMARKS {
                return Err(self.resolver.exceed("書籤超過 65,536 個"));
            }
            let direct = tolerate(self.resolver.direct_value(&value))?.flatten();
            let Some(Value::Dict(dict)) = direct.as_deref() else {
                self.tally.bookmarks += 1;
                break;
            };
            let goal = self.target(dict, &Scope::new())?;
            let count = tolerate(lookup(&mut self.resolver, dict, b"Count", Value::int))?;
            let mut entries = Dict::new();
            for key in [b"Title".as_slice(), b"C", b"F"] {
                let Some(value) = self.present(dict, key) else {
                    continue;
                };
                if let Some(settled) = tolerate(self.resolver.settled(value))? {
                    let value = settled.as_deref().unwrap_or(value).clone();
                    entries.insert(key.to_vec(), value);
                }
            }
            entries
                .entry(b"Title".to_vec())
                .or_insert_with(|| Value::Bytes(Vec::new()));
            let has_target = goal.kept.is_some();
            if let Some((key, value)) = goal.kept {
                entries.insert(key.to_vec(), value);
            }
            let first = self.present(dict, b"First").cloned();
            let had_children = first.is_some();
            next = self.present(dict, b"Next").cloned();
            let children = match first {
                Some(first) => self.siblings(first, depth + 1, trail)?,
                None => Vec::new(),
            };
            self.tally.bookmarks += usize::from(goal.is_lost);
            // 只剩標題，而且原本有目標或子項。
            let is_empty = !has_target && children.is_empty();
            if is_empty && (goal.is_lost || had_children) {
                self.tally.bookmarks += usize::from(!goal.is_lost);
                continue;
            }
            for value in entries.values() {
                self.keep(value)?;
            }
            let is_open = count.flatten().is_some_and(|count| count > 0);
            let bookmark = Bookmark {
                entries,
                is_open,
                children,
            };
            push(&mut output, bookmark)?;
        }
        Ok(output)
    }
}

impl<W: Write> Assembler<W> {
    /// 寫出書籤，回傳最上層的編號。
    pub(super) fn outline(&mut self, bookmarks: Vec<Bookmark>) -> Outcome<u32> {
        let number = self.shared.allocate().ok_or(Error::Limit)?;
        let (first, last, count) = self.level(bookmarks, number)?;
        let entries = [
            (b"Type".to_vec(), Value::Name(b"Outlines".to_vec())),
            (b"First".to_vec(), link(first)),
            (b"Last".to_vec(), link(last)),
            (b"Count".to_vec(), Value::Int(count)),
        ];
        self.put(number, &Value::Dict(Rc::new(entries.into())))?;
        Ok(number)
    }

    /// 寫出一層書籤，回傳第一個與最後一個的編號，以及全部展開時看得到的數量。
    fn level(&mut self, bookmarks: Vec<Bookmark>, parent: u32) -> Outcome<(u32, u32, i64)> {
        let mut numbers = Vec::new();
        for _ in &bookmarks {
            numbers.push(self.shared.allocate().ok_or(Error::Limit)?);
        }
        let mut visible = 0;
        for (at, bookmark) in bookmarks.into_iter().enumerate() {
            let mut entries = bookmark.entries;
            entries.insert(b"Parent".to_vec(), link(parent));
            let previous = at.checked_sub(1).and_then(|at| numbers.get(at));
            for (key, number) in [(b"Prev", previous), (b"Next", numbers.get(at + 1))] {
                if let Some(&number) = number {
                    entries.insert(key.to_vec(), link(number));
                }
            }
            visible += 1;
            if !bookmark.children.is_empty() {
                let (first, last, count) = self.level(bookmark.children, numbers[at])?;
                entries.insert(b"First".to_vec(), link(first));
                entries.insert(b"Last".to_vec(), link(last));
                let count = if bookmark.is_open { count } else { -count };
                visible += count.max(0);
                entries.insert(b"Count".to_vec(), Value::Int(count));
            }
            self.put(numbers[at], &Value::Dict(Rc::new(entries)))?;
        }
        let first = numbers.first().copied().unwrap_or(parent);
        let last = numbers.last().copied().unwrap_or(parent);
        Ok((first, last, visible))
    }
}
