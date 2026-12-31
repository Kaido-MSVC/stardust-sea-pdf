use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

use super::{ActionKind, Bookmark, Destination, Info, PageLink, Target, View};
use crate::reader::Reader;
use crate::testing::{assemble, stream};
use crate::{Error, Password};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!(
            "../../crates/stardust-sea-pdf-engine/tests/fixtures/encrypted/",
            $name,
            ".pdf"
        ))
        .as_slice()
    };
}

/// 物件 1 是 Catalog，2 是頁樹，3 與 4 是頁面，其餘為 `rest`。
fn pdf(catalog: &str, pages: [&str; 2], rest: &[Vec<u8>]) -> Vec<u8> {
    let page = |entries: &str| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] {entries} >>").into_bytes()
    };
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        b"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>".to_vec(),
        page(pages[0]),
        page(pages[1]),
    ];
    objects.extend_from_slice(rest);
    assemble(&objects)
}

/// 在 trailer 加入 `entries`。
fn with_trailer(pdf: &[u8], entries: &str) -> Vec<u8> {
    let text = b"/Root 1 0 R";
    let at = pdf
        .windows(text.len())
        .rposition(|part| part == text)
        .expect("trailer");
    [&pdf[..at], entries.as_bytes(), b" ", &pdf[at..]].concat()
}

fn info(pdf: &[u8]) -> Info {
    let cancel = AtomicBool::new(false);
    let mut reader = Reader::open(pdf, None, &cancel).expect("PDF");
    reader.info().expect("資訊")
}

fn links(pdf: &[u8], page: usize) -> (Vec<PageLink>, Vec<String>) {
    let cancel = AtomicBool::new(false);
    let mut reader = Reader::open(pdf, None, &cancel).expect("PDF");
    let found = reader.links(page).expect("連結");
    let warnings = found.warnings.iter().map(ToString::to_string);
    (found.links, warnings.collect())
}

fn shown(info: &Info) -> Vec<String> {
    info.warnings.iter().map(ToString::to_string).collect()
}

