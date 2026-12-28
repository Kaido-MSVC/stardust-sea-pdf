//! 標準安全處理程式（ISO 32000-2 §7.6）。密碼的規則見 ADR-030。
//!
//! 支援 V1 與 V2 的 RC4（40 至 128 位元）、V4 的 RC4 與 AES-128，以及 V5 的 AES-256。

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use super::object::{Dict, ObjectRef, Value, cancelled, field};
use crate::buffers::{BufferPool, ManagedVec};
use crate::crypto::{Aes, Rc4, md5, sha256, sha384, sha512};
use crate::password::{Access, Password};
use crate::{Error, Result};

/// 演算法 2 補足密碼的固定字串。
const PAD: [u8; 32] = [
    0x28, 0xbf, 0x4e, 0x5e, 0x4e, 0x75, 0x8a, 0x41, 0x64, 0x00, 0x4e, 0x56, 0xff, 0xfa, 0x01, 0x08,
    0x2e, 0x2e, 0x00, 0xb6, 0xd0, 0x68, 0x3e, 0x80, 0x2f, 0x0c, 0xa9, 0xfe, 0x64, 0x53, 0x69, 0x7a,
];
/// 權限第 5 位元：複製或擷取文字與圖形。
const COPY: u32 = 1 << 4;
/// 列印、修改、複製與註解。
const BASIC: u32 = 0b11_1100;
/// R3 以後的填寫表單、組合頁面與高品質列印。
const EXTENDED: u32 = 1 << 8 | 1 << 10 | 1 << 11;
/// 檢查取消旗標的間隔，單位為位元組，是 AES 區塊的倍數。
const INTERVAL: usize = 1 << 16;
const BLOCK: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Identity,
    Rc4,
    Aes128,
    Aes256,
}

/// 串流的用途。附件可以使用不同的加密方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Usage {
    Content,
    Attachment,
}

/// 已驗證的檔案金鑰與各類資料的加密方式。
pub(super) struct Cipher {
    key: [u8; 32],
    /// 金鑰的有效位元組數，5 至 16，AES-256 為 32。
    length: usize,
    strings: Method,
    streams: Method,
    /// 附件的方式。指名的方式不支援時為 `None`，用到時才回報。
    attachments: Option<Method>,
    /// 串流以 `Crypt` 濾鏡指名的方式。
    named: HashMap<Vec<u8>, Method>,
    metadata: bool,
    /// 以擁有者密碼開啟時為全部允許。
    permissions: u32,
    /// `Perms` 與加密字典一致。只有 AES-256 需要核對，其餘的權限參與金鑰推導。
    confirmed: bool,
    access: Access,
    /// 這個版本有定義的權限位元。
    defined: u32,
}

/// 不顯示金鑰。
impl std::fmt::Debug for Cipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cipher")
            .field("length", &self.length)
            .field("strings", &self.strings)
            .field("streams", &self.streams)
            .finish_non_exhaustive()
    }
}

