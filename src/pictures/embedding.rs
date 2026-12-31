//! 嵌入格式的選擇，以及圖片合計的上限。

use std::io::Write as _;
use std::sync::atomic::AtomicBool;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use crate::Error;
use crate::convert::{self, Options, Prepared};
use crate::output::PictureFormat;
use crate::testing::{assemble, stream};

macro_rules! sample {
    ($name:literal) => {
        include_bytes!(concat!(
            "../../crates/stardust-sea-pdf-engine/tests/fixtures/jpx/",
            $name
        ))
    };
}

const DRAW: &[u8] = b"100 0 0 100 50 50 cm /X Do";

/// 每頁一個內容與一組圖片，圖片名稱由呼叫端寫在 `resources`。
fn document(pages: &[(&str, &[u8])], objects: &[Vec<u8>]) -> Vec<u8> {
    let kid = |index: usize| 3 + 2 * index;
    let kids: Vec<_> = (0..pages.len())
        .map(|index| format!("{} 0 R", kid(index)))
        .collect();
    let mut bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!(
            "<< /Type /Pages /Count {} /Kids [{}] /MediaBox [0 0 200 200] >>",
            pages.len(),
            kids.join(" ")
        )
        .into_bytes(),
    ];
    for (index, (resources, content)) in pages.iter().enumerate() {
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /Contents {} 0 R \
             /Resources << /XObject << {resources} >> >> >>",
            kid(index) + 1
        );
        bodies.push(page.into_bytes());
        bodies.push(stream("", content));
    }
    bodies.extend_from_slice(objects);
    assemble(&bodies)
}

fn prepare(pdf: &[u8]) -> Prepared {
    let cancel = AtomicBool::new(false);
    convert::prepare(pdf, &Options::default(), &cancel, |_| {}).expect("版面")
}

fn image(entries: &str, data: &[u8]) -> Vec<u8> {
    stream(&format!("/Type /XObject /Subtype /Image {entries}"), data)
}

/// 只有一張圖片的頁面所嵌入的格式。
fn embedded(entries: &str, data: &[u8], other: &[u8]) -> PictureFormat {
    let mask = image("/Filter /JPXDecode /ColorSpace /DeviceGray", other);
    let objects = [image(&format!("/Filter /JPXDecode {entries}"), data), mask];
    let prepared = prepare(&document(&[("/X 5 0 R", DRAW)], &objects));
    assert_eq!(prepared.pictures.len(), 1, "{entries}");
    prepared.pictures[0].format
}

/// 只有確定有失真、不透明的 8 位元灰階或彩色圖片改存 JPEG。
#[test]
fn lossy_jpeg_2000_pictures_are_embedded_as_jpeg() {
    use PictureFormat::{Jpeg, Png};
    let half = sample!("page-half.jp2");
    for (name, entries, data, expected) in [
        ("9/7 彩色", "", &sample!("real.j2k")[..], Jpeg),
        ("9/7 灰階", "", sample!("real-gray.j2k"), Jpeg),
        ("9/7 多圖磚", "", sample!("real-tiles.j2k"), Jpeg),
        ("捨棄部分資料的 5/3", "", sample!("int-lossy.j2k"), Jpeg),
        ("5/3 無失真", "", sample!("plain.jp2"), Png),
        ("5/3 無失真灰階", "", sample!("gray.jp2"), Png),
        ("外部遮罩", "/SMask 6 0 R", sample!("real.j2k"), Png),
        ("調色盤", "", sample!("palette.jp2"), Png),
        ("超過 8 位元", "", sample!("depth-12.j2k"), Png),
    ] {
        assert_eq!(embedded(entries, data, half), expected, "{name}");
    }
}

/// 難以壓縮的灰階樣本。
fn noise(seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_769) | 1;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.to_le_bytes()[1]
    };
    (0..64 * 64).map(|_| next()).collect()
}

const GRAY: &str = "/Width 64 /Height 64 /BitsPerComponent 8 /ColorSpace /DeviceGray";

/// 以 Flate 壓縮的灰階圖片。
fn flate(samples: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(samples).expect("寫入記憶體");
    let data = encoder.finish().expect("寫入記憶體");
    image(&format!("{GRAY} /Filter /FlateDecode"), &data)
}

fn stored(samples: &[u8]) -> Vec<u8> {
    image(GRAY, samples)
}

/// 以較小的圖片上限轉換，回傳結果與已處理的頁數。
fn bounded(pdf: &[u8], limit: usize) -> (crate::Result<Prepared>, usize) {
    let mut pages = 0;
    let cancel = AtomicBool::new(false);
    let result = convert::prepare_within(limit, pdf, &Options::default(), &cancel, |_| pages += 1);
    (result, pages)
}

/// 每頁各一張圖片，`data` 依頁碼提供樣本，`pack` 產生圖片物件。
fn scans(count: usize, data: impl Fn(usize) -> Vec<u8>, pack: fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let names: Vec<_> = (0..count)
        .map(|index| format!("/X {} 0 R", 3 + 2 * count + index))
        .collect();
    let pages: Vec<_> = names.iter().map(|name| (name.as_str(), DRAW)).collect();
    let images: Vec<_> = (0..count).map(|index| pack(&data(index))).collect();
    document(&pages, &images)
}

fn seeded(index: usize) -> Vec<u8> {
    noise(u32::try_from(index).expect("頁數") + 1)
}

/// 每頁約 4 KiB，60 頁超過 160 KiB 的上限。原本要到第 39 頁才會回報。
#[test]
fn a_document_that_cannot_fit_stops_early() {
    let (result, pages) = bounded(&scans(60, seeded, flate), 160 << 10);
    let Err(Error::LimitExceeded(problem)) = result else {
        panic!("{result:?}");
    };
    let message = problem.to_string();
    assert!(
        message.contains("圖片合計") && message.contains("分割"),
        "{message}"
    );
    assert!(pages <= 10, "處理了 {pages} 頁");
}

/// 估計只看還沒讀取的圖片，不影響其實放得下的文件。
#[test]
fn documents_that_fit_are_not_refused() {
    let limit = 160 << 10;
    // 後面的頁面容易壓縮、重複，或沒有使用資源內的圖片。
    let plain = |index: usize| {
        if index < 30 {
            seeded(index)
        } else {
            vec![u8::try_from(index).expect("頁數"); 64 * 64]
        }
    };
    let repeated = |index: usize| seeded(index % 30);
    for (name, pdf) in [
        ("容易壓縮", scans(80, plain, flate)),
        ("沒有壓縮", scans(80, plain, stored)),
        ("重複", scans(80, repeated, flate)),
        ("剛好放得下", scans(38, seeded, flate)),
    ] {
        let (result, pages) = bounded(&pdf, limit);
        assert!(result.is_ok(), "{name}：第 {pages} 頁後 {:?}", result.err());
    }
    let all: Vec<_> = (0..60)
        .map(|at| format!("/I{at} {} 0 R", 123 + at))
        .collect();
    let all = all.join(" ");
    let content: Vec<_> = (0..60)
        .map(|index| match index {
            0..30 => format!("100 0 0 100 50 50 cm /I{index} Do").into_bytes(),
            _ => b"0 0 9 9 re f".to_vec(),
        })
        .collect();
    let pages: Vec<_> = content
        .iter()
        .map(|data| (all.as_str(), &data[..]))
        .collect();
    let images: Vec<_> = (0..60).map(|index| flate(&seeded(index))).collect();
    let (result, _) = bounded(&document(&pages, &images), limit);
    assert!(result.is_ok(), "{:?}", result.err());
}
