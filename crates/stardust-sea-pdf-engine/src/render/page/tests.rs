use std::fmt::Write;

use super::*;
use crate::Limits as Parsing;
use crate::content::BlendMode;
use crate::document::PdfDocument;

mod annotations;
mod area;
mod bold;
mod cmaps;
mod color;
mod effects;
mod forms;
mod images;
mod installed;
mod layers;
mod limits;
mod lines;
mod meshes;
mod producers;
mod sampling;

const FONT: &[u8] = include_bytes!("../../../tests/fixtures/p3-font/test.ttf");

/// 16×16 pt 的單頁文件。
fn pdf(content: &str) -> Vec<u8> {
    document(content, 16., &[])
}

fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<< {entries} /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

/// 正方形單頁文件，字型為 `/F`，字碼 1 是三角形，透明度狀態為 `/H` 與 `/M`。
///
/// `objects` 由物件 8 起編號，依序命名為 `/X0`、`/X1`。
fn document(content: &str, side: f64, objects: &[Vec<u8>]) -> Vec<u8> {
    resourced(content, side, "", objects)
}

/// 與 [`document`] 相同，另加頁面資源字典的項目。
///
/// `extra` 若有 `ExtGState`，其項目併入既有的狀態。
fn resourced(content: &str, side: f64, extra: &str, objects: &[Vec<u8>]) -> Vec<u8> {
    page_with(content, side, extra, ["", ""], objects)
}

/// 與 [`resourced`] 相同，另加 Catalog 與頁面字典的項目。
fn page_with(
    content: &str,
    side: f64,
    extra: &str,
    [catalog, page]: [&str; 2],
    objects: &[Vec<u8>],
) -> Vec<u8> {
    const STATES: &str = "/ExtGState << /H << /ca .5 /CA .5 >> /M << /BM /Multiply >>";
    let extra = if extra.contains("/ExtGState <<") {
        extra.replacen("/ExtGState <<", STATES, 1)
    } else {
        format!("{extra} {STATES} >>")
    };
    let plain = |text: &str| text.as_bytes().to_vec();
    let mut names = String::new();
    for index in 0..objects.len() {
        write!(names, "/X{index} {} 0 R ", index + 8).expect("寫入字串");
    }
    let mut bodies = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        plain("<< /Type /Pages /Count 1 /Kids [3 0 R] >>"),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {side} {side}] /Contents 4 0 R \
             {page} /Resources << {extra} /Font << /F 5 0 R >> /XObject << {names}>> >> >>"
        )
        .into_bytes(),
        stream("", content.as_bytes()),
        plain(
            "<< /Type /Font /Subtype /Type0 /BaseFont /Synthetic /Encoding /Identity-H \
             /DescendantFonts [6 0 R] >>",
        ),
        plain(
            "<< /Subtype /CIDFontType2 /CIDToGIDMap /Identity /FontDescriptor \
             << /FontFile2 7 0 R >> >>",
        ),
        stream("", FONT),
    ];
    bodies.extend_from_slice(objects);
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut entries = String::new();
    for (index, body) in bodies.iter().enumerate() {
        writeln!(entries, "{:010} 00000 n ", out.len()).expect("寫入字串");
        out.extend(format!("{} 0 obj\n", index + 1).bytes());
        out.extend(body);
        out.extend(b"\nendobj\n");
    }
    let (xref, count) = (out.len(), bodies.len() + 1);
    out.extend(
        format!(
            "xref\n0 {count}\n0000000000 65535 f \n{entries}trailer\n\
             << /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .bytes(),
    );
    out
}

type Output = std::result::Result<Vec<[u8; 4]>, (Error, Option<usize>)>;

/// 渲染後確認暫存全數歸還。`edit` 可在渲染前改動 Scene。
fn drawn(
    content: &str,
    side: usize,
    limits: Limits,
    cancel: &AtomicBool,
    edit: impl FnOnce(&mut Scene),
) -> Output {
    opened(&pdf(content), side, limits, cancel, edit)
}