impl Cipher {
    /// 由加密字典推導並驗證金鑰。`id` 是檔案識別碼的第一個字串。
    ///
    /// 輸入的密碼先當擁有者密碼，再當使用者密碼，都不符時再試空密碼。
    pub(super) fn open(
        dict: &Dict,
        id: &[u8],
        password: Option<&Password>,
        resolve: impl FnMut(&Value) -> Result<Option<Rc<Value>>>,
    ) -> Result<Self> {
        let password = password.filter(|password| !password.is_empty());
        let mut reader = Reader(resolve);
        let mut entry = |key: &[u8]| reader.entry(dict, key);
        let handler = entry(b"Filter")?.ok_or(Error::Malformed)?;
        if handler.name()? != b"Standard" {
            return Err(Error::Encryption);
        }
        let version = entry(b"V")?.map_or(Ok(0), |value| value.int())?;
        let revision = entry(b"R")?.ok_or(Error::Malformed)?.int()?;
        let bits = entry(b"Length")?;
        let length = match (version, revision) {
            (1, 2 | 3) | (2, 2) => 5,
            (2, 3) => {
                let bits = bits.map_or(Ok(40), |value| value.unsigned())?;
                if !(40..=128).contains(&bits) || bits % 8 != 0 {
                    return Err(Error::Malformed);
                }
                bits / 8
            }
            // V4 的金鑰固定為 128 位元。
            (4, 4) => 16,
            (5, 5 | 6) => 32,
            _ => return Err(Error::Encryption),
        };
        let mut named = HashMap::new();
        let (mut strings, mut streams) = (Method::Rc4, Method::Rc4);
        if version >= 4 {
            named = reader.methods(dict, version)?;
            let mut chosen = |key: &[u8]| match reader.entry(dict, key)? {
                None => Ok(Method::Identity),
                Some(name) => find(&named, name.name()?),
            };
            streams = chosen(b"StmF")?;
            strings = chosen(b"StrF")?;
        }
        let attachments = match reader.entry(dict, b"EFF")? {
            Some(name) if version >= 4 => find(&named, name.name()?).ok(),
            _ => Some(streams),
        };
        let mut entry = |key: &[u8]| reader.entry(dict, key);
        let metadata = match entry(b"EncryptMetadata")? {
            None | Some(Value::True) => true,
            Some(Value::False) => false,
            _ => return Err(Error::Malformed),
        };
        let defined = if revision == 2 {
            BASIC
        } else {
            BASIC | EXTENDED
        };
        if version == 5 {
            let flag = if metadata { b'T' } else { b'F' };
            let opened = open_256(revision, flag, password, entry)?;
            return Ok(Self {
                key: opened.key,
                length,
                strings,
                streams,
                attachments,
                named,
                metadata,
                permissions: opened.permissions,
                confirmed: opened.confirmed,
                access: opened.access,
                defined,
            });
        }
        let sealed = Sealed {
            revision,
            length,
            owner: proof(entry(b"O")?.as_ref())?,
            user: proof(entry(b"U")?.as_ref())?,
            permissions: permissions(entry(b"P")?.ok_or(Error::Malformed)?.int()?)?,
            id,
            metadata,
        };
        let (key, access) = sealed.open(password)?;
        Ok(Self {
            key: widened(key),
            length,
            strings,
            streams,
            attachments,
            named,
            metadata,
            permissions: match access {
                Access::Owner => u32::MAX,
                _ => sealed.permissions,
            },
            confirmed: true,
            access,
            defined,
        })
    }

    /// 文件以哪一種密碼開啟。
    pub(super) fn access(&self) -> Access {
        self.access
    }

    /// 信任輸入密碼的人，只有以空密碼開啟時依權限決定。
    pub(super) fn allows_copying(&self) -> bool {
        self.access != Access::Empty || self.permissions & COPY != 0
    }

    /// 有任何一項操作不允許。
    pub(super) fn is_restricted(&self) -> bool {
        self.permissions & self.defined != self.defined
    }

    pub(super) fn separates_attachments(&self) -> bool {
        self.attachments != Some(self.streams)
    }

    /// 權限設定沒有互相矛盾。
    pub(super) fn is_confirmed(&self) -> bool {
        self.confirmed
    }

    /// 演算法 1：由物件編號與世代推導金鑰。AES-256 直接使用檔案金鑰。
    fn object_key(&self, id: ObjectRef, method: Method) -> ([u8; 32], usize) {
        if method == Method::Aes256 {
            return (self.key, self.length);
        }
        let number = id.number.to_le_bytes();
        let generation = id.generation.to_le_bytes();
        let salt: &[u8] = if method == Method::Aes128 {
            b"sAlT"
        } else {
            b""
        };
        let key = md5(&[&self.key[..self.length], &number[..3], &generation, salt]);
        (widened(key), (self.length + 5).min(16))
    }

    /// 解開物件 `id` 內的所有字串。
    pub(super) fn strings(&self, id: ObjectRef, value: Value) -> Result<Value> {
        if self.strings == Method::Identity {
            return Ok(value);
        }
        self.open_strings(&self.object_key(id, self.strings), value)
    }

