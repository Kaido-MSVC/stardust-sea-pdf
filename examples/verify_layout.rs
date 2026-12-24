//! 驗證相容版面能在六份基準實檔建構。
#![forbid(unsafe_code)]
use stardust_sea_pdf::{convert, model::Block};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::{env, fs, io};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("請提供基準資料夾"))?;
    let fixtures = [
        ("填表範例(贈與稅).pdf", 1, 1),
        ("減免房屋稅申報書(填寫範例).pdf", 2, 3),
        ("減免房屋稅申報書(空白書表).pdf", 2, 3),
        ("空白書表(中英並列).pdf", 1, 1),
        ("遺產稅延期申報申請書(中英文併列).pdf", 3, 3),
        ("遺產稅案件委任書(中英併列).pdf", 1, 0),
    ];
    let cancel = AtomicBool::new(false);
    for (name, pages, tables) in fixtures {
        let bytes = fs::read(root.join(name))?;
        let layout = convert::prepare(&bytes, &convert::Options::default(), &cancel, |_| {})?.pages;
        let count = layout
            .iter()
            .flat_map(|page| &page.blocks)
            .filter(|block| matches!(block, Block::Table(_)))
            .count();
        if layout.len() != pages || count != tables {
            return Err(io::Error::other(format!(
                "{name} 頁數／表格數不符，實際 {}/{count}",
                layout.len()
            ))
            .into());
        }
        println!("{name} 頁數 {pages}，表格 {tables}");
    }
    Ok(())
}
