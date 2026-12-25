//! Type 1 字型程式（`FontFile`）的有界容器解析。
//!
//! 上游的 `Type1Font::new` 以遞迴處理連續整數與巢狀程序，不受信任的字型可使堆疊溢位並
//! 中止整個程式，也沒有子程式展開的工作量上限。因此容器在此以迴圈解析，
//! 所有暫存計入文件池，字形指令仍交由上游的 Type 1 解譯器執行。

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use skrifa::raw::ps::cs::{self, CharstringContext, CharstringKind, CommandSink, NopFilterSink};
use skrifa::raw::ps::encoding::PredefinedEncoding;
use skrifa::raw::ps::error::Error as PsError;
use skrifa::raw::types::Fixed;

use crate::buffers::{BufferPool, ManagedVec};
use crate::syntax::object::cancelled;
use crate::{Error, Result};

use super::names::Base;

const EEXEC_SEED: u16 = 55_665;
const CHARSTRING_SEED: u16 = 4_330;
const MAX_ENTRIES: usize = 65_536;
/// 單一字形可執行的字形指令位元組數，含子程式與組合字。
const GLYPH_WORK: usize = 1 << 18;
const NOTDEF: &[u8] = b".notdef";

#[derive(Debug)]
struct Glyph {
    name: Range<usize>,
    code: Range<usize>,
}

#[derive(Debug)]
enum BuiltIn {
    Predefined(PredefinedEncoding),
    IsoLatin1,
    /// 各字碼的字形名稱在 `names` 中的範圍。
    Custom(ManagedVec<Range<usize>>),
}

#[derive(Debug)]
pub(super) struct Type1 {
    /// 已解密的字形指令與子程式。
    code: ManagedVec<u8>,
    names: ManagedVec<u8>,
    glyphs: ManagedVec<Glyph>,
    subrs: ManagedVec<Range<usize>>,
    weights: Vec<Fixed>,
    encoding: Option<BuiltIn>,
    /// 字型座標乘以 1000 後的 `FontMatrix`。單位矩陣時為 `None`。
    matrix: Option<[f64; 6]>,
}

impl Type1 {
    /// 解析 PFA、PFB 或只含分段資料的字型程式。`Length1` 等長度一律不採用。
    pub(super) fn parse(data: &[u8], pool: &Rc<BufferPool>, cancel: &AtomicBool) -> Result<Self> {
        let flat = without_segments(data, pool)?;
        let data = flat.as_deref().unwrap_or(data);
        let start = encrypted_start(data, cancel)?;
        let (clear, cipher) = data.split_at(start);
        let private = decrypt_private(cipher, pool, cancel)?;
        let mut font = Self {
            code: ManagedVec::new(pool),
            names: ManagedVec::new(pool),
            glyphs: ManagedVec::new(pool),
            subrs: ManagedVec::new(pool),
            weights: Vec::new(),
            encoding: None,
            matrix: None,
        };
        font.clear_part(clear, cancel)?;
        font.private_part(&private, cancel)?;
        if font.glyphs.is_empty() {
            return Err(Error::Malformed);
        }
        Ok(font)
    }

    fn clear_part(&mut self, data: &[u8], cancel: &AtomicBool) -> Result<()> {
        let mut lexer = Lexer::new(data, cancel);
        let mut matrix = None;
        while let Some(token) = lexer.next()? {
            match token {
                Token::Name(b"FontMatrix") if matrix.is_none() => {
                    matrix = lexer.numbers::<6>()?;
                }
                Token::Name(b"Encoding") if self.encoding.is_none() => {
                    self.encoding = self.read_encoding(&mut lexer)?;
                }
                Token::Name(b"WeightVector") if self.weights.is_empty() => {
                    self.weights = lexer.weights()?;
                }
                _ => {}
            }
        }
        if let Some(matrix) = matrix {
            let scaled = matrix.map(|value| value * 1000.);
            let [a, b, c, d, ..] = scaled;
            let area = a * d - b * c;
            if scaled.iter().any(|value| value.abs() > 1e6) || area.abs() < 1e-9 {
                return Err(Error::Malformed);
            }
            let identity = [1., 0., 0., 1., 0., 0.];
            let near = |(a, b): (&f64, &f64)| (a - b).abs() < 1e-9;
            self.matrix = (!scaled.iter().zip(&identity).all(near)).then_some(scaled);
        }
        Ok(())
    }

