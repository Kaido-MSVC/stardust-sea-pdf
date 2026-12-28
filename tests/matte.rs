//! 帶 `Matte` 的軟遮罩圖片。內容全部為合成資料，規則見 ADR-019。
#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::sync::atomic::AtomicBool;

use flate2::{Compression, write::ZlibEncoder};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use stardust_sea_pdf::engine::content::{Event, WarningCause};
use stardust_sea_pdf::engine::{Limits, document::PdfDocument};
use stardust_sea_pdf::{convert, output, pages};

const EDGE: usize = 16;
/// 每一列的不透明度，含完全透明與不透明。
const LEVELS: [u8; EDGE] = [
    0, 0, 40, 64, 90, 100, 128, 128, 150, 180, 200, 220, 240, 254, 255, 255,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Flate,
    Jpeg,
}

struct Image {
    space: &'static str,
    /// 原本的顏色。每一欄相同，JPEG 因此只有上下的變化。
    color: Vec<f64>,
    matte: Vec<f64>,
    format: Format,
}

impl Image {
    fn new(space: &'static str, color: &[f64], matte: &[f64], format: Format) -> Self {
        Self {
            space,
            color: color.to_vec(),
            matte: matte.to_vec(),
            format,
        }
    }

    /// 依規格預先混入 `Matte`：c' = m + α (c − m)。
    fn samples(&self) -> Vec<u8> {
        let mut samples = Vec::new();
        for level in LEVELS {
            let alpha = f64::from(level) / 255.;
            let pixel = self.color.iter().zip(&self.matte);
            let pixel: Vec<_> = pixel.map(|(c, m)| byte(m + alpha * (c - m))).collect();
            samples.extend(pixel.repeat(EDGE));
        }
        samples
    }

    fn base(&self, extra: &str) -> Vec<u8> {
        let samples = self.samples();
        let (filter, data) = if self.format == Format::Jpeg {
            let mut data = Vec::new();
            let mut encoder = Encoder::new(&mut data, 100);
            encoder.set_sampling_factor(SamplingFactor::F_1_1);
            let kind = match self.color.len() {
                1 => ColorType::Luma,
                3 => ColorType::Rgb,
                _ => ColorType::Cmyk,
            };
            encoder.encode(&samples, 16, 16, kind).expect("JPEG");
            // 編碼器依 Adobe 慣例寫入反相的 CMYK。
            let inverted = self.color.len() == 4;
            let decode = if inverted {
                "/Decode [1 0 1 0 1 0 1 0]"
            } else {
                ""
            };
            (format!("DCTDecode {decode}"), data)
        } else {
            ("FlateDecode".to_owned(), deflate(&samples))
        };
        let entries = format!(
            "/Width {EDGE} /Height {EDGE} /BitsPerComponent 8 /ColorSpace {} /Filter /{filter} {extra}",
            self.space
        );
        stream(&entries, &data)
    }

    fn pdf(&self, extra: &str) -> Vec<u8> {
        pdf(&self.base(extra), &mask(EDGE, &matte(&self.matte)))
    }
}

fn byte(value: f64) -> u8 {
    format!("{:.0}", value * 255.).parse().expect("0 至 255")
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("壓縮");
    encoder.finish().expect("壓縮")
}

fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let head = format!(
        "<< /Type /XObject /Subtype /Image {entries} /Length {} >>\nstream\n",
        data.len()
    );
    [head.as_bytes(), data, b"\nendstream"].concat()
}

fn matte(levels: &[f64]) -> String {
    let levels: Vec<_> = levels.iter().map(ToString::to_string).collect();
    format!("/Matte [{}]", levels.join(" "))
}

/// 每列的不透明度為 [`LEVELS`]，寬高各為 `edge`。
fn mask(edge: usize, extra: &str) -> Vec<u8> {
    let row = |y: usize| [LEVELS[y * EDGE / edge]].repeat(edge);
    let data: Vec<_> = (0..edge).flat_map(row).collect();
    let entries = format!(
        "/Width {edge} /Height {edge} /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /FlateDecode {extra}"
    );
    stream(&entries, &deflate(&data))
}

