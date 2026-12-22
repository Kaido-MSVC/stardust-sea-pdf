//! 自研引擎的命令列探查入口。
#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use pdfword_engine::document::PdfDocument;
use pdfword_engine::{Limits, MAX_INPUT_BYTES};

const USAGE: &str = "用法：pdfword-cli --inspect <PDF 路徑>\n      pdfword-cli --convert <PDF 路徑> <DOCX 路徑>\n      pdfword-cli --render-candidate <PDF 路徑> <既有資料夾>（驗收用，逐頁輸出 PNG）";

/// 任何一頁未能輸出都以失敗結束。
fn render_pages(input: &[u8], folder: &Path, cancel: &AtomicBool) -> ExitCode {
    match pdfword::pages::render(input, folder, cancel, io::stdout().lock()) {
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
    let (Some(command), Some(path), output, None) =
        (args.next(), args.next(), args.next(), args.next())
    else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if !((command == "--inspect" && output.is_none())
        || ((command == "--convert" || command == "--render-candidate") && output.is_some()))
    {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let mut input = Vec::new();
    let read_limit = u64::try_from(MAX_INPUT_BYTES + 1).expect("128 MiB 加一可表示為 u64");
    if let Err(error) = File::open(path).and_then(|file| {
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
        if command == "--render-candidate" {
            return render_pages(&input, Path::new(&output), &cancel);
        }
        let result = pdfword::convert::prepare(&input, &cancel).and_then(|(pages, size)| {
            pdfword::output::commit_docx(Path::new(&output), &pages, size, &cancel)
                .map_err(|error| format!("無法提交 DOCX（{}）", error.kind()))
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
