//! 像素資產共用文件預算。放置各自保存 PDF 來源和矩陣。
use std::rc::Rc;

use crate::buffers::ManagedVec;
use crate::content::{BlendMode, Matrix};
use crate::font::with_value;
use crate::syntax::object::{Dict, ObjectRef, Value, field, required};
use crate::syntax::resolver::{Object, Resolver};
use crate::{Error, Result, Source};

const MAX_SOURCE_PIXELS: usize = 36_000_000;
pub(crate) const MAX_PAGE_PIXELS: usize = 24_000_000;
/// 圖片任一邊的上限。JPEG 超過時改以較低的解析度解碼，其他格式拒絕。
pub(crate) const MAX_EDGE: usize = 4096;

/// 已解碼資產。第一列對應 PDF 圖片空間的上緣。
#[derive(Debug)]
pub struct ImageAsset {
    pub width: usize,
    pub height: usize,
    pub(crate) mask_pixels: usize,
    /// 每一格都不透明，沒有遮罩、色鍵或模板。
    pub(crate) opaque: bool,
    rgba: ManagedVec<u8>,
    pub(crate) external: Option<ExternalMask>,
}

/// 外部遮罩與圖片各保留原生格位。舊 RGBA 投影由 `ImageAsset` 保存。
#[derive(Debug)]
pub(crate) struct ExternalMask {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) interpolation: Interpolation,
    pub(crate) opacity: ManagedVec<u8>,
    pub(crate) source_rgba: ManagedVec<u8>,
}

impl ImageAsset {
    /// 逐列緊密排列的直通 RGBA8。
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
}

/// PDF Image 的插值旗標。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolation {
    Off,
    On,
}

/// 一次圖片繪製與共用像素。
#[derive(Debug)]
pub struct Placement {
    pub source: Source,
    pub asset: Rc<ImageAsset>,
    pub transform: Matrix,
    /// 左上、右上、右下、左下。鏡射會保留順序。
    pub corners: [[f64; 2]; 4],
    pub clip: Option<[f64; 4]>,
    pub clip_id: Option<usize>,
    pub alpha: f64,
    pub interpolate: Interpolation,
    pub blend_mode: BlendMode,
}

fn lookup<T>(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    key: &[u8],
    parse: impl FnOnce(&Value) -> Result<T>,
) -> Result<Option<T>> {
    field(dict, key)
        .map(|value| with_value(resolver, value, |_, v| parse(v)))
        .transpose()
}

pub(crate) fn interpolate(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Interpolation> {
    Ok(lookup(resolver, dict, b"Interpolate", |value| match value {
        Value::True => Ok(Interpolation::On),
        Value::False => Ok(Interpolation::Off),
        _ => Err(Error::Malformed),
    })?
    .unwrap_or(Interpolation::Off))
}

#[derive(Clone, Copy)]
enum Kind {
    Color,
    Stencil,
    SoftMask,
}

/// 依通道數解讀的裝置色彩，不做色彩管理。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Space {
    Gray,
    Rgb,
    Cmyk,
}

impl Space {
    fn count(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }

    fn rgb(self, [a, b, c, d]: [f64; 4]) -> [f64; 3] {
        match self {
            Self::Gray => [a; 3],
            Self::Rgb => [a, b, c],
            Self::Cmyk => cmyk([a, b, c, d]),
        }
    }
}

impl Space {
    /// 8 位元、預設 `Decode` 的一列。結果與逐樣本的浮點換算相同。
    fn copy_row(self, source: &[u8], target: &mut [u8]) {
        let pixels = target.chunks_exact_mut(4);
        match self {
            Self::Gray => {
                for (pixel, &level) in pixels.zip(source) {
                    pixel.copy_from_slice(&[level, level, level, 255]);
                }
            }
            Self::Rgb => {
                for (pixel, sample) in pixels.zip(source.chunks_exact(3)) {
                    pixel.copy_from_slice(&[sample[0], sample[1], sample[2], 255]);
                }
            }
            Self::Cmyk => {
                for (pixel, sample) in pixels.zip(source.chunks_exact(4)) {
                    let [r, g, b] = [0, 1, 2].map(|i| 255 - sample[i].saturating_add(sample[3]));
                    pixel.copy_from_slice(&[r, g, b, 255]);
                }
            }
        }
    }
}

