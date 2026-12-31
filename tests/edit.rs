//! 頁面的合併、分割、刪除、重排、重複與旋轉。
#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use stardust_sea_pdf::edit::{
    PageItem, Rotation, Source, Sources, WarningCause, rotate_pages, split_every, without_pages,
};
use stardust_sea_pdf::output::{commit_pages, commit_parts, write_decrypted, write_pages};
use stardust_sea_pdf::reader::Reader;
use stardust_sea_pdf::{Error, Password};
use stardust_sea_pdf_engine::candidate::{Dpi, Page};
use stardust_sea_pdf_engine::document::PdfDocument;
use stardust_sea_pdf_engine::info::{Bookmark, Target};
use stardust_sea_pdf_engine::{Access, Limits};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!(
            "../crates/stardust-sea-pdf-engine/tests/fixtures/encrypted/",
            $name,
            ".pdf"
        ))
        .as_slice()
    };
}

/// 測試用的資料夾，結束時刪除。
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("stardust-sea-pdf-{name}-{}", std::process::id());
        let root =
            std::env::var_os("STARDUST_OUTPUT_DIR").map_or_else(std::env::temp_dir, Into::into);
        let path = root.join(name);
        fs::create_dir(&path).expect("建立資料夾");
        Self(path)
    }

    fn files(&self) -> usize {
        fs::read_dir(&self.0).expect("資料夾").count()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 由物件的內容組成 PDF。第一個物件是 Catalog，第 33 個是文件資訊。
fn build(objects: &[(u32, String)]) -> Vec<u8> {
    let mut pdf = "%PDF-1.7\n".to_owned();
    let mut table = String::new();
    for (number, body) in objects {
        let _ = write!(table, "{number} 1\n{:010} 00000 n \n", pdf.len());
        let _ = write!(pdf, "{number} 0 obj\n{body}\nendobj\n");
    }
    let start = pdf.len();
    let size = objects.iter().map(|(number, _)| number + 1).max();
    let _ = write!(
        pdf,
        "xref\n0 1\n0000000000 65535 f \n{table}trailer\n<< /Size {} /Root 1 0 R \
         /Info 33 0 R >>\nstartxref\n{start}\n%%EOF\n",
        size.unwrap_or(1)
    );
    pdf.into_bytes()
}

fn stream(entries: &str, data: &str) -> String {
    let length = data.len();
    format!("<< {entries} /Length {length} >>\nstream\n{data}\nendstream")
}

/// 三頁的文件，含繼承屬性、書籤、連結、具名目的地、表單、附件、頁面標籤與程式碼。
/// `shade` 決定頁面的顏色與字型的內容。
#[expect(clippy::too_many_lines, reason = "一份文件的物件清單")]
fn sample(shade: &str) -> Vec<u8> {
    let fill = |color: &str, extra: &str| {
        let text = format!("{color} rg 12 15 30 20 re f {extra}");
        stream("", &text)
    };
    let look = "/Type /XObject /Subtype /Form /BBox [0 0 20 10]";
    let text = |text: &str| text.to_owned();
    build(&[
        (
            1,
            text(
                "<< /Type /Catalog /Pages 2 0 R /Outlines 20 0 R /Lang (zh-TW) \
            /Names << /Dests 30 0 R /JavaScript 31 0 R /EmbeddedFiles 32 0 R >> \
            /AcroForm 40 0 R /StructTreeRoot 34 0 R /MarkInfo << /Marked true >> \
            /PageLabels << /Nums [0 << /S /r >> 2 << /S /D /P (A-) >>] >> \
            /OpenAction << /S /JavaScript /JS (hello\\(\\)) >> >>",
            ),
        ),
        (
            2,
            text(
                "<< /Type /Pages /Kids [3 0 R 7 0 R] /Count 3 /MediaBox [0 0 100.50 200] \
            /Rotate 90 /Resources << /ColorSpace << /Shared 10 0 R >> >> >>",
            ),
        ),
        (
            3,
            text(
                "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R] /Count 2 \
            /CropBox [10 10 90 190] >>",
            ),
        ),
        (
            5,
            text(
                "<< /Type /Page /Parent 3 0 R /Contents 12 0 R /StructParents 0 \
            /Annots [50 0 R 51 0 R 52 0 R] >>",
            ),
        ),
        (
            6,
            text(
                "<< /Type /Page /Parent 3 0 R /Contents 13 0 R /Rotate 0 \
            /Annots [53 0 R] >>",
            ),
        ),
        (
            7,
            text(
                "<< /Type /Page /Parent 2 0 R /Contents 14 0 R /MediaBox [0 0 50 60] \
            /Resources << /ExtGState << /G 15 0 R >> >> /AA << /O 31 0 R >> \
            /Annots [54 0 R] >>",
            ),
        ),
        (
            10,
            text("[/CalGray << /WhitePoint [1 1 1] /Shared true >>]"),
        ),
        (12, fill(shade, "")),
        (13, fill("0 1 0", "")),
        (14, fill("0 0 1", "/G gs")),
        (15, text("<< /Type /ExtGState /OnlyOnThird true >>")),
        (
            20,
            text("<< /Type /Outlines /First 21 0 R /Last 22 0 R /Count 3 >>"),
        ),
        (
            21,
            text(
                "<< /Title (Parent) /Parent 20 0 R /Next 22 0 R /First 23 0 R /Last 23 0 R \
            /Count 1 /Dest [5 0 R /Fit] >>",
            ),
        ),
        (
            22,
            text(
                "<< /Title (Third) /Parent 20 0 R /Prev 21 0 R \
            /A << /S /GoTo /D (third) >> >>",
            ),
        ),
        (
            23,
            text("<< /Title (Child) /Parent 21 0 R /Dest (second) >>"),
        ),
        (
            30,
            text("<< /Names [(second) [6 0 R /XYZ 1 2 0] (third) << /D [7 0 R /Fit] >>] >>"),
        ),
        (31, text("<< /S /JavaScript /JS (secretScript\\(\\)) >>")),
        (33, text("<< /Title (Sample) /Author (Someone) >>")),
        (32, text("<< /Names [(note) 35 0 R] >>")),
        (34, text("<< /Type /StructTreeRoot /K [] >>")),
        (
            35,
            text("<< /Type /Filespec /F (note.txt) /EF << /F 36 0 R >> >>"),
        ),
        (36, stream("/Type /EmbeddedFile", "attached")),
        (
            40,
            text(
                "<< /Fields [52 0 R 41 0 R] /DA (/F 9 Tf 0 g) /CO [52 0 R] \
            /DR << /Font << /F 42 0 R >> >> >>",
            ),
        ),
        (
            41,
            text("<< /T (group) /FT /Tx /V (shared) /Kids [53 0 R 54 0 R] >>"),
        ),
        (
            42,
            format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Shade ({shade}) >>"),
        ),
        (
            50,
            text(
                "<< /Type /Annot /Subtype /Link /Rect [0 0 9 9] /P 5 0 R \
            /Dest [7 0 R /XYZ 0 60 null] >>",
            ),
        ),
        (
            51,
            text(
                "<< /Type /Annot /Subtype /Link /Rect [9 0 19 9] /Border [0 0 0] \
            /A << /S /GoTo /D (second) /Next << /S /JavaScript /JS (x) >> >> >>",
            ),
        ),
        (
            52,
            text(
                "<< /Type /Annot /Subtype /Widget /Rect [20 0 40 10] /FT /Tx /T (name) \
            /P 5 0 R /V (value) /AP << /N 60 0 R >> /AA << /K 31 0 R >> >>",
            ),
        ),
        (
            53,
            text(
                "<< /Type /Annot /Subtype /Widget /Rect [20 0 40 10] /Parent 41 0 R \
            /P 6 0 R /AP << /N 60 0 R >> >>",
            ),
        ),
        (
            54,
            text(
                "<< /Type /Annot /Subtype /Widget /Rect [20 0 40 10] /Parent 41 0 R \
            /P 7 0 R >>",
            ),
        ),
        (60, stream(look, "0.5 g 0 0 20 10 re f")),
    ])
}

fn number(pages: &[usize]) -> Vec<PageItem> {
    pages.iter().map(|&page| PageItem::new(0, page)).collect()
}

/// 列出的警告都有出現。
macro_rules! assert_warned {
    ($warnings:expr, $($expected:pat),+ $(,)?) => {$(
        assert!(
            $warnings.iter().any(|warning| matches!(warning, $expected)),
            "{}：{:?}",
            stringify!($expected),
            $warnings
        );
    )+};
}

/// 輸出的檔案與警告。
fn edit(inputs: &[&[u8]], pages: &[PageItem]) -> (Vec<u8>, Vec<WarningCause>) {
    let cancel = AtomicBool::new(false);
    let sources = inputs.iter().map(|pdf| Source::from_bytes("來源.pdf", pdf));
    let mut sources = Sources::open(sources.collect(), &cancel).expect("來源");
    let written = write_pages(&mut sources, pages, Vec::new(), |_| {});
    let (output, warnings) = written.expect("輸出");
    let again = write_pages(&mut sources, pages, Vec::new(), |_| {});
    assert!(again.expect("重做").0 == output, "重做的結果須相同");
    (
        output,
        warnings.into_iter().map(|warning| warning.cause).collect(),
    )
}

/// 每一頁的尺寸與像素。
fn render(pdf: &[u8]) -> Vec<([usize; 2], Vec<[u8; 3]>)> {
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(pdf, Limits::default(), &cancel).expect("文件");
    assert_eq!(document.warnings(), [], "不可有警告");
    let count = document.pages().len();
    let pages = (0..count).map(|index| {
        let page = Page::read(&mut document, index, Dpi::D144).expect("頁面");
        let image = page.render(&cancel).expect("渲染");
        let size = image.size();
        let mut pixels = Vec::new();
        let rows = image.rows(&cancel, |row| {
            pixels.extend(
                row.chunks_exact(4)
                    .map(|pixel| [pixel[0], pixel[1], pixel[2]]),
            );
            Ok(())
        });
        rows.expect("像素");
        (size, pixels)
    });
    pages.collect()
}

fn count(pdf: &[u8], text: &str) -> usize {
    let text = text.as_bytes();
    pdf.windows(text.len()).filter(|part| *part == text).count()
}

/// 書籤的標題、目標頁與子項，以文字表示。
fn outline(items: &[Bookmark]) -> String {
    let items = items.iter().map(|item| {
        let page = match &item.target {
            Some(Target::Page(destination)) => destination.page.to_string(),
            _ => "-".into(),
        };
        let title = item.title.as_deref().unwrap_or("?");
        format!("{title}:{page}[{}]", outline(&item.children))
    });
    items.collect::<Vec<_>>().join(" ")
}

#[test]
fn inherited_attributes_and_rotation_match_the_original() {
    let pdf = sample("1 0 0");
    let expected = render(&pdf);
    let (output, warnings) = edit(&[&pdf], &number(&[1, 2, 3]));
    assert!(render(&output) == expected, "原樣輸出");
    assert!(warnings.contains(&WarningCause::ScriptsRemoved));
    assert!(!warnings.contains(&WarningCause::StructureRemoved));
    for (text, times) in [
        ("/MediaBox [0 0 100.5 200]", 2),
        ("/CropBox [10 10 90 190]", 2),
        ("/MediaBox [0 0 50 60]", 1),
        ("/Rotate 90", 2),
        ("/Shared true", 1),
        ("/StructParents 0", 1),
        ("/StructTreeRoot", 2),
        ("secretScript", 0),
        ("hello", 0),
        ("/AA", 0),
    ] {
        assert_eq!(count(&output, text), times, "{text}");
    }

    // 旋轉與原有的角度相加，反向排列。
    let turned: Vec<_> = [(3, Rotation::R270), (2, Rotation::R180), (1, Rotation::R90)]
        .map(|(page, rotation)| PageItem::new(0, page).rotated(rotation))
        .into();
    let (output, warnings) = edit(&[&pdf], &turned);
    assert!(warnings.contains(&WarningCause::StructureRemoved));
    assert_eq!(count(&output, "/Rotate 180"), 2);
    assert_eq!(count(&output, "/Rotate"), 2, "90 + 270 = 0");
    assert_eq!(count(&output, "/StructParents"), 0);
    let pages = render(&output);
    let mut half = pages[1].clone();
    half.1.reverse();
    let differs: Vec<_> = (0..half.1.len())
        .filter(|&at| half.1[at] != expected[1].1[at])
        .map(|at| {
            (
                at % half.0[0],
                at / half.0[0],
                half.1[at],
                expected[1].1[at],
            )
        })
        .take(8)
        .collect();
    assert_eq!(
        (half.0, differs),
        (expected[1].0, Vec::new()),
        "旋轉 180 度"
    );
    let [width, height] = expected[0].0;
    assert_eq!(pages[2].0, [height, width]);
    for y in 0..height {
        for x in 0..width {
            let moved = pages[2].1[x * height + (height - 1 - y)];
            assert_eq!(moved, expected[0].1[y * width + x], "({x}, {y})");
        }
    }
}

#[test]
fn removing_a_page_removes_everything_that_points_to_it() {
    let pdf = sample("1 0 0");
    let cancel = AtomicBool::new(false);
    let all = number(&[1, 2, 3]);
    let (output, warnings) = edit(&[&pdf], &without_pages(all.clone(), 0, &[3]));
    assert_warned!(
        warnings,
        WarningCause::BookmarksRemoved { count: 1, .. },
        WarningCause::LinksRemoved { count: 1, .. },
        WarningCause::DestinationsRemoved { count: 1, .. },
        WarningCause::ActionsRemoved { count: 1, .. },
        WarningCause::StructureRemoved,
        WarningCause::ScriptsRemoved,
    );
    assert_eq!(count(&output, "OnlyOnThird"), 0, "沒有用到的內容");
    assert_eq!(
        count(&output, "/Type /Page\n") + count(&output, "/Type /Page "),
        2
    );
    let mut reader = Reader::open(&output, None, &cancel).expect("輸出");
    let info = reader.info().expect("資訊");
    assert_eq!(outline(&info.bookmarks), "Parent:1[Child:2[]]");
    assert_eq!(info.page_labels, ["i", "ii"]);
    assert_eq!(info.attachments.len(), 1);
    assert_eq!(info.title.as_deref(), Some("Sample"));
    assert_eq!(reader.links(1).expect("連結").links.len(), 1);

    // 父項的目標不在時保留結構。
    let (output, warnings) = edit(&[&pdf], &without_pages(all, 0, &[1]));
    let mut reader = Reader::open(&output, None, &cancel).expect("輸出");
    let info = reader.info().expect("資訊");
    assert_eq!(outline(&info.bookmarks), "Parent:-[Child:1[]] Third:2[]");
    assert_eq!(info.page_labels, ["ii", "A-1"]);
    assert_warned!(warnings, WarningCause::FieldsRemoved { count: 1, .. });
}

#[test]
fn merging_separates_fields_and_destinations_with_the_same_name() {
    let (first, second) = (sample("1 0 0"), sample("0 1 1"));
    let cancel = AtomicBool::new(false);
    let items: Vec<_> = (0..2)
        .flat_map(|source| (1..=3).map(move |page| PageItem::new(source, page)))
        .collect();
    let (output, warnings) = edit(&[&first, &second], &items);
    let expected = [render(&first), render(&second)].concat();
    assert!(render(&output) == expected, "像素");
    assert_warned!(
        warnings,
        WarningCause::FieldsRenamed { count: 2, .. },
        WarningCause::DestinationsRenamed { count: 2, .. },
        WarningCause::AttachmentsRenamed { count: 1, .. },
        WarningCause::MetadataRemoved,
    );
    assert!(
        !warnings.contains(&WarningCause::LanguageRemoved),
        "語言相同"
    );
    for (text, times) in [
        ("/T (name)", 1),
        ("/T (name-2)", 1),
        ("/T (group)", 1),
        ("/T (group-2)", 1),
        // 同名但內容不同的字型，連同引用它的預設外觀。
        ("/F-2 9 Tf", 2),
        ("/F 9 Tf", 2),
        ("/Lang", 1),
        ("attached", 2),
        ("/CO", 0),
    ] {
        assert_eq!(count(&output, text), times, "{text}");
    }
    let mut reader = Reader::open(&output, None, &cancel).expect("輸出");
    let info = reader.info().expect("資訊");
    assert_eq!(
        outline(&info.bookmarks),
        "Parent:1[Child:2[]] Third:3[] Parent:4[Child:5[]] Third:6[]"
    );
    assert_eq!(info.page_labels, ["i", "ii", "A-1", "i", "ii", "A-1"]);
    assert_eq!(info.attachments.len(), 2);

    // 相同的檔案：字型內容相同，不必改名。
    let (output, _) = edit(&[&first, &first], &items);
    assert_eq!(count(&output, "/F-2"), 0);
    assert_eq!(count(&output, "/F 9 Tf"), 4);

    // 不同的語言不可套用到對方的頁面。
    let other = String::from_utf8(second)
        .expect("文字")
        .replace("zh-TW", "en-US");
    let (output, warnings) = edit(&[&first, other.as_bytes()], &items);
    assert_eq!(count(&output, "/Lang"), 0);
    assert!(warnings.contains(&WarningCause::LanguageRemoved));
}

#[test]
fn repeated_pages_have_their_own_annotations() {
    let pdf = sample("1 0 0");
    let expected = render(&pdf);
    let (output, warnings) = edit(&[&pdf], &number(&[1, 2, 1, 2]));
    let pages = render(&output);
    assert!(pages[0] == expected[0] && pages[2] == expected[0], "像素");
    assert!(pages[1] == expected[1] && pages[3] == expected[1], "像素");
    assert_warned!(warnings, WarningCause::FieldsRenamed { count: 2, .. });
    for (text, times) in [
        ("/T (name)", 1),
        ("/T (name-2)", 1),
        ("/T (group)", 1),
        ("/T (group-2)", 1),
        ("/Subtype /Widget", 4),
        // 第一份共用外觀，第二份各自複製。
        ("0.5 g 0 0 20 10 re f", 3),
        // 頁面內容共用。
        ("1 0 0 rg", 1),
    ] {
        assert_eq!(count(&output, text), times, "{text}");
    }
    let cancel = AtomicBool::new(false);
    let mut reader = Reader::open(&output, None, &cancel).expect("輸出");
    let info = reader.info().expect("資訊");
    assert_eq!(outline(&info.bookmarks), "Parent:1[Child:2[]]");
}

#[test]
fn encrypted_sources_and_object_streams_are_written_in_plain() {
    let cancel = AtomicBool::new(false);
    let secret = || Some(Password::new("user").expect("密碼"));
    let sources = vec![
        Source::from_bytes("plain.pdf", fixture!("plain")),
        Source::from_bytes("aes.pdf", fixture!("password-aes-256")).with_password(secret()),
        Source::from_bytes("objects.pdf", fixture!("aes-128-objects")),
        Source::from_bytes("rc4.pdf", fixture!("locked-rc4")).with_password(secret()),
        Source::from_bytes("aes.pdf", fixture!("aes-256-objects")),
    ];
    let mut sources = Sources::open(sources, &cancel).expect("來源");
    let mut last = 0.;
    let items = sources.all_pages();
    let written = write_pages(&mut sources, &items, Vec::new(), |progress| {
        assert!(progress.fraction() >= last, "進度不可倒退");
        last = progress.fraction();
    });
    let (output, warnings) = written.expect("輸出");
    assert_eq!(last.to_bits(), 1_f32.to_bits());
    let restricted: Vec<_> = warnings
        .iter()
        .filter(|warning| warning.cause == WarningCause::RestrictionsRemoved)
        .map(|warning| warning.source)
        .collect();
    assert_eq!(restricted, [3]);
    let document = PdfDocument::open(&output, Limits::default(), &cancel).expect("文件");
    assert_eq!(document.access(), Access::Unencrypted);
    let plain = render(fixture!("plain"));
    let decrypted = write_decrypted(
        fixture!("locked-rc4"),
        Vec::new(),
        secret().as_ref(),
        &cancel,
        |_| {},
    );
    let locked = render(&decrypted.expect("解密").0);
    let pages = render(&output);
    assert_eq!(pages.len(), 5);
    for (index, page) in pages.iter().enumerate() {
        let expected = if index == 3 { &locked } else { &plain };
        assert!(*page == expected[0], "第 {} 頁", index + 1);
    }
    for removed in ["/Encrypt", "/ObjStm", "/XRef", "/Crypt"] {
        assert_eq!(count(&output, removed), 0, "{removed}");
    }
}

#[test]
fn split_files_contain_only_their_own_pages() {
    let picture = "FF".repeat(50_000);
    let mut objects = vec![(1, "<< /Type /Catalog /Pages 2 0 R >>".to_owned())];
    let kids: Vec<_> = (0..4).map(|page| format!("{} 0 R", 10 + page)).collect();
    objects.push((
        2,
        format!("<< /Type /Pages /Kids [{}] /Count 4 >>", kids.join(" ")),
    ));
    for page in 0..4_u32 {
        // 註解由自訂的項目連到下一頁。
        let next = 10 + (page + 1) % 4;
        objects.push((
            10 + page,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents {} 0 R \
                 /Resources << /XObject << /Im {} 0 R >> >> /Annots [{} 0 R] >>",
                20 + page,
                30 + page,
                40 + page
            ),
        ));
        objects.push((20 + page, stream("", "90 0 0 90 5 5 cm /Im Do")));
        let entries = "/Type /XObject /Subtype /Image /Width 100 /Height 500 \
                       /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /ASCIIHexDecode";
        objects.push((30 + page, stream(entries, &picture)));
        objects.push((
            40 + page,
            format!(
                "<< /Type /Annot /Subtype /Text /Rect [0 0 9 9] /Custom {next} 0 R \
                 /IRT {} 0 R >>",
                40 + (page + 1) % 4
            ),
        ));
    }
    let pdf = build(&objects);
    let cancel = AtomicBool::new(false);
    let folder = Folder::new("edit-split");
    let sources = vec![Source::from_bytes("a.pdf", &pdf)];
    let mut sources = Sources::open(sources, &cancel).expect("來源");
    let parts: Vec<_> = split_every(sources.all_pages(), 1)
        .into_iter()
        .enumerate()
        .map(|(index, part)| (folder.0.join(format!("{index}.pdf")), part))
        .collect();
    let mut steps = Vec::new();
    commit_parts(&mut sources, &parts, |progress| {
        steps.push(progress.completed);
    })
    .expect("分割");
    assert_eq!(steps, [1, 2, 3, 4]);
    for (target, _) in &parts {
        let part = fs::read(target).expect("檔案");
        assert!(part.len() < pdf.len() / 4 + 2000, "{} 位元組", part.len());
        assert_eq!(render(&part).len(), 1);
    }

    // 其中一份已存在時，不留下其他檔案，也不覆寫。
    for (target, _) in &parts[..3] {
        fs::remove_file(target).expect("刪除");
    }
    let error = commit_parts(&mut sources, &parts, |_| {}).expect_err("已存在");
    assert!(matches!(error, Error::AlreadyExists(_)));
    assert_eq!(folder.files(), 1);
    fs::remove_file(&parts[3].0).expect("刪除");
    let result = commit_parts(&mut sources, &parts, |progress| {
        cancel.store(progress.completed == 2, Ordering::Relaxed);
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(folder.files(), 0, "取消後不留下檔案");
}

#[test]
fn signatures_are_cleared_and_their_look_is_kept() {
    let pdf = build(&[
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /SigFlags 3 >> \
            /Perms << /DocMDP 5 0 R >> >>"
                .into(),
        ),
        (
            2,
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>".into(),
        ),
        (3, "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".into()),
        (
            4,
            "<< /Type /Annot /Subtype /Widget /Rect [10 10 60 60] /FT /Sig /T (sign) \
            /V 5 0 R /AP << /N 6 0 R >> >>"
                .into(),
        ),
        (
            5,
            "<< /Type /Sig /Filter /Adobe.PPKLite /ByteRange [0 1 2 3] \
            /Contents <DEADBEEF> >>"
                .into(),
        ),
        (
            6,
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
                "1 0 0 rg 0 0 50 50 re f",
            ),
        ),
    ]);
    let (output, warnings) = edit(&[&pdf], &number(&[1]));
    assert_eq!(warnings, [WarningCause::SignaturesRemoved]);
    assert!(render(&output) == render(&pdf), "外觀");
    for (text, times) in [
        ("/ByteRange", 0),
        ("DEADBEEF", 0),
        ("/Perms", 0),
        ("/SigFlags 1", 1),
        ("/T (sign)", 1),
    ] {
        assert_eq!(count(&output, text), times, "{text}");
    }
}

