use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use super::*;
use crate::Limits;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/jbig2");

/// T.88 附錄 H 的資料。規格禁止轉載，因此不在倉庫內，由環境變數指定資料夾。
pub(super) fn annex(name: &str) -> Vec<u8> {
    let folder = std::env::var_os("STARDUST_T88_ANNEX_H").expect("STARDUST_T88_ANNEX_H");
    fs::read(Path::new(&folder).join(name)).expect("附錄 H 的資料")
}

#[expect(clippy::panic_in_result_fn, reason = "測試輔助函式順帶檢查資源歸還")]
/// 解出的列（1 為黑）、寬度的位元組數，以及是否有遺漏。
fn run(data: &[u8], globals: Option<&[u8]>, rows: Option<usize>) -> Result<(Vec<Vec<u8>>, bool)> {
    let pool = BufferPool::new(64 << 20);
    let mut budget = Budget::new(Limits::default());
    let cancel = AtomicBool::new(false);
    let decoded = decode(data, globals, rows, &pool, &mut budget, &cancel);
    let decoded = decoded.map(|(page, partial)| {
        let [stride, height] = page.shape();
        let rows = (0..rows.unwrap_or(height)).map(|y| {
            let mut row = vec![0; stride];
            page.write_row(y, &mut row);
            row.iter().map(|byte| !byte).collect()
        });
        (rows.collect(), partial)
    });
    assert_eq!(pool.usage().live, 0, "緩衝區應全部歸還");
    decoded
}

struct Sample {
    data: Vec<u8>,
    globals: Option<Vec<u8>>,
    /// 每列最後一個位元組中有意義的位元。
    mask: u8,
    rows: Vec<Vec<u8>>,
}

impl Sample {
    fn matches(&self, mut rows: Vec<Vec<u8>>) -> bool {
        for row in &mut rows {
            *row.last_mut().expect("寬度大於零") &= self.mask;
        }
        rows == self.rows
    }
}

fn samples() -> BTreeMap<String, Sample> {
    let mut samples = BTreeMap::new();
    for entry in fs::read_dir(FIXTURES).expect("樣本資料夾") {
        let path = entry.expect("樣本").path();
        if path.extension().is_none_or(|extension| extension != "pbm") {
            continue;
        }
        let name = path
            .file_stem()
            .expect("檔名")
            .to_string_lossy()
            .into_owned();
        let (mask, rows) = bitmap(&path);
        let sample = Sample {
            data: fs::read(path.with_extension("jb2")).expect("JBIG2 資料"),
            globals: fs::read(path.with_extension("globals")).ok(),
            mask,
            rows,
        };
        samples.insert(name, sample);
    }
    samples
}

fn bitmap(path: &Path) -> (u8, Vec<Vec<u8>>) {
    let bytes = fs::read(path).expect("預期影像");
    let mut lines = bytes.splitn(3, |byte| *byte == b'\n');
    assert_eq!(lines.next(), Some(&b"P4"[..]));
    let size = std::str::from_utf8(lines.next().expect("尺寸")).expect("ASCII");
    let width: usize = size.split(' ').next().expect("寬").parse().expect("數字");
    let rows = lines.next().expect("像素").chunks(width.div_ceil(8));
    let mask = 0xff_u8 << ((8 - width % 8) % 8);
    (mask, rows.map(<[u8]>::to_vec).collect())
}

fn segments(mut data: &[u8]) -> Vec<(Segment<'_>, &[u8])> {
    let mut found = Vec::new();
    while let Some((segment, rest)) = segment(data) {
        found.push((segment, &data[..data.len() - rest.len()]));
        data = rest;
    }
    found
}

fn art(rows: &[Vec<u8>]) -> String {
    let mut art = String::new();
    for row in rows {
        for byte in row {
            write!(art, "{byte:08b}").expect("可寫入字串");
        }
        art.push('\n');
    }
    art.replace('0', ".").replace('1', "#")
}

