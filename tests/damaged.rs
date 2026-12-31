//! 常見瑕疵只影響該處，其餘內容照常輸出。檔案由 `fixtures/damaged/generate.py` 產生。

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use stardust_sea_pdf::convert::{self, Prepared, WarningCause as Converted};
use stardust_sea_pdf::{Error, output, pages};
use stardust_sea_pdf_engine::content::WarningCause;

const PLAIN: &str = "Hello text|After words";

/// 檔名、依序出現的文字、圖片數與應有的瑕疵警告。
type Case = (&'static str, &'static str, usize, &'static [WarningCause]);

const CASES: &[Case] = {
    use WarningCause::{
        ApproximatedContent, BlankImage, DefaultPageSize, IgnoredRotation, MissingResource,
        PartialContent, PartialImage, PartialPage, SkippedContent,
    };
    &[
        ("normal", PLAIN, 0, &[]),
        ("content_missing_restore", PLAIN, 0, &[]),
        ("content_many_missing_restore", PLAIN, 1, &[]),
        ("content_extra_restore", PLAIN, 0, &[]),
        (
            "content_missing_end_text",
            "Hello text|Open|After words",
            1,
            &[],
        ),
        ("content_unknown_operator", PLAIN, 1, &[SkippedContent]),
        (
            "content_extra_operands",
            "Hello text|Extra|After words",
            1,
            &[],
        ),
        (
            "content_missing_operands",
            "Hello text|Fewer|After words",
            0,
            &[SkippedContent],
        ),
        (
            "content_bad_numbers",
            "Hello text|Numbers|After words",
            1,
            &[],
        ),
        (
            "missing_font",
            "Hello text|Lost font|After words",
            0,
            &[MissingResource],
        ),
        ("missing_image", PLAIN, 0, &[MissingResource]),
        ("missing_ext_state", PLAIN, 1, &[MissingResource]),
        ("jpeg_trailing_nul", PLAIN, 1, &[]),
        ("jpeg_trailing_newline", PLAIN, 1, &[]),
        ("jpeg_missing_end", PLAIN, 1, &[PartialImage]),
        ("jpeg_truncated", PLAIN, 1, &[PartialImage]),
        ("pixels_short", PLAIN, 1, &[PartialImage]),
        ("pixels_long", PLAIN, 1, &[]),
        ("flate_content_no_checksum", PLAIN, 0, &[]),
        ("flate_content_bad_checksum", PLAIN, 0, &[]),
        ("flate_content_truncated", PLAIN, 1, &[PartialContent]),
        ("flate_image_no_checksum", PLAIN, 1, &[]),
        ("flate_image_bad_checksum", PLAIN, 1, &[]),
        ("flate_image_truncated", PLAIN, 1, &[PartialImage]),
        ("length_too_small", PLAIN, 0, &[]),
        ("length_too_large", PLAIN, 0, &[]),
        ("length_past_end", PLAIN, 0, &[]),
        ("leading_bytes", PLAIN, 0, &[]),
        ("leading_bytes_absolute", PLAIN, 0, &[]),
        ("leading_bytes_jpeg", PLAIN, 1, &[]),
        ("missing_media_box", PLAIN, 0, &[DefaultPageSize]),
        ("odd_rotation", PLAIN, 0, &[IgnoredRotation]),
        (
            "cid_font_plain_cff",
            "Hello text|Wrapped font|After words",
            0,
            &[],
        ),
        ("lab_fill", PLAIN, 1, &[]),
        ("lab_image", PLAIN, 1, &[]),
        ("lab_indexed", PLAIN, 1, &[]),
        ("jpeg2000", PLAIN, 1, &[]),
        ("jpeg2000_truncated", PLAIN, 1, &[PartialImage]),
        ("jpeg2000_damaged", PLAIN, 1, &[BlankImage]),
        ("jbig2", PLAIN, 1, &[BlankImage]),
        ("jbig2_whole", PLAIN, 1, &[]),
        ("jbig2_truncated", PLAIN, 1, &[PartialImage]),
        ("jbig2_damaged", PLAIN, 1, &[BlankImage]),
        ("one_broken_page", PLAIN, 0, &[PartialPage]),
        ("jpeg_larger_than_declared", PLAIN, 1, &[]),
        ("jpeg_smaller_than_declared", PLAIN, 1, &[]),
        ("soft_mask_missing", PLAIN, 1, &[ApproximatedContent]),
        ("soft_mask_null", PLAIN, 1, &[ApproximatedContent]),
        ("soft_mask_damaged", PLAIN, 1, &[ApproximatedContent]),
        ("mask_missing", PLAIN, 1, &[ApproximatedContent]),
        ("mask_damaged", PLAIN, 1, &[ApproximatedContent]),
        ("carriage_return_after_stream", PLAIN, 0, &[]),
        ("bad_version", PLAIN, 0, &[]),
        ("missing_kids", PLAIN, 0, &[]),
        ("count_too_large", PLAIN, 0, &[]),
        (
            "to_unicode_garbage",
            "Hello text|Mapped|After words",
            0,
            &[],
        ),
        (
            "to_unicode_bad_entries",
            "Hello text|MAPPed|After words",
            0,
            &[],
        ),
        ("endless_color_space", PLAIN, 0, &[SkippedContent]),
        ("empty_fax", PLAIN, 1, &[BlankImage]),
        ("endless_string", PLAIN, 0, &[SkippedContent]),
    ]
};

fn read(name: &str) -> Vec<u8> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/damaged");
    std::fs::read(folder.join(format!("{name}.pdf"))).expect("測試檔")
}

