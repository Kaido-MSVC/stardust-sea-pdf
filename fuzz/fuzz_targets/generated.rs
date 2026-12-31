#![no_main]
//! 函式與網格漸層，以及由欄位值產生的外觀。
//!
//! 第一個位元組選擇一類，其餘決定屬性與資料。屬性多半有效，少數是損壞或極端的內容。
use std::fmt::Write;
use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use stardust_sea_pdf_engine::Limits;
use stardust_sea_pdf_engine::candidate::{Dpi, Page};
use stardust_sea_pdf_engine::content::Event;
use stardust_sea_pdf_engine::document::PdfDocument;

struct Input<'a>(&'a [u8]);

impl Input<'_> {
    /// 用完時為 0，讓短輸入也能產生完整的文件。
    fn byte(&mut self) -> u8 {
        let Some((&first, rest)) = self.0.split_first() else {
            return 0;
        };
        self.0 = rest;
        first
    }

    fn pick<'t>(&mut self, items: &[&'t str]) -> &'t str {
        items[usize::from(self.byte()) % items.len()]
    }

    fn number(&mut self) -> String {
        let (kind, value) = (self.byte(), self.byte());
        match kind {
            0..=199 => format!("{:.2}", f64::from(value) / 8. - 4.),
            200..=215 => "0".to_owned(),
            216..=225 => format!("0.0000{value}"),
            226..=235 => format!("{value}0000000"),
            236..=245 => format!("-{value}000000000000"),
            _ => format!("{value}"),
        }
    }

    fn numbers(&mut self, count: usize) -> String {
        let items: Vec<_> = (0..count).map(|_| self.number()).collect();
        items.join(" ")
    }

    fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0).to_vec()
    }
}

fn stream(entries: &str, content: &[u8]) -> Vec<u8> {
    let mut body = format!("<< {entries} /Length {} >>\nstream\n", content.len()).into_bytes();
    body.extend(content);
    body.extend(b"\nendstream");
    body
}

const SPACES: [&str; 6] = [
    "/DeviceRGB",
    "/DeviceGray",
    "/DeviceCMYK",
    "[/Lab << /WhitePoint [.95 1 1.09] >>]",
    "[/Indexed /DeviceRGB 3 <ff000000ff000000ffffffff>]",
    "[/Separation /Spot /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>]",
];
const RAMP: &str = "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 3 >>";

/// 一個漸層，直接繪製與填入圖樣各一次。
fn shading(input: &mut Input) -> (String, String, Vec<Vec<u8>>) {
    let kind = 1 + input.byte() % 7;
    let choice = usize::from(input.byte());
    let mut entries = format!("/ShadingType {kind} ");
    let components = [3, 1, 4, 3, 1, 1][choice % 6];
    let mut objects = Vec::new();
    let is_ramp = choice % 5 == 4;
    if is_ramp && kind != 1 {
        let _ = write!(entries, "/ColorSpace /DeviceRGB {RAMP} ");
    } else {
        let _ = write!(entries, "/ColorSpace {} ", SPACES[choice % 6]);
    }
    let flags = input.byte();
    if flags & 1 != 0 {
        let _ = write!(entries, "/BBox [{}] ", input.numbers(4));
    }
    if flags & 2 != 0 {
        let _ = write!(entries, "/Background [{}] ", input.numbers(components));
    }
    let shade = match kind {
        1 => {
            let _ = write!(entries, "/Function 11 0 R /Matrix [{}] ", input.numbers(6));
            if flags & 4 != 0 {
                let _ = write!(entries, "/Domain [{}] ", input.numbers(4));
            }
            let code = input.pick(&[
                "{ pop dup dup }",
                "{ add 0 0 }",
                "{ exch div dup 0 }",
                "{ 360 mul sin exch pop dup 0 }",
                "{ sqrt exch ln 0 }",
            ]);
            objects.push(stream(
                "/FunctionType 4 /Domain [-9 9 -9 9] /Range [0 1 0 1 0 1]",
                code.as_bytes(),
            ));
            format!("<< {entries} >>").into_bytes()
        }
        2 | 3 => {
            let count = if kind == 2 { 4 } else { 6 };
            let _ = write!(entries, "/Coords [{}] {RAMP} ", input.numbers(count));
            format!("<< {entries} >>").into_bytes()
        }
        _ => {
            let _ = write!(
                entries,
                "/BitsPerCoordinate {} /BitsPerComponent {} /BitsPerFlag {} ",
                input.pick(&["8", "1", "2", "4", "12", "16", "24", "32", "7"]),
                input.pick(&["8", "1", "2", "4", "12", "16", "9"]),
                input.pick(&["8", "2", "4", "3"]),
            );
            if kind == 5 {
                let columns = input.pick(&["2", "3", "5", "1", "99999999999"]);
                let _ = write!(entries, "/VerticesPerRow {columns} ");
            }
            let range = input.pick(&["-2 26", "0 24", "5 5", "-99999 99999", "24 0"]);
            let count = if is_ramp { 1 } else { components };
            let _ = write!(
                entries,
                "/Decode [{range} {range} {}] ",
                "0 1 ".repeat(count)
            );
            stream(&entries, &input.rest())
        }
    };
    objects.insert(
        0,
        b"<< /PatternType 2 /Shading 9 0 R /Matrix [.5 .1 0 .5 9 9] >>".to_vec(),
    );
    objects.insert(0, shade);
    objects.resize(4, b"null".to_vec());
    let content = "q /S sh Q /Pattern cs /P scn 0 0 24 24 re f 1 0 0 rg 0 0 2 2 re f";
    (content.to_owned(), String::new(), objects)
}

