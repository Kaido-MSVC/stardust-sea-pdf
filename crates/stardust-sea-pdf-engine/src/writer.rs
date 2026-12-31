//! 寫出 PDF 的共用層：標頭、物件、交叉引用表，以及走訪來源物件的佇列。
//!
//! 輸出解密檔（ADR-031）與編輯頁面（ADR-034）使用同一份。這裡不決定要寫出哪些物件。

use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufWriter, Write};

use crate::filters;
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field, push};
use crate::syntax::resolver::{Presence, Resolver};
use crate::syntax::xref::MAX_ENTRIES;
use crate::{Error, Result};

/// 寫出串流時，每隔這麼多位元組檢查一次取消旗標。
const INTERVAL: usize = 1 << 20;
/// 檔案規格字典的 `EF` 與 `RF` 內，附件參照的最大深度。
const MAX_ATTACHED_DEPTH: usize = 4;
/// 較短的實數保留原始的十進位值，見 [`crate::syntax::number`]。
const MAX_REAL: usize = 32;

/// 處理一個物件時的錯誤，還沒有附上物件編號。
pub(crate) enum Failure {
    Read(Error),
    Write(io::Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Read(error)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Write(error)
    }
}

/// 處理物件的結果。
pub(crate) type Outcome<T> = std::result::Result<T, Failure>;

/// 逐一寫出物件，記錄位移並限制大小。
pub(crate) struct Output<W: Write> {
    out: BufWriter<W>,
    written: u64,
    limit: u64,
    /// 超過 `limit` 時的說明。
    message: &'static str,
    offsets: Vec<(ObjectRef, u64)>,
}

impl<W: Write> Write for Output<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if self.written.saturating_add(length) > self.limit {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, self.message));
        }
        self.out.write_all(bytes)?;
        self.written += length;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

impl<W: Write> Output<W> {
    pub(crate) fn new(out: W, limit: u64, message: &'static str) -> Self {
        Self {
            out: BufWriter::new(out),
            written: 0,
            limit,
            message,
            offsets: Vec::new(),
        }
    }

    /// 已寫出的物件數。
    pub(crate) fn count(&self) -> usize {
        self.offsets.len()
    }

    /// 寫出標頭。沒有有效的版本時採用 1.7。
    pub(crate) fn header(&mut self, mut version: [u8; 2]) -> io::Result<()> {
        if version == [0, 0] {
            version = [1, 7];
        }
        let [major, minor] = version;
        write!(self, "%PDF-{major}.{minor}\n%")?;
        self.write_all(b"\xe2\xe3\xcf\xd3\n")
    }

    fn head(&mut self, id: ObjectRef) -> Outcome<()> {
        push(&mut self.offsets, (id, self.written))?;
        writeln!(self, "{} {} obj", id.number, id.generation)?;
        Ok(())
    }

    /// 寫出沒有串流的物件。
    pub(crate) fn object(
        &mut self,
        id: ObjectRef,
        value: &Value,
        found: &mut Found,
    ) -> Outcome<()> {
        self.head(id)?;
        write_value(self, value, found)?;
        self.write_all(b"\nendobj\n")?;
        Ok(())
    }

    /// 寫出串流，`Length` 改為 `data` 的長度。`check` 用來檢查取消旗標。
    pub(crate) fn stream(
        &mut self,
        id: ObjectRef,
        mut dict: Dict,
        data: &[u8],
        found: &mut Found,
        check: impl Fn() -> Result<()>,
    ) -> Outcome<()> {
        let length = i64::try_from(data.len()).map_err(|_| Error::Limit)?;
        dict.insert(b"Length".to_vec(), Value::Int(length));
        self.head(id)?;
        write_dict(self, &dict, found)?;
        self.write_all(b"\nstream\n")?;
        for part in data.chunks(INTERVAL) {
            check()?;
            self.write_all(part)?;
        }
        self.write_all(b"\nendstream\nendobj\n")?;
        Ok(())
    }

