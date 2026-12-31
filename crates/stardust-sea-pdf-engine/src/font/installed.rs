//! 已安裝字型的名稱索引與載入。字型檔視為不可信輸入，只讀取、只用於繪圖。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use skrifa::FontRef;
use skrifa::raw::tables::name::Name;
use skrifa::raw::{FontData, FontRead};

use super::standard::Standard;
use crate::buffers::{BufferPool, ManagedVec};
use crate::content::FontStyle;
use crate::syntax::object::cancelled;
use crate::{Error, Result};

/// 索引的檔案數上限。
const MAX_FILES: usize = 8192;
/// 單一字型集的字型數上限。
const MAX_FACES: u32 = 64;
const MAX_TABLES: usize = 256;
/// 單一 `name` 表的位元組上限。
const MAX_NAMES: usize = 1 << 20;
/// 單一字型讀取的名稱紀錄數上限。
const MAX_RECORDS: usize = 1024;
/// 名稱的字元數上限。
const MAX_NAME: usize = 128;
/// 單一字型檔的位元組上限。中文字型集約 20 至 40 MiB。
const MAX_FONT_FILE: usize = 48 << 20;

const FAMILY: u16 = 1;
const FULL_NAME: u16 = 4;
const POSTSCRIPT_NAME: u16 = 6;

/// 常用中文字型的中英文名稱。同一列視為同一個字型。
const ALIASES: [&[&str]; 3] = [
    &["標楷體", "DFKai-SB", "DFKaiShu-SB-Estd-BF"],
    &["新細明體", "PMingLiU"],
    &["細明體", "MingLiU"],
];

/// 已安裝字型的來源與名稱索引。
///
/// 建立時不讀取任何檔案，第一次需要時才掃描，之後沿用。可由多份文件與執行緒共用。
///
/// 只讀取字型，不會寫入任何輸出。結果隨電腦上的字型而異。
#[derive(Debug)]
pub struct InstalledFonts {
    folders: Vec<PathBuf>,
    index: OnceLock<Index>,
}

/// 掃描字型資料夾的統計。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FontScan {
    pub files: usize,
    pub faces: usize,
    pub elapsed: Duration,
}

/// 以已安裝字型替代的未嵌入字型。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FontSubstitution {
    /// PDF 內的字型名稱。
    pub requested: String,
    /// 使用的已安裝字型。
    pub installed: String,
    /// 已安裝的字型不是粗體，由程式加粗筆畫。
    pub synthetic_bold: bool,
    /// 已安裝的字型不是斜體，由程式傾斜字形。
    pub synthetic_italic: bool,
}

#[derive(Debug)]
struct Index {
    files: Vec<PathBuf>,
    faces: HashMap<String, Face>,
    scan: FontScan,
}

#[derive(Debug, Clone)]
struct Face {
    file: usize,
    index: u32,
    name: SharedName,
}

/// 可跨執行緒共用的名稱。
type SharedName = std::sync::Arc<str>;

/// 已讀入文件池的字型。
#[derive(Debug, Clone)]
pub(crate) struct Loaded {
    pub(super) data: Rc<ManagedVec<u8>>,
    pub(super) index: u32,
    pub(super) name: String,
    /// 字型本身不是粗體，繪製時須加粗。
    pub(super) synthetic_bold: bool,
    /// 字型本身不是斜體，繪製時須傾斜。
    pub(super) synthetic_italic: bool,
}

/// 同一份文件已讀入的字型檔。
pub(crate) type Files = HashMap<usize, Rc<ManagedVec<u8>>>;

impl InstalledFonts {
    /// Windows 的系統與使用者字型資料夾。其他作業系統沒有預設資料夾。
    #[must_use]
    pub fn system() -> Self {
        let folder = |variable: &str, rest: &str| {
            let root = std::env::var_os(variable).filter(|root| !root.is_empty())?;
            Some(PathBuf::from(root).join(rest))
        };
        let folders = if cfg!(windows) {
            [
                folder("SystemRoot", "Fonts"),
                folder("LOCALAPPDATA", "Microsoft\\Windows\\Fonts"),
            ]
            .into_iter()
            .flatten()
            .collect()
        } else {
            Vec::new()
        };
        Self::from_folders(folders)
    }

