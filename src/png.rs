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
}

impl Encoder {
    /// # Errors
    ///
    /// 寬或高為零或超出 PNG 的整數範圍。
    pub(crate) fn new(size: [usize; 2]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "圖片尺寸無效");
        let [width, height] = size.map(|v| i32::try_from(v).ok().filter(|v| *v > 0));
        let width = width.ok_or_else(invalid)?.unsigned_abs();
        let height = height.ok_or_else(invalid)?.unsigned_abs();
        Ok(Self {
            size: [width, height],
            stride: size[0].checked_mul(4).ok_or_else(invalid)?,
            rows: 0,
            data: ZlibEncoder::new(Vec::new(), Compression::fast()),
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

        let short = Encoder::new([1, 1]).expect("尺寸");
        assert!(short.finish(Vec::new()).is_err());
        assert!(Encoder::new([0, 1]).is_err());
    }
}
