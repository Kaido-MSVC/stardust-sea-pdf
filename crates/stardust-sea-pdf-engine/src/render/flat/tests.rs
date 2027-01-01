use super::stroke::{Cap, Dash, Join, Pen, outline};
use super::*;
use crate::content::Matrix;
use FillRule::{EvenOdd, NonZero};
use PathSegment::{Close, Cubic, Line, Move};

const ID: Matrix = Matrix([1., 0., 0., 1., 0., 0.]);
const VIEW: Window = [0., 0., 32., 32.];
const SOLID: Dash<'_> = Dash {
    lengths: &[],
    phase: 0.,
    measure: ID,
};
type Image = [[u8; 32]; 32];

mod dashes;
mod sampling;

fn ready() -> AtomicBool {
    AtomicBool::new(false)
}

#[expect(clippy::panic_in_result_fn, reason = "測試輔助函式順帶檢查資源歸還")]
/// 建立點陣器、加入各層並轉成影像。結束後文件池必須歸零。
fn draw(window: Window, build: impl FnOnce(&mut Raster<'_>) -> Result<()>) -> Result<Image> {
    let (pool, cancel) = (BufferPool::new(1 << 26), ready());
    let mut image = [[0; 32]; 32];
    {
        let mut raster = Raster::new(&pool, Meter::new(1 << 26, 1 << 26, &cancel), 1 << 16);
        build(&mut raster)?;
        let mut runs = ManagedVec::new(&pool);
        raster.render(window, &mut runs)?;
        for run in runs.iter() {
            image[run.y][run.start..run.end].fill(run.alpha);
        }
    }
    assert_eq!(pool.usage().live, 0, "暫存必須全數歸還");
    Ok(image)
}

fn image(path: &[PathSegment], rule: FillRule, window: Window) -> Image {
    draw(window, |raster| {
        raster.layer(rule)?;
        raster.path(path, Ok)
    })
    .expect("填色")
}

fn pen(width: f64, join: Join, miter: f64) -> Pen {
    Pen {
        source: ID,
        device: ID,
        width,
        cap: Cap::Butt,
        join,
        miter,
    }
}

fn stroked(path: &[PathSegment], pen: Pen) -> Image {
    draw(VIEW, |raster| {
        raster.layer(NonZero)?;
        outline(raster, pen, SOLID, path)
    })
    .expect("描邊")
}

fn square(left: f64, top: f64, right: f64, bottom: f64) -> Vec<PathSegment> {
    vec![
        Move([left, top]),
        Line([right, top]),
        Line([right, bottom]),
        Line([left, bottom]),
        Close,
    ]
}

/// 與 [`square`] 同一形狀，方向相反。
fn reversed(left: f64, top: f64, right: f64, bottom: f64) -> Vec<PathSegment> {
    let mut path = square(left, top, right, bottom);
    path.swap(1, 3);
    path
}

fn total(image: &Image) -> f64 {
    image.iter().flatten().map(|&v| f64::from(v)).sum::<f64>() / 255.
}

/// 可重現的虛擬亂數，不增加相依套件。
struct Random(u64);

impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        u32::try_from((self.0 >> 20) % u64::from(n)).expect("小於 n")
    }

    /// 1/8 格上的座標。
    fn point(&mut self, low: f64, span: u32) -> Point {
        [0; 2].map(|_| low + f64::from(self.below(span * 8)) / 8.)
    }
}

/// 與真值逐像素比較，累計最大差。
fn compare(mine: &Image, truth: &[u8], most: &mut u8) {
    assert_eq!(truth.len(), 1024);
    for (&a, &b) in mine.iter().flatten().zip(truth) {
        *most = (*most).max(a.abs_diff(b));
    }
}

#[test]
fn overlap_and_holes_follow_the_rule() {
    let mut path = square(2., 2., 12., 12.);
    path.extend(square(6.5, 6.5, 16., 16.));
    let (nonzero, evenodd) = (image(&path, NonZero, VIEW), image(&path, EvenOdd, VIEW));
    assert_eq!((nonzero[8][8], evenodd[8][8]), (255, 0));
    assert_eq!((nonzero[3][3], evenodd[3][3]), (255, 255));
    // 重疊角落：Nonzero 全滿，Even-Odd 只扣四分之一格。
    assert_eq!((nonzero[6][6], evenodd[6][6]), (255, 191));
    assert_eq!(nonzero[20][20], 0);
    for (inner, expected) in [
        (reversed(6., 6., 14., 14.), 0),
        (square(6., 6., 14., 14.), 255),
    ] {
        let mut path = square(2., 2., 20., 20.);
        path.extend(inner);
        assert_eq!(image(&path, NonZero, VIEW)[9][9], expected);
        assert_eq!(image(&path, EvenOdd, VIEW)[9][9], 0);
    }
}

