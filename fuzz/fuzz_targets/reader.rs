//! 以任意位元組讀取文字、書籤、名稱樹、連結與附件，並檢查搜尋與選取的一致性。
#![no_main]

use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf::info::Bookmark;
use stardust_sea_pdf::reader::Reader;
use stardust_sea_pdf::text::{Options, PageText, Query};

/// 數量與深度。
fn measure(items: &[Bookmark]) -> [usize; 2] {
    items.iter().fold([0, 0], |[count, depth], item| {
        let inner = measure(&item.children);
        [count + 1 + inner[0], depth.max(inner[1] + 1)]
    })
}

fn check(page: &PageText) {
    let chars = page.chars();
    assert_eq!(page.text().chars().count(), chars.len());
    for char in chars {
        assert!(!char.ch.is_control() || char.ch == '\n');
        assert!(
            char.quad
                .0
                .as_flattened()
                .iter()
                .all(|value| value.is_finite())
        );
    }
    // 以頁面自己的文字查詢，至少要找到一處。
    let word: String = page.text().chars().take(8).collect();
    let word = word.trim();
    let query = Query::new(word).expect("長度在上限內");
    for query in [query.clone(), query.clone().case_sensitive()] {
        let mut end = 0;
        for span in page.find(&query).take(64) {
            assert!(end <= span.range.start && span.range.start < span.range.end);
            assert_eq!(span.text, page.text_in(span.range.clone()));
            assert!(!span.quads.is_empty());
            end = span.range.end;
        }
        assert!(end > 0 || word.is_empty(), "{word:?}");
    }
    let _ = page.find(&query.whole_words()).count();

    let size = page.size();
    let span = page.select([0., 0.], size);
    assert_eq!(span, page.select(size, [0., 0.]));
    if let Some(found) = page.nearest([size[0] / 2., size[1] / 2.]) {
        assert!(!chars[found.index].is_generated());
        assert!(found.index <= found.caret && found.caret <= chars.len());
    }
}

fuzz_target!(|data: &[u8]| {
    let cancel = AtomicBool::new(false);
    let Ok(mut reader) = Reader::open(data, None, &cancel) else {
        return;
    };
    let info = reader.info().expect("只有取消會失敗");
    let [count, depth] = measure(&info.bookmarks);
    assert!(count <= 1 << 16 && depth <= 64);
    let pages = reader.page_count();
    assert!(info.page_labels.is_empty() || info.page_labels.len() == pages);
    for file in info.attachments.iter().take(8) {
        if let Ok(bytes) = reader.read_attachment(file, 1 << 16) {
            assert!(bytes.len() <= 1 << 16);
        }
    }
    for page in 1..=pages.min(4) {
        reader.links(page).expect("只有取消會失敗");
        if let Ok(text) = reader.page_text(page, &Options::default()) {
            check(&text);
        }
    }
});
