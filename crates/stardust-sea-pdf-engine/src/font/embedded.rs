//! 讀取嵌入式輪廓，保留 PDF 字寬與 Unicode 的獨立來源。

use std::cell::{Cell, OnceCell};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{
    DrawSettings, Hinting, OutlineGlyph, OutlineGlyphCollection, OutlineGlyphFormat, OutlinePen,
};
use skrifa::raw::TableProvider;
use skrifa::raw::ps::cff::{CffFontRef, index::Index};
use skrifa::raw::ps::cs::{
    self, CharstringContext, CharstringKind, CommandSink, NopFilterSink, TransformSink,
};
use skrifa::raw::ps::error::Error as PsError;
use skrifa::raw::ps::string::Sid;
use skrifa::raw::ps::transform::{FontMatrix, Transform};
use skrifa::raw::tables::cmap::PlatformId;
use skrifa::raw::tables::head::MacStyle;
use skrifa::raw::types::Fixed;
use skrifa::string::StringId;
use skrifa::{FontRef, GlyphId, MetadataProvider, Tag};

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{FontStyle, GlyphOutline, PathSegment};
use crate::syntax::object::{Dict, Value, cancelled, field};
use crate::syntax::resolver::Resolver;
use crate::{Error, Result};

use super::hint::Interpreter;
use super::installed::Loaded;
use super::type1::Type1;
use super::{bolden, name, slant, with_value};

#[derive(Debug)]
pub(super) struct Embedded {
    program: Program,
    cid_map: Option<ManagedVec<u8>>,
    builtin_truetype_encoding: bool,
    /// 首次繪製字形時建立，同一文件內沿用。
    interpreter: OnceCell<Interpreter>,
    relies_on_programs: OnceCell<bool>,
}

#[derive(Debug)]
enum Program {
    Sfnt(ManagedVec<u8>),
    Cff(ManagedVec<u8>),
    Type1(Box<Type1>),
    Installed(Loaded),
}

/// 已安裝字型尋找字形的依據。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lookup {
    /// 編碼給出的字元。
    Character,
    /// 字型內建的字碼對照，沒有對照時再用字元。
    Builtin,
}

/// 一個來源字碼及 PDF 編碼提供的查找依據。
#[derive(Debug, Clone, Copy)]
pub(super) struct GlyphKey<'a> {
    pub(super) code: u32,
    pub(super) cid: Option<u32>,
    pub(super) character: Option<char>,
    /// `Differences` 明示的字形名稱。
    pub(super) name: Option<&'a [u8]>,
    /// `BaseEncoding` 給出的字形名稱。
    pub(super) base: Option<&'a [u8]>,
}

