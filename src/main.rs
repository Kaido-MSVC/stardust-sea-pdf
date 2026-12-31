//! 自研引擎的命令列探查入口。
#![forbid(unsafe_code)]

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use stardust_sea_pdf::pages::{self, PageReport, Quality};
use stardust_sea_pdf::reader::Reader;
use stardust_sea_pdf::{Dpi, InstalledFonts, Password, Result, convert, output, text};
use stardust_sea_pdf_engine::document::{PdfDocument, ReadError};
use stardust_sea_pdf_engine::{Limits, MAX_INPUT_BYTES};

mod arrange;
mod summary;

const USAGE: &str = "用法：stardust-sea-pdf --inspect <PDF 路徑> [--password-stdin]\n      stardust-sea-pdf --convert <PDF 路徑> <DOCX 路徑> [--dpi 144|200|300] [--system-fonts] [--password-stdin]\n      stardust-sea-pdf --odt <PDF 路徑> <ODT 路徑> [--dpi 144|200|300] [--system-fonts] [--password-stdin]\n      stardust-sea-pdf --markdown <PDF 路徑> <MD 路徑> [--dpi 144|200|300] [--system-fonts] [--password-stdin]（--dpi 為圖形轉成圖片的解析度，預設 200）\n      stardust-sea-pdf --render-candidate <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--system-fonts] [--password-stdin]（驗收用，逐頁輸出 PNG，預設 144）\n      stardust-sea-pdf --jpg <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--quality 1-100] [--system-fonts] [--password-stdin]（逐頁輸出 JPG，預設 144 DPI、品質 90。--system-fonts 以已安裝的同名字型繪製未嵌入的字型）\n      stardust-sea-pdf --text <PDF 路徑> <TXT 路徑> [--password-stdin]（輸出 UTF-8 純文字，包含看不見的辨識文字）\n      stardust-sea-pdf --info <PDF 路徑> [--password-stdin]（列出文件資訊、書籤、頁面標籤與附件）\n      stardust-sea-pdf --decrypt <PDF 路徑> <輸出 PDF 路徑> [--password-stdin]（輸出沒有加密的 PDF）\n      stardust-sea-pdf --merge <PDF 路徑> <PDF 路徑>... <輸出 PDF 路徑> [--password-stdin]（依序合併）\n      stardust-sea-pdf --split <PDF 路徑> <既有資料夾> [--every 頁數 | --ranges 頁碼/頁碼/...] [--password-stdin]（分割，預設每頁一份）\n      stardust-sea-pdf --pages <PDF 路徑> <輸出 PDF 路徑> <頁碼> [--delete] [--password-stdin]（依列出的順序輸出頁面，--delete 則刪除列出的頁面）\n      stardust-sea-pdf --rotate <PDF 路徑> <輸出 PDF 路徑> <90|180|270> [--pages 頁碼] [--password-stdin]（順時針旋轉，預設所有頁面）\n頁碼寫成 1-3,5,8- 的形式，8- 表示到最後一頁，3-1 表示反向\n--password-stdin 由標準輸入讀取一行作為密碼，--merge 則每個 PDF 一行，沒有密碼的留空行";

/// 由標準輸入讀取密碼。參數會留在命令記錄與行程清單，因此不接受直接寫出的密碼。
const PASSWORD: &str = "--password-stdin";

/// 輸出資料夾之後的參數。
#[derive(Debug, PartialEq, Eq)]
struct Options {
    dpi: Option<Dpi>,
    quality: Option<Quality>,
    system_fonts: bool,
    password: bool,
}

