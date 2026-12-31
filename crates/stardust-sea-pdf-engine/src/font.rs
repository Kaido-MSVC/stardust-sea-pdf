//! 字碼、度量與 `ToUnicode` 對照。

mod bolden;
mod cmap;
pub(crate) mod cmaps;
mod composite;
mod embedded;
mod hint;
pub(crate) mod installed;
mod marks;
mod names;
mod slant;
mod standard;
mod type1;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use crate::buffers::{BufferPool, Lease};
use crate::content::{BlankEncoding, FontStyle, GlyphOutline, Matrix, SyntheticBlankGlyph};
use crate::syntax::number::{Decimal, Number};
use crate::syntax::object::{Dict, Value, field, push, required};
use crate::syntax::resolver::Resolver;
use crate::{Error, Mapping, Result};

use cmaps::Code;
use composite::Composite;
use standard::Standard;

/// `WinAnsiEncoding` 與 `MacRomanEncoding` 都把此字碼定為 `space`。
const SPACE: u32 = 0x20;

#[derive(Debug)]
pub(crate) struct Font {
    pub(crate) name: Vec<u8>,
    composite: Option<Composite>,
    unicode: cmap::Cmap,
    base: Option<names::Base>,
    differences: HashMap<u32, Vec<u8>>,
    widths: Vec<Width>,
    default_width: Number,
    vertical: Option<VerticalMetrics>,
    pub(crate) ascent: f64,
    pub(crate) descent: f64,
    pub(crate) style: FontStyle,
    pub(crate) family: Option<Rc<str>>,
    embedded: Option<embedded::Embedded>,
    absence: Absence,
    /// 名稱完全相符的標準 14 字型。
    standard: Option<Standard>,
    /// 使用內建的核取符號，見 [`Self::marks`]。
    has_marks: bool,
    /// 字碼 0x20 可依 ADR-016 方案 A 以合成空白替代。
    blank: Option<SyntheticBlankGlyph>,
    /// 鍵含位元組數，`<41>` 與 `<0041>` 是不同的字碼。
    outlines: RefCell<HashMap<(usize, u32), Rc<GlyphOutline>>>,
    pub(crate) type3: Option<Type3>,
    /// 字寬、對照表及度量來源計入文件池的份額。
    lease: Option<Lease>,
}

/// 字型程式的來源，或沒有字型程式的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Absence {
    /// 內嵌字型，含格式未支援者。
    Embedded,
    /// 未嵌入。值表示啟用已安裝字型後可能找到。
    Missing(bool),
    /// 已啟用已安裝字型，但沒有名稱相符的字型。
    NotInstalled,
    /// 已啟用已安裝字型，但不知道字碼是哪個字。
    Unmapped,
    /// 以已安裝的字型替代。
    Substituted {
        installed: String,
        synthetic_bold: bool,
        synthetic_italic: bool,
    },
}

#[derive(Debug)]
pub(crate) struct Type3 {
    pub(crate) matrix: Matrix,
    pub(crate) source: [Option<Decimal>; 6],
    pub(crate) bbox: [f64; 4],
    pub(crate) dictionary: Rc<Dict>,
}

fn array_numbers<const N: usize>(value: &Value) -> Result<[f64; N]> {
    let values: &[Value; N] = value.array()?.try_into().map_err(|_| Error::Malformed)?;
    let mut result = [0.; N];
    for (number, value) in result.iter_mut().zip(values) {
        *number = value.number()?;
    }
    Ok(result)
}

#[derive(Debug)]
enum Width<T = Number> {
    Run(u32, Vec<T>),
    Range(u32, u32, T),
}

impl<T: Copy> Width<T> {
    fn first(&self) -> u32 {
        match self {
            Self::Run(first, _) | Self::Range(first, _, _) => *first,
        }
    }

    fn at(&self, code: u32) -> Option<T> {
        match self {
            Self::Run(first, widths) => widths
                .get(usize::try_from(code.checked_sub(*first)?).ok()?)
                .copied(),
            Self::Range(first, last, width) => (*first..=*last).contains(&code).then_some(*width),
        }
    }
}

fn lookup_width<T: Copy>(widths: &[Width<T>], code: u32) -> Option<T> {
    let index = widths
        .partition_point(|width| width.first() <= code)
        .checked_sub(1)?;
    widths[index].at(code)
}