    /// 巢狀深度已由語法解析限制。
    fn open_strings(&self, key: &([u8; 32], usize), value: Value) -> Result<Value> {
        Ok(match value {
            Value::Bytes(mut bytes) => {
                self.open_string(key, &mut bytes)?;
                Value::Bytes(bytes)
            }
            Value::Array(mut items) => {
                for item in &mut items {
                    *item = self.open_strings(key, std::mem::replace(item, Value::Null))?;
                }
                Value::Array(items)
            }
            Value::Dict(dict) => {
                // 剛解析的字典沒有其他持有者，不會複製。
                let mut dict = Rc::try_unwrap(dict).unwrap_or_else(|dict| (*dict).clone());
                // 數位簽章的內容不加密。
                let signature = dict.contains_key(b"ByteRange".as_slice());
                for (name, item) in &mut dict {
                    if !(signature && name == b"Contents") {
                        *item = self.open_strings(key, std::mem::replace(item, Value::Null))?;
                    }
                }
                Value::Dict(Rc::new(dict))
            }
            value => value,
        })
    }

    fn open_string(&self, (key, length): &([u8; 32], usize), bytes: &mut Vec<u8>) -> Result<()> {
        if self.strings == Method::Rc4 {
            Rc4::new(&key[..*length]).apply(bytes);
            return Ok(());
        }
        let Some(mut previous) = vector(bytes)? else {
            return Ok(());
        };
        bytes.drain(..BLOCK);
        block_cipher(self.strings, key).decrypt_cbc(&mut previous, bytes);
        bytes.truncate(content(bytes)?);
        Ok(())
    }

    /// 串流 `dict` 的加密方式。`crypt` 是 `Crypt` 濾鏡指定的名稱。
    /// 附件的 `Type` 可以省略，此時由呼叫端以 `usage` 指出。
    pub(super) fn method(&self, dict: &Dict, crypt: Option<&[u8]>, usage: Usage) -> Result<Method> {
        if let Some(name) = crypt {
            return find(&self.named, name);
        }
        let kind = match field(dict, b"Type") {
            Some(Value::Name(name)) => name.as_slice(),
            _ => b"",
        };
        match kind {
            // 交叉引用串流一律不加密。
            b"XRef" => Ok(Method::Identity),
            b"Metadata" if !self.metadata => Ok(Method::Identity),
            b"EmbeddedFile" => self.attachments.ok_or(Error::Encryption),
            _ if usage == Usage::Attachment => self.attachments.ok_or(Error::Encryption),
            _ => Ok(self.streams),
        }
    }

    /// 解開物件 `id` 的串流資料，結果計入文件池。
    pub(super) fn stream(
        &self,
        id: ObjectRef,
        method: Method,
        data: &[u8],
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<ManagedVec<u8>> {
        let mut output = ManagedVec::new(pool);
        let (key, length) = self.object_key(id, method);
        match method {
            Method::Identity => output.extend_from_slice(data)?,
            Method::Rc4 => {
                output.extend_from_slice(data)?;
                let mut cipher = Rc4::new(&key[..length]);
                for part in output.chunks_mut(INTERVAL) {
                    cancelled(cancel)?;
                    cipher.apply(part);
                }
            }
            Method::Aes128 | Method::Aes256 => {
                let Some(mut previous) = vector(data)? else {
                    return Ok(output);
                };
                output.extend_from_slice(&data[BLOCK..])?;
                let cipher = block_cipher(method, &key);
                for part in output.chunks_mut(INTERVAL) {
                    cancelled(cancel)?;
                    cipher.decrypt_cbc(&mut previous, part);
                }
                let length = content(&output)?;
                output.truncate(length);
            }
        }
        Ok(output)
    }
}

/// V1、V2 與 V4 的加密字典中，驗證密碼所需的值。
struct Sealed<'a> {
    revision: i64,
    /// 金鑰的位元組數。
    length: usize,
    owner: [u8; 32],
    user: [u8; 32],
    permissions: u32,
    id: &'a [u8],
    metadata: bool,
}