    fn read_encoding(&mut self, lexer: &mut Lexer<'_>) -> Result<Option<BuiltIn>> {
        let predefined = |encoding| Ok(Some(BuiltIn::Predefined(encoding)));
        let array = match lexer.next()? {
            Some(Token::Word(b"StandardEncoding")) => {
                return predefined(PredefinedEncoding::Standard);
            }
            Some(Token::Word(b"ISOLatin1Encoding")) => {
                return Ok(Some(BuiltIn::IsoLatin1));
            }
            Some(Token::Word(b"ExpertEncoding")) => return predefined(PredefinedEncoding::Expert),
            Some(Token::Mark(b'[')) => true,
            Some(Token::Word(word)) if integer(word).is_some() => false,
            _ => return Ok(None),
        };
        let mut codes = ManagedVec::new(self.names.pool());
        codes.resize(256, 0..0)?;
        let mut next = 0;
        let mut procedures = 0_usize;
        while let Some(token) = lexer.next()? {
            match token {
                Token::Mark(b'{') => procedures += 1,
                Token::Mark(b'}') => procedures = procedures.saturating_sub(1),
                _ if procedures > 0 => {}
                Token::Mark(b']') | Token::Word(b"def" | b"readonly") => break,
                Token::Word(word) => next = integer(word).unwrap_or(next),
                Token::Name(name) => {
                    let slot = usize::try_from(next).ok().and_then(|at| codes.get_mut(at));
                    if let Some(slot) = slot {
                        let start = self.names.len();
                        self.names.extend_from_slice(name)?;
                        *slot = start..self.names.len();
                    }
                    if array {
                        next += 1;
                    }
                }
                Token::Mark(_) => {}
            }
        }
        Ok(Some(BuiltIn::Custom(codes)))
    }