impl Embedded {
    pub(super) fn load(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Option<Self>> {
        let Some(descriptor) = field(dict, b"FontDescriptor") else {
            return Ok(None);
        };
        let program = with_value(resolver, descriptor, |resolver, value| {
            let descriptor = value.dict()?;
            if let Some(file) = field(descriptor, b"FontFile2") {
                return Ok(Some(Program::Sfnt(read_program(resolver, file)?)));
            }
            if let Some(file) = field(descriptor, b"FontFile") {
                let data = read_program(resolver, file)?;
                let font = Type1::parse(&data, &resolver.pool(), resolver.cancel_flag())?;
                return Ok(Some(Program::Type1(Box::new(font))));
            }
            let Some(Value::Ref(id)) = field(descriptor, b"FontFile3") else {
                return Ok(None);
            };
            let object = resolver.dereference(*id)?;
            let raw_cff = match name(resolver, object.value.dict()?, b"Subtype")?.as_deref() {
                Some(b"Type1C" | b"CIDFontType0C") => true,
                Some(b"OpenType") => false,
                _ => return Ok(None),
            };
            let data = read_program(resolver, &Value::Ref(*id))?;
            Ok(Some(if raw_cff {
                Program::Cff(data)
            } else {
                Program::Sfnt(data)
            }))
        })?;
        let Some(program) = program else {
            return Ok(None);
        };
        let cid_map = match field(dict, b"CIDToGIDMap") {
            Some(value @ Value::Ref(_)) => {
                let data = read_program(resolver, value)?;
                if data.len() % 2 != 0 || data.len() > 131_072 {
                    return Err(Error::Malformed);
                }
                Some(data)
            }
            None | Some(Value::Name(_)) => None,
            Some(_) => return Err(Error::Malformed),
        };
        Ok(Some(Self {
            program,
            cid_map,
            builtin_truetype_encoding: field(dict, b"Encoding").is_none()
                && name(resolver, dict, b"Subtype")?.as_deref() == Some(b"TrueType"),
            interpreter: OnceCell::new(),
            relies_on_programs: OnceCell::new(),
        }))
    }

    /// 字型內建編碼給出的字形名稱，只供辨識文字。
    pub(super) fn built_in_name(&self, code: u32) -> Option<Vec<u8>> {
        match &self.program {
            Program::Type1(font) => font.built_in(code).map(<[u8]>::to_vec),
            Program::Cff(data) => {
                let font = CffFontRef::new_cff(data, 0, None).ok()?;
                if font.is_cid() {
                    return None;
                }
                let gid = font.encoding()?.map(u8::try_from(code).ok()?)?;
                font.string(font.charset()?.string_id(gid).ok()?)
                    .map(<[u8]>::to_vec)
            }
            Program::Sfnt(_) | Program::Installed(_) => None,
        }
    }

    /// `name` 表記錄的字型家族名稱。
    pub(super) fn family(&self) -> Option<String> {
        let Program::Sfnt(data) = &self.program else {
            return None;
        };
        let font = FontRef::new(data).ok()?;
        let names = font.localized_strings(StringId::FAMILY_NAME);
        let family: String = names.english_or_first()?.chars().take(64).collect();
        (!family.trim().is_empty() && !family.chars().any(char::is_control)).then_some(family)
    }

    /// 字型檔記錄的粗體與斜體。有 `OS/2` 字重時以字重為準，沒有才採用 `head` 的標記。
    pub(super) fn style(&self) -> FontStyle {
        let Program::Sfnt(data) = &self.program else {
            return FontStyle::default();
        };
        let Ok(font) = FontRef::new(data) else {
            return FontStyle::default();
        };
        face_style(&font)
    }

    pub(super) fn installed(font: Loaded, lookup: Lookup) -> Self {
        Self {
            program: Program::Installed(font),
            cid_map: None,
            builtin_truetype_encoding: lookup == Lookup::Builtin,
            interpreter: OnceCell::new(),
            relies_on_programs: OnceCell::new(),
        }
    }

    pub(super) fn outline(
        &self,
        key: GlyphKey<'_>,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<Option<Rc<GlyphOutline>>> {
        cancelled(cancel)?;
        let mut pen = Pen::new(pool, cancel);
        let info = match &self.program {
            Program::Cff(data) => cff_outline(data, None, self.glyph_index(key)?, key, &mut pen)?,
            Program::Sfnt(data) => self.sfnt_outline(data, key, &mut pen, pool, cancel)?,
            Program::Type1(font) => type1_outline(font, key, &mut pen)?,
            Program::Installed(font) => {
                self.installed_outline(font, key, &mut pen, pool, cancel)?
            }
        };
        pen.check()?;
        #[cfg(test)]
        if let (Some(dir), Some((gid, ..)), Program::Cff(data) | Program::Sfnt(data)) =
            (std::env::var_os("P3_OUTLINE_DIR"), &info, &self.program)
        {
            self.export(data, std::path::Path::new(&dir), gid.to_u32(), &pen);
        }
        if let (Program::Installed(font), Some((_, units, _))) = (&self.program, &info) {
            if font.synthetic_bold {
                pen.path = bolden::embolden(&pen.path, *units, pool, cancel)?;
                // 加粗後的座標不再來自字型程式。
                (pen.extra, pen.lattice) = (f64::INFINITY, false);
            }
            if font.synthetic_italic {
                slant::slant(&mut pen.path, cancel)?;
                (pen.extra, pen.lattice) = (f64::INFINITY, false);
            }
        }
        Ok(info.map(|(gid, units, advance)| {
            Rc::new(GlyphOutline {
                gid: gid.to_u32(),
                units_per_em: units,
                advance,
                error: pen.extra,
                lattice: pen.lattice,
                segments: pen.path,
            })
        }))
    }

    /// 不使用字型程式的字元集時，CID 對應的字形索引。簡單字型為 `None`。
    fn glyph_index(&self, key: GlyphKey<'_>) -> Result<Option<GlyphId>> {
        let Some(cid) = key.cid else {
            return Ok(None);
        };
        let raw = u16::try_from(cid).map_err(|_| Error::Malformed)?;
        let index = usize::from(raw) * 2;
        let mapped = self.cid_map.as_ref().map_or(raw, |map| {
            map.get(index..index + 2)
                .map_or(0, |bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
        });
        Ok(Some(GlyphId::new(u32::from(mapped))))
    }

    fn sfnt_outline(
        &self,
        data: &[u8],
        key: GlyphKey<'_>,
        pen: &mut Pen<'_>,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<Option<OutlineInfo>> {
        let font = FontRef::new(data).map_err(|_| Error::Malformed)?;
        let upem = units_per_em(&font)?;
        if let Some(data) = font.data_for_tag(Tag::new(b"CFF ")) {
            let index = self.glyph_index(key)?;
            let mut info = cff_outline(data.as_bytes(), Some(i32::from(upem)), index, key, pen)?;
            if let Some((gid, _, advance)) = &mut info {
                *advance = font
                    .glyph_metrics(Size::unscaled(), LocationRef::default())
                    .advance_width(*gid)
                    .map(f64::from)
                    .or(*advance);
            }
            return Ok(info);
        }
        let gid = if let Some(index) = self.glyph_index(key)? {
            Some(index)
        } else if self.builtin_truetype_encoding {
            builtin_glyph_id(&font, key.code, cancel)?
        } else {
            key.character.and_then(|ch| font.charmap().map(ch))
        };
        let Some(gid) = gid else { return Ok(None) };
        self.glyf_outline(&font, gid, upem, pen, pool, cancel)
            .map(Some)
    }

    /// 已安裝的字型一律由字元查字形。符號字型的對照以字碼為準。
    fn installed_outline(
        &self,
        loaded: &Loaded,
        key: GlyphKey<'_>,
        pen: &mut Pen<'_>,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<Option<OutlineInfo>> {
        let font = FontRef::from_index(&loaded.data, loaded.index).map_err(|_| Error::Malformed)?;
        let upem = units_per_em(&font)?;
        let charmap = font.charmap();
        let found = if charmap.is_symbol() && key.cid.is_none() {
            charmap.map(0xf000 + key.code)
        } else {
            let builtin = if self.builtin_truetype_encoding {
                builtin_glyph_id(&font, key.code, cancel)?
            } else {
                None
            };
            builtin.or_else(|| charmap.map(key.character?))
        };
        let Some(gid) = found.filter(|gid| *gid != GlyphId::NOTDEF) else {
            return Ok(None);
        };
        if let Some(data) = font.data_for_tag(Tag::new(b"CFF ")) {
            let bytes = data.as_bytes();
            let cff = CffFontRef::new_cff(bytes, 0, Some(i32::from(upem)))
                .map_err(|_| Error::Malformed)?;
            return cff_glyph(&cff, bytes, gid, pen).map(Some);
        }
        self.glyf_outline(&font, gid, upem, pen, pool, cancel)
            .map(Some)
    }

    fn glyf_outline(
        &self,
        font: &FontRef<'_>,
        gid: GlyphId,
        upem: u16,
        pen: &mut Pen<'_>,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<OutlineInfo> {
        let outlines = font.outline_glyphs();
        let outline = outlines.get(gid).ok_or(Error::Malformed)?;
        let relies = self
            .relies_on_programs
            .get_or_init(|| outlines.require_interpreter());
        if *relies {
            self.interpreter(font, &outlines, upem, pool, cancel)?
                .draw(font, &outline, pen, pool, cancel)?;
        } else {
            unhinted(&outline, pen, pool)?;
        }
        pen.check()?;
        pen.settle(outline.format());
        let (size, location) = (Size::unscaled(), LocationRef::default());
        let advance = font.glyph_metrics(size, location).advance_width(gid);
        Ok((gid, f64::from(upem), advance.map(f64::from)))
    }

    /// 匯出字型程式與輪廓，供獨立核對字形。
    #[cfg(test)]
    fn export(&self, data: &[u8], dir: &std::path::Path, gid: u32, pen: &Pen<'_>) {
        use std::hash::{DefaultHasher, Hash, Hasher};
        use std::io::Write;
        let hash = |bytes: &[u8]| {
            let mut state = DefaultHasher::new();
            bytes.hash(&mut state);
            state.finish()
        };
        let name = format!("{:016x}", hash(data));
        let program = dir.join(format!("{name}.ttf"));
        if !program.exists() {
            std::fs::write(program, data).expect("匯出字型");
        }
        let mut list = std::fs::File::options()
            .create(true)
            .append(true)
            .open(dir.join(format!("{name}.txt")))
            .expect("匯出輪廓");
        let path = format!("{:?}", &*pen.path);
        let relies = self.relies_on_programs.get().copied().unwrap_or(false);
        let id = hash(path.as_bytes());
        writeln!(list, "{gid} {relies} {} {id:016x} {path}", pen.extra).expect("匯出輪廓");
    }

    /// 需要字型指令時共用同一個實例。建立失敗不留下部分結果。
    fn interpreter<'a>(
        &self,
        font: &FontRef<'a>,
        outlines: &OutlineGlyphCollection<'a>,
        units: u16,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<&Interpreter> {
        if let Some(found) = self.interpreter.get() {
            return Ok(found);
        }
        let built = Interpreter::new(font, outlines, units, pool, cancel)?;
        Ok(self.interpreter.get_or_init(|| built))
    }
}

/// 字型程式標示的樣式。
pub(super) fn face_style(font: &FontRef<'_>) -> FontStyle {
    let style = font
        .head()
        .map_or(MacStyle::default(), |head| head.mac_style());
    let weight = font.os2().map_or(0, |table| table.us_weight_class());
    FontStyle {
        bold: match weight {
            0 => style.contains(MacStyle::BOLD),
            // 早期字型以 1 至 9 表示 100 至 900。
            1..=9 => weight >= 6,
            _ => weight >= 600,
        },
        italic: style.contains(MacStyle::ITALIC),
    }
}

fn units_per_em(font: &FontRef<'_>) -> Result<u16> {
    match font.head().map_err(|_| Error::Malformed)?.units_per_em() {
        0 => Err(Error::Malformed),
        units => Ok(units),
    }
}

/// 不依賴字型指令的輪廓，座標為原始字型單位。
fn unhinted(outline: &OutlineGlyph<'_>, pen: &mut Pen<'_>, pool: &Rc<BufferPool>) -> Result<()> {
    let bytes = outline.draw_memory_size(Hinting::None);
    if bytes > 1 << 20 {
        return Err(Error::Limit);
    }
    let mut scratch = ManagedVec::new(pool);
    scratch.reserve_total(bytes)?;
    scratch.resize(bytes, 0)?;
    let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::default());
    let drawn = outline.draw(settings.with_memory(Some(&mut scratch)), pen);
    // 接收端的取消與額度錯誤優先於上游錯誤。
    pen.check()?;
    drawn.map(drop).map_err(|_| Error::Malformed)
}

// ISO 32000-1 §9.6.6.4：沒有 Encoding 的簡單 TrueType 字型
// 以 PDF 原始字碼查內建 cmap，ToUnicode 只用於文字擷取。
fn builtin_glyph_id(font: &FontRef<'_>, code: u32, cancel: &AtomicBool) -> Result<Option<GlyphId>> {
    if code > u32::from(u8::MAX) {
        return Err(Error::Malformed);
    }
    let Ok(cmap) = font.cmap() else {
        return Ok(None);
    };
    let mut mac_roman = None;
    for record in cmap.encoding_records() {
        cancelled(cancel)?;
        if record.encoding_id() != 0 {
            continue;
        }
        match record.platform_id() {
            PlatformId::Windows => {
                let subtable = record
                    .subtable(cmap.offset_data())
                    .map_err(|_| Error::Malformed)?;
                let mut hits = [0, 0xf000, 0xf100, 0xf200]
                    .into_iter()
                    .filter_map(|prefix| subtable.map_codepoint(prefix + code))
                    .filter(|gid| *gid != GlyphId::NOTDEF);
                let first = hits.next();
                if hits.any(|other| Some(other) != first) {
                    return Err(Error::Malformed);
                }
                return Ok(first);
            }
            PlatformId::Macintosh if mac_roman.is_none() => mac_roman = Some(record),
            _ => {}
        }
    }
    mac_roman
        .map(|record| {
            let subtable = record
                .subtable(cmap.offset_data())
                .map_err(|_| Error::Malformed)?;
            Ok(subtable
                .map_codepoint(code)
                .filter(|gid| *gid != GlyphId::NOTDEF))
        })
        .transpose()
        .map(Option::flatten)
}

fn read_program(resolver: &mut Resolver<'_>, value: &Value) -> Result<ManagedVec<u8>> {
    let Value::Ref(id) = value else {
        return Err(Error::Malformed);
    };
    let object = resolver.dereference(*id)?;
    let data = resolver.decode(&object)?;
    resolver.check_cancel()?;
    if data.len() > 16 << 20 {
        return Err(Error::Limit);
    }
    match data {
        crate::filters::Decoded::Owned(data) => Ok(data),
        crate::filters::Decoded::Borrowed(bytes) => {
            let mut data = ManagedVec::new(&resolver.pool());
            data.extend_from_slice(bytes)?;
            Ok(data)
        }
    }
}

type OutlineInfo = (GlyphId, f64, Option<f64>);

fn type1_outline(
    font: &Type1,
    key: GlyphKey<'_>,
    pen: &mut Pen<'_>,
) -> Result<Option<OutlineInfo>> {
    if key.cid.is_some() {
        return Err(Error::Malformed);
    }
    let Some(glyph) = font.glyph(key.name.or(key.base), key.code) else {
        return Ok(None);
    };
    let matrix = font.matrix();
    if matrix.is_some() {
        // 座標改以 binary64 乘上矩陣，來源不再是 16.16 的格點。
        pen.extra = 1. / 65_536.;
    }
    let cancel = pen.cancel;
    let drawn = font.draw(glyph, &mut Exact(pen, matrix), cancel);
    // 接收端的取消與額度錯誤優先於字形指令錯誤。
    pen.check()?;
    let width = drawn?.map(|width| width * matrix.map_or(1., |matrix| matrix[0]));
    let gid = u32::try_from(glyph).map_err(|_| Error::Limit)?;
    Ok(Some((GlyphId::new(gid), 1000., width)))
}

fn named_glyph(font: &CffFontRef<'_>, name: &[u8], cancel: &AtomicBool) -> Result<Option<GlyphId>> {
    let charset = font.charset().ok_or(Error::Malformed)?;
    // 循序走訪字元集，避免反覆搜尋各區段。
    for (index, (gid, sid)) in charset.iter().enumerate() {
        if index % 256 == 0 {
            cancelled(cancel)?;
        }
        if font.string(sid) == Some(name) {
            return Ok(Some(gid));
        }
    }
    Ok(None)
}

/// `index` 是 CID 直接對應的字形索引，用於宣告為 CID 字型、內容卻不是的字型程式。
fn cff_outline(
    bytes: &[u8],
    upem: Option<i32>,
    index: Option<GlyphId>,
    key: GlyphKey<'_>,
    pen: &mut Pen<'_>,
) -> Result<Option<OutlineInfo>> {
    let font = CffFontRef::new_cff(bytes, 0, upem).map_err(|_| Error::Malformed)?;
    let gid = if let Some(index) = index.filter(|_| !font.is_cid()) {
        index
    } else if let Some(cid) = key.cid {
        font.charset()
            .ok_or(Error::Malformed)?
            .glyph_id(Sid::new(u16::try_from(cid).map_err(|_| Error::Malformed)?))
            .map_err(|_| Error::Malformed)?
    } else if let Some(name) = key.name {
        let Some(gid) = named_glyph(&font, name, pen.cancel)? else {
            return Ok(None);
        };
        gid
    } else {
        // CID 字型的字元集是 CID，不是名稱。
        let named = match key.base {
            Some(name) if !font.is_cid() => named_glyph(&font, name, pen.cancel)?,
            _ => None,
        };
        let coded = || {
            let code = u8::try_from(key.code).ok()?;
            font.encoding()?.map(code)
        };
        let Some(gid) = named.or_else(coded) else {
            return Ok(None);
        };
        gid
    };
    cff_glyph(&font, bytes, gid, pen).map(Some)
}

fn cff_glyph(
    font: &CffFontRef<'_>,
    bytes: &[u8],
    gid: GlyphId,
    pen: &mut Pen<'_>,
) -> Result<OutlineInfo> {
    if font.upem() <= 0 {
        return Err(Error::Malformed);
    }
    let index = font.subfont_index(gid).ok_or(Error::Malformed)?;
    let subfont = font.subfont(index, &[]).map_err(|_| Error::Malformed)?;
    let local = if subfont.subrs_offset() == 0 {
        Index::Empty
    } else {
        let tail = bytes
            .get(usize::try_from(subfont.subrs_offset()).map_err(|_| Error::Limit)?..)
            .ok_or(Error::Malformed)?;
        Index::new(tail, false).map_err(|_| Error::Malformed)?
    };
    let charstrings = font.charstrings();
    let program = charstrings
        .get(usize::try_from(gid.to_u32()).map_err(|_| Error::Limit)?)
        .map_err(|_| Error::Malformed)?;
    let context = CffContext {
        inner: (bytes, charstrings, font.global_subrs(), &local),
        remaining: Cell::new(1 << 18),
        error: Cell::new(None),
        cancel: pen.cancel,
    };
    if context.charge(program.len()).is_err() {
        return Err(context.error.get().unwrap_or(Error::Limit));
    }
    let transform = font.transform(&subfont, None);
    let result = if transform.matrix == FontMatrix::IDENTITY && transform.scale.is_none() {
        // 上游的轉換會把小數座標截成整數單位，因此直接取用解譯器的 16.16 座標。
        let mut exact = Exact(pen, None);
        cs::evaluate(&context, None, program, &mut NopFilterSink::new(&mut exact))
    } else {
        pen.extra = matrix_error(&transform);
        let mut filter = NopFilterSink::new(pen);
        cs::evaluate(
            &context,
            None,
            program,
            &mut TransformSink::new(&mut filter, transform),
        )
    };
    if let Some(error) = context.error.get() {
        return Err(error);
    }
    let width = result
        .map_err(|_| Error::Malformed)?
        .map(|width| width + subfont.nominal_width())
        .or(subfont.default_width());
    // Fontations 的水平度量轉換也包含平移。PDF 的位移只採用線性部分。
    let mut metric_transform = transform;
    metric_transform.matrix.dx = Fixed::default();
    Ok((
        gid,
        f64::from(font.upem()),
        width.map(|width| f64::from(metric_transform.transform_h_metric(width).to_f32())),
    ))
}

/// 上游對非單位字型矩陣的定點運算誤差，單位為字型單位。
///
/// 座標先截成整數單位，誤差小於 1，再乘矩陣並各捨入半單位兩次。矩陣元素
/// 與縮放係數的捨入另以 1 單位計，適用於絕對值不超過 2¹⁴ 的座標。
fn matrix_error(transform: &Transform) -> f64 {
    let size = |value: Fixed| (f64::from(value.to_bits()) / 65_536.).abs();
    let [a, b, c, d, ..] = transform.matrix.elements();
    let linear = (size(a) + size(c)).max(size(b) + size(d));
    let scale = transform.scale.map_or(1., |scale| size(scale) / 64.);
    (linear + 2.) * scale.max(1.)
}

/// 保留字形解譯器的 16.16 座標，不經過 f32。需要時再乘上字型矩陣。
struct Exact<'a, 'b>(&'a mut Pen<'b>, Option<[f64; 6]>);

impl Exact<'_, '_> {
    fn map(&self, point: [Fixed; 2]) -> [f64; 2] {
        let [x, y] = exact(point);
        self.1.map_or([x, y], |[a, b, c, d, e, f]| {
            [a * x + c * y + e, b * x + d * y + f]
        })
    }
}

impl CommandSink for Exact<'_, '_> {
    fn move_to(&mut self, x: Fixed, y: Fixed) {
        let point = self.map([x, y]);
        self.0.start_at(point);
    }
    fn line_to(&mut self, x: Fixed, y: Fixed) {
        let point = self.map([x, y]);
        self.0.line(point);
    }
    fn curve_to(&mut self, ax: Fixed, ay: Fixed, bx: Fixed, by: Fixed, x: Fixed, y: Fixed) {
        let points = [[ax, ay], [bx, by], [x, y]].map(|point| self.map(point));
        self.0.cubic(points);
    }
    fn close(&mut self) {
        self.0.finish();
    }
}

fn exact(point: [Fixed; 2]) -> [f64; 2] {
    point.map(|value| f64::from(value.to_bits()) / 65_536.)
}

struct CffContext<'a> {
    inner: (&'a [u8], &'a Index<'a>, &'a Index<'a>, &'a Index<'a>),
    remaining: Cell<usize>,
    error: Cell<Option<Error>>,
    cancel: &'a AtomicBool,
}

impl CffContext<'_> {
    fn charge(&self, len: usize) -> std::result::Result<(), PsError> {
        let result = cancelled(self.cancel)
            .and_then(|()| self.remaining.get().checked_sub(len).ok_or(Error::Limit));
        match result {
            Ok(left) => {
                self.remaining.set(left);
                Ok(())
            }
            Err(error) => {
                self.error.set(Some(error));
                Err(PsError::InvalidNumber)
            }
        }
    }
}