    /// 只使用指定的資料夾，不含子資料夾。名稱重複時以先列出的資料夾為準。
    #[must_use]
    pub fn from_folders(folders: Vec<PathBuf>) -> Self {
        Self {
            folders,
            index: OnceLock::new(),
        }
    }

    /// 掃描的統計。尚未需要字型時為 `None`。
    #[must_use]
    #[doc(hidden)]
    pub fn scan(&self) -> Option<FontScan> {
        self.index.get().map(|index| index.scan)
    }

    fn index(&self, cancel: &AtomicBool) -> Result<&Index> {
        if let Some(index) = self.index.get() {
            return Ok(index);
        }
        let built = Index::build(&self.folders, cancel)?;
        Ok(self.index.get_or_init(|| built))
    }

    /// 依 PDF 的字型名稱尋找並讀入字型。沒有相符的項目時為 `None`。
    ///
    /// 名稱要求粗體或斜體而沒有時，使用同名的其他字型並標示缺少的樣式，見 ADR-035。
    /// `declared` 是描述子宣告的樣式。
    ///
    /// 找到但無法讀取時回報 [`Error::Render`]。
    pub(crate) fn load(
        &self,
        name: &[u8],
        declared: FontStyle,
        files: &mut Files,
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
    ) -> Result<Option<Loaded>> {
        let index = self.index(cancel)?;
        let find = |name: &[u8]| {
            let names = candidates(name);
            names.iter().find_map(|name| index.faces.get(name))
        };
        let (face, wanted) = if let Some(face) = find(name) {
            // 名稱已指明樣式時，相符的字型就是所要的字型。
            let named = |style: &[u8]| {
                name.windows(style.len())
                    .any(|part| part.eq_ignore_ascii_case(style))
            };
            let wanted = FontStyle {
                bold: declared.bold && !named(b"bold"),
                italic: declared.italic && !named(b"italic") && !named(b"oblique"),
            };
            (face, wanted)
        } else {
            let mut plainer = plainer(name).into_iter();
            let Some((face, lost)) = plainer.find_map(|(name, lost)| Some((find(&name)?, lost)))
            else {
                return Ok(None);
            };
            let wanted = FontStyle {
                bold: lost.bold || declared.bold,
                italic: lost.italic || declared.italic,
            };
            (face, wanted)
        };
        let data = if let Some(data) = files.get(&face.file) {
            Rc::clone(data)
        } else {
            let path = index.files.get(face.file).ok_or(Error::Render)?;
            let data = Rc::new(read_file(path, pool, cancel)?);
            files.try_reserve(1).map_err(|_| Error::Limit)?;
            files.insert(face.file, Rc::clone(&data));
            data
        };
        let actual = if wanted.bold || wanted.italic {
            FontRef::from_index(&data, face.index)
                .map(|font| super::embedded::face_style(&font))
                .unwrap_or_default()
        } else {
            FontStyle::default()
        };
        Ok(Some(Loaded {
            synthetic_bold: wanted.bold && !actual.bold,
            synthetic_italic: wanted.italic && !actual.italic,
            data,
            index: face.index,
            name: face.name.to_string(),
        }))
    }
}

/// 去掉名稱要求的部分樣式，依序為優先使用的名稱與因此缺少的樣式。
fn plainer(name: &[u8]) -> Vec<(Vec<u8>, FontStyle)> {
    let style = |bold, italic| FontStyle { bold, italic };
    if let Some(family) = name.strip_suffix(b",BoldItalic") {
        // 真正的斜體字形與一般字形不同，粗體則相近，因此先保留斜體。
        return vec![
            ([family, b",Italic"].concat(), style(true, false)),
            ([family, b",Bold"].concat(), style(false, true)),
            (family.to_vec(), style(true, true)),
        ];
    }
    if let Some(family) = name.strip_suffix(b",Bold") {
        return vec![(family.to_vec(), style(true, false))];
    }
    if let Some(family) = name.strip_suffix(b",Italic") {
        return vec![(family.to_vec(), style(false, true))];
    }
    Vec::new()
}

