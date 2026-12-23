//! 端點、虛線與退化線段。多數案例以解析面積核對。
use std::f64::consts::PI;

use super::*;

fn capped(width: f64, cap: Cap, join: Join) -> Pen {
    Pen {
        cap,
        ..pen(width, join, 10.)
    }
}

fn dashed(path: &[PathSegment], pen: Pen, lengths: &[f64], phase: f64) -> Image {
    let dash = Dash {
        lengths,
        phase,
        measure: ID,
    };
    draw(VIEW, |raster| {
        raster.layer(NonZero)?;
        outline(raster, pen, dash, path)
    })
    .expect("虛線")
}

/// 圓以內接多邊形逼近，每個圓的面積約少 0.03。
fn close(image: &Image, area: f64) {
    let ink = total(image);
    assert!((ink - area).abs() < 0.15, "面積 {ink}，應為 {area}");
}

const FLAT: [PathSegment; 2] = [Move([6., 16.]), Line([26., 16.])];

#[test]
fn caps_extend_open_ends_only() {
    for (cap, extra) in [(Cap::Butt, 0.), (Cap::Square, 16.), (Cap::Round, 4. * PI)] {
        let image = stroked(&FLAT, capped(4., cap, Join::Miter));
        close(&image, 80. + extra);
        // 斜線與曲線的端點沿切線方向延伸，面積相同。
        let slant = [Move([8., 10.]), Line([20., 26.])];
        close(&stroked(&slant, capped(4., cap, Join::Miter)), 80. + extra);
        // 閉合路徑沒有端點。
        let frame = stroked(&square(8., 8., 24., 24.), capped(4., cap, Join::Miter));
        close(&frame, 256.);
    }
    let square = stroked(&FLAT, capped(4., Cap::Square, Join::Miter));
    assert_eq!([3, 4, 27, 28].map(|x| square[16][x]), [0, 255, 255, 0]);
    // 曲線的端點依端點切線定向。此曲線兩端都是鉛直方向。
    let arch = [Move([8., 20.]), Cubic([[8., 6.], [24., 6.], [24., 20.]])];
    let [butt, square] =
        [Cap::Butt, Cap::Square].map(|cap| stroked(&arch, capped(4., cap, Join::Miter)));
    close(&square, total(&butt) + 16.);
    assert_eq!([21, 22].map(|y| square[y][8]), [255, 0]);
}

#[test]
fn degenerate_subpaths_paint_only_round_dots() {
    let point = [Move([16., 16.]), Line([16., 16.])];
    let closed = [Move([16., 16.]), Close];
    let curve = [Move([16., 16.]), Cubic([[16., 16.]; 3])];
    for path in [&point[..], &closed, &curve] {
        close(
            &stroked(path, capped(8., Cap::Round, Join::Miter)),
            16. * PI,
        );
        for cap in [Cap::Butt, Cap::Square] {
            close(&stroked(path, capped(8., cap, Join::Round)), 0.);
        }
    }
    // 只有 `Move` 的子路徑沒有墨色，也不影響後面的子路徑。
    let alone = [Move([4., 4.]), Move([6., 16.]), Line([26., 16.])];
    let round = capped(4., Cap::Round, Join::Miter);
    assert_eq!(stroked(&alone, round), stroked(&FLAT, round));
}

#[test]
fn exact_reversal_gets_a_round_join() {
    let path = [Move([6., 16.]), Line([26., 16.]), Line([10., 16.])];
    close(&stroked(&path, capped(4., Cap::Butt, Join::Miter)), 80.);
    close(&stroked(&path, capped(4., Cap::Butt, Join::Bevel)), 80.);
    let round = stroked(&path, capped(4., Cap::Butt, Join::Round));
    close(&round, 80. + 2. * PI);
    assert!(round[16][26] == 255 && round[16][5] == 0);
}