/// 沒有指定的參數為 `None` 或預設值。重複、缺值或無法辨識時整體為 `None`。
fn options(rest: &[OsString]) -> Option<Options> {
    let (mut dpi, mut quality) = (None, None);
    let (mut system_fonts, mut password) = (false, false);
    let mut rest = rest.iter();
    while let Some(name) = rest.next() {
        if name == "--system-fonts" && !system_fonts {
            system_fonts = true;
            continue;
        }
        if name == PASSWORD && !password {
            password = true;
            continue;
        }
        let value = rest.next()?;
        if name == "--dpi" && dpi.is_none() {
            let found = Dpi::ALL
                .iter()
                .copied()
                .find(|dpi| *value == *dpi.value().to_string());
            dpi = Some(found?);
        } else if name == "--quality" && quality.is_none() {
            let number = value.to_str()?;
            let parsed: u8 = number.parse().ok()?;
            // 只接受一般寫法，例如不接受 `+90` 與 `090`。
            if number != parsed.to_string() {
                return None;
            }
            quality = Some(Quality::new(parsed)?);
        } else {
            return None;
        }
    }
    Some(Options {
        dpi,
        quality,
        system_fonts,
        password,
    })
}

/// 讀取一行作為密碼，只去掉結尾的換行。
fn read_password(input: impl BufRead) -> std::result::Result<Password, String> {
    match read_line(input)? {
        Line::Password(password) => Ok(password),
        Line::Blank | Line::End => Err("標準輸入沒有密碼".into()),
    }
}

/// 標準輸入的一行。
enum Line {
    Password(Password),
    Blank,
    /// 已沒有資料。
    End,
}

/// 讀取一行密碼。
fn read_line(input: impl BufRead) -> std::result::Result<Line, String> {
    // 多讀換行與一個位元組，才能分辨剛好到達上限的密碼。
    let limit = u64::try_from(Password::MAX_BYTES + 3).unwrap_or(u64::MAX);
    let mut line = Vec::new();
    input
        .take(limit)
        .read_until(b'\n', &mut line)
        .map_err(|error| format!("無法讀取標準輸入（{:?}）", error.kind()))?;
    let text = line.strip_suffix(b"\n").unwrap_or(&line);
    let text = text.strip_suffix(b"\r").unwrap_or(text);
    if text.is_empty() {
        return Ok(if line.is_empty() {
            Line::End
        } else {
            Line::Blank
        });
    }
    // 截斷可能落在字元中間，因此先檢查長度，再檢查編碼。
    Password::new(" ".repeat(text.len())).map_err(|error| error.to_string())?;
    let text = std::str::from_utf8(text).map_err(|_| "標準輸入的密碼不是 UTF-8")?;
    let password = Password::new(text).map_err(|error| error.to_string())?;
    Ok(Line::Password(password))
}

/// 讀取一般檔案。最多讀取輸入上限加一個位元組，超過時由解析器拒絕。
fn read_pdf(path: &Path) -> io::Result<Vec<u8>> {
    let limit = u64::try_from(MAX_INPUT_BYTES + 1).unwrap_or(u64::MAX);
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "需要一般檔案"));
    }
    let mut input = Vec::new();
    // 先配置所需的大小，讀取大檔時不必反覆搬移。
    let size = usize::try_from(metadata.len().min(limit)).unwrap_or(0);
    input.try_reserve_exact(size.saturating_add(1))?;
    file.take(limit).read_to_end(&mut input)?;
    Ok(input)
}

fn milliseconds(time: Duration) -> f64 {
    time.as_secs_f64() * 1e3
}