#[expect(clippy::panic_in_result_fn, reason = "測試輔助函式順帶檢查資源歸還")]
/// 渲染整份文件的第一頁，`side` 為輸出邊長。
fn opened(
    bytes: &[u8],
    side: usize,
    limits: Limits,
    cancel: &AtomicBool,
    edit: impl FnOnce(&mut Scene),
) -> Output {
    let ready = AtomicBool::new(false);
    let mut doc = PdfDocument::open(bytes, Parsing::default(), &ready).expect("PDF");
    let mut scene = doc.read_scene(0).expect("Scene");
    edit(&mut scene);
    let pool = doc.pool();
    let live = pool.usage().live;
    let result = run(&scene, [side; 2], limits, &pool, cancel)
        .map_err(|failure| (failure.code, failure.event))
        .map(|canvas| {
            let mut pixels = Vec::new();
            canvas
                .rows(&pool, cancel, |row| {
                    pixels.extend(row.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]));
                    Ok(())
                })
                .expect("輸出");
            pixels
        });
    assert_eq!(pool.usage().live, live, "暫存須全部歸還");
    result
}

/// 第一頁照常讀取時附上的警告，以「；」相連。
fn warned(bytes: &[u8]) -> String {
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(bytes, Parsing::default(), &cancel).expect("PDF");
    let scene = doc.read_scene(0).expect("瑕疵只影響該處");
    let texts: Vec<_> = scene.warnings.iter().map(ToString::to_string).collect();
    texts.join("；")
}

/// 每點一像素。
fn draw(content: &str) -> Output {
    drawn(content, 16, PRODUCT, &AtomicBool::new(false), |_| {})
}

/// 由左下角起算的 alpha。
fn at(page: &Output, x: usize, y: usize) -> [u8; 4] {
    page.as_ref().expect("頁面")[(15 - y) * 16 + x]
}

#[test]
fn fills_holes_and_clips() {
    let ring = "2 2 12 12 re 5 5 6 6 re";
    let (nonzero, evenodd) = (draw(&format!("{ring} f")), draw(&format!("{ring} f*")));
    assert_eq!((at(&nonzero, 8, 8)[3], at(&evenodd, 8, 8)[3]), (255, 0));
    assert_eq!((at(&nonzero, 3, 3)[3], at(&evenodd, 3, 3)[3]), (255, 255));
    // 矩形裁切留下 3.25 起的部分，三角形裁切留下對角線下方。
    let rect = draw("3.25 3 5 5 re W n 0 0 16 16 re f");
    assert_eq!([2, 3, 4, 8].map(|x| at(&rect, x, 4)[3]), [0, 191, 255, 64]);
    let slope = draw("0 0 m 16 0 l 0 16 l h W n 0 0 16 16 re f");
    assert_eq!(
        [(2, 2), (8, 7), (12, 12)].map(|(x, y)| at(&slope, x, y)[3]),
        [255, 128, 0]
    );
    // 來回折返的四點不是矩形，沒有面積，裁切後不應留下墨色。
    let flat = draw("0 0 m 0 16 l 16 16 l 0 16 l h W n 0 0 16 16 re f");
    assert!(flat.expect("頁面").iter().all(|p| p[3] == 0));
    // 文字裁切只留下字形內部。
    let glyph = draw("BT /F 160 Tf 7 Tr <0001> Tj ET 0 0 16 16 re f");
    let direct = draw("BT /F 160 Tf <0001> Tj ET");
    assert!(direct.as_ref().is_ok_and(|p| p.iter().any(|p| p[3] == 255)));
    assert_eq!(glyph, direct);
}

#[test]
fn strokes_cover_lines_and_frames() {
    let line = draw("2 w 2 8 m 14 8 l S");
    assert_eq!([6, 7, 8, 9].map(|y| at(&line, 8, y)[3]), [0, 255, 255, 0]);
    assert_eq!([1, 2].map(|x| at(&line, x, 8)[3]), [0, 255]);
    let frame = draw("2 w 3 3 10 10 re S");
    assert_eq!(
        [(2, 2), (3, 8), (8, 8)].map(|(x, y)| at(&frame, x, y)[3]),
        [255, 255, 0]
    );
    let round = draw("2 w 1 j 3 3 10 10 re S");
    // 單位圓的四分之一是 0.7854。
    assert_eq!(at(&round, 2, 2)[3], 200);
    // 無法繪製的事件只略過該處。
    let page = drawn(
        "0 0 4 4 re f 2 8 m 14 8 l S",
        16,
        PRODUCT,
        &AtomicBool::new(false),
        |scene| {
            if let Some(Event::Path(path)) = scene.events.last_mut() {
                path.line_cap = 3;
            }
        },
    );
    assert_eq!(page, draw("0 0 4 4 re f"));
}

