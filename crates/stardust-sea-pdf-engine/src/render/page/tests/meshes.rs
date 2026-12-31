//! 函式漸層與網格漸層。頁面為 16×16 pt，每點一像素，座標以左下角為原點。
use super::*;

const RGB: &str = "/ColorSpace /DeviceRGB /Decode [0 16 0 16 0 1 0 1 0 1]";
/// 沒有函式的單一分量。
const ONE: &str = "/Decode [0 16 0 16 0 1]";
const RAMP: &str = "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >>";
const RED: [f64; 3] = [1., 0., 0.];
const GREEN: [f64; 3] = [0., 1., 0.];
const BLUE: [f64; 3] = [0., 0., 1.];
const WHITE: [f64; 3] = [1.; 3];
const PURE_RED: [u8; 4] = [255, 0, 0, 255];

/// 由高位元開始寫入的資料。
#[derive(Default)]
struct Data {
    bits: Vec<bool>,
}

impl Data {
    fn put(&mut self, value: u64, count: u32) {
        self.bits
            .extend((0..count).rev().map(|bit| value >> bit & 1 == 1));
    }

    /// `ratio` 為 0 至 1。
    fn ratio(&mut self, ratio: f64, count: u32) {
        let full = f64::from(u32::try_from((1_u64 << count) - 1).expect("位元數"));
        let text = format!("{:.0}", ratio * full);
        self.put(text.parse().expect("整數"), count);
    }

    fn align(&mut self) {
        self.bits.resize(self.bits.len().next_multiple_of(8), false);
    }

    fn bytes(mut self) -> Vec<u8> {
        self.align();
        self.bits
            .chunks(8)
            .map(|byte| {
                byte.iter()
                    .fold(0, |value, &bit| value << 1 | u8::from(bit))
            })
            .collect()
    }
}

/// 座標、分量與邊旗標的位元數。
#[derive(Clone, Copy)]
struct Depth(u32, u32, u32);

const PLAIN: Depth = Depth(32, 8, 8);

/// 旗標、座標與顏色分量。
type Item<'a> = (Option<u64>, &'a [[f64; 2]], &'a [&'a [f64]]);

