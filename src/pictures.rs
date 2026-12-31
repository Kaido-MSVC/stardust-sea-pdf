//! 把點陣圖與頁面區域編碼成文件可用的圖片，相同內容只保留一份。

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::ErrorKind;
use std::sync::atomic::Ordering;

use jpeg_encoder::JpegColorType;
use stardust_sea_pdf_engine as engine;
use stardust_sea_pdf_engine::candidate::{Area, Failure, Image};
use stardust_sea_pdf_engine::content::{Event, Scene};
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::image::Placement;

use crate::jpg;
use crate::layout::figures::Region;
use crate::model::{Placement as Position, Rect};
use crate::output::{Picture, PictureFormat};
use crate::png::{Encoder, Format};

/// 一份文件內所有圖片檔的合計上限。
pub(crate) const MAX_TOTAL: usize = 512 << 20;
/// 單一區域輸出的邊長上限，超過時降低解析度。
const MAX_SIDE: f64 = 4000.;

/// 裁切時四周保留的透明像素，避免縮放時切到邊緣。
const MARGIN: usize = 3;
/// 相距超過此距離的內容分開輸出，單位為 pt。
const GAP: f64 = 18.;
/// 一個區域最多分成的圖片數。
const MAX_PARTS: usize = 16;

#[cfg(test)]
mod embedding;
mod forecast;

pub(crate) use forecast::Forecast;

/// 圖片無法產生的原因。
#[derive(Debug)]
pub(crate) enum Refusal {
    Cancelled,
    /// 超過圖片總量上限。
    Full,
    /// 含有無法繪製的內容，或單一圖形的工作量超過上限。
    Unsupported,
}

impl From<engine::Error> for Refusal {
    fn from(code: engine::Error) -> Self {
        match code {
            engine::Error::Cancelled => Self::Cancelled,
            _ => Self::Unsupported,
        }
    }
}

impl From<std::io::Error> for Refusal {
    fn from(_: std::io::Error) -> Self {
        // 只寫入記憶體，失敗的原因是尺寸無效。
        Self::Unsupported
    }
}

type Outcome<T> = Result<T, Refusal>;

/// 文件中的圖片。合計大小有上限，不占用處理頁面的緩衝區。
pub(crate) struct Store {
    /// 合計大小的上限。
    limit: usize,
    items: Vec<Picture>,
    known: HashMap<u64, Vec<usize>>,
    total: usize,
    /// 其中直接取自點陣圖的部分。
    copied: usize,
    /// 繪製時略過的內容數。
    skipped: usize,
}

impl Store {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            items: Vec::new(),
            known: HashMap::new(),
            total: 0,
            copied: 0,
            skipped: 0,
        }
    }

    fn add(&mut self, format: PictureFormat, mut data: Vec<u8>) -> Outcome<usize> {
        let mut hasher = DefaultHasher::new();
        data.hash(&mut hasher);
        let same = self.known.entry(hasher.finish()).or_default();
        if let Some(&index) = same.iter().find(|&&index| self.items[index].data == data) {
            return Ok(index);
        }
        let total = self.total.saturating_add(data.len());
        if total > self.limit {
            return Err(Refusal::Full);
        }
        data.shrink_to_fit();
        self.total = total;
        let index = self.items.len();
        same.push(index);
        self.items.push(Picture { format, data });
        Ok(index)
    }

    /// 加入直接取自點陣圖的圖片。
    fn copy(&mut self, format: PictureFormat, data: Vec<u8>) -> Outcome<usize> {
        let before = self.total;
        let index = self.add(format, data)?;
        self.copied += self.total - before;
        Ok(index)
    }

    /// 直接取自點陣圖的大小，以及所有圖片的大小。
    pub(crate) fn sizes(&self) -> [usize; 2] {
        [self.copied, self.total]
    }

    /// 取出上次之後略過的內容數。
    pub(crate) fn take_skipped(&mut self) -> usize {
        std::mem::take(&mut self.skipped)
    }

    pub(crate) fn finish(self) -> Vec<Picture> {
        self.items
    }
}