fn object(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

/// 標題、展開狀態與下層，例如 `a+(b c)`。沒有標題的寫成 `?`。
fn outline(items: &[Bookmark]) -> String {
    let mut output = String::new();
    for item in items {
        if !output.is_empty() {
            output.push(' ');
        }
        output.push_str(item.title.as_deref().unwrap_or("?"));
        if item.is_open {
            output.push('+');
        }
        if !item.children.is_empty() {
            write!(output, "({})", outline(&item.children)).expect("寫入字串");
        }
    }
    output
}

fn page_of(target: Option<&Target>) -> Destination {
    match target {
        Some(Target::Page(found)) => found.clone(),
        other => panic!("{other:?}"),
    }
}

const XMP: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<r:Description r:about="" xmlns:d="http://purl.org/dc/elements/1.1/"
 xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:CreatorTool="Tool &amp; Co">
<d:title><r:Alt><r:li xml:lang="en">Other</r:li><r:li xml:lang="x-default">標題 &lt;1&gt;&#x21;</r:li></r:Alt></d:title>
<d:creator><r:Seq><r:li>甲</r:li><r:li>乙</r:li></r:Seq></d:creator>
<d:subject><r:Bag><r:li>x</r:li><r:li>y</r:li></r:Bag></d:subject>
<xmp:CreateDate>2026-12-30T01:02:03Z</xmp:CreateDate>
<xmp:History><d:title>nested</d:title></xmp:History>
</r:Description></r:RDF></x:xmpmeta><?xpacket end="w"?>"#;

#[test]
fn fields_come_from_info_and_xmp() {
    let metadata = stream("/Type /Metadata /Subtype /XML", XMP.as_bytes());
    let dict = object(
        "<< /Title <FEFF820A> /Author () /Producer (Info \\200) /ModDate (yesterday) \
         /CreationDate (D:20200102030405+08'00') >>",
    );
    let rest = [metadata, dict];
    let plain = with_trailer(&pdf("/Metadata 5 0 R", ["", ""], &rest), "/Info 6 0 R");
    let found = info(&plain);
    assert_eq!(shown(&found), [""; 0]);
    assert_eq!(found.title.as_deref(), Some("舊"));
    // 空白的欄位改用另一方。
    assert_eq!(found.author.as_deref(), Some("甲; 乙"));
    assert_eq!(found.keywords.as_deref(), Some("x; y"));
    assert_eq!(found.creator.as_deref(), Some("Tool & Co"));
    assert_eq!(found.producer.as_deref(), Some("Info •"));
    assert_eq!(found.subject, None);
    let created = found.created.expect("日期").parsed.expect("有效");
    assert_eq!((created.year, created.offset), (2020, Some(480)));
    let modified = found.modified.expect("日期");
    assert_eq!(
        (modified.raw.as_str(), modified.parsed),
        ("yesterday", None)
    );

    // 舊的產生器會重複寫出欄位，以最後一個為準。
    let twice = object("<< /Title (a) /Producer (b) /Title (c) >>");
    let found = info(&with_trailer(&pdf("", ["", ""], &[twice]), "/Info 5 0 R"));
    assert_eq!(
        (found.title.as_deref(), found.producer.as_deref()),
        (Some("c"), Some("b"))
    );
    assert_eq!(shown(&found), [""; 0]);

    // PDF 2.0 以 XMP 為先。
    let newer = pdf("/Metadata 5 0 R /Version /2.0", ["", ""], &rest);
    let found = info(&with_trailer(&newer, "/Info 6 0 R"));
    assert_eq!(found.title.as_deref(), Some("標題 <1>!"));
    assert_eq!(found.created.expect("日期").raw, "2026-12-30T01:02:03Z");
    assert_eq!(found.producer.as_deref(), Some("Info •"));

    // UTF-16，以及損壞與含有實體宣告的 XMP。
    let wide: Vec<u8> = XMP.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let read = |bytes: &[u8]| {
        let found = info(&pdf("/Metadata 5 0 R", ["", ""], &[stream("", bytes)]));
        (found.title.clone(), shown(&found))
    };
    assert_eq!(read(&wide), (Some("標題 <1>!".into()), vec![]));
    let skipped = vec!["XMP 中繼資料有 1 處無法解讀，已略過".to_owned()];
    let cut = &XMP[..XMP.find("</r:Desc").expect("結尾")];
    let (title, warnings) = read(cut.as_bytes());
    assert_eq!((title.as_deref(), &warnings), (Some("標題 <1>!"), &skipped));
    let entity = XMP.replace(
        "<x:xmpmeta",
        "<!DOCTYPE x [<!ENTITY a SYSTEM 'file:///c:/a'>]><x:xmpmeta",
    );
    assert_eq!(read(entity.as_bytes()), (None, skipped));
}

#[test]
fn bookmarks_keep_their_structure_and_targets() {
    let file = pdf(
        "/Outlines 5 0 R /Dests << /old [4 0 R /FitH 60] >> /Names << /Dests 9 0 R >>",
        ["", "/Rotate 90"],
        &[
            object("<< /First 6 0 R /Last 8 0 R /Count 3 >>"),
            object(
                "<< /Title (one) /First 7 0 R /Count 1 /Next 8 0 R /Dest [3 0 R /XYZ 10 90 1.5] >>",
            ),
            object("<< /Title <FEFF4E2D> /Count -2 /First 10 0 R /A << /S /GoTo /D (new) >> >>"),
            object("<< /Title (last) /Count 5 /Dest /old >>"),
            object("<< /Names [(a) null (new) << /D [4 0 R /XYZ 20 null 0] >>] >>"),
            object("<< /Title (deep) /A << /S /JavaScript /JS (app.alert\\(1\\)) >> >>"),
        ],
    );
    let found = info(&file);
    assert_eq!(shown(&found), [""; 0]);
    assert_eq!(outline(&found.bookmarks), "one+(中(deep)) last");
    let first = &found.bookmarks[0];
    let place = page_of(first.target.as_ref());
    assert_eq!((place.page, place.x, place.y), (1, Some(10.), Some(10.)));
    assert!(matches!(
        place.view,
        View::Xyz {
            zoom: Some(1.5),
            ..
        }
    ));
    // 旋轉 90 度時，頁面的左右成為顯示的上下。
    let named = page_of(first.children[0].target.as_ref());
    assert_eq!((named.page, named.x, named.y), (2, None, Some(20.)));
    assert!(matches!(named.view, View::Xyz { zoom: None, .. }));
    let old = page_of(found.bookmarks[1].target.as_ref());
    assert_eq!((old.page, old.x, old.y), (2, Some(60.), None));
    assert_eq!(old.view, View::FitH);
    let deep = &first.children[0].children[0];
    assert_eq!(deep.target, Some(Target::Action(ActionKind::JavaScript)));
}

#[test]
fn broken_outlines_stop_without_losing_the_rest() {
    let read = |rest: &[Vec<u8>]| {
        let found = info(&pdf("/Outlines 5 0 R", ["", ""], rest));
        (outline(&found.bookmarks), shown(&found))
    };
    let skipped = |count| vec![format!("書籤有 {count} 處無法解讀，已略過")];
    let root = object("<< /First 6 0 R >>");
    // 兄弟互相指向。
    let cycle = [
        root.clone(),
        object("<< /Title (a) /Next 7 0 R >>"),
        object("<< /Title (b) /Next 6 0 R >>"),
    ];
    assert_eq!(read(&cycle), ("a b".into(), skipped(1)));
    // 下層指回自己與上層。
    let inner = [
        root.clone(),
        object("<< /Title (a) /First 6 0 R /Next 7 0 R >>"),
        object("<< /Title (b) /First 5 0 R >>"),
    ];
    assert_eq!(read(&inner), ("a b".into(), skipped(2)));
    let broken = [
        root.clone(),
        object("<< /Title (a) /Next 7 0 R >>"),
        object("[1]"),
    ];
    assert_eq!(read(&broken), ("a".into(), skipped(1)));

    // 每一層都是上一層的下層。
    let mut deep = vec![root];
    for id in 7..200 {
        deep.push(object(&format!("<< /Title (x) /First {id} 0 R >>")));
    }
    let (text, warnings) = read(&deep);
    assert_eq!(text.matches('x').count(), 64);
    assert_eq!(warnings, ["書籤超過處理上限，只列出前面的部分"]);
}

#[test]
fn links_resolve_names_and_missing_targets() {
    let link =
        |entries: &str| format!("<< /Type /Annot /Subtype /Link /Rect [10 20 30 40] {entries} >>");
    let annotations = [
        link("/Dest [4 0 R /FitR 0 0 50 60]"),
        link("/Dest (b)"),
        link("/Dest /b"),
        link("/Dest (missing)"),
        link("/Dest [99 0 R /Fit]"),
        link("/Dest [1 /Fit]"),
        link("/A << /S /URI /URI (https://example.com/a) >>"),
        link("/A << /S /URI /URI (two words) >>"),
        link("/A << /S /Launch /F (calc.exe) >>"),
        link("/A << /S /GoToR /F (a.pdf) /D [0 /Fit] >>"),
        link("/A << /S /GoTo >>"),
        link(""),
        link("/F 2 /Dest [4 0 R /Fit]"),
        link("/A 5"),
    ]
    .concat();
    // 樹的 Limits 錯誤、循環，而且有一個節點損壞。
    let file = pdf(
        "/Names << /Dests 5 0 R >>",
        [&format!("/Annots [{annotations}]"), ""],
        &[
            object("<< /Kids [6 0 R 7 0 R 5 0 R 8 0 R] >>"),
            object("<< /Limits [(x) (z)] /Names [(a) [3 0 R /Fit] (b) [4 0 R /FitV 7]] >>"),
            object("(broken)"),
            object("<< /Names [(b) [3 0 R /Fit] 5 [3 0 R /Fit] (c)] >>"),
        ],
    );
    let (found, warnings) = links(&file, 1);
    assert_eq!(found[0].bounds, [10., 60., 30., 80.]);
    let first = page_of(Some(&found[0].target));
    assert_eq!(
        (first.page, first.view),
        (2, View::FitR([0., 40., 50., 100.]))
    );
    for link in &found[1..3] {
        let target = page_of(Some(&link.target));
        assert_eq!(
            (target.page, target.x, target.view),
            (2, Some(7.), View::FitV)
        );
    }
    let rest: Vec<_> = found[3..].iter().map(|link| link.target.clone()).collect();
    let fit = page_of(Some(&rest[2]));
    assert_eq!(
        (fit.page, fit.x, fit.y, &fit.view),
        (2, None, None, &View::Fit)
    );
    let expected = [
        Target::Missing,
        Target::Missing,
        Target::Page(fit),
        Target::Uri("https://example.com/a".into()),
        Target::Missing,
        Target::Action(ActionKind::Launch),
        Target::Action(ActionKind::GoToR),
        Target::Missing,
    ];
    assert_eq!(rest, expected);
    assert_eq!(
        warnings,
        [
            "具名目的地有 4 處無法解讀，已略過",
            "連結有 1 處無法解讀，已略過"
        ]
    );
    assert_eq!(links(&file, 2), (vec![], vec![]));
}

#[test]
fn page_labels_support_every_style() {
    let labels = |nums: &str, pages: usize| {
        let kids = "3 0 R ".repeat(pages);
        let file = assemble(&[
            format!("<< /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [{nums}] >> >>")
                .into_bytes(),
            format!("<< /Type /Pages /Count {pages} /Kids [{kids}] >>").into_bytes(),
            object("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >>"),
        ]);
        info(&file).page_labels.join(",")
    };
    let nums = "1 << /S /r /St 3 >> 3 << /S /D /P (A-) >> 5 << /S /A /St 26 >> 7 << /P (end) >>";
    assert_eq!(labels(nums, 8), "1,iii,iv,A-1,A-2,Z,AA,end");
    assert_eq!(labels("0 << /S /R /St 1994 >>", 1), "MCMXCIV");
    assert_eq!(labels("0 << /S /R /St 4000 >>", 1), "4000");
    assert_eq!(
        labels("0 << /S /a /St 702 >>", 2),
        format!("{},703", "z".repeat(27))
    );
    assert_eq!(labels("0 << /S /D /St -4 >>", 1), "1");
    assert_eq!(labels("", 2), "");
}

/// 沒有標題或名稱時為 `None`，與空白的標題不同。
#[test]
fn missing_titles_and_names_are_none() {
    let note = "/Annots [<< /Type /Annot /Subtype /FileAttachment /Rect [0 0 9 9] \
                /FS << /EF << /F 8 0 R >> >> >>]";
    let file = pdf(
        "/Outlines 5 0 R /Names << /EmbeddedFiles << /Names [() << /EF << /F 9 0 R >> >>] >> >>",
        ["", note],
        &[
            object("<< /First 6 0 R >>"),
            object("<< /Dest [3 0 R /Fit] /Next 7 0 R >>"),
            object("<< /Title () >>"),
            stream("", b"a"),
            stream("", b"b"),
        ],
    );
    let found = info(&file);
    assert_eq!(shown(&found), [""; 0]);
    let titles = found.bookmarks.iter().map(|item| item.title.as_deref());
    assert_eq!(titles.collect::<Vec<_>>(), [None, Some("")]);
    let names = found.attachments.iter().map(|file| &file.name);
    assert_eq!(names.collect::<Vec<_>>(), [&None, &None]);
}

#[test]
fn attachments_come_from_the_tree_and_annotations() {
    let note = "/Annots [<< /Type /Annot /Subtype /FileAttachment /Rect [0 0 9 9] /FS 6 0 R >> \
                << /Type /Annot /Subtype /FileAttachment /Rect [0 0 9 9] /FS << /F (note.txt) \
                /EF << /F 8 0 R >> >> >> \
                << /Type /Annot /Subtype /FileAttachment /Rect [0 0 9 9] /FS (outside.txt) >>]";
    let file = pdf(
        "/Names << /EmbeddedFiles << /Names [(k) 6 0 R] >> >>",
        ["", note],
        &[
            object("null"),
            object(
                "<< /Type /Filespec /F (old) /UF <FEFF002E002E002F6A94> /Desc (about) \
                 /EF << /F 7 0 R >> >>",
            ),
            stream(
                "/Type /EmbeddedFile /Subtype /text#2Fplain /Params << /Size 99 \
                 /ModDate (D:2026) >>",
                b"content",
            ),
            stream("/Filter /FlateDecode", b"not deflate"),
        ],
    );
    let found = info(&file);
    assert_eq!(shown(&found), [""; 0]);
    let [first, second] = found.attachments.as_slice() else {
        panic!("{:?}", found.attachments);
    };
    // 檔名原樣回傳。
    assert_eq!(
        (first.name.as_deref(), first.page),
        (Some("../檔"), Some(2))
    );
    assert_eq!(first.description.as_deref(), Some("about"));
    assert_eq!(first.media_type.as_deref(), Some("text/plain"));
    assert_eq!(first.size, Some(99));
    assert_eq!(
        first.modified.as_ref().map(|date| date.raw.as_str()),
        Some("D:2026")
    );
    assert_eq!(
        (second.name.as_deref(), second.page),
        (Some("note.txt"), Some(2))
    );

    let cancel = AtomicBool::new(false);
    let mut reader = Reader::open(&file, None, &cancel).expect("PDF");
    let read = reader.read_attachment(first, 7);
    assert_eq!(read.expect("內容"), b"content");
    let mut output = Vec::new();
    let written = reader.write_attachment(first, &mut output, usize::MAX);
    written.expect("內容");
    assert_eq!(output, b"content");
    let error = reader.read_attachment(first, 6).expect_err("太大");
    assert!(matches!(error, Error::LimitExceeded(_)), "{error}");
    assert!(error.to_string().contains("附件超過 6 個位元組"), "{error}");
    let error = reader.read_attachment(second, 99).expect_err("損壞");
    assert!(matches!(error, Error::Damaged(_)), "{error}");
}

#[test]
fn compressed_attachments_respect_the_limit() {
    use std::io::Write;

    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(&vec![0; 1 << 20]).expect("壓縮");
    let data = encoder.finish().expect("壓縮");
    let file = pdf(
        "/Names << /EmbeddedFiles << /Names [(zeros) << /EF << /F 5 0 R >> >>] >> >>",
        ["", ""],
        &[stream("/Filter /FlateDecode", &data)],
    );
    let found = info(&file).attachments;
    assert_eq!(found[0].name.as_deref(), Some("zeros"));
    let cancel = AtomicBool::new(false);
    let mut reader = Reader::open(&file, None, &cancel).expect("PDF");
    let whole = reader.read_attachment(&found[0], 1 << 20).expect("內容");
    assert_eq!(whole.len(), 1 << 20);
    let error = reader.read_attachment(&found[0], (1 << 20) - 1);
    assert!(matches!(error, Err(Error::LimitExceeded(_))));
    // 資料不完整時不回傳前面的部分。
    let cut = pdf(
        "/Names << /EmbeddedFiles << /Names [(cut) << /EF << /F 5 0 R >> >>] >> >>",
        ["", ""],
        &[stream("/Filter /FlateDecode", &data[..data.len() / 2])],
    );
    let found = info(&cut).attachments;
    let mut reader = Reader::open(&cut, None, &cancel).expect("PDF");
    let error = reader.read_attachment(&found[0], usize::MAX);
    assert!(matches!(error, Err(Error::Damaged(_))));
}

#[test]
fn encrypted_strings_and_attachments_are_decrypted() {
    let cancel = AtomicBool::new(false);
    let read = |file: &[u8], password: Option<&str>| {
        let password = password.map(|text| Password::new(text).expect("密碼"));
        let mut reader = Reader::open(file, password.as_ref(), &cancel).expect("PDF");
        let info = reader.info().expect("資訊");
        let mut files = Vec::new();
        for file in &info.attachments {
            let bytes = reader.read_attachment(file, 1000).expect("附件");
            files.push((file.name.clone(), String::from_utf8(bytes).expect("UTF-8")));
        }
        let title = info.title.clone();
        (title, outline(&info.bookmarks), files, shown(&info))
    };
    let plain = read(fixture!("rich"), None);
    assert!(plain.0.is_some() && !plain.1.is_empty(), "{plain:?}");
    let contents: Vec<_> = plain.2.iter().map(|file| file.1.as_str()).collect();
    assert_eq!(contents, ["typed attachmen", "untyped attachment"]);
    for (file, password) in [
        (fixture!("rich-rc4"), None),
        // 只加密附件，其餘使用 Identity。
        (fixture!("rich-attachments"), None),
        (fixture!("rich-aes"), Some("user")),
        (fixture!("rich-aes-256-r5"), Some("user")),
        (fixture!("rich-aes-256"), Some("user")),
    ] {
        assert_eq!(read(file, password), plain);
    }
}

#[test]
fn information_is_available_without_the_copy_permission() {
    let cancel = AtomicBool::new(false);
    let mut reader = Reader::open(fixture!("text-no-copy-256"), None, &cancel).expect("PDF");
    reader.info().expect("資訊");
    reader.links(1).expect("連結");
    let any = info(fixture!("rich")).attachments.swap_remove(0);
    let refused = reader.read_attachment(&any, 1000);
    assert!(matches!(refused, Err(Error::CopyingProhibited)));
    assert!(matches!(reader.links(9), Err(Error::NoSuchPage(9))));

    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(reader.info(), Err(Error::Cancelled)));
    assert!(matches!(reader.links(1), Err(Error::Cancelled)));
}