#[derive(Debug)]
struct VerticalMetrics {
    widths: Vec<Width<[Number; 3]>>,
    default: [Number; 2],
}

pub(crate) fn with_value<'a, T>(
    resolver: &mut Resolver<'a>,
    value: &Value,
    apply: impl FnOnce(&mut Resolver<'a>, &Value) -> Result<T>,
) -> Result<T> {
    let direct = resolver.direct_value(value)?;
    apply(resolver, direct.as_deref().unwrap_or(value))
}

/// 讀取字典的欄位，先解開間接的純量與陣列元素。
pub(crate) fn lookup<T>(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    key: &[u8],
    parse: impl FnOnce(&Value) -> Result<T>,
) -> Result<Option<T>> {
    let Some(value) = field(dict, key) else {
        return Ok(None);
    };
    let direct = resolver.settled(value)?;
    match direct.as_deref().unwrap_or(value) {
        Value::Null => Ok(None),
        value => parse(value).map(Some),
    }
}

/// 字型的附屬資料損壞時改用預設值，其餘資料仍可使用。取消與資源上限照常往外傳。
fn salvaged<T>(result: Result<T>, default: impl FnOnce() -> T) -> Result<T> {
    crate::tolerate(result).map(|value| value.unwrap_or_else(default))
}

/// 名稱欄位，可為間接參照。
pub(crate) fn name(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    key: &[u8],
) -> Result<Option<Vec<u8>>> {
    lookup(resolver, dict, key, |value| {
        value.name().map(<[u8]>::to_vec)
    })
}

impl Font {
    pub(crate) fn size(&self) -> usize {
        let mapping = self
            .unicode
            .values
            .values()
            .map(|text| text.capacity() + 48)
            .sum::<usize>();
        let widths = self
            .widths
            .iter()
            .map(|width| match width {
                Width::Run(_, values) => values.capacity() * size_of::<Number>(),
                Width::Range(..) => 0,
            })
            .sum::<usize>();
        mapping
            + widths
            + self.widths.capacity() * size_of::<Width>()
            + self.name.capacity()
            + self.differences.capacity() * 16
            + self.vertical.as_ref().map_or(0, |vertical| {
                vertical.widths.capacity() * size_of::<Width<[Number; 3]>>()
                    + vertical
                        .widths
                        .iter()
                        .map(|width| match width {
                            Width::Run(_, values) => values.capacity() * size_of::<[Number; 3]>(),
                            Width::Range(..) => 0,
                        })
                        .sum::<usize>()
            })
            + 256
    }

    pub(crate) fn absence(&self) -> &Absence {
        &self.absence
    }

    /// 有內嵌的字型程式，但不能辨識格式時也算在內。
    pub(crate) fn is_embedded(&self) -> bool {
        self.absence == Absence::Embedded
    }

    pub(crate) fn load(resolver: &mut Resolver<'_>, value: &Value) -> Result<Self> {
        let direct = resolver.direct_value(value)?;
        let Value::Dict(dict) = direct.as_deref().unwrap_or(value) else {
            return Err(Error::Malformed);
        };
        let mut font = Self::from_dict(resolver, dict)?;
        font.find_installed(resolver, dict)?;
        if name(resolver, dict, b"Subtype")?.as_deref() == Some(b"Type3") {
            let mut source = [None; 6];
            let matrix = lookup(resolver, dict, b"FontMatrix", |matrix| {
                for (number, value) in source.iter_mut().zip(matrix.array()?) {
                    *number = value.decimal();
                }
                array_numbers(matrix)
            })?;
            let bbox = lookup(resolver, dict, b"FontBBox", array_numbers)?;
            font.type3 = Some(Type3 {
                matrix: Matrix(matrix.ok_or(Error::Malformed)?),
                source,
                bbox: bbox.ok_or(Error::Malformed)?,
                dictionary: Rc::clone(dict),
            });
        }
        // 剖析階段受語彙數與單一字型上限限制，保留的內容再計入共用池。
        font.lease = Some(Lease::reserve(&resolver.pool(), font.size())?);
        Ok(font)
    }