/// 密碼欄位的值，不能出現在任何文字中。
const SECRET: &str = "Zq7";

/// 欄位的樣式與值，物件 9 起為現有的外觀、值與選項。
fn field(input: &mut Input) -> (String, String, Vec<Vec<u8>>, bool) {
    let mut entries = String::new();
    let kind = input.byte();
    let is_password = kind % 8 == 7;
    let (subtype, flags) = match kind % 8 {
        0 => ("Tx", 0),
        1 => ("Tx", 1 << 12),
        2 => ("Tx", 1 << 24),
        3 => ("Btn", 0),
        4 => ("Btn", 1 << 15),
        5 => ("Ch", 1 << 17),
        6 => ("Ch", 0),
        _ => ("Tx", 1 << 13),
    };
    let _ = write!(entries, "/FT /{subtype} /Ff {flags} ");
    let given = input.byte();
    if given & 1 != 0 {
        let style = input.pick(&["S", "D", "B", "I", "U", "X"]);
        let (width, dash) = (input.number(), input.numbers(2));
        let _ = write!(entries, "/BS << /W {width} /S /{style} /D [{dash}] >> ");
    }
    if given & 2 != 0 {
        let caption = input.pick(&["4", "l", "8", "u", "n", "H", "", "\\376\\377N"]);
        let turn = input.pick(&["0", "90", "180", "270", "45", "-90"]);
        let counts = [0, 1, 3, 4, 2];
        let border = counts[usize::from(input.byte()) % 5];
        let fill = counts[usize::from(input.byte()) % 5];
        let (border, fill) = (input.numbers(border), input.numbers(fill));
        let _ = write!(
            entries,
            "/MK << /BC [{border}] /BG [{fill}] /R {turn} /CA ({caption}) >> "
        );
    }
    if given & 4 != 0 {
        let font = input.pick(&["Helv", "F", "Nope"]);
        let (size, color) = (input.number(), input.numbers(3));
        let _ = write!(entries, "/DA (/{font} {size} Tf {color} rg) ");
    }
    if given & 8 != 0 {
        let _ = write!(entries, "/Q {} /MaxLen {} ", input.byte() % 4, input.byte());
    }
    if given & 16 != 0 {
        let _ = write!(
            entries,
            "/TI {} /I [{} {}] ",
            input.byte() % 9,
            input.byte() % 9,
            input.byte() % 9
        );
    }
    if given & 32 != 0 {
        entries.push_str("/AP << /N 9 0 R >> ");
    }
    let rect = match input.byte() {
        0..=199 => "1 1 23 22".to_owned(),
        _ => input.numbers(4),
    };
    let shown = if is_password && input.byte() % 2 == 0 {
        SECRET
    } else {
        "old"
    };
    let appearance = stream(
        "/Subtype /Form /BBox [0 0 22 21]",
        format!("0 0 5 5 re S BT /F 5 Tf ({shown}) Tj ET").as_bytes(),
    );
    let state = input.pick(&["Off", "On", "A"]);
    if subtype == "Btn" {
        let _ = write!(entries, "/AS /{state} /V /{state} ");
    } else {
        entries.push_str("/V 10 0 R /Opt 11 0 R ");
    }
    let value = if is_password {
        SECRET.as_bytes().to_vec()
    } else {
        input.rest()
    };
    let hex: String = value.iter().map(|byte| format!("{byte:02X}")).collect();
    let options = format!("[<{hex}> (b) [(c) <{hex}>] [(d) (e)]]").into_bytes();
    let value = if given & 64 != 0 {
        stream("", &value)
    } else {
        format!("<{hex}>").into_bytes()
    };
    let needs = if given & 128 != 0 { "true" } else { "false" };
    let page = format!(
        "/Annots [<< /Subtype /Widget /Rect [{rect}] {entries} >> \
         << /Subtype /Widget /Rect [2 3 20 9] {entries} >>] /NEEDS {needs}"
    );
    (
        String::new(),
        page,
        vec![appearance, value, options],
        is_password,
    )
}

