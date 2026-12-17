//! 讀取嵌入式輪廓，保留 PDF 字寬與 Unicode 的獨立來源。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, Hinting, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::raw::ps::cff::{CffFontRef, index::Index};
use skrifa::raw::ps::cs::{self, CharstringContext, CharstringKind, NopFilterSink, TransformSink};
use skrifa::raw::ps::error::Error as PsError;
use skrifa::raw::ps::string::Sid;
use skrifa::raw::tables::cmap::PlatformId;
use skrifa::raw::types::Fixed;
use skrifa::{FontRef, GlyphId, MetadataProvider, Tag};

use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{GlyphOutline, PathSegment};
use crate::syntax::object::{Dict, Value, cancelled, field};
use crate::syntax::resolver::Resolver;
use crate::{Error, Result};

use super::with_value;

#[derive(Debug)]
pub(super) struct Embedded {
    data: ManagedVec<u8>,
    cid_map: Option<ManagedVec<u8>>,
    raw_cff: bool,
    builtin_truetype_encoding: bool,
}

impl Embedded {
    pub(super) fn load(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Option<Self>> {
        let Some(descriptor) = field(dict, b"FontDescriptor") else {
            return Ok(None);
        };
        let program = with_value(resolver, descriptor, |resolver, value| {
            let descriptor = value.dict()?;
            if let Some(file) = field(descriptor, b"FontFile2") {
                return Ok(Some((read_program(resolver, file)?, false)));
            }
            let Some(Value::Ref(id)) = field(descriptor, b"FontFile3") else {
                return Ok(None);
            };
            let object = resolver.dereference(*id)?;
            let raw_cff = match field(object.value.dict()?, b"Subtype")
                .map(Value::name)
                .transpose()?
            {
                Some(b"Type1C" | b"CIDFontType0C") => true,
                Some(b"OpenType") => false,
                _ => return Ok(None),
            };
            Ok(Some((read_program(resolver, &Value::Ref(*id))?, raw_cff)))
        })?;
        let Some((data, raw_cff)) = program else {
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
            data,
            cid_map,
            raw_cff,
            builtin_truetype_encoding: field(dict, b"Encoding").is_none()
                && field(dict, b"Subtype").map(Value::name).transpose()? == Some(b"TrueType"),
        }))
    }

    pub(super) fn outline(
        &self,
        code: u32,
        cid: Option<u32>,
        character: Option<char>,
        glyph_name: Option<&[u8]>,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<Option<Rc<GlyphOutline>>> {
        cancelled(cancel)?;
        let mut pen = Pen::new(pool, cancel);
        let info = if self.raw_cff {
            cff_outline(&self.data, None, code, cid, glyph_name, &mut pen)?
        } else {
            let font = FontRef::new(&self.data).map_err(|_| Error::Malformed)?;
            let upem = font.head().map_err(|_| Error::Malformed)?.units_per_em();
            if upem == 0 {
                return Err(Error::Malformed);
            }
            if let Some(data) = font.data_for_tag(Tag::new(b"CFF ")) {
                let mut info = cff_outline(
                    data.as_bytes(),
                    Some(i32::from(upem)),
                    code,
                    cid,
                    glyph_name,
                    &mut pen,
                )?;
                if let Some((gid, _, advance)) = &mut info {
                    *advance = font
                        .glyph_metrics(Size::unscaled(), LocationRef::default())
                        .advance_width(*gid)
                        .or(*advance);
                }
                info
            } else {
                let gid = if let Some(cid) = cid {
                    let raw = u16::try_from(cid).map_err(|_| Error::Malformed)?;
                    let index = usize::from(raw) * 2;
                    let mapped = self.cid_map.as_ref().map_or(raw, |map| {
                        map.get(index..index + 2)
                            .map_or(0, |bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
                    });
                    Some(GlyphId::new(u32::from(mapped)))
                } else if self.builtin_truetype_encoding {
                    builtin_glyph_id(&font, code, cancel)?
                } else {
                    character.and_then(|ch| font.charmap().map(ch))
                };
                let Some(gid) = gid else { return Ok(None) };
                let outlines = font.outline_glyphs();
                let outline = outlines.get(gid).ok_or(Error::Malformed)?;
                let scratch_bytes = outline.draw_memory_size(Hinting::None);
                if scratch_bytes > 1 << 20 {
                    return Err(Error::Limit);
                }
                let mut scratch = ManagedVec::new(pool);
                scratch.reserve_total(scratch_bytes)?;
                scratch.resize(scratch_bytes, 0)?;
                let size = Size::unscaled();
                let location = LocationRef::default();
                let drawn = outline.draw(
                    DrawSettings::unhinted(size, location).with_memory(Some(&mut scratch)),
                    &mut pen,
                );
                pen.check()?;
                drawn.map_err(|_| Error::Malformed)?;
                let advance = font.glyph_metrics(size, location).advance_width(gid);
                Some((gid, f64::from(upem), advance))
            }
        };
        pen.check()?;
        Ok(info.map(|(gid, units, advance)| {
            Rc::new(GlyphOutline {
                gid: gid.to_u32(),
                units_per_em: units,
                advance: advance.map(f64::from),
                segments: pen.path,
            })
        }))
    }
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

type OutlineInfo = (GlyphId, f64, Option<f32>);

fn cff_outline(
    bytes: &[u8],
    upem: Option<i32>,
    code: u32,
    cid: Option<u32>,
    glyph_name: Option<&[u8]>,
    pen: &mut Pen<'_>,
) -> Result<Option<OutlineInfo>> {
    let font = CffFontRef::new_cff(bytes, 0, upem).map_err(|_| Error::Malformed)?;
    let gid = if let Some(cid) = cid {
        if !font.is_cid() {
            return Err(Error::Malformed);
        }
        font.charset()
            .ok_or(Error::Malformed)?
            .glyph_id(Sid::new(u16::try_from(cid).map_err(|_| Error::Malformed)?))
            .map_err(|_| Error::Malformed)?
    } else if let Some(name) = glyph_name {
        let charset = font.charset().ok_or(Error::Malformed)?;
        let mut found = None;
        // A sequential iterator over the charset avoids repeated searches of its ranges.
        for (index, (gid, sid)) in charset.iter().enumerate() {
            if index % 256 == 0 {
                cancelled(pen.cancel)?;
            }
            if font.string(sid) == Some(name) {
                found = Some(gid);
                break;
            }
        }
        let Some(gid) = found else { return Ok(None) };
        gid
    } else {
        let Some(gid) = font
            .encoding()
            .and_then(|encoding| u8::try_from(code).ok().and_then(|code| encoding.map(code)))
        else {
            return Ok(None);
        };
        gid
    };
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
    let mut filter = NopFilterSink::new(pen);
    let mut sink = TransformSink::new(&mut filter, transform);
    let result = cs::evaluate(&context, None, program, &mut sink);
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
    Ok(Some((
        gid,
        f64::from(font.upem()),
        width.map(|width| metric_transform.transform_h_metric(width).to_f32()),
    )))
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

struct Pen<'a> {
    path: ManagedVec<PathSegment>,
    current: [f64; 2],
    error: Result<()>,
    cancel: &'a AtomicBool,
}

impl<'a> Pen<'a> {
    fn new(pool: &Rc<BufferPool>, cancel: &'a AtomicBool) -> Self {
        Self {
            path: ManagedVec::new(pool),
            current: [0.; 2],
            error: Ok(()),
            cancel,
        }
    }

    fn check(&self) -> Result<()> {
        self.error?;
        cancelled(self.cancel)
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

impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.current = [f64::from(x), f64::from(y)];
        self.push(PathSegment::Move(self.current));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.current = [f64::from(x), f64::from(y)];
        self.push(PathSegment::Line(self.current));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let [sx, sy] = self.current;
        let [cx, cy, x, y] = [cx, cy, x, y].map(f64::from);
        self.current = [x, y];
        self.push(PathSegment::Cubic([
            [sx + (cx - sx) * 2. / 3., sy + (cy - sy) * 2. / 3.],
            [x + (cx - x) * 2. / 3., y + (cy - y) * 2. / 3.],
            [x, y],
        ]));
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.current = [f64::from(x), f64::from(y)];
        self.push(PathSegment::Cubic([
            [f64::from(ax), f64::from(ay)],
            [f64::from(bx), f64::from(by)],
            self.current,
        ]));
    }
    fn close(&mut self) {
        self.push(PathSegment::Close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cid_fd_select_translates_only_the_second_outline() {
        let bytes = include_bytes!("../../tests/fixtures/p3-font/multi-fd.cff");
        let cancel = AtomicBool::new(false);
        let pool = BufferPool::new(1 << 20);
        for (cid, gid, x) in [(42, 1, 0.), (43, 2, 25.)] {
            let mut pen = Pen::new(&pool, &cancel);
            let (actual, _, advance) = cff_outline(bytes, None, cid, Some(cid), None, &mut pen)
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
        cff_outline(bytes, None, 42, Some(42), None, &mut pen).expect("有效的 CID 字型");
        assert_eq!(pen.check(), Err(Error::Limit));
        assert_eq!(pool.usage().live, 0);
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut pen = Pen::new(&pool, &cancel);
        assert_eq!(
            cff_outline(bytes, None, 42, Some(42), None, &mut pen),
            Err(Error::Cancelled)
        );
    }
}
