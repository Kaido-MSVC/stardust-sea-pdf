//! 自研引擎的命令列探查入口。
#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use stardust_sea_pdf::jpg::Quality;
use stardust_sea_pdf::pages::{self, PageReport};
use stardust_sea_pdf::{Result, convert, output};
use stardust_sea_pdf_engine::candidate::Dpi;
use stardust_sea_pdf_engine::document::{PdfDocument, ReadError};
use stardust_sea_pdf_engine::{InstalledFonts, Limits, MAX_INPUT_BYTES};

const USAGE: &str = "用法：stardust-sea-pdf --inspect <PDF 路徑>\n      stardust-sea-pdf --convert <PDF 路徑> <DOCX 路徑> [--dpi 144|200|300] [--system-fonts]\n      stardust-sea-pdf --odt <PDF 路徑> <ODT 路徑> [--dpi 144|200|300] [--system-fonts]\n      stardust-sea-pdf --markdown <PDF 路徑> <MD 路徑> [--dpi 144|200|300] [--system-fonts]（--dpi 為圖形轉成圖片的解析度，預設 200）\n      stardust-sea-pdf --render-candidate <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--system-fonts]（驗收用，逐頁輸出 PNG，預設 144）\n      stardust-sea-pdf --jpg <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--quality 1-100] [--system-fonts]（逐頁輸出 JPG，預設 144 DPI、品質 90。--system-fonts 以已安裝的同名字型繪製未嵌入的字型）";

/// 輸出資料夾之後的參數。
#[derive(Debug, PartialEq, Eq)]
struct Options {
    dpi: Option<Dpi>,
    quality: Option<Quality>,
    system_fonts: bool,
}

/// 沒有指定的參數為 `None` 或預設值。重複、缺值或無法辨識時整體為 `None`。
fn options(rest: &[OsString]) -> Option<Options> {
    let (mut dpi, mut quality, mut system_fonts) = (None, None, false);
    let mut rest = rest.iter();
    while let Some(name) = rest.next() {
        if name == "--system-fonts" && !system_fonts {
            system_fonts = true;
            continue;
        }
        let value = rest.next()?;
        if name == "--dpi" && dpi.is_none() {
            let found = Dpi::ALL
                .into_iter()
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
    })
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
        writeln!(out, "第 {number} 頁替代字型：{requested} → {installed}")?;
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
    for warning in &document.warnings {
        match warning.page {
            0 => println!("警告：{warning}"),
            page => println!("第 {page} 頁警告：{warning}"),
        }
    }
    Ok(())
}

/// 檢查結構與每頁內容串流能否解讀。
fn inspect(input: &[u8], cancel: &AtomicBool) -> std::result::Result<(), ReadError> {
    let mut document = PdfDocument::open(input, Limits::default(), cancel)?;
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

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let (Some(command), Some(path), output) = (args.next(), args.next(), args.next()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest: Vec<_> = args.collect();
    let render = command == "--render-candidate" && output.is_some();
    let export = command == "--jpg" && output.is_some();
    let format = match command.to_str().filter(|_| output.is_some()) {
        Some("--convert") => Some(Format::Docx),
        Some("--odt") => Some(Format::Odt),
        Some("--markdown") => Some(Format::Markdown),
        _ => None,
    };
    let options = options(&rest);
    if !((command == "--inspect" && output.is_none())
        || ((render || format.is_some()) && options.as_ref().is_some_and(|o| o.quality.is_none()))
        || (export && options.is_some()))
    {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let mut input = Vec::new();
    let read_limit = u64::try_from(MAX_INPUT_BYTES + 1).expect("上限加一可表示為 u64");
    if let Err(error) = File::open(&path).and_then(|file| {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "需要一般檔案"));
        }
        // 先配置所需的大小，讀取大檔時不必反覆搬移。
        let size = usize::try_from(metadata.len().min(read_limit)).unwrap_or(0);
        input.try_reserve_exact(size.saturating_add(1))?;
        file.take(read_limit).read_to_end(&mut input)
    }) {
        eprintln!("無法讀取 PDF（{:?}）", error.kind());
        return ExitCode::FAILURE;
    }

    let cancel = AtomicBool::new(false);
    if let Some(output) = output {
        let folder = Path::new(&output);
        let Some(options) = options else {
            return ExitCode::from(2);
        };
        let installed_fonts = options
            .system_fonts
            .then(|| Arc::new(InstalledFonts::system()));
        let Some(format) = format else {
            let options = pages::Options {
                dpi: options.dpi.unwrap_or_default(),
                quality: options.quality.unwrap_or_default(),
                installed_fonts,
            };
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
            if let Some(scan) = options.installed_fonts.as_ref().and_then(|f| f.scan()) {
                println!(
                    "已安裝字型：{} 個檔案、{} 個字型，掃描 {:.1} ms",
                    scan.files,
                    scan.faces,
                    milliseconds(scan.elapsed)
                );
            }
            return finish(result);
        };
        let options = convert::Options {
            picture_dpi: options
                .dpi
                .unwrap_or(convert::Options::default().picture_dpi),
            installed_fonts,
        };
        return match convert(&input, folder, format, &options, &cancel) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    match inspect(&input, &cancel) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