fn document(content: &str, page: &str, objects: Vec<Vec<u8>>) -> Vec<u8> {
    const FONT: &[u8] =
        include_bytes!("../../crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/test.ttf");
    let needs = if page.ends_with("true") {
        "/NeedAppearances true"
    } else {
        ""
    };
    let mut bodies = vec![
        format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << {needs} /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R /F 6 0 R >> >> >> >>").into_bytes(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R {page} /MediaBox [0 0 24 24] /Contents 4 0 R /Resources << /Font << /F 6 0 R >> /Shading << /S 9 0 R >> /Pattern << /P 10 0 R >> >> >>").into_bytes(),
        stream("", content.as_bytes()),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        b"<< /Type /Font /Subtype /TrueType /BaseFont /Test /Encoding /WinAnsiEncoding /FirstChar 65 /LastChar 66 /Widths [500 600] /FontDescriptor 7 0 R >>".to_vec(),
        b"<< /Type /FontDescriptor /FontName /Test /Flags 32 /Ascent 800 /Descent -200 /MissingWidth 500 /FontFile2 8 0 R >>".to_vec(),
        stream("", FONT),
    ];
    bodies.extend(objects);
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut entries = String::new();
    for (index, body) in bodies.iter().enumerate() {
        let _ = write!(entries, "{:010} 00000 n \n", pdf.len());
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
    let Some((&class, rest)) = data.split_first() else {
        return;
    };
    if rest.len() > 1024 {
        return;
    }
    let mut input = Input(rest);
    let (content, page, objects, is_password) = if class % 2 == 0 {
        let (content, page, objects) = shading(&mut input);
        (content, page, objects, false)
    } else {
        field(&mut input)
    };
    let pdf = document(&content, &page, objects);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&pdf, Limits::default(), &cancel).expect("合成文件有效");
    if let Ok(page) = Page::read(&mut doc, 0, Dpi::D144) {
        if let Ok(image) = page.render(&cancel) {
            image
                .rows(&cancel, |_| Ok(()))
                .expect("已完成的頁面可以輸出");
        }
    }
    if let Ok(page) = doc.read_text_scene(0) {
        let mut text = String::new();
        for event in &page.scene.events {
            if let Event::Text(event) = event {
                text.push_str(&event.cluster.text);
            }
        }
        assert!(!is_password || !text.contains(SECRET), "輸出了密碼");
        for warning in &page.scene.warnings {
            assert!(!warning.to_string().contains(SECRET), "警告含有密碼");
        }
    }
    // 預設的 CMap 留在文件的快取，除此之外再讀一次不會增加用量。
    let live = doc.buffer_usage().live;
    if class % 2 == 0 {
        assert_eq!(live, 0, "緩衝區未歸還");
    }
    let _ = doc.read_scene(0);
    assert_eq!(doc.buffer_usage().live, live, "緩衝區持續增加");
});