/// 逐列編碼，並讓完全透明的像素沿用相鄰的顏色。
///
/// Word 與 `LibreOffice` 縮放圖片時會混入透明像素的顏色，黑色會在邊緣留下灰邊。
struct Edges {
    encoder: Encoder,
    /// 上一列、目前這一列與下一列的原始像素，沒有時為空。
    rows: [Vec<u8>; 3],
    /// 各列是否有看得見的像素。
    inked: [bool; 3],
    /// 三列在同一欄的不透明度聯集。
    near: Vec<u8>,
    output: Vec<u8>,
}

impl Edges {
    fn new(size: [usize; 2]) -> std::io::Result<Self> {
        Ok(Self {
            encoder: Encoder::compact(size, Format::Rgba)?,
            rows: Default::default(),
            inked: [false; 3],
            near: Vec::new(),
            output: Vec::new(),
        })
    }

    fn row(&mut self, row: &[u8]) -> std::io::Result<()> {
        self.advance();
        self.rows[2].extend_from_slice(row);
        self.inked[2] = row.chunks_exact(4).any(|pixel| pixel[3] != 0);
        self.emit()
    }

    fn finish(mut self) -> std::io::Result<Vec<u8>> {
        self.advance();
        self.emit()?;
        let mut output = Vec::new();
        self.encoder.finish(&mut output)?;
        Ok(output)
    }

    fn advance(&mut self) {
        self.rows.rotate_left(1);
        self.rows[2].clear();
        self.inked.rotate_left(1);
        self.inked[2] = false;
    }

    fn emit(&mut self) -> std::io::Result<()> {
        let [_, current, _] = &self.rows;
        if current.is_empty() {
            return Ok(());
        }
        self.output.clear();
        if self.inked == [false; 3] {
            // 附近沒有內容，整列都是透明的白色。
            let pixels = std::iter::repeat_n([255, 255, 255, 0], current.len() / 4);
            self.output.extend(pixels.flatten());
            return self.encoder.row(&self.output);
        }
        self.output.extend_from_slice(current);
        self.near.clear();
        self.near.resize(current.len() / 4, 0);
        for row in &self.rows {
            for (near, pixel) in self.near.iter_mut().zip(row.chunks_exact(4)) {
                *near |= pixel[3];
            }
        }
        let mut left = 0;
        for (x, pixel) in self.output.chunks_exact_mut(4).enumerate() {
            let right = self.near.get(x + 1).copied().unwrap_or_default();
            if pixel[3] == 0 {
                let color = if left | self.near[x] | right == 0 {
                    [255; 3]
                } else {
                    beside(&self.rows, x)
                };
                pixel[..3].copy_from_slice(&color);
            }
            left = self.near[x];
        }
        self.encoder.row(&self.output)
    }
}

/// 逐一取出 RGBA 像素。
fn quads(row: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    row.chunks_exact(4)
        .map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]])
}

/// 不透明的圖片，以最小的無損格式寫出。
struct Plain {
    encoder: Encoder,
    format: Format,
    /// 調色盤的顏色與索引。
    indices: HashMap<[u8; 3], u8>,
    pixels: Vec<[u8; 4]>,
    output: Vec<u8>,
}

impl Plain {
    fn new(size: [usize; 2], format: Format) -> std::io::Result<Self> {
        let indices = match &format {
            Format::Indexed(colors) => colors.iter().copied().zip(0..=u8::MAX).collect(),
            _ => HashMap::new(),
        };
        Ok(Self {
            encoder: Encoder::compact(size, format.clone())?,
            format,
            indices,
            pixels: Vec::new(),
            output: Vec::new(),
        })
    }

