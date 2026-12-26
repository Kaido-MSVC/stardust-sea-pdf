//! 圖片的方向、取樣、遮罩與失敗處理。頁面為 16×16 pt，每點一像素。
use super::*;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

fn picture(width: usize, height: usize, entries: &str, data: &[u8]) -> Vec<u8> {
    let head = format!(
        "/Type /XObject /Subtype /Image /Width {width} /Height {height} \
         /BitsPerComponent 8 {entries}"
    );
    stream(&head, data)
}

fn rgb(width: usize, height: usize, extra: &str, pixels: &[[u8; 4]]) -> Vec<u8> {
    let data: Vec<u8> = pixels.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    picture(
        width,
        height,
        &format!("/ColorSpace /DeviceRGB {extra}"),
        &data,
    )
}

fn gray(width: usize, height: usize, extra: &str, data: &[u8]) -> Vec<u8> {
    picture(
        width,
        height,
        &format!("/ColorSpace /DeviceGray {extra}"),
        data,
    )
}

fn show(content: &str, objects: &[Vec<u8>]) -> Output {
    let bytes = document(content, 16., objects);
    opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), |_| {})
}

/// 上列為紅、綠，下列為藍、黑。
fn quarters() -> Vec<u8> {
    rgb(2, 2, "", &[RED, GREEN, BLUE, BLACK])
}

#[test]
fn rotation_mirror_and_shear_keep_the_orientation() {
    // 依序為左上、右上、左下、右下的取樣位置，由左下角起算。
    let corners = [(3, 12), (12, 12), (3, 3), (12, 3)];
    for (matrix, expected) in [
        ("16 0 0 16 0 0", [RED, GREEN, BLUE, BLACK]),
        ("-16 0 0 16 16 0", [GREEN, RED, BLACK, BLUE]),
        ("16 0 0 -16 0 16", [BLUE, BLACK, RED, GREEN]),
        // 逆時針轉 90 度與 180 度。
        ("0 16 -16 0 16 0", [GREEN, BLACK, RED, BLUE]),
        ("-16 0 0 -16 16 16", [BLACK, BLUE, GREEN, RED]),
    ] {
        let page = show(&format!("{matrix} cm /X0 Do"), &[quarters()]);
        assert_eq!(corners.map(|(x, y)| at(&page, x, y)), expected, "{matrix}");
    }
    // 斜切後左下角與右上角仍在原來的格內，平行四邊形之外沒有墨色。
    let page = show("8 0 8 16 0 0 cm /X0 Do", &[quarters()]);
    assert_eq!(
        [(2, 1), (13, 14), (1, 14), (14, 1)].map(|(x, y)| at(&page, x, y)),
        [BLUE, GREEN, [0; 4], [0; 4]]
    );
}

#[test]
fn shrinking_averages_the_covered_area() {
    // 三格縮成兩個像素，中間一格各占一半。
    let row = gray(3, 1, "", &[0, 90, 240]);
    let page = show("2 0 0 16 4 0 cm /X0 Do", &[row]);
    assert_eq!([4, 5].map(|x| at(&page, x, 8)[0]), [30, 190]);
    // 棋盤縮小後是均勻的灰，不產生摩爾紋。直放與轉 90 度相同。
    let checker: Vec<u8> = (0..64 * 64)
        .map(|i| if (i % 64 + i / 64) % 2 == 0 { 0 } else { 255 })
        .collect();
    let checker = [gray(64, 64, "", &checker)];
    for matrix in ["16 0 0 16 0 0", "0 16 -16 0 16 0"] {
        let page = show(&format!("{matrix} cm /X0 Do"), &checker).expect("頁面");
        assert!(page.iter().all(|&p| p == [128, 128, 128, 255]), "{matrix}");
    }
    // 斜放的漸層取平均後，等於像素中心的值。
    let ramp: Vec<u8> = (0..64 * 64)
        .map(|i| u8::try_from(i % 64 * 4).expect("灰階"))
        .collect();
    let (sin, cos) = 0.4_f64.sin_cos();
    let content = format!(
        "{} {} {} {} 4 1 cm /X0 Do",
        10. * cos,
        10. * sin,
        -10. * sin,
        10. * cos
    );
    let page = show(&content, &[gray(64, 64, "", &ramp)]);
    for (x, y) in [(5_u8, 5_u8), (7, 7), (9, 6), (6, 9)] {
        let (dx, dy) = (f64::from(x) + 0.5 - 4., f64::from(y) + 0.5 - 1.);
        let u = (dx * cos + dy * sin) / 10.;
        let expected = 4. * (64. * u - 0.5);
        let [value, .., alpha] = at(&page, x.into(), y.into());
        assert_eq!(alpha, 255);
        assert!((f64::from(value) - expected).abs() < 2., "{x},{y}");
    }
}