/// 每個頂點或曲面都補足到整數位元組。
fn encode(items: &[Item<'_>], depth: Depth) -> Vec<u8> {
    pack(items, depth, Data::align)
}

/// `finish` 在每一項之後呼叫。
fn pack(
    items: &[Item<'_>],
    Depth(coordinate, component, flag): Depth,
    finish: fn(&mut Data),
) -> Vec<u8> {
    let mut data = Data::default();
    for (edge, points, colors) in items {
        if let Some(edge) = edge {
            data.put(*edge, flag);
        }
        for value in points.iter().flatten() {
            data.ratio(value / 16., coordinate);
        }
        for level in colors.iter().copied().flatten() {
            data.ratio(*level, component);
        }
        finish(&mut data);
    }
    data.bytes()
}

fn mesh(kind: u8, entries: &str, depth: Depth, data: &[u8]) -> Vec<u8> {
    let Depth(coordinate, component, flag) = depth;
    stream(
        &format!(
            "/ShadingType {kind} /BitsPerCoordinate {coordinate} /BitsPerComponent {component} \
             /BitsPerFlag {flag} {entries}"
        ),
        data,
    )
}

const PAINT: &str = "/S sh";
const NAMES: &str = "/Shading << /S 8 0 R >> /Pattern << /P 9 0 R >>";

fn file(content: &str, shading: Vec<u8>) -> Vec<u8> {
    let pattern = b"<< /PatternType 2 /Shading 8 0 R >>".to_vec();
    resourced(content, 16., NAMES, &[shading, pattern])
}

fn show(content: &str, shading: Vec<u8>) -> Output {
    opened(
        &file(content, shading),
        16,
        PRODUCT,
        &AtomicBool::new(false),
        |_| {},
    )
}

fn near(actual: [u8; 4], expected: [f64; 3], what: &str) {
    let expected = expected.map(|level| crate::color::quantize(level * 255., 255));
    let close = actual[3] == 255 && actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2);
    assert!(close, "{what}：{actual:?} 不是 {expected:?}");
}

fn mix(low: [f64; 3], high: [f64; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| low[i] * (1. - t) + high[i] * t)
}

/// 直線邊的曲面，控制點為三等分。角依序為 `(0,0)`、`(0,1)`、`(1,1)`、`(1,0)`。
fn straight(corners: [[f64; 2]; 4]) -> [[f64; 2]; 12] {
    std::array::from_fn(|k| {
        let (from, to) = (corners[k / 3], corners[(k / 3 + 1) % 4]);
        let t = [0., 1. / 3., 2. / 3.][k % 3];
        [0, 1].map(|axis| from[axis] * (1. - t) + to[axis] * t)
    })
}

const SQUARE: [[f64; 2]; 4] = [[0., 0.], [0., 16.], [16., 16.], [16., 0.]];

/// 類型 7 的 16 個控制點，表面與雙線性曲面相同。
#[expect(clippy::many_single_char_names, reason = "角與參數的名稱與規格相同")]
fn tensor(corners: [[f64; 2]; 4]) -> Vec<[f64; 2]> {
    let mut points = straight(corners).to_vec();
    let third = 1. / 3.;
    for (u, v) in [(1., 1.), (1., 2.), (2., 2.), (2., 1.)] {
        let (u, v): (f64, f64) = (u * third, v * third);
        points.push([0, 1].map(|axis| {
            let [a, b, c, d] = corners.map(|corner| corner[axis]);
            (a * (1. - v) + b * v) * (1. - u) + (d * (1. - v) + c * v) * u
        }));
    }
    points
}

#[test]
fn functions_of_position_fill_their_domain() {
    let calculator = |code: &str| {
        stream(
            "/FunctionType 4 /Domain [0 2 0 1] /Range [0 1 0 1 0 1]",
            code.as_bytes(),
        )
    };
    let shading = |extra: &str| {
        format!(
            "<< /ShadingType 1 /ColorSpace /DeviceRGB /Domain [0 2 0 1] /Matrix [6 0 0 12 2 2] \
             /Function 10 0 R {extra} >>"
        )
        .into_bytes()
    };
    let run = |content: &str, extra: &str, code: &str| {
        let pattern = b"<< /PatternType 2 /Shading 8 0 R >>".to_vec();
        let objects = [shading(extra), pattern, calculator(code)];
        opened(
            &resourced(content, 16., NAMES, &objects),
            16,
            PRODUCT,
            &AtomicBool::new(false),
            |_| {},
        )
    };
    let code = "{ exch 2 div exch 0 }";
    let page = run(PAINT, "", code);
    for (x, y) in [(2_u8, 2_u8), (8, 5), (13, 13)] {
        let expected = [(f64::from(x) - 1.5) / 12., (f64::from(y) - 1.5) / 12., 0.];
        near(at(&page, x.into(), y.into()), expected, "函式");
    }
    // 定義域之外透空，圖樣則使用背景色。
    assert_eq!((at(&page, 1, 8), at(&page, 14, 8)), ([0; 4], [0; 4]));
    let fill = "/Pattern cs /P scn 0 0 16 8 re f";
    let page = run(fill, "/Background [0 0 1] /BBox [0 0 16 6]", code);
    near(at(&page, 0, 3), BLUE, "背景");
    assert_eq!((at(&page, 8, 7), at(&page, 8, 9)), ([0; 4], [0; 4]));
    // 部分位置無法求值時，其他位置照常。
    let page = run(PAINT, "", "{ pop 1 exch sub sqrt 0 0 }");
    assert_eq!((at(&page, 4, 8)[3], at(&page, 12, 8)[3]), (255, 0));
}

/// 四種網格以同樣的四個角塗滿頁面。
#[expect(clippy::many_single_char_names, reason = "角的名稱與規格相同")]
#[test]
fn every_mesh_type_interpolates_between_its_corners() {
    let corners = [RED, GREEN, BLUE, WHITE];
    let colors = corners.each_ref().map(<[f64; 3]>::as_slice);
    let [a, b, c, d] = SQUARE;
    let coons = straight(SQUARE);
    let tensor = tensor(SQUARE);
    let patches = [
        (6, encode(&[(Some(0), &coons, &colors)], PLAIN)),
        (7, encode(&[(Some(0), &tensor, &colors)], PLAIN)),
    ];
    for (kind, data) in patches {
        let page = show(PAINT, mesh(kind, RGB, PLAIN, &data));
        for (x, y) in [(0_u8, 0_u8), (15, 0), (3, 12), (8, 8), (15, 15)] {
            let (u, v) = ((f64::from(x) + 0.5) / 16., (f64::from(y) + 0.5) / 16.);
            let expected = mix(mix(RED, GREEN, v), mix(WHITE, BLUE, v), u);
            near(
                at(&page, x.into(), y.into()),
                expected,
                &format!("類型 {kind}"),
            );
        }
    }
    // 三角形：旗標 1 接上 b、c，旗標 2 接上 a、c。
    let triangles = |edge: u64, order: [([f64; 2], usize); 4]| {
        let items: Vec<_> = (0..4)
            .map(|k| (Some(if k == 3 { edge } else { 0 }), &order[k].0, order[k].1))
            .map(|(edge, point, color)| (edge, std::slice::from_ref(point), &colors[color..=color]))
            .collect();
        show(PAINT, mesh(4, RGB, PLAIN, &encode(&items, PLAIN)))
    };
    let first = triangles(1, [(a, 0), (b, 1), (d, 3), (c, 2)]);
    let second = triangles(2, [(b, 1), (a, 0), (d, 3), (c, 2)]);
    // 對角線以下由 a、b、d 組成。
    near(
        at(&first, 0, 0),
        mix(RED, mix(GREEN, WHITE, 0.5), 1. / 16.),
        "類型 4",
    );
    assert_eq!(at(&first, 2, 3), at(&second, 2, 3));
    assert!(
        first
            .clone()
            .expect("頁面")
            .iter()
            .all(|pixel| pixel[3] == 255)
    );
    assert_eq!(at(&first, 14, 13), at(&second, 14, 13));
    assert!(second.expect("頁面").iter().all(|pixel| pixel[3] == 255));
    let items = [(b, 1), (c, 2), (a, 0), (d, 3)].map(|(point, color)| ([point], [colors[color]]));
    let items: Vec<Item<'_>> = items
        .iter()
        .map(|(point, color)| (None, point.as_slice(), color.as_slice()))
        .collect();
    let entries = format!("{RGB} /VerticesPerRow 2");
    let page = show(PAINT, mesh(5, &entries, PLAIN, &encode(&items, PLAIN)));
    // 像素中心低於上緣半個像素。
    let expected = [0.5 / 16., 7. / 16., 8.5 / 16.];
    near(at(&page, 8, 15), expected, "類型 5");
    assert!(page.expect("頁面").iter().all(|pixel| pixel[3] == 255));
}

/// 每一種位元深度都得到相同的圖。
#[test]
fn every_bit_depth_is_read() {
    let colors = [RED, GREEN, BLUE, WHITE];
    let colors = colors.each_ref().map(<[f64; 3]>::as_slice);
    // 控制點只用角落，1 位元的座標也能表示。
    let [a, b, c, d] = SQUARE;
    let points = [a, a, b, b, b, c, c, c, d, d, d, a];
    let render = |depth: Depth| {
        let data = encode(&[(Some(0), &points, &colors)], depth);
        show(PAINT, mesh(6, RGB, depth, &data)).expect("頁面")
    };
    let expected = render(PLAIN);
    assert!(expected.iter().all(|pixel| pixel[3] == 255));
    for coordinate in [1, 2, 4, 8, 12, 16, 24, 32] {
        for (component, flag) in [(1, 2), (2, 4), (4, 8), (8, 2), (12, 4), (16, 8)] {
            let depth = Depth(coordinate, component, flag);
            assert!(render(depth) == expected, "{coordinate}/{component}/{flag}");
        }
    }
    for entries in [
        "/BitsPerCoordinate 3 /BitsPerComponent 8 /BitsPerFlag 8",
        "/BitsPerCoordinate 8 /BitsPerComponent 24 /BitsPerFlag 8",
        "/BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 1",
        "/BitsPerCoordinate 8 /BitsPerComponent 8",
    ] {
        let shading = stream(&format!("/ShadingType 6 {RGB} {entries}"), &[0; 64]);
        assert!(
            warned(&file(PAINT, shading)).contains("運算子 sh"),
            "{entries}"
        );
    }
}

/// 邊旗標 1 至 3 沿用前一個曲面的邊與顏色。
#[test]
fn patches_share_edges_by_flag() {
    let corners = [RED, GREEN, BLUE, WHITE];
    let colors = corners.each_ref().map(<[f64; 3]>::as_slice);
    // 中央的曲面與緊鄰的曲面，新曲面的第一條邊是前一個的上、右、下邊。
    let center = [[6., 6.], [6., 10.], [10., 10.], [10., 6.]];
    for (flag, outer, sample, shared) in [
        (1, [[14., 14.], [2., 14.]], [8, 10], [GREEN, BLUE]),
        (2, [[14., 2.], [14., 14.]], [10, 8], [WHITE, BLUE]),
        (3, [[2., 2.], [14., 2.]], [8, 5], [RED, WHITE]),
    ] {
        let side = usize::try_from(flag).expect("旗標");
        let whole = [center[side], center[(side + 1) % 4], outer[0], outer[1]];
        let next = straight(whole);
        let items: [Item<'_>; 2] = [
            (Some(0), &straight(center), &colors),
            (Some(flag), &next[4..], &colors[..2]),
        ];
        let page = show(PAINT, mesh(6, RGB, PLAIN, &encode(&items, PLAIN)));
        // 緊鄰共用邊的像素仍接近共用邊的顏色。
        let pixel = at(&page, sample[0], sample[1]);
        let expected = mix(shared[0], shared[1], 0.56).map(|v| v * 255.);
        let close = pixel
            .iter()
            .zip(expected)
            .all(|(level, wanted)| (f64::from(*level) - wanted).abs() < 40.);
        assert!(
            close && pixel[3] == 255,
            "旗標 {flag}：{pixel:?} {expected:?}"
        );
    }
}

/// 相鄰的圖形之間沒有裂縫，方向相反、恰好通過像素中心時也一樣。
#[test]
fn neighbours_leave_no_gaps() {
    let red = [RED.as_slice(); 4];
    for split in [8., 8.5, 7.3, 5.123_456] {
        let left = straight([[0., 0.], [0., 16.], [split, 16.], [split, 0.]]);
        // 第二個曲面以相反方向走過共用邊。
        let right = straight([[split, 16.], [split, 0.], [16., 0.], [16., 16.]]);
        let items: [Item<'_>; 2] = [(Some(0), &left, &red), (Some(0), &right, &red)];
        let page = show(PAINT, mesh(6, RGB, PLAIN, &encode(&items, PLAIN)));
        assert!(
            page.expect("頁面").iter().all(|&pixel| pixel == PURE_RED),
            "{split}"
        );
    }
}

/// 重疊時後面的曲面在上。
#[test]
fn later_patches_cover_earlier_ones() {
    let points = straight(SQUARE);
    let (red, blue) = ([RED.as_slice(); 4], [BLUE.as_slice(); 4]);
    let items: [Item<'_>; 2] = [(Some(0), &points, &blue), (Some(0), &points, &red)];
    let page = show(PAINT, mesh(7, RGB, PLAIN, &[]));
    assert!(
        page.expect("沒有資料時略過")
            .iter()
            .all(|pixel| pixel[3] == 0)
    );
    let page = show(PAINT, mesh(6, RGB, PLAIN, &encode(&items, PLAIN)));
    assert!(page.expect("頁面").iter().all(|&pixel| pixel == PURE_RED));
}

#[test]
fn every_color_space_reaches_the_mesh() {
    let points = straight(SQUARE);
    let paint = |entries: &str, colors: &[&[f64]; 4]| {
        let data = encode(&[(Some(0), &points, colors)], PLAIN);
        at(&show(PAINT, mesh(6, entries, PLAIN, &data)), 8, 8)
    };
    let half = [[0.5].as_slice(); 4];
    let purple = [0.498, 0., 0.502];
    // 顏色由參數內插後再求值，中央不是兩端顏色的平均。
    let steep = "/ColorSpace /DeviceGray /Function << /FunctionType 2 /Domain [0 1] /N 8 >>";
    let ends = [[0.].as_slice(), &[0.], &[1.], &[1.]];
    let middle = (8.5_f64 / 16.).powi(8);
    near(paint(&format!("{steep} {ONE}"), &ends), [middle; 3], "函式");
    near(
        paint(&format!("/ColorSpace /DeviceRGB {RAMP} {ONE}"), &half),
        purple,
        "一對多的函式",
    );
    let spot = "/ColorSpace [/Separation /Spot /DeviceRGB << /FunctionType 2 /Domain [0 1] \
                /C0 [1 1 1] /C1 [1 0 0] /N 8 >>]";
    near(
        paint(&format!("{spot} {ONE}"), &ends),
        [1., 1. - middle, 1. - middle],
        "分色",
    );
    let indexed = "/ColorSpace [/Indexed /DeviceRGB 1 <ff00000000ff>] /Decode [0 16 0 16 0 1]";
    near(paint(indexed, &[[1.].as_slice(); 4]), BLUE, "索引色");
    let cmyk = "/ColorSpace /DeviceCMYK /Decode [0 16 0 16 0 1 0 1 0 1 0 1]";
    near(paint(cmyk, &[[0., 1., 1., 0.].as_slice(); 4]), RED, "CMYK");
    let lab = "/ColorSpace [/Lab << /WhitePoint [.95 1 1.09] >>] \
               /Decode [0 16 0 16 0 100 -100 100 -100 100]";
    near(paint(lab, &[[1., 0.5, 0.5].as_slice(); 4]), [1.; 3], "Lab");
    // 索引色不能與函式並用，圖樣不能用於漸層。
    for entries in [
        format!("/ColorSpace [/Indexed /DeviceGray 1 <00ff>] {RAMP} {ONE}"),
        format!("/ColorSpace /Pattern {ONE}"),
        format!("/ColorSpace /DeviceGray {RAMP} {ONE}"),
        "/ColorSpace /DeviceRGB /Decode [0 16 0 16 0 1]".to_owned(),
    ] {
        let data = encode(&[(Some(0), &points, &half)], PLAIN);
        let warning = warned(&file(PAINT, mesh(6, &entries, PLAIN, &data)));
        assert!(warning.contains("運算子 sh"), "{entries}：{warning}");
    }
}

/// 裁切、外框、背景、透明度與文件其餘內容。
#[test]
fn meshes_follow_the_graphics_state() {
    let points = straight([[4., 4.], [4., 12.], [12., 12.], [12., 4.]]);
    let red = [RED.as_slice(); 4];
    let data = encode(&[(Some(0), &points, &red)], PLAIN);
    let shading = |extra: &str| mesh(6, &format!("{RGB} {extra}"), PLAIN, &data);
    let state = shading("/Background [0 0 1] /BBox [0 0 16 10]");
    // sh 不套用背景色。
    let page = show("0 0 8 16 re W n /S sh", state.clone());
    assert_eq!(
        [(3, 8), (4, 8), (7, 9), (8, 8), (6, 11)].map(|(x, y)| at(&page, x, y)[3]),
        [0, 255, 255, 0, 0]
    );
    let page = show("/H gs /Pattern cs /P scn 0 0 16 16 re f", state);
    assert_eq!(at(&page, 8, 8), [255, 0, 0, 128]);
    assert_eq!(at(&page, 1, 1), [0, 0, 255, 128]);
    // 座標系縮小一半，後面的內容照常。
    let page = show(
        "q .5 0 0 .5 0 0 cm /S sh Q 0 1 0 rg 12 12 4 4 re f",
        shading(""),
    );
    assert_eq!([at(&page, 3, 3), at(&page, 7, 7)], [PURE_RED, [0; 4]]);
    assert_eq!(at(&page, 13, 13), [0, 255, 0, 255]);
}

/// 曲面之間有沒有填補位元都能讀取，無法分辨時視為有填補。
#[test]
fn patches_are_read_with_or_without_padding() {
    let colors = [RED, GREEN, BLUE, WHITE];
    let colors = colors.each_ref().map(<[f64; 3]>::as_slice);
    for kind in [6, 7] {
        let whole = |corners: [[f64; 2]; 4]| {
            let mut points = straight(corners).to_vec();
            if kind == 7 {
                let [a, _, c, _] = corners;
                points.extend([[f64::midpoint(a[0], c[0]), f64::midpoint(a[1], c[1])]; 4]);
            }
            points
        };
        let left = whole([[0., 0.], [0., 8.], [8., 8.], [8., 0.]]);
        let right = whole([[8., 8.], [8., 0.], [16., 0.], [16., 8.]]);
        let above = whole([[0., 8.], [0., 16.], [16., 16.], [16., 8.]]);
        let joined: [Item<'_>; 3] = [
            (Some(0), &left, &colors),
            (Some(2), &right[4..], &colors[..2]),
            (Some(0), &above, &colors),
        ];
        let apart: [Item<'_>; 3] = [
            (Some(0), &left, &colors),
            (Some(0), &right, &colors),
            (Some(0), &above, &colors),
        ];
        // 傳回頁面與是否警告資料不完整。
        let read = |depth: Depth, data: &[u8]| {
            let shading = mesh(kind, RGB, depth, data);
            let warning = warned(&file(PAINT, shading.clone()));
            let page = show(PAINT, shading).expect("頁面");
            (page, warning.contains("漸層的資料不完整"))
        };
        let tight = |items: &[Item<'_>], depth| pack(items, depth, |_| ());
        for (name, items) in [
            ("相連", &joined[..]),
            ("各自獨立", &apart),
            ("單一", &joined[..1]),
        ] {
            // 邊旗標為 8 位元時沒有填補位元，作為基準。
            let expected = read(Depth(16, 8, 8), &encode(items, Depth(16, 8, 8)));
            assert!(!expected.1, "{kind} {name}");
            for flag in [2, 4] {
                let depth = Depth(16, 8, flag);
                // 沒有填補的資料加上 CRLF 可能與有填補時一樣長，另外測試。
                let padded = (encode(items, depth), &["", "\n", "\r\n"][..]);
                for (data, tails) in [padded, (tight(items, depth), &["", "\n"])] {
                    for tail in tails {
                        let data = [data.as_slice(), tail.as_bytes()].concat();
                        assert!(
                            read(depth, &data) == expected,
                            "{kind} {name} {flag} {tail:?}"
                        );
                    }
                }
            }
        }
        // 資料截斷時兩種讀法都不完整，保留依填補讀到的曲面。
        let depth = Depth(16, 8, 2);
        let expected = read(depth, &encode(&joined[..2], depth)).0;
        let data = encode(&joined, depth);
        for cut in [1, 20] {
            let page = read(depth, &data[..data.len() - cut]);
            assert!(page == (expected.clone(), true), "{kind} {cut}");
        }
        let data = tight(&joined, depth);
        assert!(read(depth, &data[..data.len() - 1]).1, "{kind}");
        // 多出的資料也是不完整。
        let data = [encode(&joined, depth).as_slice(), &[0xff; 3]].concat();
        assert!(read(depth, &data).1, "{kind}");
        // 換行恰好補足長度時，兩種讀法都完整，視為有填補而沒有警告。
        let depth = Depth(16, 8, 2);
        let data = [tight(&joined, depth).as_slice(), b"\r\n"].concat();
        assert_eq!(data.len(), encode(&joined, depth).len());
        let expected = read(Depth(16, 8, 8), &encode(&joined, Depth(16, 8, 8)));
        let ambiguous = read(depth, &data);
        assert!(!ambiguous.1 && ambiguous.0 != expected.0, "{kind}");
        // 每個曲面多出 6 位元，兩個曲面時兩種讀法都剛好用完。
        let depth = Depth(16, 1, 2);
        let same = Depth(16, 1, 4);
        let data = encode(&apart[..2], depth);
        assert_eq!(data.len(), tight(&apart[..2], depth).len());
        let expected = read(same, &encode(&apart[..2], same));
        assert!(read(depth, &data) == expected && !expected.1, "{kind}");
    }
}

/// 資料不完整時畫出前面的部分並警告。
#[test]
fn damaged_meshes_keep_what_was_read() {
    let half = straight([[0., 0.], [0., 16.], [8., 16.], [8., 0.]]);
    let rest = straight([[8., 0.], [8., 16.], [16., 16.], [16., 0.]]);
    let red = [RED.as_slice(); 4];
    let items: [Item<'_>; 2] = [(Some(0), &half, &red), (Some(0), &rest, &red)];
    let whole = encode(&items, PLAIN);
    let check = |data: &[u8], partial: bool| {
        let shading = mesh(6, RGB, PLAIN, data);
        let warning = warned(&file(PAINT, shading.clone()));
        assert_eq!(warning.contains("漸層的資料不完整"), partial, "{warning}");
        let page = show(PAINT, shading);
        assert_eq!(at(&page, 3, 3), PURE_RED);
        at(&page, 12, 3)
    };
    assert_eq!(check(&whole, false), PURE_RED);
    // 結尾常見的換行不算損壞。
    assert_eq!(
        check(&[whole.as_slice(), b"\r\n"].concat(), false),
        PURE_RED
    );
    assert_eq!(check(&whole[..whole.len() - 1], true), [0; 4]);
    assert_eq!(check(&whole[..whole.len() / 2 + 5], true), [0; 4]);
    let mut broken = whole.clone();
    broken[whole.len() / 2] = 9;
    assert_eq!(check(&broken, true), [0; 4]);
    // 第一個曲面沒有可以沿用的邊，沒有任何完整的圖形。
    let mut orphan = whole;
    orphan[0] = 1;
    let warning = warned(&file(PAINT, mesh(6, RGB, PLAIN, &orphan)));
    assert!(warning.contains("運算子 sh"), "{warning}");
    // 三角形與格狀網格。
    let vertex = |edge: Option<u64>, x: f64, y: f64| -> Vec<u8> {
        encode(&[(edge, &[[x, y]], &[&RED])], PLAIN)
    };
    let triangle = [
        vertex(Some(0), 0., 0.),
        vertex(Some(0), 16., 0.),
        vertex(Some(0), 0., 16.),
    ]
    .concat();
    for tail in [vertex(Some(3), 9., 9.), vertex(Some(0), 9., 9.), vec![1; 4]] {
        let data = [triangle.clone(), tail].concat();
        let shading = mesh(4, RGB, PLAIN, &data);
        assert!(warned(&file(PAINT, shading.clone())).contains("漸層的資料不完整"));
        assert_eq!(at(&show(PAINT, shading), 2, 2), PURE_RED);
    }
    let lattice: Vec<u8> = [[0., 0.], [16., 0.], [0., 8.], [16., 8.], [0., 16.]]
        .iter()
        .flat_map(|[x, y]| vertex(None, *x, *y))
        .collect();
    let entries = format!("{RGB} /VerticesPerRow 2");
    let shading = mesh(5, &entries, PLAIN, &lattice);
    assert!(warned(&file(PAINT, shading.clone())).contains("漸層的資料不完整"));
    let page = show(PAINT, shading);
    assert_eq!((at(&page, 8, 4), at(&page, 8, 12)), (PURE_RED, [0; 4]));
    for columns in ["", "/VerticesPerRow 1", "/VerticesPerRow 999999999999"] {
        let shading = mesh(5, &format!("{RGB} {columns}"), PLAIN, &lattice);
        assert!(
            warned(&file(PAINT, shading)).contains("運算子 sh"),
            "{columns}"
        );
    }
}

/// 頂點數、曲面數與重疊的像素都有上限，沒有面積或極大的座標不影響其他內容。
#[test]
fn meshes_are_bounded() {
    let outcome = |bytes: &[u8]| {
        let cancel = AtomicBool::new(false);
        let mut doc = PdfDocument::open(bytes, Parsing::default(), &cancel).expect("PDF");
        doc.read_scene(0).map(drop).map_err(|error| error.code)
    };
    let tiny = Depth(1, 1, 2);
    let one = "/ColorSpace /DeviceGray /Decode [0 16 0 16 0 1]";
    let dots = mesh(4, one, tiny, &vec![0; (1 << 20) + 9]);
    assert_eq!(outcome(&file(PAINT, dots)), Err(Error::Limit));
    let lots = mesh(6, one, tiny, &vec![0; 4 * ((1 << 17) + 9)]);
    assert_eq!(outcome(&file(PAINT, lots)), Err(Error::Limit));
    // 依填補讀取時沒有超過，但剩下資料，改以沒有填補判斷時超過。
    let tight = mesh(
        6,
        one,
        tiny,
        &vec![0; (30 * ((1 << 17) + 9_usize)).div_ceil(8)],
    );
    assert_eq!(outcome(&file(PAINT, tight)), Err(Error::Limit));
    // 反覆塗滿整頁。
    let points = straight(SQUARE);
    let red = [RED.as_slice(); 4];
    let covering: Item<'_> = (Some(0), &points, &red);
    let data = encode(&vec![covering; 2000], Depth(8, 8, 8));
    let bytes = file(PAINT, mesh(6, RGB, Depth(8, 8, 8), &data));
    let limits = Limits {
        paint: 1 << 18,
        ..PRODUCT
    };
    let failed = opened(&bytes, 16, limits, &AtomicBool::new(false), |_| {});
    assert_eq!(failed.expect_err("超過工作量").0, Error::Limit);
    let failed = opened(&bytes, 16, PRODUCT, &AtomicBool::new(true), |_| {});
    assert_eq!(failed.expect_err("已取消").0, Error::Cancelled);
    // 極大的範圍與零面積。
    let data = encode(&[covering], PLAIN);
    let huge = format!("-1{0} 1{0}", "0".repeat(300));
    let ranges = [
        (huge.as_str(), false),
        ("5 5", false),
        ("-1000000 1000000", true),
    ];
    for (range, seen) in ranges {
        let entries = format!("/ColorSpace /DeviceRGB /Decode [{range} {range} 0 1 0 1 0 1]");
        let page = show(PAINT, mesh(6, &entries, PLAIN, &data)).expect("頁面");
        assert_eq!(page.iter().all(|pixel| pixel[3] > 0), seen, "{range}");
    }
}
