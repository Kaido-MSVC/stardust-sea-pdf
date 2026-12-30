//! 字碼到 CID 的對照，以及內嵌的 Adobe 資料。格式與規則見 ADR-032。

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use flate2::{Decompress, FlushDecompress, Status};

use crate::buffers::{BufferPool, Lease, ManagedVec};
use crate::{Error, Result};

/// 由 `scripts/cmap` 產生。
static DATA: &[u8] = include_bytes!("cmaps.bin");

/// 內嵌的 `CMap` 最多宣告的字碼範圍數，超出的部分略過。Adobe 的 `CMap` 至多五個。
const MAX_SPACES: usize = 256;

/// Adobe 的字集。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Collection {
    Gb1,
    Cns1,
    Japan1,
    Korea1,
}

impl Collection {
    /// 其他字集的 CID 沒有公開的意義，不可猜測。
    pub(super) fn new(registry: &[u8], ordering: &[u8]) -> Option<Self> {
        match (registry, ordering) {
            (b"Adobe", b"GB1") => Some(Self::Gb1),
            (b"Adobe", b"CNS1") => Some(Self::Cns1),
            (b"Adobe", b"Japan1") => Some(Self::Japan1),
            (b"Adobe", b"Korea1") => Some(Self::Korea1),
            _ => None,
        }
    }

    fn texts(self) -> &'static [u8] {
        match self {
            Self::Gb1 => b"Adobe-GB1-UCS2",
            Self::Cns1 => b"Adobe-CNS1-UCS2",
            Self::Japan1 => b"Adobe-Japan1-UCS2",
            Self::Korea1 => b"Adobe-Korea1-UCS2",
        }
    }

    /// 自己的項目只有直排字形的 Unicode `CMap`。
    fn upright(self) -> &'static [u8] {
        match self {
            Self::Gb1 => b"UniGB-UTF16-V",
            Self::Cns1 => b"UniCNS-UTF16-V",
            Self::Japan1 => b"UniJIS-UTF16-V",
            Self::Korea1 => b"UniKS-UTF16-V",
        }
    }
}

/// 書寫方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Writing {
    Horizontal,
    Vertical,
}

/// 一段連續的字碼，以及第一個字碼的值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    first: u32,
    last: u32,
    value: u32,
}

/// 依字碼的位元組數分組，各自遞增且不重疊。
#[derive(Debug)]
struct Table([ManagedVec<Span>; 4]);

impl Table {
    fn new(pool: &Rc<BufferPool>) -> Self {
        Self(std::array::from_fn(|_| ManagedVec::new(pool)))
    }

    fn find(&self, length: usize, code: u32) -> Option<&Span> {
        let spans = self.0.get(length.checked_sub(1)?)?;
        let index = spans.partition_point(|span| span.first <= code);
        let span = &spans[index.checked_sub(1)?];
        (code <= span.last).then_some(span)
    }

    /// 值隨字碼遞增。
    fn rising(&self, length: usize, code: u32) -> Option<u32> {
        let span = self.find(length, code)?;
        Some(span.value + (code - span.first))
    }

    /// 範圍內的值都相同。
    fn constant(&self, length: usize, code: u32) -> Option<u32> {
        self.find(length, code).map(|span| span.value)
    }

    /// 值所屬的字碼與其位元組數。
    fn source(&self, value: u32) -> Option<(usize, u32)> {
        (1..).zip(&self.0).find_map(|(length, spans)| {
            let mut spans = spans.iter();
            spans.find_map(|span| {
                let code = span.first.checked_add(value.checked_sub(span.value)?)?;
                (code <= span.last).then_some((length, code))
            })
        })
    }
}

/// 逐一加入範圍，重疊時以後加入的為準。
#[derive(Debug, Default)]
pub(super) struct Ranges(BTreeMap<(usize, u32), (u32, u32)>);

