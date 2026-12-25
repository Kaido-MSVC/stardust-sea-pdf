#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use stardust_sea_pdf_engine::content::WarningCause;
use stardust_sea_pdf_engine::document::{PdfDocument, Stage};
use stardust_sea_pdf_engine::{Error, Limits, Rotation};

const CATALOG: &[u8] = b"<< /Type /Catalog /Pages 2 0 R >>";
const PAGES: &[u8] = b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [10 20 110 220] >>";
const PAGE: &[u8] = b"<< /Type /Page /Parent 2 0 R >>";

struct Pdf {
    bytes: Vec<u8>,
}

impl Pdf {
    fn new() -> Self {
        Self {
            bytes: b"%PDF-1.7\n".to_vec(),
        }
    }

    fn append(&mut self, data: &[u8]) -> usize {
        let at = self.bytes.len();
        self.bytes.extend_from_slice(data);
        at
    }

    fn object(&mut self, id: u32, generation: u16, value: &[u8]) -> usize {
        let at = self.append(format!("{id} {generation} obj\n").as_bytes());
        self.append(value);
        self.append(b"\nendobj\n");
        at
    }

    fn stream(&mut self, id: u32, dict: &str, bytes: &[u8]) -> usize {
        let at = self.append(format!("{id} 0 obj\n<< {dict} >>\nstream\n").as_bytes());
        self.append(bytes);
        self.append(b"\nendstream\nendobj\n");
        at
    }

    fn table(&mut self, entries: &[(u32, usize, u16, char)], trailer: &str) -> usize {
        let at = self.append(b"xref\n");
        let mut section = String::new();
        if entries.is_empty() {
            section.push_str("0 0\n");
        }
        for (id, value, generation, kind) in entries {
            write!(section, "{id} 1\n{value:010} {generation:05} {kind} \n").expect("可寫入字串");
        }
        write!(section, "trailer\n<< {trailer} >>\n").expect("可寫入字串");
        self.append(section.as_bytes());
        self.eof(at);
        at
    }

    fn eof(&mut self, at: usize) {
        self.append(format!("startxref\n{at}\n%%EOF\n").as_bytes());
    }

    fn pages(&mut self, catalog: &[u8], pages: &[u8], page: &[u8]) -> Vec<(u32, usize, u16, char)> {
        vec![
            (0, 0, 65535, 'f'),
            (1, self.object(1, 0, catalog), 0, 'n'),
            (2, self.object(2, 0, pages), 0, 'n'),
            (3, self.object(3, 0, page), 0, 'n'),
        ]
    }
}

fn compress(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("可壓縮合成資料");
    encoder.finish().expect("可結束壓縮")
}

fn classic(catalog: &[u8], pages: &[u8], page: &[u8]) -> Pdf {
    let mut pdf = Pdf::new();
    let entries = pdf.pages(catalog, pages, page);
    pdf.table(&entries, "/Size 4 /Root 1 0 R");
    pdf
}

#[test]
fn classic_inherits_geometry_and_shared_resources_and_preserves_content_order() {
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        b"<<% Catalog\n/Ty#70e /Cat#61log /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 /MediaBox 7 0 R /CropBox [15 25 105 200] /Rotate -90 /Resources 6 0 R /UserUnit 9 >>",
        b"<< /Type /Page /Parent 2 0 R /UserUnit 2.0 /Contents 9 0 R >>",
    );
    entries.extend([
        (4, pdf.stream(4, "/Length 10 0 R", b"q\n1 0 0 1 2"), 0, 'n'),
        (5, pdf.stream(5, "/Length 7", b" 3 cm Q"), 0, 'n'),
        (6, pdf.object(6, 0, b"<< /ProcSet [/PDF] >>"), 0, 'n'),
        (7, pdf.object(7, 0, b"[110 220 10 20]"), 0, 'n'),
        (8, pdf.object(8, 0, PAGE), 0, 'n'),
        (9, pdf.object(9, 0, b"[4 0 R 5 0 R 5 0 R]"), 0, 'n'),
        (10, pdf.object(10, 0, b"11"), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 11 /Root 1 0 R");
    let flag = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("應解析頁樹");
    assert_eq!(doc.pages().len(), 2);
    let page = &doc.pages()[0];
    assert_eq!(page.media_box, [10., 20., 110., 220.]);
    assert_eq!(page.crop_box, [15., 25., 105., 200.]);
    assert_eq!(page.geometry.visible, page.crop_box);
    assert!((page.geometry.unit - 2.0).abs() < f64::EPSILON);
    assert_eq!(page.geometry.rotation, Rotation::R270);
    assert_eq!(page.resource_count(), 1);
    assert_eq!(doc.pages()[1].resource_count(), 1);
    assert!((doc.pages()[1].geometry.unit - 1.0).abs() < f64::EPSILON);
    let mut logical_content = Vec::new();
    doc.visit_page_contents(0, |part| logical_content.extend_from_slice(part))
        .expect("應依陣列順序解碼");
    assert_eq!(logical_content, b"q\n1 0 0 1 2 3 cm Q 3 cm Q");
    assert_eq!(
        doc.visit_page_contents(2, |_| {})
            .expect_err("頁碼無效")
            .code,
        Error::PageIndex
    );
    flag.store(true, Ordering::Relaxed);
    assert_eq!(
        doc.visit_page_contents(1, |_| {}).expect_err("已取消").code,
        Error::Cancelled
    );
}

fn xref_row(kind: u8, second: usize, third: u16) -> [u8; 7] {
    let second = u32::try_from(second)
        .expect("位移可用四個位元組表示")
        .to_be_bytes();
    let third = third.to_be_bytes();
    [
        kind, second[0], second[1], second[2], second[3], third[0], third[1],
    ]
}

#[derive(Clone, Copy)]
enum XrefLayout {
    Stream,
    Hybrid,
}

fn compressed_page(layout: XrefLayout, index: u16) -> Pdf {
    let mut pdf = Pdf::new();
    let old = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [] >>",
    );
    let prev = matches!(layout, XrefLayout::Hybrid).then(|| pdf.table(&old, "/Size 4 /Root 1 0 R"));
    let compressed = compress(b"3 0 << /Type /Page /Parent 2 0 R >>");
    let storage = pdf.stream(
        4,
        &format!(
            "/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode /Length {}",
            compressed.len()
        ),
        &compressed,
    );
    let at = pdf.bytes.len();
    let rows = [
        xref_row(1, old[1].1, 0),
        xref_row(1, old[2].1, 0),
        xref_row(2, 4, index),
        xref_row(1, storage, 0),
        xref_row(1, at, 0),
    ]
    .concat();
    let encoded = compress(&rows);
    pdf.stream(5, &format!("/Type /XRef /W [1 4 2] /Index [1 5] /Size 6 /Root 1 0 R /Filter /FlateDecode /Length {}", encoded.len()), &encoded);
    if let Some(prev) = prev {
        pdf.table(
            &[(3, 0, 1, 'f')],
            &format!("/Size 6 /Root 1 0 R /Prev {prev} /XRefStm {at}"),
        );
    } else {
        pdf.eof(at);
    }
    pdf
}

#[test]
fn standalone_xref_and_hybrid_take_compressed_page_from_effective_revision() {
    let flag = AtomicBool::new(false);
    for layout in [XrefLayout::Stream, XrefLayout::Hybrid] {
        let pdf = compressed_page(layout, 0);
        let doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag)
            .expect("應從 ObjStm 讀取有效頁面");
        assert_eq!(doc.pages().len(), 1);
        assert_eq!(doc.pages()[0].object.number, 3);
    }
}

#[test]
fn xref_defaults_to_direct_type_and_zero_generation() {
    let mut pdf = Pdf::new();
    let entries = pdf.pages(CATALOG, PAGES, PAGE);
    let at = pdf.bytes.len();
    let mut bytes = Vec::new();
    for offset in [entries[1].1, entries[2].1, entries[3].1, at] {
        bytes.extend_from_slice(
            &u16::try_from(offset)
                .expect("合成位移可用兩個位元組表示")
                .to_be_bytes(),
        );
    }
    pdf.stream(
        4,
        "/Type /XRef /W [0 2 0] /Index [1 4] /Size 5 /Root 1 0 R /Length 8",
        &bytes,
    );
    pdf.eof(at);
    let flag = AtomicBool::new(false);
    let doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("應採欄寬預設值");
    assert_eq!(doc.pages().len(), 1);
}