impl CharstringContext for CffContext<'_> {
    fn kind(&self) -> CharstringKind {
        CharstringKind::Type2
    }
    fn seac_components(&self, base: i32, accent: i32) -> std::result::Result<[&[u8]; 2], PsError> {
        self.charge(self.inner.0.len())?;
        let parts = self.inner.seac_components(base, accent)?;
        self.charge(parts[0].len() + parts[1].len())?;
        Ok(parts)
    }
    fn global_subr(&self, index: i32) -> std::result::Result<&[u8], PsError> {
        let program = subroutine(self.inner.2, index)?;
        self.charge(program.len().max(1))?;
        Ok(program)
    }
    fn subr(&self, index: i32) -> std::result::Result<&[u8], PsError> {
        let program = subroutine(self.inner.3, index)?;
        self.charge(program.len().max(1))?;
        Ok(program)
    }
}

fn subroutine<'a>(index: &Index<'a>, offset: i32) -> std::result::Result<&'a [u8], PsError> {
    let number = offset
        .checked_add(index.subr_bias())
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(PsError::InvalidNumber)?;
    index.get(number)
}

/// 由字形旗標得知的隱含中點，用於還原捨入前的座標。
#[derive(Default)]
struct Implied {
    /// 每個控制點之後的端點是否為隱含中點。
    flags: Option<ManagedVec<bool>>,
    /// 已收到的二次曲線數。
    quads: usize,
    /// 前一條二次曲線的終點是隱含中點，等待下一個控制點。
    pending: bool,
    /// 輪廓與旗標不一致。
    mismatch: bool,
}