impl Ranges {
    /// `rises` 表示值隨字碼遞增，切開時須一併調整。
    pub(super) fn put(&mut self, length: usize, [first, last]: [u32; 2], value: u32, rises: Rises) {
        // 起點不大於 `last` 的項目中，由後往前取出重疊的部分。
        while let Some((&(_, start), &(end, known))) =
            self.0.range((length, 0)..=(length, last)).next_back()
        {
            if end < first {
                break;
            }
            self.0.remove(&(length, start));
            if end > last {
                let moved = match rises {
                    Rises::Yes => known + (last + 1 - start),
                    Rises::No => known,
                };
                self.0.insert((length, last + 1), (end, moved));
            }
            if start < first {
                self.0.insert((length, start), (first - 1, known));
                break;
            }
        }
        self.0.insert((length, first), (last, value));
    }

    fn table(self, pool: &Rc<BufferPool>) -> Result<Table> {
        let mut table = Table::new(pool);
        for ((length, first), (last, value)) in self.0 {
            let spans = length.checked_sub(1).and_then(|at| table.0.get_mut(at));
            let spans = spans.ok_or(Error::Malformed)?;
            spans.push(Span { first, last, value })?;
        }
        Ok(table)
    }
}

/// 範圍內的值是否隨字碼遞增。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rises {
    Yes,
    No,
}

/// 一段有效的字碼，每個位元組各有範圍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Space {
    length: usize,
    low: [u8; 4],
    high: [u8; 4],
}

impl Space {
    /// 長度不符或超過 4 個位元組時無效。
    pub(super) fn new(first: &[u8], last: &[u8]) -> Option<Self> {
        let length = first.len();
        if length != last.len() || !(1..=4).contains(&length) {
            return None;
        }
        let (mut low, mut high) = ([0; 4], [0; 4]);
        low[..length].copy_from_slice(first);
        high[..length].copy_from_slice(last);
        Some(Self { length, low, high })
    }

    /// 開頭相符的位元組數。
    fn matched(&self, bytes: &[u8]) -> usize {
        let limits = self.low.iter().zip(&self.high).take(self.length);
        limits
            .zip(bytes)
            .take_while(|((low, high), byte)| (*low..=*high).contains(byte))
            .count()
    }
}

/// 由字串取出的一個字碼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Code {
    /// 原始的位元組數。
    pub(crate) length: usize,
    pub(crate) value: u32,
    /// 複合字型的 CID。
    pub(crate) cid: Option<u32>,
    /// 符合字碼範圍。
    pub(super) valid: bool,
}

/// 組成一份對照表的內容。
#[derive(Debug, Default)]
pub(super) struct Parts {
    pub(super) spaces: Vec<Space>,
    pub(super) cids: Ranges,
    pub(super) notdefs: Ranges,
}

/// 一份 `CMap`。沒有的項目由上層提供。
#[derive(Debug)]
pub(super) struct CodeMap {
    pub(super) writing: Writing,
    /// 含上層的範圍。
    spaces: Vec<Space>,
    cids: Table,
    notdefs: Table,
    parent: Option<Rc<CodeMap>>,
    /// 直排時取得文字用的橫排 `CMap`。
    horizontal: Option<Rc<CodeMap>>,
}

impl CodeMap {
    /// 沒有任何字碼範圍時無法切分字串，視為損壞。
    pub(super) fn new(
        parts: Parts,
        writing: Writing,
        parent: Option<Rc<Self>>,
        pool: &Rc<BufferPool>,
    ) -> Result<Self> {
        let map = Self {
            writing,
            spaces: parts.spaces,
            cids: parts.cids.table(pool)?,
            notdefs: parts.notdefs.table(pool)?,
            parent: None,
            horizontal: None,
        };
        map.under(parent)
    }

    fn under(mut self, parent: Option<Rc<Self>>) -> Result<Self> {
        let inherited = parent.iter().flat_map(|parent| &parent.spaces);
        for &space in inherited {
            if self.spaces.len() < MAX_SPACES && !self.spaces.contains(&space) {
                self.spaces.push(space);
            }
        }
        self.spaces.truncate(MAX_SPACES);
        if self.spaces.is_empty() {
            return Err(Error::Malformed);
        }
        self.parent = parent;
        Ok(self)
    }