#[test]
fn later_free_entry_does_not_resurrect_old_page() {
    let mut pdf = compressed_page(XrefLayout::Hybrid, 0);
    let flag = AtomicBool::new(false);
    let prev = stardust_sea_pdf_engine::syntax::inspect(&pdf.bytes, Limits::default(), &flag)
        .expect("有舊修訂")
        .startxref;
    pdf.table(
        &[(3, 0, 1, 'f')],
        &format!("/Size 6 /Root 1 0 R /Prev {prev}"),
    );
    let error = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect_err("頁面已釋放");
    assert_eq!(error.stage, Stage::PageTree);
    assert_eq!(error.code, Error::Malformed);
    // 釋放的物件不算頁面，因此是頁面清單沒有任何頁面。
    assert_eq!(error.object.expect("錯誤含物件").number, 2);
}

#[test]
fn incremental_replacement_respects_generations() {
    let mut pdf = classic(CATALOG, PAGES, PAGE);
    let flag = AtomicBool::new(false);
    let prev = stardust_sea_pdf_engine::syntax::inspect(&pdf.bytes, Limits::default(), &flag)
        .expect("有舊修訂")
        .startxref;
    let pages = pdf.object(
        2,
        0,
        b"<< /Type /Pages /Kids [3 1 R] /Count 1 /MediaBox [1 2 3 4] >>",
    );
    let page = pdf.object(3, 1, PAGE);
    let next = pdf.table(
        &[(2, pages, 0, 'n'), (3, page, 1, 'n')],
        &format!("/Size 4 /Root 1 0 R /Prev {prev}"),
    );
    let doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("應使用新世代");
    assert_eq!(doc.pages()[0].object.generation, 1);
    assert_eq!(doc.pages()[0].media_box, [1., 2., 3., 4.]);
    let old_pages = pdf.object(2, 0, PAGES);
    pdf.table(
        &[(2, old_pages, 0, 'n')],
        &format!("/Size 4 /Root 1 0 R /Prev {next}"),
    );
    assert_eq!(
        PdfDocument::open(&pdf.bytes, Limits::default(), &flag)
            .expect_err("不得讀取過期世代")
            .code,
        Error::Malformed
    );
}

#[test]
fn rejects_bad_object_stream_index_and_generation() {
    let flag = AtomicBool::new(false);
    let wrong_index = compressed_page(XrefLayout::Stream, 1);
    let error = PdfDocument::open(&wrong_index.bytes, Limits::default(), &flag)
        .expect_err("索引超出 ObjStm");
    assert_eq!(error.code, Error::Malformed);
    let mut wrong_gen = compressed_page(XrefLayout::Stream, 0);
    let prev = stardust_sea_pdf_engine::syntax::inspect(&wrong_gen.bytes, Limits::default(), &flag)
        .expect("有舊修訂")
        .startxref;
    let pages = wrong_gen.object(
        2,
        0,
        b"<< /Type /Pages /Kids [3 1 R] /Count 1 /MediaBox [1 2 3 4] >>",
    );
    wrong_gen.table(&[(2, pages, 0, 'n')], &format!("/Size 6 /Prev {prev}"));
    assert_eq!(
        PdfDocument::open(&wrong_gen.bytes, Limits::default(), &flag)
            .expect_err("壓縮物件世代必須為零")
            .code,
        Error::Malformed
    );
}

#[test]
fn rejects_xref_cycle_and_excessive_row_count() {
    let flag = AtomicBool::new(false);
    let mut pdf = Pdf::new();
    let here = pdf.bytes.len();
    pdf.table(&[], &format!("/Size 2 /Root 1 0 R /Prev {here}"));
    let error = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect_err("Prev 自我參照");
    assert_eq!((error.stage, error.code), (Stage::Xref, Error::Malformed));
    let mut pdf = Pdf::new();
    let here = pdf.append(b"xref\n0 1000001\ntrailer\n<< /Size 1000001 /Root 1 0 R >>\n");
    pdf.eof(here);
    assert_eq!(
        PdfDocument::open(&pdf.bytes, Limits::default(), &flag)
            .expect_err("數量與內容不符")
            .code,
        Error::Malformed
    );
    // 真的有這麼多項目才是超過上限。
    for (rows, expected) in [(1_000_000, Error::Malformed), (1_000_001, Error::Limit)] {
        let mut pdf = Pdf::new();
        let entries = format!("/Type /XRef /W [1 0 0] /Size {rows} /Root 1 0 R /Length {rows}");
        let at = pdf.stream(5, &entries, &vec![0; rows]);
        pdf.eof(at);
        let error = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect_err("沒有頁面");
        assert_eq!(error.code, expected);
    }
}

#[test]
fn rejects_invalid_xref_stream_sizes_and_truncation() {
    let flag = AtomicBool::new(false);
    for (dict, bytes) in [
        ("/W [1 4] /Size 2 /Index [1 1] /Length 0", &b""[..]),
        ("/W [0 2 0] /Size 2 /Index [1 2] /Length 0", &b""[..]),
        ("/W [0 2 0] /Size 2 /Index [1 1] /Length 1", &b"\0"[..]),
        ("/W [1 4 2] /Size 2 /Index [1 1] /Length 10", &b""[..]),
    ] {
        let mut pdf = Pdf::new();
        let here = pdf.stream(1, &format!("/Type /XRef /Root 1 0 R {dict}"), bytes);
        pdf.eof(here);
        let error =
            PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect_err("交叉引用串流無效");
        assert_eq!((error.stage, error.code), (Stage::Xref, Error::Malformed));
    }
}

#[test]
fn page_cycles_and_wrong_counts_keep_the_readable_pages() {
    let flag = AtomicBool::new(false);
    let cycle = b"<< /Type /Pages /Kids [2 0 R] /Count 1 >>";
    let pdf = classic(CATALOG, cycle, PAGE);
    let error = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect_err("沒有頁面");
    assert_eq!(
        (error.stage, error.code),
        (Stage::PageTree, Error::Malformed)
    );
    for (pages, count) in [
        (
            &b"<< /Type /Pages /Kids [3 0 R 3 0 R] /Count 2 /MediaBox [0 0 1 1] >>"[..],
            2,
        ),
        (
            &b"<< /Type /Pages /Kids [3 0 R] /Count 2 /MediaBox [0 0 1 1] >>"[..],
            1,
        ),
    ] {
        let pdf = classic(CATALOG, pages, PAGE);
        let doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("有一頁可讀");
        assert_eq!(doc.pages().len(), count);
    }
    let limits = Limits {
        pages: 0,
        ..Limits::default()
    };
    let pdf = classic(CATALOG, PAGES, PAGE);
    let error = PdfDocument::open(&pdf.bytes, limits, &flag).expect_err("超過頁數上限");
    assert_eq!(error.code, Error::Limit);
}

#[test]
fn ignores_a_crop_box_outside_the_page_and_rejects_encrypted_pdf() {
    let flag = AtomicBool::new(false);
    let pdf = classic(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /CropBox [300 400 500 600] >>",
    );
    let doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("改用 MediaBox");
    let page = &doc.pages()[0];
    assert_eq!(page.crop_box, page.media_box);
    let mut pdf = Pdf::new();
    let entries = pdf.pages(CATALOG, PAGES, PAGE);
    pdf.table(&entries, "/Size 4 /Root 1 0 R /Encrypt 9 0 R");
    assert_eq!(
        PdfDocument::open(&pdf.bytes, Limits::default(), &flag)
            .expect_err("加密字典不存在，也不重建")
            .code,
        Error::Malformed
    );
}

fn content_pdf(dict: &str, data: &[u8], length_value: Option<&[u8]>) -> Pdf {
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Contents [4 0 R] >>",
    );
    entries.push((4, pdf.stream(4, dict, data), 0, 'n'));
    if let Some(length) = length_value {
        entries.push((5, pdf.object(5, 0, length), 0, 'n'));
    }
    pdf.table(&entries, "/Size 6 /Root 1 0 R");
    pdf
}

#[test]
fn invalid_lengths_are_replaced_by_the_position_of_endstream() {
    let flag = AtomicBool::new(false);
    for length in [
        &b"5 0 R"[..],
        &b"4 0 R"[..],
        &b"99999"[..],
        &b"-1"[..],
        &b"2"[..],
    ] {
        let pdf = content_pdf("/Length 5 0 R", b"q Q", Some(length));
        let mut doc =
            PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("頁樹本身有效");
        let mut data = Vec::new();
        doc.visit_page_contents(0, |part| data.extend_from_slice(part))
            .expect("找得到 endstream");
        assert_eq!(data.trim_ascii(), b"q Q");
    }
}

