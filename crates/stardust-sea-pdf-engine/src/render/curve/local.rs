//! 局部輸出實驗。幾何與掃描全程使用裝置座標。
use super::{
    AtomicBool, BufferPool, Error, Rc, Result, Settings, Shape, Surface, Work, paint_bounds,
    render_into, validate_source,
};

pub(in crate::render) struct Mask {
    surface: Surface,
    remaining: usize,
}

impl Mask {
    pub(in crate::render) fn export(&self, dir: &std::path::Path) {
        use std::io::Write;
        let s = &self.surface;
        let mut file = std::fs::File::create_new(dir.join("local.a8")).expect("新建局部遮罩");
        writeln!(
            file,
            "{} {} {} {} {}",
            s.origin[0], s.origin[1], s.extent[0], s.extent[1], s.stride
        )
        .expect("寫入範圍");
        file.write_all(&s.bytes).expect("寫入覆蓋值");
    }

    pub(in crate::render) fn report(&self, budget: usize) {
        print!(
            "origin={:?} extent={:?} work={} ",
            self.surface.origin,
            self.surface.extent,
            budget - self.remaining
        );
    }
}

pub(in crate::render) fn raster(
    shapes: &[Shape<'_>],
    limits: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Mask> {
    render(shapes, limits, pool, cancel, Strategy::Baseline)
}

#[derive(Clone, Copy)]
enum Strategy {
    Baseline,
    Indexed,
}

pub(in crate::render) fn indexed(
    shapes: &[Shape<'_>],
    limits: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
) -> Result<Mask> {
    render(shapes, limits, pool, cancel, Strategy::Indexed)
}

fn render(
    shapes: &[Shape<'_>],
    limits: Settings,
    pool: &Rc<BufferPool>,
    cancel: &AtomicBool,
    strategy: Strategy,
) -> Result<Mask> {
    let mut work = Work {
        left: limits.work,
        cancel,
        doubts: crate::render::scan::Doubts::default(),
    };
    validate_source(shapes, limits, &mut work)?;
    let (first, rest) = shapes.split_first().ok_or(Error::InvalidGeometry)?;
    let mut bounds = paint_bounds(*first, limits, &mut work)?;
    for shape in rest {
        bounds = bounds.intersect(paint_bounds(*shape, limits, &mut work)?);
    }
    let empty = (0..2).any(|i| bounds.lo[i] >= bounds.hi[i]);
    let origin = if empty {
        [0; 2]
    } else {
        std::array::from_fn(|i| bounds.pixels(i).start)
    };
    let extent = if empty {
        [0; 2]
    } else {
        std::array::from_fn(|i| bounds.pixels(i).len())
    };
    if !empty && shapes.iter().all(|s| s.curves.is_empty()) {
        let surface = linear(shapes, limits, pool, &mut work, origin, extent)?;
        work.pay(surface.bytes.len())?;
        return Ok(Mask {
            surface,
            remaining: work.left,
        });
    }
    let mut surface = Surface::new(origin, extent, pool, &mut work)?;
    surface.indexed = matches!(strategy, Strategy::Indexed);
    if let Err(error) = render_into(shapes, bounds, limits, pool, &mut work, &mut surface) {
        print!("extent={extent:?} remaining={} ", work.left);
        return Err(error);
    }
    // 交付前先為合成預扣每一格，沒有額外區塊額度。
    work.pay(surface.bytes.len())?;
    Ok(Mask {
        surface,
        remaining: work.left,
    })
}

impl Mask {
    // 消耗遮罩，預扣的合成額度只能用一次。
    pub(in crate::render) fn visit(
        self,
        cancel: &AtomicBool,
        mut apply: impl FnMut(usize, usize, u8) -> Result<()>,
    ) -> Result<()> {
        let s = self.surface;
        for y in 0..s.extent[1] {
            crate::syntax::object::cancelled(cancel)?;
            for x in 0..s.extent[0] {
                let coverage = s.bytes[y * s.stride + x];
                if coverage != 0 {
                    apply(s.origin[0] + x, s.origin[1] + y, coverage)?;
                }
            }
        }
        Ok(())
    }
}

#[test]
fn corners_empty_and_large_paints() {
    use super::{Layer, Q, Sampling};
    use crate::content::FillRule;
    let pool = BufferPool::new(1 << 23);
    let cancel = AtomicBool::new(false);
    for size in [128, 512, 2048, 4096] {
        let settings = Settings {
            width: size,
            height: size,
            edges: 4096,
            work: 196_608,
            levels: 128,
            sampling: Sampling::Area,
            slack: 0.,
            drift: 0.,
        };
        let n = i128::try_from(size).expect("畫布") * 2;
        for (lo, hi) in [(-3, -1), (-2, 1), (n - 1, n + 1), (0, n / 2), (0, n)] {
            let a = Q::new(lo, 2).expect("左上");
            let b = Q::new(hi, 2).expect("右下");
            let points = [[a, a], [b, a], [b, b], [a, b]];
            let contours = [&points[..]];
            let shapes = [Shape {
                layer: Layer {
                    contours: &contours,
                    rule: FillRule::NonZero,
                },
                curves: &[],
            }];
            let result = raster(&shapes, settings, &pool, &cancel);
            if lo == 0 {
                println!("side={} canvas={size} success={}", hi / 2, result.is_ok());
                if size == 128 {
                    assert!(result.is_ok());
                } else {
                    assert!(matches!(result, Err(Error::Limit)));
                }
                if let Ok(mask) = result {
                    assert_eq!(
                        mask.surface.extent,
                        [usize::try_from(hi / 2).expect("矩形邊長"); 2]
                    );
                    assert!(mask.surface.bytes.iter().all(|&v| v == 255));
                }
            } else {
                let mask = result.expect("跨界遮罩");
                assert_eq!(mask.surface.bytes.len(), usize::from(hi > 0));
                let mut hits = 0;
                mask.visit(&cancel, |x, y, v| {
                    let edge = if lo < 0 { 0 } else { size - 1 };
                    assert_eq!((x, y, v), (edge, edge, 64));
                    hits += 1;
                    Ok(())
                })
                .expect("定位");
                assert_eq!(hits, usize::from(hi > 0));
            }
            assert_eq!(pool.usage().live, 0);
            assert!(matches!(
                raster(&shapes, settings, &pool, &AtomicBool::new(true)),
                Err(Error::Cancelled)
            ));
            assert_eq!(pool.usage().live, 0);
        }
    }
}

// 以精確有理數減去整數原點，半像素中心與同階量化保持不變。
fn linear(
    shapes: &[Shape<'_>],
    mut limits: Settings,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
    origin: [usize; 2],
    extent: [usize; 2],
) -> Result<Surface> {
    use super::{Layer, ManagedVec, Q};
    let [dx, dy] = origin.map(Q::from_usize);
    let (dx, dy) = (dx?, dy?);
    let mut points = ManagedVec::new(pool);
    for contour in shapes.iter().flat_map(|s| s.layer.contours) {
        for &[x, y] in *contour {
            work.pay(1)?;
            super::push(&mut points, [x.sub(dx)?, y.sub(dy)?], pool)?;
        }
    }
    let mut refs = ManagedVec::new(pool);
    let mut index = 0;
    for contour in shapes.iter().flat_map(|s| s.layer.contours) {
        work.pay(1)?;
        let end = index + contour.len();
        super::push(&mut refs, &points[index..end], pool)?;
        index = end;
    }
    let mut layers = ManagedVec::new(pool);
    let mut start = 0;
    for shape in shapes {
        work.pay(1)?;
        let end = start + shape.layer.contours.len();
        super::push(
            &mut layers,
            Layer {
                contours: &refs[start..end],
                rule: shape.layer.rule,
            },
            pool,
        )?;
        start = end;
    }
    [limits.width, limits.height] = extent;
    let bytes = crate::render::scan::masked_work(&layers, limits, pool, work)?;
    Ok(Surface {
        indexed: false,
        bytes,
        origin,
        extent,
        stride: extent[0],
    })
}