impl Implied {
    /// 依下一條二次曲線更新狀態。
    fn advance(&mut self) {
        let flag = self.flags.as_ref().and_then(|flags| flags.get(self.quads));
        self.pending = flag.copied().unwrap_or(false);
        self.quads += 1;
    }

    /// 輪廓在此中斷。仍在等待控制點表示與旗標不一致。
    fn interrupt(&mut self) {
        self.mismatch |= std::mem::take(&mut self.pending);
    }
}

/// 上游的座標沒有負零，因此逐位元比較等同數值比較。
pub(super) fn same(a: [f64; 2], b: [f64; 2]) -> bool {
    a.map(f64::to_bits) == b.map(f64::to_bits)
}

pub(super) struct Pen<'a> {
    path: ManagedVec<PathSegment>,
    current: [f64; 2],
    error: Result<()>,
    cancel: &'a AtomicBool,
    /// 座標與字型輪廓在任一軸的最大差距，單位為字型單位。
    extra: f64,
    /// 真值是否為 1/384 的整數倍。隱含中點為 1/128 的整數倍，
    /// 二次控制點換成三次後再出現三分之一。
    lattice: bool,
    /// 上游交付的點是否都是 1/64 的整數倍。
    aligned: bool,
    /// 是否有隱含中點可能在 1/64 單位捨入，且未還原。
    rounded: bool,
    implied: Implied,
    /// 目前輪廓的起始段。
    opening: usize,
    /// 目前輪廓第一段與前一段的二次控制點。
    first: Option<[f64; 2]>,
    last: Option<[f64; 2]>,
    start: [f64; 2],
    largest: f64,
}

