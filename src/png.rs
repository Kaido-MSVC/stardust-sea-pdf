//! 直通 alpha 的 RGBA8 逐列寫成 PNG。

use std::io::{self, Write};

use flate2::write::ZlibEncoder;
use flate2::{Compression, Crc};

/// 逐列接收像素，完成後一次寫出。
#[derive(Debug)]
pub(crate) struct Encoder {
    size: [u32; 2],
    stride: usize,
    rows: u32,
    data: ZlibEncoder<Vec<u8>>,
    /// 選擇逐列濾鏡時的前一列，`None` 表示一律不使用濾鏡。
    previous: Option<Vec<u8>>,
}

impl Encoder {
    /// # Errors
    ///
    /// 寬或高為零或超出 PNG 的整數範圍。
    pub(crate) fn new(size: [usize; 2]) -> io::Result<Self> {
        Self::with(size, Compression::fast(), false)
    }

    /// 逐列選擇濾鏡，檔案較小但較慢，供嵌入文件使用。
    ///
    /// # Errors
    ///
    /// 與 [`Self::new`] 相同。
    pub(crate) fn compact(size: [usize; 2]) -> io::Result<Self> {
        Self::with(size, Compression::default(), true)
    }

    #[expect(clippy::fn_params_excessive_bools, reason = "只由上方兩個函式呼叫")]
    fn with(size: [usize; 2], level: Compression, filtered: bool) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "圖片尺寸無效");
        let [width, height] = size.map(|v| i32::try_from(v).ok().filter(|v| *v > 0));
        let width = width.ok_or_else(invalid)?.unsigned_abs();
        let height = height.ok_or_else(invalid)?.unsigned_abs();
        let stride = size[0].checked_mul(4).ok_or_else(invalid)?;
        Ok(Self {
            size: [width, height],
            stride,
            rows: 0,
            data: ZlibEncoder::new(Vec::new(), level),
            previous: filtered.then(|| vec![0; stride]),
        })
    }

    /// 加入下一列。
    ///
    /// # Errors
    ///
    /// 列寬不符或列數過多。
    pub(crate) fn row(&mut self, row: &[u8]) -> io::Result<()> {
        if row.len() != self.stride || self.rows == self.size[1] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "圖片列與尺寸不符",
            ));
        }
        self.rows += 1;
        if let Some(previous) = &mut self.previous {
            let (kind, filtered) = best_filter(row, previous);
            previous.copy_from_slice(row);
            self.data.write_all(&[kind])?;
            return self.data.write_all(&filtered);
        }
        // 每列以濾鏡 0 開頭。
        self.data.write_all(&[0])?;
        self.data.write_all(row)
    }

    /// 寫出完整檔案。
    ///
    /// # Errors
    ///
    /// 列數不足或寫入失敗。
    pub(crate) fn finish(self, mut out: impl Write) -> io::Result<()> {
        if self.rows != self.size[1] {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "圖片列數不足"));
        }
        let mut header = Vec::with_capacity(13);
        header.extend(self.size[0].to_be_bytes());
        header.extend(self.size[1].to_be_bytes());
        // 8 位元、RGBA、標準壓縮與濾鏡、不交錯。
        header.extend([8, 6, 0, 0, 0]);
        let data = self.data.finish()?;
        out.write_all(b"\x89PNG\r\n\x1a\n")?;
        chunk(&mut out, *b"IHDR", &header)?;
        // sRGB，知覺式轉換意圖。
        chunk(&mut out, *b"sRGB", &[0])?;
        chunk(&mut out, *b"IDAT", &data)?;
        chunk(&mut out, *b"IEND", &[])
    }
}

