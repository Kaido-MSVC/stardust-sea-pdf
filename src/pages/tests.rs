use super::*;
use stardust_sea_pdf_engine::Limits;
use std::fs;
use std::io::Write;

use jpeg_encoder::{ColorType, Encoder as Jpeg, SamplingFactor};
use stardust_sea_pdf_engine::content::{Event, WarningCause};

use crate::testing::{assemble, stream};

struct Folder(std::path::PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path = crate::testing::output_root()
            .join(format!("stardust-sea-pdf-{name}-{}", std::process::id()));
        fs::create_dir(&path).expect("測試資料夾");
        Self(path)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const TEXT: &[u8] =
    include_bytes!("../../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf");

#[test]
fn pages_are_written_once_and_never_overwritten() {
    let folder = Folder::new("pages");
    let cancel = AtomicBool::new(false);
    let run = || render(TEXT, &folder.0, &Options::default(), &cancel, |_, _| {}).expect("文件");
    let reports = run();
    assert_eq!(reports.len(), 1);
    let target = folder.0.join("page-0001.png");
    let first = fs::read(&target).expect("PNG");
    assert!(first.starts_with(b"\x89PNG"));
    assert_eq!(reports[0].result.as_ref().expect("第 1 頁").path, target);
    assert!(matches!(run()[0].result, Err(Error::AlreadyExists(_))));
    assert_eq!(fs::read(&target).expect("PNG"), first);
    assert_eq!(fs::read_dir(&folder.0).expect("資料夾").count(), 1);
}

/// 位移全部偏移的檔案重建後，輸出與完好的檔案相同，並在文件層級警告。
#[test]
fn rebuilt_files_match_the_original_and_carry_one_warning() {
    let end = TEXT.iter().position(|byte| *byte == b'\n').expect("標頭") + 1;
    let damaged = [&TEXT[..end], b"\n", &TEXT[end..]].concat();
    let cancel = AtomicBool::new(false);
    let write = |name, pdf: &[u8]| {
        let folder = Folder::new(name);
        let reports = render(pdf, &folder.0, &Options::default(), &cancel, |_, _| {});
        let warnings = reports.expect("文件").swap_remove(0).warnings;
        let image = fs::read(folder.0.join("page-0001.png")).expect("PNG");
        (image, warnings)
    };
    let (whole, none) = write("whole", TEXT);
    let (image, warnings) = write("damaged", &damaged);
    assert_eq!(none, []);
    assert!(image == whole);
    let texts: Vec<_> = warnings.iter().map(ToString::to_string).collect();
    assert_eq!(texts, ["檔案結構損壞，已重建，請核對內容"]);

    let options = crate::convert::Options::default();
    let document = crate::convert::prepare(&damaged, &options, &cancel, |_| {}).expect("版面");
    let first = &document.warnings[0];
    assert_eq!((first.page, first.to_string()), (None, texts[0].clone()));
    assert!(
        document.warnings[1..]
            .iter()
            .all(|warning| warning.page.is_some())
    );
}

#[test]
fn cancellation_and_missing_folders_write_nothing() {
    let folder = Folder::new("cancelled");
    let cancel = AtomicBool::new(true);
    let run = |folder: &Path| render(TEXT, folder, &Options::default(), &cancel, |_, _| {});
    assert!(matches!(run(&folder.0), Err(Error::Cancelled)));
    assert_eq!(fs::read_dir(&folder.0).expect("資料夾").count(), 0);
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    let error = run(&folder.0.join("none")).expect_err("資料夾不存在");
    assert_eq!(error.to_string(), "輸出資料夾不存在");
}

/// 輸入正確的密碼即可輸出所有格式。以使用者密碼開啟而設有限制時警告。
#[test]
fn passwords_allow_every_format() {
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
    let folder = Folder::new("password");
    let cancel = AtomicBool::new(false);
    let secret = |text: Option<&str>| text.map(|text| crate::Password::new(text).expect("密碼"));
    let jpg = |pdf: &[u8], stem: &str, password: Option<&str>| {
        let options = Options {
            password: secret(password),
            ..Options::default()
        };
        export(pdf, &folder.0, stem.as_ref(), &options, &cancel, |_, _| {})
            .map(|mut reports| reports.swap_remove(0))
    };
    let prepare = |pdf: &[u8], password: Option<&str>| {
        let options = crate::convert::Options {
            password: secret(password),
            ..crate::convert::Options::default()
        };
        assert!(
            !format!("{options:?}")
                .contains(password.filter(|text| !text.is_empty()).unwrap_or("密碼"))
        );
        crate::convert::prepare(pdf, &options, &cancel, |_| {})
    };
    let files = |document: &crate::convert::Prepared| {
        let docx = output::write_docx(document, Vec::new(), &cancel).expect("DOCX");
        let odt = output::write_odt(document, Vec::new(), &cancel).expect("ODT");
        let markdown = output::write_markdown(document, Vec::new(), "", &cancel).expect("MD");
        [docx, odt, markdown]
    };
    let original = jpg(TEXT, "original", None).expect("原始檔").result;
    let original = fs::read(original.expect("頁面").path).expect("JPG");
    let expected = files(&prepare(TEXT, None).expect("原始檔"));

    let limited = "此檔案設有使用限制，請確認你有權使用其內容";
    for (index, (pdf, password, warning)) in [
        (fixture!("locked-rc4-40"), "user", Some(limited)),
        (fixture!("locked-rc4"), "user", Some(limited)),
        (fixture!("locked-aes"), "user", Some(limited)),
        (fixture!("locked-aes-256-r5"), "user", Some(limited)),
        (fixture!("locked-aes-256"), "user", Some(limited)),
        (fixture!("locked-aes"), "owner", None),
        (fixture!("locked-aes-256"), "owner", None),
        (fixture!("same-aes"), "same", None),
        (fixture!("text-no-copy-256"), "owner", None),
    ]
    .into_iter()
    .enumerate()
    {
        let report = jpg(pdf, &format!("p{index}"), Some(password)).expect("JPG");
        assert!(fs::read(report.result.expect("頁面").path).expect("JPG") == original);
        let shown: Vec<_> = report.warnings.iter().map(ToString::to_string).collect();
        assert_eq!(shown, Vec::from_iter(warning));
        assert!(report.warnings.iter().all(|w| w.cause.is_document_wide()));

        let document = prepare(pdf, Some(password)).expect("版面");
        let shown: Vec<_> = document.warnings.iter().map(ToString::to_string).collect();
        assert_eq!(shown, Vec::from_iter(warning));
        assert!(
            document
                .warnings
                .iter()
                .all(|warning| warning.page.is_none())
        );
        assert!(files(&document) == expected, "內容不受密碼影響");
    }

    // 錯誤的密碼不能解除沒有密碼的檔案的限制，JPG 照常輸出並警告。
    let copy = fixture!("text-no-copy-256");
    assert!(matches!(
        prepare(copy, Some("wrong")),
        Err(Error::CopyingProhibited)
    ));
    let report = jpg(copy, "wrong", Some("wrong")).expect("JPG");
    assert_eq!(report.warnings[0].cause, WarningCause::CopyingProhibited);
    assert!(report.result.is_ok());

    let locked = fixture!("locked-aes-256");
    assert!(matches!(
        prepare(locked, None),
        Err(Error::PasswordRequired)
    ));
    assert!(matches!(
        prepare(locked, Some("")),
        Err(Error::PasswordRequired)
    ));
    let error = prepare(locked, Some("wrong")).expect_err("密碼不符");
    assert!(matches!(error, Error::IncorrectPassword));
    assert_eq!(error.to_string(), "密碼不正確，無法開啟 PDF");
    assert!(matches!(
        jpg(locked, "x", Some("wrong")),
        Err(Error::IncorrectPassword)
    ));
}

/// 加密檔案的 JPG 與原始檔相同。禁止複製時警告，並拒絕輸出 DOCX 與 ODT。
#[test]
fn encrypted_files_follow_their_permissions() {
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
    let folder = Folder::new("encrypted");
    let cancel = AtomicBool::new(false);
    let options = Options::default();
    let jpg = |pdf: &[u8], stem: &str| {
        export(pdf, &folder.0, stem.as_ref(), &options, &cancel, |_, _| {})
            .map(|mut reports| reports.swap_remove(0))
    };
    let options = crate::convert::Options::default();
    let prepare = |pdf: &[u8]| crate::convert::prepare(pdf, &options, &cancel, |_| {});
    let original = jpg(TEXT, "original").expect("原始檔").result.expect("頁面");
    let original = fs::read(original.path).expect("JPG");
    let docx = |pdf: &[u8]| {
        let mut output = Vec::new();
        output::write_docx(&prepare(pdf).expect("版面"), &mut output, &cancel).expect("DOCX");
        output
    };

    let report = jpg(fixture!("text"), "allowed").expect("允許複製");
    assert_eq!(report.warnings, []);
    assert!(fs::read(report.result.expect("頁面").path).expect("JPG") == original);
    assert!(docx(fixture!("text")) == docx(TEXT));
    // 解密後的 JPEG 沿用原始資料，不重新編碼。
    let plain = docx(fixture!("plain"));
    for pdf in [
        fixture!("aes-128"),
        fixture!("aes-256"),
        fixture!("aes-256-objects"),
        fixture!("aes-256-metadata"),
        fixture!("aes-256-r5"),
        fixture!("aes-256-r5-objects"),
        fixture!("aes-256-r5-metadata"),
    ] {
        assert!(docx(pdf) == plain);
    }
    assert!(docx(fixture!("text-256")) == docx(TEXT));

    for (stem, pdf) in [
        ("a", fixture!("text-no-copy")),
        ("b", fixture!("text-no-copy-40")),
        ("c", fixture!("text-no-copy-256")),
        ("d", fixture!("text-no-copy-256-r5")),
    ] {
        let report = jpg(pdf, stem).expect("仍可輸出 JPG");
        assert!(fs::read(report.result.expect("頁面").path).expect("JPG") == original);
        let [warning] = report.warnings.as_slice() else {
            panic!("{:?}", report.warnings);
        };
        assert_eq!(warning.cause, WarningCause::CopyingProhibited);
        assert!(warning.cause.is_document_wide());
        let error = prepare(pdf).expect_err("禁止複製");
        assert!(matches!(error, Error::CopyingProhibited));
        assert_eq!(
            error.to_string(),
            "檔案的權限設定禁止複製內容，不能轉成 DOCX、ODT 或 Markdown，也不能取出文字與附件"
        );
    }

    for locked in [
        fixture!("password-aes"),
        fixture!("password-aes-256"),
        fixture!("password-aes-256-r5"),
    ] {
        assert!(matches!(jpg(locked, "e"), Err(Error::PasswordRequired)));
        assert!(matches!(prepare(locked), Err(Error::PasswordRequired)));
    }
    let at = b"/Filter /Standard";
    let mut other = fixture!("aes-256").to_vec();
    let found = other.windows(at.len()).position(|part| part == at);
    let start = found.expect("安全處理程式") + at.len() - 8;
    other[start..start + 8].copy_from_slice(b"Personal");
    assert!(matches!(
        jpg(&other, "f"),
        Err(Error::UnsupportedEncryption)
    ));
    assert!(matches!(prepare(&other), Err(Error::UnsupportedEncryption)));
}

/// 每頁 40×24 pt。`objects` 由物件 3 起編號，資源 `/X` 指向物件 3。
fn document(contents: &[&str], objects: &[Vec<u8>]) -> Vec<u8> {
    let first = 3 + objects.len();
    let kids: Vec<_> = (0..contents.len())
        .map(|i| format!("{} 0 R ", first + 2 * i))
        .collect();
    let kids = kids.concat();
    let mut bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!(
            "<< /Type /Pages /Count {} /Kids [{kids}] /MediaBox [0 0 40 24] /Resources << \
             /XObject << /X 3 0 R >> /ExtGState << /H << /ca .5 >> >> >> >>",
            contents.len()
        )
        .into_bytes(),
    ];
    bodies.extend(objects.iter().cloned());
    for (i, content) in contents.iter().enumerate() {
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /Contents {} 0 R >>",
            first + 2 * i + 1
        );
        bodies.push(page.into_bytes());
        bodies.push(stream("", content.as_bytes()));
    }
    assemble(&bodies)
}

