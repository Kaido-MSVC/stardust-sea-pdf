//! 傳統交叉引用表、串流及修訂鏈。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::object::{
    Dict, Meter, ObjectRef, Parser, Value, cancelled, digits, field, required, stream_bytes,
};
use crate::buffers::BufferPool;
use crate::{Budget, Error, Result, filters};

pub(crate) const MAX_ENTRIES: usize = 1_000_000;
const MAX_REVISIONS: usize = 1024;

#[derive(Debug, Clone, Copy)]
pub(super) enum Entry {
    Absent,
    Direct { offset: usize, generation: u16 },
    Compressed { stream: u32, index: usize },
}

#[derive(Debug)]
pub(super) struct Xref {
    pub(super) entries: HashMap<u32, Entry>,
    pub(super) root: ObjectRef,
    /// 最新修訂的加密字典或其參照，以及檔案識別碼的第一個字串。
    pub(super) encryption: Option<(Value, Vec<u8>)>,
    /// 最新修訂的 `Info`。
    pub(super) info: Option<Value>,
    pub(super) id: Option<[Vec<u8>; 2]>,
}

#[derive(Debug)]
struct Section {
    entries: HashMap<u32, Entry>,
    trailer: Value,
}

impl Xref {
    pub(super) fn read(
        data: &[u8],
        start: usize,
        meter: &mut Meter<'_>,
        budget: &mut Budget,
        pool: &Rc<BufferPool>,
    ) -> Result<Self> {
        let mut entries = HashMap::new();
        let mut root = None;
        let mut encryption = None;
        let mut id: Option<[Vec<u8>; 2]> = None;
        let mut info = None;
        let mut visited = HashSet::new();
        let mut next = Some(start);
        let mut remaining = MAX_ENTRIES;
        while let Some(offset) = next {
            cancelled(meter.cancel)?;
            visit(&mut visited, offset, data.len())?;
            let mut parser = Parser::new(data, offset, meter);
            let mut section = if data.get(offset..).is_some_and(|b| b.starts_with(b"xref")) {
                parser.expect(b"xref")?;
                classic(&mut parser, data.len(), &mut remaining)?
            } else {
                stream(data, offset, meter, budget, pool, &mut remaining, None)?
            };
            let trailer = section.trailer.dict()?;
            let found = file_id(trailer)?;
            if id.is_none() {
                id = found.map(|id| id.map(<[u8]>::to_vec));
            }
            if offset == start {
                info = field(trailer, b"Info").cloned();
            }
            if encryption.is_none() {
                encryption = field(trailer, b"Encrypt").cloned();
            }
            if root.is_none() {
                root = field(trailer, b"Root").map(Value::reference).transpose()?;
            }
            next = field(trailer, b"Prev").map(Value::unsigned).transpose()?;
            if let Some(hybrid) = field(trailer, b"XRefStm") {
                let offset = hybrid.unsigned()?;
                visit(&mut visited, offset, data.len())?;
                let supplement = stream(
                    data,
                    offset,
                    meter,
                    budget,
                    pool,
                    &mut remaining,
                    Some(size(trailer)?),
                )?;
                // ISO 32000-1 §7.5.8.4：同一修訂先查補充串流，沿主表 Prev。
                if encryption.is_none() {
                    encryption = field(supplement.trailer.dict()?, b"Encrypt").cloned();
                }
                section
                    .entries
                    .try_reserve(supplement.entries.len())
                    .map_err(|_| Error::Limit)?;
                section.entries.extend(supplement.entries);
            }
            entries
                .try_reserve(section.entries.len())
                .map_err(|_| Error::Limit)?;
            for (number, entry) in section.entries {
                entries.entry(number).or_insert(entry);
            }
        }
        Ok(Self {
            entries,
            root: root.ok_or(Error::Malformed)?,
            // 規格要求加密的檔案提供識別碼。缺少時以空字串推導，不符即視為需要密碼。
            encryption: encryption.map(|value| {
                let first = id.as_ref().map(|[first, _]| first.clone());
                (value, first.unwrap_or_default())
            }),
            info,
            id,
        })
    }
}