#[test]
fn self_crossing_star_and_rectangular_clip() {
    let star = [
        Move([16., 1.]),
        Line([25., 30.]),
        Line([1., 12.]),
        Line([31., 12.]),
        Line([7., 30.]),
        Close,
    ];
    assert_eq!(image(&star, NonZero, VIEW)[16][16], 255);
    assert_eq!(image(&star, EvenOdd, VIEW)[16][16], 0);
    let path = square(2., 2., 20., 20.);
    let clipped = image(&path, NonZero, [4.25, 5.5, 9.5, 30.]);
    let row = &clipped[7];
    assert_eq!(
        [row[3], row[4], row[5], row[9], row[10]],
        [0, 191, 255, 128, 0]
    );
    assert_eq!([clipped[4][6], clipped[5][6]], [0, 128]);
}

/// 非矩形裁切是另一層，兩層的重疊以幾何計算，不是覆蓋率相乘。
#[test]
fn clip_layers_intersect_geometrically() {
    let half = [Move([0., 0.]), Line([16., 0.]), Line([0., 16.]), Close];
    let other = [Move([16., 0.]), Line([16., 16.]), Line([0., 16.]), Close];
    let both = |clip: &[PathSegment]| {
        draw(VIEW, |raster| {
            raster.layer(NonZero)?;
            raster.path(&half, Ok)?;
            raster.layer(EvenOdd)?;
            raster.path(clip, Ok)
        })
        .expect("裁切")
    };
    assert_eq!(both(&half), image(&half, NonZero, VIEW));
    assert_eq!(total(&both(&other)), 0.);
    let result = draw(VIEW, |raster| {
        (0..=MAX_LAYERS).try_for_each(|_| raster.layer(NonZero))
    });
    assert_eq!(result.err(), Some(Error::Limit));
}

/// 隨機自交、重疊的多輪廓與精確核心逐像素比較。
#[test]
fn random_fills_match_the_exact_core() {
    use crate::render::coverage::Rational as Q;
    use crate::render::curve::{Cubic as Curve, Shape, masked};
    use crate::render::scan::{Layer, Point as Exact, Sampling, Settings};
    let exact = |p: Point| p.map(|v| Q::from_f64(v).expect("座標"));
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut done, mut most) = (0, 0);
    for case in 0..100 {
        let mut path = Vec::new();
        let mut contours: Vec<Vec<Exact>> = Vec::new();
        let mut curves = Vec::new();
        let mut offset = 0;
        for _ in 0..=random.below(3) {
            let first = random.point(1., 29);
            path.push(Move(first));
            let mut contour = vec![exact(first)];
            for side in 0..4 {
                if case % 2 == 0 && side == 1 {
                    let points = [0; 3].map(|_| random.point(1., 29));
                    path.push(Cubic(points));
                    curves.push(Curve {
                        end: offset + contour.len(),
                        inner: [exact(points[0]), exact(points[1])],
                    });
                    contour.push(exact(points[2]));
                } else {
                    let p = random.point(1., 29);
                    path.push(Line(p));
                    contour.push(exact(p));
                }
            }
            path.push(Close);
            offset += contour.len();
            contours.push(contour);
        }
        let refs: Vec<&[Exact]> = contours.iter().map(|c| &c[..]).collect();
        for rule in [NonZero, EvenOdd] {
            let shape = Shape {
                layer: Layer {
                    contours: &refs,
                    rule,
                },
                curves: &curves,
            };
            let settings = Settings {
                width: 32,
                height: 32,
                edges: 4096,
                levels: 128,
                work: 1 << 24,
                sampling: Sampling::Area,
                slack: 0.,
                drift: 0.,
            };
            // 精確核心超出有理數範圍的案例沒有真值可比。
            if let Ok(truth) = masked(&[shape], settings, &BufferPool::new(1 << 26), &ready()) {
                done += 1;
                compare(&image(&path, rule, VIEW), &truth, &mut most);
            }
        }
    }
    println!("cases={done} max={most}");
    assert!(done > 120 && most <= 2, "{done} 案，最大差 {most}");
}

