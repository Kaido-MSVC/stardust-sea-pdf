//! 複合字型的 `Encoding`：預先定義的名稱，或檔案內的 `CMap` 串流。

use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use super::cmap::{Token, delimits, number, token};
use super::cmaps::{Code, CodeMap, Collection, Library, Parts, Rises, Space, Writing, character};
use super::{lookup, unsigned, with_value};
use crate::syntax::object::{Dict, Meter, ObjectRef, Parser, Value, field, push, required};
use crate::syntax::resolver::Resolver;
use crate::{Error, Result};

/// 一份 `CMap` 的項目數上限，重複指定也計算在內。
const MAX_ENTRIES: usize = 65_536;
const MAX_PARENTS: usize = 16;
/// `W` 與 `CIDToGIDMap` 能表示的最大 CID。
const MAX_CID: u32 = 65_535;

/// 複合字型切分字碼與取得文字的依據。
#[derive(Debug)]
pub(super) struct Composite {
    /// 兩種 Identity 編碼沒有對照表，字碼就是 CID。
    map: Option<Rc<CodeMap>>,
    writing: Writing,
    /// 字碼是 UCS-2 或 UTF-16。
    unicode: bool,
    collection: Option<Collection>,
    library: Rc<Library>,
}

impl Composite {
    pub(super) fn load(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Self> {
        let library = resolver.cmaps();
        let encoding = required(dict, b"Encoding")?;
        let (name, map) = parent(resolver, encoding, &mut Vec::new())?;
        let name = name.as_deref().unwrap_or_default();
        Ok(Self {
            writing: map.writing,
            map: (!name.starts_with(b"Identity-")).then_some(map),
            unicode: name.starts_with(b"Uni"),
            collection: None,
            library,
        })
    }

    /// 由 CID 字型的 `CIDSystemInfo` 得知 CID 的意義。缺少或損壞時不猜測。
    pub(super) fn identify(&mut self, resolver: &mut Resolver<'_>, dict: &Dict) -> Result<()> {
        let Some(info) = field(dict, b"CIDSystemInfo") else {
            return Ok(());
        };
        let found = with_value(resolver, info, |resolver, value| {
            let info = value.dict()?;
            let mut text = |key: &[u8]| {
                lookup(resolver, info, key, |value| match value {
                    Value::Bytes(bytes) => Ok(bytes.clone()),
                    _ => Err(Error::Malformed),
                })
            };
            let (registry, ordering) = (text(b"Registry")?, text(b"Ordering")?);
            let names = registry.as_deref().zip(ordering.as_deref());
            Ok(names.and_then(|(registry, ordering)| Collection::new(registry, ordering)))
        });
        self.collection = crate::tolerate(found)?.flatten();
        Ok(())
    }

    pub(super) fn is_vertical(&self) -> bool {
        self.writing == Writing::Vertical
    }

    /// 沒有 `ToUnicode` 時仍可能得知文字。
    pub(super) fn knows_text(&self) -> bool {
        self.unicode || self.collection.is_some()
    }

    pub(super) fn read(&self, bytes: &[u8]) -> Result<Code> {
        if let Some(map) = &self.map {
            return map.read(bytes).ok_or(Error::Malformed);
        }
        let value = number(bytes.get(..2).ok_or(Error::Malformed)?).ok_or(Error::Malformed)?;
        Ok(Code {
            length: 2,
            value,
            cid: Some(value),
            valid: true,
        })
    }

    /// 編碼或字集給出的文字。無效的字碼沒有文字。
    pub(super) fn text(&self, code: Code) -> Result<Option<String>> {
        if !code.valid {
            return Ok(None);
        }
        if self.unicode {
            if let Some(ch) = character(code.length, code.value) {
                return Ok(Some(ch.into()));
            }
        }
        let Some(collection) = self.collection else {
            return Ok(None);
        };
        self.library
            .text(collection, code, self.map.as_deref(), self.writing)
    }
}

/// 名稱或串流指定的 `CMap`。以名稱指定時一併回傳名稱。
fn parent(
    resolver: &mut Resolver<'_>,
    value: &Value,
    active: &mut Vec<ObjectRef>,
) -> Result<(Option<Vec<u8>>, Rc<CodeMap>)> {
    if let Value::Ref(id) = value {
        let object = resolver.dereference(*id)?;
        if let Value::Dict(_) = &*object.value {
            return Ok((None, embedded(resolver, *id, active)?));
        }
    }
    let name = with_value(resolver, value, |_, value| Ok(value.name()?.to_vec()))?;
    let map = predefined(resolver, &name)?;
    Ok((Some(name), map))
}

fn predefined(resolver: &Resolver<'_>, name: &[u8]) -> Result<Rc<CodeMap>> {
    let map = resolver.cmaps().map(name)?;
    map.ok_or_else(|| resolver.unsupported_name("預先定義的 CMap", name))
}

/// 讀取檔案內的 `CMap`，以及它引用的上層。任何一層損壞都視為整份損壞。
fn embedded(
    resolver: &mut Resolver<'_>,
    id: ObjectRef,
    active: &mut Vec<ObjectRef>,
) -> Result<Rc<CodeMap>> {
    let depth = active.len();
    let object = resolver.dereference(id)?;
    if depth >= MAX_PARENTS || active.contains(&object.id) {
        return Err(Error::Malformed);
    }
    push(active, object.id)?;
    let source = {
        let data = resolver.decode(&object)?;
        Source::parse(&data, resolver.cancel_flag()).map_err(|error| match error {
            Error::Limit => resolver.exceed("字型的字碼對照超過 65,536 項"),
            error => error,
        })?
    };
    let dict = object.value.dict()?;
    let above = match (field(dict, b"UseCMap"), &source.parent) {
        (Some(value), _) => Some(parent(resolver, value, active)?.1),
        (None, Some(name)) => Some(predefined(resolver, name)?),
        (None, None) => None,
    };
    active.truncate(depth);
    let mode = lookup(resolver, dict, b"WMode", |value| Ok(unsigned(value).ok()))?;
    let writing = match mode.flatten().or(source.mode) {
        Some(1) => Writing::Vertical,
        _ => Writing::Horizontal,
    };
    let map = CodeMap::new(source.parts, writing, above, resolver.cmaps().pool())?;
    Ok(Rc::new(map))
}

/// 由串流內容讀出的項目。
#[derive(Default)]
struct Source {
    parts: Parts,
    mode: Option<u32>,
    parent: Option<Vec<u8>>,
    entries: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Spaces,
    Cids,
    CidRanges,
    Notdefs,
    NotdefRanges,
}

impl Section {
    fn new(word: &[u8]) -> Option<Self> {
        match word {
            b"begincodespacerange" => Some(Self::Spaces),
            b"begincidchar" => Some(Self::Cids),
            b"begincidrange" => Some(Self::CidRanges),
            b"beginnotdefchar" => Some(Self::Notdefs),
            b"beginnotdefrange" => Some(Self::NotdefRanges),
            _ => None,
        }
    }
}

impl Source {
    fn parse(data: &[u8], cancel: &AtomicBool) -> Result<Self> {
        let mut source = Self::default();
        let mut meter = Meter::new(cancel, 1);
        let mut parser = Parser::new(data, 0, &mut meter);
        // 前一個名稱，供 `/WMode 1 def` 與 `/名稱 usecmap` 使用。
        let mut name: Option<&[u8]> = None;
        let mut pending = None;
        loop {
            let next = match pending.take() {
                Some(word) => Token::Word(word),
                None => token(&mut parser, cancel)?,
            };
            let last = name.take();
            match next {
                Token::End => return Ok(source),
                Token::Name(found) => name = Some(found),
                Token::Word(b"usecmap") => source.parent = last.map(<[u8]>::to_vec),
                Token::Word(word) => {
                    if let Some(section) = Section::new(word) {
                        pending = source.section(&mut parser, section, cancel)?;
                    } else if last == Some(b"WMode") {
                        source.mode = integer(word);
                    }
                }
                _ => {}
            }
        }
    }