    /// 加入一列 RGBA 像素。
    fn row(&mut self, row: &[u8]) -> std::io::Result<()> {
        let output = &mut self.output;
        output.clear();
        self.pixels.clear();
        self.pixels.extend(quads(row));
        let pixels = &self.pixels;
        match &self.format {
            Format::Mono => output.extend(pixels.chunks(8).map(|group| {
                let bits = group.iter().zip((0..8).rev());
                bits.fold(0, |byte, (pixel, bit)| byte | (pixel[0] & 1) << bit)
            })),
            Format::Gray => output.extend(pixels.iter().map(|pixel| pixel[0])),
            Format::Rgb => {
                output.extend(pixels.iter().flat_map(|&[r, g, b, _]| [r, g, b]));
            }
            Format::Rgba => output.extend_from_slice(row),
            Format::Indexed(_) => {
                let depth = self.format.depth();
                let mut last = ([0; 3], self.indices.get(&[0; 3]).copied().unwrap_or(0));
                let mut index = |&[r, g, b, _]: &[u8; 4]| {
                    if last.0 != [r, g, b] {
                        last = (
                            [r, g, b],
                            self.indices.get(&[r, g, b]).copied().unwrap_or(0),
                        );
                    }
                    last.1
                };
                output.extend(pixels.chunks(8 / depth).map(|group| {
                    let shifts = (0..8).step_by(depth).rev();
                    let bits = group.iter().zip(shifts);
                    bits.fold(0, |byte, (pixel, shift)| byte | index(pixel) << shift)
                }));
            }
        }
        self.encoder.row(output)
    }
}

/// 依內容選擇寫出方式。
enum Canvas {
    Plain(Plain),
    Clear(Edges),
}

impl Canvas {
    fn new(size: [usize; 2], format: Format) -> std::io::Result<Self> {
        Ok(match format {
            Format::Rgba => Self::Clear(Edges::new(size)?),
            format => Self::Plain(Plain::new(size, format)?),
        })
    }

    fn row(&mut self, row: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Plain(plain) => plain.row(row),
            Self::Clear(edges) => edges.row(row),
        }
    }

    /// 目前已寫出的壓縮資料。
    fn written(&self) -> usize {
        match self {
            Self::Plain(plain) => plain.encoder.written(),
            Self::Clear(edges) => edges.encoder.written(),
        }
    }

    fn finish(self) -> std::io::Result<Vec<u8>> {
        match self {
            Self::Plain(plain) => {
                let mut output = Vec::new();
                plain.encoder.finish(&mut output)?;
                Ok(output)
            }
            Self::Clear(edges) => edges.finish(),
        }
    }
}

/// 逐列加入 RGBA 像素，找出足以保存所有像素的格式。
struct Tones {
    /// 有不是完全不透明的像素。
    clear: u8,
    /// 三個分量不同。
    tinted: u8,
    /// 有黑白以外的亮度。
    middle: u8,
}

impl Tones {
    fn new() -> Self {
        Self {
            clear: 0,
            tinted: 0,
            middle: 0,
        }
    }

    fn row(&mut self, row: &[u8]) {
        for [r, g, b, a] in quads(row) {
            self.clear |= !a;
            self.tinted |= (r ^ g) | (g ^ b);
            // 只有 0 與 255 加一之後不超過 1。
            self.middle |= r.wrapping_add(1) & 0xfe;
        }
    }

    fn format(&self) -> Format {
        match self {
            Self { clear: 1.., .. } => Format::Rgba,
            Self { tinted: 1.., .. } => Format::Rgb,
            Self { middle: 1.., .. } => Format::Gray,
            _ => Format::Mono,
        }
    }
}

/// 依出現順序收集顏色，超過 256 色時停止。
#[derive(Default)]
struct Palette {
    colors: Vec<[u8; 3]>,
    known: HashSet<[u8; 3]>,
    last: Option<[u8; 3]>,
}

impl Palette {
    /// 顏色過多時為否。
    fn row(&mut self, row: &[u8]) -> bool {
        for [r, g, b, _] in quads(row) {
            let color = [r, g, b];
            if self.last != Some(color) {
                self.last = Some(color);
                if self.known.insert(color) {
                    if self.colors.len() == 256 {
                        return false;
                    }
                    self.colors.push(color);
                }
            }
        }
        true
    }
}

/// 周圍八個像素依不透明度加權的平均顏色，全部透明時為白色。
fn beside(rows: &[Vec<u8>; 3], x: usize) -> [u8; 3] {
    let (mut sums, mut total) = ([0_u32; 3], 0_u32);
    for row in rows {
        for column in x.saturating_sub(1)..=x + 1 {
            let Some(&[red, green, blue, alpha]) = row.get(column * 4..column * 4 + 4) else {
                continue;
            };
            let weight = u32::from(alpha);
            total += weight;
            for (sum, value) in sums.iter_mut().zip([red, green, blue]) {
                *sum += weight * u32::from(value);
            }
        }
    }
    sums.map(|sum| {
        let mean = (sum + total / 2).checked_div(total);
        mean.map_or(255, |value| u8::try_from(value).unwrap_or(u8::MAX))
    })
}