#[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
/// 隨機閉合輪廓含尖角、折返與自交，並套用非等比的筆。
#[test]
fn random_strokes_match_the_exact_core() {
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let (mut done, mut most) = (0, 0);
    for case in 0..160 {
        let mut path = Vec::new();
        for _ in 0..=random.below(2) {
            path.push(Move(random.point(6., 20)));
            for side in 0..3 + random.below(3) {
                if side % 2 == 0 {
                    path.push(Cubic([0; 3].map(|_| random.point(6., 20))));
                } else {
                    path.push(Line(random.point(6., 20)));
                }
            }
            path.push(Close);
        }
        let width = [0.25, 0.75, 1.5, 3., 6.][case % 5];
        let miter = [1., 1.5, 4., 10.][case % 4];
        let user = [ID, Matrix([1.5, 0.25, -0.5, 0.75, 2., -1.])][case % 2];
        let [a, b, c, d, e, f] = user.0;
        let det = a * d - b * c;
        let inverse = Matrix([
            d / det,
            -b / det,
            -c / det,
            a / det,
            (c * f - d * e) / det,
            (b * e - a * f) / det,
        ]);
        let truth =
            crate::render::stroke::section::truth(&path, [width, miter], [user, ID], [32; 2]);
        let mine = stroked(
            &path,
            Pen {
                source: inverse,
                device: user,
                width,
                cap: Cap::Butt,
                join: Join::Miter,
                miter,
            },
        );
        if let Ok(truth) = truth {
            done += 1;
            let before = most;
            compare(&mine, &truth, &mut most);
            if most > before {
                println!("case={case} width={width} miter={miter} max={most}");
            }
        }
    }
    println!("cases={done} max={most}");
    assert!(done > 100 && most <= 2, "{done} 案，最大差 {most}");
}

#[test]
fn miter_limit_and_other_joins() {
    let path = square(8., 8., 24., 24.);
    // 直角的斜接比為 √2。外框 20²，內框 12²。
    let area = 400. - 144.;
    let corner = |join, miter| total(&stroked(&path, pen(4., join, miter)));
    assert!((corner(Join::Miter, 1.5) - area).abs() < 0.01);
    assert!((corner(Join::Miter, 1.4) - (area - 8.)).abs() < 0.05);
    assert!((corner(Join::Bevel, 10.) - (area - 8.)).abs() < 0.05);
    let round = area - 4. * (4. - std::f64::consts::PI);
    assert!((corner(Join::Round, 10.) - round).abs() < 0.05);
}

#[test]
fn closing_short_and_reversed_segments() {
    let expected = stroked(&square(8., 8., 24., 24.), pen(4., Join::Miter, 10.));
    // 已回到起點的路徑再閉合，不會多出一個接角。
    let mut closed = square(8., 8., 24., 24.);
    closed.insert(4, Line([8., 8.]));
    // 重複點與邊上的極短線段都不改變形狀。
    let split = [
        Move([8., 8.]),
        Line([8., 8.]),
        Line([16., 8.]),
        Line([16. + 1e-9, 8.]),
        Line([24., 8.]),
        Line([24., 24.]),
        Line([8., 24.]),
        Close,
    ];
    for path in [&closed[..], &split] {
        assert_eq!(stroked(path, pen(4., Join::Miter, 10.)), expected);
    }
    // 反向輪廓的描邊相同。
    let reverse = reversed(8., 8., 24., 24.);
    assert_eq!(stroked(&reverse, pen(4., Join::Miter, 10.)), expected);
    // 開放折返：平端，來回重疊不加深也不抵消。
    let there = [Move([8., 16.]), Line([24., 16.]), Line([12., 16.])];
    let once = [Move([8., 16.]), Line([24., 16.])];
    let image = stroked(&there, pen(4., Join::Miter, 10.));
    assert_eq!(image, stroked(&once, pen(4., Join::Miter, 10.)));
    assert!((total(&image) - 64.).abs() < 1e-9);
    // 沒有長度的子路徑沒有方向，平端時不留墨色。
    let dot = [Move([8., 8.]), Line([8., 8.]), Close];
    assert_eq!(total(&stroked(&dot, pen(4., Join::Miter, 10.))), 0.);
}

