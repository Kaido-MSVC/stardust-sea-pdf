//! 檢查 PDF 宣告與 JPEG 標記，並在解碼器配置前核算容量。
use std::sync::atomic::{AtomicBool, Ordering};

use super::Boundary;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    Malformed,
    Unsupported,
    Limit,
    Cancelled,
}

#[derive(Debug)]
pub(super) struct Plan {
    pub output: [usize; 2],
    pub channels: usize,
    pub reserve: usize,
    pub output_capacity: usize,
    pub consumed: usize,
    /// 沒有結束標記，解碼前須補上。
    pub is_open: bool,
}

fn mul(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_mul(b).ok_or(Error::Limit)
}

fn sum(values: &[usize]) -> Result<usize, Error> {
    values
        .iter()
        .try_fold(0usize, |acc, &n| acc.checked_add(n).ok_or(Error::Limit))
}

fn cancel_check(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    Ok(())
}

/// 影響色彩換算的附加資料上限。一般檔案各只有一段，不到 20 個位元組。
const MAX_METADATA: usize = 1 << 16;

/// 解碼器是否需要這個區段。附加資料中只有 JFIF 與 Adobe 標記影響色彩換算。
pub(super) fn is_needed(marker: u8, payload: &[u8]) -> bool {
    match marker {
        0xe0 => payload.starts_with(b"JFIF\0"),
        0xee => payload.starts_with(b"Adobe"),
        0xe1..=0xef | 0xfe => false,
        _ => true,
    }
}

struct Frame {
    width: usize,
    height: usize,
    progressive: bool,
    channels: usize,
    ids: [u8; 4],
    h: usize,
    v: usize,
    /// 每個 MCU 內，亮度以外各通道的區塊數。
    others: usize,
}

impl Frame {
    fn read(segment: &[u8], marker: u8) -> Result<Self, Error> {
        let [8, h0, h1, w0, w1, count, components @ ..] = segment else {
            return Err(Error::Unsupported);
        };
        let channels = usize::from(*count);
        if !matches!(channels, 1 | 3 | 4) || components.len() != 3 * channels {
            return Err(Error::Unsupported);
        }
        let mut ids = [0; 4];
        for (i, c) in components.chunks_exact(3).enumerate() {
            if ids[..i].contains(&c[0]) || c[2] > 3 {
                return Err(Error::Malformed);
            }
            ids[i] = c[0];
        }
        let sampling = components[1];
        if !matches!(sampling, 0x11 | 0x21 | 0x22)
            || (channels == 1 && sampling != 0x11)
            || components
                .chunks_exact(3)
                .enumerate()
                .skip(1)
                // CMYK 的黑版常與第一個通道同尺寸，其他色度通道不放大。
                .any(|(i, c)| c[1] != 0x11 && (i != 3 || c[1] != sampling))
        {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            width: usize::from(u16::from_be_bytes([*w0, *w1])),
            height: usize::from(u16::from_be_bytes([*h0, *h1])),
            progressive: marker == 0xc2,
            channels,
            ids,
            h: usize::from(sampling >> 4),
            v: usize::from(sampling & 15),
            others: (components.chunks_exact(3).skip(1))
                .map(|c| usize::from(c[1] >> 4) * usize::from(c[1] & 15))
                .sum(),
        })
    }

    fn plan(&self, metadata: usize) -> Result<Plan, Error> {
        let source = mul(self.width, self.height)?;
        if source == 0 {
            return Err(Error::Malformed);
        }
        if source > 36_000_000 {
            return Err(Error::Limit);
        }
        let size = [self.width, self.height];
        let d = crate::image::reduction(size).map_err(|_| Error::Limit)?;
        let output = size.map(|edge| edge.div_ceil(d));
        let row = mul(
            self.width.div_ceil(8 * self.h),
            self.h * self.v + self.others,
        )?;
        let blocks = mul(row, self.height.div_ceil(8 * self.v))?;
        let area = mul(output[0], output[1])?;
        let channels = self.channels;
        let plane_capacity = mul(blocks, (8 / d) * (8 / d))?;
        let output_bytes = mul(area, channels)?;
        let reserve = sum(&[
            if self.progressive {
                mul(128, blocks)?
            } else {
                0
            },
            mul(256, row)?,
            plane_capacity,
            output_bytes,
            mul(output[0], channels * self.h)?,
            jpeg_decoder::container_bytes(channels),
            metadata,
        ])?;
        Ok(Plan {
            output,
            channels,
            reserve,
            consumed: 0,
            is_open: false,
            output_capacity: if channels == 1 {
                plane_capacity
            } else {
                output_bytes
            },
        })
    }

    fn scan(&self, bytes: &[u8], bits: &mut [[u8; 64]; 4]) -> Result<(), Error> {
        let (&count, rest) = bytes.split_first().ok_or(Error::Malformed)?;
        let count = usize::from(count);
        if !(1..=self.channels).contains(&count) || rest.len() != 2 * count + 3 {
            return Err(Error::Malformed);
        }
        let [first, last, approx]: [u8; 3] =
            rest[2 * count..].try_into().map_err(|_| Error::Malformed)?;
        let (high, low) = (approx >> 4, approx & 15);
        if first > last
            || last >= 64
            || (!self.progressive && (first != 0 || last != 63 || approx != 0))
            || (self.progressive
                && ((first == 0 && last != 0)
                    || (first != 0 && count != 1)
                    || low > 13
                    || (high != 0 && high != low + 1)))
        {
            return Err(Error::Malformed);
        }
        let mut previous = None;
        for component in rest[..2 * count].chunks_exact(2) {
            let index = self.ids[..self.channels]
                .iter()
                .position(|&id| id == component[0])
                .ok_or(Error::Malformed)?;
            if previous.is_some_and(|prev| prev >= index)
                || (first > 0 && bits[index][0] == u8::MAX)
            {
                return Err(Error::Malformed);
            }
            previous = Some(index);
            for bit in &mut bits[index][usize::from(first)..=usize::from(last)] {
                if *bit != if high == 0 { u8::MAX } else { high } {
                    return Err(Error::Malformed);
                }
                *bit = low;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerContext {
    Headers,
    Entropy,
}

struct Input<'a> {
    bytes: &'a [u8],
    offset: usize,
    cancel: &'a AtomicBool,
}

impl<'a> Input<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = self.offset.checked_add(count).ok_or(Error::Limit)?;
        let slice = self.bytes.get(self.offset..end).ok_or(Error::Malformed)?;
        self.offset = end;
        Ok(slice)
    }

    fn byte(&mut self) -> Result<u8, Error> {
        if self.offset % 4096 == 0 {
            cancel_check(self.cancel)?;
        }
        Ok(self.take(1)?[0])
    }

    fn marker(&mut self, context: MarkerContext) -> Result<u8, Error> {
        loop {
            if self.byte()? != 0xff {
                if context == MarkerContext::Entropy {
                    continue;
                }
                return Err(Error::Malformed);
            }
            let mut marker = self.byte()?;
            while marker == 0xff {
                marker = self.byte()?;
            }
            if context == MarkerContext::Entropy && matches!(marker, 0 | 0xd0..=0xd7) {
                continue;
            }
            return Ok(marker);
        }
    }
}