fn prepare(pdf: &[u8]) -> stardust_sea_pdf::Result<Prepared> {
    let cancel = AtomicBool::new(false);
    convert::prepare(pdf, &convert::Options::default(), &cancel, |_| {})
}

fn part(package: &[u8], name: &str) -> String {
    let archive = rawzip::ZipArchive::from_slice(package).expect("目錄");
    for entry in archive.entries() {
        let entry = entry.expect("項目");
        if entry.file_path().as_ref() == name.as_bytes() {
            let part = archive.get_entry(entry.wayfinder()).expect("內容");
            let mut text = String::new();
            flate2::read::DeflateDecoder::new(part.data())
                .read_to_string(&mut text)
                .expect("XML");
            return text;
        }
    }
    panic!("缺少 {name}");
}

/// 去除標籤後的文字。
fn plain(xml: &str) -> String {
    let mut inside = false;
    xml.chars()
        .filter(|&ch| {
            inside |= ch == '<';
            let keep = !inside;
            inside &= ch != '>';
            keep
        })
        .collect()
}

fn causes(document: &Prepared) -> Vec<WarningCause> {
    let mut causes: Vec<_> = document
        .warnings
        .iter()
        .filter_map(|warning| match &warning.cause {
            Converted::Content(content) => Some(content.cause.clone()),
            Converted::Redrawn { .. } => None,
            other => panic!("其他警告 {other:?}"),
        })
        .collect();
    causes.dedup();
    causes
}