#[test]
fn rejects_unsupported_filters_and_applies_limits() {
    let flag = AtomicBool::new(false);
    let payload = compress(&vec![0; 20_000]);
    let cases = [
        (
            "/DCTDecode",
            payload.as_slice(),
            Limits::default(),
            Error::Unsupported,
        ),
        (
            "/FlateDecode",
            payload.as_slice(),
            Limits {
                stream: 8192,
                ..Limits::default()
            },
            Error::Limit,
        ),
        (
            "/FlateDecode",
            payload.as_slice(),
            Limits {
                expanded: 19999,
                ..Limits::default()
            },
            Error::Limit,
        ),
    ];
    for (filter, bytes, limits, expected) in cases {
        let pdf = content_pdf(
            &format!("/Filter {filter} /Length {}", bytes.len()),
            bytes,
            None,
        );
        let mut doc = PdfDocument::open(&pdf.bytes, limits, &flag).expect("頁樹本身有效");
        let error = doc.visit_page_contents(0, |_| {}).expect_err("串流應失敗");
        assert_eq!((error.stage, error.code), (Stage::Contents, expected));
    }
}

#[test]
fn leading_line_end_and_empty_hybrid_table_keep_object_identity_checks() {
    let flag = AtomicBool::new(false);
    let mut pdf = Pdf::new();
    let catalog_separator = pdf.append(b"\r\n");
    pdf.object(1, 0, CATALOG);
    let pages = pdf.object(2, 0, PAGES);
    let page = pdf.object(3, 0, PAGE);
    let at = pdf.bytes.len();
    let rows = xref_row(1, page, 0);
    pdf.stream(
        4,
        "/Type /XRef /W [1 4 2] /Index [3 1] /Size 4 /Length 7",
        &rows,
    );
    let base = pdf.table(
        &[(1, catalog_separator, 0, 'n'), (2, pages, 0, 'n')],
        "/Root 1 0 R /Size 5",
    );
    let trailer = format!("/Size 5 /Root 1 0 R /Prev {base} /XRefStm {at}");
    let prev = pdf.table(&[], &trailer);
    let doc =
        PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("應合併空主表及補充串流");
    assert_eq!(doc.pages().len(), 1);
    assert_eq!(doc.warnings(), []);
    pdf.table(&[(1, page, 0, 'n')], &format!("/Size 5 /Prev {prev}"));
    let rebuilt =
        PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("位移指向其他物件時應重建");
    assert_eq!(rebuilt.pages().len(), 1);
    assert_eq!(rebuilt.warnings()[0].cause, WarningCause::Rebuilt);
}

#[test]
fn rejects_object_stream_with_inconsistent_first_or_count() {
    let flag = AtomicBool::new(false);
    for (first, count) in [(0, 1), (5, 1), (4, 2), (4, 1_000_001)] {
        let mut pdf = Pdf::new();
        let entries = pdf.pages(CATALOG, PAGES, PAGE);
        let value = b"3 0 << /Type /Page /Parent 2 0 R >>";
        let stream = pdf.stream(
            4,
            &format!(
                "/Type /ObjStm /N {count} /First {first} /Length {}",
                value.len()
            ),
            value,
        );
        let at = pdf.bytes.len();
        let rows = [xref_row(2, 4, 0), xref_row(1, stream, 0)].concat();
        pdf.stream(
            5,
            "/Type /XRef /W [1 4 2] /Index [3 2] /Size 6 /Length 14",
            &rows,
        );
        pdf.table(&entries, &format!("/Size 6 /Root 1 0 R /XRefStm {at}"));
        let error =
            PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect_err("ObjStm 標頭錯誤");
        assert_eq!(
            (error.stage, error.code),
            (Stage::PageTree, Error::Malformed)
        );
    }
}

/// 頁樹深度 `tree_depth`，頁面位於 `streams` 層 `ObjStm` 長度鏈的最內層，最後一層字典含 `nesting` 層陣列。
fn deep_recursion_pdf(tree_depth: u32, streams: u32, nesting: usize) -> Vec<u8> {
    let mut pdf = Pdf::new();
    let page = tree_depth + 2;
    let stream_id = |i: u32| page + i;
    let length_id = |i: u32| page + streams + i;
    let xref_id = page + 2 * streams;
    let mut offsets = vec![(1, pdf.object(1, 0, CATALOG))];
    for node in 2..page {
        let kid = node + 1;
        let parent = if node == 2 {
            "/MediaBox [0 0 10 10]".to_owned()
        } else {
            format!("/Parent {} 0 R", node - 1)
        };
        let dict = format!("<< /Type /Pages /Kids [{kid} 0 R] /Count 1 {parent} >>");
        offsets.push((node, pdf.object(node, 0, dict.as_bytes())));
    }
    let mut contents = vec![format!(
        "{page} 0 << /Type /Page /Parent {} 0 R >>",
        page - 1
    )];
    for i in 1..streams {
        let previous = contents.last().expect("至少一層").len();
        contents.push(format!("{} 0 {previous}", length_id(i)));
    }
    let deep = format!("{}0{}", "[".repeat(nesting), "]".repeat(nesting));
    for i in 1..=streams {
        let content = &contents[usize::try_from(i - 1).expect("層數很小")];
        let header = content.find(' ').expect("含物件編號") + 3;
        let length = if i == streams {
            format!("{} /Deep {deep}", content.len())
        } else {
            format!("{} 0 R", length_id(i))
        };
        let dict = format!("/Type /ObjStm /N 1 /First {header} /Length {length}");
        offsets.push((
            stream_id(i),
            pdf.stream(stream_id(i), &dict, content.as_bytes()),
        ));
    }
    let at = pdf.bytes.len();
    offsets.push((xref_id, at));
    let mut rows = Vec::new();
    for id in 1..=xref_id {
        let row = if id == page {
            xref_row(2, usize::try_from(stream_id(1)).expect("編號很小"), 0)
        } else if id > page + streams && id < xref_id {
            let container = stream_id(id - page - streams + 1);
            xref_row(2, usize::try_from(container).expect("編號很小"), 0)
        } else {
            let offset = offsets
                .iter()
                .find(|(number, _)| *number == id)
                .expect("直接物件有位移")
                .1;
            xref_row(1, offset, 0)
        };
        rows.extend_from_slice(&row);
    }
    let dict = format!(
        "/Type /XRef /W [1 4 2] /Index [1 {xref_id}] /Size {} /Root 1 0 R /Length {}",
        xref_id + 1,
        rows.len()
    );
    pdf.stream(xref_id, &dict, &rows);
    pdf.eof(at);
    pdf.bytes
}

/// Windows 主執行緒預設 1 MiB 堆疊；三種遞迴同時達上限時仍須以錯誤結束。
fn open_on_small_stack(bytes: Vec<u8>) -> Result<usize, Error> {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let flag = AtomicBool::new(false);
            PdfDocument::open(&bytes, Limits::default(), &flag)
                .map(|doc| doc.pages().len())
                .map_err(|error| error.code)
        })
        .expect("可建立測試執行緒")
        .join()
        .expect("解析不得溢位堆疊或 panic")
}

#[test]
fn combined_recursion_limits_fit_in_one_mebibyte_stack() {
    assert_eq!(open_on_small_stack(deep_recursion_pdf(63, 32, 60)), Ok(1));
    assert_eq!(
        open_on_small_stack(deep_recursion_pdf(63, 33, 60)),
        Err(Error::Limit)
    );
    assert_eq!(
        open_on_small_stack(deep_recursion_pdf(64, 1, 0)),
        Err(Error::Limit)
    );
}

#[test]
fn object_stream_length_stored_in_itself_does_not_recurse() {
    let mut pdf = Pdf::new();
    let entries = pdf.pages(CATALOG, PAGES, PAGE);
    let value = b"3 0 5 31 << /Type /Page /Parent 2 0 R >> 59";
    let stream = pdf.stream(4, "/Type /ObjStm /N 2 /First 9 /Length 5 0 R", value);
    let at = pdf.bytes.len();
    let rows = [xref_row(2, 4, 0), xref_row(1, stream, 0), xref_row(2, 4, 1)].concat();
    pdf.stream(
        6,
        "/Type /XRef /W [1 4 2] /Index [3 3] /Size 7 /Length 21",
        &rows,
    );
    pdf.table(&entries, &format!("/Size 7 /Root 1 0 R /XRefStm {at}"));
    let flag = AtomicBool::new(false);
    let doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("以 endstream 為準");
    assert_eq!(doc.pages().len(), 1);
}

#[test]
fn rejects_filter_chain_longer_than_limit() {
    let flag = AtomicBool::new(false);
    let filters = "/ASCIIHexDecode ".repeat(17);
    let pdf = content_pdf(&format!("/Filter [{filters}] /Length 1"), b">", None);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("頁樹本身有效");
    let error = doc.visit_page_contents(0, |_| {}).expect_err("濾鏡過多");
    assert_eq!((error.stage, error.code), (Stage::Contents, Error::Limit));
}