#[test]
fn hairlines_stay_one_pixel_wide() {
    // 頁面放大四倍，線寬零仍是一像素，並且不隨座標系變形。
    for content in [
        "0 w 0 8.125 m 16 8.125 l S",
        "q 1 0 0 9 0 0 cm 0 w 0 .9028 m 16 .9028 l S Q",
    ] {
        let page = drawn(content, 64, PRODUCT, &AtomicBool::new(false), |_| {}).expect("頁面");
        let ink: u32 = (0..64).map(|y| u32::from(page[y * 64 + 30][3])).sum();
        assert!(ink.abs_diff(255) <= 1, "{content}：{ink}");
    }
    // 虛線間隔仍以使用者空間計算：2 pt 為 8 像素。
    let page = drawn(
        "0 w [2] 0 d 0 8.125 m 16 8.125 l S",
        64,
        PRODUCT,
        &AtomicBool::new(false),
        |_| {},
    )
    .expect("頁面");
    let ink = |x: usize| (0..64).any(|y| page[y * 64 + x][3] > 200);
    assert_eq!([1, 7, 8, 15, 16].map(ink), [true, true, false, false, true]);
}

#[test]
fn text_modes_stroke_fill_and_clip() {
    let glyph =
        |mode: u8| format!("1 0 0 rg 0 0 1 RG 2 w BT /F 120 Tf {mode} Tr 2 2 Td <0001> Tj ET");
    let page = |mode| draw(&glyph(mode)).expect("頁面");
    let (fill, stroke, both) = (page(0), page(1), page(2));
    assert!(!stroke.contains(&[255, 0, 0, 255]) && stroke.contains(&[0, 0, 255, 255]));
    assert_ne!(stroke, both);
    // 模式 4 至 6 的墨色與 0 至 2 相同，另外裁切後面的內容。
    for (mode, expected) in [(4, &fill), (5, &stroke), (6, &both)] {
        assert_eq!(&page(mode), expected);
        let clipped = draw(&format!("{} 0 1 0 rg 0 0 16 16 re f", glyph(mode))).expect("頁面");
        for ((after, before), fill) in clipped.iter().zip(expected).zip(&fill) {
            match fill[3] {
                0 => assert_eq!(after, before, "裁切之外不變"),
                255 => assert_eq!(after, &[0, 255, 0, 255], "裁切之內全部蓋過"),
                _ => {}
            }
        }
    }
}

/// 描邊覆蓋填色邊緣，且外擴半個線寬。
#[test]
fn filled_and_stroked_glyphs() {
    let fill = draw("1 0 0 rg BT /F 120 Tf 2 2 Td <0001> Tj ET");
    let both = draw("1 0 0 rg 0 0 1 RG 3 w BT /F 120 Tf 2 Tr 2 2 Td <0001> Tj ET");
    let ink = |page: &Output| {
        page.as_ref()
            .expect("頁面")
            .iter()
            .map(|p| u32::from(p[3]))
            .sum::<u32>()
    };
    assert!(ink(&both) > ink(&fill) + 255);
    let colors = both.expect("頁面");
    assert!(colors.contains(&[255, 0, 0, 255]), "內部保留填色");
    assert!(colors.contains(&[0, 0, 255, 255]), "邊緣為描邊色");
}

#[test]
fn transparency_and_multiply() {
    let page = draw("/H gs 1 0 0 rg 0 0 8 16 re f 0 0 1 rg 4 0 8 16 re f");
    assert_eq!(at(&page, 2, 8), [255, 0, 0, 128]);
    assert_eq!(at(&page, 6, 8), [85, 0, 170, 192]);
    assert_eq!(at(&page, 10, 8), [0, 0, 255, 128]);
    let page = draw("1 .8 0 rg 0 0 8 16 re f /M gs .5 1 1 rg 4 0 8 16 re f");
    assert_eq!(at(&page, 6, 8), [128, 204, 0, 255]);
    // 沒有背景時，Multiply 保留來源色。
    assert_eq!(at(&page, 10, 8), [128, 255, 255, 255]);
}

