use super::*;
use std::fs;

use jpeg_encoder::{ColorType, Encoder as Jpeg, SamplingFactor};
use stardust_sea_pdf_engine::content::Event;

struct Folder(std::path::PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("stardust-sea-pdf-{name}-{}", std::process::id()));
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
    let mut log = Vec::new();
    let outcome = render(TEXT, &folder.0, Dpi::D144, &cancel, &mut log).expect("輸出");
    assert_eq!(
        (outcome.pages, outcome.failed),
        (1, 0),
        "{}",
        String::from_utf8_lossy(&log)
    );
    let target = folder.0.join("page-0001.png");
    let first = fs::read(&target).expect("PNG");
    assert!(first.starts_with(b"\x89PNG"));
    assert!(render(TEXT, &folder.0, Dpi::D144, &cancel, &mut log).is_err());
    assert_eq!(fs::read(&target).expect("PNG"), first);
    assert_eq!(fs::read_dir(&folder.0).expect("資料夾").count(), 1);
}

#[test]
fn cancellation_and_missing_folders_write_nothing() {
    let folder = Folder::new("cancelled");
    let cancel = AtomicBool::new(true);
    assert!(render(TEXT, &folder.0, Dpi::D144, &cancel, Vec::new()).is_err());
    assert_eq!(fs::read_dir(&folder.0).expect("資料夾").count(), 0);
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    assert!(render(TEXT, &folder.0.join("none"), Dpi::D144, &cancel, Vec::new()).is_err());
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
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut table = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        table.push(format!("{:010} 00000 n \n", pdf.len()));
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
    }
    let table = table.concat();
    let (start, size) = (pdf.len(), bodies.len() + 1);
    pdf.extend(
        format!(
            "xref\n0 {size}\n0000000000 65535 f \n{table}trailer\n\
             << /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
        )
        .bytes(),
    );
    pdf
}

fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<< {entries} /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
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

fn style(dpi: Dpi, quality: u8) -> (Dpi, Quality) {
    (dpi, Quality::new(quality).expect("品質"))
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
        let mut log = Vec::new();
        let style = style(dpi, quality);
        let stem = OsStr::new(stem);
        let outcome = export(&pdf, &folder.0, stem, style, &cancel, &mut log).expect("輸出");
        assert_eq!((outcome.pages, outcome.failed), (1, 0));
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

#[test]
fn failing_pages_do_not_stop_the_others() {
    let folder = Folder::new("partial");
    let cancel = AtomicBool::new(false);
    // 第 2 頁使用不存在的運算子。
    let pdf = document(&[SHAPES, "0 0 1 1 re sh", SHAPES], &[]);
    let mut log = Vec::new();
    let stem = OsStr::new("報表 2026 年");
    let default = (Dpi::default(), Quality::default());
    let outcome = export(&pdf, &folder.0, stem, default, &cancel, &mut log).expect("輸出");
    assert_eq!((outcome.pages, outcome.failed), (3, 1));
    let log = String::from_utf8(log).expect("回報");
    assert!(
        log.lines()
            .nth(1)
            .is_some_and(|l| l.starts_with("第 2 頁未輸出：")),
        "{log}"
    );
    let written = ["報表 2026 年-001.jpg", "報表 2026 年-003.jpg"];
    assert_eq!(names(&folder), written);

    // 再跑一次：既有檔案不變，只補上缺少的。
    fs::remove_file(folder.0.join(written[1])).expect("移除第 3 頁");
    fs::write(folder.0.join(written[0]), b"mine").expect("使用者的檔案");
    let mut log = Vec::new();
    let outcome = export(&pdf, &folder.0, stem, default, &cancel, &mut log).expect("輸出");
    assert_eq!((outcome.pages, outcome.failed), (3, 2));
    assert!(
        String::from_utf8(log)
            .expect("回報")
            .contains("第 1 頁未輸出：檔案已存在")
    );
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
    let (dpi, quality) = style(Dpi::D144, 90);
    let error = output::commit(&target, &cancel, |file| {
        let out = Trip(&cancel, file.get_ref().try_clone()?);
        jpg::write(&image, dpi, quality, &cancel, out)
    })
    .expect_err("取消");
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(names(&folder), Vec::<String>::new());
    let style = (dpi, quality);
    let stem = OsStr::new("x");
    let error = export(&pdf, &folder.0, stem, style, &cancel, Vec::new());
    assert_eq!(error, Err("已取消".into()));
    assert_eq!(names(&folder), Vec::<String>::new());
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    let error = output::commit(&target, &cancel, |file| {
        jpg::write_bounded(&image, dpi, quality, 700, &cancel, file)
    })
    .expect_err("超過上限");
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    assert_eq!(names(&folder), Vec::<String>::new());
    let missing = folder.0.join("none");
    assert!(export(&pdf, &missing, stem, style, &cancel, Vec::new()).is_err());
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
        // 通道數與色彩空間不符時拒絕。
        let pdf = document(&["/X Do"], &[photo([32, 32], "DeviceRGB", &jpeg)]);
        let cancel = AtomicBool::new(false);
        let mut pdf = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("PDF");
        assert!(pdf.read_scene(0).is_err());
    }
}