/// `ASCIIHex` 解出 8,257 位元組的 `RunLength` 資料，再展開為 8,192 位元組。
fn two_stage_content() -> Pdf {
    let mut encoded = Vec::new();
    for block in 0..64_u8 {
        encoded.push(127);
        encoded.extend(std::iter::repeat_n(block, 128));
    }
    encoded.push(128);
    let mut hex = String::new();
    for byte in &encoded {
        write!(hex, "{byte:02x}").expect("可寫入字串");
    }
    hex.push('>');
    content_pdf(
        &format!(
            "/Filter [/ASCIIHexDecode /RunLengthDecode] /Length {}",
            hex.len()
        ),
        hex.as_bytes(),
        None,
    )
}

#[test]
fn decoded_content_buffers_are_returned_after_each_visit() {
    let flag = AtomicBool::new(false);
    let pdf = two_stage_content();
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("頁樹本身有效");
    assert_eq!(doc.buffer_usage().live, 0);
    for _ in 0..2 {
        let mut length = 0;
        doc.visit_page_contents(0, |part| {
            length += part.len();
        })
        .expect("兩階段解碼成功");
        assert_eq!(length, 8192);
        assert_eq!(doc.buffer_usage().live, 0, "內容交付後應歸還");
    }
    let usage = doc.buffer_usage();
    assert!(
        usage.peak >= 8257 + 8192,
        "兩個階段同時存活時都要計入：{usage:?}"
    );
    assert_eq!(usage.limit, stardust_sea_pdf_engine::MAX_MANAGED_BYTES);
}

#[test]
fn shared_contents_are_decoded_once_and_released_after_both_pages() {
    let flag = AtomicBool::new(false);
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /MediaBox [0 0 100 100] >>",
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>",
    );
    entries.extend([
        (
            4,
            pdf.stream(4, "/Filter /ASCIIHexDecode /Length 5", b"7120>"),
            0,
            'n',
        ),
        (
            5,
            pdf.object(5, 0, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>"),
            0,
            'n',
        ),
    ]);
    pdf.table(&entries, "/Size 6 /Root 1 0 R");
    let limits = Limits {
        expanded: 2,
        ..Limits::default()
    };
    let mut doc = PdfDocument::open(&pdf.bytes, limits, &flag).expect("應解析頁樹");
    for page in [1, 1, 0] {
        doc.visit_page_contents(page, |bytes| assert_eq!(bytes, b"q "))
            .expect("同一串流只需一次解碼配額");
        assert_eq!(doc.buffer_usage().live > 0, page == 1);
    }
}

