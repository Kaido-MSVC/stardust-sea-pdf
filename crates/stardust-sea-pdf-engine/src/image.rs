//! 像素資產共用文件預算。放置各自保存 PDF 來源和矩陣。
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use crate::buffers::{BufferPool, ManagedVec};
use crate::color::{ColorSpace, Space, is_device, quantize};
use crate::content::{BlendMode, Matrix};
use crate::document::StoredImage;
use crate::filters::Decoded;
use crate::font::{lookup, name};
use crate::jpx;
use crate::syntax::object::{Dict, ObjectRef, Value, field, required};
use crate::syntax::resolver::{Object, Resolver};
use crate::{Error, Result, Source, tolerate};

const MAX_SOURCE_PIXELS: usize = 36_000_000;
pub(crate) const MAX_PAGE_PIXELS: usize = 24_000_000;
/// 解碼後任一邊的上限。超過時縮小，見 [`reduction`]。
const MAX_EDGE: usize = 4096;

/// 解碼時縮小的倍數：1、2、4 或 8，使最長邊不超過 [`MAX_EDGE`]。
pub(crate) fn reduction([width, height]: [usize; 2]) -> Result<usize> {
    [1, 2, 4, 8]
        .into_iter()
        .find(|&d| width.max(height).div_ceil(d) <= MAX_EDGE)
        .ok_or(Error::Limit)
}

/// 單一圖片換算色彩的步數上限。主要限制逐像素執行的分色函式。
const MAX_COLOR_WORK: usize = 1 << 28;

/// 已解碼資產。第一列對應 PDF 圖片空間的上緣。
#[derive(Debug)]
pub struct ImageAsset {
    pub width: usize,
    pub height: usize,
    pub(crate) mask_pixels: usize,
    /// 每一格都不透明，沒有遮罩、色鍵或模板。
    pub(crate) opaque: bool,
    /// 以目前填色塗上的模板。
    pub(crate) stencil: bool,
    /// 見 [`Self::is_lossy`]。
    lossy: bool,
    /// 輸入檔案中可直接取用的 JPEG 位置。
    encoded: Option<Range<usize>>,
    /// 解密後的 JPEG。與 `encoded` 至多提供一項。
    decrypted: Option<ManagedVec<u8>>,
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
    /// 代表無法解碼的圖片：一格完全透明的像素。
    pub(crate) fn blank(pool: &Rc<BufferPool>) -> Result<Self> {
        let mut rgba = ManagedVec::new(pool);
        rgba.resize(4, 0)?;
        Ok(Self {
            width: 1,
            height: 1,
            mask_pixels: 0,
            opaque: false,
            stencil: false,
            lossy: false,
            encoded: None,
            decrypted: None,
            rgba,
            external: None,
        })
    }

    /// 逐列緊密排列的直通 RGBA8。
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// 每一格都不透明。
    #[must_use]
    pub fn is_opaque(&self) -> bool {
        self.opaque
    }

    /// 來源確定以有失真的 JPEG 2000 壓縮，而且是 8 位元的灰階或彩色，沒有使用調色盤。
    ///
    /// 其他格式一律為否，JPEG 見 [`Self::jpeg_data`]。資料損壞而無法判斷時也為否。
    #[must_use]
    pub fn is_lossy(&self) -> bool {
        self.lossy
    }

    /// 完整的 JPEG 檔在輸入中的位元組範圍。
    ///
    /// 只在直接解碼就得到相同色彩時提供：灰階或 RGB，沒有遮罩、色鍵與 `Decode`。
    /// 像素尺寸可能大於 [`Self::width`] 與 [`Self::height`]。加密的檔案為 `None`。
    #[must_use]
    pub fn jpeg(&self) -> Option<Range<usize>> {
        self.encoded.clone()
    }