impl<'a> Pen<'a> {
    pub(super) fn new(pool: &Rc<BufferPool>, cancel: &'a AtomicBool) -> Self {
        Self {
            path: ManagedVec::new(pool),
            current: [0.; 2],
            error: Ok(()),
            cancel,
            extra: 0.,
            lattice: false,
            aligned: true,
            rounded: false,
            implied: Implied::default(),
            opening: 0,
            first: None,
            last: None,
            start: [0.; 2],
            largest: 0.,
        }
    }

    /// 依來源格式決定座標誤差。
    ///
    /// TrueType 座標為 26.6 定點數，可由 f32 精確表示，只有隱含中點會捨入，
    /// 至多 1/128 單位。縮放過的部件由 f32 計算，結果不在格點上。
    fn settle(&mut self, format: OutlineGlyphFormat) {
        // 絕對值小於 2¹⁸ 時，1/64 的整數倍不超過 f32 的 24 位元尾數。
        self.lattice = self.aligned && self.largest < 262_144.;
        self.extra = match format {
            OutlineGlyphFormat::Glyf if self.lattice && self.is_restored() => 0.,
            // 還原與捨入各偏離至多 1/128 單位。
            OutlineGlyphFormat::Glyf if self.lattice => 1. / 64.,
            // 部件座標與位移不超過 2¹⁷。每層五次運算，最多八層，
            // 相對誤差各 2⁻²⁴，合計小於 5/16。
            OutlineGlyphFormat::Glyf => 0.3125,
            // 其他格式沒有座標精度的證明。
            _ => f64::INFINITY,
        };
    }