/// 一頁的繪製來源。
pub(crate) struct Source<'a, 'pdf> {
    pub(crate) pdf: &'a PdfDocument<'pdf>,
    pub(crate) input: &'pdf [u8],
    pub(crate) scene: &'a Scene,
    pub(crate) dpi: f64,
}

impl Source<'_, '_> {
    /// 取得區域的圖片與實際範圍。看不見任何內容時為空，相距較遠的內容分成多張。
    ///
    /// 第二個值表示內容經過重新繪製，不是原本的點陣圖。
    pub(crate) fn region(
        &self,
        region: &Region,
        store: &mut Store,
    ) -> Outcome<(Vec<(usize, Rect)>, bool)> {
        if region.bitmap {
            let event = region.events.first().map(|range| range.start);
            if let Some(Event::Image(placement)) = event.and_then(|i| self.scene.events.get(i)) {
                if let Some(picture) = self.bitmap(placement, region.bounds, store)? {
                    return Ok((vec![picture], false));
                }
            }
        }
        // 只畫出屬於這個區域的事件。群組的開頭必須保留；隱藏範圍含有遮罩與圖樣磚的內容，
        // 只在被引用時繪製，也必須完整保留。
        let mut hidden = 0;
        let mut skip: Vec<bool> = self
            .scene
            .events
            .iter()
            .enumerate()
            .map(|(index, event)| {
                if let Event::Hidden(end) = event {
                    hidden = hidden.max(*end);
                    return false;
                }
                index >= hidden && !matches!(event, Event::Group(_))
            })
            .collect();
        for range in &region.events {
            if let Some(events) = skip.get_mut(range.clone()) {
                events.fill(false);
            }
        }
        let (image, bounds) = self.draw(region.bounds, &skip)?;
        store.skipped += image.skipped();
        let [width, height] = image.size();
        let whole = [0, 0, width, height];
        let parts = match region.placement {
            // 標籤與行內位置以整個範圍為準。
            _ if !region.labels.is_empty() => vec![whole],
            Position::Inline => vec![whole],
            // 文字不繞排的圖片分開後，不影響其他內容。
            Position::Behind | Position::Front => {
                split(&Mask::new(&image), GAP / f64::from(bounds.width()))
            }
            Position::Flow | Position::Beside => {
                trim(&Mask::new(&image), whole).into_iter().collect()
            }
        };
        let mut pictures = Vec::with_capacity(parts.len());
        for part in parts {
            let part = [
                part[0].saturating_sub(MARGIN),
                part[1].saturating_sub(MARGIN),
                (part[2] + MARGIN).min(width),
                (part[3] + MARGIN).min(height),
            ];
            let index = self.encode(&image, part, store)?;
            pictures.push((index, inner(bounds, [width, height], part)));
        }
        Ok((pictures, !region.bitmap))
    }

    /// 將整頁內容畫成一張圖片。
    pub(crate) fn page(&self, bounds: Rect, store: &mut Store) -> Outcome<(usize, Rect)> {
        let (image, bounds) = self.draw(bounds, &[])?;
        store.skipped += image.skipped();
        let [width, height] = image.size();
        let index = self.encode(&image, [0, 0, width, height], store)?;
        Ok((index, bounds))
    }

    fn draw(&self, bounds: Rect, skip: &[bool]) -> Outcome<(Image, Rect)> {
        let side = f64::from(bounds.width().max(bounds.height()));
        let area = Area {
            bounds: [bounds.x0, bounds.y0, bounds.x1, bounds.y1].map(f64::from),
            dpi: self.dpi.min(MAX_SIDE * 72. / side.max(1.)),
            skip,
        };
        let (image, bounds) =
            self.pdf
                .render_area(self.scene, &area)
                .map_err(|failure| match failure {
                    Failure::Render { code, .. } | Failure::Size(code) => Refusal::from(code),
                    _ => Refusal::Unsupported,
                })?;
        Ok((image, rect(bounds)?))
    }