#[test]
fn fallible_contents_visitor_identifies_stream_and_stops() {
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Contents [4 0 R 6 0 R] >>",
    );
    let stream = pdf.stream(5, "/Length 1", b"q");
    entries.extend([
        (4, pdf.object(4, 0, b"5 0 R"), 0, 'n'),
        (5, stream, 0, 'n'),
        (6, pdf.stream(6, "/Length 1", b"Q"), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 7 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("可開啟");
    let mut visited = 0;
    let failure = doc
        .try_visit_page_contents(0, |object, offset, bytes| {
            visited += 1;
            assert_eq!(
                (object.number, object.generation, offset, bytes),
                (5, 0, Some(stream), b"q".as_slice())
            );
            Err(Error::Unsupported)
        })
        .expect_err("回呼錯誤停止走訪");
    assert_eq!(visited, 1);
    assert_eq!(
        (failure.stage, failure.code, failure.offset),
        (Stage::Contents, Error::Unsupported, Some(stream))
    );
    assert_eq!(failure.object.expect("含來源物件").number, 5);
}

#[test]
fn managed_buffer_limit_fails_cleanly_and_keeps_document_usable() {
    let flag = AtomicBool::new(false);
    let pdf = two_stage_content();
    let limits = Limits {
        buffers: 12_000,
        ..Limits::default()
    };
    let mut doc = PdfDocument::open(&pdf.bytes, limits, &flag).expect("頁樹本身有效");
    for _ in 0..2 {
        let error = doc
            .visit_page_contents(0, |_| {})
            .expect_err("單一階段可容納，兩階段合計超額");
        assert_eq!((error.stage, error.code), (Stage::Contents, Error::Limit));
        assert_eq!(doc.buffer_usage().live, 0, "錯誤路徑也要歸還");
    }
    let roomy = Limits {
        buffers: 64 << 10,
        ..Limits::default()
    };
    let mut doc = PdfDocument::open(&pdf.bytes, roomy, &flag).expect("頁樹本身有效");
    doc.visit_page_contents(0, |_| {}).expect("預算足夠時成功");
}

#[test]
fn object_stream_cache_stays_charged_and_xref_stream_decode_is_counted() {
    let flag = AtomicBool::new(false);
    let pdf = compressed_page(XrefLayout::Stream, 0);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("應讀取 ObjStm");
    let cached = doc.buffer_usage().live;
    assert!(cached > 0, "ObjStm 快取應持續計入");
    doc.visit_page_contents(0, |_| {}).expect("頁面沒有內容");
    assert_eq!(doc.buffer_usage().live, cached);
    let tight = Limits {
        buffers: 16,
        ..Limits::default()
    };
    let error = PdfDocument::open(&pdf.bytes, tight, &flag).expect_err("交叉引用串流解碼超額");
    assert_eq!((error.stage, error.code), (Stage::Xref, Error::Limit));
}

#[test]
fn follows_indirect_filter_and_parameter_values() {
    let flag = AtomicBool::new(false);
    let payload = compress(&[3, 4]);
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Contents [4 0 R] >>",
    );
    let stream = pdf.stream(
        4,
        &format!("/Filter 5 0 R /DecodeParms 6 0 R /Length {}", payload.len()),
        &payload,
    );
    entries.extend([
        (4, stream, 0, 'n'),
        (5, pdf.object(5, 0, b"[/FlateDecode]"), 0, 'n'),
        (
            6,
            pdf.object(6, 0, b"[<< /Predictor 2 /Columns 7 0 R >>]"),
            0,
            'n',
        ),
        (7, pdf.object(7, 0, b"2"), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 8 /Root 1 0 R");
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &flag).expect("應解析頁樹");
    let mut decoded = Vec::new();
    doc.visit_page_contents(0, |part| decoded.extend_from_slice(part))
        .expect("應解析間接濾鏡參數");
    assert_eq!(decoded, [3, 7]);
}

#[test]
fn p2_scene_keeps_text_path_order_and_source_across_fragments() {
    use stardust_sea_pdf_engine::content::{Event, PathSegment};
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(CATALOG,PAGES,b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 6 0 R >> >> /Contents [4 0 R 5 0 R] >>");
    let first = b"q 1 0 0 1 3 4 cm BT /F 10 Tf 1 0 0 1 15 20 Tm [(A) ";
    let second = b"-100 (B)] TJ ET 1 2 m 3 4 l S Q";
    let cmap = b"1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <41> <D83DDE00> endbfchar 1 beginbfrange <42> <42> [<00660069>] endbfrange";
    entries.extend([
        (4,pdf.stream(4,&format!("/Length {}",first.len()),first),0,'n'),
        (5,pdf.stream(5,&format!("/Length {}",second.len()),second),0,'n'),
        (6,pdf.object(6,0,b"<< /Subtype /TrueType /BaseFont /Test /FirstChar 65 /LastChar 66 /Widths [500 600] /ToUnicode 7 0 R /FontDescriptor << /Ascent 800 /Descent -200 >> >>"),0,'n'),
        (7,pdf.stream(7,&format!("/Length {}",cmap.len()),cmap),0,'n'),
    ]);
    pdf.table(&entries, "/Size 8 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("合成 PDF 可讀");
    let scene = doc.read_scene(0).expect("跨片段 TJ 可解譯");
    let [Event::Text(first), Event::Text(second), Event::Path(path)] = scene.events.as_slice()
    else {
        panic!("應保留文字和路徑的順序");
    };
    assert_eq!(
        (first.cluster.text.as_str(), second.cluster.text.as_str()),
        ("😀", "fi")
    );
    assert_eq!(first.origin, [18., 24.]);
    assert_eq!(second.origin, [24., 24.]);
    let one = first.cluster.source.expect("含來源");
    let two = second.cluster.source.expect("含來源");
    assert_eq!(
        (one.op, two.op, one.object, two.offset - one.offset),
        (two.op, one.op, 4, 1)
    );
    assert_eq!(
        path.segments,
        [PathSegment::Move([4., 6.]), PathSegment::Line([6., 8.])]
    );
}

#[test]
fn p3_identity_v_uses_pdf_origins_and_signed_vertical_displacements() {
    use stardust_sea_pdf_engine::content::Event;

    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 5 0 R >> >> /Contents 4 0 R >>",
    );
    let content =
        b"BT /F 10 Tf 50 Tz 1 Tc 99 Tw 1 0 0 1 100 200 Tm [<0041> 200 <004200200043>] TJ ET";
    let cmap = b"1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfchar <0041> <D83DDE00> endbfchar";
    entries.extend([
        (4, pdf.stream(4, &format!("/Length {}", content.len()), content), 0, 'n'),
        (5, pdf.object(5, 0, b"<< /Subtype /Type0 /BaseFont /Example /Encoding /Identity-V /DescendantFonts [6 0 R] /ToUnicode 7 0 R >>"), 0, 'n'),
        (6, pdf.object(6, 0, b"<< /Subtype /CIDFontType2 /DW 600 /W [32 [800]] /DW2 [800 -1100] /W2 [65 [-900 200 700] 66 66 300 400 500] /FontDescriptor << /Ascent 800 /Descent -200 >> >>"), 0, 'n'),
        (7, pdf.stream(7, &format!("/Length {}", cmap.len()), cmap), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 8 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut doc =
        PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("可讀取合成 PDF");
    let scene = doc.read_scene(0).expect("支援 Identity-V");
    let [
        Event::Text(first),
        Event::Text(second),
        Event::Text(space),
        Event::Text(last),
    ] = scene.events.as_slice()
    else {
        panic!("應按來源順序交付四個字碼");
    };
    assert_eq!(first.origin, [99., 193.]);
    assert_eq!(second.origin, [98., 185.]);
    assert_eq!(space.origin, [98., 186.]);
    assert_eq!(last.origin, [98.5, 176.]);
    assert!((first.cluster.advance_pt - 8.).abs() < 1e-9);
    assert!((second.cluster.advance_pt - 4.).abs() < 1e-9);
    assert!((space.cluster.advance_pt - 10.).abs() < 1e-9);
    assert_eq!(first.cluster.text, "😀");
    assert_eq!(space.cluster.cid, Some(32));
    assert!(space.cluster.text.is_empty(), "不得以 CID 猜測 Unicode");
    assert_eq!(
        last.cluster.source.expect("保留來源").offset
            - first.cluster.source.expect("保留來源").offset,
        6
    );
}

#[test]
fn p3_pdf_encoding_difference_resolves_bare_cff_and_opentype_glyph_names() {
    use stardust_sea_pdf_engine::content::Event;
    for (program, subtype, metric) in [
        (
            include_bytes!("fixtures/p3-font/simple.cff").as_slice(),
            "Type1C",
            500.,
        ),
        (
            include_bytes!("fixtures/p3-font/test.otf").as_slice(),
            "OpenType",
            540.,
        ),
    ] {
        let mut pdf = Pdf::new();
        let mut entries = pdf.pages(CATALOG, PAGES, b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 5 0 R >> >> /Contents 4 0 R >>");
        let content = b"BT /F 10 Tf 1 0 0 1 50 70 Tm (A) Tj ET";
        entries.extend([
            (4, pdf.stream(4, &format!("/Length {}", content.len()), content), 0, 'n'),
            (5, pdf.object(5, 0, b"<< /Subtype /Type1 /BaseFont /Test /Encoding << /Differences [65 /space] >> /FirstChar 65 /LastChar 65 /Widths [810] /FontDescriptor << /Ascent 800 /Descent -200 /FontFile3 6 0 R >> >>"), 0, 'n'),
            (6, pdf.stream(6, &format!("/Subtype /{subtype} /Length {}", program.len()), program), 0, 'n'),
        ]);
        pdf.table(&entries, "/Size 7 /Root 1 0 R");
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("合成 PDF");
        let scene = doc.read_scene(0).expect("幷取字型輪廓");
        let [Event::Text(text)] = scene.events.as_slice() else {
            panic!("需要文字事件")
        };
        let outline = text.outline.as_ref().expect("編碼指定的輪廓");
        assert_eq!(outline.gid, 1);
        assert_eq!(text.cluster.text, " ");
        assert!((outline.advance.expect("字型度量") - metric).abs() < 1e-9);
        assert!((text.cluster.advance_pt - 8.1).abs() < 1e-9);
    }
}

#[test]
fn p3_type3_font_matrix_uses_translation_for_ink_only_and_restores_state() {
    use stardust_sea_pdf_engine::content::{Event, PathSegment};

    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 5 0 R >> >> /Contents 4 0 R >>",
    );
    let content = b"BT /F 10 Tf 1 0 0 1 50 70 Tm (AA) Tj ET 20 25 m 30 25 l S";
    let proc = b"500 0 0 0 300 300 d1 0 0 m 100 100 l S";
    entries.extend([
        (4, pdf.stream(4, &format!("/Length {}", content.len()), content), 0, 'n'),
        (5, pdf.object(5, 0, b"<< /Subtype /Type3 /FontMatrix [.002 0 0 .001 .1 .2] /FontBBox [0 0 300 300] /CharProcs << /A 6 0 R >> /Encoding << /Differences [65 /A] >> /FirstChar 65 /LastChar 65 /Widths [500] >>"), 0, 'n'),
        (6, pdf.stream(6, &format!("/Length {}", proc.len()), proc), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 7 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("開啟合成 PDF");
    let scene = doc.read_scene(0).expect("執行兩次 CharProc");
    let [
        Event::Text(first),
        Event::Path(ink),
        Event::Text(second),
        Event::Path(second_ink),
        Event::Path(page_line),
    ] = scene.events.as_slice()
    else {
        panic!("字形繪圖應留在各字碼之後");
    };
    assert_eq!(first.cluster.text, "A");
    assert_eq!(first.origin, [50., 70.]);
    assert_eq!(second.origin, [60., 70.]);
    assert_eq!(
        ink.segments,
        [PathSegment::Move([51., 72.]), PathSegment::Line([53., 73.])]
    );
    assert_eq!(second_ink.segments[0], PathSegment::Move([61., 72.]));
    assert!(ink.glyph_path && second_ink.glyph_path && !page_line.glyph_path);
    assert_eq!(page_line.segments[0], PathSegment::Move([20., 25.]));
}

#[test]
fn p3_embedded_outlines_keep_gid_and_pdf_advance_when_actual_text_replaces_unicode() {
    use stardust_sea_pdf_engine::content::{Event, PathSegment};

    for (program, kind, descriptor, stream) in [
        (
            include_bytes!("fixtures/p3-font/test.ttf").as_slice(),
            "/CIDFontType2 /CIDToGIDMap 8 0 R",
            "/FontFile2 7 0 R",
            "",
        ),
        (
            include_bytes!("fixtures/p3-font/cid.cff").as_slice(),
            "/CIDFontType0",
            "/FontFile3 7 0 R",
            "/Subtype /CIDFontType0C",
        ),
    ] {
        let mut pdf = Pdf::new();
        let mut entries = pdf.pages(
            CATALOG, PAGES,
            b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 5 0 R >> >> /Contents 4 0 R >>",
        );
        let content = b"BT /F 10 Tf 1 0 0 1 50 70 Tm /Span << /ActualText <FEFF6F22> >> BDC <002A002A> Tj EMC ET";
        let mut cid_map = [0u8; 86];
        cid_map[85] = 1;
        entries.extend([
            (4, pdf.stream(4, &format!("/Length {}", content.len()), content), 0, 'n'),
            (5, pdf.object(5, 0, b"<< /Subtype /Type0 /BaseFont /Test /Encoding /Identity-H /DescendantFonts [6 0 R] >>"), 0, 'n'),
            (6, pdf.object(6, 0, format!("<< /Subtype {kind} /W [42 [810]] /FontDescriptor << /Ascent 800 /Descent -200 {descriptor} >> >>").as_bytes()), 0, 'n'),
            (7, pdf.stream(7, &format!("{stream} /Length {}", program.len()), program), 0, 'n'),
            (8, pdf.stream(8, "/Length 86", &cid_map), 0, 'n'),
        ]);
        pdf.table(&entries, "/Size 9 /Root 1 0 R");
        let cancel = AtomicBool::new(false);
        let mut doc =
            PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("開啟合成 PDF");
        let scene = doc.read_scene(0).expect("解譯嵌入字型");
        let [Event::Text(text), Event::Text(continuation)] = scene.events.as_slice() else {
            panic!("ActualText 應保留兩個繪製事件");
        };
        let glyph = text.outline.as_ref().expect("第一個輪廓");
        let second = continuation.outline.as_ref().expect("第二個輪廓");
        assert!(std::rc::Rc::ptr_eq(glyph, second), "同頁同字型重用輪廓");
        assert_eq!((text.cluster.cid, glyph.gid), (Some(42), 1));
        assert_eq!(text.cluster.text, "漢");
        assert_eq!(continuation.cluster.text, "");
        assert!((text.cluster.advance_pt - 16.2).abs() < 1e-9);
        assert!((continuation.origin[0] - 58.1).abs() < 1e-9);
        assert!(glyph.segments().contains(&PathSegment::Line([100., 0.])));
        assert_eq!(
            text.glyph_transform.point([100., 0.]).expect("映射輪廓"),
            [51., 70.]
        );
    }
}

#[test]
fn p3_simple_truetype_uses_builtin_byte_map_without_pdf_encoding() {
    use stardust_sea_pdf_engine::content::{Event, PathSegment};

    let original = include_bytes!("fixtures/p3-font/test.ttf");
    let table_count = u16::from_be_bytes([original[4], original[5]]);
    let end = 12 + 16 * usize::from(table_count);
    let offset = u32::try_from(original.len() + 16).expect("合成字型大小");
    let mut font = original[..12].to_vec();
    font[4..6].copy_from_slice(&(table_count + 1).to_be_bytes());
    font.extend_from_slice(b"cmap");
    font.extend_from_slice(&[0; 4]); // 解析測例無須驗證表校驗碼。
    font.extend_from_slice(&offset.to_be_bytes());
    font.extend_from_slice(&274u32.to_be_bytes());
    for table in original[12..end].chunks_exact(16) {
        let address = u32::from_be_bytes(table[8..12].try_into().expect("表位址"));
        font.extend_from_slice(&table[..8]);
        font.extend_from_slice(&(address + 16).to_be_bytes());
        font.extend_from_slice(&table[12..]);
    }
    font.extend_from_slice(&original[end..]);
    // Macintosh (1, 0) format 0。原始字碼 0x81 指向 GID 1，
    // Unicode U+6F22 僅供擷取，不能用來反查此表。
    font.extend_from_slice(&[0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 12, 0, 0, 1, 6, 0, 0]);
    let mut glyphs = [0u8; 256];
    glyphs[0x81] = 1;
    font.extend_from_slice(&glyphs);

    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 5 0 R >> >> /Contents 4 0 R >>",
    );
    let text = b"BT /F 10 Tf 1 0 0 1 50 70 Tm <8182> Tj ET";
    let unicode =
        b"1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <81> <6F22> endbfchar";
    entries.extend([
        (4, pdf.stream(4, &format!("/Length {}", text.len()), text), 0, 'n'),
        (5, pdf.object(5, 0, b"<< /Subtype /TrueType /BaseFont /Synthetic /FirstChar 129 /LastChar 130 /Widths [810 400] /FontDescriptor << /Flags 4 /Ascent 800 /Descent -200 /FontFile2 6 0 R >> /ToUnicode 7 0 R >>"), 0, 'n'),
        (6, pdf.stream(6, &format!("/Length {}", font.len()), &font), 0, 'n'),
        (7, pdf.stream(7, &format!("/Length {}", unicode.len()), unicode), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 8 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("合成 PDF");
    let scene = doc.read_scene(0).expect("讀取內建編碼字型");
    let [Event::Text(first), Event::Text(unmapped)] = scene.events.as_slice() else {
        panic!("合成頁應保留兩個文字事件");
    };
    let glyph = first.outline.as_ref().expect("原始字碼 0x81 有輪廓");
    assert_eq!(glyph.gid, 1);
    assert_eq!(first.cluster.text, "漢");
    assert!(glyph.segments().contains(&PathSegment::Line([100., 0.])));
    assert!(unmapped.outline.is_none(), "未定義字碼不可變成空白字形");
}

#[test]
fn p2_form_resources_and_budget_and_cycle() {
    use stardust_sea_pdf_engine::content::{Event, PathSegment};
    let mut pdf = Pdf::new();
    let mut entries=pdf.pages(CATALOG,PAGES,b"<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Fm 5 0 R /Cycle 6 0 R >> >> /Contents 4 0 R >>");
    let page = b"/Fm Do 10 20 m 12 20 l S /Cycle Do";
    let form = b"0 0 m 10 0 l S";
    let cycle = b"/Cycle Do";
    entries.extend([
        (
            4,
            pdf.stream(4, &format!("/Length {}", page.len()), page),
            0,
            'n',
        ),
        (
            5,
            pdf.stream(
                5,
                &format!(
                    "/Subtype /Form /BBox [0 0 30 30] /Matrix [1 0 0 1 22 23] /Length {}",
                    form.len()
                ),
                form,
            ),
            0,
            'n',
        ),
        (
            6,
            pdf.stream(
                6,
                &format!("/Subtype /Form /BBox [0 0 30 30] /Length {}", cycle.len()),
                cycle,
            ),
            0,
            'n',
        ),
    ]);
    pdf.table(&entries, "/Size 7 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(
        &pdf.bytes,
        Limits {
            ops_per_page: 3,
            ..Limits::default()
        },
        &cancel,
    )
    .expect("合成 PDF 可讀");
    assert_eq!(
        doc.read_scene(0).expect_err("Form 與父頁共用指令配額").code,
        Error::Limit
    );
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("合成 PDF 可讀");
    let scene = doc.read_scene(0).expect("只略過循環的 Form");
    assert_eq!(scene.warnings.len(), 1);
    let mut no_cycle = pdf.bytes;
    let start = no_cycle
        .windows(page.len())
        .position(|bytes| bytes == page)
        .expect("有效測例");
    no_cycle[start + page.len() - 9..start + page.len()].fill(b' ');
    let mut doc = PdfDocument::open(&no_cycle, Limits::default(), &cancel).expect("合成 PDF 可讀");
    let scene = doc.read_scene(0).expect("Form 返回後仍可讀取父頁");
    let [Event::Path(child), Event::Path(parent)] = scene.events.as_slice() else {
        panic!("應有兩條路徑");
    };
    assert_eq!(child.segments[0], PathSegment::Move([22., 23.]));
    assert_eq!(parent.segments[0], PathSegment::Move([10., 20.]));
}

#[test]
fn p3_direct_type3_uses_charproc_paint_for_all_visible_modes() {
    use stardust_sea_pdf_engine::content::{Event, FillRule, PathSegment};

    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(CATALOG, PAGES,
        b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F << /Subtype /Type3 /FontMatrix [.001 0 0 .001 0 0] /FontBBox [0 0 300 300] /CharProcs << /A 5 0 R >> /Encoding << /Differences [65 /A] >> /FirstChar 65 /LastChar 65 /Widths [500] >> >> >> /Contents 4 0 R >>");
    let content = b"0 1 0 rg 2 w 1 J 2 j 4 M [.5 .5] .25 d BT /F 10 Tf 1 0 0 1 50 70 Tm 0 Tr (A) Tj 1 Tr (A) Tj 2 Tr (A) Tj 3 Tr (A) Tj 4 Tr (A) Tj 5 Tr (A) Tj 6 Tr (A) Tj 7 Tr (A) Tj ET 20 25 10 10 re f";
    let proc = b"500 0 d0 1 0 0 rg 0 0 100 100 re f*";
    entries.extend([
        (
            4,
            pdf.stream(4, &format!("/Length {}", content.len()), content),
            0,
            'n',
        ),
        (
            5,
            pdf.stream(5, &format!("/Length {}", proc.len()), proc),
            0,
            'n',
        ),
    ]);
    pdf.table(&entries, "/Size 6 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let scene = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel)
        .expect("直接字典的合成 PDF")
        .read_scene(0)
        .expect("八種文字模式");
    let mut events = scene.events.iter();
    for index in 0..8 {
        let Some(Event::Text(text)) = events.next() else {
            panic!("缺少第 {index} 個字形")
        };
        assert_eq!(text.origin, [50. + f64::from(index) * 5., 70.]);
        assert_eq!(text.mode, if index == 3 { 3 } else { 0 });
        if index != 3 {
            let Some(Event::Path(path)) = events.next() else {
                panic!("缺少 CharProc 路徑")
            };
            assert_eq!(path.fill, Some(([1., 0., 0.], FillRule::EvenOdd)));
            assert!(path.stroke.is_none() && path.glyph_path);
            assert_eq!(path.segments[0], PathSegment::Move(text.origin));
        }
    }
    let Some(Event::Path(page_path)) = events.next() else {
        panic!("缺少頁面路徑")
    };
    assert_eq!(page_path.fill, Some(([0., 1., 0.], FillRule::NonZero)));
    assert_eq!(page_path.clip, Some([10., 20., 110., 220.]));
    assert!(events.next().is_none());
}

#[test]
fn p3_text_clipping_preserves_glyph_indices_until_end_text() {
    use stardust_sea_pdf_engine::content::Event;
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 5 0 R >> >> /Contents 4 0 R >>",
    );
    let content = b"2 w 1 J 2 j 4 M [.5 .5] .25 d BT /F 10 Tf 1 0 0 1 50 70 Tm 0 Tr <002A> Tj 1 Tr <002A> Tj 2 Tr <002A> Tj 3 Tr <002A> Tj 4 Tr <002A> Tj 5 Tr <002A> Tj 6 Tr <002A> Tj 7 Tr <002A> Tj ET 20 25 10 10 re f";
    let program = include_bytes!("fixtures/p3-font/cid.cff");
    entries.extend([
        (4, pdf.stream(4, &format!("/Length {}", content.len()), content), 0, 'n'),
        (5, pdf.object(5, 0, b"<< /Subtype /Type0 /BaseFont /Test /Encoding /Identity-H /DescendantFonts [6 0 R] >>"), 0, 'n'),
        (6, pdf.object(6, 0, b"<< /Subtype /CIDFontType0 /W [42 [500]] /FontDescriptor << /Ascent 800 /Descent -200 /FontFile3 7 0 R >> >>"), 0, 'n'),
        (7, pdf.stream(7, &format!("/Subtype /CIDFontType0C /Length {}", program.len()), program), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 8 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let scene = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel)
        .expect("內嵌 CFF 的合成 PDF")
        .read_scene(0)
        .expect("八種文字模式");
    for (mode, event) in (0..8).zip(&scene.events) {
        let Event::Text(text) = event else {
            panic!("文字裁切應在 ET 生效")
        };
        assert_eq!(text.mode, mode);
        assert_eq!(text.stroke_style.ctm.0, [1., 0., 0., 1., 0., 0.]);
        assert_eq!((text.stroke_style.cap, text.stroke_style.join), (1, 2));
        assert_eq!(
            [
                text.stroke_style.width,
                text.stroke_style.miter,
                text.stroke_style.phase
            ],
            [2., 4., 0.25]
        );
        assert_eq!(&*text.stroke_style.dash, &[0.5, 0.5]);
        assert_eq!(text.outline.as_ref().expect("輪廓").gid, 1);
        assert_eq!(text.origin, [50. + f64::from(mode) * 5., 70.]);
    }
    let [Event::TextClip(clip), Event::Path(_)] = &scene.events[8..] else {
        panic!("ET 的裁切應先於後續路徑");
    };
    assert_eq!(clip.glyph_events(), &[4, 5, 6, 7]);
}

#[test]
fn p3_inline_images_use_raw_length_and_flate_stream_boundary() {
    use stardust_sea_pdf_engine::content::Event;
    let raw = b" EI \x01\x02";
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::none());
    zlib.write_all(raw).expect("寫入 RGB");
    let compressed = zlib.finish().expect("壓縮 RGB");
    assert!(compressed.windows(4).any(|w| w == b" EI "));
    let mut content = b"BI /W 2 /H 1 /CS /RGB /BPC 8 ID ".to_vec();
    content.extend_from_slice(raw);
    content.extend_from_slice(
        b" EI q 1 0 0 1 10 20 cm BI /W 2 /H 1 /CS /RGB /BPC 8 /I true /F /Fl ID\r\n",
    );
    content.extend_from_slice(&compressed);
    content.extend_from_slice(b" EI Q 10 20 1 1 re f");
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(CATALOG, PAGES, PAGE);
    let page = pdf.object(3, 0, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>");
    entries
        .iter_mut()
        .find(|entry| entry.0 == 3)
        .expect("頁面")
        .1 = page;
    entries.push((
        4,
        pdf.stream(4, &format!("/Length {}", content.len()), &content),
        0,
        'n',
    ));
    pdf.table(&entries, "/Size 5 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("合成 PDF");
    let scene = document.read_scene(0).expect("兩個內嵌圖與後續路徑");
    let [Event::Image(a), Event::Image(b), Event::Path(_)] = scene.events.as_slice() else {
        panic!("內嵌圖資料中的 EI 不得截斷影像");
    };
    assert_eq!(a.asset.rgba(), &[32, 69, 73, 255, 32, 1, 2, 255]);
    assert_eq!(a.asset.rgba(), b.asset.rgba());
    assert_eq!(b.corners, [[10., 21.], [11., 21.], [11., 20.], [10., 20.]]);
    assert_ne!(a.source.offset, b.source.offset);
    assert_eq!(
        a.interpolate,
        stardust_sea_pdf_engine::image::Interpolation::Off
    );
    assert_eq!(
        b.interpolate,
        stardust_sea_pdf_engine::image::Interpolation::On
    );
    assert!(document.buffer_usage().live >= 16);
    drop(scene);
    assert_eq!(document.buffer_usage().live, 0);
}

#[test]
fn p3_image_indexed_decode_masks_and_shared_placements() {
    use stardust_sea_pdf_engine::content::Event;
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(CATALOG, PAGES,
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /I 5 0 R /K 6 0 R /S 7 0 R /M 9 0 R >> >> >>");
    let content = b"q 2 0 0 3 10 20 cm /I Do Q q 0 2 3 0 30 40 cm /I Do Q /K Do /S Do /M Do";
    entries.extend([
        (4, pdf.stream(4, &format!("/Length {}", content.len()), content), 0, 'n'),
        (5, pdf.stream(5, "/Length 2 /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Decode [1 0]", &[0, 255]), 0, 'n'),
        (6, pdf.stream(6, "/Length 1 /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 1 /ColorSpace [/Indexed /DeviceRGB 1 <FF00000000FF>] /Decode [1 0] /Mask [0 0]", &[0b0100_0000]), 0, 'n'),
        (7, pdf.stream(7, "/Length 6 /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB /SMask 8 0 R", &[255, 0, 0, 0, 0, 255]), 0, 'n'),
        (8, pdf.stream(8, "/Length 2 /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray", &[128, 0]), 0, 'n'),
        (9, pdf.stream(9, "/Length 2 /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Mask 10 0 R", &[50, 100]), 0, 'n'),
        (10, pdf.stream(10, "/Length 1 /Subtype /Image /Width 2 /Height 1 /ImageMask true", &[0b1000_0000]), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 11 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let scene = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel)
        .expect("合成 PDF")
        .read_scene(0)
        .expect("圖像資產與遮罩");
    let [
        Event::Image(first),
        Event::Image(rotated),
        Event::Image(indexed),
        Event::Image(soft_masked),
        Event::Image(stencilled),
    ] = scene.events.as_slice()
    else {
        panic!("五次繪製");
    };
    assert!(std::rc::Rc::ptr_eq(&first.asset, &rotated.asset));
    assert_ne!(first.source, rotated.source);
    assert_eq!(
        first.corners,
        [[10., 23.], [12., 23.], [12., 20.], [10., 20.]]
    );
    assert_eq!(
        rotated.corners,
        [[33., 40.], [33., 42.], [30., 42.], [30., 40.]]
    );
    assert_eq!(first.asset.rgba(), &[255, 255, 255, 255, 0, 0, 0, 255]);
    assert_eq!(indexed.asset.rgba(), &[0, 0, 0, 0, 255, 0, 0, 255]);
    assert_eq!(soft_masked.asset.rgba(), &[255, 0, 0, 128, 0, 0, 0, 0]);
    assert_eq!(stencilled.asset.rgba(), &[0, 0, 0, 0, 100, 100, 100, 255]);
}

#[test]
fn p3_jpeg_xobject_and_inline_scale_and_return_budget_after_fault() {
    use stardust_sea_pdf_engine::content::Event;

    let jpeg = include_bytes!("fixtures/p3-image/wide.jpg");
    let mut content = b"/J Do BI /W 4097 /H 8 /CS /RGB /BPC 8 /F /DCT ID ".to_vec();
    content.extend_from_slice(jpeg);
    content.extend_from_slice(b" EI 10 20 1 1 re f");
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /J 5 0 R >> >> >>",
    );
    entries.extend([
        (4, pdf.stream(4, &format!("/Length {}", content.len()), &content), 0, 'n'),
        (5, pdf.stream(5, &format!("/Length {} /Subtype /Image /Width 4097 /Height 8 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode", jpeg.len()), jpeg), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 6 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("JPEG PDF");
    jpeg_decoder::inject(7);
    let error = document.read_scene(0).expect_err("注入輸出配置失敗");
    jpeg_decoder::inject(0);
    assert_eq!(error.code, Error::Allocation("output"));
    assert_eq!(document.buffer_usage().live, 0);
    let scene = document.read_scene(0).expect("失敗後重讀場景");
    let [Event::Image(xobject), Event::Image(inline), Event::Path(_)] = scene.events.as_slice()
    else {
        panic!("兩種 JPEG 入口應讀完並保留後續路徑");
    };
    assert_eq!((xobject.asset.width, xobject.asset.height), (2049, 4));
    assert_eq!(xobject.asset.rgba(), inline.asset.rgba());
    assert!(inline.asset.rgba().chunks_exact(4).all(|rgba| {
        rgba.iter()
            .zip([200, 100, 50, 255])
            .all(|(actual, wanted)| actual.abs_diff(wanted) <= 3)
    }));
    assert_eq!(document.buffer_usage().live, 2 * 2049 * 4 * 4);
    drop(scene);
    assert_eq!(document.buffer_usage().live, 0);
}

/// 邊長上限為 4,096。A4 300 DPI 的掃描在此範圍內，不會降低解析度。
#[test]
fn p3_images_up_to_4096_keep_their_resolution() {
    use stardust_sea_pdf_engine::content::Event;

    let half = include_bytes!("fixtures/p3-image/half.jpg").as_slice();
    let gray = |width: usize| (width, 1, "/ColorSpace /DeviceGray", vec![90; width]);
    let photo = "/ColorSpace /DeviceRGB /Filter /DCTDecode";
    for ((width, height, extra, data), expected) in [
        (gray(4096), Ok(())),
        (gray(4097), Err(Error::Limit)),
        ((1, 4096, "/ColorSpace /DeviceGray", vec![90; 4096]), Ok(())),
        (
            (1, 4097, "/ColorSpace /DeviceGray", vec![90; 4097]),
            Err(Error::Limit),
        ),
        ((3001, 8, photo, half.to_vec()), Ok(())),
    ] {
        let mut pdf = Pdf::new();
        let mut entries = pdf.pages(
            CATALOG,
            PAGES,
            b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /J 5 0 R >> >> >>",
        );
        let head = format!(
            "/Length {} /Subtype /Image /Width {width} /Height {height} /BitsPerComponent 8 {extra}",
            data.len()
        );
        entries.extend([
            (4, pdf.stream(4, "/Length 5", b"/J Do"), 0, 'n'),
            (5, pdf.stream(5, &head, &data), 0, 'n'),
        ]);
        pdf.table(&entries, "/Size 6 /Root 1 0 R");
        let cancel = AtomicBool::new(false);
        let mut document = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("PDF");
        let scene = document.read_scene(0);
        assert_eq!(
            scene.as_ref().map(drop).map_err(|e| e.code),
            expected,
            "{width}×{height}"
        );
        if let Ok(scene) = scene {
            let [Event::Image(image)] = scene.events.as_slice() else {
                panic!("應有一張圖片");
            };
            assert_eq!((image.asset.width, image.asset.height), (width, height));
        }
    }
}

#[test]
fn p3_jpeg_photo_resolves_progressive_pixels_in_source_row_order() {
    use stardust_sea_pdf_engine::content::Event;

    let jpeg = include_bytes!("fixtures/p3-image/photo.jpg");
    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /J 5 0 R >> >> >>",
    );
    entries.extend([
        (4, pdf.stream(4, "/Length 33", b"q 0 50 -100 0 200 300 cm /J Do Q "), 0, 'n'),
        (5, pdf.stream(5, &format!("/Length {} /Subtype /Image /Width 512 /Height 512 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode", jpeg.len()), jpeg), 0, 'n'),
    ]);
    pdf.table(&entries, "/Size 6 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("照片 PDF");
    let scene = document.read_scene(0).expect("漸進式 JPEG");
    let [Event::Image(placement)] = scene.events.as_slice() else {
        panic!("一張照片")
    };
    assert_eq!(
        placement.corners,
        [[100., 300.], [100., 350.], [200., 350.], [200., 300.]]
    );
    for (x, y, expected) in [
        (0, 0, [156, 152, 151, 255]),
        (40, 100, [7, 4, 23, 255]),
        (256, 20, [212, 203, 208, 255]),
        (381, 333, [0, 0, 0, 255]),
        (511, 510, [2, 1, 6, 255]),
    ] {
        let offset = (y * 512 + x) * 4;
        let actual = &placement.asset.rgba()[offset..][..4];
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(actual, wanted)| actual.abs_diff(wanted) <= 3)
        );
    }
    drop(scene);
    assert_eq!(document.buffer_usage().live, 0);
}

#[test]
fn p3_scene_preserves_nested_nonrectangular_clips_and_opacity() {
    use stardust_sea_pdf_engine::content::{ClipShape, Event, FillRule, PathSegment};

    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(CATALOG, PAGES,
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /ExtGState << /G << /ca .25 /CA .5 /BM /Normal >> >> >> >>");
    let content = b"q /G gs 20 30 m 30 30 l 30 40 l h W* n q 21 31 m 30 31 l 30 39 l h W n 22 32 2 2 re B Q 22 32 2 2 re B Q 22 32 2 2 re B";
    entries.push((
        4,
        pdf.stream(4, &format!("/Length {}", content.len()), content),
        0,
        'n',
    ));
    pdf.table(&entries, "/Size 5 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("裁切 PDF");
    let scene = doc.read_scene(0).expect("保留兩層路徑裁切");
    let [parent, child] = scene.clips.as_slice() else {
        panic!("兩層裁切")
    };
    assert_eq!((parent.parent, child.parent), (None, Some(0)));
    let ClipShape::Path(outer) = &parent.shape else {
        panic!("路徑裁切")
    };
    assert_eq!(outer.fill_rule, FillRule::EvenOdd);
    assert_eq!(
        outer.segments(),
        &[
            PathSegment::Move([20., 30.]),
            PathSegment::Line([30., 30.]),
            PathSegment::Line([30., 40.]),
            PathSegment::Close,
        ]
    );
    let ClipShape::Path(inner) = &child.shape else {
        panic!("路徑裁切")
    };
    assert_eq!(inner.fill_rule, FillRule::NonZero);
    let [
        Event::Path(deep),
        Event::Path(shallow),
        Event::Path(restored),
    ] = scene.events.as_slice()
    else {
        panic!("父子裁切及復原後繪製");
    };
    assert_eq!(
        [deep.clip_id, shallow.clip_id, restored.clip_id],
        [Some(1), Some(0), None]
    );
    assert_eq!(
        [deep.fill_alpha, shallow.fill_alpha, restored.fill_alpha],
        [0.25, 0.25, 1.]
    );
    assert_eq!(
        [
            deep.stroke_alpha,
            shallow.stroke_alpha,
            restored.stroke_alpha
        ],
        [0.5, 0.5, 1.]
    );
    assert!(doc.buffer_usage().live > 0);
    drop(scene);
    assert_eq!(doc.buffer_usage().live, 0);
}

#[test]
fn p3_scene_distinguishes_stroke_ctm_from_path_construction_ctm() {
    use stardust_sea_pdf_engine::content::{BlendMode, Event, PathSegment};

    let mut pdf = Pdf::new();
    let mut entries = pdf.pages(
        CATALOG,
        PAGES,
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /ExtGState << /G << /BM /Multiply >> >> >> >>",
    );
    let content = b"2 w [.5 .5] .25 d 20 30 m 28 30 l S q /G gs 20 30 m 28 30 l 0 2 -3 0 5 6 cm S Q 20 30 m 28 30 l S";
    entries.push((
        4,
        pdf.stream(4, &format!("/Length {}", content.len()), content),
        0,
        'n',
    ));
    pdf.table(&entries, "/Size 5 /Root 1 0 R");
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf.bytes, Limits::default(), &cancel).expect("合成描邊 PDF");
    let scene = doc.read_scene(0).expect("保留繪製當下的 CTM");
    let [
        Event::Path(first),
        Event::Path(rotated),
        Event::Path(restored),
    ] = scene.events.as_slice()
    else {
        panic!("三次描邊應保持來源順序");
    };
    for path in [first, rotated, restored] {
        assert_eq!(
            path.segments,
            [PathSegment::Move([20., 30.]), PathSegment::Line([28., 30.])]
        );
        assert_eq!(&*path.dash, &[0.5, 0.5]);
    }
    assert_eq!(first.stroke_ctm.0, [1., 0., 0., 1., 0., 0.]);
    assert_eq!(rotated.stroke_ctm.0, [0., 2., -3., 0., 5., 6.]);
    assert_eq!(restored.stroke_ctm, first.stroke_ctm);
    assert_eq!(
        [first.blend_mode, rotated.blend_mode, restored.blend_mode],
        [BlendMode::Normal, BlendMode::Multiply, BlendMode::Normal]
    );
    assert!(first.source.op < rotated.source.op && rotated.source.op < restored.source.op);
    assert!(doc.buffer_usage().live >= 16);
    drop(scene);
    assert_eq!(doc.buffer_usage().live, 0);

    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(
        doc.read_scene(0),
        Err(error) if error.code == stardust_sea_pdf_engine::Error::Cancelled
    ));
    assert_eq!(doc.buffer_usage().live, 0);
}
