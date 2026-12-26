//! 將 PDF 內每張圖片解碼後的像素寫成 PAM，供 `scripts/jpx/compare.py` 與其他引擎比較。
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use std::{env, fs, io};

use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::content::Event;
use stardust_sea_pdf_engine::document::PdfDocument;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let folder = args
        .next()
        .ok_or_else(|| io::Error::other("用法：dump_images <輸出資料夾> <PDF>..."))?;
    let cancel = AtomicBool::new(false);
    for path in args {
        let data = fs::read(&path)?;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let start = Instant::now();
        let mut document = PdfDocument::open(&data, Limits::default(), &cancel)?;
        for page in 0..document.pages().len() {
            let scene = document.read_scene(page)?;
            for warning in &scene.warnings {
                println!("{stem}\t{page}\t警告\t{warning}");
            }
            let images = scene.events.iter().filter_map(|event| match event {
                Event::Image(image) => Some(&image.asset),
                _ => None,
            });
            for (index, asset) in images.enumerate() {
                let (width, height) = (asset.width, asset.height);
                let header = format!(
                    "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
                );
                let target = folder.join(format!("{stem}-{page}-{index}.pam"));
                fs::write(target, [header.as_bytes(), asset.rgba()].concat())?;
            }
        }
        let usage = document.buffer_usage();
        let elapsed = start.elapsed().as_millis();
        println!(
            "{stem}\t完成\t{elapsed} ms\t緩衝區峰值 {} MiB",
            usage.peak >> 20
        );
    }
    Ok(())
}