#[test]
fn enlarging_follows_the_interpolate_flag() {
    let levels = |extra: &str| {
        let page = show("16 0 0 16 0 0 cm /X0 Do", &[gray(2, 1, extra, &[40, 200])]);
        (0..16).map(|x| at(&page, x, 8)[0]).collect::<Vec<_>>()
    };
    let sharp: Vec<_> = (0..16).map(|x| if x < 8 { 40 } else { 200 }).collect();
    assert_eq!(levels(""), sharp);
    assert_eq!(levels("/Interpolate false"), sharp);
    let smooth = levels("/Interpolate true");
    // 兩端半格維持原值，中間單調變化。
    assert_eq!(
        (smooth[3], smooth[7], smooth[8], smooth[12]),
        (40, 110, 130, 200)
    );
    assert!(smooth.windows(2).all(|pair| pair[0] <= pair[1]));
    // 等比例放置時逐像素照抄。
    let data: Vec<u8> = (0..=255).collect();
    let page = show("16 0 0 16 0 0 cm /X0 Do", &[gray(16, 16, "", &data)]).expect("頁面");
    assert!(page.iter().zip(data).all(|(p, v)| *p == [v, v, v, 255]));
}

/// 透明處的顏色是黑色。任何取樣方式都不能讓它滲進可見的像素。
#[test]
fn transparent_texels_do_not_darken_the_edge() {
    let side = 24;
    let red = |x: usize, y: usize| (x + y) % 9 < 4;
    let color: Vec<_> = (0..side * side)
        .map(|i| if red(i % side, i / side) { RED } else { BLACK })
        .collect();
    let mask: Vec<u8> = (0..side * side)
        .map(|i| if red(i % side, i / side) { 255 } else { 0 })
        .collect();
    for smooth in ["", "/Interpolate true"] {
        let objects = [
            rgb(side, side, &format!("/SMask 9 0 R {smooth}"), &color),
            gray(side, side, smooth, &mask),
        ];
        for (kind, matrix) in [
            ("縮小", "9.3 0 0 7.7 2.1 3.2"),
            ("直角旋轉縮小", "0 9.3 -7.7 0 12.1 3.2"),
            ("斜置縮小", "9 3 -3 9 4.1 1.3"),
            ("放大", "70 0 0 70 -20 -20"),
            ("斜置放大", "60 25 -25 60 -10 -30"),
        ] {
            let page = show(&format!("{matrix} cm /X0 Do"), &objects).expect("頁面");
            let blended = page.iter().any(|p| (1..255).contains(&p[3]));
            assert!(blended || kind.ends_with("放大"), "{kind}");
            for pixel in &page {
                assert!(
                    pixel[3] == 0 || (pixel[0] >= 254 && pixel[1..3] == [0, 0]),
                    "{kind} {smooth}：{pixel:?}"
                );
            }
        }
    }
}