fn photo(size: [usize; 2], space: &str, jpeg: &[u8]) -> Vec<u8> {
    let head = format!(
        "/Type /XObject /Subtype /Image /Width {} /Height {} /BitsPerComponent 8 \
         /ColorSpace /{space} /Filter /DCTDecode",
        size[0], size[1]
    );
    stream(&head, jpeg)
}

/// 用引擎既有的 JPEG 解碼器解回像素。
fn decode(size: [usize; 2], space: &str, jpeg: &[u8]) -> Vec<[u8; 3]> {
    let pdf = document(&["/X Do"], &[photo(size, space, jpeg)]);
    let cancel = AtomicBool::new(false);
    let mut pdf = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("PDF");
    let scene = pdf.read_scene(0).expect("可解碼的 JPEG");
    let [Event::Image(image)] = scene.events.as_slice() else {
        panic!("應有一張圖片");
    };
    assert_eq!([image.asset.width, image.asset.height], size);
    let pixels = image.asset.rgba().chunks_exact(4);
    pixels.map(|p| [p[0], p[1], p[2]]).collect()
}

fn style(dpi: Dpi, quality: u8) -> Options {
    Options {
        dpi,
        quality: Quality::new(quality).expect("品質"),
        ..Options::default()
    }
}

fn names(folder: &Folder) -> Vec<String> {
    let entries = fs::read_dir(&folder.0).expect("資料夾");
    let mut names: Vec<_> = entries
        .map(|e| e.expect("項目").file_name().into_string().expect("檔名"))
        .collect();
    names.sort();
    names
}