/// 簡單的 CMYK 換算，向量與圖片共用。
pub(crate) fn cmyk([c, m, y, k]: [f64; 4]) -> [f64; 3] {
    [c, m, y].map(|ink| 1. - (ink.clamp(0., 1.) + k.clamp(0., 1.)).min(1.))
}

enum Color<'a> {
    Direct(Space),
    Indexed {
        base: Space,
        high: u8,
        values: crate::filters::Decoded<'a>,
    },
}

impl Color<'_> {
    fn count(&self) -> usize {
        match self {
            Self::Direct(space) => space.count(),
            Self::Indexed { .. } => 1,
        }
    }
}

fn base_color(name: &[u8]) -> Result<Space> {
    match name {
        b"DeviceGray" | b"G" => Ok(Space::Gray),
        b"DeviceRGB" | b"RGB" => Ok(Space::Rgb),
        b"DeviceCMYK" | b"CMYK" => Ok(Space::Cmyk),
        _ => Err(Error::Unsupported),
    }
}

/// 裝置色彩名稱或 `ICCBased`。
fn space(resolver: &mut Resolver<'_>, value: &Value) -> Result<Space> {
    if let Ok(name) = value.name() {
        return base_color(name);
    }
    let [family, profile] = value.array()? else {
        return Err(Error::Unsupported);
    };
    if with_value(resolver, family, |_, v| Ok(v.name()? != b"ICCBased"))? {
        return Err(Error::Unsupported);
    }
    icc(resolver, profile)
}

/// `ICCBased` 只看通道數，不讀取描述檔。
///
/// 替代色彩或數值範圍與裝置色彩不符時，數值可能是 Lab 等其他意義，因此拒絕。
fn icc(resolver: &mut Resolver<'_>, profile: &Value) -> Result<Space> {
    let Value::Ref(id) = profile else {
        return Err(Error::Malformed);
    };
    let profile = resolver.dereference(*id)?;
    if !profile.has_stream() {
        return Err(Error::Malformed);
    }
    let dict = profile.value.dict()?;
    let result = match lookup(resolver, dict, b"N", Value::unsigned)?.ok_or(Error::Malformed)? {
        1 => Space::Gray,
        3 => Space::Rgb,
        4 => Space::Cmyk,
        _ => return Err(Error::Unsupported),
    };
    let unit = lookup(resolver, dict, b"Range", |value| {
        let range = value.array()?;
        if range.len() != 2 * result.count() {
            return Err(Error::Malformed);
        }
        for pair in range.chunks_exact(2) {
            let [low, high] = [pair[0].number()?, pair[1].number()? - 1.];
            if low.abs() > 0. || high.abs() > 0. {
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    if unit == Some(false) {
        return Err(Error::Unsupported);
    }
    if let Some(alternate) = field(dict, b"Alternate") {
        let matches = with_value(resolver, alternate, |resolver, value| {
            let family = match value {
                Value::Array(items) => items.first().ok_or(Error::Malformed)?,
                name => name,
            };
            with_value(resolver, family, |_, family| match family.name()? {
                b"CalGray" => Ok(result == Space::Gray),
                b"CalRGB" => Ok(result == Space::Rgb),
                name => Ok(base_color(name)? == result),
            })
        })?;
        if !matches {
            return Err(Error::Malformed);
        }
    }
    Ok(result)
}

fn color_space<'a>(
    resolver: &mut Resolver<'a>,
    value: &Value,
    resources: &Dict,
) -> Result<Color<'a>> {
    with_value(resolver, value, |resolver, value| {
        if let Ok(name) = value.name() {
            if let Ok(space) = base_color(name) {
                return Ok(Color::Direct(space));
            }
            let Some(spaces) = field(resources, b"ColorSpace") else {
                return Err(Error::Unsupported);
            };
            return with_value(resolver, spaces, |resolver, spaces| {
                with_value(resolver, required(spaces.dict()?, name)?, parse_color)
            });
        }
        parse_color(resolver, value)
    })
}

fn parse_color<'a>(resolver: &mut Resolver<'a>, value: &Value) -> Result<Color<'a>> {
    let Ok([indexed, base, high, values]) = value.array() else {
        return space(resolver, value).map(Color::Direct);
    };
    if !matches!(indexed.name()?, b"Indexed" | b"I") {
        return Err(Error::Unsupported);
    }
    let base = with_value(resolver, base, space)?;
    let high = with_value(resolver, high, |_, v| {
        u8::try_from(v.unsigned()?).map_err(|_| Error::Malformed)
    })?;
    let len = (usize::from(high) + 1)
        .checked_mul(base.count())
        .ok_or(Error::Limit)?;
    let values = if let Value::Ref(id) = values {
        let object = resolver.dereference(*id)?;
        if object.has_stream() {
            resolver.decode_samples(&object, len, 1)?
        } else {
            copy_palette(resolver, &object.value, len)?
        }
    } else {
        copy_palette(resolver, values, len)?
    };
    if values.len() != len {
        return Err(Error::Malformed);
    }
    Ok(Color::Indexed { base, high, values })
}