#[test]
fn masks_of_another_size_stay_aligned() {
    // 圖片 6×6，遮罩 2×2，只有左上與右下可見。
    let color = [[10, 200, 30, 255]; 36];
    for (extra, mask) in [
        ("/SMask 9 0 R", gray(2, 2, "", &[255, 0, 0, 255])),
        // 明確遮罩的 0 表示要畫。
        (
            "/Mask 9 0 R",
            stream(
                "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ImageMask true",
                &[0b0100_0000, 0b1000_0000],
            ),
        ),
    ] {
        // 圖片縮小而遮罩放大，兩者使用不同的取樣方式。
        let page = show("4 0 0 4 6 6 cm /X0 Do", &[rgb(6, 6, extra, &color), mask]);
        for y in 6..10 {
            for x in 6..10 {
                let shown = (x < 8) == (y >= 8);
                let expected = if shown { color[0] } else { [0; 4] };
                assert_eq!(at(&page, x, y), expected, "{extra} {x},{y}");
            }
        }
    }
    // 遮罩比圖片細緻時，平均值來自實際可見的比例。
    let fine = gray(4, 1, "", &[255, 0, 0, 0]);
    let page = show(
        "1 0 0 1 5 5 cm /X0 Do",
        &[rgb(1, 1, "/SMask 9 0 R", &[RED]), fine],
    );
    assert_eq!(at(&page, 5, 5), [255, 0, 0, 64]);
}

/// 一張格點縮小、另一張放大且平滑時，縮小的仍取平均，放大的仍平緩變化。
#[test]
fn averaging_and_smoothing_combine() {
    let side = 64;
    let checker: Vec<u8> = (0..side * side)
        .map(|i| {
            if (i % side + i / side) % 2 == 0 {
                0
            } else {
                200
            }
        })
        .collect();
    let smooth = "/Interpolate true";
    let ramp = |entries: &str| gray(2, 1, entries, &[0, 240]);
    // 同一個漸層，直放與斜放一個極小的角度走同一條路徑。
    for matrix in ["16 0 0 16 0 0", "16 .01 -.01 16 0 0"] {
        let content = format!("{matrix} cm /X0 Do");
        // 縮小的圖片配放大的遮罩：顏色是平均灰，透明度平緩上升。
        let mask = "/SMask 9 0 R";
        let page = show(&content, &[gray(side, side, mask, &checker), ramp(smooth)]);
        let row: Vec<_> = (0..16).map(|x| at(&page, x, 8)).collect();
        for (x, pixel) in row.iter().enumerate().skip(5) {
            // 透明度低時，還原顏色的捨入誤差較大。
            assert!(pixel[0].abs_diff(100) <= 3, "{matrix} {x} {pixel:?}");
        }
        assert!(row[..15].windows(2).all(|p| p[0][3] <= p[1][3]), "{matrix}");
        assert!(
            row[8][3].abs_diff(135) <= 1 && row[14][3] >= 239,
            "{matrix}"
        );
        // 放大的圖片配縮小的遮罩：顏色平緩上升，透明度是平均值。
        let entries = format!("{mask} {smooth}");
        let page = show(&content, &[ramp(&entries), gray(side, side, "", &checker)]);
        for x in 1..15 {
            let pixel = at(&page, x, 8);
            let expected = (30 * i32::try_from(x).expect("座標") - 105).clamp(0, 240);
            assert!(
                (i32::from(pixel[0]) - expected).abs() <= 2,
                "{matrix} {x} {pixel:?}"
            );
            assert!(pixel[3].abs_diff(100) <= 1, "{matrix} {x} {pixel:?}");
        }
    }
}

#[test]
fn keys_stencils_and_graphics_state() {
    let keyed = rgb(2, 1, "/Mask [0 0 255 255 0 0]", &[RED, GREEN]);
    let page = show("16 0 0 16 0 0 cm /X0 Do", &[keyed]);
    assert_eq!([3, 12].map(|x| at(&page, x, 8)), [RED, [0; 4]]);
    let stencil = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ImageMask true",
        &[0b0100_0000],
    );
    let page = show("/H gs 0 0 1 rg 16 0 0 16 0 0 cm /X0 Do", &[stencil]);
    assert_eq!([3, 12].map(|x| at(&page, x, 8)), [[0, 0, 255, 128], [0; 4]]);
    // Multiply 與透明度沿用填色的語意。
    let color = [rgb(1, 1, "", &[[128, 255, 255, 255]])];
    let page = show(
        "1 .8 0 rg 0 0 8 16 re f /M gs 12 0 0 16 4 0 cm /X0 Do",
        &color,
    );
    assert_eq!(
        [2, 6, 12].map(|x| at(&page, x, 8)),
        [[255, 204, 0, 255], [128, 204, 0, 255], [128, 255, 255, 255]]
    );
    // 裁切與未對齊的邊緣都以覆蓋面積混合。
    let page = show(
        "0 0 m 16 0 l 0 16 l h W n 10 0 0 10 .25 0 cm /X0 Do",
        &[rgb(1, 1, "", &[RED])],
    );
    assert_eq!(
        [(0, 3), (4, 4), (8, 7), (9, 9), (12, 1)].map(|(x, y)| at(&page, x, y)[3]),
        [191, 255, 128, 0, 0]
    );
}

