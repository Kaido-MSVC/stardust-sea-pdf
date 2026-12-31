#![no_main]
//! 整頁渲染：描邊、虛線、裁切、透明度、圖片取樣、色彩類型、拼接圖片，
//! 漸層、重複圖樣、透明群組、軟遮罩、混合模式與選用內容圖層，以及註解的外觀。
//!
//! 位元組逐一解讀成繪圖指令，因此幾乎每個輸入都能走到渲染核心，
//! 不會大多停在語法錯誤。數值涵蓋零、極小、極大與一般座標。
use std::fmt::Write;
use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::candidate::{Dpi, Page};
use stardust_sea_pdf_engine::document::PdfDocument;

struct Input<'a>(&'a [u8]);

/// 避免產生語法上就會被拒絕的內容。
#[derive(Default)]
struct State {
    /// 有目前點，可以接線段。
    open: bool,
    depth: usize,
    /// 尚未結束的圖層數。
    layers: usize,
}

impl Input<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (&first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(first)
    }

    /// 多半是頁面內的座標，少數是容易出錯的數值。
    fn number(&mut self) -> Option<f64> {
        let (kind, value) = (self.byte()?, f64::from(self.byte()?));
        Some(match kind {
            0..=199 => value / 8. - 4. + f64::from(kind) / 1600.,
            200..=211 => 0.,
            212..=219 => value * 1e-9,
            220..=227 => value * 1e-3,
            228..=235 => value * 1e4,
            236..=243 => value * -1e12,
            _ => -value / 8.,
        })
    }

    /// 只取六位小數的數值，用於會留在快取的物件。
    ///
    /// 位數很多的數值會佔用緩衝區直到文件釋放，結束時就不能檢查是否歸還。
    fn rounded(&mut self, count: usize) -> Option<String> {
        let mut out = String::new();
        for _ in 0..count {
            write!(out, "{} ", (self.number()? * 1e6).round() / 1e6).ok()?;
        }
        Some(out)
    }

    fn numbers(&mut self, count: usize, out: &mut String) -> Option<()> {
        for _ in 0..count {
            write!(out, "{} ", self.number()?).ok()?;
        }
        Some(())
    }

    fn command(&mut self, state: &mut State, out: &mut String) -> Option<()> {
        let mut kind = self.byte()?;
        if !state.open && matches!(kind % 24, 3..=7 | 9..=12) {
            kind = 0;
        }
        match kind % 24 {
            0..=2 | 8 => state.open = true,
            3..=7 | 9 | 12 => {}
            10 | 11 => state.open = false,
            // 路徑建構途中不能插入其他指令。
            _ if state.open => {
                state.open = false;
                out.push_str("S\n");
            }
            _ => {}
        }
        let (count, name) = match kind % 24 {
            0..=2 => (2, "m"),
            3..=5 => (2, "l"),
            6 | 7 => (6, "c"),
            8 => (4, "re"),
            9 => (0, "h"),
            10 | 11 => {
                let name = ["S", "s", "f", "f*", "B", "b*", "n"][usize::from(kind / 24) % 7];
                (0, name)
            }
            12 => (0, ["W n", "W* n"][usize::from(kind / 24) % 2]),
            13 => {
                write!(out, "{} J {} j ", kind / 24 % 3, self.byte()? % 3).ok()?;
                return Some(());
            }
            14 | 15 => {
                let width = self.number()?.abs();
                writeln!(out, "{width} w").ok()?;
                return Some(());
            }
            16 | 17 => {
                out.push('[');
                for _ in 0..self.byte()? % 5 {
                    write!(out, "{} ", self.number()?.abs()).ok()?;
                }
                writeln!(out, "] {} d", self.number()?.abs()).ok()?;
                return Some(());
            }
            18 => (6, "cm"),
            19 if state.depth > 0 && kind / 24 % 2 == 1 => {
                state.depth -= 1;
                (0, "Q")
            }
            19 => {
                state.depth += 1;
                (0, "q")
            }
            20 if kind >= 216 => {
                if state.layers == 0 {
                    return Some(());
                }
                state.layers -= 1;
                (0, "EMC")
            }
            20 if kind >= 168 => {
                state.layers += 1;
                (
                    0,
                    ["/OC /On BDC", "/OC /Off BDC"][usize::from(kind / 24) % 2],
                )
            }
            20 => {
                let names = [
                    "/H gs", "/M gs", "/L gs", "/A gs", "/D gs", "/U gs", "/N gs",
                ];
                (0, names[usize::from(kind / 24) % 7])
            }
            21 if kind >= 192 => {
                // 兩張相鄰繪製、共用一條邊的圖片。
                let [x, y, w, h] = [
                    self.number()?,
                    self.number()?,
                    self.number()?,
                    self.number()?,
                ];
                for y in [y, y - h] {
                    writeln!(out, "q {w} 0 0 {h} {x} {y} cm /X0 Do Q").ok()?;
                }
                return Some(());
            }
            21 => {
                write!(out, "q ").ok()?;
                self.numbers(6, out)?;
                writeln!(out, "cm /X{} Do Q", kind / 24 % 4).ok()?;
                return Some(());
            }
            22 if kind >= 48 => {
                let names = [
                    "/C cs /P0 scn",
                    "/C CS /P1 SCN",
                    "/U cs .9 .2 .4 /P2 scn",
                    "/C cs /P3 scn",
                    "/S0 sh",
                    "/S1 sh",
                    "/G0 Do",
                    "/G1 Do",
                    "0 g 0 G",
                ];
                (0, names[usize::from(kind / 24 - 2) % 9])
            }
            22 => {
                write!(out, "{} M ", self.number()?.abs()).ok()?;
                return Some(());
            }
            _ => {
                let mode = kind / 24 % 8;
                write!(out, "BT /F 100 Tf {mode} Tr ").ok()?;
                self.numbers(2, out)?;
                writeln!(out, "Td <0001> Tj ET").ok()?;
                return Some(());
            }
        };
        self.numbers(count, out)?;
        writeln!(out, "{name}").ok()?;
        Some(())
    }
}

fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<< {entries} /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

/// 四種圖片：各種色彩、平滑、外部遮罩與模板。尺寸與像素來自輸入。
fn images(width: u8, height: u8, seed: &[u8]) -> Vec<Vec<u8>> {
    let (w, h) = (usize::from(width % 40) + 1, usize::from(height % 40) + 1);
    let fill = |count: usize| -> Vec<u8> {
        (0..count)
            .map(|i| {
                seed.get(i % seed.len().max(1))
                    .map_or(90, |v| v ^ (i % 251) as u8)
            })
            .collect()
    };
    let head = |w: usize, h: usize, rest: &str| {
        format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} {rest}")
    };
    let rgb = "/BitsPerComponent 8 /ColorSpace /DeviceRGB";
    let gray = "/BitsPerComponent 8 /ColorSpace /DeviceGray";
    let (space, channels) = [
        ("/DeviceRGB", 3),
        ("/DeviceCMYK", 4),
        ("[/ICCBased 13 0 R]", 4),
        ("[/Indexed /DeviceCMYK 1 <0040800020C01030>]", 1),
        ("[/Indexed [/ICCBased 13 0 R] 1 <0040800020C01030>]", 1),
    ][usize::from(seed.first().copied().unwrap_or(0)) % 5];
    let direct = format!("/BitsPerComponent 8 /ColorSpace {space}");
    vec![
        stream(&head(w, h, &direct), &fill(w * h * channels)),
        stream(
            &head(w, h, &format!("{rgb} /Interpolate true")),
            &fill(w * h * 3),
        ),
        stream(
            &head(w, h, &format!("{rgb} /SMask 12 0 R")),
            &fill(w * h * 3),
        ),
        stream(&head(w, h, "/ImageMask true"), &fill(w.div_ceil(8) * h)),
        stream(
            &head(h, w, &format!("{gray} /Interpolate true")),
            &fill(w * h),
        ),
        stream("/N 4 /Alternate /DeviceCMYK", &[0; 16]),
    ]
}