    #[cfg(test)]
    pub(super) fn segments(&self) -> &[PathSegment] {
        &self.path
    }

    pub(super) fn expect_implied(&mut self, implied: ManagedVec<bool>) {
        self.implied.flags = Some(implied);
    }

    /// 所有隱含中點都是捨入前的座標。
    fn is_restored(&self) -> bool {
        match &self.implied.flags {
            Some(flags) => !self.implied.mismatch && self.implied.quads == flags.len(),
            None => !self.rounded,
        }
    }

    /// 兩個控制點的精確中點。與上游交付的座標差距過大時視為不一致。
    fn restore(&mut self, before: [f64; 2], joint: [f64; 2], after: [f64; 2]) -> [f64; 2] {
        let middle = std::array::from_fn(|k| before[k].midpoint(after[k]));
        if (0..2).all(|k| (joint[k] - middle[k]).abs() <= 1. / 128.) {
            middle
        } else {
            self.implied.mismatch = true;
            joint
        }
    }

    /// 改寫最後一條曲線的終點。
    fn move_end(&mut self, control: [f64; 2], end: [f64; 2]) {
        if let Some(PathSegment::Cubic(points)) = self.path.last_mut() {
            points[1] = third(end, control);
            points[2] = end;
        }
        self.current = end;
    }