/// 寫出一頁的結果。效能腳本依此格式解析。
fn print_page(mut out: impl Write, page: &PageReport) -> io::Result<()> {
    let number = page.number;
    match &page.result {
        Ok(written) => {
            let [width, height] = written.size;
            writeln!(
                out,
                "第 {number} 頁 {width}×{height}，替代空白 {}，工作量 {}，\
                 解析 {:.1} ms，渲染 {:.1} ms，寫出 {:.1} ms",
                written.blanks,
                written.work,
                milliseconds(written.parse_time),
                milliseconds(written.render_time),
                milliseconds(written.write_time),
            )?;
        }
        Err(error) => writeln!(out, "第 {number} 頁未輸出：{error}")?,
    }
    for used in &page.substitutions {
        let (requested, installed) = (&used.requested, &used.installed);
        let style = match (used.synthetic_bold, used.synthetic_italic) {
            (true, true) => "（合成粗斜體）",
            (true, false) => "（合成粗體）",
            (false, true) => "（合成斜體）",
            (false, false) => "",
        };
        writeln!(
            out,
            "第 {number} 頁替代字型：{requested} → {installed}{style}"
        )?;
    }
    for warning in &page.warnings {
        if warning.cause.is_document_wide() {
            writeln!(out, "警告：{warning}")?;
        } else {
            writeln!(out, "第 {number} 頁警告：{warning}")?;
        }
    }
    Ok(())
}

/// 有掃描字型時列出結果。
fn print_scan(fonts: &InstalledFonts) {
    if let Some(scan) = fonts.scan() {
        println!(
            "已安裝字型：{} 個檔案、{} 個字型，掃描 {:.1} ms",
            scan.files,
            scan.faces,
            milliseconds(scan.elapsed)
        );
    }
}

