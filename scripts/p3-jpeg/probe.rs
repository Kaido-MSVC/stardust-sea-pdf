//! 固定合成 JPEG 的同步工作及預算歸還驗證。
#![forbid(unsafe_code)]
use jpeg_decoder::{Decoder, snapshot};
use std::cell::Cell;
use std::io::{self, Read};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Normal,
    Before,
    During,
    Last,
    Truncated,
    Invalid,
    ShortBudget,
}

struct Input<'a> {
    bytes: &'a [u8],
    stop: usize,
    mode: Mode,
    cancelled: &'a Cell<Option<Instant>>,
}
impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.mode == Mode::During && self.bytes.len() <= self.stop {
            self.cancelled.set(Some(Instant::now()));
        }
        if self.cancelled.get().is_some() {
            return Err(io::Error::other("cancel"));
        }
        let n = buf.len().min(4096);
        let read = self.bytes.read(&mut buf[..n])?;
        if read > 0 && self.mode == Mode::Last && self.bytes.is_empty() {
            self.cancelled.set(Some(Instant::now()));
        }
        Ok(read)
    }
}

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    width: usize,
    height: usize,
    sampling: (usize, usize),
    channels: usize,
    progressive: bool,
}

struct Lease<'a>(&'a Cell<usize>);
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        assert_eq!(snapshot()[..2], [0, 0]);
        assert!(self.0.replace(0) > 0);
    }
}

fn run(case: Case, mode: Mode, bytes: &[u8], live: &Cell<usize>) {
    let Case {
        width,
        height,
        sampling: (h, v),
        channels,
        progressive,
        name,
    } = case;
    assert!(width * height <= 36_000_000);
    let d = [1, 2, 4, 8]
        .into_iter()
        .find(|&d| width.max(height).div_ceil(d) <= 3000)
        .expect("IDCT");
    let (x, y) = (width.div_ceil(d), height.div_ceil(d));
    assert!(x * y <= 24_000_000);
    let blocks_per_row = width.div_ceil(8 * h) * (h * v + channels - 1);
    let blocks = blocks_per_row * height.div_ceil(8 * v);
    let coeff = if progressive { blocks * 128 } else { 0 };
    let planes = blocks * (8 / d) * (8 / d);
    let output = x * y * channels;
    let reserve = coeff + planes + 2 * blocks_per_row * 128 + output + channels * x * h + (1 << 20);
    let limit = if mode == Mode::ShortBudget {
        reserve - 1
    } else {
        256 << 20
    };
    let cancelled = Cell::new((mode == Mode::Before).then(Instant::now));
    let prior = snapshot();
    assert_eq!(live.get(), 0);
    if cancelled.get().is_some() || reserve > limit {
        assert!(matches!(mode, Mode::Before | Mode::ShortBudget));
        assert_eq!(prior, snapshot());
        println!("{name} {mode:?} skipped live=0");
        return;
    }
    live.set(reserve);
    let lease = Lease(live);
    let input = match mode {
        Mode::Truncated => &bytes[..bytes.len() * 2 / 3],
        Mode::Invalid => b"invalid".as_slice(),
        _ => bytes,
    };
    let mut decoder = Decoder::new(Input {
        bytes: input,
        mode,
        stop: bytes.len() / 2,
        cancelled: &cancelled,
    });
    let result = decoder.read_info().and_then(|()| {
        let info = decoder.info().expect("SOF");
        assert_eq!(
            (usize::from(info.width), usize::from(info.height)),
            (width, height)
        );
        assert_eq!(info.pixel_format.pixel_bytes(), channels);
        let target = (u16::try_from(x).expect("x"), u16::try_from(y).expect("y"));
        let request = if width >= height {
            (target.0, u16::MAX)
        } else {
            (u16::MAX, target.1)
        };
        assert_eq!(decoder.scale(request.0, request.1)?, target);
        decoder.set_max_decoding_buffer_size(output);
        decoder.decode()
    });
    let observed = decoder.coefficient_bytes();
    if progressive && mode != Mode::Invalid {
        assert_eq!(observed, coeff);
    }
    assert_eq!(snapshot()[..2], [1, 0]);
    drop(decoder);
    let rows = snapshot()[2] - prior[2];
    assert_eq!(snapshot()[..2], [0, 0]);
    assert_eq!(live.get(), reserve);
    match mode {
        Mode::Normal | Mode::Last => {
            let pixels = result.as_ref().expect("pixels");
            assert_eq!(pixels.len(), output);
            assert!(pixels.capacity() <= output.max(planes));
            assert!(rows > 0);
            let expected: &[u8] = if channels == 1 {
                &[96]
            } else {
                &[200, 100, 50]
            };
            if mode == Mode::Normal {
                assert!(
                    pixels
                        .iter()
                        .zip(expected.iter().cycle())
                        .all(|(a, b)| a.abs_diff(*b) <= 3)
                );
            }
        }
        _ => assert!(result.is_err()),
    }
    let accepted = result.ok().filter(|_| cancelled.get().is_none());
    assert_eq!(accepted.is_some(), mode == Mode::Normal);
    assert_eq!(
        cancelled.get().is_some(),
        matches!(mode, Mode::Last | Mode::During)
    );
    drop(accepted);
    drop(lease);
    assert_eq!(live.get(), 0);
    println!(
        "{name} {mode:?} {x}x{y} reserve={reserve} coeff={observed} rows={rows} live=0 lag={:?}",
        cancelled.get().map(|t| t.elapsed())
    );
}

fn main() {
    let live = Cell::new(0);
    for (name, width, height, sampling, channels, progressive) in [
        ("gray", 32, 16, (1, 1), 1, false),
        ("rgb", 64, 32, (1, 1), 3, false),
        ("half", 3001, 8, (2, 1), 3, false),
        ("progressive", 4096, 2048, (2, 2), 3, true),
        ("large", 6000, 6000, (2, 2), 3, false),
    ] {
        let case = Case {
            name,
            width,
            height,
            sampling,
            channels,
            progressive,
        };
        let data = std::fs::read(format!("{name}.jpg")).expect("fixture");
        run(case, Mode::Normal, &data, &live);
        if progressive || name == "large" {
            for mode in [
                Mode::Before,
                Mode::ShortBudget,
                Mode::During,
                Mode::Truncated,
                Mode::Invalid,
                Mode::Last,
            ] {
                run(case, mode, &data, &live);
            }
            if progressive {
                for _ in 0..8 {
                    run(case, Mode::During, &data, &live);
                }
            }
        }
    }
    println!("PASS decoder/worker/rows/max_row_bytes={:?}", snapshot());
}