#[test]
fn layers_keep_their_default_state_after_merging() {
    let layered = |state: &str| {
        build(&[
            (
                1,
                format!(
                    "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R \
                7 0 R] /D << {state} /Order [(Title) 5 0 R [6 0 R] 7 0 R] >> >> >>"
                ),
            ),
            (
                2,
                "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>".into(),
            ),
            (
                3,
                "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties \
                << /A 5 0 R /B 6 0 R >> >> >>"
                    .into(),
            ),
            (
                4,
                stream(
                    "",
                    "/OC /A BDC 1 0 0 rg 0 0 50 50 re f EMC \
                /OC /B BDC 0 0 1 rg 50 50 50 50 re f EMC",
                ),
            ),
            (5, "<< /Type /OCG /Name (A) >>".into()),
            (6, "<< /Type /OCG /Name (B) >>".into()),
            (7, "<< /Type /OCG /Name (Unused) >>".into()),
        ])
    };
    let (first, second) = (
        layered("/OFF [5 0 R]"),
        layered("/BaseState /OFF /ON [5 0 R]"),
    );
    let expected = [render(&first), render(&second)].concat();
    assert!(expected[0] != expected[1], "預設狀態不同");
    let items = [PageItem::new(0, 1), PageItem::new(1, 1)];
    let (output, warnings) = edit(&[&first, &second], &items);
    assert!(render(&output) == expected, "像素");
    assert_eq!(count(&output, "Unused"), 0);
    assert!(
        !warnings.contains(&WarningCause::LayerSettingsRemoved),
        "{warnings:?}"
    );
}

