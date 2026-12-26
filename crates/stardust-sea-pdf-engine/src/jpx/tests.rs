//! 樣本由 `tests/fixtures/jpx/generate.py` 產生，說明見該資料夾的 README。

use std::fs;
use std::path::PathBuf;

use super::*;
use crate::Limits;
use crate::buffers::MAX_MANAGED_BYTES;

fn fixture(name: &str) -> Vec<u8> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/jpx");
    fs::read(folder.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

struct Reference {
    size: [usize; 2],
    channels: usize,
    max: usize,
    samples: Vec<u8>,
}

/// 二進位的 PGM 與 PPM。
fn reference(name: &str) -> Reference {
    let bytes = fixture(&format!("{name}.pnm"));
    let mut parts = bytes.splitn(4, u8::is_ascii_whitespace);
    let mut next = || String::from_utf8(parts.next().expect("標頭").to_vec()).expect("文字");
    let kind = next();
    let [width, height] = [next(), next()].map(|text| text.parse().expect("尺寸"));
    let rest = parts.next().expect("像素");
    let end = rest.iter().position(|byte| *byte == b'\n').expect("最大值");
    let max = std::str::from_utf8(&rest[..end]).expect("文字").parse();
    Reference {
        size: [width, height],
        channels: if kind == "P5" { 1 } else { 3 },
        max: max.expect("最大值"),
        samples: rest[end + 1..].to_vec(),
    }
}

fn request(wanted: Wanted, opacity: Opacity) -> Request {
    Request {
        wanted,
        opacity,
        edge: 4096,
        pixels: 36_000_000,
    }
}

fn open(data: &[u8], request: &Request) -> Outcome<Picture> {
    let pool = BufferPool::new(MAX_MANAGED_BYTES);
    let mut budget = Budget::new(Limits::default());
    decode(data, request, &mut budget, &pool, &AtomicBool::new(false))
}

fn plain(data: &[u8]) -> Outcome<Picture> {
    open(data, &request(Wanted::File, Opacity::Ignored))
}

/// 樣本名稱，不含調色盤與 PDF 層級專用的樣本。
fn names() -> Vec<String> {
    let manifest = String::from_utf8(fixture("manifest.txt")).expect("文字");
    let names = manifest.lines().filter_map(|line| line.split(' ').next());
    names.map(str::to_owned).collect()
}

/// 與預期影像的平均差異。
fn distance(picture: &Picture, expected: &Reference) -> f64 {
    let both = picture.samples.iter().zip(&expected.samples);
    let total: u32 = both.map(|(a, b)| u32::from(a.abs_diff(*b))).sum();
    f64::from(total) / f64::from(u32::try_from(expected.samples.len()).expect("長度"))
}

/// 截斷的資料保留已解出的部分，資料越多越接近原圖。
#[test]
fn truncated_data_keeps_the_decoded_part() {
    let expected = reference("rgb");
    for (name, limit) in [
        ("order-lrcp.j2k", 9.),
        ("flag-all.j2k", 9.),
        ("order-rlcp.j2k", 30.),
    ] {
        let data = fixture(name);
        let half = plain(&data[..data.len() / 2]).expect("前半");
        assert!(half.is_partial && half.missing.is_empty(), "{name}");
        let most = plain(&data[..data.len() * 9 / 10]).expect("大部分");
        let [half, most] = [half, most].map(|picture| distance(&picture, &expected));
        assert!(most < half && half < limit, "{name}: {half} {most}");
    }
    // 後面的圖磚沒有資料。
    let data = fixture("tiles.jp2");
    let picture = plain(&data[..data.len() / 2]).expect("前半");
    assert!(picture.is_partial);
    assert_eq!(picture.missing.last(), Some(&[100, 80, 131, 97]));
    let first = picture.samples[..50 * 3] == expected.samples[..50 * 3];
    assert!(first, "第一個圖磚完整");
}

/// 任意位置的錯誤都不會造成 panic。
#[test]
fn damaged_data_is_handled() {
    for (number, name) in names().iter().enumerate() {
        let data = fixture(name);
        for round in 0..10 {
            let mut data = data.clone();
            let mut state = number * 1009 + round * 7919 + 1;
            // 前幾輪只改標頭，之後改整份。
            let reach = if round < 7 {
                data.len().min(180)
            } else {
                data.len()
            };
            for _ in 0..=round % 4 {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345) & 0x7FFF_FFFF;
                let [low, ..] = (state >> 16).to_le_bytes();
                data[(state >> 4) % reach] = low;
            }
            if let Ok(picture) = plain(&data) {
                let colors = picture.space.map_or(0, Space::count);
                let bytes = if picture.depth > 8 { 2 } else { 1 };
                let [width, height] = picture.size;
                assert_eq!(
                    picture.samples.len(),
                    width * height * colors * bytes,
                    "{name}"
                );
            }
        }
    }
}

/// 解析度層級足夠時，直接解出縮小的影像。
#[test]
fn large_images_are_decoded_at_a_lower_resolution() {
    let expected = reference("gray");
    let small = |name: &str, edge| {
        let limits = Request {
            edge,
            ..request(Wanted::File, Opacity::Ignored)
        };
        open(&fixture(name), &limits).expect(name)
    };
    let half = small("gray.jp2", 66);
    assert_eq!(half.size, [66, 49]);
    let mut total = 0;
    for y in 1..47 {
        for x in 1..64 {
            let at = |x: usize, y: usize| i32::from(expected.samples[y * 131 + x]);
            // 低頻濾波以偶數位置為中心。
            let near = (at(2 * x, 2 * y) * 2 + at(2 * x - 1, 2 * y) + at(2 * x + 1, 2 * y)) / 4;
            total += (near - i32::from(half.samples[y * 66 + x])).abs();
        }
    }
    assert!(total / (46 * 63) < 12, "{total}");
    assert_eq!(small("gray.jp2", 1).size, [5, 4]);
    assert_eq!(small("offset-tiles.j2k", 40).size, [32, 24]);
    // 層級不足時停在最小的層級。
    assert_eq!(small("levels-2.j2k", 10).size, [66, 49]);
}