    fn encode(&self, image: &Image, part: [usize; 4], store: &mut Store) -> Outcome<usize> {
        let [left, top, right, bottom] = part;
        let opaque = (top..bottom).all(|y| {
            let alpha = image.alpha(y).into_iter().flatten().enumerate();
            let mut inside = alpha.filter(|(x, _)| (left..right).contains(x));
            inside.all(|(_, alpha)| alpha == 255)
        });
        let mut tones = Tones::new();
        if opaque {
            image
                .part(part, self.pdf.cancel_flag(), |row| {
                    tones.row(row);
                    Ok(())
                })
                .map_err(Refusal::from)?;
        } else {
            tones.clear = 1;
        }
        let mut encoder = Canvas::new([right - left, bottom - top], tones.format())?;
        image
            .part(part, self.pdf.cancel_flag(), |row| {
                encoder.row(row).map_err(|_| engine::Error::Render)
            })
            .map_err(Refusal::from)?;
        store.add(PictureFormat::Png, encoder.finish()?)
    }

    /// 直接取用點陣圖的像素。傾斜放置時為 `None`，改由區域繪製。
    fn bitmap(
        &self,
        placement: &Placement,
        visible: Rect,
        store: &mut Store,
    ) -> Outcome<Option<(usize, Rect)>> {
        let Some(view) = View::new(self.scene, placement)? else {
            return Ok(None);
        };
        let asset = &placement.asset;
        let crop = view.crop(visible);
        let whole = crop == [0, 0, view.size[0], view.size[1]];
        if whole && view.upright && placement.alpha >= 1. {
            if let Some(parts) = asset.jpeg_data(self.input).and_then(plain_jpeg) {
                let index = store.copy(PictureFormat::Jpeg, parts.concat())?;
                return Ok(Some((index, view.bounds)));
            }
        }
        let [left, top, right, bottom] = crop;
        if left >= right || top >= bottom {
            return Ok(None);
        }
        let pixels = asset.rgba();
        let alpha = placement.alpha.clamp(0., 1.);
        let line = |y: usize, buffer: &mut Vec<u8>| {
            buffer.clear();
            if view.upright && alpha >= 1. {
                let start = y * asset.width;
                let row = pixels.get((start + left) * 4..(start + right) * 4);
                buffer.extend_from_slice(row.ok_or(Refusal::Unsupported)?);
                return Ok(());
            }
            for x in left..right {
                let start = view.source(x, y, asset.width) * 4;
                let Some(&[r, g, b, a]) = pixels.get(start..start + 4) else {
                    return Err(Refusal::Unsupported);
                };
                buffer.extend([r, g, b, faded(a, alpha)]);
            }
            Ok(())
        };
        let mut buffer = Vec::with_capacity((right - left) * 4);
        let mut rows = |sink: &mut dyn FnMut(&[u8]) -> Outcome<bool>| {
            for y in top..bottom {
                if y % 64 == 0 && self.pdf.cancel_flag().load(Ordering::Relaxed) {
                    return Err(Refusal::Cancelled);
                }
                line(y, &mut buffer)?;
                if !sink(&buffer)? {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        let mut tones = Tones::new();
        rows(&mut |row| {
            tones.row(row);
            Ok(tones.clear == 0)
        })?;
        let mut format = tones.format();
        if format == Format::Rgb {
            let mut palette = Palette::default();
            if rows(&mut |row| Ok(palette.row(row)))? {
                format = Format::Indexed(palette.colors);
            }
        }
        let size = [right - left, bottom - top];
        // 有失真的來源另存 JPEG，只有在 PNG 較小時才用 PNG。
        let color = match format {
            Format::Gray => Some(JpegColorType::Luma),
            Format::Rgb => Some(JpegColorType::Ycbcr),
            _ => None,
        };
        let jpeg = color.filter(|_| asset.is_lossy()).map(|color| {
            let rows = jpg::Pixels::new(size, color, |y, buffer| {
                // 判斷格式時已經讀過每一列。
                line(top + y, buffer).expect("範圍內的列");
            });
            jpg::compact(rows, self.pdf.cancel_flag())
        });
        let jpeg = match jpeg.transpose() {
            Err(error) if error.kind() == ErrorKind::Interrupted => return Err(Refusal::Cancelled),
            jpeg => jpeg?,
        };
        let limit = jpeg.as_ref().map_or(usize::MAX, Vec::len);
        let mut encoder = Canvas::new(size, format)?;
        let finished = rows(&mut |row| {
            encoder.row(row)?;
            Ok(encoder.written() < limit)
        })?;
        let png = finished.then(|| encoder.finish()).transpose()?;
        let png = png.filter(|png| png.len() < limit);
        let index = match (png, jpeg) {
            (Some(png), _) => store.copy(PictureFormat::Png, png)?,
            (None, Some(jpeg)) => store.copy(PictureFormat::Jpeg, jpeg)?,
            (None, None) => return Err(Refusal::Unsupported),
        };
        Ok(Some((index, view.area(crop))))
    }
}

/// 像素範圍 `part` 在頁面上的位置。
fn inner(bounds: Rect, [width, height]: [usize; 2], part: [usize; 4]) -> Rect {
    let x = |index| bounds.x0 + bounds.width() * ratio(index, width);
    let y = |index| bounds.y0 + bounds.height() * ratio(index, height);
    Rect {
        x0: x(part[0]),
        y0: y(part[1]),
        // 沒有裁切的一側維持原本的座標。
        x1: if part[2] == width {
            bounds.x1
        } else {
            x(part[2])
        },
        y1: if part[3] == height {
            bounds.y1
        } else {
            y(part[3])
        },
    }
}

/// 每個像素的不透明度，供重複掃描。
struct Mask {
    alpha: Vec<u8>,
    size: [usize; 2],
}

impl Mask {
    fn new(image: &Image) -> Self {
        let size @ [width, height] = image.size();
        let mut alpha = Vec::with_capacity(width * height);
        for row in (0..height).filter_map(|y| image.alpha(y)) {
            alpha.extend(row);
        }
        Self { alpha, size }
    }

    /// 範圍內各列與各欄是否有看得見的像素。
    fn inked(&self, [left, top, right, bottom]: [usize; 4]) -> [Vec<bool>; 2] {
        let mut columns = vec![0; right - left];
        let lines = self.alpha.chunks_exact(self.size[0]);
        let rows = lines.take(bottom).skip(top).map(|line| {
            let line = &line[left..right];
            for (column, alpha) in columns.iter_mut().zip(line) {
                *column |= alpha;
            }
            line.iter().fold(0, |any, alpha| any | alpha) != 0
        });
        let rows = rows.collect();
        [
            rows,
            columns.into_iter().map(|column| column != 0).collect(),
        ]
    }
}

/// 縮小到有內容的範圍，沒有內容時為 `None`。
fn trim(mask: &Mask, area: [usize; 4]) -> Option<[usize; 4]> {
    let [rows, columns] = mask.inked(area);
    let ends = |line: &[bool]| {
        let first = line.iter().position(|&ink| ink)?;
        Some((first, line.iter().rposition(|&ink| ink)? + 1))
    };
    let (top, bottom) = ends(&rows)?;
    let (left, right) = ends(&columns)?;
    let [x, y, ..] = area;
    Some([x + left, y + top, x + right, y + bottom])
}

/// 依寬度達 `gap` 的空白帶分開，`gap` 是與圖片寬度的比例。面積沒有減少一半以上時不分開。
fn split(mask: &Mask, gap: f64) -> Vec<[usize; 4]> {
    let [width, height] = mask.size;
    let Some(whole) = trim(mask, [0, 0, width, height]) else {
        return Vec::new();
    };
    let area = |[left, top, right, bottom]: [usize; 4]| (right - left) * (bottom - top);
    let mut gap = pixels(gap, width).max(2 * MARGIN + 1);
    while gap < width.max(height) {
        let mut parts = Vec::new();
        cut(mask, whole, gap, &mut parts);
        if parts.len() <= MAX_PARTS {
            let total: usize = parts.iter().copied().map(area).sum();
            return if 2 * total <= area(whole) {
                parts
            } else {
                vec![whole]
            };
        }
        // 分得太細時只在更寬的空白處分開。
        gap *= 2;
    }
    vec![whole]
}

/// 先由上往下、再由左往右，在空白帶處遞迴分開。`area` 的四邊都有內容。
fn cut(mask: &Mask, area: [usize; 4], gap: usize, parts: &mut Vec<[usize; 4]>) {
    let [left, top, ..] = area;
    let [rows, columns] = mask.inked(area);
    for (axis, line, start) in [(1, rows, top), (0, columns, left)] {
        let pieces = runs(&line, gap);
        if pieces.len() < 2 {
            continue;
        }
        for (from, to) in pieces {
            // 已經太多，由呼叫端放寬條件。
            if parts.len() > MAX_PARTS {
                return;
            }
            let mut piece = area;
            piece[axis] = start + from;
            piece[axis + 2] = start + to;
            if let Some(piece) = trim(mask, piece) {
                cut(mask, piece, gap, parts);
            }
        }
        return;
    }
    parts.push(area);
}

/// 以連續 `gap` 個以上的空白分開的區段。
fn runs(line: &[bool], gap: usize) -> Vec<(usize, usize)> {
    let mut output: Vec<(usize, usize)> = Vec::new();
    for (index, _) in line.iter().enumerate().filter(|(_, ink)| **ink) {
        match output.last_mut() {
            Some((_, end)) if index - *end < gap => *end = index + 1,
            _ => output.push((index, index + 1)),
        }
    }
    output
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "結果限制於 0 至像素數"
)]
fn pixels(part: f64, count: usize) -> usize {
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    (part * f64::from(count)).clamp(0., f64::from(count)) as usize
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "乘積介於 0 至 255"
)]
fn faded(value: u8, alpha: f64) -> u8 {
    (f64::from(value) * alpha).round() as u8
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "先驗證有限，頁面座標遠小於 f32 範圍"
)]
fn rect([left, top, right, bottom]: [f64; 4]) -> Outcome<Rect> {
    if [left, top, right, bottom].iter().all(|v| v.is_finite()) {
        Ok(Rect::new(
            left as f32,
            top as f32,
            right as f32,
            bottom as f32,
        ))
    } else {
        Err(Refusal::Unsupported)
    }
}