    /// 以內建輪廓顯示核取符號的 `ZapfDingbats`，字碼、文字與字寬都與標準 14 字型相同。
    pub(crate) fn marks(resolver: &mut Resolver<'_>) -> Result<Self> {
        let name = |text: &[u8]| Value::Name(text.to_vec());
        let dict = Dict::from([
            (b"Type".to_vec(), name(b"Font")),
            (b"Subtype".to_vec(), name(b"Type1")),
            (b"BaseFont".to_vec(), name(b"ZapfDingbats")),
        ]);
        Ok(Self {
            has_marks: true,
            ..Self::from_dict(resolver, &dict)?
        })
    }

    /// 未嵌入且能得知字元的字型，改用已安裝的字型。
    fn find_installed(&mut self, resolver: &mut Resolver<'_>, dict: &Dict) -> Result<()> {
        if self.is_embedded() {
            return Ok(());
        }
        let type3 = name(resolver, dict, b"Subtype")?.as_deref() == Some(b"Type3");
        // 沒有 Widths 時字距未知，只有標準 14 字型有規格的字寬。
        let measured =
            self.composite.is_some() || self.standard.is_some() || !self.widths.is_empty();
        // 直排的標點需要另外的字形，不能以橫排字形代替。
        if type3 || !measured || self.is_vertical() {
            return Ok(());
        }
        let mapped = !self.unicode.values.is_empty()
            || self.composite.as_ref().is_none_or(Composite::knows_text);
        if !resolver.uses_installed_fonts() {
            self.absence = Absence::Missing(mapped);
            return Ok(());
        }
        if !mapped {
            self.absence = Absence::Unmapped;
            return Ok(());
        }
        let Some(found) = resolver.installed_font(&self.name, self.style)? else {
            self.absence = Absence::NotInstalled;
            return Ok(());
        };
        self.absence = Absence::Substituted {
            installed: found.name.clone(),
            synthetic_bold: found.synthetic_bold,
            synthetic_italic: found.synthetic_italic,
        };
        // 沒有 Encoding 的 TrueType 字型以字型內建的對照為準。
        let builtin = field(dict, b"Encoding").is_none()
            && self.standard.is_none()
            && name(resolver, dict, b"Subtype")?.as_deref() == Some(b"TrueType");
        let lookup = if builtin {
            embedded::Lookup::Builtin
        } else {
            embedded::Lookup::Character
        };
        self.embedded = Some(embedded::Embedded::installed(found, lookup));
        Ok(())
    }