/// 同一個長字串被大量引用時，合計長度有上限。
#[test]
fn repeated_strings_do_not_multiply() {
    let count = 10_000;
    let mut rest = vec![
        object("<< /First 7 0 R >>"),
        object(&format!("({})", "x".repeat(5000))),
    ];
    for id in 8..8 + count {
        rest.push(object(&format!("<< /Title 6 0 R /Next {id} 0 R >>")));
    }
    let found = info(&pdf("/Outlines 5 0 R", ["", ""], &rest));
    let total: usize = found
        .bookmarks
        .iter()
        .map(|item| item.title.as_ref().map_or(0, String::len))
        .sum();
    assert_eq!(total, 16 << 20);
    assert_eq!(found.bookmarks.len(), count);
    assert_eq!(shown(&found), ["書籤超過處理上限，只列出前面的部分"]);
}

/// 由 qpdf 產生的檔案，內容見 `scripts/info/fixtures.py`。
#[test]
fn files_written_by_qpdf_keep_their_labels_and_attachments() {
    let cancel = AtomicBool::new(false);
    let plain = include_bytes!("../../tests/fixtures/qpdf/plain.pdf").as_slice();
    let locked = include_bytes!("../../tests/fixtures/qpdf/aes-256.pdf").as_slice();
    let text = "附件內容：測試\n".repeat(50).into_bytes();
    let data: Vec<u8> = (0..5000_u32)
        .map(|index| u8::try_from((index * 7 + index / 256) % 256).expect("位元組"))
        .collect();
    let expected = [
        ("說明文件.txt", Some("中文說明"), "text/plain", text),
        ("data.bin", None, "application/octet-stream", data),
        ("empty.txt", None, "text/plain", Vec::new()),
        (
            "../上層/資料.csv",
            Some("路徑"),
            "text/csv",
            b"1,2\n".to_vec(),
        ),
    ];
    let open = Reader::open(locked, None, &cancel);
    assert!(matches!(open, Err(Error::PasswordRequired)));
    for (pdf, password) in [
        (plain, None),
        (locked, Some("user")),
        (locked, Some("owner")),
    ] {
        let password = password.map(|text| Password::new(text).expect("密碼"));
        let mut reader = Reader::open(pdf, password.as_ref(), &cancel).expect("開啟");
        let info = reader.info().expect("資訊");
        assert_eq!(
            info.page_labels,
            ["i", "ii", "1", "2", "附錄-7", "AA", "第IV", "封底"]
        );
        assert_eq!(info.warnings, []);
        assert_eq!(info.attachments.len(), expected.len());
        for (found, (name, description, kind, bytes)) in info.attachments.iter().zip(&expected) {
            assert_eq!(found.name.as_deref(), Some(*name));
            assert_eq!(found.description.as_deref(), *description, "{name}");
            assert_eq!(found.media_type.as_deref(), Some(*kind), "{name}");
            assert_eq!(found.size, u64::try_from(bytes.len()).ok(), "{name}");
            for date in [&found.created, &found.modified] {
                let found = date.as_ref().expect("日期");
                assert_eq!(found.raw, "D:20261230120000+08'00'");
                assert_eq!(found.parsed.expect("可解析").offset, Some(480));
            }
            let read = reader.read_attachment(found, 1 << 20).expect("內容");
            assert!(read == *bytes, "{name}：{} 位元組", read.len());
        }
    }
}