    /// 寫出傳統交叉引用表與 `trailer`，並補上 `Size`。
    pub(crate) fn finish(mut self, mut trailer: Dict) -> io::Result<W> {
        let mut offsets = std::mem::take(&mut self.offsets);
        offsets.sort_unstable_by_key(|(id, _)| id.number);
        let start = self.written;
        let size = offsets.last().map_or(1, |(id, _)| u64::from(id.number) + 1);
        self.write_all(b"xref\n")?;
        for section in sections(&offsets, size) {
            let first = section.first;
            writeln!(self, "{first} {}", section.entries.len())?;
            for entry in section.entries {
                match entry {
                    Some((offset, generation)) => {
                        writeln!(self, "{offset:010} {generation:05} n ")?;
                    }
                    // 不再使用的編號可以全部指向物件 0。
                    None => self.write_all(b"0000000000 65535 f \n")?,
                }
            }
        }
        let size = Value::Int(i64::try_from(size).unwrap_or(i64::MAX));
        trailer.insert(b"Size".to_vec(), size);
        self.write_all(b"trailer\n")?;
        write_dict(&mut self, &trailer, &mut Found::default())?;
        writeln!(self, "\nstartxref\n{start}\n%%EOF")?;
        self.out
            .into_inner()
            .map_err(io::IntoInnerError::into_error)
    }
}

/// 處理一個物件的時機。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turn {
    First,
    /// 其他物件都已處理，沒有列為附件的串流就不是附件。
    Last,
}

/// 尚未寫出的物件。同一物件串流內的物件排在一起，減少重複解壓縮。
#[derive(Default)]
pub(crate) struct Queue {
    seen: HashSet<ObjectRef>,
    direct: Vec<ObjectRef>,
    packed: BTreeMap<u32, Vec<ObjectRef>>,
    /// 正在處理的物件串流。
    current: u32,
    /// 還不能確定是不是附件的串流。
    undecided: Vec<ObjectRef>,
}

impl Queue {
    pub(crate) fn add(&mut self, id: ObjectRef, container: Option<u32>) -> Result<()> {
        self.seen.try_reserve(1).map_err(|_| Error::Limit)?;
        if !self.seen.insert(id) {
            return Ok(());
        }
        match container {
            Some(stream) => push(self.packed.entry(stream).or_default(), id),
            None => push(&mut self.direct, id),
        }
    }

    pub(crate) fn next(&mut self) -> Option<(ObjectRef, Turn)> {
        if let Some(id) = self.direct.pop() {
            return Some((id, Turn::First));
        }
        if !self.packed.contains_key(&self.current) {
            let Some((&stream, _)) = self.packed.first_key_value() else {
                return self.undecided.pop().map(|id| (id, Turn::Last));
            };
            self.current = stream;
        }
        let waiting = self.packed.get_mut(&self.current)?;
        let id = waiting.pop();
        if waiting.is_empty() {
            self.packed.remove(&self.current);
        }
        id.map(|id| (id, Turn::First))
    }

    /// 等到其他物件都處理完，才能確定這個串流是不是附件。
    pub(crate) fn postpone(&mut self, id: ObjectRef) -> Result<()> {
        push(&mut self.undecided, id)
    }
}

/// 寫出一個物件時發現的內容。
#[derive(Default)]
pub(crate) struct Found {
    pub(crate) references: Vec<ObjectRef>,
    /// 檔案規格字典的 `EF` 與 `RF`。
    pub(crate) files: Vec<Value>,
    pub(crate) is_signed: bool,
}

/// 檔案規格字典指到的附件。它們的加密方式可能與其他串流不同。
#[derive(Default)]
pub(crate) struct Attachments(HashSet<ObjectRef>);

impl Attachments {
    pub(crate) fn contains(&self, id: ObjectRef) -> bool {
        self.0.contains(&id)
    }