    /// 完整的 JPEG 檔。`input` 是開啟文件時的輸入，條件與 [`Self::jpeg`] 相同。
    ///
    /// 加密的檔案沒有可直接取用的範圍，因此只有這個函式提供解密後的資料。
    #[must_use]
    pub fn jpeg_data<'b>(&'b self, input: &'b [u8]) -> Option<&'b [u8]> {
        match (&self.decrypted, &self.encoded) {
            (Some(data), _) => Some(data),
            (None, Some(range)) => input.get(range.clone()),
            (None, None) => None,
        }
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

/// 8 位元、預設 `Decode` 的一列。結果與逐樣本的浮點換算相同。
fn copy_row(space: Space, source: &[u8], target: &mut [u8]) {
    let pixels = target.chunks_exact_mut(4);
    match space {
        Space::Gray => {
            for (pixel, &level) in pixels.zip(source) {
                pixel.copy_from_slice(&[level, level, level, 255]);
            }
        }
        Space::Rgb => {
            for (pixel, sample) in pixels.zip(source.chunks_exact(3)) {
                pixel.copy_from_slice(&[sample[0], sample[1], sample[2], 255]);
            }
        }
        Space::Cmyk => {
            for (pixel, sample) in pixels.zip(source.chunks_exact(4)) {
                let [r, g, b] = [0, 1, 2].map(|i| 255 - sample[i].saturating_add(sample[3]));
                pixel.copy_from_slice(&[r, g, b, 255]);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Packed,
    Jpeg,
    Jpx,
}

fn encoding(resolver: &mut Resolver<'_>, dict: &Dict) -> Result<Encoding> {
    // 前面可以有其他濾鏡，見 `Resolver::encoded_image`。
    let is_jpx = lookup(resolver, dict, b"Filter", |v| match v {
        Value::Name(name) => Ok(name == b"JPXDecode"),
        Value::Array(items) => match items.last() {
            Some(Value::Name(name)) => Ok(name == b"JPXDecode"),
            _ => Ok(false),
        },
        _ => Ok(false),
    })?;
    if is_jpx == Some(true) {
        return Ok(Encoding::Jpx);
    }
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
        return Err(resolver.unsupported("JPEG 的解碼參數"));
    }
    if jpeg && field(dict, b"F").is_some() {
        return Err(resolver.unsupported("外部檔案的圖片"));
    }
    Ok(if jpeg {
        Encoding::Jpeg
    } else {
        Encoding::Packed
    })
}

struct ImageSpec {
    width: usize,
    height: usize,
    bpc: usize,
    color: ColorSpace,
    decode: [[f64; 2]; 4],
    /// 沒有指定 `Decode`，樣本直接對應 0 至 1。
    unit_decode: bool,
    mask_key: Option<[[u16; 2]; 4]>,
    encoding: Encoding,
    max: u16,
    /// `Mask` 的色鍵無效，沒有套用。
    broken_key: bool,
}

/// 由圖片資料本身得知的格式，取代字典的尺寸與位元數。
struct Native {
    size: [usize; 2],
    /// 每個樣本占用的位元數：8 或 16。
    bpc: usize,
    max: u16,
    /// 字典沒有可用的 `ColorSpace` 時採用。
    space: Option<Space>,
}

/// `Mask` 的色鍵。第二項為真時，色鍵無效而沒有套用。
fn color_key(
    resolver: &mut Resolver<'_>,
    dict: &Dict,
    count: usize,
    max: u16,
) -> Result<(Option<[[u16; 2]; 4]>, bool)> {
    if matches!(field(dict, b"SMask"), Some(Value::Ref(_))) {
        return Ok((None, false));
    }
    let key = tolerate(with_mask_value(resolver, dict, |value| {
        let Ok(ranges) = value.array() else {
            return Ok(None);
        };
        if ranges.len() != 2 * count {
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
    }))?;
    Ok(key.map_or((None, true), |key| (key.flatten(), false)))
}

impl ImageSpec {
    fn read(
        resolver: &mut Resolver<'_>,
        dict: &Dict,
        resources: &Dict,
        kind: Kind,
        native: Option<&Native>,
    ) -> Result<Self> {
        let encoding = if native.is_some() {
            Encoding::Packed
        } else {
            encoding(resolver, dict)?
        };
        if encoding == Encoding::Jpx {
            return Err(resolver.unsupported("JPEG 2000 的內嵌圖片"));
        }
        let [width, height] = if let Some(native) = native {
            native.size
        } else if encoding == Encoding::Jpeg {
            // 以 JPEG 本身記載的尺寸為準，見 `measured`。
            [0, 0]
        } else {
            let mut edge = |key| lookup(resolver, dict, key, Value::unsigned);
            let size = [edge(b"Width")?, edge(b"Height")?].map(|edge| edge.unwrap_or(0));
            check_size(size)?;
            size
        };
        let stencil = matches!(kind, Kind::Stencil);
        let bpc = match native {
            Some(native) => native.bpc,
            None => lookup(resolver, dict, b"BitsPerComponent", Value::unsigned)?
                .or(stencil.then_some(1))
                .ok_or(Error::Malformed)?,
        };
        if !matches!(bpc, 1 | 2 | 4 | 8 | 16) || (stencil && bpc != 1) {
            return Err(resolver.unsupported(format!("每個樣本 {bpc} 位元的圖片")));
        }
        let color = if let Some(space) = native.and_then(|native| native.space) {
            ColorSpace::Device(space)
        } else if stencil {
            if field(dict, b"ColorSpace").is_some() {
                return Err(Error::Malformed);
            }
            ColorSpace::Device(Space::Gray)
        } else {
            ColorSpace::parse(resolver, required(dict, b"ColorSpace")?, resources)?
        };
        if !(1..=4).contains(&color.count()) {
            return Err(resolver.unsupported("超過四個色版的 DeviceN 圖片"));
        }
        if encoding == Encoding::Jpeg
            && (stencil || bpc != 8 || matches!(color, ColorSpace::Indexed { .. }))
        {
            return Err(resolver.unsupported("JPEG 搭配索引色、遮罩或非 8 位元樣本"));
        }
        let gray = ColorSpace::Device(Space::Gray).count();
        if matches!(kind, Kind::SoftMask)
            && !(matches!(color, ColorSpace::Device(_) | ColorSpace::Profile(_))
                && color.count() == gray)
        {
            return Err(resolver.unsupported("非灰階的圖片軟遮罩"));
        }
        let max = native.map_or(u16::MAX >> (16 - bpc), |native| native.max);
        let mut decode = std::array::from_fn(|index| color.sample_range(index));
        if matches!(&color, ColorSpace::Indexed { .. }) {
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
        let (mask_key, broken_key) = color_key(resolver, dict, color.count(), max)?;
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
            broken_key,
        })
    }

    /// JPEG 採用本身記載的尺寸。字典的 `Width` 與 `Height` 可能有誤。
    fn measured(mut self, bytes: &[u8]) -> Result<Self> {
        if self.encoding == Encoding::Jpeg {
            let size = crate::jpeg::dimensions(bytes).ok_or(Error::Malformed)?;
            check_size(size)?;
            [self.width, self.height] = size;
        }
        Ok(self)
    }

    fn target(&self) -> Result<[usize; 2]> {
        let size = [self.width, self.height];
        let d = reduction(size)?;
        Ok(size.map(|edge| edge.div_ceil(d)))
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
    ) -> Result<(ImageAsset, crate::jpeg::Pixels)> {
        let mut pixels = crate::jpeg::decode(
            bytes,
            [self.width, self.height],
            self.color.count(),
            resolver,
            boundary,
            available,
        )
        .map_err(|error| match error {
            Error::Unsupported => resolver.unsupported("JPEG 的編碼方式、通道數或取樣比例"),
            error => error,
        })?;
        if pixels.shape != self.target()? {
            return Err(Error::Malformed);
        }
        [self.width, self.height] = pixels.shape;
        let data = std::mem::replace(&mut pixels.data, ManagedVec::new(&resolver.pool()));
        let asset = self.unpack(&data, resolver, Kind::Color, [0.; 3])?;
        Ok((asset, pixels))
    }

    fn decode_object<'a>(
        self,
        resolver: &mut Resolver<'a>,
        object: &Object<'a>,
        kind: Kind,
        paint: [f64; 3],
        available: usize,
    ) -> Result<ImageAsset> {
        if self.encoding == Encoding::Jpeg {
            let direct = matches!(
                self.color,
                ColorSpace::Device(Space::Gray | Space::Rgb)
                    | ColorSpace::Profile(Space::Gray | Space::Rgb)
            ) && self.unit_decode
                && self.mask_key.is_none();
            let data = resolver.data(object)?;
            let spec = self.measured(&data)?;
            if spec.target_pixels()? > available {
                return Err(Error::Limit);
            }
            let (mut asset, pixels) =
                spec.unpack_jpeg(resolver, &data, crate::jpeg::Boundary::Exact, available)?;
            if pixels.is_partial {
                resolver.note_partial();
                return Ok(asset);
            }
            match data {
                _ if !direct => {}
                Decoded::Borrowed(bytes) => {
                    asset.encoded = resolver.position(&bytes[..pixels.consumed]);
                }
                Decoded::Owned(mut bytes) => {
                    bytes.truncate(pixels.consumed);
                    asset.decrypted = Some(bytes);
                }
            }
            return Ok(asset);
        }
        if self.target_pixels()? > available {
            return Err(Error::Limit);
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
        let stride = self.stride();
        let whole = stride.checked_mul(self.height).ok_or(Error::Limit)?;
        // 資料較短的圖片只有前面幾列。
        if raw.len() > whole || (raw.len() < stride && raw.len() < whole) {
            return Err(Error::Malformed);
        }
        let d = reduction([self.width, self.height])?;
        let [width, height] = self.target()?;
        let count = width * height * 4;
        let mut rgba = ManagedVec::new(&resolver.pool());
        rgba.resize(count, 0)?;
        // 缺少的列留白：模板不上色，圖片為白色，軟遮罩為不透明。
        if !matches!(kind, Kind::Stencil) {
            let known = (raw.len() / stride).div_ceil(d) * width * 4;
            rgba[known..].fill(255);
        }
        let plain = match &self.color {
            ColorSpace::Device(space) | ColorSpace::Profile(space)
                if self.bpc == 8
                    && self.max == 255
                    && self.unit_decode
                    && self.mask_key.is_none()
                    && !matches!(kind, Kind::Stencil) =>
            {
                Some(*space)
            }
            _ => None,
        };
        if plain.is_none() {
            let work = self.color.cost().saturating_mul(self.width * self.height);
            if work > MAX_COLOR_WORK {
                return Err(Error::Limit);
            }
        }
        let mut last = None;
        let mut convert = |source: &[u8], target: &mut [u8]| {
            resolver.check_cancel()?;
            if let Some(space) = plain {
                copy_row(space, source, target);
                return Ok(());
            }
            self.convert_row(source, target, (kind, paint), &mut last)
        };
        let targets = rgba.chunks_exact_mut(width * 4);
        if d == 1 {
            for (source, target) in raw.chunks_exact(stride).zip(targets) {
                convert(source, target)?;
            }
        } else {
            let mut line = ManagedVec::new(&resolver.pool());
            line.resize(self.width * 4, 0)?;
            let mut sums = ManagedVec::new(&resolver.pool());
            sums.resize(width, [0; 4])?;
            for (sources, target) in raw.chunks(stride * d).zip(targets) {
                sums.fill([0; 4]);
                let sources = sources.chunks_exact(stride);
                let rows = sources.len();
                for source in sources {
                    convert(source, &mut line)?;
                    for (sum, pixels) in sums.iter_mut().zip(line.chunks(d * 4)) {
                        gather(sum, pixels);
                    }
                }
                for (column, (sum, pixel)) in
                    sums.iter().zip(target.chunks_exact_mut(4)).enumerate()
                {
                    let columns = d.min(self.width - column * d);
                    if rows > 0 {
                        average(sum, rows * columns, pixel);
                    }
                }
            }
        }
        Ok(ImageAsset {
            width,
            height,
            mask_pixels: 0,
            opaque: matches!(kind, Kind::Color) && self.mask_key.is_none(),
            stencil: matches!(kind, Kind::Stencil),
            external: None,
            lossy: false,
            encoded: None,
            decrypted: None,
            rgba,
        })
    }

    /// 把一列樣本換算成 RGBA。`last` 是上一個換算過的樣本。
    fn convert_row(
        &self,
        source: &[u8],
        target: &mut [u8],
        (kind, paint): (Kind, [f64; 3]),
        last: &mut Option<([u16; 4], [u8; 3])>,
    ) -> Result<()> {
        let channels = self.color.count();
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
                // 相鄰像素多半相同，且分色函式的換算較慢。
                let rgb = match *last {
                    Some((before, rgb)) if before == sample => rgb,
                    _ => self.color.rgb(&decoded[..channels])?.map(byte),
                };
                *last = Some((sample, rgb));
                (rgb, if clear { 0 } else { 255 })
            };
            let [red, green, blue] = if alpha == 0 { [0; 3] } else { rgb };
            pixel.copy_from_slice(&[red, green, blue, alpha]);
        }
        Ok(())
    }
}

/// 累計一格內的像素。色彩以不透明度加權。
fn gather(sum: &mut [u32; 4], pixels: &[u8]) {
    for pixel in pixels.chunks_exact(4) {
        let alpha = u32::from(pixel[3]);
        for (sum, &level) in sum.iter_mut().zip(&pixel[..3]) {
            *sum += u32::from(level) * alpha;
        }
        sum[3] += alpha;
    }
}

fn average(sum: &[u32; 4], count: usize, pixel: &mut [u8]) {
    let level = |total: u32, count: u32| {
        let level = (total + count / 2).checked_div(count).unwrap_or(0);
        u8::try_from(level).unwrap_or(u8::MAX)
    };
    let alpha = sum[3];
    for (level_out, &total) in pixel.iter_mut().zip(&sum[..3]) {
        *level_out = level(total, alpha);
    }
    pixel[3] = level(alpha, u32::try_from(count).unwrap_or(u32::MAX));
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

/// 尺寸不得為零，也不得超過像素上限。
fn check_size([width, height]: [usize; 2]) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(Error::Malformed);
    }
    let area = width.checked_mul(height).ok_or(Error::Limit)?;
    if area > MAX_SOURCE_PIXELS {
        return Err(Error::Limit);
    }
    Ok(())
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
            _ => return Err(resolver.unsupported("直接寫在字典內的圖片軟遮罩")),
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
        return Err(resolver.unsupported("內嵌圖片的遮罩"));
    }
    let kind = if stencil(resolver, dict)? {
        Kind::Stencil
    } else {
        Kind::Color
    };
    let spec = ImageSpec::read(resolver, dict, resources, kind, None)?.measured(bytes)?;
    if spec.target_pixels()? > remaining_pixels {
        return Err(Error::Limit);
    }
    if spec.encoding == Encoding::Jpeg {
        let boundary = crate::jpeg::Boundary::Inline;
        let (asset, pixels) = spec.unpack_jpeg(resolver, bytes, boundary, remaining_pixels)?;
        return Ok((asset, pixels.consumed));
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
            || match field(dict, b"ColorSpace") {
                Some(Value::Name(name)) => is_device(name),
                // 採用 JPEG 2000 檔內的色彩，與資源無關。
                value => value.is_none(),
            };
        let local_mask = matches!(field(dict, b"Mask"), Some(Value::Ref(_)))
            || matches!(field(dict, b"SMask"), Some(Value::Ref(_)));
        Ok(Self {
            object: object.id,
            scope: (!fixed_color || local_mask).then_some(invocation),
            paint: is_stencil.then_some(fill.map(f64::to_bits)),
        })
    }
}

