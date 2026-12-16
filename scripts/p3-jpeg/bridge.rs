//! 可供產品入口使用的 JPEG 預算與像素移交。
use std::io::{self, Read};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::buffers::{BufferPool, DecoderBudget, ManagedVec};
use crate::preflight;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DecodeError {
    Limit,
    Malformed,
    Unsupported,
    Cancelled,
    Allocation(&'static str),
}

pub(crate) struct Pixels {
    pub(crate) shape: [usize; 2],
    pub(crate) channels: usize,
    pub(crate) data: ManagedVec<u8>,
}

struct CheckedReader<'a> {
    remaining: &'a [u8],
    cancel: &'a AtomicBool,
}

impl Read for CheckedReader<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let chunk = output.len().min(4096);
        self.remaining.read(&mut output[..chunk])
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), DecodeError> {
    if cancel.load(Ordering::Relaxed) {
        Err(DecodeError::Cancelled)
    } else {
        Ok(())
    }
}

fn classify(error: jpeg_decoder::Error, cancel: &AtomicBool) -> DecodeError {
    match error {
        jpeg_decoder::Error::Allocation(site) => DecodeError::Allocation(site),
        jpeg_decoder::Error::Size => DecodeError::Limit,
        jpeg_decoder::Error::Unsupported(_) => DecodeError::Unsupported,
        jpeg_decoder::Error::Io(reason)
            if reason.kind() == io::ErrorKind::TimedOut && cancel.load(Ordering::Relaxed) =>
        {
            DecodeError::Cancelled
        }
        _ => DecodeError::Malformed,
    }
}

/// Decode a single placement. Page pixels are committed only with a validated result.
pub(crate) fn decode(
    bytes: &[u8],
    source: [usize; 2],
    channels: usize,
    cancel: &AtomicBool,
    pool: &Rc<BufferPool>,
    page_pixels: &mut usize,
) -> Result<Pixels, DecodeError> {
    const PAGE_PIXELS: usize = 24_000_000;
    const JPEG_BYTES: usize = 64 << 20;
    check_cancel(cancel)?;
    if bytes.len() > JPEG_BYTES {
        return Err(DecodeError::Limit);
    }
    let plan = preflight::inspect(bytes, source, cancel).map_err(|reason| match reason {
        preflight::Error::Limit => DecodeError::Limit,
        preflight::Error::Cancelled => DecodeError::Cancelled,
        preflight::Error::Malformed => DecodeError::Malformed,
        preflight::Error::Unsupported => DecodeError::Unsupported,
    })?;
    if plan.channels != channels {
        return Err(DecodeError::Malformed);
    }
    let [w, h] = plan.output;
    let area = w.checked_mul(h).ok_or(DecodeError::Limit)?;
    let expected = area.checked_mul(channels).ok_or(DecodeError::Limit)?;
    let total = page_pixels
        .checked_add(area)
        .filter(|&n| n <= PAGE_PIXELS)
        .ok_or(DecodeError::Limit)?;
    // The file buffer holds the encoded input while codec storage is live.
    let reservation = plan
        .reserve
        .checked_add(bytes.len())
        .ok_or(DecodeError::Limit)?;
    let lease = DecoderBudget::reserve(pool, reservation).map_err(|_| DecodeError::Limit)?;
    let decoded = {
        check_cancel(cancel)?;
        let mut decoder = jpeg_decoder::Decoder::new(CheckedReader {
            remaining: bytes,
            cancel,
        });
        decoder.read_info().map_err(|e| classify(e, cancel))?;
        check_cancel(cancel)?;
        let info = decoder.info().ok_or(DecodeError::Malformed)?;
        if [usize::from(info.width), usize::from(info.height)] != source
            || info.pixel_format.pixel_bytes() != channels
        {
            return Err(DecodeError::Malformed);
        }
        let w = u16::try_from(w).map_err(|_| DecodeError::Limit)?;
        let h = u16::try_from(h).map_err(|_| DecodeError::Limit)?;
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
            return Err(DecodeError::Malformed);
        }
        check_cancel(cancel)?;
        decoder.set_max_decoding_buffer_size(expected);
        decoder.decode().map_err(|e| classify(e, cancel))?
    };
    check_cancel(cancel)?;
    if decoded.len() != expected || decoded.capacity() > plan.output_capacity {
        return Err(DecodeError::Limit);
    }
    let data = lease.into_pixels(decoded).map_err(|_| DecodeError::Limit)?;
    check_cancel(cancel)?;
    *page_pixels = total;
    Ok(Pixels {
        shape: plan.output,
        channels,
        data,
    })
}