    /// 讀取一個區段，回傳結束區段的運算子。個別項目無效時略過該項。
    fn section<'a>(
        &mut self,
        parser: &mut Parser<'a, '_, '_>,
        section: Section,
        cancel: &AtomicBool,
    ) -> Result<Option<&'a [u8]>> {
        // 已讀到的字碼，內容無效時為 `None`。
        let mut row: Vec<Option<Vec<u8>>> = Vec::new();
        loop {
            match token(parser, cancel)? {
                Token::Bytes(bytes) => row.push(Some(bytes)),
                Token::Invalid => row.push(None),
                Token::End => return Ok(None),
                Token::Word(word) if delimits(word) => return Ok(Some(word)),
                Token::Word(word) => {
                    if let Some(cid) = integer(word) {
                        self.assign(section, &row, cid)?;
                    }
                    row.clear();
                }
                Token::Name(_) | Token::Open | Token::Close | Token::Other => row.clear(),
            }
            if section == Section::Spaces && row.len() == 2 {
                if let [Some(first), Some(last)] = row.as_slice() {
                    self.count()?;
                    self.parts.spaces.extend(Space::new(first, last));
                }
                row.clear();
            }
            // 字碼不可能多於兩個，之前的項目缺少 CID。
            if row.len() > 2 {
                row.remove(0);
            }
        }
    }

    fn assign(&mut self, section: Section, row: &[Option<Vec<u8>>], cid: u32) -> Result<()> {
        let (first, last) = match (section, row) {
            (Section::Cids | Section::Notdefs, [Some(code)]) => (code, code),
            (Section::CidRanges | Section::NotdefRanges, [Some(first), Some(last)]) => {
                (first, last)
            }
            _ => return Ok(()),
        };
        let (Some(start), Some(end)) = (number(first), number(last)) else {
            return Ok(());
        };
        if first.len() != last.len() || start > end || cid > MAX_CID {
            return Ok(());
        }
        self.count()?;
        let length = first.len();
        match section {
            Section::Notdefs | Section::NotdefRanges => {
                self.parts.notdefs.put(length, [start, end], cid, Rises::No);
            }
            _ => {
                let end = end.min(start.saturating_add(MAX_CID - cid));
                self.parts.cids.put(length, [start, end], cid, Rises::Yes);
            }
        }
        Ok(())
    }

    fn count(&mut self) -> Result<()> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(Error::Limit);
        }
        Ok(())
    }
}

fn integer(word: &[u8]) -> Option<u32> {
    std::str::from_utf8(word).ok()?.parse().ok()
}
