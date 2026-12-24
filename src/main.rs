//! 自研引擎的命令列探查入口。
#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use stardust_sea_pdf::jpg::Quality;
use stardust_sea_pdf::pages::{self, Outcome};
use stardust_sea_pdf_engine::candidate::Dpi;
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{InstalledFonts, Limits, MAX_INPUT_BYTES};

const USAGE: &str = "用法：stardust-sea-pdf --inspect <PDF 路徑>\n      stardust-sea-pdf --convert <PDF 路徑> <DOCX 路徑>\n      stardust-sea-pdf --render-candidate <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--system-fonts]（驗收用，逐頁輸出 PNG，預設 144）\n      stardust-sea-pdf --jpg <PDF 路徑> <既有資料夾> [--dpi 144|200|300] [--quality 1-100] [--system-fonts]（逐頁輸出 JPG，預設 144 DPI、品質 90。--system-fonts 以已安裝的同名字型繪製未嵌入的字型）";

/// 輸出資料夾之後的參數。
#[derive(Debug, PartialEq, Eq)]
struct Options {
    dpi: Dpi,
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
        dpi: dpi.unwrap_or_default(),
        quality,
        system_fonts,
    })
}

/// 任何一頁未能輸出都以失敗結束。
fn finish(result: Result<Outcome, String>) -> ExitCode {
    match result {
        Ok(outcome) if outcome.failed == 0 => ExitCode::SUCCESS,
        Ok(outcome) => {
            eprintln!("{} 頁中有 {} 頁未輸出", outcome.pages, outcome.failed);
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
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
    let options = options(&rest);
    if !((command == "--inspect" && output.is_none())
        || (command == "--convert" && output.is_some() && rest.is_empty())
        || (render && options.as_ref().is_some_and(|o| o.quality.is_none()))
        || (export && options.is_some()))
    {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let mut input = Vec::new();
    let read_limit = u64::try_from(MAX_INPUT_BYTES + 1).expect("128 MiB 加一可表示為 u64");
    if let Err(error) = File::open(&path).and_then(|file| {
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "需要一般檔案"));
        }
        file.take(read_limit).read_to_end(&mut input)
    }) {
        eprintln!("無法讀取 PDF（{:?}）", error.kind());
        return ExitCode::FAILURE;
    }

    let cancel = AtomicBool::new(false);
    if let Some(output) = output {
        let folder = Path::new(&output);
        if let Some(options) = options.filter(|_| render || export) {
            let options = pages::Options {
                dpi: options.dpi,
                quality: options.quality.unwrap_or_default(),
                installed_fonts: options
                    .system_fonts
                    .then(|| Arc::new(InstalledFonts::system())),
            };
            let report = io::stdout().lock();
            let result = if render {
                pages::render(&input, folder, &options, &cancel, report)
            } else {
                let stem = Path::new(&path).file_stem().unwrap_or_default();
                pages::export(&input, folder, stem, &options, &cancel, report)
            };
            if let Some(scan) = options.installed_fonts.as_ref().and_then(|f| f.scan()) {
                println!(
                    "已安裝字型：{} 個檔案、{} 個字型，掃描 {:.1} ms",
                    scan.files,
                    scan.faces,
                    scan.elapsed.as_secs_f64() * 1e3
                );
            }
            return finish(result);
        }
        let result = stardust_sea_pdf::convert::prepare(&input, &cancel).and_then(|document| {
            let (pages, size) = (&document.pages, document.body_size);
            stardust_sea_pdf::output::commit_docx(Path::new(&output), pages, size, &cancel)
                .map_err(|error| format!("無法提交 DOCX（{}）", error.kind()))?;
            for warning in &document.warnings {
                println!("{warning}");
            }
            Ok(())
        });
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    match PdfDocument::open(&input, Limits::default(), &cancel) {
        Ok(mut document) => {
            let count = document.pages().len();
            for index in 0..count {
                if let Err(error) = document.visit_page_contents(index, |_| {}) {
                    eprintln!("{error}");
                    return ExitCode::FAILURE;
                }
            }
            let structure = document.structure();
            let [major, minor] = structure.version;
            println!(
                "PDF {major}.{minor}，startxref 位移 {}",
                structure.startxref
            );
            println!("頁數 {count}");
            ExitCode::SUCCESS
        }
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
            options(&rest).map(|o| (o.dpi, o.quality))
        };
        let quality = |value| Quality::new(value);
        let system_fonts = |rest: &[&str]| {
            let rest: Vec<_> = rest.iter().map(OsString::from).collect();
            options(&rest).map(|o| (o.dpi, o.system_fonts))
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