#[test]
fn dash_pattern_and_phase() {
    let butt = capped(2., Cap::Butt, Join::Miter);
    let row = |lengths: &[f64], phase| {
        let image = dashed(&FLAT, butt, lengths, phase);
        assert_eq!(image[15], image[16]);
        let ink: Vec<_> = (6..26).map(|x| u8::from(image[16][x] == 255)).collect();
        // 分界都在整數像素上，不應有半透明像素。
        assert!(image[16].iter().all(|&a| a == 0 || a == 255));
        ink.iter().map(ToString::to_string).collect::<String>()
    };
    assert_eq!(row(&[3., 2.], 0.), "11100111001110011100");
    assert_eq!(row(&[3., 2.], 4.), "01110011100111001110");
    // 相位超過一個週期時取餘數。
    assert_eq!(row(&[3., 2.], 4004.), row(&[3., 2.], 4.));
    // 奇數個間隔時，實段與空段交替。
    assert_eq!(row(&[3.], 0.), "11100011100011100011");
    assert_eq!(row(&[1., 2., 3.], 0.), "10011101100010011101");
    assert_eq!(row(&[1., 2., 3.], 7.), "11000100111011000100");
    // 實段長於路徑。
    assert_eq!(row(&[50., 1.], 0.), "1".repeat(20));
    assert_eq!(row(&[1., 50.], 1.), "0".repeat(20));
}

#[test]
fn every_dash_is_capped_and_turns_corners() {
    let round = capped(2., Cap::Round, Join::Miter);
    // 三段長 4、間隔 4，每段兩個半圓。
    close(&dashed(&FLAT, round, &[4., 4.], 0.), 3. * (8. + PI));
    // 實段跨過轉角時保留接角，不是兩個端點。
    let corner = [Move([8., 8.]), Line([24., 8.]), Line([24., 24.])];
    let butt = capped(4., Cap::Butt, Join::Miter);
    let image = dashed(&corner, butt, &[8., 8., 16.], 24.);
    // 相位 24 落在週期 64 的第三間隔，前 8 是實段，再空 8、實 8、空 16。
    close(&image, 32. + 32.);
    let image = dashed(&corner, butt, &[8., 4.], 0.);
    // 實段位於 0–8、12–20、24–32。第二段跨過 16 處的轉角，外側多一個 2×2 方塊、
    // 內側重疊一個 2×2 方塊。
    close(&image, 96.);
    assert_eq!(image[6][25], 255, "轉角外側");
    // 分界恰在轉角時，後一段沿新的方向開始。
    let image = dashed(&corner, butt, &[8., 8.], 0.);
    close(&image, 64.);
    assert_eq!((image[9][23], image[7][23], image[9][21]), (255, 0, 0));
}

#[test]
fn zero_length_dashes_follow_the_path_direction() {
    let dots =
        |cap, path: &[PathSegment]| dashed(path, capped(4., cap, Join::Miter), &[0., 8.], 0.);
    // 圓點位於 0、8、16。
    close(&dots(Cap::Round, &FLAT), 3. * 4. * PI);
    close(&dots(Cap::Square, &FLAT), 3. * 16.);
    close(&dots(Cap::Butt, &FLAT), 0.);
    assert_eq!(
        [3, 4, 7, 8].map(|x| dots(Cap::Square, &FLAT)[16][x]),
        [0, 255, 255, 0]
    );
    // 斜線上的方點隨路徑旋轉，頂點因此超出軸對齊方塊。
    let slant = dots(Cap::Square, &[Move([10., 10.]), Line([14., 14.])]);
    close(&slant, 16.);
    assert!(slant[10][7] > 40 && slant[8][8] < 128);
    // 曲線上的圓點不受切線影響，全部位於曲線上。
    let arch = [Move([6., 24.]), Cubic([[6., 4.], [26., 4.], [26., 24.]])];
    let count = total(&dots(Cap::Round, &arch)) / (4. * PI);
    assert!(
        (count - count.round()).abs() < 0.03 && count > 4.,
        "{count}"
    );
}

