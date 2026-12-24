//! 把點陣圖與頁面區域編碼成文件可用的圖片，相同內容只保留一份。

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::sync::atomic::Ordering;

use stardust_sea_pdf_engine::candidate::{Area, Failure};
use stardust_sea_pdf_engine::content::{Event, Scene};
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::image::Placement;
use stardust_sea_pdf_engine::{self as engine, Buffer};

use crate::layout::figures::Region;
use crate::model::{Picture, PictureFormat, Rect};
use crate::png::Encoder;

/// 一份文件內所有圖片檔的合計上限。
const MAX_TOTAL: usize = 96 << 20;
/// 單一區域輸出的邊長上限，超過時降低解析度。
const MAX_SIDE: f64 = 4000.;

/// 圖片無法產生的原因。
#[derive(Debug)]
pub(crate) enum Refusal {
    Cancelled,
    /// 超過圖片總量或文件緩衝區上限。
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
        // 只寫入記憶體，唯一的失敗原因是緩衝區上限。
        Self::Full
    }
}

type Outcome<T> = Result<T, Refusal>;

/// 文件中的圖片。編碼後的資料計入 PDF 的緩衝區上限，直到 [`Store::finish`]。
#[derive(Default)]
pub(crate) struct Store {
    items: Vec<(PictureFormat, Buffer)>,
    known: HashMap<u64, Vec<usize>>,
    total: usize,
}

impl Store {
    fn add(&mut self, format: PictureFormat, data: Buffer) -> Outcome<usize> {
        let mut hasher = DefaultHasher::new();
        data.hash(&mut hasher);
        let same = self.known.entry(hasher.finish()).or_default();
        if let Some(&index) = same.iter().find(|&&index| *self.items[index].1 == *data) {
            return Ok(index);
        }
        let total = self.total.saturating_add(data.len());
        if total > MAX_TOTAL {
            return Err(Refusal::Full);
        }
        self.total = total;
        let index = self.items.len();
        same.push(index);
        self.items.push((format, data));
        Ok(index)
    }

    pub(crate) fn finish(self) -> Vec<Picture> {
        let convert = |(format, data): (PictureFormat, Buffer)| Picture {
            format,
            data: data.into_vec(),
        };
        self.items.into_iter().map(convert).collect()
    }
}

/// 逐列編碼，並讓完全透明的像素沿用相鄰的顏色。
///
/// Word 與 `LibreOffice` 縮放圖片時會混入透明像素的顏色，黑色會在邊緣留下灰邊。
struct Edges {
    encoder: Encoder,
    /// 上一列、目前這一列與下一列的原始像素，沒有時為空。
    rows: [Vec<u8>; 3],
    output: Vec<u8>,
}

impl Edges {
    fn new(size: [usize; 2]) -> std::io::Result<Self> {
        Ok(Self {
            encoder: Encoder::compact(size)?,
            rows: Default::default(),
            output: Vec::new(),
        })
    }

    fn row(&mut self, row: &[u8]) -> std::io::Result<()> {
        self.advance();
        self.rows[2].extend_from_slice(row);
        self.emit()
    }

    fn finish(mut self, output: &mut Buffer) -> std::io::Result<()> {
        self.advance();
        self.emit()?;
        self.encoder.finish(output)
    }

    fn advance(&mut self) {
        self.rows.rotate_left(1);
        self.rows[2].clear();
    }

    fn emit(&mut self) -> std::io::Result<()> {
        let [_, current, _] = &self.rows;
        if current.is_empty() {
            return Ok(());
        }
        self.output.clone_from(current);
        for (x, pixel) in self.output.chunks_exact_mut(4).enumerate() {
            if pixel[3] == 0 {
                pixel[..3].copy_from_slice(&beside(&self.rows, x));
            }
        }
        self.encoder.row(&self.output)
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
    /// 取得區域的圖片與實際範圍。
    ///
    /// 第三個值表示內容經過重新繪製，不是原本的點陣圖。
    pub(crate) fn region(
        &self,
        region: &Region,
        store: &mut Store,
    ) -> Outcome<(usize, Rect, bool)> {
        if region.bitmap {
            let event = region.events.first().map(|range| range.start);
            if let Some(Event::Image(placement)) = event.and_then(|i| self.scene.events.get(i)) {
                if let Some((index, bounds)) = self.bitmap(placement, region.bounds, store)? {
                    return Ok((index, bounds, false));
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
        let (index, bounds) = self.draw(region.bounds, &skip, store)?;
        Ok((index, bounds, !region.bitmap))
    }

    /// 將整頁內容畫成一張圖片。
    pub(crate) fn page(&self, bounds: Rect, store: &mut Store) -> Outcome<(usize, Rect)> {
        self.draw(bounds, &[], store)
    }

    fn draw(&self, bounds: Rect, skip: &[bool], store: &mut Store) -> Outcome<(usize, Rect)> {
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
        let mut encoder = Edges::new(image.size())?;
        image
            .rows(self.pdf.cancel_flag(), |row| {
                encoder.row(row).map_err(|_| engine::Error::Render)
            })
            .map_err(Refusal::from)?;
        let mut data = self.pdf.buffer();
        encoder.finish(&mut data)?;
        let index = store.add(PictureFormat::Png, data)?;
        Ok((index, rect(bounds)?))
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
            if let Some(range) = asset.jpeg() {
                if let Some(parts) = self.input.get(range).and_then(plain_jpeg) {
                    let mut data = self.pdf.buffer();
                    for part in parts {
                        data.write_all(part)?;
                    }
                    let index = store.add(PictureFormat::Jpeg, data)?;
                    return Ok(Some((index, view.bounds)));
                }
            }
        }
        let [left, top, right, bottom] = crop;
        if left >= right || top >= bottom {
            return Ok(None);
        }
        let pixels = asset.rgba();
        let alpha = placement.alpha.clamp(0., 1.);
        let mut encoder = Edges::new([right - left, bottom - top])?;
        let mut row = Vec::with_capacity((right - left) * 4);
        for y in top..bottom {
            row.clear();
            for x in left..right {
                let start = view.source(x, y, asset.width) * 4;
                let Some(&[r, g, b, a]) = pixels.get(start..start + 4) else {
                    return Err(Refusal::Unsupported);
                };
                row.extend([r, g, b, faded(a, alpha)]);
            }
            encoder.row(&row)?;
            if y % 64 == 0 && self.pdf.cancel_flag().load(Ordering::Relaxed) {
                return Err(Refusal::Cancelled);
            }
        }
        let mut data = self.pdf.buffer();
        encoder.finish(&mut data)?;
        let index = store.add(PictureFormat::Png, data)?;
        Ok(Some((index, view.area(crop))))
    }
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