/// 紅色左半、半透明黑色右上，其餘沒有內容。
const SHAPES: &str = "1 0 0 rg 0 0 20 24 re f /H gs 0 g 20 12 20 12 re f";

#[test]
fn jpg_keeps_size_density_white_paper_and_colour() {
    let folder = Folder::new("jpg");
    let pdf = document(&[SHAPES], &[]);
    let cancel = AtomicBool::new(false);
    for (stem, dpi, quality, size, sampling) in [
        ("a", Dpi::D144, 90, [80, 48], 0x11),
        ("b", Dpi::D200, 100, [111, 67], 0x11),
        ("c", Dpi::D300, 89, [167, 100], 0x22),
    ] {
        let style = style(dpi, quality);
        let stem = OsStr::new(stem);
        let reports = export(&pdf, &folder.0, stem, &style, &cancel, |_, _| {}).expect("輸出");
        assert_eq!((reports.len(), failed(&reports)), (1, 0));
        let written = reports[0].result.as_ref().expect("第 1 頁");
        assert_eq!(written.size, size);
        let jpeg = fs::read(folder.0.join(name(stem, 1, 1))).expect("JPG");
        // SOI、JFIF 1.x、單位為英寸、兩軸密度。
        assert_eq!(&jpeg[..4], b"\xff\xd8\xff\xe0");
        assert_eq!(&jpeg[6..11], b"JFIF\0");
        assert_eq!(jpeg[13], 1);
        assert_eq!(jpeg[14..16], dpi.value().to_be_bytes());
        assert_eq!(jpeg[16..18], dpi.value().to_be_bytes());
        // SOF0 是 baseline，內含尺寸與各通道取樣。
        let frame = jpeg
            .windows(4)
            .position(|w| w == [0xff, 0xc0, 0, 17])
            .expect("baseline 圖框");
        let frame = &jpeg[frame + 4..];
        assert_eq!(
            usize::from(u16::from_be_bytes([frame[1], frame[2]])),
            size[1]
        );
        assert_eq!(
            usize::from(u16::from_be_bytes([frame[3], frame[4]])),
            size[0]
        );
        assert_eq!([frame[7], frame[10], frame[13]], [sampling, 0x11, 0x11]);
        let pixels = decode(size, "DeviceRGB", &jpeg);
        for (percent, wanted) in [
            ([20, 50], [255, 0, 0]),
            ([75, 20], [127; 3]),
            ([75, 80], [255; 3]),
        ] {
            let [column, row] = [0, 1].map(|k| size[k] * percent[k] / 100);
            let actual = pixels[row * size[0] + column];
            for (a, w) in actual.into_iter().zip(wanted) {
                assert!(a.abs_diff(w) <= 3, "{dpi:?} {actual:?} {wanted:?}");
            }
        }
    }
}