/// 載入圖片。第二項為假時，遮罩不存在或損壞，沒有套用。
pub(crate) fn load<'a>(
    resolver: &mut Resolver<'a>,
    object: &Object<'a>,
    resources: &Dict,
    paint: [f64; 3],
    remaining_pixels: usize,
) -> Result<(ImageAsset, bool)> {
    let dict = object.value.dict()?;
    let image_mask = stencil(resolver, dict)?;
    let kind = if image_mask {
        Kind::Stencil
    } else {
        Kind::Color
    };
    let (mut asset, broken_key) =
        load_plain(resolver, object, resources, (kind, paint), remaining_pixels)?;
    let remaining = remaining_pixels
        .checked_sub(asset.width * asset.height)
        .ok_or(Error::Limit)?;
    let partial = resolver.take_partial();
    let masked = tolerate(apply_mask(
        resolver, object, resources, &mut asset, kind, remaining,
    ))?;
    if masked.is_none() {
        // 遮罩本身的瑕疵已由呼叫端警告。
        resolver.take_partial();
        resolver.take_feature();
    }
    if partial {
        resolver.note_partial();
    }
    resolver.check_cancel()?;
    Ok((asset, masked.is_some() && !broken_key))
}

/// 圖片的大小與種類，不解碼。不是圖片，或沒有壓縮而無法由大小估計內容時為 `None`。
pub(crate) fn stored(resolver: &mut Resolver<'_>, id: ObjectRef) -> Result<Option<StoredImage>> {
    let object = resolver.dereference(id)?;
    let Ok(dict) = object.value.dict() else {
        return Ok(None);
    };
    let (Some(raw), Some(Value::Name(kind))) = (object.raw(), field(dict, b"Subtype")) else {
        return Ok(None);
    };
    if kind != b"Image" {
        return Ok(None);
    }
    let digest = |hash: &dyn Fn(&mut DefaultHasher)| {
        let mut hasher = DefaultHasher::new();
        hash(&mut hasher);
        hasher.finish()
    };
    let filters = lookup(resolver, dict, b"Filter", |value| match value {
        Value::Name(name) => Ok(vec![name.clone()]),
        value => value
            .array()?
            .iter()
            .map(|item| Ok(item.name()?.to_vec()))
            .collect(),
    })?;
    let is_compressed = filters
        .as_ref()
        .and_then(|names| names.last())
        .is_some_and(|name| {
            let names = [
                &b"FlateDecode"[..],
                b"DCTDecode",
                b"JPXDecode",
                b"JBIG2Decode",
                b"CCITTFaxDecode",
            ];
            names.contains(&name.as_slice())
        });
    if !is_compressed {
        return Ok(None);
    }
    let depth = lookup(resolver, dict, b"BitsPerComponent", Value::unsigned)?;
    let masks = [&b"SMask"[..], b"Mask", b"ImageMask"].map(|key| field(dict, key).is_some());
    Ok(Some(StoredImage {
        digest: digest(&|hasher| raw.hash(hasher)),
        kind: digest(&|hasher| (&filters, depth, masks).hash(hasher)),
        bytes: raw.len(),
    }))
}