/// 點陣圖在顯示畫面上的方向。像素列與行只能互換或反向。
struct View {
    bounds: Rect,
    /// 顯示方向的寬與高（像素）。
    size: [usize; 2],
    /// 像素不需移動。
    upright: bool,
    swapped: bool,
    flip: [bool; 2],
}

impl View {
    fn new(scene: &Scene, placement: &Placement) -> Outcome<Option<Self>> {
        let mut corners = [[0.; 2]; 4];
        for (output, corner) in corners.iter_mut().zip(placement.corners) {
            *output = scene.geometry.display(corner)?;
        }
        let [start, across, _, down] = corners;
        let u = [across[0] - start[0], across[1] - start[1]];
        let v = [down[0] - start[0], down[1] - start[1]];
        let flat = |main: f64, other: f64| main.abs() > 0. && other.abs() <= 0.002 * main.abs();
        let swapped = if flat(u[0], u[1]) && flat(v[1], v[0]) {
            false
        } else if flat(u[1], u[0]) && flat(v[0], v[1]) {
            true
        } else {
            return Ok(None);
        };
        // 顯示畫面上由左至右、由上至下對應的來源方向。
        let flip = if swapped {
            [v[0] < 0., u[1] < 0.]
        } else {
            [u[0] < 0., v[1] < 0.]
        };
        let (width, height) = (placement.asset.width, placement.asset.height);
        let xs = corners.map(|corner| corner[0]);
        let ys = corners.map(|corner| corner[1]);
        let bounds = rect([
            xs.into_iter().fold(f64::INFINITY, f64::min),
            ys.into_iter().fold(f64::INFINITY, f64::min),
            xs.into_iter().fold(f64::NEG_INFINITY, f64::max),
            ys.into_iter().fold(f64::NEG_INFINITY, f64::max),
        ])?;
        Ok(Some(Self {
            bounds,
            size: if swapped {
                [height, width]
            } else {
                [width, height]
            },
            upright: !swapped && flip == [false; 2],
            swapped,
            flip,
        }))
    }

