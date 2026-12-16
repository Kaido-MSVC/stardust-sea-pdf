//! This crate contains a JPEG decoder.
//!
//! # Examples
//!
//! ```
//! use jpeg_decoder::Decoder;
//! use std::fs::File;
//! use std::io::BufReader;
//!
//! let file = File::open("tests/reftest/images/extraneous-data.jpg").expect("failed to open file");
//! let mut decoder = Decoder::new(BufReader::new(file));
//! let pixels = decoder.decode().expect("failed to decode image");
//! let metadata = decoder.info().unwrap();
//! ```
//!
//! Get metadata from a file without decoding it:
//!
//! ```
//! use jpeg_decoder::Decoder;
//! use std::fs::File;
//! use std::io::BufReader;
//!
//! let file = File::open("tests/reftest/images/extraneous-data.jpg").expect("failed to open file");
//! let mut decoder = Decoder::new(BufReader::new(file));
//! decoder.read_info().expect("failed to read metadata");
//! let metadata = decoder.info().unwrap();
//! ```

#![deny(missing_docs)]
#![deny(unsafe_code)]
#![forbid(unsafe_code)]

#[cfg(any(
    not(feature = "platform_independent"),
    feature = "rayon",
    feature = "nightly_aarch64_neon"
))]
compile_error!("Stardust Sea PDF requires platform_independent");

extern crate alloc;
extern crate core;

#[cfg(feature = "rayon")]
extern crate rayon;

pub use decoder::{ColorTransform, Decoder, ImageInfo, PixelFormat};
pub use error::{Error, UnsupportedFeature};
pub use parser::CodingProcess;

use std::io;

#[cfg(not(feature = "platform_independent"))]
mod arch;
mod decoder;
mod error;
mod huffman;
mod idct;
mod marker;
mod parser;
mod upsampler;
mod worker;

fn read_u8<R: io::Read>(reader: &mut R) -> io::Result<u8> {
    let mut buf = [0];
    reader.read_exact(&mut buf)?;
    Ok(buf[0])
}

fn read_u16_from_be<R: io::Read>(reader: &mut R) -> io::Result<u16> {
    let mut buf = [0, 0];
    reader.read_exact(&mut buf)?;
    Ok(u16::from_be_bytes(buf))
}
#[cfg(feature = "allocation-probe")]
std::thread_local! {
    static FAIL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Configure reservation fault injection for this thread in tests.
#[cfg(feature = "allocation-probe")]
pub fn inject(site: usize) {
    FAIL.with(|fail| fail.set(site));
}

fn product(dims: &[usize]) -> error::Result<usize> {
    dims.iter()
        .try_fold(1usize, |n, &d| n.checked_mul(d).ok_or(Error::Size))
}

fn reserve<T>(v: &mut Vec<T>, _id: usize, site: &'static str, n: usize) -> error::Result<()> {
    #[cfg(feature = "allocation-probe")]
    let request = if FAIL.with(|fail| fail.get()) == _id {
        usize::MAX
    } else {
        n
    };
    #[cfg(not(feature = "allocation-probe"))]
    let request = n;
    v.try_reserve_exact(request)
        .map_err(|_| Error::Allocation(site))
}

fn buffer<T: Default + Copy>(
    id: usize,
    site: &'static str,
    dims: &[usize],
) -> error::Result<Vec<T>> {
    let n = product(dims)?;
    if product(&[n, std::mem::size_of::<T>()])? > isize::MAX as usize {
        return Err(Error::Size);
    }
    let mut v = Vec::new();
    if n != 0 {
        reserve(&mut v, id, site, n)?;
    }
    if v.capacity() != n {
        return Err(Error::Size);
    }
    v.resize(n, T::default());
    Ok(v)
}

fn copy_row(
    id: usize,
    site: &'static str,
    src: &[i16],
    offset: usize,
    len: usize,
) -> error::Result<Vec<i16>> {
    let end = offset.checked_add(len).ok_or(Error::Size)?;
    let slice = src.get(offset..end).ok_or(Error::Size)?;
    let mut row = buffer(id, site, &[len])?;
    row.copy_from_slice(slice);
    Ok(row)
}

fn vector<T>(id: usize, site: &'static str, n: usize) -> error::Result<Vec<T>> {
    let mut v = Vec::new();
    if n != 0 {
        reserve(&mut v, id, site, n)?;
    }
    if v.capacity() != n {
        return Err(Error::Size);
    }
    Ok(v)
}

fn items<T>(
    id: usize,
    site: &'static str,
    items: impl ExactSizeIterator<Item = T>,
) -> error::Result<Vec<T>> {
    let mut v = vector(id, site, items.len())?;
    for item in items {
        v.push(item);
    }
    Ok(v)
}

/// Conservative simultaneous JPEG container capacity, excluding pixel and metadata payloads.
pub const fn container_bytes(channels: usize) -> usize {
    use core::mem::size_of;
    channels
        * (3 * size_of::<parser::Component>()
            + 3 * size_of::<usize>()
            + 9 * size_of::<Vec<u8>>()
            + upsampler::UPSAMPLER_COMPONENT_BYTES)
}

/// Maximum number and capacity of ICC segment descriptors.
pub const fn icc_descriptor_bytes() -> usize {
    254 * core::mem::size_of::<parser::IccChunk>()
}