/// 解碼圖片本身，不含 `SMask` 與 `Mask` 指定的圖片。第二項為真時，色鍵無效而沒有套用。
fn load_plain<'a>(
    resolver: &mut Resolver<'a>,
    object: &Object<'a>,
    resources: &Dict,
    (kind, paint): (Kind, [f64; 3]),
    available: usize,
) -> Result<(ImageAsset, bool)> {
    let dict = object.value.dict()?;
    if encoding(resolver, dict)? == Encoding::Jpx {
        return load_jpx(resolver, object, resources, kind, available);
    }
    let spec = ImageSpec::read(resolver, dict, resources, kind, None)?;
    let broken_key = spec.broken_key;
    let asset = spec.decode_object(resolver, object, kind, paint, available)?;
    Ok((asset, broken_key))
}

/// JPEG 2000 圖片。尺寸、位元數與色彩以檔內的記載為準，見 ADR-028。
fn load_jpx<'a>(
    resolver: &mut Resolver<'a>,
    object: &Object<'a>,
    resources: &Dict,
    kind: Kind,
    available: usize,
) -> Result<(ImageAsset, bool)> {
    let dict = object.value.dict()?;
    if matches!(kind, Kind::Stencil) {
        return Err(resolver.unsupported("JPEG 2000 的模板遮罩"));
    }
    let wanted = match field(dict, b"ColorSpace") {
        None | Some(Value::Null) => jpx::Wanted::File,
        Some(value) => match ColorSpace::parse(resolver, value, resources)? {
            ColorSpace::Indexed { .. } => jpx::Wanted::Indexed,
            ColorSpace::Device(Space::Rgb) | ColorSpace::Profile(Space::Rgb) => jpx::Wanted::Rgb,
            color => jpx::Wanted::Other(color.count()),
        },
    };
    let has_mask = matches!(field(dict, b"SMask"), Some(Value::Ref(_)));
    let opacity = match lookup(resolver, dict, b"SMaskInData", Value::unsigned)? {
        Some(1) if !has_mask => jpx::Opacity::Straight,
        Some(2) if !has_mask => jpx::Opacity::Premultiplied,
        _ => jpx::Opacity::Ignored,
    };
    let request = jpx::Request {
        wanted,
        opacity,
        edge: MAX_EDGE,
        pixels: MAX_SOURCE_PIXELS,
    };
    let picture = resolver.decode_jpx(object, &request)?;
    let native = Native {
        size: picture.size,
        bpc: if picture.depth > 8 { 16 } else { 8 },
        max: u16::MAX >> (16 - picture.depth),
        space: picture.space,
    };
    let spec = ImageSpec::read(resolver, dict, resources, kind, Some(&native))?;
    let [width, height] = spec.target()?;
    if width * height > available {
        return Err(Error::Limit);
    }
    let mut asset = spec.unpack(&picture.samples, resolver, kind, [0.; 3])?;
    asset.lossy = picture.is_lossy && picture.depth == 8 && wanted != jpx::Wanted::Indexed;
    drop(picture.samples);
    let scale = reduction(picture.size)?;
    for area in picture.missing {
        let [left, top, right, bottom] = area.map(|edge| edge.div_ceil(scale));
        for row in asset
            .rgba
            .chunks_exact_mut(width * 4)
            .take(bottom)
            .skip(top)
        {
            row[left * 4..right * 4].fill(255);
        }
    }
    if picture.is_partial {
        resolver.note_partial();
    }
    if let Some(opacity) = picture.opacity {
        let shape = [picture.size[0], picture.size[1]];
        if width * height + opacity.len() > available {
            return Err(Error::Limit);
        }
        let interpolation = interpolate(resolver, dict)?;
        attach(resolver, &mut asset, shape, opacity, interpolation)?;
    }
    Ok((asset, spec.broken_key))
}