    /// 依 ISO 32000-1 §9.7.6.3 取出 `bytes` 的第一個字碼。空字串沒有字碼。
    pub(super) fn read(&self, bytes: &[u8]) -> Option<Code> {
        let mut whole: Option<usize> = None;
        let (mut most, mut nearest) = (0, usize::MAX);
        for space in &self.spaces {
            let matched = space.matched(bytes);
            if matched == space.length {
                whole = Some(whole.map_or(matched, |known| known.min(matched)));
            }
            if matched > most || (matched == most && space.length < nearest) {
                (most, nearest) = (matched, space.length);
            }
        }
        let length = whole.unwrap_or(nearest).min(bytes.len());
        let value = super::cmap::number(&bytes[..length])?;
        let cid = whole.and_then(|_| {
            self.mapped(length, value)
                .or_else(|| self.undefined(length, value))
        });
        Some(Code {
            length,
            value,
            cid: Some(cid.unwrap_or(0)),
            valid: whole.is_some(),
        })
    }

    fn mapped(&self, length: usize, code: u32) -> Option<u32> {
        let mut map = Some(self);
        while let Some(known) = map {
            let found = known.cids.rising(length, code);
            if found.is_some() {
                return found;
            }
            map = known.parent.as_deref();
        }
        None
    }

    fn undefined(&self, length: usize, code: u32) -> Option<u32> {
        let mut map = Some(self);
        while let Some(known) = map {
            let found = known.notdefs.constant(length, code);
            if found.is_some() {
                return found;
            }
            map = known.parent.as_deref();
        }
        None
    }

    /// 用於取得文字的 CID。直排的標點改用橫排的 CID。
    fn text_cid(&self, length: usize, code: u32) -> Option<u32> {
        if let Some(horizontal) = &self.horizontal {
            return horizontal.mapped(length, code);
        }
        let own = self.cids.rising(length, code);
        let above = || self.parent.as_ref()?.text_cid(length, code);
        if self.writing == Writing::Vertical {
            above().or(own)
        } else {
            own.or_else(above)
        }
    }
}

/// CID 對應的文字。
#[derive(Debug)]
struct Texts {
    single: Table,
    /// 對應到多個字元的 CID，依 CID 遞增。
    strings: Vec<(u32, Box<str>)>,
    _lease: Lease,
}

/// 同一份文件用到的內嵌資料。第一次用到才解壓縮，之後沿用。
#[derive(Debug)]
pub(crate) struct Library {
    pool: Rc<BufferPool>,
    maps: RefCell<HashMap<Vec<u8>, Rc<CodeMap>>>,
    texts: RefCell<HashMap<Collection, Rc<Texts>>>,
}

impl Library {
    pub(crate) fn new(pool: &Rc<BufferPool>) -> Rc<Self> {
        Rc::new(Self {
            pool: Rc::clone(pool),
            maps: RefCell::default(),
            texts: RefCell::default(),
        })
    }

    pub(super) fn pool(&self) -> &Rc<BufferPool> {
        &self.pool
    }

    /// 預先定義的 `CMap`。名稱不在支援範圍時為 `None`。
    pub(super) fn map(&self, name: &[u8]) -> Result<Option<Rc<CodeMap>>> {
        if let Some(map) = self.maps.borrow().get(name) {
            return Ok(Some(Rc::clone(map)));
        }
        let map = match name {
            b"Identity-H" => self.identity(Writing::Horizontal)?,
            b"Identity-V" => self.identity(Writing::Vertical)?,
            _ => {
                let Some(data) = entry(name, &self.pool)? else {
                    return Ok(None);
                };
                self.decode(name, &data)?
            }
        };
        let map = Rc::new(map);
        let mut maps = self.maps.borrow_mut();
        maps.try_reserve(1).map_err(|_| Error::Limit)?;
        maps.insert(name.to_vec(), Rc::clone(&map));
        Ok(Some(map))
    }