    fn private_part(&mut self, data: &[u8], cancel: &AtomicBool) -> Result<()> {
        // 解密結果不會比來源長，先預留可避免逐項重新配置。
        self.code.reserve_total(data.len())?;
        let mut lexer = Lexer::new(data, cancel);
        let mut skip = Some(4);
        while let Some(token) = lexer.next()? {
            match token {
                Token::Name(b"lenIV") => {
                    if let Some(Token::Word(word)) = lexer.next()? {
                        // 負值代表字形指令沒有加密。
                        let length = integer(word).ok_or(Error::Malformed)?;
                        skip = usize::try_from(length).ok();
                    }
                }
                Token::Name(b"Subrs") if self.subrs.is_empty() => {
                    self.read_subrs(&mut lexer, skip)?;
                }
                Token::Name(b"CharStrings") => {
                    self.read_charstrings(&mut lexer, skip)?;
                    if !self.glyphs.is_empty() {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn read_subrs(&mut self, lexer: &mut Lexer<'_>, skip: Option<usize>) -> Result<()> {
        while let Some(token) = lexer.next()? {
            match token {
                Token::Word(b"dup") => {
                    let (Some(Token::Word(index)), Some(Token::Word(length))) =
                        (lexer.next()?, lexer.next()?)
                    else {
                        return Err(Error::Malformed);
                    };
                    let index = integer(index)
                        .and_then(|index| usize::try_from(index).ok())
                        .ok_or(Error::Malformed)?;
                    if index >= MAX_ENTRIES {
                        return Err(Error::Malformed);
                    }
                    let code = self.append_code(lexer.binary(length)?, skip)?;
                    if index >= self.subrs.len() {
                        self.subrs.grow_to(index + 1, 2 * (index + 1))?;
                        self.subrs.resize(index + 1, 0..0)?;
                    }
                    self.subrs[index] = code;
                }
                Token::Word(b"ND" | b"|-" | b"def") => return Ok(()),
                Token::Name(_) => {
                    lexer.step_back();
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn read_charstrings(&mut self, lexer: &mut Lexer<'_>, skip: Option<usize>) -> Result<()> {
        // 其他位置也可能提到此名稱，只有後接字典大小時才是定義。
        if !matches!(lexer.next()?, Some(Token::Word(word)) if integer(word).is_some()) {
            return Ok(());
        }
        while let Some(token) = lexer.next()? {
            match token {
                Token::Name(name) => {
                    let Some(Token::Word(length)) = lexer.next()? else {
                        return Err(Error::Malformed);
                    };
                    let program = lexer.binary(length)?;
                    if self.glyphs.len() >= MAX_ENTRIES {
                        return Err(Error::Limit);
                    }
                    let start = self.names.len();
                    self.names.extend_from_slice(name)?;
                    let name = start..self.names.len();
                    let code = self.append_code(program, skip)?;
                    self.glyphs.push(Glyph { name, code })?;
                }
                Token::Word(b"end") => return Ok(()),
                _ => {}
            }
        }
        Ok(())
    }

    /// 解密並移除提示替換的呼叫。
    ///
    /// `n 1 3 callothersubr pop` 的結果就是 `n`，上游卻會捨棄引數，
    /// 使後續的 `callsubr` 缺少運算元。
    fn append_code(&mut self, program: &[u8], skip: Option<usize>) -> Result<Range<usize>> {
        let start = self.code.len();
        if let Some(skip) = skip {
            for byte in decrypt(program, CHARSTRING_SEED).skip(skip) {
                self.code.push(byte)?;
            }
        } else {
            self.code.extend_from_slice(program)?;
        }
        let (mut from, mut to) = (start, start);
        while from < self.code.len() {
            let rest = &self.code[from..];
            if rest.starts_with(&[140, 142, 12, 16, 12, 17]) {
                from += 6;
                continue;
            }
            let length = match rest[0] {
                12 | 247..=254 => 2,
                255 => 5,
                _ => 1,
            }
            .min(rest.len());
            self.code.copy_within(from..from + length, to);
            from += length;
            to += length;
        }
        self.code.truncate(to);
        Ok(start..to)
    }

    fn find(&self, name: &[u8]) -> Option<usize> {
        self.glyphs
            .iter()
            .position(|glyph| &self.names[glyph.name.clone()] == name)
    }

    /// 內建編碼的字形名稱。
    pub(super) fn built_in(&self, code: u32) -> Option<&[u8]> {
        let code = u8::try_from(code).ok()?;
        match self.encoding.as_ref()? {
            BuiltIn::Predefined(encoding) => Some(encoding.name(code).as_bytes()),
            BuiltIn::IsoLatin1 => Base::IsoLatin1.name(code.into()).map(str::as_bytes),
            BuiltIn::Custom(codes) => {
                let name = codes.get(usize::from(code))?;
                (!name.is_empty()).then(|| &self.names[name.clone()])
            }
        }
    }

    /// 依字形名稱查找。`name` 來自 PDF 編碼，沒有時採用字型內建編碼。
    ///
    /// 只有明示的 `.notdef` 與空白字元可由 `.notdef` 代替，其他缺少的字形不猜測。
    pub(super) fn glyph(&self, name: Option<&[u8]>, code: u32) -> Option<usize> {
        let name = name
            .or_else(|| self.built_in(code))
            .filter(|name| !name.is_empty())
            .unwrap_or(NOTDEF);
        self.find(name).or_else(|| {
            matches!(name, b"space" | b"nbspace" | b"nonbreakingspace" | NOTDEF)
                .then(|| self.find(NOTDEF))
                .flatten()
        })
    }

    pub(super) fn matrix(&self) -> Option<[f64; 6]> {
        self.matrix
    }

    /// 執行字形指令，座標與字寬為套用 `FontMatrix` 前的字型單位。
    pub(super) fn draw(
        &self,
        glyph: usize,
        sink: &mut impl CommandSink,
        cancel: &AtomicBool,
    ) -> Result<Option<f64>> {
        let glyph = self.glyphs.get(glyph).ok_or(Error::Malformed)?;
        let context = Context {
            font: self,
            remaining: Cell::new(GLYPH_WORK),
            error: Cell::new(None),
            cancel,
        };
        let program = &self.code[glyph.code.clone()];
        let width = context
            .charge(program.len())
            .and_then(|()| cs::evaluate(&context, None, program, &mut NopFilterSink::new(sink)));
        if let Some(error) = context.error.get() {
            return Err(error);
        }
        let width = width.map_err(|_| Error::Malformed)?;
        Ok(width.map(|width| f64::from(width.to_bits()) / 65_536.))
    }
}

struct Context<'a> {
    font: &'a Type1,
    remaining: Cell<usize>,
    error: Cell<Option<Error>>,
    cancel: &'a AtomicBool,
}

impl Context<'_> {
    fn charge(&self, amount: usize) -> std::result::Result<(), PsError> {
        let left = cancelled(self.cancel)
            .and_then(|()| self.remaining.get().checked_sub(amount).ok_or(Error::Limit));
        left.map(|left| self.remaining.set(left)).map_err(|error| {
            self.error.set(Some(error));
            PsError::InvalidNumber
        })
    }

    fn component(&self, code: i32) -> std::result::Result<&[u8], PsError> {
        let invalid = || PsError::InvalidSeacCode(code);
        let name = PredefinedEncoding::Standard.name(u8::try_from(code).map_err(|_| invalid())?);
        let glyph = self.font.find(name.as_bytes()).ok_or_else(invalid)?;
        let program = &self.font.code[self.font.glyphs[glyph].code.clone()];
        self.charge(program.len())?;
        Ok(program)
    }
}

impl CharstringContext for Context<'_> {
    fn kind(&self) -> CharstringKind {
        CharstringKind::Type1
    }

    fn seac_components(&self, base: i32, accent: i32) -> std::result::Result<[&[u8]; 2], PsError> {
        Ok([self.component(base)?, self.component(accent)?])
    }

    fn global_subr(&self, _: i32) -> std::result::Result<&[u8], PsError> {
        Err(PsError::MissingSubroutines)
    }

    fn subr(&self, index: i32) -> std::result::Result<&[u8], PsError> {
        let range = usize::try_from(index)
            .ok()
            .and_then(|index| self.font.subrs.get(index))
            .ok_or(PsError::InvalidNumber)?;
        self.charge(range.len().max(1))?;
        Ok(&self.font.code[range.clone()])
    }

    fn weight_vector(&self) -> &[Fixed] {
        &self.font.weights
    }
}

/// 合併 PFB 的 ASCII 與二進位分段。不是 PFB 時傳回 `None`。
fn without_segments(data: &[u8], pool: &Rc<BufferPool>) -> Result<Option<ManagedVec<u8>>> {
    if data.first() != Some(&0x80) {
        return Ok(None);
    }
    let mut flat = ManagedVec::new(pool);
    flat.reserve_total(data.len())?;
    let mut rest = data;
    while let [0x80, 1 | 2, a, b, c, d, tail @ ..] = rest {
        let length = usize::try_from(u32::from_le_bytes([*a, *b, *c, *d]))
            .map_err(|_| Error::Limit)?
            .min(tail.len());
        let (segment, next) = tail.split_at(length);
        flat.extend_from_slice(segment)?;
        rest = next;
    }
    Ok(Some(flat))
}

/// 加密段的起點。以 `currentfile eexec` 判定，不相信 `Length1`。
fn encrypted_start(data: &[u8], cancel: &AtomicBool) -> Result<usize> {
    let mut lexer = Lexer::new(data, cancel);
    let mut armed = false;
    while let Some(token) = lexer.next()? {
        if armed && token == Token::Word(b"eexec") {
            let tail = &data[lexer.position..];
            // 規格禁止密文的第一個位元組是空白。
            let blank = tail.iter().take_while(|byte| b" \t\r\n".contains(byte));
            return Ok(lexer.position + blank.count());
        }
        armed = token == Token::Word(b"currentfile");
    }
    Err(Error::Malformed)
}

fn decrypt_private(
    cipher: &[u8],
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<ManagedVec<u8>> {
    let mut binary = ManagedVec::new(pool);
    let head = cipher.get(..4).ok_or(Error::Malformed)?;
    let hex = head.iter().all(u8::is_ascii_hexdigit);
    binary.reserve_total(if hex { cipher.len() / 2 } else { cipher.len() })?;
    if hex {
        let mut high = None;
        for &byte in cipher {
            let Some(digit) = crate::syntax::object::hex(byte) else {
                if byte.is_ascii_whitespace() {
                    continue;
                }
                break;
            };
            match high.take() {
                Some(high) => binary.push((high << 4) | digit)?,
                None => high = Some(digit),
            }
        }
    } else {
        binary.extend_from_slice(cipher)?;
    }
    cancelled(cancel)?;
    let mut state = EEXEC_SEED;
    for byte in binary.iter_mut() {
        *byte = decrypt_byte(*byte, &mut state);
    }
    // 前四個位元組是亂數，內容不會構成語彙，清空即可。
    let lead = binary.len().min(4);
    binary[..lead].fill(b' ');
    Ok(binary)
}

fn decrypt_byte(cipher: u8, state: &mut u16) -> u8 {
    let [key, _] = state.to_be_bytes();
    *state = u16::from(cipher)
        .wrapping_add(*state)
        .wrapping_mul(52_845)
        .wrapping_add(22_719);
    cipher ^ key
}

fn decrypt(cipher: &[u8], mut state: u16) -> impl Iterator<Item = u8> {
    cipher
        .iter()
        .map(move |&byte| decrypt_byte(byte, &mut state))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Name(&'a [u8]),
    Word(&'a [u8]),
    /// `[`、`]`、`{`、`}`。
    Mark(u8),
}

/// 不遞迴的 PostScript 語彙切分。字串與註解直接略過。
struct Lexer<'a> {
    data: &'a [u8],
    position: usize,
    previous: usize,
    count: usize,
    cancel: &'a AtomicBool,
}

impl<'a> Lexer<'a> {
    fn new(data: &'a [u8], cancel: &'a AtomicBool) -> Self {
        Self {
            data,
            position: 0,
            previous: 0,
            count: 0,
            cancel,
        }
    }

    fn next(&mut self) -> Result<Option<Token<'a>>> {
        self.count += 1;
        if self.count % 1024 == 0 {
            cancelled(self.cancel)?;
        }
        while let Some(&byte) = self.data.get(self.position) {
            self.previous = self.position;
            self.position += 1;
            match byte {
                b'%' => self.advance(|byte| !matches!(byte, b'\r' | b'\n')),
                b'(' => self.string(),
                b'[' | b']' | b'{' | b'}' => return Ok(Some(Token::Mark(byte))),
                b'/' => {
                    let start = self.position;
                    self.advance(is_regular);
                    return Ok(Some(Token::Name(&self.data[start..self.position])));
                }
                byte if is_regular(byte) => {
                    self.advance(is_regular);
                    return Ok(Some(Token::Word(&self.data[self.previous..self.position])));
                }
                _ => {}
            }
        }
        Ok(None)
    }

    fn step_back(&mut self) {
        self.position = self.previous;
    }

    fn advance(&mut self, accept: impl Fn(u8) -> bool) {
        let tail = &self.data[self.position..];
        self.position += tail.iter().take_while(|&&byte| accept(byte)).count();
    }

    fn string(&mut self) {
        let mut depth = 1_usize;
        while let Some(&byte) = self.data.get(self.position) {
            self.position += 1;
            match byte {
                b'\\' => self.position = self.data.len().min(self.position + 1),
                b'(' => depth += 1,
                b')' if depth == 1 => return,
                b')' => depth -= 1,
                _ => {}
            }
        }
    }

    /// 讀取 `長度 RD 資料`。`RD` 的名稱由字型自訂，之後固定一個空白。
    fn binary(&mut self, length: &[u8]) -> Result<&'a [u8]> {
        let length = integer(length)
            .and_then(|length| usize::try_from(length).ok())
            .ok_or(Error::Malformed)?;
        if !matches!(self.next()?, Some(Token::Word(_))) {
            return Err(Error::Malformed);
        }
        let start = self.position.saturating_add(1);
        let end = start.checked_add(length).ok_or(Error::Malformed)?;
        let bytes = self.data.get(start..end).ok_or(Error::Malformed)?;
        self.position = end;
        Ok(bytes)
    }

    fn numbers<const N: usize>(&mut self) -> Result<Option<[f64; N]>> {
        if !matches!(self.next()?, Some(Token::Mark(b'[' | b'{'))) {
            return Ok(None);
        }
        let mut values = [0.; N];
        for value in &mut values {
            let Some(Token::Word(word)) = self.next()? else {
                return Ok(None);
            };
            *value = number(word).ok_or(Error::Malformed)?;
        }
        Ok(Some(values))
    }

    fn weights(&mut self) -> Result<Vec<Fixed>> {
        let mut weights = Vec::new();
        if matches!(self.next()?, Some(Token::Mark(b'['))) {
            while let Some(Token::Word(word)) = self.next()? {
                // 多重主控字型最多十六個主控設計。
                if weights.len() >= 16 {
                    return Err(Error::Malformed);
                }
                weights.push(Fixed::from_f64(number(word).ok_or(Error::Malformed)?));
            }
        }
        Ok(weights)
    }
}

fn is_regular(byte: u8) -> bool {
    !byte.is_ascii_whitespace() && byte != 0 && !b"()<>[]{}/%".contains(&byte)
}

fn number(word: &[u8]) -> Option<f64> {
    let value = std::str::from_utf8(word).ok()?.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

/// 十進位或 `基數#數字` 的整數。
fn integer(word: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(word).ok()?;
    match text.split_once('#') {
        Some((radix, digits)) => {
            let radix = radix
                .parse()
                .ok()
                .filter(|radix| (2..=36).contains(radix))?;
            i64::from_str_radix(digits, radix).ok()
        }
        None => text.parse().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrifa::outline::OutlinePen;
    use skrifa::raw::ps::type1::Type1Font;

    fn encrypt(plain: &[u8], mut state: u16) -> Vec<u8> {
        plain
            .iter()
            .map(|&byte| {
                let cipher = byte ^ state.to_be_bytes()[0];
                state = u16::from(cipher)
                    .wrapping_add(state)
                    .wrapping_mul(52_845)
                    .wrapping_add(22_719);
                cipher
            })
            .collect()
    }

    /// 以未加密的字形指令組成 PFA 的兩個部分。
    fn parts(clear: &str, subrs: &[&[u8]], glyphs: &[(&str, &[u8])]) -> (Vec<u8>, Vec<u8>) {
        let encode = |program: &[u8]| {
            let mut plain = b"four".to_vec();
            plain.extend(program);
            encrypt(&plain, CHARSTRING_SEED)
        };
        let mut private = format!(
            "seed/Private 8 dict dup begin /Subrs {} array\n",
            subrs.len()
        );
        let mut private = std::mem::take(&mut private).into_bytes();
        for (index, program) in subrs.iter().enumerate() {
            let program = encode(program);
            private.extend(format!("dup {index} {} RD ", program.len()).bytes());
            private.extend(program);
            private.extend(b" NP\n");
        }
        private.extend(format!("ND /CharStrings {} dict dup begin\n", glyphs.len()).bytes());
        for (name, program) in glyphs {
            let program = encode(program);
            private.extend(format!("/{name} {} RD ", program.len()).bytes());
            private.extend(program);
            private.extend(b" ND\n");
        }
        private.extend(b"end end\n");
        let clear = format!("%!PS-AdobeFont-1.0: T\n{clear}\ncurrentfile eexec\n");
        (clear.into_bytes(), encrypt(&private, EEXEC_SEED))
    }

    fn pfa(clear: &str, subrs: &[&[u8]], glyphs: &[(&str, &[u8])]) -> Vec<u8> {
        let (mut data, cipher) = parts(clear, subrs, glyphs);
        data.extend(cipher);
        data
    }

    #[derive(Default, Debug, PartialEq)]
    struct Record(Vec<(char, Vec<f64>)>);

    impl OutlinePen for Record {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push(('m', vec![x.into(), y.into()]));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push(('l', vec![x.into(), y.into()]));
        }
        fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
            unreachable!("Type 1 沒有二次曲線");
        }
        #[expect(clippy::many_single_char_names, reason = "依序為三個控制點")]
        fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
            let points = [a, b, c, d, x, y].map(f64::from);
            self.0.push(('c', points.to_vec()));
        }
        fn close(&mut self) {
            self.0.push(('h', Vec::new()));
        }
    }

    fn open(data: &[u8]) -> Result<Type1> {
        Type1::parse(data, &BufferPool::new(8 << 20), &AtomicBool::new(false))
    }

    fn record(font: &Type1, glyph: usize) -> Result<(Record, Option<f64>)> {
        let mut sink = Record::default();
        let width = font.draw(glyph, &mut sink, &AtomicBool::new(false))?;
        Ok((sink, width))
    }

    /// `0 500 hsbw 100 200 rmoveto 50 hlineto 60 vlineto closepath endchar`
    const BOX: &[u8] = &[139, 248, 136, 13, 239, 247, 92, 21, 189, 6, 199, 7, 9, 14];
    const EMPTY: &[u8] = &[139, 248, 136, 13, 14];
    const ENCODING: &str = "/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n\
        /Encoding 256 array 0 1 255 {1 index exch /.notdef put} for\n\
        dup 65/A put dup 8#102 /B put readonly def";

    #[test]
    fn outlines_match_upstream_and_notdef_is_found_by_name() {
        let data = pfa(
            ENCODING,
            &[],
            &[("A", BOX), ("B", EMPTY), (".notdef", EMPTY)],
        );
        let font = open(&data).expect("有效的字型");
        let upstream = Type1Font::new(&data).expect("上游可解析");
        let (outline, width) = record(&font, font.glyph(None, 65).expect("有 A")).expect("輪廓");
        let gid = upstream.encoding().and_then(|codes| codes.map(65));
        let mut expected = Record::default();
        upstream
            .draw(gid.expect("上游對照"), None, &mut expected)
            .expect("上游輪廓");
        assert_eq!(outline, expected);
        assert_eq!(outline.0.len(), 4, "起點、兩條線與閉合");
        assert_eq!(width, Some(500.));
        assert_eq!(font.glyph(None, 66), Some(1), "八進位字碼");
        assert_eq!(font.glyph(None, 67), Some(2), "未編碼者為 .notdef");
        assert_eq!(font.glyph(Some(b"B"), 65), Some(1), "PDF 編碼優先");
        assert_eq!(font.glyph(Some(b"missing"), 65), None, "不猜測缺少的字形");
        assert!(font.matrix().is_none());
    }

    #[test]
    fn segments_hex_and_trailing_garbage_give_the_same_font() {
        let glyphs: &[(&str, &[u8])] = &[(".notdef", EMPTY), ("A", BOX)];
        let (clear, cipher) = parts(ENCODING, &[], glyphs);
        let expected = record(&open(&pfa(ENCODING, &[], glyphs)).expect("PFA"), 1).expect("輪廓");
        let segment = |kind: u8, bytes: &[u8]| {
            let length = u32::try_from(bytes.len()).expect("小型資料");
            let mut out = vec![0x80, kind];
            out.extend(length.to_le_bytes());
            out.extend(bytes);
            out
        };
        let (first, second) = cipher.split_at(20);
        let mut pfb = [segment(1, &clear), segment(2, first), segment(2, second)].concat();
        pfb.extend([0x80, 3]);
        let mut hex = clear;
        for (index, byte) in cipher.iter().enumerate() {
            hex.extend(format!("{byte:02X}").bytes());
            if index % 32 == 31 {
                hex.push(b'\n');
            }
        }
        hex.extend(b"\n0000000000\ncleartomark");
        for data in [pfb, hex] {
            let font = open(&data).expect("同一字型的其他封裝");
            assert_eq!(record(&font, 1).expect("輪廓"), expected);
        }
    }

    #[test]
    fn hint_replacement_and_seac_draw_complete_glyphs() {
        // Subr 0 為提示替換的慣用寫法，Subr 1 只有 return。
        let subrs: &[&[u8]] = &[&[140, 142, 12, 16, 12, 17, 10, 11], &[11]];
        // hsbw 之後先以 1 0 callsubr 替換提示，再畫方框。
        let mut hinted = BOX[..4].to_vec();
        hinted.extend([140, 139, 10]);
        hinted.extend(&BOX[4..]);
        // 0 500 hsbw 0 30 40 65(A) 193(grave) seac
        let accented = [139, 248, 136, 13, 139, 169, 179, 204, 247, 85, 12, 6];
        let glyphs: &[(&str, &[u8])] = &[
            (".notdef", EMPTY),
            ("A", &hinted),
            ("grave", BOX),
            ("Agrave", &accented),
        ];
        let font = open(&pfa(ENCODING, subrs, glyphs)).expect("有效的字型");
        let (plain, _) = record(&font, 2).expect("方框");
        assert_eq!(record(&font, 1).expect("提示替換").0, plain);
        let (combined, width) = record(&font, 3).expect("組合字");
        assert_eq!(width, Some(500.));
        assert_eq!(combined.0.len(), 8);
        assert_eq!(combined.0[..4], plain.0[..]);
        assert_eq!(combined.0[4].1, [130., 240.], "重音依 adx 與 ady 平移");
    }

    #[test]
    fn font_matrix_is_kept_as_an_exact_scale() {
        let clear = "/FontMatrix {0.0005 0 0.0001 .0005 0 0} def /Encoding StandardEncoding def";
        let font = open(&pfa(clear, &[], &[(".notdef", EMPTY), ("A", BOX)])).expect("有效");
        let matrix = font.matrix().expect("不是單位矩陣");
        for (value, expected) in matrix.into_iter().zip([0.5, 0., 0.1, 0.5, 0., 0.]) {
            assert!((value - expected).abs() < 1e-12);
        }
        assert_eq!(font.glyph(None, 65), Some(1), "預設編碼");
        let singular = "/FontMatrix [0 0 0 0 0 0] def";
        assert!(open(&pfa(singular, &[], &[("A", BOX)])).is_err());
    }

    #[test]
    fn hostile_programs_stop_within_the_budget() {
        let header = b"%!PS-AdobeFont-1.0\n".to_vec();
        // 這兩種輸入會使上游遞迴到堆疊溢位。
        for unit in [&b"{ "[..], b"1 "] {
            let mut data = header.clone();
            data.extend(unit.repeat(1 << 20));
            assert_eq!(open(&data).err(), Some(Error::Malformed));
        }
        // 每層呼叫下一層四十次，展開後遠超過上限。
        let subrs: Vec<Vec<u8>> = (0..9_u8)
            .map(|level| {
                let mut program = if level < 8 {
                    [140 + level, 10].repeat(40)
                } else {
                    Vec::new()
                };
                program.push(11);
                program
            })
            .collect();
        let subrs: Vec<&[u8]> = subrs.iter().map(Vec::as_slice).collect();
        let font = open(&pfa("", &subrs, &[("A", &[139, 139, 13, 139, 10, 14])])).expect("可解析");
        assert_eq!(record(&font, 0).err(), Some(Error::Limit));
        // 自我呼叫由上游的深度上限拒絕。
        let font = open(&pfa("", &[&[139, 10]], &[("A", &[139, 10])])).expect("可解析");
        assert!(record(&font, 0).is_err());
    }

    #[test]
    fn truncation_and_corruption_never_panic_and_return_the_budget() {
        let data = pfa(ENCODING, &[&[11]], &[(".notdef", EMPTY), ("A", BOX)]);
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        for end in 0..data.len() {
            drop(Type1::parse(&data[..end], &pool, &cancel));
            let mut broken = data.clone();
            broken[end] ^= 0x55;
            if let Ok(font) = Type1::parse(&broken, &pool, &cancel) {
                for glyph in 0..font.glyphs.len() {
                    drop(record(&font, glyph));
                }
            }
        }
        assert_eq!(pool.usage().live, 0);
        let small = BufferPool::new(64);
        assert_eq!(
            Type1::parse(&data, &small, &cancel).err(),
            Some(Error::Limit)
        );
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let font = open(&data).expect("可解析");
        assert_eq!(
            font.draw(1, &mut Record::default(), &cancel),
            Err(Error::Cancelled)
        );
    }
}
