//! 超過工作量上限後改用的取樣，契約見 ADR-038。
use super::*;

/// 單一水平邊至多差 4 階，同一像素有數條邊時會累加。
const SLACK: u8 = 6;

/// 依序以精確面積與取樣畫出同一個圖形。精確面積超過上限時沒有比較對象。
fn both(window: Window, build: impl Fn(&mut Raster<'_>) -> Result<()>) -> Option<[Image; 2]> {
    let exact = match draw(window, &build) {
        Err(Error::Limit) => return None,
        result => result.expect("精確面積"),
    };
    let sampled = draw(window, |raster| {
        raster.meter.sample();
        build(raster)
    });
    Some([exact, sampled.expect("取樣")])
}

fn farthest(pair: Option<&[Image; 2]>) -> Option<u8> {
    let [a, b] = pair?;
    let pairs = a.as_flattened().iter().zip(b.as_flattened());
    pairs.map(|(a, b)| a.abs_diff(*b)).max()
}

fn scribble(random: &mut Random, sides: usize) -> Vec<PathSegment> {
    let mut path = vec![Move(random.point(6., 20))];
    for side in 0..sides {
        path.push(if side % 2 == 0 {
            Cubic([0; 3].map(|_| random.point(6., 20)))
        } else {
            Line(random.point(6., 20))
        });
    }
    path.push(Close);
    path
}

/// 隨機的填色、裁切與描邊。描邊同時涵蓋合併往返的邊。
#[test]
fn sampling_matches_the_exact_area() {
    let mut random = Random(0x51ab_77c3_90de_1f24);
    let (mut fills, mut strokes, mut done) = (Some(0), Some(0), 0);
    for case in 0_u32..60 {
        let (path, clip) = (scribble(&mut random, 5), scribble(&mut random, 3));
        let rule = if case % 2 == 0 { NonZero } else { EvenOdd };
        let fill = both([3.25, 2.5, 29.75, 30.], |raster| {
            raster.layer(rule)?;
            raster.path(&path, Ok)?;
            raster.layer(NonZero)?;
            raster.path(&clip, Ok)
        });
        fills = fills.max(farthest(fill.as_ref()));
        let join = [Join::Miter, Join::Round, Join::Bevel][usize::from(random.0 % 3 == 0)];
        let pen = pen(0.5 + f64::from(case % 24), join, 10.);
        let pair = both(VIEW, |raster| {
            raster.layer(NonZero)?;
            outline(raster, pen, SOLID, &path)
        });
        let stroke = farthest(pair.as_ref());
        strokes = strokes.max(stroke);
        done += u32::from(stroke.is_some());
    }
    println!("fills={fills:?} strokes={strokes:?} done={done}");
    assert!(done > 40 && fills.max(strokes) <= Some(SLACK));
}

/// 幾乎水平的邊在加入時略過。取樣線落在留下的缺口時，不可填滿整列。
#[test]
fn a_sample_line_inside_a_dropped_edge_does_not_leak() {
    let y = 10. + 0.5 / f64::from(SAMPLES);
    let low = f64::from_bits(y.to_bits() - 2);
    let high = f64::from_bits(y.to_bits() + 2);
    let path = [
        Move([4., 4.]),
        Line([12., 4.]),
        Line([12., low]),
        Line([20., high]),
        Line([20., 20.]),
        Line([4., 20.]),
        Close,
    ];
    let pair = both(VIEW, |raster| {
        raster.layer(NonZero)?;
        raster.path(&path, Ok)
    });
    assert!(farthest(pair.as_ref()).is_some_and(|most| most <= SLACK));
}

/// 圖形的右緣就是視窗右緣，且落在像素中間。
#[test]
fn the_right_edge_stops_inside_a_pixel() {
    let pair = both([0., 0., 20.25, 32.], |raster| {
        raster.layer(NonZero)?;
        raster.path(&square(3.5, 4., 20.25, 20.), Ok)
    });
    let [exact, sampled] = pair.expect("精確面積");
    assert_eq!((exact[10][20], sampled[10][20]), (64, 64));
}

#[test]
fn sampling_keeps_its_own_limit_and_can_be_cancelled() {
    let circle = square(2., 2., 30., 30.);
    let run = |work: usize, stop: bool| {
        let (pool, cancel) = (BufferPool::new(1 << 20), ready());
        let mut raster = Raster::new(&pool, Meter::new(1 << 30, work, &cancel), 4096);
        raster.meter.sample();
        raster.layer(NonZero)?;
        outline(&mut raster, pen(3., Join::Round, 10.), SOLID, &circle)?;
        cancel.store(stop, std::sync::atomic::Ordering::Relaxed);
        raster.render(VIEW, &mut ManagedVec::new(&pool))
    };
    assert_eq!(run(1 << 20, false), Ok(()));
    assert_eq!(run(4000, false), Err(Error::Limit));
    assert_eq!(run(1 << 20, true), Err(Error::Cancelled));
}

/// 整頁的額度只在第一次改用取樣時增加固定的量。
#[test]
fn the_reserve_is_granted_once() {
    let cancel = ready();
    let mut meter = Meter::new(80, 200, &cancel);
    assert_eq!(meter.pay(80), Ok(()));
    meter.sample();
    assert_eq!(meter.pay(10), Ok(()));
    meter.next();
    meter.sample();
    assert_eq!(meter.pay(1), Err(Error::Limit));
    assert_eq!(meter.spent(), 90);
}

#[test]
fn marks_keep_every_field_in_order() {
    let pack = |x, layer, weight| Mark::pack(x, layer, weight).expect("範圍內");
    for (x, layer, weight) in [(0., 0, -2), (4095.5, 15, 2), (1.25, 3, 0)] {
        assert_eq!(pack(x, layer, weight).unpack(), (x, layer, weight));
    }
    assert!(pack(1., 0, 2) < pack(1.5, 0, -2));
    assert!(pack(1., 0, -1) < pack(1., 0, 1));
}
