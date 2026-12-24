//! 小型 ZIP 封裝。
//!
//! 各部件先在記憶體中完成，因此標頭直接記錄 CRC 與大小，不使用資料描述子。
//! `OpenDocument` 要求第一個部件 `mimetype` 不壓縮，部分軟體也不接受未壓縮的部件帶有描述子。

use std::io::{self, Write};

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

use super::{Capped, MAX_OUTPUT, invalid};

/// 1980-01-01，不記錄轉換時間。
const DATE: u16 = 0x21;
/// 檔名為 UTF-8。
const FLAGS: u16 = 0x800;

struct Entry {
    name: String,
    method: u16,
    crc: u32,
    packed: u32,
    size: u32,
    offset: u32,
}

/// 依序加入部件，最後寫出目錄。
pub(super) struct Package<W> {
    out: Capped<W>,
    /// 尚可寫出的 XML 原文。
    left: usize,
    offset: usize,
    entries: Vec<Entry>,
}

impl<W: Write> Package<W> {
    pub(super) fn new(out: W) -> Self {
        Self::with_limit(out, MAX_OUTPUT)
    }

    fn with_limit(out: W, limit: usize) -> Self {
        Self {
            out: Capped {
                inner: out,
                left: limit,
            },
            left: limit,
            offset: 0,
            entries: Vec::new(),
        }
    }

    /// 產生並壓縮一個部件。
    pub(super) fn add(
        &mut self,
        name: &str,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut body = Body {
            encoder: DeflateEncoder::new(Vec::new(), Compression::default()),
            crc: Crc::new(),
        };
        let before = self.left;
        let mut capped = Capped {
            inner: &mut body,
            left: before,
        };
        write(&mut capped)?;
        self.left = capped.left;
        let packed = body.encoder.finish()?;
        self.entry(name, 8, body.crc.sum(), before - self.left, &packed)
    }

    /// 加入不壓縮的部件，用於已壓縮的圖片。
    pub(super) fn store(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        let mut crc = Crc::new();
        crc.update(data);
        self.entry(name, 0, crc.sum(), data.len(), data)
    }

    fn entry(
        &mut self,
        name: &str,
        method: u16,
        crc: u32,
        size: usize,
        packed: &[u8],
    ) -> io::Result<()> {
        let too_big = |_| invalid("封裝部件過大");
        let entry = Entry {
            name: name.to_owned(),
            method,
            crc,
            packed: u32::try_from(packed.len()).map_err(too_big)?,
            size: u32::try_from(size).map_err(too_big)?,
            offset: u32::try_from(self.offset).map_err(too_big)?,
        };
        let mut header = b"PK\x03\x04".to_vec();
        entry.describe(&mut header)?;
        header.extend(0_u16.to_le_bytes());
        header.extend(entry.name.bytes());
        self.write(&header)?;
        self.write(packed)?;
        self.entries.push(entry);
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.out.write_all(data)?;
        self.offset += data.len();
        Ok(())
    }

    /// 寫出目錄並取回輸出。
    pub(super) fn finish(mut self) -> io::Result<W> {
        let start = self.offset;
        let entries = std::mem::take(&mut self.entries);
        for entry in &entries {
            let mut record = b"PK\x01\x02\x14\x00".to_vec();
            entry.describe(&mut record)?;
            // 額外欄位、註解、磁碟編號、內部與外部屬性皆為零。
            record.extend([0; 12]);
            record.extend(entry.offset.to_le_bytes());
            record.extend(entry.name.bytes());
            self.write(&record)?;
        }
        let too_big = |_| invalid("封裝過大");
        let count = u16::try_from(entries.len()).map_err(|_| invalid("封裝部件過多"))?;
        let size = u32::try_from(self.offset - start).map_err(too_big)?;
        let start = u32::try_from(start).map_err(too_big)?;
        let mut end = b"PK\x05\x06\0\0\0\0".to_vec();
        end.extend(count.to_le_bytes());
        end.extend(count.to_le_bytes());
        end.extend(size.to_le_bytes());
        end.extend(start.to_le_bytes());
        end.extend(0_u16.to_le_bytes());
        self.write(&end)?;
        self.out.flush()?;
        Ok(self.out.inner)
    }
}

impl Entry {
    /// 部件標頭與目錄共用的欄位，由所需版本到檔名長度。
    fn describe(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let length = u16::try_from(self.name.len()).map_err(|_| invalid("部件名稱過長"))?;
        for value in [20, FLAGS, self.method, 0, DATE] {
            out.extend(value.to_le_bytes());
        }
        for value in [self.crc, self.packed, self.size] {
            out.extend(value.to_le_bytes());
        }
        out.extend(length.to_le_bytes());
        Ok(())
    }
}

/// 壓縮並同時計算原文的 CRC。
struct Body {
    encoder: DeflateEncoder<Vec<u8>>,
    crc: Crc,
}

impl Write for Body {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.encoder.write(data)?;
        self.crc.update(&data[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.encoder.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_can_be_read_back_without_descriptors() {
        let mut package = Package::new(Vec::new());
        package.store("mimetype", b"text/plain").expect("不壓縮");
        package
            .add("內容.xml", |out| out.write_all(&[b'a'; 5000]))
            .expect("壓縮");
        let bytes = package.finish().expect("完成");
        assert_eq!(&bytes[..4], b"PK\x03\x04");
        assert_eq!(&bytes[30..48], b"mimetypetext/plain");
        assert_eq!(bytes[6] & 8, 0, "不使用資料描述子");
        let found: Vec<_> = crate::testing::parts(&bytes)
            .into_iter()
            .map(|(name, data)| (name, data.len()))
            .collect();
        assert_eq!(found, [("mimetype".into(), 10), ("內容.xml".into(), 5000)]);
    }

    #[test]
    fn plain_and_packed_sizes_are_limited() {
        let mut package = Package::with_limit(Vec::new(), 200);
        package
            .add("a", |out| out.write_all(&[0; 150]))
            .expect("第一個部件");
        let error = package
            .add("b", |out| out.write_all(&[0; 100]))
            .expect_err("原文合計超過上限");
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert!(package.store("c", &[7; 200]).is_err());
    }
}