/// 測試結束後移除的資料夾。
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = format!("stardust-sea-pdf-damaged-{}-{name}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        std::fs::create_dir_all(&folder).expect("資料夾");
        Self(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn documents_keep_everything_outside_the_damage() {
    let cancel = AtomicBool::new(false);
    for &(name, words, pictures, expected) in CASES {
        let document = prepare(&read(name)).unwrap_or_else(|error| panic!("{name}：{error}"));
        assert_eq!(causes(&document), expected, "{name} 的警告");
        assert_eq!(
            output::markdown_pictures(&document).len(),
            pictures,
            "{name} 的圖片數"
        );
        let docx = output::write_docx(&document, Vec::new(), &cancel).expect("DOCX");
        let odt = output::write_odt(&document, Vec::new(), &cancel).expect("ODT");
        for xml in [part(&docx, "word/document.xml"), part(&odt, "content.xml")] {
            let text = plain(&xml);
            let mut rest = text.as_str();
            for words in words.split('|') {
                let at = rest
                    .find(words)
                    .unwrap_or_else(|| panic!("{name} 缺少 {words}"));
                rest = &rest[at + words.len()..];
            }
        }
    }
}

#[test]
fn pictures_are_written_for_every_page() {
    let cancel = AtomicBool::new(false);
    for &(name, _, _, expected) in CASES {
        let folder = Folder::new(name);
        let options = pages::Options::default();
        let stem = name.as_ref();
        let reports = pages::export(&read(name), &folder.0, stem, &options, &cancel, |_, _| {})
            .unwrap_or_else(|error| panic!("{name}：{error}"));
        assert_eq!(pages::failed(&reports), 0, "{name}");
        let mut found: Vec<_> = reports
            .iter()
            .flat_map(|report| &report.warnings)
            .map(|warning| warning.cause.clone())
            .collect();
        found.dedup();
        if name == "missing_font" {
            // 替代字型沒有內嵌，也沒有啟用已安裝字型。
            assert_eq!(found.pop(), Some(WarningCause::MissingGlyphs), "{name}");
        }
        assert_eq!(found, expected, "{name} 的警告");
    }
}

#[test]
fn a_broken_page_keeps_its_place() {
    let document = prepare(&read("one_broken_page")).expect("其他頁可讀取");
    assert_eq!(document.summaries().len(), 3);
    let warned: BTreeMap<_, _> = document
        .warnings
        .iter()
        .map(|warning| (warning.page, warning.to_string()))
        .collect();
    assert_eq!(warned.keys().copied().collect::<Vec<_>>(), [Some(2)]);
}

/// 頁面清單中不存在的物件不是頁面，也不改變頁碼。
#[test]
fn missing_pages_are_not_counted() {
    let document = prepare(&read("missing_kids")).expect("其他頁可讀取");
    assert_eq!(document.summaries().len(), 2);
}

#[test]
fn a_file_without_readable_pages_fails() {
    let pdf = read("all_pages_broken");
    assert!(matches!(prepare(&pdf), Err(Error::Damaged(_))));
    let folder = Folder::new("all");
    let cancel = AtomicBool::new(false);
    let options = pages::Options::default();
    let result = pages::export(&pdf, &folder.0, "x".as_ref(), &options, &cancel, |_, _| {});
    assert!(result.is_err());
    assert_eq!(std::fs::read_dir(&folder.0).expect("資料夾").count(), 0);
}

/// 單頁文件，內容為 `data`，`filter` 是串流字典的其他項目。
fn single(filter: &str, data: &[u8]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
        2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n3 0 obj\n<< /Type /Page \
        /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>\nendobj\n4 0 obj\n"
        .to_vec();
    pdf.extend(format!("<< {filter} /Length {} >>\nstream\n", data.len()).bytes());
    pdf.extend(data);
    pdf.extend(b"\nendstream\nendobj\ntrailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n9\n%%EOF\n");
    pdf
}

/// 上限不可當成瑕疵略過，訊息須指出是哪一項與哪一頁。
#[test]
fn limits_still_stop_the_file_and_are_named() {
    use std::io::Write as _;
    let mut bomb = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    bomb.write_all(&vec![b' '; (128 << 20) + 1]).expect("壓縮");
    let bomb = single("/Filter /FlateDecode", &bomb.finish().expect("壓縮"));
    let busy = single("", &b"n ".repeat(2_000_001));
    for (pdf, expected) in [
        (bomb, "單一圖片或串流解壓縮後超過 128 MiB"),
        (busy, "這一頁的繪圖指令超過 2,000,000 個"),
    ] {
        let Err(Error::LimitExceeded(problem)) = prepare(&pdf) else {
            panic!("應超過上限：{expected}");
        };
        let message = problem.to_string();
        assert!(message.contains(expected), "{message}");
        assert!(message.contains("第 1 頁"), "{message}");
        assert_eq!(problem.feature.as_deref(), Some(expected));
    }
    let huge = vec![b' '; (512 << 20) + 1];
    let message = prepare(&huge).expect_err("檔案過大").to_string();
    assert_eq!(message, "PDF 檔案超過 512 MiB 的上限");
}