fn visit(visited: &mut HashSet<usize>, offset: usize, end: usize) -> Result<()> {
    if !(9..end).contains(&offset) || visited.contains(&offset) {
        return Err(Error::Malformed);
    }
    if visited.len() >= MAX_REVISIONS {
        return Err(Error::Limit);
    }
    visited.try_reserve(1).map_err(|_| Error::Limit)?;
    visited.insert(offset);
    Ok(())
}

fn classic(parser: &mut Parser<'_, '_, '_>, end: usize, remaining: &mut usize) -> Result<Section> {
    let mut entries = HashMap::new();
    while !parser.keyword(b"trailer")? {
        let start = parser.unsigned()?;
        let count = parser.unsigned()?;
        // 某些混合修訂的主表以 0 0 表示無表項，索引由補充串流提供。
        if start == 0 && count == 0 {
            parser.expect(b"trailer")?;
            break;
        }
        // 每一項至少 18 個位元組，放不下的數量是錯誤的宣告。
        if count > end.saturating_sub(parser.pos) / 18 {
            return Err(Error::Malformed);
        }
        let stop = range_end(start, count, remaining)?;
        for number in start..stop {
            let offset = parser.word()?;
            let generation = parser.word()?;
            if offset.len() != 10 || generation.len() != 5 {
                return Err(Error::Malformed);
            }
            let offset = digits(offset)?;
            let generation = digits(generation)?;
            let entry = match parser.word()? {
                // Pillow 會寫入 65536。釋放項的世代不影響讀取，使用中的項目仍須有效。
                b"f" if generation <= 65_536 => Entry::Absent,
                b"n" => direct(number, offset, generation_number(generation)?, end)?,
                _ => return Err(Error::Malformed),
            };
            insert(&mut entries, number, entry)?;
        }
    }
    let trailer = parser.value()?;
    let size = size(trailer.dict()?)?;
    if entries.keys().any(|&key| u64::from(key) >= size) {
        return Err(Error::Malformed);
    }
    Ok(Section { entries, trailer })
}

fn stream(
    data: &[u8],
    offset: usize,
    meter: &mut Meter<'_>,
    budget: &mut Budget,
    pool: &Rc<BufferPool>,
    remaining: &mut usize,
    main_size: Option<u64>,
) -> Result<Section> {
    let (id, trailer, start) = Parser::new(data, offset, meter).indirect()?;
    let dict = trailer.dict()?;
    file_id(dict)?;
    if required(dict, b"Type")?.name()? != b"XRef" || field(dict, b"XRefStm").is_some() {
        return Err(Error::Malformed);
    }
    let size = size(dict)?;
    if u64::from(id.number) >= main_size.unwrap_or(size)
        || main_size.is_some_and(|main| size > main)
    {
        return Err(Error::Malformed);
    }
    let [a, b, c] = required(dict, b"W")?.array()? else {
        return Err(Error::Malformed);
    };
    let widths = [a.unsigned()?, b.unsigned()?, c.unsigned()?];
    // 超過 8 個位元組的欄位仍可解析，但數值不得超出整數範圍。
    let row = widths
        .into_iter()
        .try_fold(0_usize, usize::checked_add)
        .filter(|&row| row > 0)
        .ok_or(Error::Malformed)?;
    let default_index = [
        Value::Int(0),
        Value::Int(i64::try_from(size).map_err(|_| Error::Limit)?),
    ];
    let index = field(dict, b"Index")
        .map(Value::array)
        .transpose()?
        .unwrap_or(&default_index);
    let count = index_rows(index, size)?;
    let length = required(dict, b"Length")?.unsigned()?;
    let raw = stream_bytes(data, start.ok_or(Error::Malformed)?, length, meter)?;
    let pipeline = filters::pipeline(dict, filters::Crypt::Identity, |value| {
        if matches!(value, Value::Ref(_)) {
            Err(Error::Malformed)
        } else {
            Ok(None)
        }
    })?;
    let bytes = filters::decode(raw, &pipeline, budget, pool, meter.cancel)?;
    if count.checked_mul(row) != Some(bytes.len()) {
        return Err(Error::Malformed);
    }
    *remaining = remaining.checked_sub(count).ok_or(Error::Limit)?;
    let mut entries = HashMap::new();
    let mut cursor: &[u8] = &bytes;
    let mut processed = 0_usize;
    for pair in index.chunks_exact(2) {
        let first = pair[0].unsigned()?;
        let count = pair[1].unsigned()?;
        for number in first..first + count {
            if processed % 1024 == 0 {
                cancelled(meter.cancel)?;
            }
            processed += 1;
            let (record, rest) = cursor.split_at_checked(row).ok_or(Error::Malformed)?;
            cursor = rest;
            insert(
                &mut entries,
                number,
                stream_entry(number, record, widths, data.len())?,
            )?;
        }
    }
    Ok(Section { entries, trailer })
}