    fn identity(&self, writing: Writing) -> Result<CodeMap> {
        let mut parts = Parts::default();
        parts.spaces.extend(Space::new(&[0; 2], &[0xff; 2]));
        parts.cids.put(2, [0, 0xffff], 0, Rises::Yes);
        CodeMap::new(parts, writing, None, &self.pool)
    }

    fn decode(&self, name: &[u8], data: &[u8]) -> Result<CodeMap> {
        let mut reader = Reader(data);
        let writing = match reader.byte()? {
            0 => Writing::Horizontal,
            _ => Writing::Vertical,
        };
        let length = usize::from(reader.byte()?);
        let parent = reader.take(length)?;
        let mut spaces = Vec::new();
        for _ in 0..reader.byte()? {
            let length = usize::from(reader.byte()?);
            let (low, high) = (reader.take(length)?, reader.take(length)?);
            spaces.push(Space::new(low, high).ok_or(Error::Malformed)?);
        }
        let map = CodeMap {
            writing,
            spaces,
            cids: reader.table(Rises::Yes, &self.pool)?,
            notdefs: reader.table(Rises::No, &self.pool)?,
            parent: None,
            horizontal: match name.strip_suffix(b"V") {
                Some(stem) => self.map(&[stem, b"H"].concat())?,
                None => None,
            },
        };
        let parent = if parent.is_empty() {
            None
        } else {
            Some(self.map(parent)?.ok_or(Error::Malformed)?)
        };
        map.under(parent)
    }

    /// 由字碼經 CID 得知的文字。
    pub(super) fn text(
        &self,
        collection: Collection,
        code: Code,
        map: Option<&CodeMap>,
        writing: Writing,
    ) -> Result<Option<String>> {
        let known = map.and_then(|map| map.text_cid(code.length, code.value));
        let Some(cid) = known.or(code.cid).filter(|&cid| cid != 0) else {
            return Ok(None);
        };
        // 沒有對應的橫排 CMap 時，由直排字形的 CID 反查原本的字元。
        if writing == Writing::Vertical && map.is_none_or(|map| map.horizontal.is_none()) {
            let upright = self.map(collection.upright())?;
            let source = upright.and_then(|map| map.cids.source(cid));
            if let Some(ch) = source.and_then(|(length, code)| character(length, code)) {
                return Ok(Some(ch.into()));
            }
        }
        let texts = self.texts(collection)?;
        if let Some(ch) = texts.single.rising(2, cid).and_then(char::from_u32) {
            return Ok(Some(ch.into()));
        }
        let index = texts.strings.binary_search_by_key(&cid, |(cid, _)| *cid);
        Ok(index.ok().map(|at| texts.strings[at].1.to_string()))
    }

    fn texts(&self, collection: Collection) -> Result<Rc<Texts>> {
        if let Some(texts) = self.texts.borrow().get(&collection) {
            return Ok(Rc::clone(texts));
        }
        let data = entry(collection.texts(), &self.pool)?.ok_or(Error::Malformed)?;
        let mut reader = Reader(&data);
        let single = reader.table(Rises::Yes, &self.pool)?;
        let (mut strings, mut next, mut bytes) = (Vec::new(), 0, 0);
        for _ in 0..reader.number()? {
            let cid = reader.number()? + next;
            let length = usize::from(reader.byte()?);
            let text = std::str::from_utf8(reader.take(length)?).map_err(|_| Error::Malformed)?;
            bytes += length;
            strings.push((cid, Box::from(text)));
            next = cid + 1;
        }
        bytes += strings.capacity() * size_of::<(u32, Box<str>)>();
        let texts = Rc::new(Texts {
            single,
            strings,
            _lease: Lease::reserve(&self.pool, bytes)?,
        });
        self.texts
            .borrow_mut()
            .insert(collection, Rc::clone(&texts));
        Ok(texts)
    }
}

