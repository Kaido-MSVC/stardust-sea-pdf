//! 輸出內容相同、沒有加密的 PDF。規則見 ADR-031。

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io::{self, BufWriter, Write};

use crate::document::{PdfDocument, ReadError, object_error};
use crate::filters;
use crate::password::Access;
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field, push};
use crate::syntax::resolver::{Object, Presence, Resolver};
use crate::syntax::security::Usage;
use crate::syntax::xref::MAX_ENTRIES;
use crate::{Error, Result};

/// 解密後的檔案大小上限（1 GiB）。
pub const MAX_DECRYPTED_BYTES: u64 = 1 << 30;

/// 寫出串流時，每隔這麼多位元組檢查一次取消旗標。
const INTERVAL: usize = 1 << 20;
/// 檔案規格字典的 `EF` 與 `RF` 內，附件參照的最大深度。
const MAX_ATTACHED_DEPTH: usize = 4;
/// 較短的實數保留原始的十進位值，見 [`crate::syntax::number`]。
const MAX_REAL: usize = 32;

/// 無法輸出解密檔的原因。
#[derive(Debug)]
#[non_exhaustive]
pub enum DecryptError {
    /// 檔案沒有加密。
    NotEncrypted,
    /// 檔案設有限制，而且沒有以輸入的密碼開啟。
    Restricted,
    /// 可到達的物件無法讀取、超過上限或已取消。
    Read(ReadError),
    /// 無法寫入。超過 [`MAX_DECRYPTED_BYTES`] 時為 [`io::ErrorKind::FileTooLarge`]。
    Write(io::Error),
}

impl fmt::Display for DecryptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotEncrypted => f.write_str("檔案沒有加密"),
            Self::Restricted => f.write_str("檔案設有使用限制，需要輸入密碼才能輸出解密後的 PDF"),
            Self::Read(error) => error.fmt(f),
            Self::Write(error) => write!(f, "無法寫入（{}）", error.kind()),
        }
    }
}

impl std::error::Error for DecryptError {}

/// 解密檔與原檔的差別，需要告知使用者。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DecryptWarning {
    /// 原檔設有限制，輸出檔沒有。
    RestrictionsRemoved,
    /// 含有數位簽章，輸出後失效。
    SignaturesInvalidated,
}

impl fmt::Display for DecryptWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RestrictionsRemoved => "輸出檔不再有原本的使用限制，請確認你有權這樣使用其內容",
            Self::SignaturesInvalidated => "檔案含有數位簽章，輸出檔的簽章會失效",
        })
    }
}

impl PdfDocument<'_> {
    /// 檢查能否以 [`Self::decrypt`] 輸出，不讀取內容。
    ///
    /// # Errors
    ///
    /// [`DecryptError::NotEncrypted`] 或 [`DecryptError::Restricted`]。
    pub fn check_decryptable(&self) -> std::result::Result<(), DecryptError> {
        match self.access() {
            Access::Unencrypted => Err(DecryptError::NotEncrypted),
            Access::Empty if self.resolver().has_restrictions() => Err(DecryptError::Restricted),
            Access::Empty | Access::User | Access::Owner => Ok(()),
        }
    }

    /// 將內容相同、沒有加密的 PDF 寫入 `out`。失敗時 `out` 可能已有部分內容。
    ///
    /// `on_progress` 依序收到已寫出的物件數與檔案的物件總數。沒有用到的物件不寫出，
    /// 因此最後一次呼叫才會到達總數。
    ///
    /// # Errors
    ///
    /// 沒有加密、設有限制而需要密碼、可到達的物件無法讀取、超過上限、已取消或寫入失敗。
    pub fn decrypt<W: Write>(
        self,
        out: W,
        on_progress: impl FnMut(usize, usize),
    ) -> std::result::Result<(W, Vec<DecryptWarning>), DecryptError> {
        self.check_decryptable()?;
        let version = self.structure().version;
        let resolver = self.into_resolver();
        let restricted = resolver.has_restrictions();
        let writer = Writer {
            out: Sink {
                out: BufWriter::new(out),
                written: 0,
            },
            queue: Queue::default(),
            attachments: HashSet::new(),
            offsets: Vec::new(),
            is_signed: false,
            resolver,
        };
        let (out, is_signed) = writer.run(version, on_progress)?;
        let warnings = [
            restricted.then_some(DecryptWarning::RestrictionsRemoved),
            is_signed.then_some(DecryptWarning::SignaturesInvalidated),
        ];
        Ok((out, warnings.into_iter().flatten().collect()))
    }
}