fn copy_palette<'a>(
    resolver: &Resolver<'a>,
    value: &Value,
    len: usize,
) -> Result<crate::filters::Decoded<'a>> {
    let Value::Bytes(bytes) = value else {
        return Err(Error::Malformed);
    };
    if bytes.len() != len {
        return Err(Error::Malformed);
    }
    let mut output = ManagedVec::new(&resolver.pool());
    output.extend_from_slice(bytes)?;
    Ok(crate::filters::Decoded::Owned(output))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Packed,
    Jpeg,
}

fn encoding(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Encoding> {
    let jpeg = lookup(resolver, dict, b"Filter", |v| match v {
        Value::Name(name) => Ok(name == b"DCTDecode"),
        Value::Array(items) if items.len() == 1 => Ok(items[0].name()? == b"DCTDecode"),
        _ => Ok(false),
    })?
    .unwrap_or(false);
    if jpeg
        && lookup(resolver, dict, b"DecodeParms", |v| match v {
            Value::Null => Ok(false),
            Value::Array(items) if matches!(items.as_slice(), [Value::Null]) => Ok(false),
            Value::Dict(dict) if dict.is_empty() => Ok(false),
            _ => Ok(true),
        })?
        .unwrap_or(false)
    {
        return Err(Error::Unsupported);
    }
    if jpeg && field(dict, b"F").is_some() {
        return Err(Error::Unsupported);
    }
    Ok(if jpeg {
        Encoding::Jpeg
    } else {
        Encoding::Packed
    })
}

struct ImageSpec<'a> {
    width: usize,
    height: usize,
    bpc: usize,
    color: Color<'a>,
    decode: [[f64; 2]; 4],
    /// 沒有指定 `Decode`，樣本直接對應 0 至 1。
    unit_decode: bool,
    mask_key: Option<[[u16; 2]; 4]>,
    encoding: Encoding,
    max: u16,
}

