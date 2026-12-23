//! 對本機基準實檔驗證 Scene 可讀性、字碼映射與度量。
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::{env, fs, io};

use stardust_sea_pdf_engine::content::Event;
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::{Limits, Mapping};

const FIXTURES: [(&str, usize); 6] = [
    ("填表範例(贈與稅).pdf", 1),
    ("減免房屋稅申報書(填寫範例).pdf", 2),
    ("減免房屋稅申報書(空白書表).pdf", 2),
    ("空白書表(中英並列).pdf", 1),
    ("遺產稅延期申報申請書(中英文併列).pdf", 3),
    ("遺產稅案件委任書(中英併列).pdf", 1),
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("請提供六份 PDF 的資料夾"))?;
    let cancel = AtomicBool::new(false);
    for (name, expected) in FIXTURES {
        let data = fs::read(root.join(name))?;
        let mut doc = PdfDocument::open(&data, Limits::default(), &cancel)?;
        if doc.pages().len() != expected {
            return Err(io::Error::other(format!("{name} 頁數與基準不符")).into());
        }
        for index in 0..expected {
            let scene = doc.read_scene(index)?;
            let text_count = scene.events.iter().try_fold(0, |count, event| {
                let Event::Text(text) = event else {
                    return Ok(count);
                };
                if text.cluster.mapping == Mapping::Unknown || text.bounds.is_none() {
                    return Err(io::Error::other(format!(
                        "{name} 第 {} 頁缺少字形證據",
                        index + 1
                    )));
                }
                Ok(count + 1)
            })?;
            if text_count == 0 {
                return Err(io::Error::other(format!("{name} 第 {} 頁沒有文字", index + 1)).into());
            }
            println!(
                "{name} 第 {} 頁，事件 {}、文字群組 {text_count}",
                index + 1,
                scene.events.len()
            );
        }
    }
    Ok(())
}