/// 處理一個物件時的錯誤，還沒有附上物件編號。
enum Failure {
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

/// 計算位移並限制大小。
struct Sink<W: Write> {
    out: BufWriter<W>,
    written: u64,
}

impl<W: Write> Write for Sink<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if self.written.saturating_add(length) > MAX_DECRYPTED_BYTES {
            let message = "解密後的檔案超過 1 GiB";
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, message));
        }
        self.out.write_all(bytes)?;
        self.written += length;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// 處理一個物件的時機。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    First,
    /// 其他物件都已處理，沒有列為附件的串流就不是附件。
    Last,
}

/// 尚未寫出的物件。同一物件串流內的物件排在一起，減少重複解壓縮。
#[derive(Default)]
struct Queue {
    seen: HashSet<ObjectRef>,
    direct: Vec<ObjectRef>,
    packed: BTreeMap<u32, Vec<ObjectRef>>,
    /// 正在處理的物件串流。
    current: u32,
    /// 還不能確定是不是附件的串流。
    undecided: Vec<ObjectRef>,
}

impl Queue {
    fn add(&mut self, id: ObjectRef, container: Option<u32>) -> Result<()> {
        self.seen.try_reserve(1).map_err(|_| Error::Limit)?;
        if !self.seen.insert(id) {
            return Ok(());
        }
        match container {
            Some(stream) => push(self.packed.entry(stream).or_default(), id),
            None => push(&mut self.direct, id),
        }
    }

    fn next(&mut self) -> Option<(ObjectRef, Turn)> {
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
}

/// 寫出一個物件時發現的內容。
#[derive(Default)]
struct Found {
    references: Vec<ObjectRef>,
    /// 檔案規格字典的 `EF` 與 `RF`。
    files: Vec<Value>,
    is_signed: bool,
}

struct Writer<'a, W: Write> {
    resolver: Resolver<'a>,
    out: Sink<W>,
    queue: Queue,
    /// 檔案規格字典指到的附件。
    attachments: HashSet<ObjectRef>,
    offsets: Vec<(ObjectRef, u64)>,
    is_signed: bool,
}

impl<'a, W: Write> Writer<'a, W> {
    fn run(
        mut self,
        version: [u8; 2],
        mut on_progress: impl FnMut(usize, usize),
    ) -> std::result::Result<(W, bool), DecryptError> {
        let root = self.resolver.root();
        self.begin(root, version)
            .map_err(|failure| self.error(root, failure))?;
        let total = self.resolver.listed();
        while let Some((id, turn)) = self.queue.next() {
            self.object(id, turn)
                .map_err(|failure| self.error(id, failure))?;
            on_progress(self.offsets.len().min(total), total);
        }
        self.end().map_err(DecryptError::Write)?;
        on_progress(total, total);
        let out = self.out.out.into_inner();
        let out = out.map_err(|error| DecryptError::Write(error.into_error()))?;
        Ok((out, self.is_signed))
    }

    fn error(&mut self, id: ObjectRef, failure: Failure) -> DecryptError {
        match failure {
            Failure::Read(code) => DecryptError::Read(object_error(&mut self.resolver, id, code)),
            Failure::Write(error) => DecryptError::Write(error),
        }
    }