    #[expect(clippy::too_many_lines, reason = "依序讀取字型字典的各個項目")]
    fn from_dict(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Self> {
        let subtype = name(resolver, dict, b"Subtype")?.ok_or(Error::Malformed)?;
        let subtype = subtype.as_slice();
        let composite = match subtype {
            b"Type0" => true,
            b"Type1" | b"TrueType" | b"MMType1" | b"Type3" => false,
            other => return Err(resolver.unsupported_name("字型類型", other)),
        };
        let name = match (name(resolver, dict, b"BaseFont")?, subtype) {
            (Some(name), _) => name,
            (None, b"Type3") => b"Type3".to_vec(),
            (None, _) => b"Unnamed".to_vec(),
        };
        let unicode = match field(dict, b"ToUnicode") {
            Some(Value::Ref(id)) => salvaged(
                cmap::load(resolver, *id, &mut Vec::new()),
                cmap::Cmap::default,
            )?,
            _ => cmap::Cmap::default(),
        };
        let mut composite = if composite {
            Some(Composite::load(resolver, dict)?)
        } else {
            None
        };
        let (base, differences) = if composite.is_some() {
            (None, HashMap::new())
        } else {
            let encoding = encoding(resolver, field(dict, b"Encoding"));
            salvaged(encoding, || (None, HashMap::new()))?
        };
        let (mut metrics, embedded, has_program) = if let Some(composite) = &mut composite {
            with_value(
                resolver,
                required(dict, b"DescendantFonts")?,
                |resolver, value| {
                    let [descendant] = value.array()? else {
                        return Err(Error::Malformed);
                    };
                    with_value(resolver, descendant, |resolver, value| {
                        let dict = value.dict()?;
                        composite.identify(resolver, dict)?;
                        Ok((
                            metrics(resolver, dict, Some(composite.is_vertical()))?,
                            salvaged(embedded::Embedded::load(resolver, dict), || None)?,
                            has_program(resolver, dict)?,
                        ))
                    })
                },
            )?
        } else {
            (
                metrics(resolver, dict, None)?,
                salvaged(embedded::Embedded::load(resolver, dict), || None)?,
                has_program(resolver, dict)?,
            )
        };
        let standard = if composite.is_some() || subtype == b"Type3" {
            None
        } else {
            Standard::from_name(&name)
        };
        metrics.fill_extent(standard);
        // 沒有字型程式的字型沒有內建編碼可用，依規格以 StandardEncoding 為準。
        let base = base.or_else(|| {
            let named = match standard {
                Some(standard) => !standard.is_symbolic(),
                None => field(dict, b"Encoding").is_some(),
            };
            (named && composite.is_none() && !has_program).then_some(names::Base::Standard)
        });
        let blank = if composite.is_none()
            && subtype != b"Type3"
            && !differences.contains_key(&SPACE)
            && blank_mapping(&unicode)
        {
            blank_glyph(resolver, dict, &metrics.widths)?
        } else {
            None
        };
        Ok(Self {
            name,
            composite,
            unicode,
            base,
            differences,
            widths: metrics.widths,
            default_width: metrics.default_width,
            vertical: metrics.vertical,
            ascent: metrics.ascent,
            descent: metrics.descent,
            style: metrics
                .style
                .or(embedded.as_ref().map(embedded::Embedded::style)),
            family: embedded
                .as_ref()
                .and_then(embedded::Embedded::family)
                .map(Rc::from),
            embedded,
            absence: if has_program {
                Absence::Embedded
            } else {
                Absence::Missing(false)
            },
            standard,
            has_marks: false,
            blank,
            outlines: RefCell::default(),
            type3: None,
            lease: None,
        })
    }

    /// 取出 `bytes` 的第一個字碼。
    pub(crate) fn read_code(&self, bytes: &[u8]) -> Result<Code> {
        if let Some(composite) = &self.composite {
            return composite.read(bytes);
        }
        let first = bytes.first().ok_or(Error::Malformed)?;
        Ok(Code {
            length: 1,
            value: u32::from(*first),
            cid: None,
            valid: true,
        })
    }

    pub(crate) fn lookup(&self, code: Code) -> Result<(String, Mapping)> {
        if let Some(value) = self.unicode.values.get(&(code.length, code.value)) {
            return Ok((value.clone(), Mapping::ToUnicode));
        }
        let text = if let Some(composite) = &self.composite {
            composite.text(code)?
        } else {
            let glyph = self.encoding_character(code.value).map(String::from);
            glyph.or_else(|| self.named_text(code.value))
        };
        Ok(text.map_or((String::new(), Mapping::Unknown), |text| {
            (text, Mapping::Encoding)
        }))
    }

    /// 由字形名稱得知的文字。只供取出文字，字形仍依 [`Self::encoding_character`] 查找。
    fn named_text(&self, raw: u32) -> Option<String> {
        let built_in;
        let name = if let Some(name) = self.glyph_name(raw).or_else(|| self.base_name(raw)) {
            name
        } else {
            built_in = self.embedded.as_ref()?.built_in_name(raw)?;
            built_in.as_slice()
        };
        let ligature = match name {
            b"ff" => Some("ff"),
            b"fi" => Some("fi"),
            b"fl" => Some("fl"),
            b"ffi" => Some("ffi"),
            b"ffl" => Some("ffl"),
            _ => None,
        };
        ligature
            .map(str::to_owned)
            .or_else(|| standard::character(name).map(String::from))
    }

    fn encoding_character(&self, raw: u32) -> Option<char> {
        if !self.is_embedded() && self.type3.is_none() {
            if let Some(found) = self.unembedded_character(raw) {
                return Some(found);
            }
        }
        match self.glyph_name(raw) {
            Some(name) => glyph_name(name),
            None if self.base == Some(names::Base::WinAnsi) => win_ansi(raw),
            None => None,
        }
    }

    /// 未嵌入的字型只能由編碼得知字元，因此使用完整的字形名稱對照。
    fn unembedded_character(&self, raw: u32) -> Option<char> {
        let name = self.glyph_name(raw);
        if let Some(standard) = self.standard.filter(|standard| standard.is_symbolic()) {
            return standard.special(raw, name)?.character();
        }
        name.or_else(|| self.base_name(raw))
            .and_then(standard::character)
    }

    fn base_name(&self, raw: u32) -> Option<&'static [u8]> {
        self.base.and_then(|base| base.name(raw)).map(str::as_bytes)
    }

