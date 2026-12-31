//! 選用內容圖層。依文件的預設設定決定是否顯示，不提供切換。

use std::collections::HashSet;
use std::rc::Rc;

use super::Interpreter;
use super::annotation::WarningCause;
use crate::font::{lookup, name as name_field, with_value};
use crate::syntax::object::{Dict, ObjectRef, Value, field};
use crate::syntax::resolver::Resolver;
use crate::{Error, Result};

/// 單一 OCMD 列出的圖層數上限。
const MAX_MEMBERS: usize = 4096;

/// 文件預設設定下各圖層的狀態。
#[derive(Debug)]
pub(crate) struct Layers {
    /// 沒有列在 `exceptions` 的圖層是否顯示。
    shown: bool,
    /// 狀態與 `shown` 相反的圖層。
    exceptions: HashSet<ObjectRef>,
}

impl Layers {
    /// 只採用預設設定 `D` 的 `BaseState`、`ON` 與 `OFF`。
    pub(crate) fn read(resolver: &mut Resolver<'_>) -> Result<Self> {
        let mut layers = Self {
            shown: true,
            exceptions: HashSet::new(),
        };
        let root = resolver.root();
        let catalog = resolver.dereference(root)?;
        let Some(properties) = field(catalog.value.dict()?, b"OCProperties") else {
            return Ok(layers);
        };
        with_value(resolver, properties, |resolver, properties| {
            let Some(config) = optional(properties)?.and_then(|dict| field(dict, b"D")) else {
                return Ok(());
            };
            with_value(resolver, config, |resolver, config| {
                let Some(config) = optional(config)? else {
                    return Ok(());
                };
                let base = name_field(resolver, config, b"BaseState")?;
                // 開啟文件時沒有更早的狀態可沿用，`Unchanged` 等同顯示。
                layers.shown = match base.as_deref() {
                    None | Some(b"ON" | b"Unchanged") => true,
                    Some(b"OFF") => false,
                    Some(_) => return Err(Error::Malformed),
                };
                // 同時列在兩處時，`OFF` 較晚套用。
                if !layers.shown {
                    layers.each(resolver, config, b"ON", HashSet::insert)?;
                }
                let hide = if layers.shown {
                    HashSet::insert
                } else {
                    |exceptions: &mut HashSet<_>, id| exceptions.remove(&id)
                };
                layers.each(resolver, config, b"OFF", hide)
            })
        })?;
        Ok(layers)
    }

    fn each(
        &mut self,
        resolver: &mut Resolver<'_>,
        config: &Dict,
        key: &[u8],
        apply: fn(&mut HashSet<ObjectRef>, ObjectRef) -> bool,
    ) -> Result<()> {
        let Some(list) = field(config, key) else {
            return Ok(());
        };
        with_value(resolver, list, |_, list| {
            if matches!(list, Value::Null) {
                return Ok(());
            }
            let list = list.array()?;
            self.exceptions
                .try_reserve(list.len())
                .map_err(|_| Error::Limit)?;
            for item in list {
                if let Value::Ref(id) = item {
                    apply(&mut self.exceptions, *id);
                }
            }
            Ok(())
        })
    }

    pub(crate) fn is_shown(&self, id: ObjectRef) -> bool {
        self.shown != self.exceptions.contains(&id)
    }
}

fn optional(value: &Value) -> Result<Option<&Dict>> {
    match value {
        Value::Null => Ok(None),
        value => value.dict().map(Some),
    }
}

impl Interpreter<'_, '_> {
    /// `XObject` 或註解的 `OC` 是否允許顯示。沒有 `OC` 時一律顯示。
    pub(super) fn is_shown(&mut self, dict: &Dict) -> Result<bool> {
        field(dict, b"OC").map_or(Ok(true), |value| self.is_layer_shown(value))
    }

    /// `value` 是圖層（OCG）或圖層的組合（OCMD）。無法判斷時顯示內容並警告。
    pub(super) fn is_layer_shown(&mut self, value: &Value) -> Result<bool> {
        self.layer_state(value).or_else(|code| {
            let cause = WarningCause::ApproximatedContent;
            self.excuse(code, cause, "圖層的顯示狀態").map(|()| true)
        })
    }

    fn layer_state(&mut self, value: &Value) -> Result<bool> {
        let layers = if let Some(layers) = &self.resolver.layers {
            Rc::clone(layers)
        } else {
            let layers = Rc::new(Layers::read(self.resolver)?);
            Rc::clone(self.resolver.layers.insert(layers))
        };
        if self.undefined(value) {
            return Ok(true);
        }
        with_value(self.resolver, value, |resolver, direct| {
            let Some(dict) = optional(direct)? else {
                return Ok(true);
            };
            let kind = name_field(resolver, dict, b"Type")?;
            if kind.as_deref() == Some(b"OCMD") {
                return combined(resolver, &layers, dict);
            }
            // 沒有列在設定中的圖層採用基本狀態。
            Ok(match value {
                Value::Ref(id) => layers.is_shown(*id),
                _ => true,
            })
        })
    }
}

/// 依 `P` 的規則組合各圖層的狀態。沒有有效的圖層時一律顯示。
fn combined(resolver: &mut Resolver<'_>, layers: &Layers, dict: &Dict) -> Result<bool> {
    if lookup(resolver, dict, b"VE", |_| Ok(()))?.is_some() {
        return Err(resolver.unsupported("選用內容圖層的 VE 運算式"));
    }
    let Some(value) = field(dict, b"OCGs") else {
        return Ok(true);
    };
    let states = with_value(resolver, value, |resolver, direct| {
        let items = match direct {
            Value::Array(items) => items.as_slice(),
            _ => std::slice::from_ref(value),
        };
        if items.len() > MAX_MEMBERS {
            return Err(Error::Limit);
        }
        let states = items.iter().filter_map(|item| match item {
            Value::Ref(id) if resolver.offset(*id).is_some() => Some(layers.is_shown(*id)),
            _ => None,
        });
        Ok(states.fold([false; 2], |mut seen, shown| {
            seen[usize::from(shown)] = true;
            seen
        }))
    })?;
    let [off, on] = states;
    if !off && !on {
        return Ok(true);
    }
    match name_field(resolver, dict, b"P")?.as_deref() {
        None | Some(b"AnyOn") => Ok(on),
        Some(b"AllOn") => Ok(!off),
        Some(b"AnyOff") => Ok(off),
        Some(b"AllOff") => Ok(!on),
        Some(_) => Err(Error::Malformed),
    }
}