impl Sealed<'_> {
    fn open(&self, password: Option<&Password>) -> Result<([u8; 16], Access)> {
        let encodings = password.into_iter().flat_map(Password::encodings);
        // 內容等於補足字串的密碼就是空密碼，不能視為輸入了密碼。
        let typed: Vec<_> = encodings
            .map(|bytes| padded(&bytes))
            .filter(|bytes| *bytes != PAD)
            .collect();
        for bytes in &typed {
            if let Some(key) = self.key(&self.recovered(bytes)) {
                return Ok((key, Access::Owner));
            }
        }
        for bytes in &typed {
            if let Some(key) = self.key(bytes) {
                return Ok((key, Access::User));
            }
        }
        let key = self.key(&PAD).ok_or(refused(password))?;
        Ok((key, Access::Empty))
    }

    /// 演算法 2，並以演算法 4 或 5 驗證補足後的使用者密碼。
    fn key(&self, password: &[u8; 32]) -> Option<[u8; 16]> {
        let marker: &[u8] = if self.revision >= 4 && !self.metadata {
            &[0xff; 4]
        } else {
            &[]
        };
        let permissions = self.permissions.to_le_bytes();
        let mut key = md5(&[password, &self.owner, &permissions, self.id, marker]);
        if self.revision >= 3 {
            for _ in 0..50 {
                key = md5(&[&key[..self.length]]);
            }
        }
        let valid = if self.revision == 2 {
            let mut check = PAD;
            Rc4::new(&key[..self.length]).apply(&mut check);
            check == self.user
        } else {
            // 只比較前 16 位元組。
            let mut check = md5(&[&PAD, self.id]);
            for turn in 0..20 {
                self.layer(&key, turn, &mut check);
            }
            check == self.user[..16]
        };
        valid.then_some(key)
    }

    /// 演算法 7：以擁有者密碼解開 `O`，得到補足後的使用者密碼。
    fn recovered(&self, owner: &[u8; 32]) -> [u8; 32] {
        let mut key = md5(&[owner]);
        let mut output = self.owner;
        if self.revision == 2 {
            Rc4::new(&key[..self.length]).apply(&mut output);
            return output;
        }
        for _ in 0..50 {
            key = md5(&[&key]);
        }
        for turn in (0..20).rev() {
            self.layer(&key, turn, &mut output);
        }
        output
    }

    /// 以金鑰的各位元組與 `turn` 互斥或之後加密一次。
    fn layer(&self, key: &[u8; 16], turn: u8, data: &mut [u8]) {
        let key = key.map(|byte| byte ^ turn);
        Rc4::new(&key[..self.length]).apply(data);
    }
}

/// 取前 32 位元組，不足時以固定字串補足。
fn padded(password: &[u8]) -> [u8; 32] {
    let mut output = PAD;
    let count = password.len().min(output.len());
    output[..count].copy_from_slice(&password[..count]);
    output[count..].copy_from_slice(&PAD[..PAD.len() - count]);
    output
}

/// 所有密碼都不符時的錯誤。
fn refused(password: Option<&Password>) -> Error {
    password.map_or(Error::Password, |_| Error::IncorrectPassword)
}

/// 後半部補零。
fn widened(key: [u8; 16]) -> [u8; 32] {
    let mut output = [0; 32];
    output[..16].copy_from_slice(&key);
    output
}

fn block_cipher(method: Method, key: &[u8; 32]) -> Aes {
    let (short, _) = key.split_first_chunk().unwrap_or((&[0; 16], &[]));
    match method {
        Method::Aes256 => Aes::aes256(key),
        _ => Aes::aes128(short),
    }
}

/// 加密字典中固定長度的值。有些產生器在後面另外補零。
fn proof<const N: usize>(value: Option<&Value>) -> Result<[u8; N]> {
    let bytes = value.ok_or(Error::Malformed)?.bytes()?;
    bytes.first_chunk().copied().ok_or(Error::Malformed)
}

/// 開啟 AES-256 文件的結果。
struct Opened {
    key: [u8; 32],
    permissions: u32,
    confirmed: bool,
    access: Access,
}