/// 套用 `SMask` 或 `Mask` 指定的圖片。遮罩無法使用時不改變 `asset`。
fn apply_mask<'a>(
    resolver: &mut Resolver<'a>,
    object: &Object<'a>,
    resources: &Dict,
    asset: &mut ImageAsset,
    kind: Kind,
    remaining: usize,
) -> Result<()> {
    let Some((reference, mask_kind)) = mask(resolver, object.value.dict()?)? else {
        return Ok(());
    };
    let mask = resolver.dereference(reference)?;
    if matches!(kind, Kind::Stencil) || mask.id == object.id {
        return Err(Error::Malformed);
    }
    let mask_dict = mask.value.dict()?;
    if name(resolver, mask_dict, b"Subtype")?.as_deref() != Some(b"Image")
        || field(mask_dict, b"Mask").is_some()
        || field(mask_dict, b"SMask").is_some()
        || field(mask_dict, b"Matte").is_some()
        || matches!(mask_kind, Kind::Stencil) != stencil(resolver, mask_dict)?
    {
        return Err(Error::Unsupported);
    }
    let interpolation = interpolate(resolver, mask_dict)?;
    let (mask, _) = load_plain(resolver, &mask, resources, (mask_kind, [1.; 3]), remaining)?;
    let channel = if matches!(mask_kind, Kind::Stencil) {
        3
    } else {
        0
    };
    let pool = resolver.pool();
    let mut opacity = ManagedVec::new(&pool);
    opacity.reserve_total(mask.width.checked_mul(mask.height).ok_or(Error::Limit)?)?;
    for row in mask.rgba.chunks_exact(mask.width * 4) {
        resolver.check_cancel()?;
        for pixel in row.chunks_exact(4) {
            opacity.push(pixel[channel])?;
        }
    }
    let [width, height] = [mask.width, mask.height];
    drop(mask);
    attach(resolver, asset, [width, height], opacity, interpolation)
}

/// 加上不透明度。`opacity` 可以和圖片的尺寸不同。
fn attach(
    resolver: &Resolver<'_>,
    asset: &mut ImageAsset,
    [width, height]: [usize; 2],
    opacity: ManagedVec<u8>,
    interpolation: Interpolation,
) -> Result<()> {
    asset.opaque = false;
    asset.encoded = None;
    asset.decrypted = None;
    asset.mask_pixels = width.checked_mul(height).ok_or(Error::Limit)?;
    let pool = resolver.pool();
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
    Ok(())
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
                    copy_row(space, &source[..space.count()], &mut pixel);
                    let level = source.map(|v| f64::from(v) / 255.);
                    let [r, g, b] = space.rgb(level).map(byte);
                    assert_eq!(pixel, [r, g, b, 255]);
                }
            }
        }
    }
}