/// 太大的頁面改用可輸出的最大整數 DPI，其他頁面與 PNG 不受影響。
#[test]
fn oversized_pages_are_exported_at_the_highest_possible_dpi() {
    let folder = Folder::new("large");
    let cancel = AtomicBool::new(false);
    let wide = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 4256 100] /Contents 6 0 R >>";
    let tiny = "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>";
    let pdf = assemble(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 2 /Kids [3 0 R 5 0 R] /MediaBox [0 0 40 24] \
          /Resources << /ExtGState << /H << /ca .5 >> >> >> >>"
            .to_vec(),
        tiny.into(),
        stream("", SHAPES.as_bytes()),
        wide.into(),
        stream("", SHAPES.as_bytes()),
    ]);
    let options = Options::default();
    let run = |pdf: &[u8], stem: &str| {
        export(pdf, &folder.0, stem.as_ref(), &options, &cancel, |_, _| {}).expect("輸出")
    };
    let reports = run(&pdf, "a");
    assert_eq!(failed(&reports), 0);
    let sizes = [0, 1].map(|index: usize| reports[index].result.as_ref().expect("頁面").size);
    // 69 DPI 為 4079 像素，70 DPI 為 4138 像素。
    assert_eq!(sizes, [[80, 48], [4079, 96]]);
    assert_eq!(reports[0].warnings, []);
    let [warning] = reports[1].warnings.as_slice() else {
        panic!("{:?}", reports[1].warnings);
    };
    assert!(matches!(
        warning.cause,
        WarningCause::ReducedDpi {
            requested: 144,
            actual: 69,
            ..
        }
    ));
    assert_eq!(
        warning.to_string(),
        "頁面太大，解析度由 144 DPI 降為 69 DPI"
    );
    let density = |name: &str| fs::read(folder.0.join(name)).expect("JPG")[14..18].to_vec();
    assert_eq!(density("a-001.jpg"), [0, 144, 0, 144]);
    assert_eq!(density("a-002.jpg"), [0, 69, 0, 69]);

    // 驗收用的 PNG 維持原尺寸，過大時拒絕。
    let reports = render(&pdf, &folder.0, &options, &cancel, |_, _| {}).expect("文件");
    assert!(matches!(reports[1].result, Err(Error::LimitExceeded(_))));
}

