//! 將 Adobe 的 `CMap` 與 UCS2 對照轉成引擎內嵌的 `cmaps.bin`。格式見 ADR-032 §2。
//!
//! 用法：cargo run --release --locked --manifest-path scripts/cmap/Cargo.toml -- \
//!       <cmap-resources 資料夾> <mapping-resources-pdf 資料夾> <輸出檔>
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::error::Error;
use std::io::Write;
use std::path::Path;

use flate2::Compression;
use flate2::write::ZlibEncoder;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// ISO 32000-1 表 118 的名稱，Identity 除外，依字集分組。
const TABLE_118: [(&str, &str, &str); 4] = [
    (
        "GB1",
        "Adobe-GB1-6",
        "GB-EUC-H GB-EUC-V GBpc-EUC-H GBpc-EUC-V GBK-EUC-H GBK-EUC-V GBKp-EUC-H GBKp-EUC-V \
         GBK2K-H GBK2K-V UniGB-UCS2-H UniGB-UCS2-V UniGB-UTF16-H UniGB-UTF16-V",
    ),
    (
        "CNS1",
        "Adobe-CNS1-7",
        "B5pc-H B5pc-V HKscs-B5-H HKscs-B5-V ETen-B5-H ETen-B5-V ETenms-B5-H ETenms-B5-V \
         CNS-EUC-H CNS-EUC-V UniCNS-UCS2-H UniCNS-UCS2-V UniCNS-UTF16-H UniCNS-UTF16-V",
    ),
    (
        "Japan1",
        "Adobe-Japan1-7",
        "83pv-RKSJ-H 90ms-RKSJ-H 90ms-RKSJ-V 90msp-RKSJ-H 90msp-RKSJ-V 90pv-RKSJ-H Add-RKSJ-H \
         Add-RKSJ-V EUC-H EUC-V Ext-RKSJ-H Ext-RKSJ-V H V UniJIS-UCS2-H UniJIS-UCS2-V \
         UniJIS-UCS2-HW-H UniJIS-UCS2-HW-V UniJIS-UTF16-H UniJIS-UTF16-V",
    ),
    (
        "Korea1",
        "Adobe-Korea1-2",
        "KSC-EUC-H KSC-EUC-V KSCms-UHC-H KSCms-UHC-V KSCms-UHC-HW-H KSCms-UHC-HW-V KSCpc-EUC-H \
         UniKS-UCS2-H UniKS-UCS2-V UniKS-UTF16-H UniKS-UTF16-V",
    ),
];

/// 字碼的位元組數與數值。
type Code = (usize, u32);

#[derive(Default)]
struct Source {
    vertical: bool,
    parent: String,
    spaces: Vec<(Vec<u8>, Vec<u8>)>,
    cids: BTreeMap<Code, u32>,
    notdefs: BTreeMap<Code, u32>,
    /// 目的為 UTF-16BE 的對照。
    texts: BTreeMap<Code, Vec<u8>>,
}

fn hex(token: &str) -> Result<Vec<u8>> {
    let digits = token
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'));
    let digits = digits.ok_or_else(|| format!("不是十六進位字串：{token}"))?;
    let pairs = (0..digits.len()).step_by(2);
    let bytes = pairs.map(|at| u8::from_str_radix(&digits[at..at + 2], 16));
    Ok(bytes.collect::<std::result::Result<_, _>>()?)
}

fn number(bytes: &[u8]) -> Code {
    let value = bytes
        .iter()
        .fold(0, |value, &byte| value << 8 | u32::from(byte));
    (bytes.len(), value)
}

/// 範圍內的字碼。依格式只有最後一個位元組可以不同。
fn span(first: &str, last: &str) -> Result<(usize, u32, u32)> {
    let (first, last) = (hex(first)?, hex(last)?);
    let head = first.len() - 1;
    if first.len() != last.len() || first[..head] != last[..head] || first > last {
        return Err("範圍跨越最後一個位元組以外的部分".into());
    }
    let (length, start) = number(&first);
    Ok((length, start, number(&last).1))
}

fn parse(text: &str) -> Result<Source> {
    let mut source = Source::default();
    let mut tokens = text
        .lines()
        .filter(|line| !line.starts_with('%'))
        .flat_map(str::split_whitespace);
    let mut last = "";
    while let Some(token) = tokens.next() {
        match token {
            "usecmap" => last.trim_start_matches('/').clone_into(&mut source.parent),
            "/WMode" => source.vertical = tokens.next() == Some("1"),
            _ => {}
        }
        last = token;
        let Some(section) = token.strip_prefix("begin") else {
            continue;
        };
        let end = format!("end{section}");
        let width = match section {
            "codespacerange" | "cidchar" | "notdefchar" | "bfchar" => 2,
            "cidrange" | "notdefrange" | "bfrange" => 3,
            _ => continue,
        };
        let mut row = Vec::new();
        for token in tokens.by_ref().take_while(|token| *token != end) {
            row.push(token);
            if row.len() < width {
                continue;
            }
            source.add(section, &row)?;
            row.clear();
        }
        if !row.is_empty() {
            return Err(format!("{section} 的項目不完整").into());
        }
    }
    Ok(source)
}