#[test]
fn cancellation_limits_and_bad_numbers() {
    let content = "0 0 16 16 re f 1 w 3 3 10 10 re S";
    let limited = |limits| drawn(content, 16, limits, &AtomicBool::new(false), |_| {});
    let stopped = drawn(content, 16, PRODUCT, &AtomicBool::new(true), |_| {});
    assert_eq!(stopped.map_err(|e| e.0), Err(Error::Cancelled));
    let page = |page| Limits { page, ..PRODUCT };
    let paint = |paint| Limits { paint, ..PRODUCT };
    let edges = |edges| Limits { edges, ..PRODUCT };
    // 整頁額度由所有事件共用，在第二個事件用完。
    assert_eq!(limited(page(1200)), Err((Error::Limit, Some(1))));
    assert_eq!(limited(paint(100)), Err((Error::Limit, Some(0))));
    assert_eq!(limited(edges(2)), Err((Error::Limit, Some(1))));
    assert!(limited(page(1 << 20)).is_ok());
    for side in [0, 4097] {
        let page = drawn(content, side, PRODUCT, &AtomicBool::new(false), |_| {});
        assert_eq!(page, Err((Error::Limit, None)));
    }
    for bad in [f64::NAN, f64::INFINITY, 1e300] {
        let page = |edit: &dyn Fn(&mut Path)| {
            drawn(content, 16, PRODUCT, &AtomicBool::new(false), |scene| {
                if let Some(Event::Path(path)) = scene.events.last_mut() {
                    edit(path);
                }
            })
        };
        // 數值無效的事件略過，前一個事件照常畫出。
        let refused = draw("0 0 16 16 re f");
        assert_eq!(page(&|p| p.line_width = bad), refused, "線寬 {bad}");
        assert_eq!(page(&|p| p.stroke_ctm.0[0] = bad), refused, "矩陣 {bad}");
        assert_eq!(page(&|p| p.stroke_alpha = bad), refused, "透明度 {bad}");
        assert_eq!(
            page(&|p| p.segments[1] = PathSegment::Line([bad, 3.])),
            refused,
            "座標 {bad}"
        );
    }
}

/// 同一頁面分別以精確核心與產品核心渲染，合成到白底後至多差 2。
#[test]
fn synthetic_page_matches_the_exact_core() {
    use crate::render::{decimal::RenderScene, replay};
    let content = "0 0 9 7 re W n .2 .4 .8 rg 1 1 m 3 9 7 9 11 1 c h f \
                   /H gs .3 w 1.3 1.7 6.1 4.2 re S \
                   BT /F 73 Tf 1.1 .7 Td <0001> Tj ET";
    let side = 48;
    let page = drawn(content, side, PRODUCT, &AtomicBool::new(false), |scene| {
        assert_eq!(scene.events.len(), 3);
        assert!(matches!(&scene.events[2], Event::Text(t) if t.blend_mode == BlendMode::Normal));
    })
    .expect("產品核心");
    let bytes = pdf(content);
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&bytes, Parsing::default(), &cancel).expect("PDF");
    let input = RenderScene::read(&mut doc, 0).expect("數值來源");
    let pool = doc.pool();
    let settings = replay::Settings::product([side; 2]);
    let truth = replay::render_scene(&input, settings, &pool, &cancel).expect("精確核心");
    let mut index = 0;
    truth
        .rows(&pool, &cancel, |row| {
            for expected in row.chunks_exact(4) {
                // 合成到白底後比較，與驗收方式相同。直通顏色在低 alpha 時會放大捨入。
                let paper = |p: &[u8]| {
                    [0, 1, 2].map(|i| {
                        let (color, alpha) = (f64::from(p[i]), f64::from(p[3]));
                        255. + (color - 255.) * alpha / 255.
                    })
                };
                let (mine, truth) = (paper(&page[index]), paper(expected));
                let near = mine.iter().zip(truth).all(|(a, b)| (a - b).abs() <= 2.);
                assert!(near, "{index}: {:?} {expected:?}", page[index]);
                index += 1;
            }
            Ok(())
        })
        .expect("真值");
    assert_eq!(index, side * side);
}