#[test]
fn repeated_placements_share_pixels() {
    let content = "q 4 0 0 4 0 0 cm /X0 Do Q q 0 8 -8 0 16 8 cm /X0 Do Q";
    let bytes = document(content, 16., &[quarters()]);
    let check = |scene: &mut Scene| {
        let [Event::Image(a), Event::Image(b)] = &scene.events[..] else {
            panic!("應有兩次放置");
        };
        assert!(Rc::ptr_eq(&a.asset, &b.asset));
    };
    let page = opened(&bytes, 16, PRODUCT, &AtomicBool::new(false), check);
    assert_eq!([(1, 3), (10, 9)].map(|(x, y)| at(&page, x, y)), [RED, RED]);
}

#[test]
fn undrawable_images_are_skipped() {
    let bytes = document("0 0 4 4 re f 16 0 0 16 0 0 cm /X0 Do", 16., &[quarters()]);
    let run = |limits, stop, edit: &dyn Fn(&mut Matrix)| {
        opened(&bytes, 16, limits, &AtomicBool::new(stop), |scene| {
            if let Some(Event::Image(image)) = scene.events.last_mut() {
                edit(&mut image.transform);
            }
        })
    };
    assert!(run(PRODUCT, false, &|_| {}).is_ok());
    let stopped = run(PRODUCT, true, &|_| {});
    assert_eq!(stopped.map_err(|e| e.0), Err(Error::Cancelled));
    let paint = Limits {
        paint: 400,
        ..PRODUCT
    };
    assert_eq!(run(paint, false, &|_| {}), Err((Error::Limit, Some(1))));
    let refused = draw("0 0 4 4 re f");
    for bad in [f64::NAN, f64::INFINITY, 1e300] {
        for index in 0..6 {
            assert_eq!(
                run(PRODUCT, false, &|m| m.0[index] = bad),
                refused,
                "{index}"
            );
        }
    }
    // 沒有面積的放置無法反推圖片座標。
    assert_eq!(run(PRODUCT, false, &|m| m.0 = [0.; 6]), refused);
    assert_eq!(
        run(PRODUCT, false, &|m| m.0 = [4., 4., 4., 4., 0., 0.]),
        refused
    );
    // 極小但有面積的斜置圖片仍可完成。
    let tiny = run(PRODUCT, false, &|m| {
        m.0 = [1e-3, 1e-3, -1e-3, 1e-3, 8.5, 8.5];
    });
    assert!(tiny.is_ok());
}

/// `ICCBased` 只看通道數。CMYK 沿用向量色彩的簡單公式。
#[test]
fn icc_and_cmyk_follow_the_device_formulas() {
    let ink = [40, 200, 0, 30];
    let expected = [185, 25, 225, 255];
    let four = stream("/N 4 /Alternate /DeviceCMYK", &[0; 16]);
    let three = stream(
        "/N 3 /Alternate [/CalRGB << /WhitePoint [1 1 1] >>] /Range [0 1 0 1 0 1]",
        &[0; 16],
    );
    let one = stream("/N 1", &[0; 16]);
    let icc = "[/ICCBased 9 0 R]";
    let palette = "<00000000 28C8001E>";
    let raw = ink.to_vec();
    for (space, data, extra, wanted) in [
        ("/DeviceCMYK".to_owned(), raw.clone(), &four, expected),
        (icc.to_owned(), raw, &four, expected),
        (icc.to_owned(), vec![9, 80, 170], &three, [9, 80, 170, 255]),
        (icc.to_owned(), vec![77], &one, [77, 77, 77, 255]),
        (
            format!("[/Indexed /DeviceCMYK 1 {palette}]"),
            vec![1],
            &four,
            expected,
        ),
        (
            format!("[/Indexed {icc} 1 {palette}]"),
            vec![1],
            &four,
            expected,
        ),
    ] {
        let image = picture(1, 1, &format!("/ColorSpace {space}"), &data);
        let page = show("16 0 0 16 0 0 cm /X0 Do", &[image, extra.clone()]);
        assert_eq!(at(&page, 8, 8), wanted, "{space}");
    }
    // 向量與圖片得到相同的顏色。
    let page = show(
        ".15686275 .78431373 0 .11764706 k 0 0 16 16 re f",
        &[quarters()],
    );
    assert_eq!(at(&page, 8, 8), expected);
    // 反相的 `Decode` 逐通道作用。
    let inverted = ink.map(|v: u8| 255 - v);
    let image = picture(
        1,
        1,
        "/ColorSpace /DeviceCMYK /Decode [1 0 1 0 1 0 1 0]",
        &inverted,
    );
    let page = show("16 0 0 16 0 0 cm /X0 Do", &[image]);
    assert_eq!(at(&page, 8, 8), expected);
}