/// UCS-2 或 UTF-16BE 的字碼。控制字元不是文字。
pub(super) fn character(length: usize, code: u32) -> Option<char> {
    let ch = match length {
        2 => char::from_u32(code),
        4 => {
            let [a, b, c, d] = code.to_be_bytes();
            let units = [[a, b], [c, d]].map(u16::from_be_bytes);
            let mut chars = char::decode_utf16(units);
            chars.next()?.ok().filter(|_| chars.next().is_none())
        }
        _ => None,
    };
    ch.filter(|ch| !ch.is_control())
}

/// 解開一個項目。
fn entry(name: &[u8], pool: &Rc<BufferPool>) -> Result<Option<ManagedVec<u8>>> {
    let mut reader = Reader(DATA);
    let (mut offset, mut found) = (0, None);
    for _ in 0..reader.number()? {
        let length = usize::from(reader.byte()?);
        let known = reader.take(length)?;
        let [packed, raw] = [reader.size()?, reader.size()?];
        if known == name {
            found = Some((offset, packed, raw));
        }
        offset += packed;
    }
    let Some((offset, packed, size)) = found else {
        return Ok(None);
    };
    reader.take(offset)?;
    let mut data = ManagedVec::new(pool);
    data.resize(size, 0)?;
    let mut decoder = Decompress::new(true);
    let status = decoder.decompress(reader.take(packed)?, &mut data, FlushDecompress::Finish);
    let complete = decoder.total_out() == u64::try_from(size).map_err(|_| Error::Limit)?;
    match status {
        Ok(Status::StreamEnd) if complete => Ok(Some(data)),
        _ => Err(Error::Malformed),
    }
}