/// 圖樣、群組與遮罩。尺寸、間距與矩陣來自輸入，用完後補上一般數值。
///
/// 快取的物件會保留位數很多的數值，直到文件釋放。此處只取六位小數，
/// 結束時才能檢查緩衝區是否歸還。
fn effects(seed: &[u8]) -> Vec<Vec<u8>> {
    let mut input = Input(seed);
    let mut numbers = |count: usize| {
        (0..count)
            .map(|i| {
                let value = input.number().unwrap_or((i * 5 % 7) as f64 + 1.);
                ((value * 1e6).round() / 1e6).to_string()
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let ramp = "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 .5 1] /N 1 >>";
    let tiling = |paint: u8, step: String, matrix: String, content: &str| {
        let (x, y) = step.split_once(' ').expect("兩個數值");
        stream(
            &format!(
                "/PatternType 1 /PaintType {paint} /TilingType 1 /BBox [0 0 5 5] /XStep {x} /YStep {y} /Matrix [{matrix}] /Resources << >>"
            ),
            content.as_bytes(),
        )
    };
    let mut shading = |kind: usize, extend: bool| {
        format!(
            "<< /ShadingType {kind} /ColorSpace /DeviceRGB /Coords [{}] /Extend [{extend} true] {ramp} >>",
            numbers(2 * kind)
        )
    };
    let [axial, radial] = [shading(2, true), shading(3, false)];
    let group = |attributes: &str, content: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 24 24] /Group << /S /Transparency /CS /DeviceRGB {attributes} >> /Resources << /ExtGState << /H << /ca .5 >> /M << /BM /Multiply >> >> /Shading << /S 18 0 R >> >>"
            ),
            content.as_bytes(),
        )
    };
    let step = numbers(2);
    let matrix = numbers(6);
    vec![
        tiling(1, step, matrix, "1 0 0 rg 0 0 3 5 re f 0 0 5 5 re S"),
        format!("<< /PatternType 2 /Shading {axial} >>").into_bytes(),
        tiling(
            2,
            "4 -6".to_owned(),
            "1 .2 -.2 1 0 0".to_owned(),
            "0 0 3 3 re f",
        ),
        format!("<< /PatternType 2 /Shading {radial} >>").into_bytes(),
        axial.into_bytes(),
        radial.into_bytes(),
        group(
            "",
            "/M gs .9 .8 0 rg 2 2 15 15 re f /H gs 0 .8 .9 rg 8 8 15 15 re f",
        ),
        group("/I true", "/S sh /M gs .5 g 4 4 9 9 re f"),
    ]
}

/// 物件 22 起的外觀與圖層，以及頁面的 `Annots` 與旋轉。
///
/// 前兩個位元組決定註解數與旋轉，其餘依序決定各註解。外觀可能引用自己。
fn annotations(seed: &[u8]) -> (String, Vec<Vec<u8>>) {
    let mut input = Input(seed);
    let count = input.byte().unwrap_or(0) % 5;
    let rotate = u16::from(input.byte().unwrap_or(0) % 4) * 90;
    let mut page = format!("/Rotate {rotate} /Annots [");
    for _ in 0..count {
        let Some(kind) = input.byte() else { break };
        let kinds = [
            "/Widget /FT /Tx /V (A)",
            "/Widget /FT /Btn /AS /On",
            "/Widget /FT /Btn /V /On",
            "/Stamp",
            "/Highlight",
            "/FreeText /OC 26 0 R",
            "/Popup",
            "/Link",
        ];
        let subtype = kinds[usize::from(kind) % kinds.len()];
        let look =
            ["22 0 R", "23 0 R", "<< /On 22 0 R /Off 24 0 R >>", "null"][usize::from(kind / 8) % 4];
        let flags = input.byte().unwrap_or(4) & 0x3f;
        let rect = input.rounded(4).unwrap_or_else(|| "4 4 20 14".to_owned());
        page += &format!("<< /Subtype {subtype} /F {flags} /Rect [{rect}] /AP << /N {look} >> >> ");
    }
    page.push(']');
    let mut form = |resources: &str, content: &str| {
        let numbers = input
            .rounded(10)
            .unwrap_or_else(|| "0 0 9 6 1 .2 -.2 1 3 0".to_owned());
        let values: Vec<_> = numbers.split_whitespace().collect();
        let (bbox, matrix) = values.split_at(4);
        stream(
            &format!(
                "/Subtype /Form /BBox [{}] /Matrix [{}] /Resources << {resources} >>",
                bbox.join(" "),
                matrix.join(" ")
            ),
            content.as_bytes(),
        )
    };
    let objects = vec![
        form("", "0 .6 .2 rg 0 0 6 4 re f 1 0 0 RG 1 1 7 4 re S"),
        form(
            "/XObject << /G 21 0 R /S 24 0 R >> /Font << /F 5 0 R >>",
            "/G Do BT /F 8 Tf <0001> Tj ET /S Do",
        ),
        form("/XObject << /S 24 0 R >>", "0 0 5 5 re f /S Do"),
        b"<< /Type /OCG /Name (On) >>".to_vec(),
        b"<< /Type /OCG /Name (Off) >>".to_vec(),
    ];
    (page, objects)
}