    /// 繪製已安裝字型所用的字元。
    fn installed_character(&self, code: Code) -> Result<Option<char>> {
        if self.composite.is_none() {
            if let Some(found) = self.encoding_character(code.value) {
                return Ok(Some(found));
            }
        }
        let (text, mapping) = self.lookup(code)?;
        // 簡單字型的字形名稱已在上面查過，多字元的名稱不是單一字形。
        if self.composite.is_none() && mapping != Mapping::ToUnicode {
            return Ok(None);
        }
        let mut chars = text.chars();
        Ok(chars.next().filter(|_| chars.next().is_none()))
    }

    pub(crate) fn glyph_name(&self, raw: u32) -> Option<&[u8]> {
        self.differences.get(&raw).map(Vec::as_slice)
    }

    pub(crate) fn outline(
        &self,
        code: Code,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<Option<Rc<GlyphOutline>>> {
        if self.has_marks {
            return marks::outline(code.value, pool);
        }
        let Some(embedded) = &self.embedded else {
            return Ok(None);
        };
        let mut cache = self.outlines.borrow_mut();
        let (known, raw) = ((code.length, code.value), code.value);
        if let Some(outline) = cache.get(&known) {
            return Ok(Some(Rc::clone(outline)));
        }
        let character = if self.is_embedded() {
            self.encoding_character(raw)
        } else {
            self.installed_character(code)?
        };
        let key = embedded::GlyphKey {
            code: raw,
            cid: code.cid,
            character,
            name: self.glyph_name(raw),
            base: self.base_name(raw),
        };
        let result = embedded.outline(key, pool, cancel)?;
        if let Some(outline) = &result {
            if cache.len() >= 4096 {
                return Err(Error::Limit);
            }
            cache.try_reserve(1).map_err(|_| Error::Limit)?;
            cache.insert(known, Rc::clone(outline));
        }
        Ok(result)
    }

    /// 未嵌入字型的合成空白。只在沒有輪廓時由內容解譯器採用。
    pub(crate) fn synthetic_blank(&self, code: Code) -> Option<SyntheticBlankGlyph> {
        self.blank.filter(|glyph| glyph.code == code.value)
    }

    /// 複合字型的字寬依 CID，簡單字型依字碼。
    pub(crate) fn advance(&self, code: Code) -> Number {
        let code = code.cid.unwrap_or(code.value);
        let standard = || {
            let standard = self.standard.filter(|_| self.widths.is_empty())?;
            let name = self.glyph_name(code).or_else(|| self.base_name(code));
            let width = standard.width(code, name)?;
            Some(Number::whole(f64::from(width)))
        };
        lookup_width(&self.widths, code)
            .or_else(standard)
            .unwrap_or(self.default_width)
    }

    pub(crate) fn is_composite(&self) -> bool {
        self.composite.is_some()
    }

    pub(crate) fn is_vertical(&self) -> bool {
        self.vertical.is_some()
    }

    /// 垂直位移、原點 y，以及原點 x。沒有指定原點 x 時，由呼叫端取字寬的一半。
    pub(crate) fn vertical_position(&self, code: Code) -> Option<([Number; 2], Option<Number>)> {
        let code = code.cid.unwrap_or(code.value);
        self.vertical.as_ref().map(|metrics| {
            let [origin_y, advance_y] = metrics.default;
            match lookup_width(&metrics.widths, code) {
                Some([advance_y, origin_x, origin_y]) => ([advance_y, origin_y], Some(origin_x)),
                None => ([advance_y, origin_y], None),
            }
        })
    }
}

/// 舊版中文 Windows 以 Big5 位元組寫入的字型名稱。
pub(crate) fn big5_name(name: &[u8]) -> Option<&'static str> {
    match name {
        b"\xbc\xd0\xb7\xa2\xc5\xe9" => Some("標楷體"),
        b"\xb7s\xb2\xd3\xa9\xfa\xc5\xe9" => Some("新細明體"),
        b"\xb2\xd3\xa9\xfa\xc5\xe9" => Some("細明體"),
        _ => None,
    }
}

