//! 可供產品入口使用的 JPEG 預算與像素移交。
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::buffers::{Lease, ManagedVec};
use crate::syntax::resolver::Resolver;
use crate::{Error, Result};

mod preflight;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Boundary {
    Exact,
    Inline,
}

pub(crate) struct Pixels {
    pub(crate) shape: [usize; 2],
    pub(crate) consumed: usize,
    /// 資料在影像中途結束，缺少的部分由解碼器填補。
    pub(crate) is_partial: bool,
    pub(crate) data: ManagedVec<u8>,
}

/// 補在中斷的影像資料之後。解碼器在標記之後的取樣視為零。
const END: &[u8] = &[0xff, 0xd9];

/// 解碼時略過描述檔、相片資訊與註解，避免解碼器保存這些資料。
struct CheckedReader<'a> {
    remaining: &'a [u8],
    /// `remaining` 開頭已確認可以交出的位元組數。
    ready: usize,
    /// `remaining` 讀完後接著提供的內容。
    after: &'static [u8],
    cancel: &'a AtomicBool,
}

impl CheckedReader<'_> {
    /// 找出下一段可以交出的資料。標記已由 `preflight` 檢查，無法解讀時原樣交出。
    fn advance(&mut self) {
        while self.ready == 0 && !self.remaining.is_empty() {
            let whole = self.remaining.len();
            let (length, is_needed) = segment(self.remaining).unwrap_or((whole, true));
            if is_needed {
                self.ready = length.min(whole);
            } else {
                self.remaining = self.remaining.get(length..).unwrap_or_default();
            }
        }
    }
}

/// 開頭一個標記區段的長度，包含之後的影像資料，以及解碼器是否需要這一段。
fn segment(bytes: &[u8]) -> Option<(usize, bool)> {
    let fill = bytes.iter().take_while(|&&byte| byte == 0xff).count();
    let marker = *bytes.get(fill).filter(|_| fill > 0)?;
    let start = fill + 1;
    if matches!(marker, 0x01 | 0xd0..=0xd9) {
        return Some((start, true));
    }
    let length = bytes.get(start..start + 2)?.try_into().ok()?;
    let end = start + usize::from(u16::from_be_bytes(length));
    let payload = bytes.get(start + 2..end)?;
    if marker != 0xda {
        return Some((end, preflight::is_needed(marker, payload)));
    }
    let data = &bytes[end..];
    let next = data
        .windows(2)
        .position(|pair| pair[0] == 0xff && !matches!(pair[1], 0 | 0xd0..=0xd7 | 0xff));
    Some((end + next.unwrap_or(data.len()), true))
}

impl Read for CheckedReader<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.advance();
        if self.remaining.is_empty() {
            return self.after.read(output);
        }
        let chunk = output.len().min(4096).min(self.ready);
        let count = self.remaining.read(&mut output[..chunk])?;
        self.ready -= count;
        Ok(count)
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn classify(error: jpeg_decoder::Error, cancel: &AtomicBool) -> Error {
    match error {
        jpeg_decoder::Error::Allocation(site) => Error::Allocation(site),
        jpeg_decoder::Error::Size => Error::Limit,
        jpeg_decoder::Error::Unsupported(_) => Error::Unsupported,
        jpeg_decoder::Error::Io(reason)
            if reason.kind() == io::ErrorKind::TimedOut && cancel.load(Ordering::Relaxed) =>
        {
            Error::Cancelled
        }
        _ => Error::Malformed,
    }
}

/// JPEG 檔本身記載的寬與高。找不到影像標頭時為 `None`。
pub(crate) fn dimensions(bytes: &[u8]) -> Option<[usize; 2]> {
    let mut rest = bytes.strip_prefix(&[0xff, 0xd8])?;
    loop {
        rest = rest.strip_prefix(&[0xff])?;
        while let [0xff, tail @ ..] = rest {
            rest = tail;
        }
        let [marker, a, b, tail @ ..] = rest else {
            return None;
        };
        match marker {
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                let [_, h0, h1, w0, w1, ..] = *tail else {
                    return None;
                };
                let [w, h] = [[w0, w1], [h0, h1]].map(u16::from_be_bytes);
                return Some([w, h].map(usize::from));
            }
            0xd8..=0xda => return None,
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes([*a, *b]));
        rest = tail.get(length.checked_sub(2)?..)?;
    }
}