    /// 相鄰兩個二次控制點之間的端點，是否可能是捨入後的隱含中點。
    fn note_joint(&mut self, before: Option<[f64; 2]>, joint: [f64; 2], after: [f64; 2]) {
        let Some(before) = before else { return };
        let near = |k: usize| (2. * joint[k] - before[k] - after[k]).abs() <= 1. / 64.;
        let exact = |k: usize| (2. * joint[k] - before[k] - after[k]).abs() <= 0.;
        self.rounded |= near(0) && near(1) && !(exact(0) && exact(1));
    }

    fn reach(&mut self, points: &[[f64; 2]]) {
        for &[x, y] in points {
            self.largest = self.largest.max(x.abs()).max(y.abs());
            self.aligned &= [x, y].iter().all(|v| (v * 64.).fract() == 0.);
        }
    }

    fn check(&self) -> Result<()> {
        self.error?;
        cancelled(self.cancel)
    }

    fn start_at(&mut self, point: [f64; 2]) {
        (self.current, self.start) = (point, point);
        (self.first, self.last) = (None, None);
        self.implied.interrupt();
        self.opening = self.path.len();
        self.reach(&[point]);
        self.push(PathSegment::Move(point));
    }

    fn line(&mut self, point: [f64; 2]) {
        self.current = point;
        self.last = None;
        self.implied.interrupt();
        self.reach(&[point]);
        self.push(PathSegment::Line(point));
    }