/// 切成多條的全黑圖不留接縫，外框仍依覆蓋面積混合。
#[test]
fn strips_share_their_edges() {
    let black = || gray(1, 1, "", &[0]);
    let alpha = |page: &Output, x: usize, y: usize| at(page, x, y)[3];
    let place = |matrices: &[&str]| {
        let tiles: Vec<_> = matrices
            .iter()
            .map(|m| format!("q {m} cm /X0 Do Q\n"))
            .collect();
        tiles.concat()
    };
    // 橫條、直條，以及轉 90 度的橫條。單位是 pt，等於像素。
    let rows = place(&[
        "12 0 0 3.3 2.4 9",
        "12 0 0 3.3 2.4 5.7",
        "12 0 0 3.3 2.4 2.4",
    ]);
    let columns = place(&[
        "3.3 0 0 12 2.4 2.4",
        "3.3 0 0 12 5.7 2.4",
        "3.3 0 0 12 9 2.4",
    ]);
    let turned = place(&[
        "0 12 -3.3 0 5.7 2.4",
        "0 12 -3.3 0 9 2.4",
        "0 12 -3.3 0 12.3 2.4",
    ]);
    for (kind, content, vertical) in [
        ("橫條", &rows, true),
        ("直條", &columns, false),
        ("轉向", &turned, false),
    ] {
        let page = show(content, &[black()]);
        for i in 3..12 {
            let (x, y) = if vertical { (8, i) } else { (i, 8) };
            assert_eq!(alpha(&page, x, y), 255, "{kind} {i}");
        }
        // 起點在 2.4，覆蓋 0.6。
        let (x, y) = if vertical { (8, 2) } else { (2, 8) };
        assert_eq!(alpha(&page, x, y), 153, "{kind}");
    }
    // 裁切與圖片同框時，裁切邊也要對齊。
    let clipped = [9., 5.7, 2.4]
        .map(|y| format!("q 2.4 {y} 12 3.3 re W n 12 0 0 3.3 2.4 {y} cm /X0 Do Q\n"))
        .concat();
    let page = show(&clipped, &[black()]);
    for y in 3..12 {
        assert_eq!(alpha(&page, 8, y), 255, "裁切 {y}");
    }
    // 比一個像素還薄的條仍然補滿。
    let thin: Vec<_> = (0..30)
        .map(|i| format!("q 12 0 0 .3 2 {} cm /X0 Do Q\n", 3. + 0.3 * f64::from(i)))
        .collect();
    let thin = thin.concat();
    let page = show(&thin, &[black()]);
    for y in 3..12 {
        assert_eq!(alpha(&page, 8, y), 255, "薄條 {y}");
    }
}