#[test]
fn failing_pages_do_not_stop_the_others() {
    let folder = Folder::new("partial");
    let cancel = AtomicBool::new(false);
    // 第 2 頁使用未嵌入的字型，啟用已安裝字型後才可能完整。
    let font = "/Subtype /Form /BBox [0 0 40 24] /Resources << /Font << /F << /Type /Font \
                /Subtype /Type1 /BaseFont /Helvetica >> >> >>";
    let form = stream(font, b"BT /F 9 Tf (A) Tj ET");
    let pdf = document(&[SHAPES, "/X Do", SHAPES], &[form]);
    let stem = OsStr::new("報表 2026 年");
    let mut seen = Vec::new();
    let mut run = || {
        seen.clear();
        let on_page = |page: &PageReport, progress: Progress| {
            seen.push((page.number, progress.completed, progress.total));
        };
        let default = Options::default();
        let reports = export(&pdf, &folder.0, stem, &default, &cancel, on_page).expect("輸出");
        assert_eq!(seen, [(1, 1, 3), (2, 2, 3), (3, 3, 3)]);
        reports
    };
    let reports = run();
    assert_eq!((reports.len(), failed(&reports)), (3, 1));
    let error = reports[1].result.as_ref().expect_err("第 2 頁");
    assert!(
        !matches!(error, Error::Cancelled | Error::Write { .. }),
        "{error}"
    );
    assert_eq!(error.page(), Some(2));
    let written = ["報表 2026 年-001.jpg", "報表 2026 年-003.jpg"];
    assert_eq!(names(&folder), written);

    // 再跑一次：既有檔案不變，只補上缺少的。
    fs::remove_file(folder.0.join(written[1])).expect("移除第 3 頁");
    fs::write(folder.0.join(written[0]), b"mine").expect("使用者的檔案");
    let reports = run();
    assert_eq!((reports.len(), failed(&reports)), (3, 2));
    assert!(matches!(reports[0].result, Err(Error::AlreadyExists(_))));
    assert_eq!(fs::read(folder.0.join(written[0])).expect("檔案"), b"mine");
    assert_eq!(names(&folder), written);
}