    fn quadratic(&mut self, control: [f64; 2], point: [f64; 2]) {
        self.note_joint(self.last, self.current, control);
        if self.path.len() == self.opening + 1 {
            self.first = Some(control);
        }
        if let (true, Some(last)) = (self.implied.pending, self.last) {
            let joint = self.restore(last, self.current, control);
            self.move_end(last, joint);
        }
        self.implied.advance();
        self.last = Some(control);
        self.reach(&[control, point]);
        let curve =
            PathSegment::Cubic([third(self.current, control), third(point, control), point]);
        self.current = point;
        self.push(curve);
    }

    fn cubic(&mut self, points: [[f64; 2]; 3]) {
        self.current = points[2];
        self.last = None;
        self.reach(&points);
        self.push(PathSegment::Cubic(points));
    }

    fn finish(&mut self) {
        if let (Some(first), true) = (self.first, same(self.current, self.start)) {
            self.note_joint(self.last, self.start, first);
        }
        if std::mem::take(&mut self.implied.pending) {
            if let (Some(first), Some(last), true) =
                (self.first, self.last, same(self.current, self.start))
            {
                let joint = self.restore(last, self.start, first);
                self.move_end(last, joint);
                match self.path.get_mut(self.opening..) {
                    Some([PathSegment::Move(start), PathSegment::Cubic(points), ..]) => {
                        *start = joint;
                        points[0] = third(joint, first);
                    }
                    _ => self.implied.mismatch = true,
                }
            } else {
                self.implied.mismatch = true;
            }
        }
        self.push(PathSegment::Close);
    }

    fn push(&mut self, segment: PathSegment) {
        if self.error.is_ok() {
            self.error = cancelled(self.cancel).and_then(|()| {
                if self.path.len() >= 65_536 {
                    return Err(Error::Limit);
                }
                self.path.push(segment)
            });
        }
    }
}

/// 二次曲線換成三次時，靠近 `from` 的控制點。
fn third(from: [f64; 2], control: [f64; 2]) -> [f64; 2] {
    std::array::from_fn(|k| from[k] + (control[k] - from[k]) * 2. / 3.)
}

impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start_at([x, y].map(f64::from));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.line([x, y].map(f64::from));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.quadratic([cx, cy].map(f64::from), [x, y].map(f64::from));
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.cubic([[ax, ay], [bx, by], [x, y]].map(|point| point.map(f64::from)));
    }
    fn close(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_cid(cid: u32) -> GlyphKey<'static> {
        GlyphKey {
            code: cid,
            cid: Some(cid),
            character: None,
            name: None,
            base: None,
        }
    }

    #[test]
    fn cid_fd_select_translates_only_the_second_outline() {
        let bytes = include_bytes!("../../tests/fixtures/p3-font/multi-fd.cff");
        let cancel = AtomicBool::new(false);
        let pool = BufferPool::new(1 << 20);
        for (cid, gid, x) in [(42, 1, 0.), (43, 2, 25.)] {
            let mut pen = Pen::new(&pool, &cancel);
            let (actual, _, advance) = cff_outline(bytes, None, None, by_cid(cid), &mut pen)
                .expect("有效的多 FD 字型")
                .expect("有 CID 輪廓");
            pen.check().expect("輪廓在預算內");
            assert_eq!(actual.to_u32(), gid);
            let Some(PathSegment::Move([origin_x, origin_y])) = pen.path.first() else {
                panic!("字形應從起點開始");
            };
            assert!((origin_x - x).abs() < 0.05, "錯誤的 FD 原點 {origin_x}");
            assert!(origin_y.abs() < 0.05);
            assert!((advance.expect("有字寬") - 500.).abs() < 0.05);
        }
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn cff_outline_propagates_cancel_and_reservation_failure() {
        let bytes = include_bytes!("../../tests/fixtures/p3-font/cid.cff");
        let cancel = AtomicBool::new(false);
        let pool = BufferPool::new(1);
        let mut pen = Pen::new(&pool, &cancel);
        cff_outline(bytes, None, None, by_cid(42), &mut pen).expect("有效的 CID 字型");
        assert_eq!(pen.check(), Err(Error::Limit));
        assert_eq!(pool.usage().live, 0);
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut pen = Pen::new(&pool, &cancel);
        assert_eq!(
            cff_outline(bytes, None, None, by_cid(42), &mut pen),
            Err(Error::Cancelled)
        );
    }
}