/// 依序嘗試的索引名稱。
fn candidates(name: &[u8]) -> Vec<String> {
    let name = without_subset_tag(name);
    // 樣式不屬於家族名稱，須在比對 Big5 與別名之前分開。
    let styles: [&[u8]; 3] = [b",BoldItalic", b",Bold", b",Italic"];
    for style in styles {
        if let Some(family) = name.strip_suffix(style) {
            let mut names = family_names(family);
            for name in &mut names {
                name.extend(style.iter().copied().map(char::from));
            }
            return names;
        }
    }
    family_names(name)
}

/// 家族名稱、它的別名，以及標準 14 字型的替代名稱。
fn family_names(name: &[u8]) -> Vec<String> {
    // 舊版中文 Windows 產生的 PDF 以 Big5 位元組寫字型名稱。
    let decoded = super::big5_name(name)
        .map(str::to_owned)
        .or_else(|| std::str::from_utf8(name).ok().map(compact));
    let mut names: Vec<String> = decoded.into_iter().collect();
    let aliases = ALIASES
        .iter()
        .filter(|group| names.iter().any(|name| group.contains(&name.as_str())))
        .flat_map(|group| group.iter())
        .map(|&name| name.to_owned())
        .collect::<Vec<_>>();
    names.extend(aliases);
    if let Some(standard) = Standard::from_name(name) {
        names.extend(standard.substitutes().iter().map(|&name| name.to_owned()));
    }
    names
}

/// 去掉子集字型的「六個大寫字母加號」。
pub(super) fn without_subset_tag(name: &[u8]) -> &[u8] {
    match name.split_at_checked(7) {
        Some((tag, rest))
            if tag[6] == b'+'
                && tag[..6].iter().all(u8::is_ascii_uppercase)
                && !rest.is_empty() =>
        {
            rest
        }
        _ => name,
    }
}

/// PDF 的字型名稱依慣例省略空白。
fn compact(name: &str) -> String {
    name.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn read_file(path: &Path, pool: &Rc<BufferPool>, cancel: &AtomicBool) -> Result<ManagedVec<u8>> {
    cancelled(cancel)?;
    let mut file = File::open(path).map_err(|_| Error::Render)?;
    let size = file.metadata().map_err(|_| Error::Render)?.len();
    let size = usize::try_from(size)
        .ok()
        .filter(|&size| size <= MAX_FONT_FILE)
        .ok_or(Error::Render)?;
    let mut data = ManagedVec::new(pool);
    data.resize(size, 0)?;
    file.read_exact(&mut data).map_err(|_| Error::Render)?;
    cancelled(cancel)?;
    Ok(data)
}

impl Index {
    /// 無法讀取或損壞的檔案直接略過。
    fn build(folders: &[PathBuf], cancel: &AtomicBool) -> Result<Self> {
        let start = Instant::now();
        let mut files = Vec::new();
        for folder in folders {
            let Ok(entries) = std::fs::read_dir(folder) else {
                continue;
            };
            let mut found: Vec<_> = entries
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| is_font(path))
                .take(MAX_FILES.saturating_sub(files.len()))
                .collect();
            // 目錄順序不固定，排序後名稱重複時才有一致的結果。
            found.sort();
            files.append(&mut found);
        }
        let mut faces = HashMap::new();
        let mut count = 0;
        for (number, path) in files.iter().enumerate() {
            cancelled(cancel)?;
            for (index, names) in read_names(path).unwrap_or_default() {
                count += 1;
                let Some(name) = names.postscript.or_else(|| names.keys.first().cloned()) else {
                    continue;
                };
                let face = Face {
                    file: number,
                    index,
                    name: SharedName::from(name.as_str()),
                };
                for key in names.keys.into_iter().chain([compact(&name)]) {
                    faces.entry(key).or_insert_with(|| face.clone());
                }
            }
        }
        let scan = FontScan {
            files: files.len(),
            faces: count,
            elapsed: start.elapsed(),
        };
        Ok(Self { files, faces, scan })
    }
}

