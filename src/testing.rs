//! 測試共用的合成 PDF 與封裝讀取。

use std::collections::BTreeMap;
use std::io::Read;

/// 依序編號為物件 1 起的文件，物件 1 是 Catalog。
pub(crate) fn assemble(bodies: &[Vec<u8>]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut table = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        table.push(format!("{:010} 00000 n \n", pdf.len()));
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
    }
    let table = table.concat();
    let (start, size) = (pdf.len(), bodies.len() + 1);
    pdf.extend(
        format!(
            "xref\n0 {size}\n0000000000 65535 f \n{table}trailer\n\
             << /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
        )
        .bytes(),
    );
    pdf
}

pub(crate) fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<< {entries} /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

/// 封裝內的所有部件，並核對 CRC。
pub(crate) fn parts(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let archive = rawzip::ZipArchive::from_slice(bytes).expect("目錄");
    let mut found = BTreeMap::new();
    for entry in archive.entries() {
        let entry = entry.expect("項目");
        let part = archive.get_entry(entry.wayfinder()).expect("內容");
        let mut data = Vec::new();
        match entry.compression_method() {
            rawzip::CompressionMethod::STORE => data.extend(part.data()),
            _ => {
                part.verifying_reader(flate2::read::DeflateDecoder::new(part.data()))
                    .read_to_end(&mut data)
                    .expect("CRC 相符");
            }
        }
        let name = String::from_utf8(entry.file_path().as_ref().to_vec()).expect("UTF-8");
        assert!(found.insert(name, data).is_none(), "部件名稱重複");
    }
    found
}

/// PNG 的寬度與 RGBA 像素。
pub(crate) fn pixels(png: &[u8]) -> (usize, Vec<[u8; 4]>) {
    let word = |at: usize| {
        let bytes = [png[at], png[at + 1], png[at + 2], png[at + 3]];
        usize::try_from(u32::from_be_bytes(bytes)).expect("長度")
    };
    let depth = usize::from(png[24]);
    let channels = match png[25] {
        0 | 3 => 1,
        2 => 3,
        6 => 4,
        kind => panic!("色彩類型 {kind}"),
    };
    let (width, mut at, mut packed) = (word(16), 8, Vec::new());
    let mut palette = Vec::new();
    while at < png.len() {
        let length = word(at);
        if &png[at + 4..at + 8] == b"IDAT" {
            packed.extend(&png[at + 8..at + 8 + length]);
        }
        if &png[at + 4..at + 8] == b"PLTE" {
            palette.extend(&png[at + 8..at + 8 + length]);
        }
        at += 12 + length;
    }
    let mut data = Vec::new();
    flate2::read::ZlibDecoder::new(packed.as_slice())
        .read_to_end(&mut data)
        .expect("壓縮資料");
    let stride = (width * channels * depth).div_ceil(8);
    let mut above = vec![0_u8; stride];
    let mut output = Vec::new();
    for line in data.chunks_exact(stride + 1) {
        let mut row = line[1..].to_vec();
        for index in 0..stride {
            let [left, corner] = match index.checked_sub(channels) {
                Some(before) => [row[before], above[before]].map(i32::from),
                None => [0; 2],
            };
            let up = i32::from(above[index]);
            let guess = match line[0] {
                0 => 0,
                1 => left,
                2 => up,
                3 => (left + up) / 2,
                4 => {
                    let estimate = left + up - corner;
                    let mut nearest = [left, up, corner];
                    nearest.sort_by_key(|value| (estimate - value).abs());
                    nearest[0]
                }
                kind => panic!("濾鏡 {kind}"),
            };
            row[index] = row[index].wrapping_add(u8::try_from(guess).expect("位元組"));
        }
        let sample = |index: usize| {
            let byte = usize::from(row[index * depth / 8]);
            byte >> (8 - depth - index * depth % 8) & ((1 << depth) - 1)
        };
        output.extend((0..width).map(|x| match png[25] {
            0 => {
                let gray = u8::try_from(sample(x) * 255 / ((1 << depth) - 1)).expect("亮度");
                [gray, gray, gray, 255]
            }
            2 => [row[x * 3], row[x * 3 + 1], row[x * 3 + 2], 255],
            3 => {
                let color = &palette[sample(x) * 3..][..3];
                [color[0], color[1], color[2], 255]
            }
            _ => [row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]],
        }));
        above = row;
    }
    (width, output)
}

/// 測試輸出的位置。以 `STARDUST_OUTPUT_DIR` 指定資料夾時，可在其他磁碟執行同一套測試。
pub(crate) fn output_root() -> std::path::PathBuf {
    std::env::var_os("STARDUST_OUTPUT_DIR").map_or_else(std::env::temp_dir, Into::into)
}