impl<'a> ImageSpec<'a> {
    fn read(
        resolver: &mut Resolver<'a>,
        dict: &Dict,
        resources: &Dict,
        kind: Kind,
    ) -> Result<Self> {
        let encoding = encoding(resolver, dict)?;
        let width = lookup(resolver, dict, b"Width", Value::unsigned)?.ok_or(Error::Malformed)?;
        let height = lookup(resolver, dict, b"Height", Value::unsigned)?.ok_or(Error::Malformed)?;
        let area = width.checked_mul(height).ok_or(Error::Limit)?;
        if area == 0 {
            return Err(Error::Malformed);
        }
        if area > MAX_SOURCE_PIXELS
            || (encoding == Encoding::Packed && width.max(height) > MAX_EDGE)
        {
            return Err(Error::Limit);
        }
        let stencil = matches!(kind, Kind::Stencil);
        let bpc = lookup(resolver, dict, b"BitsPerComponent", Value::unsigned)?
            .or(stencil.then_some(1))
            .ok_or(Error::Malformed)?;
        if !matches!(bpc, 1 | 2 | 4 | 8 | 16) || (stencil && bpc != 1) {
            return Err(Error::Unsupported);
        }
        let color = if stencil {
            if field(dict, b"ColorSpace").is_some() {
                return Err(Error::Malformed);
            }
            Color::Direct(Space::Gray)
        } else {
            color_space(resolver, required(dict, b"ColorSpace")?, resources)?
        };
        if encoding == Encoding::Jpeg
            && (stencil || bpc != 8 || matches!(color, Color::Indexed { .. }))
        {
            return Err(Error::Unsupported);
        }
        if matches!(kind, Kind::SoftMask) && !matches!(color, Color::Direct(Space::Gray)) {
            return Err(Error::Unsupported);
        }
        let max = u16::MAX >> (16 - bpc);
        let mut decode = [[0., 1.]; 4];
        if matches!(&color, Color::Indexed { .. }) {
            decode[0][1] = f64::from(max);
        }
        let ranges = lookup(resolver, dict, b"Decode", |value| {
            let array = value.array()?;
            let mut ranges = [[0.; 2]; 4];
            if array.len() != 2 * color.count() {
                return Err(Error::Malformed);
            }
            for (pair, range) in array.chunks_exact(2).zip(&mut ranges) {
                *range = [pair[0].number()?, pair[1].number()?];
            }
            Ok(ranges)
        })?;
        let unit_decode = ranges.is_none();
        decode = ranges.unwrap_or(decode);
        let mask_key = if matches!(field(dict, b"SMask"), Some(Value::Ref(_))) {
            None
        } else {
            with_mask_value(resolver, dict, |value| {
                let Ok(ranges) = value.array() else {
                    return Ok(None);
                };
                if ranges.len() != 2 * color.count() {
                    return Err(Error::Malformed);
                }
                let mut key = [[0, max]; 4];
                for (pair, range) in ranges.chunks_exact(2).zip(&mut key) {
                    let low = u16::try_from(pair[0].unsigned()?).map_err(|_| Error::Malformed)?;
                    let high = u16::try_from(pair[1].unsigned()?).map_err(|_| Error::Malformed)?;
                    if low > high || high > max {
                        return Err(Error::Malformed);
                    }
                    *range = [low, high];
                }
                Ok(Some(key))
            })?
            .flatten()
        };
        Ok(Self {
            width,
            height,
            bpc,
            color,
            decode,
            unit_decode,
            mask_key,
            encoding,
            max,
        })
    }

    fn target(&self) -> Result<[usize; 2]> {
        if self.encoding == Encoding::Packed {
            return Ok([self.width, self.height]);
        }
        let d = [1, 2, 4, 8]
            .into_iter()
            .find(|&d| self.width.max(self.height).div_ceil(d) <= MAX_EDGE)
            .ok_or(Error::Limit)?;
        Ok([self.width.div_ceil(d), self.height.div_ceil(d)])
    }

    fn target_pixels(&self) -> Result<usize> {
        let [width, height] = self.target()?;
        width.checked_mul(height).ok_or(Error::Limit)
    }

    fn unpack_jpeg(
        mut self,
        resolver: &mut Resolver<'_>,
        bytes: &[u8],
        boundary: crate::jpeg::Boundary,
        available: usize,
    ) -> Result<(ImageAsset, usize)> {
        let pixels = crate::jpeg::decode(
            bytes,
            [self.width, self.height],
            self.color.count(),
            resolver,
            boundary,
            available,
        )?;
        if pixels.shape != self.target()? {
            return Err(Error::Malformed);
        }
        [self.width, self.height] = pixels.shape;
        let asset = self.unpack(&pixels.data, resolver, Kind::Color, [0.; 3])?;
        Ok((asset, pixels.consumed))
    }

