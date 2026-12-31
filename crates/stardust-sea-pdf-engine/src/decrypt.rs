//! 輸出內容相同、沒有加密的 PDF。規則見 ADR-031。

use std::fmt;
use std::io::{self, Write};

use crate::document::{PdfDocument, ReadError, object_error};
use crate::password::Access;
use crate::syntax::ObjectRef;
use crate::syntax::object::{Dict, Value, field};
use crate::syntax::resolver::{Object, Presence, Resolver};
use crate::syntax::security::Usage;
use crate::writer::{
    self, Attachments, Failure, Found, Outcome, Output, Queue, Turn, remove_crypt, write_value,
};
use crate::{Error, Result};

/// 解密後的檔案大小上限（1 GiB）。
pub const MAX_DECRYPTED_BYTES: u64 = 1 << 30;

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
        let message = "解密後的檔案超過 1 GiB";
        let writer = Writer {
            out: Output::new(out, MAX_DECRYPTED_BYTES, message),
            queue: Queue::default(),
            attachments: Attachments::default(),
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

struct Writer<'a, W: Write> {
    resolver: Resolver<'a>,
    out: Output<W>,
    queue: Queue,
    attachments: Attachments,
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
            on_progress(self.out.count().min(total), total);
        }
        let trailer = self.trailer(root);
        let out = self.out.finish(trailer).map_err(DecryptError::Write)?;
        on_progress(total, total);
        Ok((out, self.is_signed))
    }

    fn error(&mut self, id: ObjectRef, failure: Failure) -> DecryptError {
        match failure {
            Failure::Read(code) => DecryptError::Read(object_error(&mut self.resolver, id, code)),
            Failure::Write(error) => DecryptError::Write(error),
        }
    }

    /// 寫出標頭，並由 Root 與 Info 開始走訪。
    fn begin(&mut self, root: ObjectRef, version: [u8; 2]) -> Outcome<()> {
        let version = writer::version(&mut self.resolver, version)?;
        self.out.header(version)?;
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

    fn follow(&mut self, found: &Found) -> Outcome<()> {
        self.is_signed |= found.is_signed;
        // 佇列由末端取出，反向排入才會依出現的順序處理。
        for &id in found.references.iter().rev() {
            self.visit(id)?;
        }
        if self.resolver.separates_attachments() {
            for value in &found.files {
                self.attachments.add(&mut self.resolver, value, 0)?;
            }
        }
        Ok(())
    }

    fn object(&mut self, id: ObjectRef, turn: Turn) -> Outcome<()> {
        self.resolver.next_object();
        let object = self.resolver.resolve(id)?;
        let mut found = Found::default();
        if !object.has_stream() {
            self.out.object(id, &object.value, &mut found)?;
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
                && !self.attachments.contains(id) =>
            {
                return Ok(self.queue.postpone(id)?);
            }
            _ => {}
        }
        self.stream(&object, &mut found)?;
        self.follow(&found)
    }

    fn stream(&mut self, object: &Object<'a>, found: &mut Found) -> Outcome<()> {
        let mut dict = object.value.dict()?.clone();
        remove_crypt(&mut self.resolver, &mut dict)?;
        let usage = if self.attachments.contains(object.id) {
            Usage::Attachment
        } else {
            Usage::Content
        };
        let data = self.resolver.opened(object, usage)?;
        let resolver = &self.resolver;
        let check = || resolver.check_cancel();
        self.out.stream(object.id, dict, &data, found, check)
    }

    fn trailer(&self, root: ObjectRef) -> Dict {
        let mut trailer = Dict::from([(b"Root".to_vec(), Value::Ref(root))]);
        if let Some(info) = self.resolver.info() {
            trailer.insert(b"Info".to_vec(), info.clone());
        }
        if let Some(id) = self.resolver.file_id() {
            let id = id.iter().cloned().map(Value::Bytes).collect();
            trailer.insert(b"ID".to_vec(), Value::Array(id));
        }
        trailer
    }
}