/// 依序讀取內嵌資料的欄位。
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(length).ok_or(Error::Malformed)?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8> {
        self.take(1).map(|bytes| bytes[0])
    }

    fn number(&mut self) -> Result<u32> {
        let mut value = 0;
        for shift in [0, 7, 14, 21, 28] {
            let byte = self.byte()?;
            value |= u32::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err(Error::Malformed)
    }

    fn size(&mut self) -> Result<usize> {
        usize::try_from(self.number()?).map_err(|_| Error::Limit)
    }

    fn table(&mut self, rises: Rises, pool: &Rc<BufferPool>) -> Result<Table> {
        let mut table = Table::new(pool);
        for spans in &mut table.0 {
            let count = self.size()?;
            spans.reserve_total(count)?;
            let (mut next, mut expected) = (0_u32, 0_u32);
            for _ in 0..count {
                let first = next.wrapping_add(self.number()?);
                let last = first.wrapping_add(self.number()?);
                let step = self.number()?;
                let step = if step % 2 == 0 {
                    step / 2
                } else {
                    (step / 2).wrapping_neg().wrapping_sub(1)
                };
                let value = expected.wrapping_add(step);
                spans.push(Span { first, last, value })?;
                next = last.wrapping_add(1);
                expected = match rises {
                    Rises::Yes => value.wrapping_add(next.wrapping_sub(first)),
                    Rises::No => value,
                };
            }
        }
        Ok(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_ranges_replace_the_overlapping_part() {
        let pool = BufferPool::new(1 << 20);
        let mut ranges = Ranges::default();
        ranges.put(1, [10, 50], 100, Rises::Yes);
        ranges.put(1, [20, 30], 500, Rises::Yes);
        ranges.put(1, [45, 60], 700, Rises::Yes);
        ranges.put(2, [0, 0xffff], 0, Rises::Yes);
        let table = ranges.table(&pool).expect("範圍");
        let expected = [
            (9, None),
            (10, Some(100)),
            (19, Some(109)),
            (20, Some(500)),
            (30, Some(510)),
            (31, Some(121)),
            (44, Some(134)),
            (45, Some(700)),
            (60, Some(715)),
            (61, None),
        ];
        for (code, value) in expected {
            assert_eq!(table.rising(1, code), value, "{code}");
        }
        assert_eq!(table.rising(2, 0xffff), Some(0xffff));
        assert_eq!(table.rising(3, 0), None);
        // 完全蓋住先前的項目。
        let mut ranges = Ranges::default();
        for code in 0..10 {
            ranges.put(1, [code, code], 7, Rises::No);
        }
        ranges.put(1, [0, 255], 3, Rises::No);
        ranges.put(1, [5, 5], 9, Rises::No);
        let table = ranges.table(&pool).expect("範圍");
        let values = [0, 4, 5, 6, 255].map(|code| table.constant(1, code));
        assert_eq!(values, [3, 3, 9, 3, 3].map(Some));
    }

    #[test]
    fn every_entry_can_be_read() {
        let pool = BufferPool::new(16 << 20);
        let library = Library::new(&pool);
        let mut reader = Reader(DATA);
        let count = reader.number().expect("項目數");
        assert_eq!(count, 59 + 4);
        for _ in 0..count {
            let length = usize::from(reader.byte().expect("長度"));
            let name = reader.take(length).expect("名稱");
            reader.number().expect("壓縮後");
            reader.number().expect("解壓縮後");
            let shown = String::from_utf8_lossy(name);
            if name.ends_with(b"UCS2") {
                continue;
            }
            let map = library.map(name).expect("可讀取").expect("存在");
            let vertical = name.ends_with(b"V");
            assert_eq!(map.writing == Writing::Vertical, vertical, "{shown}");
            assert_eq!(map.horizontal.is_some(), vertical, "{shown}");
        }
        for collection in [
            Collection::Gb1,
            Collection::Cns1,
            Collection::Japan1,
            Collection::Korea1,
        ] {
            library.texts(collection).expect("可讀取");
        }
        // 全部同時存在約 2.2 MiB。
        assert!(pool.usage().live < 3 << 20, "{:?}", pool.usage());
        assert!(library.map(b"UniCNS-UTF8-H").expect("可讀取").is_none());
        drop(library);
        assert_eq!(pool.usage().live, 0);
    }

    /// 列出所有字碼的結果，供 `scripts/cmap/verify.py` 與 Adobe 原始檔比對。
    #[test]
    #[ignore = "由 scripts/cmap/verify.py 執行"]
    fn dump_every_code() {
        use std::io::Write;
        let folder = std::env::var_os("STARDUST_CMAP_DUMP").expect("輸出資料夾");
        let folder = std::path::Path::new(&folder);
        let names = std::fs::read_to_string(folder.join("names.txt")).expect("名稱");
        let pool = BufferPool::new(16 << 20);
        let library = Library::new(&pool);
        for name in names.lines() {
            let out = std::fs::File::create(folder.join(format!("{name}.out"))).expect("輸出檔");
            let mut out = std::io::BufWriter::new(out);
            if let Some(ordering) = name.strip_suffix("-UCS2") {
                let ordering = ordering.trim_start_matches("Adobe-").as_bytes();
                let collection = Collection::new(b"Adobe", ordering).expect("字集");
                for cid in 0..=0xffff {
                    let code = Code {
                        length: 2,
                        value: cid,
                        cid: Some(cid),
                        valid: true,
                    };
                    let text = library
                        .text(collection, code, None, Writing::Horizontal)
                        .expect("文字");
                    if let Some(text) = text {
                        writeln!(out, "{cid} {text}").expect("寫入");
                    }
                }
                continue;
            }
            // 每一行是待查的位元組，不足四個位元組的以 00 補滿。
            let codes = std::fs::read(folder.join(format!("{name}.in"))).expect("字碼");
            let map = library.map(name.as_bytes()).expect("可讀取").expect("存在");
            for bytes in codes.chunks_exact(4) {
                let code = map.read(bytes).expect("字碼");
                let length = u32::try_from(code.length).expect("長度");
                let result = (length << 24) | code.cid.expect("CID");
                out.write_all(&result.to_le_bytes()).expect("寫入");
            }
        }
    }
}