/// `h1.jb2` 是 §H.1 的完整位元流，前 13 個位元組是檔案標頭。`h5.txt` 是圖 H.5。
#[test]
#[ignore = "需要自行取得的 T.88 附錄 H 資料"]
fn the_annex_h_stream_is_decoded() {
    let data = annex("h1.jb2");
    let all = segments(&data[13..]);
    assert_eq!(all.len(), 21);
    let globals = all[0].1;
    let page = |range: std::ops::Range<usize>| -> Vec<u8> {
        all[range]
            .iter()
            .flat_map(|(_, bytes)| bytes.to_vec())
            .collect()
    };
    // 第一頁為霍夫曼與 MMR 編碼，第二頁以算術編碼表示相同的影像。
    let (huffman, partial) = run(&page(1..8), Some(globals), None).expect("第一頁");
    assert!(!partial);
    let (arithmetic, partial) = run(&page(8..15), Some(globals), None).expect("第二頁");
    assert!(!partial);
    assert_eq!(huffman.len(), 56);
    assert_eq!(art(&huffman), art(&arithmetic));
    // 圖 H.5：第三頁以精修與彙整的符號組成。
    let (refined, partial) = run(&page(15..21), None, None).expect("第三頁");
    assert!(!partial);
    let expected = annex("h5.txt");
    assert_eq!(art(&refined).as_bytes(), expected);
}

/// 涵蓋每一類編碼。預期影像由編碼器的來源像素得出。
#[test]
fn every_kind_of_region_matches_its_source() {
    let samples = samples();
    assert!(samples.len() > 50, "{}", samples.len());
    let mut failed = Vec::new();
    for (name, sample) in &samples {
        match run(&sample.data, sample.globals.as_deref(), None) {
            Ok((rows, false)) if sample.matches(rows.clone()) => {}
            Ok((_, partial)) => failed.push(format!("{name}（像素不同，遺漏 {partial}）")),
            Err(error) => failed.push(format!("{name}（{error:?}）")),
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn standard_tables_have_no_gaps() {
    let pool = BufferPool::new(1 << 20);
    let mut budget = Budget::new(Limits::default());
    let cancel = AtomicBool::new(false);
    let mut env = Env {
        pool: &pool,
        budget: &mut budget,
        cancel: &cancel,
    };
    for number in 1..=15 {
        huffman::check_standard(number);
        huffman::Table::standard(number, &mut env).expect("有效的標準表格");
    }
}

#[test]
fn damaged_streams_never_panic() {
    for (name, sample) in samples() {
        let globals = sample.globals.as_deref();
        let height = Some(sample.rows.len());
        for at in (0..sample.data.len()).step_by(5) {
            let mut broken = sample.data.clone();
            broken[at] ^= 0x5a;
            for data in [&broken, &sample.data[..at]] {
                if let Ok((rows, _)) = run(data, globals, height) {
                    assert_eq!(rows.len(), sample.rows.len(), "{name}");
                }
            }
        }
    }
}

#[test]
fn decoded_rows_survive_a_cut() {
    let samples = samples();
    for name in ["generic-t0", "generic-t2-typical", "generic-mmr"] {
        let sample = &samples[name];
        let half = &sample.data[..sample.data.len() / 2];
        let (rows, partial) = run(half, None, None).expect("保留前半");
        assert!(partial, "{name}");
        let same = rows.iter().zip(&sample.rows).take_while(|(a, b)| {
            let mask = sample.mask;
            a[..9] == b[..9] && a[9] & mask == b[9]
        });
        let same = same.count();
        assert!((8..40).contains(&same), "{name}：{same} 列");
        assert!(
            rows[same + 2..]
                .iter()
                .all(|row| row.iter().all(|byte| *byte == 0))
        );
    }
    // 第二個字典損壞時，其他區域不受影響。
    let sample = &samples["page-or"];
    let all = segments(&sample.data);
    let mut data = Vec::new();
    for (segment, bytes) in &all {
        data.extend_from_slice(bytes);
        if segment.number == 1 {
            data.extend_from_slice(&[0, 0, 0, 90, 0, 0, 1, 0, 0, 0, 3, 1, 2, 3]);
        }
    }
    let (rows, partial) = run(&data, None, None).expect("略過損壞的字典");
    assert!(partial && sample.matches(rows));
}

#[test]
fn unsupported_and_oversized_streams_are_rejected() {
    let sample = &samples()["generic-t0"];
    // 頁面資訊 30 個位元組，區段標頭 11 個，區域資訊 17 個。
    let mut extended = sample.data.clone();
    extended[30 + 11 + 17] |= 0x10;
    assert_eq!(run(&extended, None, None).err(), Some(Error::Unsupported));
    let mut huge = sample.data.clone();
    huge[11..19].fill(0x7f);
    assert_eq!(run(&huge, None, None).err(), Some(Error::Malformed));
    assert_eq!(run(b"", None, None).err(), Some(Error::Malformed));
}