/// 差值絕對值總和最小的濾鏡：無、左、上、Paeth。
fn best_filter(row: &[u8], previous: &[u8]) -> (u8, Vec<u8>) {
    let mut best: Option<(u64, u8, Vec<u8>)> = None;
    for kind in [0, 1, 2, 4] {
        let filtered: Vec<u8> = row
            .iter()
            .enumerate()
            .map(|(index, &value)| {
                let left = index.checked_sub(4).map_or(0, |i| row[i]);
                let up = previous[index];
                let corner = index.checked_sub(4).map_or(0, |i| previous[i]);
                value.wrapping_sub(match kind {
                    1 => left,
                    2 => up,
                    4 => paeth(left, up, corner),
                    _ => 0,
                })
            })
            .collect();
        let cost = filtered
            .iter()
            .map(|&value| u64::from(value.min(value.wrapping_neg())))
            .sum();
        if best.as_ref().is_none_or(|(known, ..)| cost < *known) {
            best = Some((cost, kind, filtered));
        }
    }
    best.map_or_else(|| (0, row.to_vec()), |(_, kind, filtered)| (kind, filtered))
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, up, corner].map(i16::from);
    let estimate = a + b - c;
    let distance = [a, b, c].map(|value| (estimate - value).abs());
    if distance[0] <= distance[1] && distance[0] <= distance[2] {
        left
    } else if distance[1] <= distance[2] {
        up
    } else {
        corner
    }
}

fn chunk(out: &mut impl Write, kind: [u8; 4], data: &[u8]) -> io::Result<()> {
    let length = u32::try_from(data.len())
        .ok()
        .filter(|v| i32::try_from(*v).is_ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "圖片資料過大"))?;
    let mut crc = Crc::new();
    crc.update(&kind);
    crc.update(data);
    out.write_all(&length.to_be_bytes())?;
    out.write_all(&kind)?;
    out.write_all(data)?;
    out.write_all(&crc.sum().to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn pixels_survive_encoding_and_row_counts_are_enforced() {
        let pixels: Vec<u8> = (0..24).map(|v| v * 10).collect();
        let mut encoder = Encoder::new([3, 2]).expect("尺寸");
        assert!(encoder.row(&pixels[..8]).is_err());
        encoder.row(&pixels[..12]).expect("第一列");
        encoder.row(&pixels[12..]).expect("第二列");
        assert!(encoder.row(&pixels[..12]).is_err());
        let mut file = Vec::new();
        encoder.finish(&mut file).expect("寫出");

        assert_eq!(&file[..8], b"\x89PNG\r\n\x1a\n");
        let mut rest = &file[8..];
        let mut kinds = Vec::new();
        let mut packed = Vec::new();
        while !rest.is_empty() {
            let length = usize::try_from(u32::from_be_bytes(rest[..4].try_into().expect("長度")))
                .expect("長度");
            let mut crc = Crc::new();
            crc.update(&rest[4..8 + length]);
            assert_eq!(rest[8 + length..12 + length], crc.sum().to_be_bytes());
            kinds.push(rest[4..8].to_vec());
            if &rest[4..8] == b"IDAT" {
                packed.extend(&rest[8..8 + length]);
            }
            rest = &rest[12 + length..];
        }
        assert_eq!(kinds, [b"IHDR", b"sRGB", b"IDAT", b"IEND"]);
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&packed[..])
            .read_to_end(&mut raw)
            .expect("解壓");
        assert_eq!(raw[1..13], pixels[..12]);
        assert_eq!(raw[14..], pixels[12..]);

        let mut compact = Encoder::compact([3, 2]).expect("尺寸");
        compact.row(&pixels[..12]).expect("第一列");
        compact.row(&pixels[12..]).expect("第二列");
        let mut file = Vec::new();
        compact.finish(&mut file).expect("寫出");
        let start = file
            .windows(4)
            .position(|part| part == b"IDAT")
            .expect("資料")
            + 4;
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&file[start..])
            .read_to_end(&mut raw)
            .expect("解壓");
        let mut previous = [0; 12];
        for (row, expected) in raw.chunks_exact(13).zip(pixels.chunks_exact(12)) {
            let mut output = [0; 12];
            for index in 0..12_usize {
                let left = index.checked_sub(4).map_or(0, |i| output[i]);
                let corner = index.checked_sub(4).map_or(0, |i| previous[i]);
                output[index] = row[index + 1].wrapping_add(match row[0] {
                    1 => left,
                    2 => previous[index],
                    4 => paeth(left, previous[index], corner),
                    _ => 0,
                });
            }
            assert_eq!(output, expected);
            previous = output;
        }

        let short = Encoder::new([1, 1]).expect("尺寸");
        assert!(short.finish(Vec::new()).is_err());
        assert!(Encoder::new([0, 1]).is_err());
    }
}