#[test]
fn damaged_trees_and_lists_do_not_loop() {
    // 頁面樹指回自己。
    let looped = build(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".into()),
        (
            2,
            "<< /Type /Pages /Kids [3 0 R 2 0 R] /Count 2 /MediaBox [0 0 9 9] >>".into(),
        ),
        (3, "<< /Type /Page /Parent 2 0 R >>".into()),
    ]);
    let cancel = AtomicBool::new(false);
    let sources = Sources::open(vec![Source::from_bytes("a", &looped)], &cancel);
    let mut sources = sources.expect("來源");
    // 無法讀取的頁面占有頁碼，但不可用空白頁代替。
    assert_eq!(sources.page_count(0), Some(2));
    let error = write_pages(&mut sources, &number(&[1, 2]), Vec::new(), |_| {});
    let error = error.expect_err("第 2 頁");
    assert!(matches!(error, Error::Damaged(_)), "{error}");
    assert_eq!(error.page(), Some(2));
    write_pages(&mut sources, &number(&[1]), Vec::new(), |_| {}).expect("第 1 頁");

    // 書籤、欄位、動作與名稱樹互相參照。
    let build_with = |field: &str| {
        build(&[
            (
                1,
                "<< /Type /Catalog /Pages 2 0 R /Outlines << /First 4 0 R >> \
            /Names << /Dests 5 0 R >> /AcroForm << /Fields [6 0 R] >> >>"
                    .into(),
            ),
            (
                2,
                "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 9 9] >>".into(),
            ),
            (
                3,
                "<< /Type /Page /Parent 2 0 R /Annots [7 0 R 7 0 R 3 0 R null 9] >>".into(),
            ),
            (
                4,
                "<< /Title (Loop) /Dest [3 0 R /Fit] /Next 4 0 R /First 4 0 R >>".into(),
            ),
            (5, "<< /Kids [5 0 R] >>".into()),
            (6, format!("<< {field} /Kids [7 0 R 6 0 R] >>")),
            (
                7,
                "<< /Type /Annot /Subtype /Widget /Rect [0 0 1 1] /Parent 6 0 R /Popup 7 0 R \
            /A 8 0 R >>"
                    .into(),
            ),
            (
                8,
                "<< /S /URI /URI (https://example.com) /Next [8 0 R 8 0 R] >>".into(),
            ),
        ])
    };
    let looped = build_with("/T (field) /FT /Tx");
    let (output, _) = edit(&[&looped], &number(&[1, 1]));
    assert_eq!(render(&output).len(), 2);
    assert_eq!(count(&output, "/T (field"), 2);

    // 欄位的上層互相參照，無法得知名稱。
    let looped = build_with("/T (field) /Parent 6 0 R");
    let sources = Sources::open(vec![Source::from_bytes("a", &looped)], &cancel);
    let mut sources = sources.expect("來源");
    let result = write_pages(&mut sources, &number(&[1]), Vec::new(), |_| {});
    assert!(matches!(result, Err(Error::LimitExceeded(_))), "{result:?}");
}