const PROGRAMS: [&[u8]; 3] = [b"FontFile", b"FontFile2", b"FontFile3"];

/// 描述子列有字型程式，不論格式是否支援。
fn has_program(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<bool> {
    field(dict, b"FontDescriptor").map_or(Ok(false), |descriptor| {
        with_value(resolver, descriptor, |_, value| {
            let descriptor = value.dict()?;
            Ok(PROGRAMS.iter().any(|key| field(descriptor, key).is_some()))
        })
    })
}

/// 未嵌入字型以明示的編碼與字寬表示的空白。
fn blank_glyph(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    widths: &[Width],
) -> Result<Option<SyntheticBlankGlyph>> {
    if !unembedded_text_font(resolver, dict)? {
        return Ok(None);
    }
    let width = lookup_width(widths, SPACE)
        .map(Number::value)
        .filter(|width| width.is_finite() && *width >= 0.);
    let encoding = standard_encoding(resolver, dict)?;
    Ok(encoding
        .zip(width)
        .map(|(encoding, width)| SyntheticBlankGlyph {
            encoding,
            code: SPACE,
            width,
        }))
}

/// 字碼 0x20 沒有 `ToUnicode` 對照，或對照仍是空白。
fn blank_mapping(unicode: &cmap::Cmap) -> bool {
    unicode
        .values
        .iter()
        .filter(|((_, code), _)| *code == SPACE)
        .all(|(_, text)| matches!(text.as_str(), " " | "\u{a0}"))
}

/// 基礎編碼必須明示。缺少時由字型程式決定，無法確認字碼的意義。
fn standard_encoding(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Option<BlankEncoding>> {
    let Some(encoding) = field(dict, b"Encoding") else {
        return Ok(None);
    };
    with_value(resolver, encoding, |resolver, value| {
        let base = match value {
            Value::Name(name) => Some(name.clone()),
            Value::Dict(dict) => name(resolver, dict, b"BaseEncoding")?,
            _ => return Err(Error::Malformed),
        };
        Ok(match base.as_deref() {
            Some(b"WinAnsiEncoding") => Some(BlankEncoding::WinAnsi),
            Some(b"MacRomanEncoding") => Some(BlankEncoding::MacRoman),
            _ => None,
        })
    })
}

/// 描述子確認沒有任何字型程式，且宣告為使用標準拉丁字集的非符號字型。
/// 有字型程式但格式未支援時，不算未嵌入。
fn unembedded_text_font(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<bool> {
    const SYMBOLIC: i64 = 1 << 2;
    const NONSYMBOLIC: i64 = 1 << 5;
    let Some(descriptor) = field(dict, b"FontDescriptor") else {
        return Ok(false);
    };
    with_value(resolver, descriptor, |resolver, value| {
        let descriptor = value.dict()?;
        if PROGRAMS.iter().any(|key| field(descriptor, key).is_some()) {
            return Ok(false);
        }
        let Some(flags) =
            lookup(resolver, descriptor, b"Flags", |value| Ok(value.int().ok()))?.flatten()
        else {
            return Ok(false);
        };
        Ok(flags & NONSYMBOLIC != 0 && flags & SYMBOLIC == 0)
    })
}

struct Metrics {
    widths: Vec<Width>,
    default_width: Number,
    vertical: Option<VerticalMetrics>,
    ascent: f64,
    descent: f64,
    style: FontStyle,
}

impl Metrics {
    /// 標準 14 字型沒有描述子時使用規格的上下緣。
    fn fill_extent(&mut self, standard: Option<Standard>) {
        if self.ascent <= self.descent {
            if let Some(standard) = standard {
                (self.ascent, self.descent) = standard.extent();
            }
        }
    }
}

/// 描述子宣告的粗體與斜體。型別不符的欄位視為沒有宣告。
fn declared_style(resolver: &mut Resolver<'_>, descriptor: &Dict) -> Result<FontStyle> {
    const ITALIC: i64 = 1 << 6;
    const FORCE_BOLD: i64 = 1 << 18;
    let flags = lookup(resolver, descriptor, b"Flags", |value| Ok(value.int().ok()))?.flatten();
    let weight = lookup(resolver, descriptor, b"FontWeight", |value| {
        Ok(value.number().ok())
    })?
    .flatten();
    let flags = flags.unwrap_or(0);
    Ok(FontStyle {
        bold: flags & FORCE_BOLD != 0
            || weight.is_some_and(|weight| (600.0..=1000.).contains(&weight)),
        italic: flags & ITALIC != 0,
    })
}

fn metrics(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    writing_mode: Option<bool>,
) -> Result<Metrics> {
    let composite = writing_mode.is_some();
    let mut result = Metrics {
        widths: Vec::new(),
        default_width: Number::whole(if composite { 1000.0 } else { 0.0 }),
        vertical: None,
        ascent: 0.0,
        descent: 0.0,
        style: FontStyle::default(),
    };
    if let Some(descriptor) = field(dict, b"FontDescriptor") {
        with_value(resolver, descriptor, |resolver, v| {
            let dict = v.dict()?;
            result.ascent = lookup(resolver, dict, b"Ascent", Value::number)?.unwrap_or(0.);
            result.descent = lookup(resolver, dict, b"Descent", Value::number)?.unwrap_or(0.);
            result.style = declared_style(resolver, dict)?;
            if !composite {
                result.default_width = lookup(resolver, dict, b"MissingWidth", Value::compact)?
                    .unwrap_or(Number::whole(0.));
            }
            Ok(())
        })?;
    }
    if composite {
        if let Some(width) = lookup(resolver, dict, b"DW", Value::compact)? {
            result.default_width = width;
        }
        lookup(resolver, dict, b"W", |value| {
            cid_widths::<_, 1>(value.array()?, &mut result.widths, |[width]| width)
        })?;
        if writing_mode == Some(true) {
            let default = lookup(resolver, dict, b"DW2", |value| {
                let [origin, advance] = value.array()? else {
                    return Err(Error::Malformed);
                };
                Ok([origin.compact()?, advance.compact()?])
            })?
            .unwrap_or([Number::whole(880.), Number::whole(-1000.)]);
            let mut widths = Vec::new();
            lookup(resolver, dict, b"W2", |value| {
                cid_widths::<_, 3>(value.array()?, &mut widths, |triplet| triplet)
            })?;
            result.vertical = Some(VerticalMetrics { widths, default });
        }
    } else if field(dict, b"Widths").is_some() {
        // `LastChar` 與陣列長度不符時以陣列為準，超出一個位元組的部分用不到。
        let first = lookup(resolver, dict, b"FirstChar", unsigned)?.unwrap_or(0);
        lookup(resolver, dict, b"Widths", |value| {
            let values = value.array()?;
            let used = usize::try_from(256_u32.saturating_sub(first)).map_err(|_| Error::Limit)?;
            let widths = width_values(&values[..values.len().min(used)])?;
            push(&mut result.widths, Width::Run(first, widths))
        })?;
    }
    Ok(result)
}

fn unsigned(value: &Value) -> Result<u32> {
    u32::try_from(value.int()?).map_err(|_| Error::Malformed)
}

fn width_values(values: &[Value]) -> Result<Vec<Number>> {
    let mut widths = Vec::new();
    widths
        .try_reserve_exact(values.len())
        .map_err(|_| Error::Limit)?;
    for value in values {
        widths.push(value.compact()?);
    }
    Ok(widths)
}

fn cid_widths<T, const N: usize>(
    values: &[Value],
    target: &mut Vec<Width<T>>,
    convert: impl Fn([Number; N]) -> T,
) -> Result<()> {
    let read = |mut values: std::slice::Iter<'_, Value>| {
        let mut numbers = [Number::whole(0.); N];
        for number in &mut numbers {
            *number = values.next().ok_or(Error::Malformed)?.compact()?;
        }
        Ok(convert(numbers))
    };
    let mut values = values.iter();
    let mut next = 0;
    while let Some(first) = values.next() {
        let first = unsigned(first)?;
        let item = values.next().ok_or(Error::Malformed)?;
        let (last, width) = if let Value::Array(widths) = item {
            let chunks = widths.chunks_exact(N);
            if !chunks.remainder().is_empty() {
                return Err(Error::Malformed);
            }
            let count = u32::try_from(chunks.len()).map_err(|_| Error::Limit)?;
            let mut metrics = Vec::new();
            metrics
                .try_reserve_exact(chunks.len())
                .map_err(|_| Error::Limit)?;
            for chunk in chunks {
                metrics.push(read(chunk.iter())?);
            }
            (
                first
                    .checked_add(count.checked_sub(1).ok_or(Error::Malformed)?)
                    .ok_or(Error::Malformed)?,
                Width::Run(first, metrics),
            )
        } else {
            let last = unsigned(item)?;
            let range = values.as_slice().get(..N).ok_or(Error::Malformed)?;
            let width = read(range.iter())?;
            values = values.as_slice()[N..].iter();
            (last, Width::Range(first, last, width))
        };
        if first < next || last < first || last > 65535 {
            return Err(Error::Malformed);
        }
        next = last + 1;
        push(target, width)?;
    }
    Ok(())
}

/// 由字碼到字形名稱的改寫。
type Differences = HashMap<u32, Vec<u8>>;

fn encoding(
    resolver: &mut Resolver<'_>,
    value: Option<&Value>,
) -> Result<(Option<names::Base>, Differences)> {
    let Some(value) = value else {
        return Ok((None, HashMap::new()));
    };
    with_value(resolver, value, |resolver, value| {
        if let Value::Name(name) = value {
            return Ok((names::Base::from_name(name), HashMap::new()));
        }
        let dict = value.dict()?;
        let base = name(resolver, dict, b"BaseEncoding")?
            .as_deref()
            .and_then(names::Base::from_name);
        let mut differences = HashMap::new();
        lookup(resolver, dict, b"Differences", |values| {
            let mut code = None;
            for value in values.array()? {
                if let Value::Int(_) = value {
                    code = Some(unsigned(value)?);
                } else {
                    let at = code.filter(|&n| n <= 255).ok_or(Error::Malformed)?;
                    differences.try_reserve(1).map_err(|_| Error::Limit)?;
                    let name = value.name()?;
                    // 規格限制名稱為 127 個位元組，更長的不是字形名稱。
                    if name.len() <= 127 {
                        differences.insert(at, name.to_vec());
                    }
                    code = Some(at + 1);
                }
            }
            Ok(())
        })?;
        Ok((base, differences))
    })
}

fn glyph_name(name: &[u8]) -> Option<char> {
    let name = name.split(|&byte| byte == b'.').next()?;
    let value = match name {
        [byte] if byte.is_ascii_alphabetic() => return Some(char::from(*byte)),
        b"space" => return Some(' '),
        b"hyphen" => return Some('-'),
        b"period" => return Some('.'),
        b"comma" => return Some(','),
        b"colon" => return Some(':'),
        b"zero" | b"one" | b"two" | b"three" | b"four" | b"five" | b"six" | b"seven" | b"eight"
        | b"nine" => {
            let names = [
                b"zero".as_slice(),
                b"one",
                b"two",
                b"three",
                b"four",
                b"five",
                b"six",
                b"seven",
                b"eight",
                b"nine",
            ];
            return char::from_digit(
                u32::try_from(names.iter().position(|&key| key == name)?).ok()?,
                10,
            );
        }
        _ => name
            .strip_prefix(b"uni")
            .filter(|part| part.len() == 4)
            .or_else(|| {
                name.strip_prefix(b"u")
                    .filter(|part| (4..=6).contains(&part.len()))
            })?,
    };
    char::from_u32(u32::from_str_radix(std::str::from_utf8(value).ok()?, 16).ok()?)
}

fn win_ansi(code: u32) -> Option<char> {
    const EXTRA: [char; 32] = [
        '€', '•', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '•', 'Ž', '•', '•', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '•', 'ž', 'Ÿ',
    ];
    match code {
        32..=126 | 160..=255 => char::from_u32(code),
        127 => Some('•'),
        128..=159 => EXTRA.get(usize::try_from(code - 128).ok()?).copied(),
        _ => None,
    }
}