    /// 記下 `value`（`EF` 或 `RF`）指到的所有串流。
    pub(crate) fn add(
        &mut self,
        resolver: &mut Resolver<'_>,
        value: &Value,
        depth: usize,
    ) -> Result<()> {
        if depth > MAX_ATTACHED_DEPTH {
            return Err(Error::Limit);
        }
        match value {
            Value::Ref(id) if resolver.presence(*id) == Presence::Listed => {
                let object = resolver.dereference(*id)?;
                if !object.has_stream() {
                    return self.add(resolver, &object.value, depth + 1);
                }
                self.0.try_reserve(1).map_err(|_| Error::Limit)?;
                self.0.insert(object.id);
            }
            Value::Array(items) => {
                for item in items {
                    self.add(resolver, item, depth + 1)?;
                }
            }
            Value::Dict(dict) => {
                for item in dict.values() {
                    self.add(resolver, item, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// 移除 `Crypt` 濾鏡與對應的參數。
pub(crate) fn remove_crypt(resolver: &mut Resolver<'_>, dict: &mut Dict) -> Result<()> {
    let is_crypt = |value: &Value| matches!(value, Value::Name(name) if name == b"Crypt");
    let named = filters::crypt(dict, |value| resolver.direct_value(value))?.is_some();
    let Some(filter) = field(dict, b"Filter") else {
        return Ok(());
    };
    let settled = resolver.settled(filter)?;
    let rest = match settled.as_deref().unwrap_or(filter) {
        Value::Array(items) => items.get(1..).unwrap_or_default(),
        _ => &[],
    };
    if rest.iter().any(is_crypt) {
        return Err(resolver.unsupported("Crypt 不是第一個濾鏡"));
    }
    if !named {
        return Ok(());
    }
    let rest = rest.to_vec();
    let params = match field(dict, b"DecodeParms") {
        Some(params) => {
            let settled = resolver.settled(params)?;
            match settled.as_deref().unwrap_or(params) {
                Value::Array(items) => items.get(1..).unwrap_or_default().to_vec(),
                // 單一字典只能搭配單一濾鏡。
                Value::Dict(_) if !rest.is_empty() => return Err(Error::Malformed),
                _ => Vec::new(),
            }
        }
        None => Vec::new(),
    };
    for (key, items) in [(b"Filter".as_slice(), rest), (b"DecodeParms", params)] {
        if items.is_empty() {
            dict.remove(key);
        } else {
            dict.insert(key.to_vec(), Value::Array(items));
        }
    }
    Ok(())
}

/// 交叉引用表的一個區段。沒有使用的編號為 `None`。
#[derive(Debug, PartialEq, Eq)]
struct Section {
    first: u32,
    entries: Vec<Option<(u64, u16)>>,
}

/// 依編號排序的位移分成區段。空缺不多時補上釋放項，合併成一個區段。
fn sections(offsets: &[(ObjectRef, u64)], size: u64) -> Vec<Section> {
    let count = u64::try_from(offsets.len()).unwrap_or(u64::MAX);
    let limit = u64::try_from(MAX_ENTRIES).unwrap_or(u64::MAX);
    let is_dense = size <= limit && size <= count.saturating_mul(8).saturating_add(1024);
    let mut sections = vec![Section {
        first: 0,
        entries: vec![None],
    }];
    let mut next = 1;
    for &(id, offset) in offsets {
        if id.number != next && !is_dense {
            sections.push(Section {
                first: id.number,
                entries: Vec::new(),
            });
        }
        if let Some(section) = sections.last_mut() {
            if is_dense {
                section.entries.extend((next..id.number).map(|_| None));
            }
            section.entries.push(Some((offset, id.generation)));
        }
        next = id.number.saturating_add(1);
    }
    sections
}

/// 標頭與 Catalog 的版本中較高者。
pub(crate) fn version(resolver: &mut Resolver<'_>, header: [u8; 2]) -> Result<[u8; 2]> {
    let root = resolver.root();
    let catalog = resolver.dereference(root)?;
    let stated = match field(catalog.value.dict()?, b"Version") {
        Some(value) => {
            let direct = resolver.direct_value(value)?;
            parse_version(direct.as_deref().unwrap_or(value))
        }
        None => None,
    };
    Ok(header.max(stated.unwrap_or_default()))
}

/// `1.7` 形式的版本。
fn parse_version(value: &Value) -> Option<[u8; 2]> {
    let text = std::str::from_utf8(value.name().ok()?).ok()?;
    let (major, minor) = text.split_once('.')?;
    Some([major.parse().ok()?, minor.parse().ok()?])
}

/// 巢狀深度已由語法解析限制。
pub(crate) fn write_value(
    out: &mut impl Write,
    value: &Value,
    found: &mut Found,
) -> io::Result<()> {
    match value {
        Value::Null => out.write_all(b"null"),
        Value::True => out.write_all(b"true"),
        Value::False => out.write_all(b"false"),
        Value::Int(number) => write!(out, "{number}"),
        Value::Real(_) | Value::Long(_) => out.write_all(real(value).as_bytes()),
        Value::Name(name) => write_name(out, name),
        Value::Bytes(bytes) => write_string(out, bytes),
        Value::Array(items) => {
            out.write_all(b"[")?;
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.write_all(b" ")?;
                }
                write_value(out, item, found)?;
            }
            out.write_all(b"]")
        }
        Value::Dict(dict) => write_dict(out, dict, found),
        Value::Ref(id) => {
            found.references.push(*id);
            write!(out, "{} {} R", id.number, id.generation)
        }
    }
}

fn write_dict(out: &mut impl Write, dict: &Dict, found: &mut Found) -> io::Result<()> {
    found.is_signed |= dict.contains_key(b"ByteRange".as_slice())
        && matches!(field(dict, b"Contents"), Some(Value::Bytes(_)));
    if matches!(field(dict, b"Type"), Some(Value::Name(name)) if matches!(name.as_slice(), b"Filespec" | b"F"))
    {
        let files = [b"EF".as_slice(), b"RF"];
        let files = files.into_iter().filter_map(|key| field(dict, key));
        found.files.extend(files.cloned());
    }
    let mut entries: Vec<_> = dict.iter().collect();
    entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
    out.write_all(b"<<")?;
    for (key, value) in entries {
        out.write_all(b" ")?;
        write_name(out, key)?;
        out.write_all(b" ")?;
        write_value(out, value, found)?;
    }
    out.write_all(b" >>")
}

pub(crate) fn write_name(out: &mut impl Write, name: &[u8]) -> io::Result<()> {
    out.write_all(b"/")?;
    for &byte in name {
        if byte.is_ascii_graphic() && !b"()<>[]{}/%#".contains(&byte) {
            out.write_all(&[byte])?;
        } else {
            write!(out, "#{byte:02x}")?;
        }
    }
    Ok(())
}

/// 可列印的 ASCII 寫成一般字串，其餘寫成十六進位。
fn write_string(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    if bytes.iter().all(|byte| matches!(byte, b' '..=b'~')) {
        out.write_all(b"(")?;
        for &byte in bytes {
            if matches!(byte, b'(' | b')' | b'\\') {
                out.write_all(b"\\")?;
            }
            out.write_all(&[byte])?;
        }
        return out.write_all(b")");
    }
    out.write_all(b"<")?;
    for byte in bytes {
        write!(out, "{byte:02x}")?;
    }
    out.write_all(b">")
}

/// 重新解析後仍是相同的實數。
fn real(value: &Value) -> String {
    let number = value.number().unwrap_or_default();
    let Some(exact) = value.decimal() else {
        let text = number.to_string();
        // 沒有小數點會變成整數。
        return if text.contains('.') {
            text
        } else {
            format!("{text}.0")
        };
    };
    let scale = usize::from(exact.scale);
    let digits = exact.coefficient.unsigned_abs().to_string();
    let digits = format!("{digits:0>width$}", width = scale + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale);
    let fraction = if fraction.is_empty() { "0" } else { fraction };
    let sign = if number.is_sign_negative() { "-" } else { "" };
    let text = format!("{whole}.{fraction}");
    // 只剩補上的零會超過長度，去掉後才能再次保留原始值。
    if sign.len() + text.len() > MAX_REAL {
        return format!("{sign}{}", text.trim_matches('0'));
    }
    format!("{sign}{text}")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::buffers::{BufferPool, MAX_MANAGED_BYTES};
    use crate::syntax::object::{Meter, Parser};

    fn parse(text: &str) -> Value {
        let cancel = AtomicBool::new(false);
        let pool = BufferPool::new(MAX_MANAGED_BYTES);
        let mut meter = Meter::new(&cancel, 64).retaining(&pool);
        let mut parser = Parser::new(text.as_bytes(), 0, &mut meter);
        parser.value().expect("值")
    }

    fn written(value: &Value) -> String {
        let mut out = Vec::new();
        write_value(&mut out, value, &mut Found::default()).expect("寫入");
        String::from_utf8(out).expect("ASCII")
    }

    #[test]
    fn values_survive_rewriting() {
        for (text, expected) in [
            ("[1 -2 +3 0]", "[1 -2 3 0]"),
            ("[true false null 5 0 R]", "[true false null 5 0 R]"),
            ("<</B 1/A[/C<</D()>>]>>", "<< /A [/C << /D () >>] /B 1 >>"),
            ("/", "/"),
            ("/A#20#23#2f#e4b", "/A#20#23#2f#e4b"),
            (r"(a\(b\)\\ c)", r"(a\(b\)\\ c)"),
            (r"(\n)", "<0a>"),
            ("<ff00>", "<ff00>"),
        ] {
            assert_eq!(written(&parse(text)), expected);
        }
    }

    #[test]
    fn reals_keep_their_value_and_type() {
        let bits = |value: &Value| value.number().map(f64::to_bits);
        for (text, expected) in [
            ("3.", "3.0"),
            ("-.5", "-0.5"),
            ("0.10", "0.1"),
            ("-0.0", "-0.0"),
            ("12345678901.123456789012", "12345678901.123456789012"),
            // 補上的零會超過 32 位元組，使原始值在重新解析時遺失。
            (
                ".1234567890123456789012345678901",
                ".1234567890123456789012345678901",
            ),
            (
                "1234567890123456789012345678901.",
                "1234567890123456789012345678901.",
            ),
        ] {
            let value = parse(text);
            let output = written(&value);
            assert_eq!(output, expected);
            let again = parse(&output);
            assert_eq!(again.decimal(), value.decimal(), "{text}");
            assert_eq!(bits(&again), bits(&value), "{text}");
        }
        for text in [
            "0.12345678901234567890123456789012345678901234567890",
            "123456789012345678901234567890123456789012.0",
            "-0.000000000000000000000000000000000000000000000001",
        ] {
            let value = parse(text);
            let again = parse(&written(&value));
            assert!(matches!(again, Value::Real(_) | Value::Long(_)), "{text}");
            assert_eq!(bits(&again), bits(&value), "{text}");
        }
    }

    #[test]
    fn sparse_numbers_do_not_inflate_the_table() {
        let at = |number| {
            let id = ObjectRef {
                number,
                generation: 0,
            };
            (id, u64::from(number) * 10)
        };
        let used = |number: u32| Some((u64::from(number) * 10, 0));
        let dense = sections(&[at(1), at(3)], 4);
        let entries = vec![None, used(1), None, used(3)];
        assert_eq!(dense, [Section { first: 0, entries }]);
        let last = u32::MAX;
        let sparse = sections(&[at(1), at(2), at(last)], u64::from(last) + 1);
        let shape = sparse
            .iter()
            .map(|section| (section.first, section.entries.len()));
        assert_eq!(shape.collect::<Vec<_>>(), [(0, 3), (last, 1)]);
    }
}
