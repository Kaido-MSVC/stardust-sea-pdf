//! 測試工具。輸入 PDF、頁索引、事件索引、輸出路徑。限零旋轉、單位比例與黑色不透明填色。
//! mode 0 匯出填色路徑，mode 2 匯出法向帶測試的裝置映射與半徑。
#![forbid(unsafe_code)]
use stardust_sea_pdf_engine::{
    Limits, Rotation,
    content::{Event, Matrix},
    document::PdfDocument,
};
use std::io::Write;
use std::sync::atomic::AtomicBool;
fn main() {
    let mut args = std::env::args_os().skip(1);
    let input = args.next().expect("PDF 路徑");
    let mut index = || {
        args.next()
            .expect("索引")
            .into_string()
            .expect("數字")
            .parse::<usize>()
            .expect("非負整數")
    };
    let page = index();
    let event = index();
    let dest = args.next().expect("新的輸出路徑");
    assert!(args.next().is_none());
    assert!(
        std::fs::metadata(&input).expect("檔案資訊").len()
            <= stardust_sea_pdf_engine::MAX_INPUT_BYTES as u64
    );
    let data = std::fs::read(input).expect("本機測例");
    let cancel = AtomicBool::new(false);
    let mut doc = PdfDocument::open(&data, Limits::default(), &cancel).unwrap();
    let scene = doc.read_scene(page).unwrap();
    let Event::Text(text) = &scene.events[event] else {
        panic!()
    };
    let [l, b, r, t] = scene.geometry.visible;
    assert_eq!(scene.geometry.rotation, Rotation::R0);
    assert_eq!(scene.geometry.unit, 1.);
    assert!(matches!(text.mode, 0 | 2));
    assert_eq!(text.fill_alpha, 1.);
    assert_eq!(text.fill, [0.; 3]);
    assert!(!text.char_proc && text.clip_id.is_none());
    assert_eq!(text.blend_mode, stardust_sea_pdf_engine::content::BlendMode::Normal);
    let size = [r - l, t - b].map(|n| {
        (n * (4096. / (r - l).max(t - b)).min(2.))
            .round()
            .clamp(1., 4096.) as u32
    });
    let x = f64::from(size[0]) / (r - l);
    let y = f64::from(size[1]) / (t - b);
    println!(
        "gid={} alpha={} mode={} fill={:?}",
        text.outline.as_ref().unwrap().gid,
        text.fill_alpha,
        text.mode,
        text.fill
    );
    let map = Matrix([x, 0., 0., -y, -l * x, t * y]);
    if text.mode == 2 {
        assert_eq!(size, [1191, 1684]);
        let [a, b, c, d, e, f] = text.stroke_style.ctm.0;
        let [tx, ty] = map.point([e, f]).expect("平移");
        let mut file = std::fs::File::create_new(dest).expect("新矩陣檔");
        writeln!(
            file,
            "R {:?} {:?}",
            text.stroke_style.width * 0.5,
            [a * x, -b * y, c * x, -d * y, tx, ty]
        )
        .expect("法向帶參數");
    } else {
        write_geometry(
            std::fs::File::create_new(dest).expect("新輪廓檔"),
            size,
            text,
            map,
        );
    }
}

fn write_geometry(
    mut geometry: std::fs::File,
    [width, height]: [u32; 2],
    text: &stardust_sea_pdf_engine::content::Text,
    map: stardust_sea_pdf_engine::content::Matrix,
) {
    use stardust_sea_pdf_engine::content::PathSegment;
    writeln!(geometry, "{width} {height}").expect("畫布尺寸");
    let output_point = |out: &mut std::fs::File, [x, y]: [f64; 2]| {
        write!(out, " {x:.17e} {y:.17e}").expect("輸出裝置座標");
    };
    if let Some([l, b, r, t]) = text.clip {
        write!(geometry, "R").expect("寫入矩形標記");
        for p in [[l, b], [r, t]] {
            output_point(&mut geometry, map.point(p).expect("映射矩形"));
        }
        writeln!(geometry).expect("矩形列結束");
    }
    let outline = text.outline.as_ref().expect("已取得輪廓");
    for segment in outline.segments() {
        let (kind, points) = match segment {
            PathSegment::Move(p) => ("M", std::slice::from_ref(p)),
            PathSegment::Line(p) => ("L", std::slice::from_ref(p)),
            PathSegment::Cubic(p) => ("C", p.as_slice()),
            PathSegment::Close => ("Z", &[][..]),
        };
        write!(geometry, "{kind}").expect("輪廓指令");
        for &point in points {
            let page = text.glyph_transform.point(point).expect("映射字形輪廓");
            output_point(&mut geometry, map.point(page).expect("映射裝置座標"));
        }
        writeln!(geometry).expect("輪廓列結束");
    }
}