#[test]
fn repeated_and_broken_information_does_not_stop_the_pages() {
    let pdf = String::from_utf8(sample("1 0 0")).expect("文字");
    let info = "/Title (Sample) /Author (Someone) >>";
    // 長度相同，交叉引用才會有效。
    let twice = pdf.replace(info, &format!("{:34}>>", "/Title (Old) /Title (New)"));
    let (output, warnings) = edit(&[twice.as_bytes()], &number(&[1]));
    assert_eq!(count(&output, "/Title (New)"), 1);
    assert!(!warnings.contains(&WarningCause::MetadataUnreadable));

    let broken = pdf.replace(info, &format!("{:36}", "/Title (Sample) [["));
    assert_ne!(broken, pdf);
    let (output, warnings) = edit(&[broken.as_bytes()], &number(&[2]));
    assert_eq!(render(&output).len(), 1);
    assert!(
        warnings.contains(&WarningCause::MetadataUnreadable),
        "{warnings:?}"
    );
}

#[test]
fn refusals_name_the_file_and_leave_nothing_behind() {
    let folder = Folder::new("edit-refusals");
    let target = folder.0.join("輸出.pdf");
    let cancel = AtomicBool::new(false);
    let pdf = sample("1 0 0");
    let open = |sources: Vec<Source<'static>>| {
        Sources::open(sources, &AtomicBool::new(false))
            .map(|_| ())
            .expect_err("應拒絕")
    };
    let secret = Password::new("wrong-secret").expect("密碼");
    let locked = Source::from_bytes("locked.pdf", fixture!("text-no-copy-256"));
    let plain = Source::from_bytes("plain.pdf", fixture!("plain"));
    let error = open(vec![plain, locked.with_password(Some(secret))]);
    let shown = format!("{error} {error:?}");
    assert!(shown.contains("第 2 個檔案「locked.pdf」"), "{shown}");
    assert!(!shown.contains("wrong-secret"), "{shown}");
    let Error::Source {
        index: 1, error, ..
    } = error
    else {
        panic!("須指出來源");
    };
    assert!(matches!(*error, Error::RestrictionsNeedPassword));
    let single = open(vec![Source::from_bytes("a", fixture!("password-aes"))]);
    assert!(matches!(single, Error::PasswordRequired));
    let missing = open(vec![Source::from_path(folder.0.join("missing.pdf"))]);
    assert!(matches!(missing, Error::Input { .. }));
    assert!(matches!(open(Vec::new()), Error::NoPages));

    // 索引損壞，只能由物件重建。
    let mut rebuilt = fixture!("plain").to_vec();
    let at = rebuilt.windows(9).rposition(|part| part == b"startxref");
    rebuilt.truncate(at.expect("startxref"));
    let result = Sources::open(vec![Source::from_bytes("a", &rebuilt)], &cancel);
    let error = result.map(|_| ()).expect_err("重建的檔案");
    assert!(error.to_string().contains("重建"), "{error}");

    let mut sources = Sources::open(vec![Source::from_bytes("a", &pdf)], &cancel).expect("來源");
    let mut commit = |pages: &[PageItem]| {
        let error = commit_pages(&target, &mut sources, pages, |_| {}).expect_err("應失敗");
        assert_eq!(folder.files(), 0, "{error}");
        error
    };
    assert!(matches!(commit(&[]), Error::NoPages));
    assert!(matches!(commit(&number(&[1, 4])), Error::NoSuchPage(4)));
    assert!(matches!(commit(&number(&[0])), Error::NoSuchPage(0)));
    assert!(matches!(
        commit(&[PageItem::new(1, 1)]),
        Error::NoSuchSource(1)
    ));
    let many = number(&vec![1; 4097]);
    assert!(matches!(commit(&many), Error::LimitExceeded(_)));

    let result = commit_pages(&target, &mut sources, &number(&[1, 2]), |_| {
        cancel.store(true, Ordering::Relaxed);
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(folder.files(), 0);
    cancel.store(false, Ordering::Relaxed);

    fs::write(&target, "既有內容").expect("既有檔案");
    let result = commit_pages(&target, &mut sources, &number(&[1]), |_| {});
    assert!(matches!(result, Err(Error::AlreadyExists(_))));
    assert_eq!(fs::read(&target).expect("既有檔案"), "既有內容".as_bytes());
    let mut turned = number(&[1, 2]);
    rotate_pages(&mut turned, 0, &[2], Rotation::R90);
    let other = folder.0.join("其他.pdf");
    commit_pages(&other, &mut sources, &turned, |_| {}).expect("輸出");
    assert_eq!(folder.files(), 2);
}

#[test]
fn files_changed_after_opening_are_refused() {
    let folder = Folder::new("edit-changed");
    let [first, second, target] = ["a.pdf", "b.pdf", "out.pdf"].map(|name| folder.0.join(name));
    let pdf = sample("1 0 0");
    let cancel = AtomicBool::new(false);
    // 頁數、長度與結構都相同，只有內容不同。
    let other = sample("0 1 1");
    assert_eq!(pdf.len(), other.len());
    for count in [2, 1] {
        for path in [&first, &second] {
            fs::write(path, &pdf).expect("來源");
        }
        let paths = [&first, &second].into_iter().take(count);
        let sources = paths.map(Source::from_path).collect();
        let mut sources = Sources::open(sources, &cancel).expect("來源");
        let items = sources.all_pages();
        let modified = |path: &PathBuf| fs::metadata(path).and_then(|data| data.modified());

        // 只有時間改變，內容相同時不受影響。
        let time = modified(&first).expect("時間") + Duration::from_secs(60);
        let touch = |path: &PathBuf, time| {
            let file = fs::File::options().write(true).open(path);
            file.and_then(|file| file.set_modified(time)).expect("時間");
        };
        touch(&first, time);
        write_pages(&mut sources, &items, Vec::new(), |_| {}).expect("內容相同");

        let changed = [&first, &second][count - 1];
        let original = modified(changed).expect("時間");
        fs::write(changed, &other).expect("修改");
        // 需要重讀的檔案，連修改時間也還原時仍要發現。
        let time = if count == 2 {
            original
        } else {
            original + Duration::from_secs(60)
        };
        touch(changed, time);
        // 讓第二個檔案不在記憶體內。
        if count == 2 {
            write_pages(&mut sources, &number(&[1]), Vec::new(), |_| {}).expect("第一個檔案");
        }
        let error = commit_pages(&target, &mut sources, &items, |_| {}).expect_err("已修改");
        let shown = error.to_string();
        let name = changed.display().to_string();
        assert!(shown.contains(&name) && shown.contains("修改"), "{shown}");
        assert!(!target.exists(), "不留下檔案");

        // 換成頁數不同的檔案，分割時已完成的部分也要移除。
        fs::write(changed, fixture!("plain")).expect("替換");
        let parts = [(target.clone(), items.clone())];
        commit_parts(&mut sources, &parts, |_| {}).expect_err("已替換");
        assert!(!target.exists(), "不留下檔案");

        fs::remove_file(changed).expect("刪除");
        commit_pages(&target, &mut sources, &items, |_| {}).expect_err("已刪除");
        // 還原後可以繼續使用。
        fs::write(changed, &pdf).expect("還原");
        write_pages(&mut sources, &items, Vec::new(), |_| {}).expect("還原後");
    }
}