    fn decode_object(
        self,
        resolver: &mut Resolver<'a>,
        object: &Object<'a>,
        kind: Kind,
        paint: [f64; 3],
        available: usize,
    ) -> Result<ImageAsset> {
        if self.target_pixels()? > available {
            return Err(Error::Limit);
        }
        if self.encoding == Encoding::Jpeg {
            return self
                .unpack_jpeg(
                    resolver,
                    object.bytes()?,
                    crate::jpeg::Boundary::Exact,
                    available,
                )
                .map(|(asset, _)| asset);
        }
        let raw = resolver.decode_samples(object, self.stride() * self.height, self.height)?;
        self.unpack(&raw, resolver, kind, paint)
    }

    fn stride(&self) -> usize {
        (self.width * self.color.count() * self.bpc).div_ceil(8)
    }

    fn unpack(
        &self,
        raw: &[u8],
        resolver: &Resolver<'_>,
        kind: Kind,
        paint: [f64; 3],
    ) -> Result<ImageAsset> {
        let channels = self.color.count();
        let stride = self.stride();
        if raw.len() != stride.checked_mul(self.height).ok_or(Error::Limit)? {
            return Err(Error::Malformed);
        }
        let count = self.width * self.height * 4;
        let mut rgba = ManagedVec::new(&resolver.pool());
        rgba.resize(count, 0)?;
        let plain = match &self.color {
            Color::Direct(space)
                if self.bpc == 8
                    && self.unit_decode
                    && self.mask_key.is_none()
                    && !matches!(kind, Kind::Stencil) =>
            {
                Some(*space)
            }
            _ => None,
        };
        for (source, target) in raw
            .chunks_exact(stride)
            .zip(rgba.chunks_exact_mut(self.width * 4))
        {
            resolver.check_cancel()?;
            if let Some(space) = plain {
                space.copy_row(source, target);
                continue;
            }
            for (column, pixel) in target.chunks_exact_mut(4).enumerate() {
                let mut sample = [0; 4];
                for (channel, value) in sample.iter_mut().take(channels).enumerate() {
                    let offset = (column * channels + channel) * self.bpc;
                    *value = if self.bpc == 16 {
                        u16::from_be_bytes([source[offset / 8], source[offset / 8 + 1]])
                    } else {
                        u16::from(source[offset / 8] >> (8 - self.bpc - offset % 8)) & self.max
                    };
                }
                let decoded = std::array::from_fn::<_, 4, _>(|i| {
                    let ratio = f64::from(sample[i]) / f64::from(self.max);
                    let [low, high] = self.decode[i];
                    low * (1. - ratio) + high * ratio
                });
                let clear = self.mask_key.is_some_and(|key| {
                    (0..channels).all(|i| (key[i][0]..=key[i][1]).contains(&sample[i]))
                });
                let (rgb, alpha) = if matches!(kind, Kind::Stencil) {
                    (paint.map(byte), byte(1. - decoded[0]))
                } else {
                    let rgb = match &self.color {
                        Color::Direct(space) => space.rgb(decoded).map(byte),
                        Color::Indexed { base, high, values } => {
                            let index = usize::from(quantize(decoded[0], *high));
                            let count = base.count();
                            let mut entry = [0.; 4];
                            for (level, &value) in
                                entry.iter_mut().zip(&values[index * count..][..count])
                            {
                                *level = f64::from(value) / 255.;
                            }
                            base.rgb(entry).map(byte)
                        }
                    };
                    (rgb, if clear { 0 } else { 255 })
                };
                let [red, green, blue] = if alpha == 0 { [0; 3] } else { rgb };
                pixel.copy_from_slice(&[red, green, blue, alpha]);
            }
        }
        Ok(ImageAsset {
            width: self.width,
            height: self.height,
            mask_pixels: 0,
            opaque: matches!(kind, Kind::Color) && self.mask_key.is_none(),
            external: None,
            rgba,
        })
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "已限制為 RGBA8 範圍"
)]
fn quantize(value: f64, max: u8) -> u8 {
    value.clamp(0., f64::from(max)).round() as u8
}

fn byte(value: f64) -> u8 {
    quantize(value * 255., u8::MAX)
}

