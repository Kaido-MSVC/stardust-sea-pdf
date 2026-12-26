//! 逐列寫成 PNG。

use std::io::{self, Write};

use flate2::write::ZlibEncoder;
use flate2::{Compression, Crc};

/// 像素的儲存方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Format {
    /// 每像素一位元的灰階，1 為白。
    Mono,
    Gray,
    /// 調色盤，最多 256 色。
    Indexed(Vec<[u8; 3]>),
    Rgb,
    /// 直通 alpha。
    Rgba,
}

impl Format {
    /// 每個樣本的位元數。
    pub(crate) fn depth(&self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Indexed(colors) => match colors.len() {
                0..=2 => 1,
                3..=4 => 2,
                5..=16 => 4,
                _ => 8,
            },
            _ => 8,
        }
    }

    fn channels(&self) -> usize {
        match self {
            Self::Mono | Self::Gray | Self::Indexed(_) => 1,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }

    /// `IHDR` 的色彩類型。
    fn kind(&self) -> u8 {
        match self {
            Self::Mono | Self::Gray => 0,
            Self::Rgb => 2,
            Self::Indexed(_) => 3,
            Self::Rgba => 6,
        }
    }
}

/// 逐列接收像素，完成後一次寫出。
#[derive(Debug)]
pub(crate) struct Encoder {
    size: [u32; 2],
    format: Format,
    stride: usize,
    rows: u32,
    data: ZlibEncoder<Vec<u8>>,
    /// 選擇逐列濾鏡時的前一列，`None` 表示一律不使用濾鏡。
    previous: Option<Vec<u8>>,
    /// 各種濾鏡的結果，逐列重複使用。
    trials: [Vec<u8>; 3],
}

impl Encoder {
    /// # Errors
    ///
    /// 寬或高為零或超出 PNG 的整數範圍。
    pub(crate) fn new(size: [usize; 2]) -> io::Result<Self> {
        Self::with(size, Format::Rgba, Compression::fast(), false)
    }

    /// 供嵌入文件使用，檔案較小但較慢。連續調的格式逐列選擇濾鏡。
    ///
    /// # Errors
    ///
    /// 與 [`Self::new`] 相同。
    pub(crate) fn compact(size: [usize; 2], format: Format) -> io::Result<Self> {
        // 索引與一位元的數值沒有連續性，濾鏡只會使檔案變大。
        let filtered = !matches!(format, Format::Mono | Format::Indexed(_));
        Self::with(size, format, Compression::default(), filtered)
    }

    #[expect(clippy::fn_params_excessive_bools, reason = "只由上方兩個函式呼叫")]
    fn with(
        size: [usize; 2],
        format: Format,
        level: Compression,
        filtered: bool,
    ) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "圖片尺寸無效");
        let [width, height] = size.map(|v| i32::try_from(v).ok().filter(|v| *v > 0));
        let width = width.ok_or_else(invalid)?.unsigned_abs();
        let height = height.ok_or_else(invalid)?.unsigned_abs();
        let bits = size[0].checked_mul(format.channels() * format.depth());
        let stride = bits.ok_or_else(invalid)?.div_ceil(8);
        Ok(Self {
            size: [width, height],
            format,
            stride,
            rows: 0,
            data: ZlibEncoder::new(Vec::new(), level),
            previous: filtered.then(|| vec![0; stride]),
            trials: Default::default(),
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
            let kind = best_filter(row, previous, self.format.channels(), &mut self.trials);
            previous.copy_from_slice(row);
            let filtered = match kind {
                1 => &self.trials[0],
                2 => &self.trials[1],
                4 => &self.trials[2],
                _ => row,
            };
            self.data.write_all(&[kind])?;
            return self.data.write_all(filtered);
        }
        // 每列以濾鏡 0 開頭。
        self.data.write_all(&[0])?;
        self.data.write_all(row)
    }

    /// 目前已產生的壓縮資料，不含尚未輸出的部分。
    pub(crate) fn written(&self) -> usize {
        self.data.get_ref().len()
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
        // 標準壓縮與濾鏡、不交錯。
        let depth = u8::try_from(self.format.depth()).unwrap_or(8);
        header.extend([depth, self.format.kind(), 0, 0, 0]);
        let data = self.data.finish()?;
        out.write_all(b"\x89PNG\r\n\x1a\n")?;
        chunk(&mut out, *b"IHDR", &header)?;
        // sRGB，知覺式轉換意圖。
        chunk(&mut out, *b"sRGB", &[0])?;
        if let Format::Indexed(colors) = &self.format {
            chunk(&mut out, *b"PLTE", colors.as_flattened())?;
        }
        chunk(&mut out, *b"IDAT", &data)?;
        chunk(&mut out, *b"IEND", &[])
    }
}

/// 差值絕對值總和最小的濾鏡：無、左、上、Paeth。後三種的結果寫入 `trials`。
/// `pixel` 是每個像素的位元組數。
fn best_filter(row: &[u8], previous: &[u8], pixel: usize, trials: &mut [Vec<u8>; 3]) -> u8 {
    const BLANK: [u8; 4] = [0; 4];
    let cost = |line: &[u8]| -> u64 {
        let costs = line.iter().map(|&value| value.min(value.wrapping_neg()));
        costs.map(u64::from).sum()
    };
    for trial in &mut *trials {
        trial.clear();
    }
    let [sub, up, paeth] = trials;
    let above = row.iter().zip(previous);
    up.extend(above.map(|(value, up)| value.wrapping_sub(*up)));
    // 與上一列相同，常見於整片空白。
    if up.iter().all(|&value| value == 0) {
        return 2;
    }
    let left = || BLANK[..pixel].iter().chain(row);
    sub.extend(row.iter().zip(left()).map(|(a, b)| a.wrapping_sub(*b)));
    let (head, body) = row.split_at(row.len().min(pixel));
    // 第一個像素的左方與左上方視為零，預測值等於上方。
    paeth.extend(&up[..head.len()]);
    let around = row.iter().zip(&previous[head.len()..]).zip(previous);
    let predicted = body.iter().zip(around);
    paeth.extend(predicted.map(|(value, ((&a, &b), &c))| value.wrapping_sub(predict(a, b, c))));
    let costs = [
        (cost(row), 0),
        (cost(sub), 1),
        (cost(up), 2),
        (cost(paeth), 4),
    ];
    let best = costs.into_iter().min_by_key(|(cost, _)| *cost);
    best.map_or(0, |(_, kind)| kind)
}

/// Paeth 預測值。
fn predict(left: u8, up: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, up, corner].map(i16::from);
    let (pa, pb, pc) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
    let other = if pb <= pc { up } else { corner };
    if pa <= pb && pa <= pc { left } else { other }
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

        let mut compact = Encoder::compact([3, 2], Format::Rgba).expect("尺寸");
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
                    4 => predict(left, previous[index], corner),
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