/// 演算法 2.A：取得 AES-256 的檔案金鑰、可採用的權限，以及 `Perms` 是否相符。
/// `metadata` 是 `Perms` 內應有的中繼資料旗標。
fn open_256(
    revision: i64,
    metadata: u8,
    password: Option<&Password>,
    mut entry: impl FnMut(&[u8]) -> Result<Option<Value>>,
) -> Result<Opened> {
    let owner = proof::<48>(entry(b"O")?.as_ref())?;
    let user = proof::<48>(entry(b"U")?.as_ref())?;
    let stated = permissions(entry(b"P")?.ok_or(Error::Malformed)?.int()?)?;
    let hash = |password: &[u8], salt: &[u8], user: &[u8]| match revision {
        5 => sha256(&[password, salt, user]),
        _ => hardened(password, salt, user),
    };
    // 前 32 位元組是驗證值，之後是驗證與金鑰用的兩段鹽。擁有者的雜湊另含 `U`。
    let is_owner = |password: &&[u8]| hash(password, &owner[32..40], &user) == owner[..32];
    let is_user = |password: &&[u8]| hash(password, &user[32..40], b"") == user[..32];
    let typed = || password.into_iter().flat_map(Password::utf8);
    let empty: &[u8] = b"";
    let (password, by_owner, access) = if let Some(found) = typed().find(is_owner) {
        (found, true, Access::Owner)
    } else if let Some(found) = typed().find(is_user) {
        (found, false, Access::User)
    } else if is_user(&empty) {
        (empty, false, Access::Empty)
    } else if is_owner(&empty) {
        (empty, true, Access::Empty)
    } else {
        return Err(refused(password));
    };
    let (sealed, context, name): (_, &[u8], &[u8]) = if by_owner {
        (owner, &user, b"OE")
    } else {
        (user, b"", b"UE")
    };
    let mut key = proof::<32>(entry(name)?.as_ref())?;
    Aes::aes256(&hash(password, &sealed[40..], context)).decrypt_cbc(&mut [0; BLOCK], &mut key);

    let opened = |permissions, confirmed| Opened {
        key,
        permissions,
        confirmed,
        access,
    };
    if access == Access::Owner {
        return Ok(opened(u32::MAX, true));
    }

    // 演算法 13。無法核對時不採信 `P`，否則同時竄改兩者就能取得權限。
    let record = match entry(b"Perms")? {
        Some(Value::Bytes(bytes)) => bytes.first_chunk().copied(),
        _ => None,
    };
    let record = record.map(|record| Aes::aes256(&key).decrypt_block(record));
    let Some([a, b, c, d, _, _, _, _, flag, b'a', b'd', b'b', ..]) = record else {
        return Ok(opened(0, false));
    };
    let recorded = u32::from_le_bytes([a, b, c, d]);
    let confirmed = recorded == stated && flag == metadata;
    Ok(opened(stated & recorded, confirmed))
}

/// 演算法 2.B：R6 的雜湊。
fn hardened(password: &[u8], salt: &[u8], user: &[u8]) -> [u8; 32] {
    /// 每回合重複輸入的次數。
    const REPEATS: usize = 64;
    let mut state = [0; 64];
    let mut length = 32;
    state[..length].copy_from_slice(&sha256(&[password, salt, user]));
    // 密碼的長度有上限，因此最多 64 × (1,024 + 64 + 48) 位元組。
    let mut data = Vec::with_capacity(REPEATS * (password.len() + state.len() + user.len()));
    let mut round = 0;
    loop {
        round += 1;
        data.clear();
        for _ in 0..REPEATS {
            data.extend_from_slice(password);
            data.extend_from_slice(&state[..length]);
            data.extend_from_slice(user);
        }
        let (mut key, mut vector) = ([0; BLOCK], [0; BLOCK]);
        key.copy_from_slice(&state[..BLOCK]);
        vector.copy_from_slice(&state[BLOCK..2 * BLOCK]);
        Aes::aes128(&key).encrypt_cbc(vector, &mut data);
        // 前 16 位元組視為整數除以 3 的餘數。256 除以 3 餘 1，因此等於各位元組的總和。
        let sum: u32 = data[..BLOCK].iter().map(|&byte| u32::from(byte)).sum();
        length = match sum % 3 {
            0 => {
                state[..32].copy_from_slice(&sha256(&[&data]));
                32
            }
            1 => {
                state[..48].copy_from_slice(&sha384(&[&data]));
                48
            }
            _ => {
                state = sha512(&[&data]);
                64
            }
        };
        let last = data.last().map_or(0, |&byte| u32::from(byte));
        // 最後一個位元組不超過 255，因此至多 287 回合。
        if round >= 64 && last + 32 <= round {
            break;
        }
    }
    let mut output = [0; 32];
    output.copy_from_slice(&state[..32]);
    output
}

/// 加密字典的值可能是間接物件。
struct Reader<F>(F);

impl<F: FnMut(&Value) -> Result<Option<Rc<Value>>>> Reader<F> {
    fn value(&mut self, value: &Value) -> Result<Value> {
        let resolved = (self.0)(value)?;
        Ok(resolved.map_or_else(|| value.clone(), |value| (*value).clone()))
    }