    /// 顯示像素對應的來源像素編號。
    fn source(&self, x: usize, y: usize, width: usize) -> usize {
        let x = if self.flip[0] {
            self.size[0] - 1 - x
        } else {
            x
        };
        let y = if self.flip[1] {
            self.size[1] - 1 - y
        } else {
            y
        };
        let (column, row) = if self.swapped { (y, x) } else { (x, y) };
        row * width + column
    }

    /// 矩形裁切留下的像素 `[左, 上, 右, 下]`。
    fn crop(&self, visible: Rect) -> [usize; 4] {
        let (bounds, [width, height]) = (self.bounds, self.size);
        [
            pixel(visible.x0 - bounds.x0, bounds.width(), width),
            pixel(visible.y0 - bounds.y0, bounds.height(), height),
            width - pixel(bounds.x1 - visible.x1, bounds.width(), width),
            height - pixel(bounds.y1 - visible.y1, bounds.height(), height),
        ]
    }

    /// 裁切後的像素在頁面上的範圍。
    fn area(&self, [left, top, right, bottom]: [usize; 4]) -> Rect {
        let at = |index: usize, count: usize, start: f32, length: f32| {
            start + length * ratio(index, count)
        };
        let (b, [w, h]) = (self.bounds, self.size);
        Rect::new(
            at(left, w, b.x0, b.width()),
            at(top, h, b.y0, b.height()),
            at(right, w, b.x0, b.width()),
            at(bottom, h, b.y0, b.height()),
        )
    }
}