#[test]
fn closed_dashes_join_across_the_start() {
    let path = square(8., 8., 24., 24.);
    let butt = capped(4., Cap::Butt, Join::Miter);
    // 周長 64。相位 4 使起點與終點都在實段內，左上角應是完整的接角。
    let joined = dashed(&path, butt, &[8., 8.], 4.);
    assert_eq!(joined[6][6], 255);
    close(&joined, 4. * 32.);
    // 相位 0 時實段由起點開始，終點在空段，左上角外側保持空白。
    let apart = dashed(&path, butt, &[8., 8.], 0.);
    assert_eq!((apart[6][6], apart[6][9]), (0, 255));
    close(&apart, 4. * 32.);
    // 端點只出現在樣式的分界，接起來的地方沒有端點。
    let round = dashed(&path, capped(4., Cap::Round, Join::Miter), &[8., 8.], 4.);
    close(&round, 4. * (32. + 4. * PI));
    // 樣式涵蓋整個周長時與實線相同。
    let solid = stroked(&path, capped(4., Cap::Round, Join::Miter));
    assert_eq!(
        dashed(&path, capped(4., Cap::Round, Join::Miter), &[90., 1.], 0.),
        solid
    );
    // 每個子路徑重新開始樣式。
    let twice = [&FLAT[..], &[Move([6., 24.]), Line([26., 24.])]].concat();
    let image = dashed(&twice, capped(2., Cap::Butt, Join::Miter), &[3., 4.], 0.);
    assert_eq!(image[16], image[24]);
}

/// 虛線與空段互補，合起來是整條曲線。
#[test]
fn curved_dashes_cover_the_solid_stroke() {
    let path = [Move([4., 24.]), Cubic([[12., -4.], [20., 36.], [28., 8.]])];
    let butt = capped(3., Cap::Butt, Join::Round);
    let (on, off) = (
        dashed(&path, butt, &[2.5, 1.5], 0.),
        dashed(&path, butt, &[1.5, 2.5], 1.5),
    );
    let solid = total(&stroked(&path, butt));
    // 彎曲處相鄰兩段的內側略有重疊，分界上的像素也各自捨入。
    let sum = total(&on) + total(&off);
    assert!((sum - solid).abs() < 0.5, "{sum} {solid}");
    // 實段占全長的 2.5 / 4，由中心線長度與線寬核對。
    let ratio = total(&on) / sum;
    assert!((ratio - 0.625).abs() < 0.03, "{ratio}");
}

#[test]
fn hostile_dashes_are_refused() {
    let run = |lengths: &[f64], phase, stop, path: &[PathSegment]| {
        let (pool, cancel) = (BufferPool::new(1 << 26), AtomicBool::new(stop));
        let mut raster = Raster::new(&pool, Meter::new(1 << 24, 1 << 24, &cancel), 1 << 12);
        let dash = Dash {
            lengths,
            phase,
            measure: ID,
        };
        raster.layer(NonZero)?;
        outline(&mut raster, capped(1., Cap::Round, Join::Round), dash, path)
    };
    let slant = [Move([0., 0.]), Line([1e5, 3e4])];
    // 極短間隔配長路徑，由邊數或工作量上限拒絕。
    for tiny in [1e-3, 1e-9, 1e-300] {
        assert_eq!(run(&[tiny], 0., false, &slant), Err(Error::Limit), "{tiny}");
        assert_eq!(run(&[0., tiny], 0., false, &slant), Err(Error::Limit));
    }
    assert_eq!(run(&[1e-3], 0., true, &slant), Err(Error::Cancelled));
    for (lengths, phase) in [
        (&[0., 0.][..], 0.),
        (&[f64::NAN], 0.),
        (&[f64::INFINITY], 0.),
        (&[f64::MAX, f64::MAX], 0.),
        (&[-1., 2.], 0.),
        (&[1.], f64::NAN),
        (&[1.], f64::INFINITY),
    ] {
        let result = run(lengths, phase, false, &FLAT);
        assert_eq!(result, Err(Error::InvalidGeometry), "{lengths:?} {phase}");
    }
}