/// 不符合條件的相鄰圖片維持各自的覆蓋面積。
#[test]
fn unrelated_neighbours_keep_their_edges() {
    let black = || gray(1, 1, "", &[0]);
    let upper = "q 12 0 0 3.5 2 8.5 cm /X0 Do Q";
    let seam = |content: &str, objects: &[Vec<u8>]| at(&show(content, objects), 8, 8)[3];
    let joined = format!("{upper} q 12 0 0 3.5 2 5 cm /X0 Do Q");
    assert_eq!(seam(&joined, &[black()]), 255);
    for (kind, content) in [
        ("半透明", format!("/H gs {joined}")),
        ("寬度不同", format!("{upper} q 11 0 0 3.5 2 5 cm /X0 Do Q")),
        ("有間隙", format!("{upper} q 12 0 0 3.4 2 5 cm /X0 Do Q")),
        ("斜置", format!("{upper} q 12 .3 0 3.5 2 5 cm /X0 Do Q")),
        (
            "不相鄰",
            format!("{upper} 0 0 1 1 re f q 12 0 0 3.5 2 5 cm /X0 Do Q"),
        ),
    ] {
        assert!(seam(&content, &[black()]) < 255, "{kind}");
    }
    let masked = [gray(1, 1, "/SMask 9 0 R", &[0]), gray(1, 1, "", &[255])];
    assert!(seam(&joined, &masked).abs_diff(191) <= 1);
}

/// 無法解碼的圖片以透明的空白保留位置，並附上警告。
#[test]
fn unsupported_kinds_keep_a_blank_place() {
    let icc = "[/ICCBased 9 0 R]";
    let plain = "/N 3";
    let range = "/N 3 /Range [0 100 -128 127 -128 127]";
    for (space, extra, profile, expected) in [
        // 分色的換算函式缺少定義域。
        ("[/Separation /Spot /DeviceGray 9 0 R]", "", plain, ""),
        ("/DeviceGray", "/Filter /JPXDecode", plain, ""),
        (icc, "", "/N 2", "："),
        (icc, "", "", ""),
        (icc, "", "/N 3 /Alternate /DeviceCMYK", ""),
        (icc, "", "/N 4 /Alternate /DeviceRGB", ""),
        (icc, "", range, "："),
    ] {
        let image = picture(1, 1, &format!("/ColorSpace {space} {extra}"), &[0; 4]);
        let objects = [image, stream(profile, &[0; 16])];
        let content = "16 0 0 16 0 0 cm /X0 Do";
        let warning = warned(&document(content, 16., &objects));
        assert!(
            warning.starts_with("1 張圖片無法解碼") && warning.contains(expected),
            "{space} {extra} {profile}：{warning}"
        );
        assert_eq!(at(&show(content, &objects), 8, 8), [0; 4]);
    }
}