    fn entry(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<Value>> {
        let value = field(dict, key)
            .map(|value| self.value(value))
            .transpose()?;
        Ok(value.filter(|value| !matches!(value, Value::Null)))
    }

    /// `CF` 內各個名稱代表的加密方式。
    fn methods(&mut self, dict: &Dict, version: i64) -> Result<HashMap<Vec<u8>, Method>> {
        let mut named = HashMap::new();
        if let Some(filters) = self.entry(dict, b"CF")? {
            for (name, filter) in filters.dict()? {
                let filter = self.value(filter)?;
                let method = match self.entry(filter.dict()?, b"CFM")? {
                    Some(Value::Name(name)) => match (version, name.as_slice()) {
                        (4, b"V2") => Method::Rc4,
                        (4, b"AESV2") => Method::Aes128,
                        (5, b"AESV3") => Method::Aes256,
                        _ => continue,
                    },
                    // 用到時才回報不支援。
                    _ => continue,
                };
                named.try_reserve(1).map_err(|_| Error::Limit)?;
                named.insert(name.clone(), method);
            }
        }
        Ok(named)
    }
}

fn find(named: &HashMap<Vec<u8>, Method>, name: &[u8]) -> Result<Method> {
    if name == b"Identity" {
        return Ok(Method::Identity);
    }
    named.get(name).copied().ok_or(Error::Encryption)
}

/// 32 位元的旗標。有些產生器寫成不帶號的整數。
fn permissions(value: i64) -> Result<u32> {
    u32::try_from(value)
        .or_else(|_| i32::try_from(value).map(|value| u32::from_ne_bytes(value.to_ne_bytes())))
        .map_err(|_| Error::Malformed)
}

/// AES 資料開頭的初始向量。空資料沒有向量，其餘必須是至少兩個完整區塊。
fn vector(data: &[u8]) -> Result<Option<[u8; BLOCK]>> {
    if data.is_empty() {
        return Ok(None);
    }
    if data.len() < 2 * BLOCK || data.len() % BLOCK != 0 {
        return Err(Error::Malformed);
    }
    let vector = data[..BLOCK].try_into().map_err(|_| Error::Malformed)?;
    Ok(Some(vector))
}

/// 去除 PKCS #5 填補後的長度。
fn content(data: &[u8]) -> Result<usize> {
    let count = usize::from(*data.last().ok_or(Error::Malformed)?);
    let length = data.len().checked_sub(count).ok_or(Error::Malformed)?;
    let padding = &data[length..];
    if !(1..=BLOCK).contains(&count) || padding.iter().any(|&byte| usize::from(byte) != count) {
        return Err(Error::Malformed);
    }
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffers::MAX_MANAGED_BYTES;

    const ID: ObjectRef = ObjectRef {
        number: 7,
        generation: 0,
    };

    fn cipher(method: Method) -> Cipher {
        Cipher {
            key: *b"0123456789abcdefghijklmnopqrstuv",
            length: if method == Method::Aes256 { 32 } else { 16 },
            strings: method,
            streams: method,
            attachments: Some(method),
            named: HashMap::new(),
            metadata: true,
            permissions: u32::MAX,
            confirmed: true,
            access: Access::Empty,
            defined: BASIC,
        }
    }

    fn check(data: &[u8], id: ObjectRef, limit: usize, expected: Result<&[u8]>) {
        let pool = BufferPool::new(limit);
        let cancel = AtomicBool::new(false);
        let result = cipher(Method::Aes128).stream(id, Method::Aes128, data, &pool, &cancel);
        let result = result.map(|bytes| bytes.to_vec());
        assert_eq!(result.as_deref().map_err(|code| *code), expected);
        assert_eq!(pool.usage().live, 0, "緩衝區須歸還");
    }

    /// 長度、填補與物件編號不符時都回報錯誤，不會 panic 或超出預算。
    #[test]
    fn aes_data_is_checked_before_use() {
        // 任意密文以零向量解開後，由前一區塊決定最後的填補。
        let block = [0x5a; 16];
        let (key, _) = cipher(Method::Aes128).object_key(ID, Method::Aes128);
        let plain = block_cipher(Method::Aes128, &key).decrypt_block(block);
        let sealed = |padding: [u8; 16]| {
            let mut vector = plain;
            for (value, byte) in vector.iter_mut().zip(padding) {
                *value ^= byte;
            }
            [vector, block].concat()
        };
        let limit = MAX_MANAGED_BYTES;
        check(&sealed([16; 16]), ID, limit, Ok(b""));
        let mut short = *b"content.....\x04\x04\x04\x04";
        check(&sealed(short), ID, limit, Ok(b"content....."));
        check(b"", ID, limit, Ok(b""));

        short[13] = 3;
        for padding in [short, [0; 16], [17; 16], [255; 16]] {
            check(&sealed(padding), ID, limit, Err(Error::Malformed));
        }
        let valid = sealed([16; 16]);
        for length in 1..valid.len() {
            check(&valid[..length], ID, limit, Err(Error::Malformed));
        }
        let other = ObjectRef { number: 8, ..ID };
        check(&valid, other, limit, Err(Error::Malformed));
        let later = ObjectRef {
            generation: 1,
            ..ID
        };
        check(&valid, later, limit, Err(Error::Malformed));
        check(&valid, ID, 8, Err(Error::Limit));

        let string = Value::Array(vec![Value::Bytes(valid[..31].to_vec())]);
        let result = cipher(Method::Aes128).strings(ID, string);
        assert_eq!(result.err(), Some(Error::Malformed));
    }

    /// 簽章內容、交叉引用串流與明文中繼資料不解密。
    #[test]
    fn exempt_data_is_left_alone() {
        let bytes = || Value::Bytes(b"text".to_vec());
        let dict =
            |keys: &[&[u8]]| -> Dict { keys.iter().map(|key| (key.to_vec(), bytes())).collect() };
        let open = |dict: Dict| {
            let value = Value::Dict(Rc::new(dict));
            let value = cipher(Method::Rc4).strings(ID, value).expect("RC4");
            let plain = |key: &[u8]| {
                let dict = value.dict().expect("字典");
                dict.get(key).expect("項目").bytes().expect("字串") == b"text"
            };
            (plain(b"Contents"), plain(b"Reason"))
        };
        assert_eq!(open(dict(&[b"Contents", b"Reason"])), (false, false));
        let signature = dict(&[b"Contents", b"Reason", b"ByteRange"]);
        assert_eq!(open(signature), (true, false));

        let mut cipher = cipher(Method::Aes128);
        let kind = |name: &[u8]| Dict::from([(b"Type".to_vec(), Value::Name(name.to_vec()))]);
        let method =
            |cipher: &Cipher, name: &[u8]| cipher.method(&kind(name), None, Usage::Content);
        assert_eq!(method(&cipher, b"XRef"), Ok(Method::Identity));
        assert_eq!(method(&cipher, b"Metadata"), Ok(Method::Aes128));
        cipher.metadata = false;
        assert_eq!(method(&cipher, b"Metadata"), Ok(Method::Identity));
        assert_eq!(method(&cipher, b"XObject"), Ok(Method::Aes128));
        let named = |name| cipher.method(&Dict::new(), Some(name), Usage::Content);
        assert_eq!(named(b"Identity"), Ok(Method::Identity));
        assert_eq!(named(b"Other"), Err(Error::Encryption));

        // 附件的方式可以不同，不支援時只影響附件。
        cipher.attachments = Some(Method::Identity);
        assert_eq!(method(&cipher, b"EmbeddedFile"), Ok(Method::Identity));
        let attached = |cipher: &Cipher| cipher.method(&Dict::new(), None, Usage::Attachment);
        assert_eq!(attached(&cipher), Ok(Method::Identity));
        cipher.attachments = None;
        assert_eq!(method(&cipher, b"EmbeddedFile"), Err(Error::Encryption));
        assert_eq!(attached(&cipher), Err(Error::Encryption));
        assert_eq!(method(&cipher, b"XObject"), Ok(Method::Aes128));
    }

    #[test]
    fn permissions_accept_both_signs() {
        assert_eq!(permissions(-20), Ok(0xffff_ffec));
        assert_eq!(permissions(0xffff_ffec), Ok(0xffff_ffec));
        assert_eq!(permissions(1 << 32), Err(Error::Malformed));
        assert_eq!(permissions(i64::MIN), Err(Error::Malformed));
    }
}