#[test]
fn page_numbers_have_at_least_three_digits() {
    let name = |number, total| name(OsStr::new("x.y"), number, total);
    assert_eq!(name(7, 9), "x.y-007.jpg");
    assert_eq!(name(7, 999), "x.y-007.jpg");
    assert_eq!(name(7, 1000), "x.y-0007.jpg");
    assert_eq!(name(4096, 4096), "x.y-4096.jpg");
}

/// 寫到一半時取消的輸出。
struct Trip<'a>(&'a AtomicBool, fs::File);
impl Write for Trip<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        self.1.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.1.flush()
    }
}

#[test]
fn cancelled_and_oversized_jpgs_leave_no_files() {
    let folder = Folder::new("jpg-stop");
    let pdf = document(&[SHAPES], &[]);
    let cancel = AtomicBool::new(false);
    let mut open = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("PDF");
    let page = Page::read(&mut open, 0, Dpi::D144).expect("頁面");
    let image = page.render(&cancel).expect("渲染");
    let target = folder.0.join("x.jpg");
    let style = style(Dpi::D144, 90);
    let Options { dpi, quality, .. } = style;
    let error = output::commit(&target, &cancel, |file| {
        let out = Trip(&cancel, file.get_ref().try_clone()?);
        jpg::write(&image, dpi, quality, &cancel, out)
    })
    .expect_err("取消");
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(names(&folder), Vec::<String>::new());
    let stem = OsStr::new("x");
    let error = export(&pdf, &folder.0, stem, &style, &cancel, |_, _| {});
    assert!(matches!(error, Err(Error::Cancelled)));
    assert_eq!(names(&folder), Vec::<String>::new());
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    let error = output::commit(&target, &cancel, |file| {
        jpg::write_bounded(&image, dpi, quality, 700, &cancel, file)
    })
    .expect_err("超過上限");
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    assert_eq!(names(&folder), Vec::<String>::new());
    let missing = folder.0.join("none");
    assert!(export(&pdf, &missing, stem, &style, &cancel, |_, _| {}).is_err());
}