fn ratio(index: usize, count: usize) -> f32 {
    let value = |v: usize| u16::try_from(v).map_or(f32::from(u16::MAX), f32::from);
    value(index) / value(count).max(1.)
}

/// 距離邊緣 `distance` 處應裁去的像素數，向外取整以保留邊緣像素。
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "結果限制於 0 至像素數"
)]
fn pixel(distance: f32, length: f32, count: usize) -> usize {
    let part = (distance / length.max(f32::MIN_POSITIVE)).clamp(0., 1.);
    let count_value = u16::try_from(count).map_or(f32::from(u16::MAX), f32::from);
    // 容許座標捨入，避免完整的圖片被視為裁切。
    ((part * count_value + 0.02).floor() as usize).min(count)
}

/// 移除中繼資料後的 JPEG 片段，圖像資料不變。
///
/// 保留 JFIF 與 Adobe 標記，其餘 `APPn` 與註解可能含有拍攝位置或方向，一律移除。
/// 結構無法確認時為 `None`。
fn plain_jpeg(data: &[u8]) -> Option<Vec<&[u8]>> {
    if !data.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut parts = vec![&data[..2]];
    let mut at = 2;
    loop {
        let marker = *data.get(at + 1)?;
        if data[at] != 0xff {
            return None;
        }
        // 標記前可有多個填充位元組。
        if marker == 0xff {
            at += 1;
            continue;
        }
        if marker == 0xda {
            let end = data.windows(2).rposition(|pair| pair == [0xff, 0xd9])? + 2;
            parts.push(data.get(at..end)?);
            return Some(parts);
        }
        // 掃描之前不應出現沒有長度的標記。
        if matches!(marker, 0x00 | 0x01 | 0xd0..=0xd9) {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([*data.get(at + 2)?, *data.get(at + 3)?]));
        let end = at.checked_add(2 + length.max(2))?;
        let segment = data.get(at..end)?;
        if !matches!(marker, 0xe1..=0xed | 0xef | 0xfe) {
            parts.push(segment);
        }
        at = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: &[u8] =
        include_bytes!("../crates/stardust-sea-pdf-engine/tests/fixtures/p3-image/photo.jpg");

    #[test]
    fn jpeg_metadata_is_removed_and_the_image_is_kept() {
        let exif = [&[0xff, 0xe1, 0, 9][..], b"Exif\0GPS"].concat();
        let exif = &exif[..11];
        let comment = [0xff, 0xfe, 0, 5, b'm', b'e', b'!'];
        let tagged = [&PHOTO[..2], exif, &comment, &PHOTO[2..], b"trailing"].concat();
        let clean = plain_jpeg(&tagged).expect("有效的 JPEG").concat();
        assert_eq!(clean, plain_jpeg(PHOTO).expect("原始檔").concat());
        assert!(!clean.windows(4).any(|part| part == b"Exif"));
        for bad in [
            &b""[..],
            b"\xff\xd8",
            b"\xff\xd8\xff\xe1\xff\xff",
            b"GIF89a",
        ] {
            assert!(plain_jpeg(bad).is_none());
        }
    }
}
