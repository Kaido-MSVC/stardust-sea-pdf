//! `--info` 的顯示內容。

use std::io::{self, Write};

use stardust_sea_pdf::info::{Bookmark, Date, Info, Target};

/// 檔案提供的字串不能改變終端機的狀態、換行或文字方向。
fn safe(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\t' | '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => ' ',
            '\u{61c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => char::REPLACEMENT_CHARACTER,
            ch if ch.is_control() => char::REPLACEMENT_CHARACTER,
            ch => ch,
        })
        .collect()
}

pub(crate) fn print(out: &mut impl Write, info: &Info) -> io::Result<()> {
    let date = |date: &Option<Date>| date.as_ref().map(|date| date.raw.clone());
    let fields = [
        ("標題", info.title.clone()),
        ("作者", info.author.clone()),
        ("主旨", info.subject.clone()),
        ("關鍵字", info.keywords.clone()),
        ("建立程式", info.creator.clone()),
        ("產生程式", info.producer.clone()),
        ("建立日期", date(&info.created)),
        ("修改日期", date(&info.modified)),
    ];
    for (name, value) in fields {
        if let Some(value) = value {
            writeln!(out, "{name}：{}", safe(&value))?;
        }
    }
    if !info.bookmarks.is_empty() {
        writeln!(out, "書籤：")?;
        bookmarks(out, &info.bookmarks, 1)?;
    }
    if !info.page_labels.is_empty() {
        writeln!(out, "頁面標籤：")?;
        for (label, page) in info.page_labels.iter().zip(1_usize..) {
            writeln!(out, "  第 {page} 頁：{}", safe(label))?;
        }
    }
    if !info.attachments.is_empty() {
        writeln!(out, "附件：")?;
    }
    for file in &info.attachments {
        write!(out, "  {}", safe(file.name.as_deref().unwrap_or_default()))?;
        if let Some(size) = file.size {
            write!(out, "，{size} 位元組")?;
        }
        if let Some(date) = file.modified.as_ref().or(file.created.as_ref()) {
            write!(out, "，{}", safe(&date.raw))?;
        }
        if let Some(page) = file.page {
            write!(out, "，第 {page} 頁")?;
        }
        if let Some(text) = &file.description {
            write!(out, "，{}", safe(text))?;
        }
        writeln!(out)?;
    }
    for warning in &info.warnings {
        writeln!(out, "警告：{warning}")?;
    }
    Ok(())
}

fn bookmarks(out: &mut impl Write, items: &[Bookmark], depth: usize) -> io::Result<()> {
    for item in items {
        write!(
            out,
            "{:indent$}{}",
            "",
            safe(item.title.as_deref().unwrap_or_default()),
            indent = depth * 2
        )?;
        match &item.target {
            None => {}
            Some(Target::Page(place)) => write!(out, " → 第 {} 頁", place.page)?,
            Some(Target::Uri(address)) => write!(out, " → {}", safe(address))?,
            Some(Target::Action(kind)) => write!(out, " → 未執行的動作 {kind}")?,
            Some(_) => write!(out, " → 找不到目的地")?,
        }
        writeln!(out)?;
        bookmarks(out, &item.children, depth + 1)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_text_cannot_control_the_terminal() {
        let text = "a\u{1b}[31m\n中\u{202e}文\u{9b}\0";
        assert_eq!(safe(text), "a\u{fffd}[31m 中\u{fffd}文\u{fffd}\u{fffd}");

        let mut info = Info::default();
        info.title = Some("標\r\n題".into());
        info.page_labels = vec!["i".into(), "\u{7}".into()];
        let mut out = Vec::new();
        print(&mut out, &info).expect("寫入");
        let shown = String::from_utf8(out).expect("UTF-8");
        assert_eq!(
            shown,
            "標題：標  題\n頁面標籤：\n  第 1 頁：i\n  第 2 頁：\u{fffd}\n"
        );
    }
}
