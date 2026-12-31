//! 頁面疊在白底上，編碼為 baseline JPEG。
//!
//! 編碼器逐列向畫布取像素，只保留一排區塊，不另外建立整頁的 RGB。

use std::cell::RefCell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use jpeg_encoder::{
    Density, Encoder, EncodingError, ImageBuffer, JpegColorType, SamplingFactor, rgb_to_ycbcr,
};
use stardust_sea_pdf_engine::candidate::{Dpi, Image};

/// 單頁編碼後的上限。4096×4096 的 RGB 原始像素為 48 MiB。
const MAX_BYTES: usize = 64 << 20;

/// JPEG 品質，1 至 100。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quality(u8);

impl Quality {
    /// 超出 1 至 100 時為 `None`。
    #[must_use]
    pub fn new(value: u8) -> Option<Self> {
        (1..=100).contains(&value).then_some(Self(value))
    }

    /// 高品質保留完整色度，其餘採 4:2:0。
    fn sampling(self) -> SamplingFactor {
        if self.0 >= 90 {
            SamplingFactor::R_4_4_4
        } else {
            SamplingFactor::R_4_2_0
        }
    }
}

impl Default for Quality {
    fn default() -> Self {
        Self(90)
    }
}

struct Rows<'a> {
    image: &'a Image,
    size: [u16; 2],
}

impl ImageBuffer for Rows<'_> {
    fn get_jpeg_color_type(&self) -> JpegColorType {
        JpegColorType::Ycbcr
    }

    fn width(&self) -> u16 {
        self.size[0]
    }

    fn height(&self) -> u16 {
        self.size[1]
    }

    fn fill_buffers(&self, y: u16, buffers: &mut [Vec<u8>; 4]) {
        let row = self
            .image
            .over_white(usize::from(y))
            .expect("編碼器只要求高度以內的列");
        let [luma, blue, red, _] = buffers;
        for [r, g, b] in row {
            let (y, cb, cr) = rgb_to_ycbcr(r, g, b);
            luma.push(y);
            blue.push(cb);
            red.push(cr);
        }
    }
}

/// 逐列取得的 RGBA 像素，忽略不透明度。
pub(crate) struct Pixels<F> {
    size: [usize; 2],
    color: JpegColorType,
    /// 以指定列的像素取代緩衝區的內容。
    line: F,
    buffer: RefCell<Vec<u8>>,
}

impl<F: Fn(usize, &mut Vec<u8>)> Pixels<F> {
    /// `color` 為灰階時只取紅色分量，否則轉成 `YCbCr`。
    pub(crate) fn new(size: [usize; 2], color: JpegColorType, line: F) -> Self {
        Self {
            size,
            color,
            line,
            buffer: RefCell::default(),
        }
    }
}

impl<F: Fn(usize, &mut Vec<u8>)> ImageBuffer for Pixels<F> {
    fn get_jpeg_color_type(&self) -> JpegColorType {
        self.color
    }

    fn width(&self) -> u16 {
        u16::try_from(self.size[0]).unwrap_or(0)
    }

    fn height(&self) -> u16 {
        u16::try_from(self.size[1]).unwrap_or(0)
    }

    fn fill_buffers(&self, y: u16, buffers: &mut [Vec<u8>; 4]) {
        let mut row = self.buffer.borrow_mut();
        (self.line)(y.into(), &mut row);
        let pixels = row.chunks_exact(4);
        let [luma, blue, red, _] = buffers;
        if self.color == JpegColorType::Luma {
            luma.extend(pixels.map(|pixel| pixel[0]));
            return;
        }
        for pixel in pixels {
            let (y, cb, cr) = rgb_to_ycbcr(pixel[0], pixel[1], pixel[2]);
            luma.push(y);
            blue.push(cb);
            red.push(cr);
        }
    }
}

/// 以預設品質編碼嵌入文件的圖片，不縮減色度。
///
/// # Errors
///
/// 取消或尺寸無效。取消時種類為 [`io::ErrorKind::Interrupted`]。
pub(crate) fn compact(pixels: impl ImageBuffer, cancel: &AtomicBool) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let out = Bounded {
        out: &mut output,
        left: usize::MAX,
        cancel,
    };
    let mut encoder = Encoder::new(out, Quality::default().0);
    encoder.set_sampling_factor(SamplingFactor::R_4_4_4);
    encode(encoder, pixels, cancel)?;
    Ok(output)
}

fn encode<W: Write>(
    encoder: Encoder<Bounded<'_, W>>,
    pixels: impl ImageBuffer,
    cancel: &AtomicBool,
) -> io::Result<()> {
    let result = encoder.encode_image(pixels);
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "已取消"));
    }
    result.map_err(|error| match error {
        EncodingError::IoError(error) => error,
        other => io::Error::other(other.to_string()),
    })
}

/// 限制輸出長度，並在每次寫出時檢查取消。
struct Bounded<'a, W> {
    out: W,
    left: usize,
    cancel: &'a AtomicBool,
}

impl<W: Write> Write for Bounded<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            // 不用 `Interrupted`：`write_all` 會把它當成重試。
            return Err(io::Error::other("已取消"));
        }
        self.left = self
            .left
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::FileTooLarge, "JPG 超過大小上限"))?;
        self.out.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// 將一頁編碼並寫出。`dpi` 記入檔案，圖片已降低解析度時改記 [`Image::reduced_dpi`]。
///
/// # Errors
///
/// 取消、超過大小上限或寫入失敗。取消時種類為 [`io::ErrorKind::Interrupted`]。
pub(crate) fn write(
    image: &Image,
    dpi: Dpi,
    quality: Quality,
    cancel: &AtomicBool,
    out: impl Write,
) -> io::Result<()> {
    write_bounded(image, dpi, quality, MAX_BYTES, cancel, out)
}

pub(crate) fn write_bounded(
    image: &Image,
    dpi: Dpi,
    quality: Quality,
    limit: usize,
    cancel: &AtomicBool,
    out: impl Write,
) -> io::Result<()> {
    let [width, height] = image.size().map(u16::try_from);
    let invalid = |_| io::Error::new(io::ErrorKind::InvalidInput, "圖片尺寸無效");
    let rows = Rows {
        image,
        size: [width.map_err(invalid)?, height.map_err(invalid)?],
    };
    let mut encoder = Encoder::new(
        Bounded {
            out,
            left: limit,
            cancel,
        },
        quality.0,
    );
    encoder.set_sampling_factor(quality.sampling());
    let density = image.reduced_dpi().unwrap_or(dpi.value());
    encoder.set_density(Density::Inch {
        x: density,
        y: density,
    });
    encode(encoder, rows, cancel)
}