/// Validate the supported 8-bit profiles before constructing Decoder.
pub(super) fn inspect(
    bytes: &[u8],
    dimensions: [usize; 2],
    cancel: &AtomicBool,
    boundary: Boundary,
) -> Result<Plan, Error> {
    let mut input = Input {
        bytes,
        offset: 0,
        cancel,
    };
    if input.take(2)? != [0xff, 0xd8] {
        return Err(Error::Malformed);
    }
    let mut metadata = 0;
    let mut frame: Option<Frame> = None;
    let mut bits = [[u8::MAX; 64]; 4];
    let mut context = MarkerContext::Headers;
    loop {
        cancel_check(cancel)?;
        let ended = input.marker(context);
        let scanned = context == MarkerContext::Entropy;
        context = MarkerContext::Headers;
        // 影像資料已開始而檔案在此結束時，保留能解出的部分。
        let is_open = boundary == Boundary::Exact
            && ended == Err(Error::Malformed)
            && scanned
            && input.offset == bytes.len();
        if is_open || ended == Ok(0xd9) {
            let frame = frame.ok_or(Error::Malformed)?;
            if bits[..frame.channels].iter().any(|b| b[0] == u8::MAX) {
                return Err(Error::Malformed);
            }
            let mut plan = frame.plan(metadata)?;
            // 結束標記之後的多餘位元組不影響圖片。
            plan.consumed = input.offset;
            plan.is_open = is_open;
            return Ok(plan);
        }
        let marker = ended?;
        if !matches!(marker, 0xc0..=0xc2 | 0xc4 | 0xda | 0xdb | 0xdd | 0xe0..=0xef | 0xfe) {
            return Err(Error::Unsupported);
        }
        let size = u16::from_be_bytes(input.take(2)?.try_into().map_err(|_| Error::Malformed)?);
        let payload = input.take(usize::from(size.checked_sub(2).ok_or(Error::Malformed)?))?;
        match marker {
            0xc0..=0xc2 => {
                if frame.is_some() {
                    return Err(Error::Malformed);
                }
                let parsed = Frame::read(payload, marker)?;
                if [parsed.width, parsed.height] != dimensions {
                    return Err(Error::Malformed);
                }
                parsed.plan(0)?;
                frame = Some(parsed);
            }
            0xda => {
                frame
                    .as_ref()
                    .ok_or(Error::Malformed)?
                    .scan(payload, &mut bits)?;
                context = MarkerContext::Entropy;
            }
            0xe0..=0xef | 0xfe => {
                if is_needed(marker, payload) {
                    metadata = sum(&[metadata, payload.len()])?;
                    if metadata > MAX_METADATA {
                        return Err(Error::Limit);
                    }
                }
                if marker == 0xe0 && payload.starts_with(b"AVI1\0") {
                    return Err(Error::Unsupported);
                }
            }
            _ => {}
        }
    }
}