/// 由回呼取消時，已完成的頁面保留，其餘不再處理。
#[test]
fn cancelling_from_the_callback_keeps_finished_pages() {
    let folder = Folder::new("jpg-callback");
    let pdf = document(&[SHAPES; 3], &[]);
    let cancel = AtomicBool::new(false);
    let stop = |page: &PageReport, _: Progress| {
        if page.number == 2 {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let options = Options::default();
    let result = export(&pdf, &folder.0, OsStr::new("x"), &options, &cancel, stop);
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(names(&folder), ["x-001.jpg", "x-002.jpg"]);
}

/// 錯誤可由型別區分，並附頁碼與功能名稱。
#[test]
fn page_errors_carry_the_page_and_feature() {
    let folder = Folder::new("jpg-errors");
    let font = "/Subtype /Form /BBox [0 0 40 24] /Resources << /Font << /F << /Type /Font \
                /Subtype /Type1 /BaseFont /Helvetica >> >> >>";
    let form = stream(font, b"BT /F 9 Tf (A) Tj ET");
    let pdf = document(&[SHAPES, "/X Do", "Q"], &[form]);
    let cancel = AtomicBool::new(false);
    let options = Options::default();
    let stem = OsStr::new("x");
    let reports = export(&pdf, &folder.0, stem, &options, &cancel, |_, _| {}).expect("文件");
    let Err(Error::Unsupported(problem)) = &reports[1].result else {
        panic!("{:?}", reports[1].result);
    };
    assert_eq!(problem.page, Some(2));
    let feature = problem.feature.as_deref();
    assert_eq!(feature, Some("未嵌入的字型 Helvetica"));
    assert!(problem.try_installed_fonts);
    // 多餘的 Q 不影響結果。
    assert!(reports[2].result.is_ok() && reports[2].warnings.is_empty());
    let broken = export(b"%PDF-1.7", &folder.0, stem, &options, &cancel, |_, _| {});
    assert!(matches!(broken, Err(Error::Damaged(_))));
}

/// CMYK 與 YCCK 的 JPEG 解回 PDF 的樣本值，再以簡單公式換算。
#[test]
fn cmyk_jpegs_keep_their_direction() {
    let ink = [30_u8, 200, 90, 40];
    let wanted = [185, 15, 125];
    // 編碼器依 Adobe 慣例反相存放，先反一次使檔案內的樣本等於 `ink`。
    let pixels: Vec<u8> = std::iter::repeat_n(ink.map(|v| 255 - v), 32 * 32)
        .flatten()
        .collect();
    for (color, sampling) in [
        (ColorType::Cmyk, SamplingFactor::R_4_4_4),
        (ColorType::CmykAsYcck, SamplingFactor::R_4_4_4),
        // 黑版與亮度同為 2×2。
        (ColorType::CmykAsYcck, SamplingFactor::R_4_2_0),
    ] {
        let mut jpeg = Vec::new();
        let mut encoder = Jpeg::new(&mut jpeg, 100);
        encoder.set_sampling_factor(sampling);
        encoder.encode(&pixels, 32, 32, color).expect("JPEG");
        for actual in decode([32, 32], "DeviceCMYK", &jpeg) {
            for (a, w) in actual.into_iter().zip(wanted) {
                assert!(a.abs_diff(w) <= 3, "{color:?} {sampling:?} {actual:?}");
            }
        }
        // 通道數與色彩空間不符時留下空白並警告。
        let pdf = document(&["/X Do"], &[photo([32, 32], "DeviceRGB", &jpeg)]);
        let cancel = AtomicBool::new(false);
        let mut pdf = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("PDF");
        let warnings = pdf.read_scene(0).expect("頁面").warnings;
        let causes: Vec<_> = warnings.iter().map(|warning| &warning.cause).collect();
        assert_eq!(causes, [&WarningCause::BlankImage]);
    }
}