/// 解碼 Image `XObject` 的完整串流，或內嵌圖從 SOI 到 EOI 的前綴。
pub(crate) fn decode(
    bytes: &[u8],
    source: [usize; 2],
    channels: usize,
    resolver: &mut Resolver<'_>,
    boundary: Boundary,
    available_pixels: usize,
) -> Result<Pixels> {
    let cancel = resolver.cancel_flag();
    check_cancel(cancel)?;
    let limit = resolver.stream_limit();
    if boundary == Boundary::Exact && bytes.len() > limit {
        return Err(Error::Limit);
    }
    let bytes = &bytes[..bytes.len().min(limit)];
    let plan =
        preflight::inspect(bytes, source, cancel, boundary).map_err(|reason| match reason {
            preflight::Error::Limit => Error::Limit,
            preflight::Error::Cancelled => Error::Cancelled,
            preflight::Error::Malformed => Error::Malformed,
            preflight::Error::Unsupported => Error::Unsupported,
        })?;
    if plan.channels != channels {
        return Err(Error::Malformed);
    }
    let [w, h] = plan.output;
    let area = w.checked_mul(h).ok_or(Error::Limit)?;
    let expected = area.checked_mul(channels).ok_or(Error::Limit)?;
    if area > available_pixels {
        return Err(Error::Limit);
    }
    resolver.charge_image(plan.consumed, expected)?;
    let encoded = bytes.get(..plan.consumed).ok_or(Error::Malformed)?;
    let reservation = plan
        .reserve
        .checked_add(encoded.len())
        .ok_or(Error::Limit)?;
    let lease = Lease::reserve(&resolver.pool(), reservation)?;
    let mut decoded = {
        check_cancel(cancel)?;
        let mut decoder = jpeg_decoder::Decoder::new(CheckedReader {
            remaining: encoded,
            ready: 0,
            after: if plan.is_open { END } else { &[] },
            cancel,
        });
        decoder.read_info().map_err(|e| classify(e, cancel))?;
        check_cancel(cancel)?;
        let info = decoder.info().ok_or(Error::Malformed)?;
        if [usize::from(info.width), usize::from(info.height)] != source
            || info.pixel_format.pixel_bytes() != channels
        {
            return Err(Error::Malformed);
        }
        let w = u16::try_from(w).map_err(|_| Error::Limit)?;
        let h = u16::try_from(h).map_err(|_| Error::Limit)?;
        let request = if source[0] >= source[1] {
            (w, u16::MAX)
        } else {
            (u16::MAX, h)
        };
        if decoder
            .scale(request.0, request.1)
            .map_err(|e| classify(e, cancel))?
            != (w, h)
        {
            return Err(Error::Malformed);
        }
        check_cancel(cancel)?;
        decoder.set_max_decoding_buffer_size(expected);
        decoder.decode().map_err(|e| classify(e, cancel))?
    };
    check_cancel(cancel)?;
    if decoded.len() != expected {
        return Err(Error::Malformed);
    }
    if decoded.capacity() > plan.output_capacity {
        return Err(Error::Limit);
    }
    if channels == 4 {
        // 解碼器一律交出反相的 CMYK，還原成 PDF 定義的樣本值，再由 `Decode` 決定方向。
        for row in decoded.chunks_mut(w * 4) {
            check_cancel(cancel)?;
            for sample in row {
                *sample = 255 - *sample;
            }
        }
    }
    let data = lease.into_pixels(decoded)?;
    check_cancel(cancel)?;
    Ok(Pixels {
        shape: plan.output,
        consumed: plan.consumed,
        is_partial: plan.is_open,
        data,
    })
}