fn document(content: &str, page: &str, objects: Vec<Vec<u8>>) -> Vec<u8> {
    const FONT: &[u8] =
        include_bytes!("../../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/test.ttf");
    let mut bodies = vec![
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /NeedAppearances true >> /OCProperties << /OCGs [25 0 R 26 0 R] /D << /OFF [26 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        "<< /Type /Page /Parent 2 0 R PAGE /MediaBox [0 0 24 24] /Contents 4 0 R /Resources << /Properties << /On 25 0 R /Off 26 0 R >> /Font << /F 5 0 R >> /XObject << /X0 8 0 R /X1 9 0 R /X2 10 0 R /X3 11 0 R /G0 20 0 R /G1 21 0 R >> /Pattern << /P0 14 0 R /P1 15 0 R /P2 16 0 R /P3 17 0 R >> /Shading << /S0 18 0 R /S1 19 0 R >> /ColorSpace << /C /Pattern /U [/Pattern /DeviceRGB] >> /ExtGState << /H << /ca .5 /CA .5 >> /M << /BM /Multiply >> /D << /BM /ColorDodge >> /U << /BM /Hue >> /N << /SMask /None /BM /Normal /ca 1 /CA 1 >> /L << /SMask << /S /Luminosity /G 21 0 R /BC [.2 .4 .6] >> >> /A << /SMask << /S /Alpha /G 20 0 R >> >> >> >> >>".replace("PAGE", page).into_bytes(),
        stream("", content.as_bytes()),
        b"<< /Type /Font /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H /DescendantFonts [6 0 R] >>".to_vec(),
        b"<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor << /FontFile2 7 0 R >> >>".to_vec(),
        stream("", FONT),
    ];
    bodies.extend(objects);
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut entries = String::new();
    for (index, body) in bodies.iter().enumerate() {
        entries += &format!("{:010} 00000 n \n", pdf.len());
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend(body);
        pdf.extend(b"\nendobj\n");
    }
    let (xref, size) = (pdf.len(), bodies.len() + 1);
    pdf.extend(
        format!(
            "xref\n0 {size}\n0000000000 65535 f \n{entries}trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .bytes(),
    );
    pdf
}

fuzz_target!(|data: &[u8]| {
    let [width, height, rest @ ..] = data else {
        return;
    };
    if rest.len() > 512 {
        return;
    }
    let mut input = Input(rest);
    let mut content = String::new();
    let mut state = State::default();
    loop {
        let complete = content.len();
        if input.command(&mut state, &mut content).is_none() {
            // 輸入用完時捨棄寫到一半的指令。
            content.truncate(complete);
            break;
        }
    }
    if !state.open {
        content.push_str("0 0 m 9 5 l ");
    }
    // 結尾補上一次描邊與兩張圖片，讓短輸入也有輸出。
    content.push_str("S\nq 9 2 -2 9 8 8 cm /X2 Do Q q 5 1 0 7 1 1 cm /X0 Do Q");
    content.push_str(&" Q".repeat(state.depth));
    content.push_str(&" EMC".repeat(state.layers));
    let mut objects = images(*width, *height, rest);
    objects.extend(effects(rest));
    // 由結尾往前讀，與繪圖指令錯開。
    let reversed: Vec<u8> = rest.iter().rev().copied().collect();
    let (page, extra) = annotations(&reversed);
    objects.extend(extra);
    let pdf = document(&content, &page, objects);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("合成文件有效");
    if let Ok(page) = Page::read(&mut doc, 0, Dpi::D144) {
        if let Ok(image) = page.render(&cancel) {
            let [width, height] = image.size();
            let mut bytes = 0;
            image
                .rows(&cancel, |row| {
                    bytes += row.len();
                    Ok(())
                })
                .expect("已完成的頁面可以輸出");
            assert_eq!(bytes, width * height * 4);
        }
    }
    // 位數很多的數值與預設的 CMap 留在文件的快取，再讀一次不會增加。
    let live = doc.buffer_usage().live;
    let _ = doc.read_scene(0);
    assert_eq!(doc.buffer_usage().live, live, "緩衝區未歸還");
});