    /// 寫出標頭，並由 Root 與 Info 開始走訪。
    fn begin(&mut self, root: ObjectRef, version: [u8; 2]) -> std::result::Result<(), Failure> {
        let catalog = self.resolver.dereference(root)?;
        let stated = match field(catalog.value.dict()?, b"Version") {
            Some(value) => {
                let resolved = self.resolver.direct_value(value)?;
                parse_version(resolved.as_deref().unwrap_or(value))
            }
            None => None,
        };
        let mut version = version.max(stated.unwrap_or_default());
        if version == [0, 0] {
            version = [1, 7];
        }
        let [major, minor] = version;
        write!(self.out, "%PDF-{major}.{minor}\n%")?;
        self.out.write_all(b"\xe2\xe3\xcf\xd3\n")?;
        self.visit(root)?;
        let mut found = Found::default();
        if let Some(info) = self.resolver.info() {
            write_value(&mut io::sink(), info, &mut found)?;
        }
        self.follow(&found)
    }

    /// 排入 `id`。不存在或已釋放的物件等同 null。
    fn visit(&mut self, id: ObjectRef) -> Result<()> {
        if self.resolver.presence(id) != Presence::Listed {
            return Ok(());
        }
        // 加密字典不能寫出，正常的檔案只有 trailer 會參照。
        if self.resolver.encryption == Some(id) {
            return Err(Error::Malformed);
        }
        let container = self.resolver.container(id);
        self.queue.add(id, container)
    }

    fn follow(&mut self, found: &Found) -> std::result::Result<(), Failure> {
        self.is_signed |= found.is_signed;
        // 佇列由末端取出，反向排入才會依出現的順序處理。
        for &id in found.references.iter().rev() {
            self.visit(id)?;
        }
        if self.resolver.separates_attachments() {
            for value in &found.files {
                self.attach(value, 0)?;
            }
        }
        Ok(())
    }