/// 一頁一張 160 點的圖片，圖片是第 5 個物件，遮罩是第 6 個。
fn pdf(image: &[u8], mask: &[u8]) -> Vec<u8> {
    let content = b"q 160 0 0 160 20 20 cm /I Do Q";
    let objects: [&[u8]; 6] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /I 5 0 R >> >> >>",
        &[
            format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(),
            content,
            b"\nendstream",
        ]
        .concat(),
        image,
        mask,
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut table = String::from("xref\n0 7\n0000000000 65535 f \n");
    for (index, object) in objects.iter().enumerate() {
        writeln!(table, "{:010} 00000 n ", bytes.len()).expect("可寫入字串");
        bytes.extend(format!("{} 0 obj\n", index + 1).bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let start = bytes.len();
    bytes.extend(table.bytes());
    bytes
        .extend(format!("trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").bytes());
    bytes
}

/// 圖片的 RGBA 與沒有如實處理的功能。
fn decode(pdf: &[u8]) -> (Vec<u8>, Vec<String>) {
    let cancel = AtomicBool::new(false);
    let mut document = PdfDocument::open(pdf, Limits::default(), &cancel).expect("合成 PDF");
    let scene = document.read_scene(0).expect("頁面");
    let lost = scene.warnings.iter().map(|warning| {
        assert_eq!(warning.cause, WarningCause::ApproximatedContent);
        warning.feature.clone().unwrap_or_default()
    });
    let lost = lost.collect();
    let [Event::Image(image)] = scene.events.as_slice() else {
        panic!("一張圖片");
    };
    (image.asset.rgba().to_vec(), lost)
}

/// 各列的顏色與原本相同。8 位元的捨入誤差會隨不透明度降低而放大。
fn check(rgba: &[u8], expected: [u8; 3], noise: f64, name: &str) {
    for (row, level) in rgba.chunks_exact(4 * EDGE).zip(LEVELS) {
        for pixel in row.chunks_exact(4) {
            assert_eq!(pixel[3], level, "{name}");
            if level == 0 {
                continue;
            }
            let limit = noise * 255. / f64::from(level) + 1.;
            for (&actual, wanted) in pixel.iter().zip(expected) {
                let error = f64::from(actual.abs_diff(wanted));
                assert!(
                    error <= limit,
                    "{name}：α {level}，{pixel:?}，應為 {expected:?}"
                );
            }
        }
    }
}

const FEATURE: &str = "圖片遮罩的 Matte";

#[test]
fn colors_are_restored_in_the_original_space() {
    for format in [Format::Flate, Format::Jpeg] {
        // JPEG 的樣本本身就有誤差。
        let noise = if format == Format::Jpeg { 2.5 } else { 0.5 };
        for matte in [[0., 0., 0.], [1., 1., 1.], [0.2, 0.9, 0.4]] {
            let image = Image::new("/DeviceRGB", &[0.8, 0.2, 0.4], &matte, format);
            let (rgba, lost) = decode(&image.pdf("/SMask 6 0 R"));
            assert_eq!(lost, [""; 0]);
            check(&rgba, [204, 51, 102], noise, "RGB");
        }
        for matte in [0., 1., 0.3] {
            let image = Image::new("/DeviceGray", &[0.6], &[matte], format);
            let (rgba, lost) = decode(&image.pdf("/SMask 6 0 R"));
            assert_eq!(lost, [""; 0]);
            check(&rgba, [153; 3], noise, "灰階");
        }
        // 換算成 RGB 會截斷 C + K，因此只有在 CMYK 還原才正確。
        for matte in [[0., 0., 0., 0.], [0., 0., 0., 1.], [0.9, 0.1, 0.5, 0.6]] {
            let image = Image::new("/DeviceCMYK", &[0.2, 0.4, 0.6, 0.2], &matte, format);
            let (rgba, lost) = decode(&image.pdf("/SMask 6 0 R"));
            assert_eq!(lost, [""; 0]);
            check(&rgba, [153, 102, 51], 2. * noise, "CMYK");
        }
    }
    // `Decode` 先於還原套用。
    let mut image = Image::new("/DeviceRGB", &[0.2, 0.8, 0.6], &[0.; 3], Format::Flate);
    image.matte = vec![1.; 3];
    let mut bytes = image.base("/SMask 6 0 R /Decode [1 0 1 0 1 0]");
    let (rgba, lost) = decode(&pdf(&bytes, &mask(EDGE, "/Matte [0 0 0]")));
    assert_eq!(lost, [""; 0]);
    check(&rgba, [204, 51, 102], 0.5, "Decode");

    // Lab 的 a、b 可為負值，不可限制在 0 至 1。
    let lab = "[/Lab << /WhitePoint [0.95 1 1.09] /Range [-100 100 -100 100] >>]";
    let sample = [byte(0.6), byte(0.4), byte(0.55)].repeat(EDGE * EDGE);
    let entries =
        format!("/Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace {lab} /Filter /FlateDecode");
    bytes = stream(&entries, &deflate(&sample));
    let (wanted, _) = decode(&pdf(&bytes, b"null"));
    let mut blended = Vec::new();
    for level in LEVELS {
        let alpha = f64::from(level) / 255.;
        // Matte 為 [0 0 0]：a 與 b 的 0 對應樣本值 0.5。
        let pixel = [0.6 * alpha, 0.5 - 0.1 * alpha, 0.5 + 0.05 * alpha].map(byte);
        blended.extend(pixel.repeat(EDGE));
    }
    let bytes = stream(&format!("{entries} /SMask 6 0 R"), &deflate(&blended));
    let (rgba, lost) = decode(&pdf(&bytes, &mask(EDGE, "/Matte [0 0 0]")));
    assert_eq!(lost, [""; 0]);
    check(&rgba, [wanted[0], wanted[1], wanted[2]], 2., "Lab");
}

/// 不能還原顏色時仍套用遮罩，並警告一次。
#[test]
fn masks_apply_even_when_colors_cannot_be_restored() {
    let image = Image::new("/DeviceRGB", &[0.8, 0.2, 0.4], &[0.; 3], Format::Flate);
    let base = image.base("/SMask 6 0 R");
    let size = |edge| mask(edge, "/Matte [0 0 0]");
    let samples = image.samples();
    let kept = |rgba: &[u8], name: &str| {
        for (index, pixel) in rgba.chunks_exact(4).enumerate() {
            let level = LEVELS[index / EDGE];
            assert_eq!(pixel[3], level, "{name}");
            if level > 0 {
                assert_eq!(
                    pixel[..3],
                    samples[3 * index..][..3],
                    "{name}：保留混入的顏色"
                );
            }
        }
    };
    for (name, mask) in [
        ("尺寸不同", size(2 * EDGE)),
        ("分量數不符", mask(EDGE, "/Matte [0]")),
        ("不是陣列", mask(EDGE, "/Matte 0")),
        ("不是數字", mask(EDGE, "/Matte [/A /B /C]")),
    ] {
        let (rgba, lost) = decode(&pdf(&base, &mask));
        assert_eq!(lost, [FEATURE], "{name}");
        kept(&rgba, name);
    }

    // 索引色的樣本不是色彩分量。
    let indexed = stream(
        "/Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace [/Indexed /DeviceRGB 0 <CC3366>] /SMask 6 0 R",
        &[0; EDGE * EDGE],
    );
    let (rgba, lost) = decode(&pdf(&indexed, &mask(EDGE, "/Matte [0]")));
    assert_eq!(lost, [FEATURE]);
    check(&rgba, [204, 51, 102], 0., "索引色");

    // 長邊超過 4,096 像素時縮小解碼。
    let wide = |space: &str, level: u8, count: usize, extra: &str| {
        let entries = format!(
            "/Width 4100 /Height 2 /BitsPerComponent 8 /ColorSpace /{space} /Filter /FlateDecode {extra}"
        );
        stream(&entries, &deflate(&[level].repeat(8200 * count)))
    };
    let (rgba, lost) = decode(&pdf(
        &wide("DeviceRGB", 50, 3, "/SMask 6 0 R"),
        &wide("DeviceGray", 100, 1, "/Matte [0 0 0]"),
    ));
    assert_eq!(lost, [FEATURE]);
    assert!(rgba.chunks_exact(4).all(|pixel| pixel == [50, 50, 50, 100]));

    // 沒有還原的必要，因此不警告。
    let (rgba, lost) = decode(&pdf(&base, &mask(EDGE, "/Matte null")));
    assert_eq!(lost, [""; 0]);
    kept(&rgba, "null");
    // 遮罩本身損壞時，與沒有 Matte 的情況相同。
    let broken = stream("/Width 16 /Height 16 /Matte [0 0 0]", b"");
    let (rgba, lost) = decode(&pdf(&base, &broken));
    assert_eq!(lost, ["無法解讀的圖片遮罩"]);
    assert!(rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
}

/// 全滿與全空的分量可以精確還原，因此各種輸出都與沒有預先混色的檔案逐位元組相同。
#[test]
fn every_output_uses_the_restored_colors() {
    let source =
        Image::new("/DeviceRGB", &[1., 0., 1.], &[0.; 3], Format::Flate).pdf("/SMask 6 0 R");
    let entries = "/Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace /DeviceRGB /Filter /FlateDecode /SMask 6 0 R";
    let samples = deflate(&[255, 0, 255].repeat(EDGE * EDGE));
    let plain = pdf(&stream(entries, &samples), &mask(EDGE, ""));

    let cancel = AtomicBool::new(false);
    let folder =
        std::env::temp_dir().join(format!("stardust-sea-pdf-matte-{}", std::process::id()));
    fs::create_dir_all(&folder).expect("暫存資料夾");
    let outputs = |pdf: &[u8], stem: &str| {
        let options = convert::Options::default();
        let document = convert::prepare(pdf, &options, &cancel, |_| {}).expect("版面");
        assert!(document.warnings.is_empty(), "{:?}", document.warnings);
        let pictures = output::markdown_pictures(&document);
        assert_eq!(pictures.len(), 1);
        let picture = pictures[0].1.data.clone();
        let docx = output::write_docx(&document, Vec::new(), &cancel).expect("DOCX");
        let odt = output::write_odt(&document, Vec::new(), &cancel).expect("ODT");

        let options = pages::Options::default();
        let reports = pages::export(pdf, &folder, stem.as_ref(), &options, &cancel, |_, _| {});
        let mut reports = reports.expect("JPG");
        let report = reports.pop().expect("一頁");
        assert_eq!(report.warnings, []);
        let jpg = fs::read(report.result.expect("頁面").path).expect("JPG");
        [picture, docx, odt, jpg]
    };
    let same = outputs(&source, "matte") == outputs(&plain, "plain");
    fs::remove_dir_all(&folder).expect("清除");
    assert!(same);
}