/// 任何一頁未能輸出都以失敗結束。
fn finish(result: Result<Vec<PageReport>>) -> ExitCode {
    let pages = match result {
        Ok(pages) => pages,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let failed = pages::failed(&pages);
    if failed == 0 {
        return ExitCode::SUCCESS;
    }
    eprintln!("{} 頁中有 {failed} 頁未輸出", pages.len());
    ExitCode::FAILURE
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Docx,
    Odt,
    Markdown,
}

/// 產生文件，並列出以圖片表達或沒有納入的內容。
fn convert(
    input: &[u8],
    target: &Path,
    format: Format,
    options: &convert::Options,
    cancel: &AtomicBool,
) -> Result<()> {
    let document = convert::prepare(input, options, cancel, |_| {})?;
    match format {
        Format::Docx => output::commit_docx(target, &document, cancel)?,
        Format::Odt => output::commit_odt(target, &document, cancel)?,
        Format::Markdown => output::commit_markdown(target, &document, cancel)?,
    }
    print_warnings(&document.warnings);
    Ok(())
}

fn print_warnings(warnings: &[convert::Warning]) {
    for warning in warnings {
        match warning.page {
            None => println!("警告：{warning}"),
            Some(page) => println!("第 {page} 頁警告：{warning}"),
        }
    }
}

/// 輸出純文字，並列出沒有納入的內容。
fn write_text(
    input: &[u8],
    target: &Path,
    password: Option<&Password>,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut reader = Reader::open(input, password, cancel)?;
    let warnings = output::commit_text(target, &mut reader, &text::Options::default(), |_| {})?;
    print_warnings(&warnings);
    Ok(())
}

/// 檢查結構與每頁內容串流能否解讀。
fn inspect(
    input: &[u8],
    password: Option<&Password>,
    cancel: &AtomicBool,
) -> std::result::Result<(), ReadError> {
    let mut document = PdfDocument::open_with_password(input, Limits::default(), cancel, password)?;
    let count = document.pages().len();
    for index in 0..count {
        document.visit_page_contents(index, |_| {})?;
    }
    let structure = document.structure();
    let version = match structure.version {
        [0, 0] => "（版本號無效）".to_owned(),
        [major, minor] => format!(" {major}.{minor}"),
    };
    println!("PDF{version}，startxref 位移 {}", structure.startxref);
    println!("頁數 {count}");
    for warning in document.warnings() {
        println!("警告：{warning}");
    }
    Ok(())
}

/// 列出文件資訊、書籤、頁面標籤與附件。
fn describe(input: &[u8], password: Option<&Password>, cancel: &AtomicBool) -> Result<()> {
    let mut reader = Reader::open(input, password, cancel)?;
    let info = reader.info()?;
    for warning in reader.warnings() {
        println!("警告：{warning}");
    }
    // 沒有人讀取結果時不視為錯誤。
    let _ = summary::print(&mut io::BufWriter::new(io::stdout().lock()), &info);
    Ok(())
}

/// 輸出解密後的 PDF，並列出與原檔的差別。
fn decrypt(
    input: &[u8],
    target: &Path,
    password: Option<&Password>,
    cancel: &AtomicBool,
) -> Result<()> {
    for warning in output::commit_decrypted(target, input, password, cancel, |_| {})? {
        println!("警告：{warning}");
    }
    Ok(())
}

fn report(result: std::result::Result<(), impl std::fmt::Display>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let Some(command) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let args: Vec<_> = args.collect();
    if !arrange::handles(&command) {
        return convert_file(&command, args);
    }
    let Some(command) = arrange::Command::parse(&command, &args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    report(command.run())
}

fn page_options(
    options: &Options,
    installed_fonts: Option<Arc<InstalledFonts>>,
    password: Option<Password>,
) -> pages::Options {
    pages::Options {
        dpi: options.dpi.unwrap_or_default(),
        quality: options.quality.unwrap_or_default(),
        installed_fonts,
        password,
        ..pages::Options::default()
    }
}

/// 只有一個輸入檔、不改變頁面的命令。
fn convert_file(command: &OsStr, args: Vec<OsString>) -> ExitCode {
    let mut args = args.into_iter();
    let Some(path) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let inspects = command == "--inspect";
    let describes = command == "--info";
    let output = if inspects || describes {
        None
    } else {
        args.next()
    };
    let rest: Vec<_> = args.collect();
    let render = command == "--render-candidate" && output.is_some();
    let export = command == "--jpg" && output.is_some();
    let decrypts = command == "--decrypt" && output.is_some();
    let texts = command == "--text" && output.is_some();
    let format = match command.to_str().filter(|_| output.is_some()) {
        Some("--convert") => Some(Format::Docx),
        Some("--odt") => Some(Format::Odt),
        Some("--markdown") => Some(Format::Markdown),
        _ => None,
    };
    let options = options(&rest);
    if !(((inspects || describes || decrypts || texts) && (rest.is_empty() || rest == [PASSWORD]))
        || ((render || format.is_some()) && options.as_ref().is_some_and(|o| o.quality.is_none()))
        || (export && options.is_some()))
    {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let wanted = options.as_ref().filter(|options| options.password);
    let password = wanted
        .map(|_| read_password(io::stdin().lock()))
        .transpose();
    let password = match password {
        Ok(password) => password,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };

    let input = match read_pdf(Path::new(&path)) {
        Ok(input) => input,
        Err(error) => {
            eprintln!("無法讀取 PDF（{error}）");
            return ExitCode::FAILURE;
        }
    };

    let cancel = AtomicBool::new(false);
    if let Some(output) = output {
        let folder = Path::new(&output);
        if decrypts {
            return report(decrypt(&input, folder, password.as_ref(), &cancel));
        }
        if texts {
            return report(write_text(&input, folder, password.as_ref(), &cancel));
        }
        let Some(options) = options else {
            return ExitCode::from(2);
        };
        let installed_fonts = options
            .system_fonts
            .then(|| Arc::new(InstalledFonts::system()));
        let Some(format) = format else {
            let options = page_options(&options, installed_fonts, password);
            let mut out = io::stdout().lock();
            // 沒有人讀取結果時停止處理。
            let on_page = |page: &PageReport, _| {
                if print_page(&mut out, page).is_err() {
                    cancel.store(true, Ordering::Relaxed);
                }
            };
            let result = if render {
                pages::render(&input, folder, &options, &cancel, on_page)
            } else {
                let stem = Path::new(&path).file_stem().unwrap_or_default();
                pages::export(&input, folder, stem, &options, &cancel, on_page)
            };
            if let Some(fonts) = &options.installed_fonts {
                print_scan(fonts);
            }
            return finish(result);
        };
        let options = convert::Options {
            picture_dpi: options
                .dpi
                .unwrap_or(convert::Options::default().picture_dpi),
            installed_fonts,
            password,
            ..convert::Options::default()
        };
        return report(convert(&input, folder, format, &options, &cancel));
    }
    if describes {
        return report(describe(&input, password.as_ref(), &cancel));
    }
    report(inspect(&input, password.as_ref(), &cancel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_come_from_one_line_of_standard_input() {
        let read = |bytes: &[u8]| read_password(bytes);
        for bytes in [&b""[..], b"\n", b"\r\n", b"\nsecret\n"] {
            assert_eq!(read(bytes).err().as_deref(), Some("標準輸入沒有密碼"));
        }
        for ending in ["", "\n", "\r\n", "\nother"] {
            for length in [1, 9, Password::MAX_BYTES] {
                assert!(read(format!("{}{ending}", "x".repeat(length)).as_bytes()).is_ok());
            }
            let long = format!("{}{ending}", "密".repeat(342));
            let message = read(long.as_bytes()).expect_err("太長");
            assert!(message.starts_with("密碼太長"), "{message}");
        }
        let message = read(b"secret\xff\n").expect_err("不是 UTF-8");
        assert!(!message.contains("secret"), "{message}");

        let parse = |rest: &[&str]| {
            let rest: Vec<_> = rest.iter().map(OsString::from).collect();
            options(&rest).map(|options| options.password)
        };
        assert_eq!(parse(&[]), Some(false));
        assert_eq!(parse(&[PASSWORD]), Some(true));
        assert_eq!(
            parse(&["--dpi", "200", PASSWORD, "--system-fonts"]),
            Some(true)
        );
        assert_eq!(parse(&[PASSWORD, PASSWORD]), None);
        assert_eq!(parse(&["--password", "secret"]), None);
    }

    #[test]
    fn options_accept_only_listed_values() {
        let parse = |rest: &[&str]| {
            let rest: Vec<_> = rest.iter().map(OsString::from).collect();
            options(&rest).map(|o| (o.dpi.unwrap_or_default(), o.quality))
        };
        let quality = |value| Quality::new(value);
        let system_fonts = |rest: &[&str]| {
            let rest: Vec<_> = rest.iter().map(OsString::from).collect();
            options(&rest).map(|o| (o.dpi.unwrap_or_default(), o.system_fonts))
        };
        assert_eq!(system_fonts(&[]), Some((Dpi::D144, false)));
        for rest in [
            &["--system-fonts", "--dpi", "300"][..],
            &["--dpi", "300", "--system-fonts"],
        ] {
            assert_eq!(system_fonts(rest), Some((Dpi::D300, true)));
        }
        assert_eq!(parse(&[]), Some((Dpi::D144, None)));
        assert_eq!(parse(&["--dpi", "200"]), Some((Dpi::D200, None)));
        assert_eq!(parse(&["--dpi", "300"]), Some((Dpi::D300, None)));
        assert_eq!(parse(&["--quality", "1"]), Some((Dpi::D144, quality(1))));
        assert_eq!(
            parse(&["--quality", "100", "--dpi", "300"]),
            Some((Dpi::D300, quality(100)))
        );
        for bad in [
            &["--dpi"][..],
            &["--dpi", "96"],
            &["--dpi", "0144"],
            &["200"],
            &["--dpi", "200", "x"],
            &["--dpi", "200", "--dpi", "200"],
            &["--quality"],
            &["--quality", "0"],
            &["--quality", "101"],
            &["--quality", "090"],
            &["--quality", "+90"],
            &["--quality", "高"],
            &["--quality", "90", "--quality", "90"],
            &["--system-fonts", "--system-fonts"],
            &["--system-fonts", "yes"],
            &["--dpi", "--system-fonts"],
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }
}