    /// 記下 `value` 指到的所有串流。
    fn attach(&mut self, value: &Value, depth: usize) -> Result<()> {
        if depth > MAX_ATTACHED_DEPTH {
            return Err(Error::Limit);
        }
        match value {
            Value::Ref(id) if self.resolver.presence(*id) == Presence::Listed => {
                let object = self.resolver.dereference(*id)?;
                if !object.has_stream() {
                    return self.attach(&object.value, depth + 1);
                }
                self.attachments.try_reserve(1).map_err(|_| Error::Limit)?;
                self.attachments.insert(object.id);
            }
            Value::Array(items) => {
                for item in items {
                    self.attach(item, depth + 1)?;
                }
            }
            Value::Dict(dict) => {
                for item in dict.values() {
                    self.attach(item, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn object(&mut self, id: ObjectRef, turn: Turn) -> std::result::Result<(), Failure> {
        self.resolver.next_object();
        let object = self.resolver.resolve(id)?;
        let mut found = Found::default();
        if !object.has_stream() {
            self.head(id)?;
            write_value(&mut self.out, &object.value, &mut found)?;
            self.out.write_all(b"\nendobj\n")?;
            return self.follow(&found);
        }
        let dict = object.value.dict()?;
        match field(dict, b"Type") {
            // 不能寫出，略過則會遺漏內容。只有損壞的檔案才會參照到這裡。
            Some(Value::Name(name)) if matches!(name.as_slice(), b"ObjStm" | b"XRef") => {
                return Err(Error::Malformed.into());
            }
            None if turn == Turn::First
                && self.resolver.separates_attachments()
                && !self.attachments.contains(&id) =>
            {
                return Ok(push(&mut self.queue.undecided, id)?);
            }
            _ => {}
        }
        self.stream(&object, &mut found)?;
        self.follow(&found)
    }

    fn stream(
        &mut self,
        object: &Object<'a>,
        found: &mut Found,
    ) -> std::result::Result<(), Failure> {
        let mut dict = object.value.dict()?.clone();
        self.remove_crypt(&mut dict)?;
        let usage = if self.attachments.contains(&object.id) {
            Usage::Attachment
        } else {
            Usage::Content
        };
        let data = self.resolver.opened(object, usage)?;
        let length = i64::try_from(data.len()).map_err(|_| Error::Limit)?;
        dict.insert(b"Length".to_vec(), Value::Int(length));
        self.head(object.id)?;
        write_dict(&mut self.out, &dict, found)?;
        self.out.write_all(b"\nstream\n")?;
        for part in data.chunks(INTERVAL) {
            self.resolver.check_cancel()?;
            self.out.write_all(part)?;
        }
        self.out.write_all(b"\nendstream\nendobj\n")?;
        Ok(())
    }

    /// 移除 `Crypt` 濾鏡與對應的參數。
    fn remove_crypt(&mut self, dict: &mut Dict) -> Result<()> {
        let is_crypt = |value: &Value| matches!(value, Value::Name(name) if name == b"Crypt");
        let resolver = &mut self.resolver;
        let named = filters::crypt(dict, |value| resolver.direct_value(value))?.is_some();
        let Some(filter) = field(dict, b"Filter") else {
            return Ok(());
        };
        let settled = self.resolver.settled(filter)?;
        let rest = match settled.as_deref().unwrap_or(filter) {
            Value::Array(items) => items.get(1..).unwrap_or_default(),
            _ => &[],
        };
        if rest.iter().any(is_crypt) {
            return Err(self.resolver.unsupported("Crypt 不是第一個濾鏡"));
        }
        if !named {
            return Ok(());
        }
        let rest = rest.to_vec();
        let params = match field(dict, b"DecodeParms") {
            Some(params) => {
                let settled = self.resolver.settled(params)?;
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

    fn head(&mut self, id: ObjectRef) -> std::result::Result<(), Failure> {
        push(&mut self.offsets, (id, self.out.written))?;
        writeln!(self.out, "{} {} obj", id.number, id.generation)?;
        Ok(())
    }

    /// 寫出傳統交叉引用表與 trailer。
    fn end(&mut self) -> io::Result<()> {
        self.offsets.sort_unstable_by_key(|(id, _)| id.number);
        let start = self.out.written;
        let size = self
            .offsets
            .last()
            .map_or(1, |(id, _)| u64::from(id.number) + 1);
        self.out.write_all(b"xref\n")?;
        for section in sections(&self.offsets, size) {
            let first = section.first;
            writeln!(self.out, "{first} {}", section.entries.len())?;
            for entry in section.entries {
                match entry {
                    Some((offset, generation)) => {
                        writeln!(self.out, "{offset:010} {generation:05} n ")?;
                    }
                    // 不再使用的編號可以全部指向物件 0。
                    None => self.out.write_all(b"0000000000 65535 f \n")?,
                }
            }
        }
        let root = self.resolver.root();
        let mut trailer = Dict::from([
            (
                b"Size".to_vec(),
                Value::Int(i64::try_from(size).unwrap_or(i64::MAX)),
            ),
            (b"Root".to_vec(), Value::Ref(root)),
        ]);
        if let Some(info) = self.resolver.info() {
            trailer.insert(b"Info".to_vec(), info.clone());
        }
        if let Some(id) = self.resolver.file_id() {
            let id = id.iter().cloned().map(Value::Bytes).collect();
            trailer.insert(b"ID".to_vec(), Value::Array(id));
        }
        self.out.write_all(b"trailer\n")?;
        write_dict(&mut self.out, &trailer, &mut Found::default())?;
        writeln!(self.out, "\nstartxref\n{start}\n%%EOF")
    }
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

/// `1.7` 形式的版本。
fn parse_version(value: &Value) -> Option<[u8; 2]> {
    let text = std::str::from_utf8(value.name().ok()?).ok()?;
    let (major, minor) = text.split_once('.')?;
    Some([major.parse().ok()?, minor.parse().ok()?])
}

/// 巢狀深度已由語法解析限制。
fn write_value(out: &mut impl Write, value: &Value, found: &mut Found) -> io::Result<()> {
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

fn write_name(out: &mut impl Write, name: &[u8]) -> io::Result<()> {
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