/// JPEG 2000 以檔內的尺寸為準，色彩與透明度依字典的指定。
#[test]
fn jpeg_2000_images_follow_the_dictionary() {
    const RGB: &[u8] = include_bytes!("../../../../tests/fixtures/jpx/page-rgb.jp2");
    const OPACITY: &[u8] = include_bytes!("../../../../tests/fixtures/jpx/page-opacity.jp2");
    const HALF: &[u8] = include_bytes!("../../../../tests/fixtures/jpx/page-half.jp2");
    const INDEX: &[u8] = include_bytes!("../../../../tests/fixtures/jpx/page-index.j2k");
    let none = [0; 4];
    let white = [255; 4];
    let all = [RED, GREEN, BLUE, BLACK];
    let left = [RED, none, BLUE, none];
    let jpx = |entries: &str, data: &[u8]| {
        let head = format!("/Type /XObject /Subtype /Image {entries}");
        stream(&head, data)
    };
    let digits = RGB.iter().flat_map(|byte| [byte >> 4, byte & 15]);
    let hex: Vec<u8> = digits
        .map(|digit| b"0123456789ABCDEF"[usize::from(digit)])
        .collect();
    let palette = "/ColorSpace [/Indexed /DeviceRGB 3 <FF000000FF000000FF000000>]";
    let plain = "/Filter /JPXDecode";
    for (entries, data, expected) in [
        // 沒有尺寸、位元數與色彩空間。
        (plain.to_owned(), RGB, all),
        (
            format!("{plain} /Width 3 /Height 900 /ColorSpace /DeviceRGB"),
            RGB,
            all,
        ),
        (
            format!("{plain} /ColorSpace /DeviceRGB /Decode [1 0 1 0 1 0]"),
            RGB,
            [
                [0, 255, 255, 255],
                [255, 0, 255, 255],
                [255, 255, 0, 255],
                white,
            ],
        ),
        (
            "/Filter [/ASCIIHexDecode /JPXDecode] /DecodeParms [null null]".to_owned(),
            &hex,
            all,
        ),
        (format!("{plain} {palette}"), INDEX, all),
        (
            format!("{plain} /Mask [0 0 0 0 0 0]"),
            RGB,
            [RED, GREEN, BLUE, none],
        ),
        // 檔內的不透明度只在 `SMaskInData` 指定時採用，`SMask` 優先。
        (plain.to_owned(), OPACITY, all),
        (format!("{plain} /SMaskInData 1"), OPACITY, left),
        (format!("{plain} /SMaskInData 2"), OPACITY, left),
        (format!("{plain} /SMask 9 0 R"), RGB, left),
        (
            format!("{plain} /SMaskInData 1 /SMask 9 0 R"),
            OPACITY,
            left,
        ),
    ] {
        let mask = format!("{plain} /ColorSpace /DeviceGray");
        let objects = [jpx(&entries, data), jpx(&mask, HALF)];
        let page = show("16 0 0 16 0 0 cm /X0 Do", &objects);
        let corners = [(3, 12), (12, 12), (3, 3), (12, 3)];
        assert_eq!(corners.map(|(x, y)| at(&page, x, y)), expected, "{entries}");
    }
    let stencil = jpx("/Filter /JPXDecode /ImageMask true", HALF);
    let warning = warned(&document("16 0 0 16 0 0 cm /X0 Do", 16., &[stencil]));
    assert!(warning.contains("JPEG 2000 的模板遮罩"), "{warning}");
}

/// JBIG2 以 1 為黑色，濾鏡輸出則以 0 為黑色，之後再套用 `Decode` 與遮罩。
#[test]
fn jbig2_images_use_shared_segments_and_the_pdf_polarity() {
    const DATA: &[u8] = include_bytes!("../../../../tests/fixtures/jbig2/text-small.jb2");
    const GLOBALS: &[u8] = include_bytes!("../../../../tests/fixtures/jbig2/text-small.globals");
    const EXPECTED: &[u8] = include_bytes!("../../../../tests/fixtures/jbig2/text-small.pbm");
    let rows = &EXPECTED[EXPECTED.len() - 32..];
    let is_black = |x: usize, y: usize| rows[(15 - y) * 2 + x / 8] >> (7 - x % 8) & 1 == 1;
    let filter = "/Filter /JBIG2Decode /DecodeParms << /JBIG2Globals 9 0 R >>";
    let white = [255; 4];
    for (entries, dark, light) in [
        ("/ColorSpace /DeviceGray", BLACK, white),
        ("/ColorSpace /DeviceGray /Decode [1 0]", white, BLACK),
        (
            "/ColorSpace [/Indexed /DeviceRGB 1 <FF00000000FF>]",
            RED,
            BLUE,
        ),
        ("/ImageMask true", GREEN, [0; 4]),
        ("/ImageMask true /Decode [1 0]", [0; 4], GREEN),
    ] {
        let head = format!(
            "/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 1 \
             {entries} {filter}"
        );
        let objects = [stream(&head, DATA), stream("", GLOBALS)];
        let page = show("0 1 0 rg 16 0 0 16 0 0 cm /X0 Do", &objects);
        for y in 0..16 {
            for x in 0..16 {
                let expected = if is_black(x, y) { dark } else { light };
                assert_eq!(at(&page, x, y), expected, "{entries} {x},{y}");
            }
        }
    }
    // 缺少共用區段時，文字區域無法解出。
    let head = "/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 1 \
                /ColorSpace /DeviceGray /Filter /JBIG2Decode \
                /DecodeParms << /JBIG2Globals 99 0 R >>";
    let warning = warned(&document(
        "16 0 0 16 0 0 cm /X0 Do",
        16.,
        &[stream(head, DATA)],
    ));
    assert!(warning.starts_with("1 張圖片無法解碼"), "{warning}");
}