fn is_font(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["ttf", "ttc", "otf", "otc"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// 一個字型的索引名稱。
#[derive(Debug, Default)]
struct Names {
    postscript: Option<String>,
    keys: Vec<String>,
}

fn read_at(file: &mut File, offset: u32, length: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(u64::from(offset))).ok()?;
    let mut bytes = Vec::new();
    // 先讀再配置，不依宣告的長度預留。
    file.take(u64::try_from(length).ok()?)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() == length).then_some(bytes)
}

fn word(bytes: &[u8], at: usize) -> Option<u16> {
    let bytes = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn long(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// 讀取檔案內每個字型的名稱。只讀表格目錄、`head` 與 `name`。
fn read_names(path: &Path) -> Option<Vec<(u32, Names)>> {
    let mut file = File::open(path).ok()?;
    let header = read_at(&mut file, 0, 12)?;
    let offsets = if header.starts_with(b"ttcf") {
        let count = long(&header, 8)?.min(MAX_FACES);
        let table = read_at(&mut file, 12, usize::try_from(count).ok()? * 4)?;
        table
            .chunks_exact(4)
            .filter_map(|bytes| long(bytes, 0))
            .collect()
    } else {
        vec![0]
    };
    let mut faces = Vec::new();
    for (index, offset) in (0..).zip(offsets) {
        if let Some(names) = face_names(&mut file, offset) {
            faces.push((index, names));
        }
    }
    Some(faces)
}

fn face_names(file: &mut File, offset: u32) -> Option<Names> {
    let header = read_at(file, offset, 12)?;
    let count = usize::from(word(&header, 4)?);
    if count > MAX_TABLES {
        return None;
    }
    let directory = read_at(file, offset.checked_add(12)?, count * 16)?;
    let table = |tag: &[u8; 4]| {
        let record = directory
            .chunks_exact(16)
            .find(|record| record.starts_with(tag))?;
        Some((long(record, 8)?, usize::try_from(long(record, 12)?).ok()?))
    };
    let style = word(&read_at(file, table(b"head")?.0, 46)?, 44)?;
    let suffix = match style & 3 {
        0 => "",
        1 => ",Bold",
        2 => ",Italic",
        _ => ",BoldItalic",
    };
    // 可變字型的預設外觀不一定是一般粗細，只能以 PostScript 名稱指定。
    let variable = table(b"fvar").is_some();
    let (offset, length) = table(b"name").filter(|&(_, length)| length <= MAX_NAMES)?;
    let bytes = read_at(file, offset, length)?;
    let table = Name::read(FontData::new(&bytes)).ok()?;
    let records = bytes.get(table.name_record_byte_range())?.len() / 12;
    if records != usize::from(table.count()) {
        return None;
    }
    let mut names = Names::default();
    for record in table.name_record().iter().take(MAX_RECORDS) {
        let id = record.name_id().to_u16();
        if !record.is_unicode() || !matches!(id, FAMILY | FULL_NAME | POSTSCRIPT_NAME) {
            continue;
        }
        let Ok(text) = record.string(table.string_data()) else {
            continue;
        };
        let name: String = text.chars().take(MAX_NAME + 1).collect();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
        {
            continue;
        }
        let key = compact(&name);
        match id {
            POSTSCRIPT_NAME => {
                names.postscript.get_or_insert(name);
                names.keys.push(key);
            }
            _ if variable => {}
            FAMILY => names.keys.push(format!("{key}{suffix}")),
            _ => names.keys.push(key),
        }
    }
    Some(names)
}