fn index_rows(index: &[Value], size: u64) -> Result<usize> {
    if index.is_empty() || index.len() % 2 != 0 {
        return Err(Error::Malformed);
    }
    let mut rows = 0_usize;
    let mut end = 0;
    for pair in index.chunks_exact(2) {
        let first = pair[0].unsigned()?;
        if first < end {
            return Err(Error::Malformed);
        }
        let count = pair[1].unsigned()?;
        rows = rows.checked_add(count).ok_or(Error::Malformed)?;
        end = first
            .checked_add(count)
            .filter(|_| count > 0)
            .ok_or(Error::Malformed)?;
        if u64::try_from(end).map_err(|_| Error::Malformed)? > size {
            return Err(Error::Malformed);
        }
    }
    Ok(rows)
}

fn range_end(start: usize, count: usize, remaining: &mut usize) -> Result<usize> {
    if count == 0 {
        return Err(Error::Malformed);
    }
    *remaining = remaining.checked_sub(count).ok_or(Error::Limit)?;
    start.checked_add(count).ok_or(Error::Malformed)
}

/// 檔案識別碼的兩個字串。
fn file_id(dict: &Dict) -> Result<Option<[&[u8]; 2]>> {
    let Some(id) = field(dict, b"ID") else {
        return Ok(None);
    };
    let [original, latest] = id.array()? else {
        return Err(Error::Malformed);
    };
    Ok(Some([original.bytes()?, latest.bytes()?]))
}

fn size(dict: &Dict) -> Result<u64> {
    let size = u64::try_from(required(dict, b"Size")?.int()?).map_err(|_| Error::Malformed)?;
    if size == 0 || size > u64::from(u32::MAX) + 1 {
        return Err(Error::Malformed);
    }
    Ok(size)
}

fn stream_entry(number: usize, row: &[u8], [a, b, _]: [usize; 3], end: usize) -> Result<Entry> {
    let kind = if a == 0 { 1 } else { big_endian(&row[..a])? };
    let second = &row[a..a + b];
    let third = &row[a + b..];
    match kind {
        1 => direct(
            number,
            big_endian(second)?,
            generation_number(big_endian(third)?)?,
            end,
        ),
        2 if number != 0 => {
            let stream = u32::try_from(big_endian(second)?).map_err(|_| Error::Malformed)?;
            if stream == 0 {
                return Err(Error::Malformed);
            }
            Ok(Entry::Compressed {
                stream,
                index: big_endian(third)?,
            })
        }
        2 => Err(Error::Malformed),
        // 未定義型別依 ISO 32000-1 視為 null，也遮蔽舊修訂。
        _ => Ok(Entry::Absent),
    }
}

fn big_endian(bytes: &[u8]) -> Result<usize> {
    bytes
        .iter()
        .try_fold(0_usize, |n, b| {
            n.checked_mul(256)?.checked_add(usize::from(*b))
        })
        .ok_or(Error::Malformed)
}

fn generation_number(n: usize) -> Result<u16> {
    u16::try_from(n).map_err(|_| Error::Malformed)
}

fn direct(number: usize, offset: usize, generation: u16, end: usize) -> Result<Entry> {
    if number == 0 || !(9..end).contains(&offset) {
        return Err(Error::Malformed);
    }
    Ok(Entry::Direct { offset, generation })
}

fn insert(entries: &mut HashMap<u32, Entry>, number: usize, entry: Entry) -> Result<()> {
    let number = u32::try_from(number).map_err(|_| Error::Malformed)?;
    entries.try_reserve(1).map_err(|_| Error::Limit)?;
    if entries.insert(number, entry).is_some() {
        return Err(Error::Malformed);
    }
    Ok(())
}