/// 尖點處法向線段掃過半圈，形狀應與極接近尖點的曲線連續。
#[test]
fn cusps_and_tight_folds_are_continuous() {
    let cusp = |gap: f64| {
        let path = [
            Move([6., 24.]),
            Cubic([[26. + gap, 8.], [6. - gap, 8.], [26., 24.]]),
        ];
        stroked(&path, pen(5., Join::Miter, 10.))
    };
    let exact = cusp(0.);
    for gap in [1e-7, -1e-7] {
        let near = cusp(gap);
        let most = exact
            .iter()
            .flatten()
            .zip(near.iter().flatten())
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        assert!(most <= Some(2), "{most:?}");
    }
    // 半徑大於曲率半徑的小圓，內側折返後仍是實心圓盤。
    let k = 0.552_284_749_8;
    let at = |x: f64, y: f64| [16. + x, 16. + y];
    let circle = [
        Move(at(1., 0.)),
        Cubic([at(1., k), at(k, 1.), at(0., 1.)]),
        Cubic([at(-k, 1.), at(-1., k), at(-1., 0.)]),
        Cubic([at(-1., -k), at(-k, -1.), at(0., -1.)]),
        Cubic([at(k, -1.), at(1., -k), at(1., 0.)]),
        Close,
    ];
    let disc = total(&stroked(&circle, pen(12., Join::Miter, 10.)));
    assert!((disc - 49. * std::f64::consts::PI).abs() < 0.1, "{disc}");
}

#[test]
fn cancellation_limits_and_invalid_coordinates() {
    let path = square(2., 2., 20., 20.);
    let run = |work: usize, edges: usize, bytes: usize, stop: bool| {
        let (pool, cancel) = (BufferPool::new(bytes), AtomicBool::new(stop));
        let mut raster = Raster::new(&pool, Meter::new(1 << 20, work, &cancel), edges);
        let mut runs = ManagedVec::new(&pool);
        raster
            .layer(NonZero)
            .and_then(|()| outline(&mut raster, pen(3., Join::Miter, 10.), SOLID, &path))
            .and_then(|()| raster.render(VIEW, &mut runs))
    };
    assert_eq!(run(1 << 20, 4096, 1 << 20, false), Ok(()));
    assert_eq!(run(1 << 20, 4096, 1 << 20, true), Err(Error::Cancelled));
    assert_eq!(run(300, 4096, 1 << 20, false), Err(Error::Limit));
    assert_eq!(run(1 << 20, 8, 1 << 20, false), Err(Error::Limit));
    assert_eq!(run(1 << 20, 4096, 256, false), Err(Error::Limit));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e8, 1e300] {
        let path = [Move([1., 1.]), Line([bad, 9.]), Line([9., 9.]), Close];
        let fill = draw(VIEW, |raster| {
            raster.layer(NonZero)?;
            raster.path(&path, Ok)
        });
        assert_eq!(fill.err(), Some(Error::InvalidGeometry), "填色 {bad}");
        let curve = [
            Move([1., 1.]),
            Cubic([[bad, 9.], [5., 5.], [9., 9.]]),
            Close,
        ];
        for path in [&path[..], &curve] {
            let stroke = draw(VIEW, |raster| {
                raster.layer(NonZero)?;
                outline(raster, pen(3., Join::Miter, 10.), SOLID, path)
            });
            assert!(stroke.is_err(), "描邊 {bad}");
        }
        let stroke = draw(VIEW, |raster| {
            raster.layer(NonZero)?;
            outline(
                raster,
                pen(bad, Join::Miter, 10.),
                SOLID,
                &square(2., 2., 9., 9.),
            )
        });
        assert!(stroke.is_err(), "線寬 {bad}");
    }
}

/// 單一頁面的額度不因換事件而恢復。
#[test]
fn page_budget_is_never_refunded() {
    let cancel = ready();
    let mut meter = Meter::new(10, 6, &cancel);
    assert_eq!(meter.pay(6), Ok(()));
    assert_eq!(meter.pay(1), Err(Error::Limit));
    meter.next();
    assert_eq!(meter.pay(5), Err(Error::Limit));
}