fn with_mask_value<T>(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    parse: impl FnOnce(&Value) -> Result<T>,
) -> Result<Option<T>> {
    // /Mask may be a stream reference, so do not try to resolve it as a direct value.
    match field(dict, b"Mask") {
        Some(value @ Value::Array(_)) => parse(value).map(Some),
        Some(Value::Ref(id)) => {
            let object = resolver.dereference(*id)?;
            if object.has_stream() {
                Ok(None)
            } else {
                parse(&object.value).map(Some)
            }
        }
        None => Ok(None),
        Some(_) => Err(Error::Malformed),
    }
}

fn stencil(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<bool> {
    Ok(lookup(resolver, dict, b"ImageMask", |v| match v {
        Value::True => Ok(true),
        Value::False => Ok(false),
        _ => Err(Error::Malformed),
    })?
    .unwrap_or(false))
}

fn mask(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Option<(ObjectRef, Kind)>> {
    if let Some(value) = field(dict, b"SMask") {
        match value {
            Value::Ref(id) => return Ok(Some((*id, Kind::SoftMask))),
            Value::Name(name) if name == b"None" => {}
            _ => return Err(Error::Unsupported),
        }
    }
    if let Some(Value::Ref(id)) = field(dict, b"Mask") {
        let object = resolver.dereference(*id)?;
        if object.has_stream() {
            return Ok(Some((object.id, Kind::Stencil)));
        }
    }
    Ok(None)
}

pub(crate) fn load_inline(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    resources: &Dict,
    bytes: &[u8],
    paint: [f64; 3],
    remaining_pixels: usize,
) -> Result<(ImageAsset, usize)> {
    if field(dict, b"Mask").is_some() || field(dict, b"SMask").is_some() {
        return Err(Error::Unsupported);
    }
    let kind = if stencil(resolver, dict)? {
        Kind::Stencil
    } else {
        Kind::Color
    };
    let spec = ImageSpec::read(resolver, dict, resources, kind)?;
    if spec.target_pixels()? > remaining_pixels {
        return Err(Error::Limit);
    }
    if spec.encoding == Encoding::Jpeg {
        return spec.unpack_jpeg(
            resolver,
            bytes,
            crate::jpeg::Boundary::Inline,
            remaining_pixels,
        );
    }
    let expected = spec.stride().checked_mul(spec.height).ok_or(Error::Limit)?;
    let (raw, consumed) = resolver.decode_inline_image(dict, bytes, expected, spec.height)?;
    Ok((spec.unpack(&raw, resolver, kind, paint)?, consumed))
}

#[derive(Debug, Hash, PartialEq, Eq)]
pub(crate) struct CacheKey {
    object: ObjectRef,
    scope: Option<u32>,
    paint: Option<[u64; 3]>,
}

impl CacheKey {
    pub(crate) fn for_placement(
        resolver: &mut Resolver<'_>,
        object: &Object<'_>,
        invocation: u32,
        fill: [f64; 3],
    ) -> Result<Self> {
        let dict = object.value.dict()?;
        let is_stencil = stencil(resolver, dict)?;
        let fixed_color = is_stencil
            || matches!(field(dict, b"ColorSpace"), Some(Value::Name(name)) if base_color(name).is_ok());
        let local_mask = matches!(field(dict, b"Mask"), Some(Value::Ref(_)))
            || matches!(field(dict, b"SMask"), Some(Value::Ref(_)));
        Ok(Self {
            object: object.id,
            scope: (!fixed_color || local_mask).then_some(invocation),
            paint: is_stencil.then_some(fill.map(f64::to_bits)),
        })
    }
}

pub(crate) fn load<'a>(
    resolver: &mut Resolver<'a>,
    object: &Object<'a>,
    resources: &Dict,
    paint: [f64; 3],
    remaining_pixels: usize,
) -> Result<ImageAsset> {
    let dict = object.value.dict()?;
    let image_mask = stencil(resolver, dict)?;
    let kind = if image_mask {
        Kind::Stencil
    } else {
        Kind::Color
    };
    let spec = ImageSpec::read(resolver, dict, resources, kind)?;
    let area = spec.target_pixels()?;
    let remaining = remaining_pixels.checked_sub(area).ok_or(Error::Limit)?;
    let mask = if let Some((reference, mask_kind)) = mask(resolver, dict)? {
        if image_mask {
            return Err(Error::Malformed);
        }
        let mask = resolver.dereference(reference)?;
        if mask.id == object.id {
            return Err(Error::Malformed);
        }
        let mask_dict = mask.value.dict()?;
        if required(mask_dict, b"Subtype")?.name()? != b"Image"
            || field(mask_dict, b"Mask").is_some()
            || field(mask_dict, b"SMask").is_some()
            || field(mask_dict, b"Matte").is_some()
            || matches!(mask_kind, Kind::Stencil) != stencil(resolver, mask_dict)?
        {
            return Err(Error::Unsupported);
        }
        let mask_spec = ImageSpec::read(resolver, mask_dict, resources, mask_kind)?;
        if mask_spec.target_pixels()? > remaining {
            return Err(Error::Limit);
        }
        let interpolation = interpolate(resolver, mask_dict)?;
        Some((mask, mask_kind, mask_spec, interpolation))
    } else {
        None
    };
    let mut asset = spec.decode_object(resolver, object, kind, paint, remaining_pixels)?;
    if let Some((mask, mask_kind, mask_spec, interpolation)) = mask {
        let mask = mask_spec.decode_object(resolver, &mask, mask_kind, [1.; 3], remaining)?;
        asset.opaque = false;
        asset.mask_pixels = mask.width.checked_mul(mask.height).ok_or(Error::Limit)?;
        let channel = if matches!(mask_kind, Kind::Stencil) {
            3
        } else {
            0
        };
        let pool = resolver.pool();
        let mut opacity = ManagedVec::new(&pool);
        opacity.reserve_total(asset.mask_pixels)?;
        for row in mask.rgba.chunks_exact(mask.width * 4) {
            resolver.check_cancel()?;
            for pixel in row.chunks_exact(4) {
                opacity.push(pixel[channel])?;
            }
        }
        let [width, height] = [mask.width, mask.height];
        drop(mask);
        // 相容投影維持 P3-2 公開 RGBA8 的格位與取樣行為。
        let mut compatibility = ManagedVec::new(&pool);
        compatibility.reserve_total(asset.rgba.len())?;
        for row in asset.rgba.chunks_exact(asset.width * 4) {
            resolver.check_cancel()?;
            compatibility.extend_from_slice(row)?;
        }
        let source_rgba = std::mem::replace(&mut asset.rgba, compatibility);
        for (y, row) in asset.rgba.chunks_exact_mut(asset.width * 4).enumerate() {
            resolver.check_cancel()?;
            let sy = y * height / asset.height;
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                let sx = x * width / asset.width;
                let alpha = opacity[sy * width + sx];
                pixel[3] = u8::try_from((u16::from(pixel[3]) * u16::from(alpha) + 127) / 255)
                    .map_err(|_| Error::Limit)?;
                if pixel[3] == 0 {
                    pixel[..3].fill(0);
                }
            }
        }
        asset.external = Some(ExternalMask {
            width,
            height,
            interpolation,
            opacity,
            source_rgba,
        });
    }
    resolver.check_cancel()?;
    Ok(asset)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 快速路徑必須與一般換算逐值相同。
    #[test]
    fn whole_byte_rows_match_the_general_conversion() {
        for space in [Space::Gray, Space::Rgb, Space::Cmyk] {
            for ink in 0..=255_u8 {
                for black in 0..=255_u8 {
                    let source = [ink, black, ink / 2, black];
                    let mut pixel = [0; 4];
                    space.copy_row(&source[..space.count()], &mut pixel);
                    let level = source.map(|v| f64::from(v) / 255.);
                    let [r, g, b] = space.rgb(level).map(byte);
                    assert_eq!(pixel, [r, g, b, 255]);
                }
            }
        }
    }
}