impl Source {
    fn add(&mut self, section: &str, row: &[&str]) -> Result<()> {
        if section == "codespacerange" {
            self.spaces.push((hex(row[0])?, hex(row[1])?));
            return Ok(());
        }
        let (length, first, last) = span(row[0], row[row.len() - 2])?;
        let value = row[row.len() - 1];
        for code in first..=last {
            let key = (length, code);
            match section {
                "cidchar" | "cidrange" => {
                    self.cids.insert(key, value.parse::<u32>()? + code - first);
                }
                "notdefchar" | "notdefrange" => {
                    self.notdefs.insert(key, value.parse()?);
                }
                _ => {
                    let mut text = hex(value)?;
                    // 來源的範圍會跨越 256 的倍數，因此由最後一個 UTF-16 單位遞增。
                    let end = text.last_chunk_mut::<2>().ok_or("空的文字")?;
                    let step = u16::try_from(code - first)?;
                    let unit = u16::from_be_bytes(*end).checked_add(step);
                    *end = unit.ok_or("文字超出 16 位元")?.to_be_bytes();
                    self.texts.insert(key, text);
                }
            }
        }
        Ok(())
    }
}

fn varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    out.push(value.to_le_bytes()[0]);
}

fn signed(out: &mut Vec<u8>, value: i64) -> Result<()> {
    varint(
        out,
        u32::try_from(if value < 0 { -2 * value - 1 } else { 2 * value })?,
    );
    Ok(())
}

/// 依字碼長度分組，合併連續的項目。`step` 為 1 時值隨字碼遞增，為 0 時固定。
fn table(out: &mut Vec<u8>, map: &BTreeMap<Code, u32>, step: u32) -> Result<()> {
    for length in 1..=4 {
        let mut spans: Vec<(u32, u32, u32)> = Vec::new();
        for (&(_, code), &value) in map.range((length, 0)..=(length, u32::MAX)) {
            match spans.last_mut() {
                Some((first, last, start))
                    if *last + 1 == code && *start + step * (code - *first) == value =>
                {
                    *last = code;
                }
                _ => spans.push((code, code, value)),
            }
        }
        varint(out, u32::try_from(spans.len())?);
        let (mut next, mut expected) = (0, 0);
        for (first, last, value) in spans {
            varint(out, first - next);
            varint(out, last - first);
            signed(out, i64::from(value) - i64::from(expected))?;
            next = last + 1;
            expected = value + step * (last - first + 1);
        }
    }
    Ok(())
}

fn encode(source: &Source) -> Result<Vec<u8>> {
    let mut out = vec![
        u8::from(source.vertical),
        u8::try_from(source.parent.len())?,
    ];
    out.extend(source.parent.bytes());
    out.push(u8::try_from(source.spaces.len())?);
    for (low, high) in &source.spaces {
        out.push(u8::try_from(low.len())?);
        out.extend(low);
        out.extend(high);
    }
    table(&mut out, &source.cids, 1)?;
    table(&mut out, &source.notdefs, 0)?;
    Ok(out)
}

/// 只區分字形的異體字選擇符。
fn is_selector(ch: char) -> bool {
    matches!(ch, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

/// 供編輯與搜尋的文字。半形空白的 CID 在來源中是 U+2002，字碼原本是一般空白。
fn plain(text: &str) -> String {
    let chars = text.chars().filter(|&ch| !is_selector(ch));
    chars
        .map(|ch| if ch == '\u{2002}' { ' ' } else { ch })
        .collect()
}

/// UCS2 對照：單一字元存成範圍，其餘存成字串。
fn encode_texts(source: &Source) -> Result<Vec<u8>> {
    let (mut single, mut strings) = (BTreeMap::new(), Vec::new());
    for (&(length, cid), text) in &source.texts {
        let units = text
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
        let text: String = char::decode_utf16(units).collect::<std::result::Result<_, _>>()?;
        let text = plain(&text);
        if text.chars().any(|ch| ch == '\u{fffd}' || ch.is_control()) {
            continue;
        }
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(ch), None) => {
                single.insert((length, cid), u32::from(ch));
            }
            (Some(_), Some(_)) => strings.push((cid, text)),
            _ => return Err("空的文字".into()),
        }
    }
    let mut out = Vec::new();
    table(&mut out, &single, 1)?;
    varint(&mut out, u32::try_from(strings.len())?);
    let mut next = 0;
    for (cid, text) in strings {
        varint(&mut out, cid - next);
        out.push(u8::try_from(text.len())?);
        out.extend(text.bytes());
        next = cid + 1;
    }
    Ok(out)
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [cmaps, texts, output] = args.as_slice() else {
        return Err("用法：<cmap-resources> <mapping-resources-pdf> <輸出檔>".into());
    };
    let mut entries = Vec::new();
    for (ordering, folder, names) in TABLE_118 {
        for name in names.split_whitespace() {
            let path = Path::new(cmaps).join(folder).join("CMap").join(name);
            let source = parse(&std::fs::read_to_string(path)?)?;
            entries.push((name.to_owned(), encode(&source)?));
        }
        let name = format!("Adobe-{ordering}-UCS2");
        let path = Path::new(texts).join("pdf2unicode").join(&name);
        entries.push((
            name,
            encode_texts(&parse(&std::fs::read_to_string(path)?)?)?,
        ));
    }
    let (mut directory, mut body) = (Vec::new(), Vec::new());
    varint(&mut directory, u32::try_from(entries.len())?);
    let mut raw = 0;
    for (name, data) in &entries {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(data)?;
        let packed = encoder.finish()?;
        directory.push(u8::try_from(name.len())?);
        directory.extend(name.bytes());
        varint(&mut directory, u32::try_from(packed.len())?);
        varint(&mut directory, u32::try_from(data.len())?);
        body.extend(packed);
        raw += data.len();
    }
    directory.extend(body);
    std::fs::write(output, &directory)?;
    println!(
        "{} 項，{} 位元組（解壓縮後 {raw}）",
        entries.len(),
        directory.len()
    );
    Ok(())
}
