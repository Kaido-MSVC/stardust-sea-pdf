//! 自研引擎的命令列探查入口。

use std::env;
use std::fs::File;
use std::io::{self, Read};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use pdfword_engine::{Limits, MAX_INPUT_BYTES, syntax};

const USAGE: &str = "用法：pdfword-cli --inspect <PDF 路徑>";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let (Some(command), Some(path), None) = (args.next(), args.next(), args.next()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if command != "--inspect" {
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

    match syntax::inspect(&input, Limits::default(), &AtomicBool::new(false)) {
        Ok(structure) => {
            let [major, minor] = structure.version;
            println!(
                "PDF {major}.{minor}，startxref 位移 {}",
                structure.startxref
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