/// 找出標記並改寫其後的位元組。
fn patched(name: &str, code: u8, offset: usize, bytes: &[u8]) -> Vec<u8> {
    let mut data = fixture(name);
    let at = data
        .windows(2)
        .position(|pair| pair == [0xFF, code])
        .expect("標記");
    data[at + offset..][..bytes.len()].copy_from_slice(bytes);
    data
}

#[test]
fn oversized_and_unsupported_streams_are_refused() {
    // 高通量編碼（第 15 部分）。
    let fast = plain(&patched("gray.jp2", 0x52, 12, &[0x40])).map(|picture| picture.size);
    assert!(matches!(fast, Err(Failure::Unsupported(_))), "{fast:?}");
    // 宣告極大的尺寸。
    let huge = patched(
        "levels-1.j2k",
        0x51,
        6,
        &[0x7F, 0xFF, 0xFF, 0xFF, 0x7F, 0xFF, 0xFF, 0xFF],
    );
    let huge = plain(&huge).map(|picture| picture.size);
    assert!(huge.is_err(), "{huge:?}");
    let limits = Request {
        pixels: 1000,
        ..request(Wanted::File, Opacity::Ignored)
    };
    let limited = open(&fixture("levels-1.j2k"), &limits).map(|picture| picture.size);
    assert_eq!(limited, Err(Failure::Engine(Error::Limit)));
}

/// 無失真的樣本都不可判為有失真，否則會改存 JPEG。無法判斷時也視為無失真。
#[test]
fn lossy_streams_are_recognized() {
    let real = ["mixed-wavelets.j2k", "int-lossy.j2k"];
    for name in names() {
        let expected = name.starts_with("real") || real.contains(&&*name);
        let picture = plain(&fixture(&name)).expect("樣本");
        assert_eq!(picture.is_lossy, expected, "{name}");
    }
    // 截斷的無失真檔案缺少資料，不是編碼時捨棄的。
    let data = fixture("order-lrcp.j2k");
    let cut = plain(&data[..data.len() / 2]).expect("前半");
    assert!(cut.is_partial && !cut.is_lossy);
}

/// 每一份樣本都與預期影像相同，或在容許的誤差內。
#[test]
fn samples_match_the_references() {
    let manifest = String::from_utf8(fixture("manifest.txt")).expect("文字");
    let mut failures = Vec::new();
    for line in manifest.lines() {
        let [name, expected, tolerance, wanted] = line.split(' ').collect::<Vec<_>>()[..] else {
            panic!("{line}")
        };
        let tolerance: i32 = tolerance.parse().expect("誤差");
        let (wanted, alpha) = wanted.split_once(':').unwrap_or((wanted, ""));
        let request = match wanted {
            "indexed" => request(Wanted::Indexed, Opacity::Ignored),
            "opacity" => request(Wanted::File, Opacity::Straight),
            "premultiplied" => request(Wanted::File, Opacity::Premultiplied),
            _ => request(Wanted::File, Opacity::Ignored),
        };
        let picture = match open(&fixture(name), &request) {
            Ok(picture) => picture,
            Err(failure) => {
                failures.push(format!("{name}: {failure:?}"));
                continue;
            }
        };
        let expected = reference(expected);
        assert_eq!(picture.size, expected.size, "{name}");
        if picture.is_partial {
            failures.push(format!("{name}: 不完整"));
        }
        assert_eq!((1 << picture.depth) - 1, expected.max, "{name}");
        let mut samples = picture.samples.to_vec();
        if wanted == "cmyk" {
            assert_eq!(picture.space, Some(Space::Cmyk), "{name}");
            let rgb = samples.chunks_exact(4);
            samples = rgb
                .flat_map(|p| [255 - p[0], 255 - p[1], 255 - p[2]])
                .collect();
        }
        assert_eq!(samples.len(), expected.samples.len(), "{name}");
        let level = |bytes: &[u8]| {
            bytes
                .iter()
                .fold(0, |value, &byte| value << 8 | i32::from(byte))
        };
        let width = if picture.depth > 8 { 2 } else { 1 };
        let mut limits = vec![tolerance; samples.len() / width];
        if !alpha.is_empty() {
            let alpha = reference(alpha).samples;
            assert_eq!(picture.opacity.as_deref(), Some(alpha.as_slice()), "{name}");
            if wanted == "premultiplied" {
                // 預乘時捨去的精度與不透明度成反比。
                let each = alpha.iter().flat_map(|&alpha| [alpha; 3]);
                limits = each
                    .map(|alpha| 255 / i32::from(alpha.max(1)) + 1)
                    .collect();
            }
        }
        let both = samples
            .chunks_exact(width)
            .zip(expected.samples.chunks_exact(width));
        let wrong = both
            .zip(&limits)
            .filter(|((a, b), limit)| (level(a) - level(b)).abs() > **limit)
            .count();
        if wrong > 0 {
            failures.push(format!("{name}: {wrong} / {}", limits.len()));
        }
        assert_eq!(
            expected.samples.len(),
            limits.len() * width,
            "{name} {}",
            expected.channels
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
