//! 原始數值與 binary64 座標的偏差，以及偏差對單一像素覆蓋面積的上界。
//!
//! 契約與推導見 ADR-017 第 6 節。先以外包區間估計偏差，A8 無法確定時才重建精確座標。
use super::coverage::Rational as Q;
use super::curve::Shape;
use super::decimal::Scalar;
use super::interval::Interval as I;
use super::numeric::{Id, Trace};
use super::scan::{Point, Work};
use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{Event, GlyphOutline, Scene};
use crate::{Error, Result, Rotation};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

/// 面積誤差大於此值時不嘗試判定，直接改用精確座標。
pub(super) const MAX_SLACK: f64 = 1. / 1024.;

/// 仿射映射 `[a, b, c, d, e, f]`，記號同 PDF。
#[derive(Clone, Copy)]
pub(super) struct Frame<T>(pub(super) [T; 6]);

#[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
impl<T: Scalar> Frame<T> {
    /// 可見頁框映射至整張畫布。頁面單位在分子、分母相消。
    fn device([l, b, r, t]: [T; 4], rotation: Rotation, dims: [usize; 2]) -> Result<Self> {
        let zero = T::integer(0)?;
        let (width, height) = (r.minus(l)?, t.minus(b)?);
        let swapped = matches!(rotation, Rotation::R90 | Rotation::R270);
        let extent = if swapped {
            [height, width]
        } else {
            [width, height]
        };
        let x = T::integer(dims[0])?.over(extent[0])?;
        let y = T::integer(dims[1])?.over(extent[1])?;
        let negative = |value: T| zero.minus(value);
        Ok(Self(match rotation {
            Rotation::R0 => [
                x,
                zero,
                zero,
                negative(y)?,
                negative(l.times(x)?)?,
                t.times(y)?,
            ],
            Rotation::R90 => [
                zero,
                y,
                x,
                zero,
                negative(b.times(x)?)?,
                negative(l.times(y)?)?,
            ],
            Rotation::R180 => [
                negative(x)?,
                zero,
                zero,
                y,
                r.times(x)?,
                negative(b.times(y)?)?,
            ],
            Rotation::R270 => [
                zero,
                negative(y)?,
                negative(x)?,
                zero,
                t.times(x)?,
                r.times(y)?,
            ],
        }))
    }

    pub(super) fn point(self, [x, y]: [T; 2]) -> Result<[T; 2]> {
        let [a, b, c, d, e, f] = self.0;
        Ok([
            a.times(x)?.plus(c.times(y)?)?.plus(e)?,
            b.times(x)?.plus(d.times(y)?)?.plus(f)?,
        ])
    }

    pub(super) fn compose(self, inner: Self) -> Result<Self> {
        let [a, b, c, d, ..] = self.0;
        let [u, v, w, x, y, z] = inner.0;
        let linear = |x: T, y: T| -> Result<[T; 2]> {
            Ok([
                a.times(x)?.plus(c.times(y)?)?,
                b.times(x)?.plus(d.times(y)?)?,
            ])
        };
        let ([p, q], [r, s], [t, o]) = (linear(u, v)?, linear(w, x)?, self.point([y, z])?);
        Ok(Self([p, q, r, s, t, o]))
    }

    /// 字形座標至使用者空間，算式同內容解譯器。
    fn glyph(row: [T; 11], units: T) -> Result<Self> {
        let [a, b, c, d, e, f, size, horizontal, rise, x, y] = row;
        let zero = T::integer(0)?;
        let scale = size.over(units)?;
        Self([a, b, c, d, e, f]).compose(Self([
            scale.times(horizontal)?,
            zero,
            zero,
            scale,
            x,
            rise.plus(y)?,
        ]))
    }
}

/// 單一事件的數值來源。
#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub(super) trace: &'a Trace,
    pub(super) event: usize,
    pub(super) dims: [usize; 2],
    pub(super) precision: Precision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Precision {
    /// 沿用 binary64 座標，另記錄偏差。
    Enclosed,
    /// 以 checked i128 重建座標，沒有偏差。
    Exact,
}

/// 路徑點的來源種類。
#[derive(Clone, Copy)]
pub(super) enum Owner {
    Event(usize),
    Clip(usize),
}

/// 精確求值所需的共用資源。
pub(super) struct Meter<'a> {
    pub(super) pool: &'a Rc<BufferPool>,
    pub(super) cancel: &'a AtomicBool,
    pub(super) left: &'a mut usize,
}

/// 描邊可接受的字形座標偏差，單位為像素。
///
/// ADR-014 的幾何容許為 2⁻¹⁶ 像素，截面核心最多使用 1.07e-5，其餘才可分配。
const MAX_STROKE_DRIFT: f64 = 1. / 262_144.;

/// 依序提供同一條路徑的裝置座標。
pub(super) struct Track<'a> {
    source: Source<'a>,
    kind: Kind<'a>,
}

enum Kind<'a> {
    Points {
        ids: &'a [Id],
        device: Frame<I>,
        exact: Option<Frame<Q>>,
    },
    Glyph {
        device: Frame<I>,
        exact: Option<Frame<Q>>,
        outline: &'a GlyphOutline,
    },
}

/// 裝置座標，以及它與真值在任一軸的最大偏差。
#[derive(Clone, Copy)]
pub(super) struct Placed {
    pub(super) point: Point,
    pub(super) drift: f64,
}

fn enclose<const N: usize>(trace: &Trace, ids: [Id; N]) -> Result<[I; N]> {
    let mut output = [I::ZERO; N];
    for (slot, id) in output.iter_mut().zip(ids) {
        *slot = trace.bounds(id)?;
    }
    Ok(output)
}

fn row(ids: &[Id]) -> Result<[Id; 11]> {
    ids.try_into().map_err(|_| Error::Unsupported)
}

fn glyph(scene: &Scene, event: usize) -> Result<&GlyphOutline> {
    let Some(Event::Text(text)) = scene.events.get(event) else {
        return Err(Error::InvalidGeometry);
    };
    let outline = text.outline.as_ref().ok_or(Error::Unsupported)?;
    // 沒有精度證明的字型格式不得當成零誤差。
    if outline.error.is_finite() {
        Ok(outline)
    } else {
        Err(Error::Unsupported)
    }
}

/// 字形座標的真值。二次控制點換算後可能是 1/384 的整數倍，
/// binary64 無法精確表示，因此由格點還原。
fn local<T: Scalar>(
    outline: &GlyphOutline,
    value: f64,
    plain: impl Fn(f64) -> Result<T>,
) -> Result<T> {
    if !outline.lattice {
        return plain(value);
    }
    plain((value * 384.).round())?.over(T::integer(384)?)
}

/// 線性部分在最大範數下的放大倍率。
fn stretch(map: Frame<I>) -> f64 {
    let [a, b, c, d, ..] = map.0.map(|v| I::at(v.hi.abs().max(v.lo.abs())));
    a.add(c).hi.max(b.add(d).hi)
}

fn drift(used: [f64; 2], truth: [I; 2]) -> Result<f64> {
    let bound = used
        .iter()
        .zip(truth)
        .map(|(&value, bound)| {
            let gap = bound.sub(I::at(value));
            gap.hi.max(-gap.lo)
        })
        .fold(0., f64::max);
    if bound.is_finite() {
        Ok(bound)
    } else {
        Err(Error::InvalidGeometry)
    }
}

/// 描邊所需的外包映射。
pub(super) struct Strokes {
    pub(super) page: [I; 6],
    pub(super) ctm: [I; 6],
    pub(super) glyph: [I; 6],
    pub(super) clip: [I; 4],
    pub(super) width: I,
    pub(super) miter: I,
}

impl<'a> Source<'a> {
    pub(super) fn device(self, scene: &Scene) -> Result<Frame<I>> {
        let view = enclose(self.trace, self.trace.view())?;
        Frame::device(view, scene.geometry.rotation, self.dims)
    }

    pub(super) fn exact_device(
        self,
        scene: &Scene,
        meter: &mut Meter<'_>,
    ) -> Result<Option<Frame<Q>>> {
        if self.precision == Precision::Enclosed {
            return Ok(None);
        }
        let view = self
            .trace
            .exact(self.trace.view(), meter.pool, meter.cancel, meter.left)?;
        Frame::device(view, scene.geometry.rotation, self.dims).map(Some)
    }

    pub(super) fn track(
        self,
        scene: &'a Scene,
        owner: Owner,
        meter: &mut Meter<'_>,
    ) -> Result<Track<'a>> {
        let device = self.device(scene)?;
        let exact = self.exact_device(scene, meter)?;
        let kind = match owner {
            Owner::Clip(id) => Kind::Points {
                ids: self.trace.clip_points(id)?,
                device,
                exact,
            },
            Owner::Event(id) => {
                let record = self.trace.event(id)?;
                let ids = self.trace.slice(record.data)?;
                if matches!(scene.events.get(id), Some(Event::Path(_))) {
                    Kind::Points { ids, device, exact }
                } else {
                    let (ids, outline) = (row(ids)?, glyph(scene, id)?);
                    let units = outline.units_per_em;
                    let ctm = record.state.ctm;
                    let inner = Frame::glyph(enclose(self.trace, ids)?, I::at(units))?;
                    let whole = device
                        .compose(Frame(enclose(self.trace, ctm)?))?
                        .compose(inner)?;
                    let exact = match exact {
                        Some(device) => {
                            let mut roots = [Id::ZERO; 17];
                            roots[..6].copy_from_slice(&ctm);
                            roots[6..].copy_from_slice(&ids);
                            let values =
                                self.trace
                                    .exact(roots, meter.pool, meter.cancel, meter.left)?;
                            let (ctm, text) = values.split_at(6);
                            let ctm = ctm.try_into().map_err(|_| Error::Limit)?;
                            let text = text.try_into().map_err(|_| Error::Limit)?;
                            let inner = Frame::glyph(text, Q::from_f64(units)?)?;
                            Some(device.compose(Frame(ctm))?.compose(inner)?)
                        }
                        None => None,
                    };
                    Kind::Glyph {
                        device: whole,
                        exact,
                        outline,
                    }
                }
            }
        };
        Ok(Track { source: self, kind })
    }

    /// 矩形裁切的 `[左, 下, 右, 上]`，換算為裝置座標的對角兩點。
    pub(super) fn clip(
        self,
        scene: &Scene,
        used: [[f64; 2]; 2],
        meter: &mut Meter<'_>,
    ) -> Result<[Placed; 2]> {
        let ids = self.trace.event(self.event)?.state.clip;
        let mut track = Track {
            source: self,
            kind: Kind::Points {
                ids: &ids,
                device: self.device(scene)?,
                exact: self.exact_device(scene, meter)?,
            },
        };
        Ok([
            track.place(used[0], [0.; 2], meter)?,
            track.place(used[1], [0.; 2], meter)?,
        ])
    }

    pub(super) fn strokes(self, scene: &Scene) -> Result<Strokes> {
        let record = self.trace.event(self.event)?;
        let state = record.state;
        let ids = row(self.trace.slice(record.data)?)?;
        let outline = glyph(scene, self.event)?;
        let page = self.device(scene)?;
        let ctm = Frame(enclose(self.trace, state.ctm)?);
        let inner = Frame::glyph(enclose(self.trace, ids)?, I::at(outline.units_per_em))?;
        // 描邊以 binary64 讀取輪廓。TrueType 控制點另有三分之一的捨入，
        // 座標絕對值小於 2¹⁸ 時遠小於 2⁻³² 單位。
        let error = I::at(outline.error).add(I::at(1. / 4_294_967_296.));
        let scale = I::at(stretch(page.compose(ctm)?.compose(inner)?));
        if error.mul(scale).hi > MAX_STROKE_DRIFT {
            return Err(Error::Unsupported);
        }
        Ok(Strokes {
            page: page.0,
            ctm: ctm.0,
            glyph: inner.0,
            clip: enclose(self.trace, state.clip)?,
            width: self.trace.bounds(state.width)?,
            miter: self.trace.bounds(state.miter)?,
        })
    }
}

impl Track<'_> {
    /// `used` 是 binary64 流程的裝置座標，`local` 是字形座標。
    pub(super) fn place(
        &mut self,
        used: [f64; 2],
        local: [f64; 2],
        meter: &mut Meter<'_>,
    ) -> Result<Placed> {
        let mut blur = 0.;
        let (truth, exact) = match &mut self.kind {
            Kind::Points { ids, device, exact } => {
                let &[x, y, ref rest @ ..] = *ids else {
                    return Err(Error::Unsupported);
                };
                *ids = rest;
                let truth = device.point(enclose(self.source.trace, [x, y])?)?;
                let exact = match exact {
                    Some(device) => {
                        let roots = self.source.trace.exact(
                            [x, y],
                            meter.pool,
                            meter.cancel,
                            meter.left,
                        )?;
                        Some(device.point(roots)?)
                    }
                    None => None,
                };
                (truth, exact)
            }
            Kind::Glyph {
                device,
                exact,
                outline,
            } => {
                let exact = match exact {
                    Some(device) => {
                        let [x, y] = local;
                        let x = self::local(outline, x, Q::from_f64)?;
                        let y = self::local(outline, y, Q::from_f64)?;
                        Some(device.point([x, y])?)
                    }
                    None => None,
                };
                let spread = I {
                    lo: -outline.error,
                    hi: outline.error,
                };
                let enclosed = |v| self::local(outline, v, |v| Ok(I::at(v)));
                let bounds = [
                    enclosed(local[0])?.add(spread),
                    enclosed(local[1])?.add(spread),
                ];
                // 解碼誤差無法以精確算術消除，精確模式仍須計入。
                if outline.error > 0. {
                    blur = I::at(outline.error).mul(I::at(stretch(*device))).hi;
                }
                (device.point(bounds)?, exact)
            }
        };
        // 每點的映射與比較都是固定成本。
        let cost = if exact.is_some() { 32 } else { 1 };
        *meter.left = meter.left.checked_sub(cost).ok_or(Error::Limit)?;
        Ok(match exact {
            Some(point) => Placed { point, drift: blur },
            None => Placed {
                point: [Q::from_f64(used[0])?, Q::from_f64(used[1])?],
                drift: drift(used, truth)?,
            },
        })
    }

    /// 來源點數必須與路徑點數相同，否則對應關係不成立。
    pub(super) fn finish(self) -> Result<()> {
        match self.kind {
            Kind::Points { ids: [], .. } | Kind::Glyph { .. } => Ok(()),
            Kind::Points { .. } => Err(Error::Unsupported),
        }
    }
}

/// 單一像素的面積誤差上界。
///
/// 任一像素列最多有 `n` 條邊接近時，誤差不超過 `n(12δ + 44δ²)`。
/// `extra` 計入沒有輪廓、但仍可能在真值中出現的邊。
pub(super) fn slack(
    shapes: &[Shape<'_>],
    drift: f64,
    extra: usize,
    height: usize,
    meter: &mut Meter<'_>,
) -> Result<f64> {
    if drift == 0. {
        return Ok(0.);
    }
    if !(drift > 0. && drift <= MAX_SLACK) {
        return Ok(f64::INFINITY);
    }
    let mut pay = |work: usize| {
        crate::syntax::object::cancelled(meter.cancel)?;
        *meter.left = meter.left.checked_sub(work).ok_or(Error::Limit)?;
        Ok::<(), Error>(())
    };
    let mut change = ManagedVec::<i32>::new(meter.pool);
    pay(height + 1)?;
    change.resize(height + 1, 0)?;
    let limit = i128::try_from(height).map_err(|_| Error::Limit)?;
    let row = |v: i128| usize::try_from(v.clamp(0, limit)).map_err(|_| Error::Limit);
    for shape in shapes {
        for_edges(shape, |[a, b], inner| {
            pay(1)?;
            let [mut low, mut high] = a[1].pixel_bounds()?;
            for point in [b, inner[0], inner[1]] {
                let [floor, ceil] = point[1].pixel_bounds()?;
                low = low.min(floor);
                high = high.max(ceil);
            }
            change[row(low - 1)?] += 1;
            change[row(high + 1)?] -= 1;
            Ok(())
        })?;
    }
    let (mut count, mut most) = (0_i32, 0_i32);
    for &step in change.iter() {
        count += step;
        most = most.max(count);
    }
    let edges = i128::from(most) + i128::try_from(extra).map_err(|_| Error::Limit)?;
    Ok(area(edges, drift))
}

/// `edges` 條邊在單一像素內造成的面積誤差上界。
fn area(edges: i128, drift: f64) -> f64 {
    let d = I::at(drift);
    let each = d.mul(I::at(12.)).add(d.mul(d).mul(I::at(44.)));
    I::integer(edges).mul(each).hi
}

/// 只計外框碰到單一像素的邊，重新取得較緊的上界。
pub(super) fn local_slack(
    shapes: &[Shape<'_>],
    drift: f64,
    cell: [usize; 2],
    work: &mut Work<'_>,
) -> Result<f64> {
    let cell = cell.map(|n| i128::try_from(n).map_err(|_| Error::Limit));
    let cell = [cell[0]?, cell[1]?];
    let mut edges = 0;
    for shape in shapes {
        for_edges(shape, |ends, inner| {
            work.pay(1)?;
            let mut near = true;
            for (k, &cell) in cell.iter().enumerate() {
                let [mut low, mut high] = [f64::INFINITY, f64::NEG_INFINITY];
                for point in ends.iter().chain(&inner) {
                    let value = I::rational(point[k]);
                    low = low.min(value.lo);
                    high = high.max(value.hi);
                }
                let reach = I { lo: low, hi: high }.add(I {
                    lo: -drift,
                    hi: drift,
                });
                near &= reach.hi >= I::integer(cell).lo && reach.lo <= I::integer(cell + 1).hi;
            }
            edges += i128::from(near);
            Ok(())
        })?;
    }
    Ok(area(edges, drift))
}

/// 逐一提供各輪廓的邊，含閉合邊。直線的控制點以終點代替。
pub(super) fn for_edges(
    shape: &Shape<'_>,
    mut visit: impl FnMut([Point; 2], [Point; 2]) -> Result<()>,
) -> Result<()> {
    let mut curves = shape.curves.iter().peekable();
    let mut offset = 0;
    for contour in shape.layer.contours {
        let ends = contour.iter().zip(contour.iter().cycle().skip(1));
        for (i, (&a, &b)) in ends.enumerate() {
            let inner = curves
                .next_if(|curve| curve.end == offset + i + 1)
                .map_or([b; 2], |curve| curve.inner);
            visit([a, b], inner)?;
        }
        offset += contour.len();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::FillRule;
    use crate::render::scan::Layer;

    /// 固定種子的線性同餘亂數，傳回 `[-1, 1)` 的二進位分數。
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> i128 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            i128::from(self.0 >> 44) - (1 << 19)
        }

        fn unit(&mut self) -> Q {
            Q::new(self.next(), 1 << 19).expect("分數")
        }
    }

    /// 多邊形與像素 `[0, 1]²` 交集的有向面積，以逐邊裁切取得。
    fn overlap(polygon: &[Point]) -> Q {
        let mut points = polygon.to_vec();
        for axis in 0..2 {
            for (bound, sign) in [(Q::ZERO, 1), (Q::ONE, -1)] {
                let sign = Q::new(sign, 1).unwrap();
                let depth = |p: Point| p[axis].sub(bound).unwrap().mul(sign).unwrap();
                let mut kept = Vec::new();
                for (i, &a) in points.iter().enumerate() {
                    let b = points[(i + 1) % points.len()];
                    let (u, v) = (depth(a), depth(b));
                    if !u.sign().is_lt() {
                        kept.push(a);
                    }
                    if u.sign().is_lt() != v.sign().is_lt() && u != v {
                        let t = u.div(u.sub(v).unwrap()).unwrap();
                        kept.push(std::array::from_fn(|k| {
                            let step = b[k].sub(a[k]).unwrap().mul(t).unwrap();
                            // 裁切點落在界線上，避免分母逐步累積。
                            if k == axis {
                                bound
                            } else {
                                round(a[k].add(step).unwrap())
                            }
                        }));
                    }
                }
                points = kept;
            }
        }
        let mut twice = I::ZERO;
        for (i, a) in points.iter().enumerate() {
            let b = points[(i + 1) % points.len()];
            let cross =
                I::rational(a[0].mul(b[1]).unwrap()).sub(I::rational(a[1].mul(b[0]).unwrap()));
            twice = twice.add(cross);
        }
        Q::from_f64(twice.lo * 0.5).unwrap()
    }

    /// 裁切點取到 2⁻⁴⁰，遠小於測試使用的偏差。
    fn round(value: Q) -> Q {
        let [low, _] = value.grid(40).expect("格點");
        Q::new(i128::from(low), 1 << 40).expect("分數")
    }

    #[test]
    fn perturbed_outlines_stay_within_the_local_bound() {
        let pool = BufferPool::new(1 << 20);
        let cancel = AtomicBool::new(false);
        let mut random = Random(17);
        let mut largest = 0_f64;
        for exponent in [4, 8, 14] {
            let drift = Q::new(1, 1 << exponent).unwrap();
            for case in 0..200 {
                // 依極角排序的星形輪廓不自交，有向面積就是覆蓋面積。
                let count = 3 + case % 9;
                let center = [random.unit(), random.unit()];
                let mut before = Vec::new();
                let mut after = Vec::new();
                for i in 0..count {
                    let angle = f64::from(i) / f64::from(count) * std::f64::consts::TAU;
                    let radius = Q::new(random.next().abs() + (1 << 17), 1 << 18).unwrap();
                    let direction =
                        [angle.cos(), angle.sin()].map(|v| round(Q::from_f64(v).unwrap()));
                    let point: Point = std::array::from_fn(|k| {
                        round(center[k].add(radius.mul(direction[k]).unwrap()).unwrap())
                    });
                    before.push(point);
                    after.push(std::array::from_fn(|k| {
                        point[k].add(random.unit().mul(drift).unwrap()).unwrap()
                    }));
                }
                let contour = [&before[..]];
                let shape = Shape {
                    layer: Layer {
                        contours: &contour,
                        rule: FillRule::NonZero,
                    },
                    curves: &[],
                };
                let mut work = Work {
                    left: 1 << 16,
                    cancel: &cancel,
                    doubts: crate::render::scan::Doubts::default(),
                };
                let size = 1. / f64::from(1 << exponent);
                let bound = local_slack(&[shape], size, [0, 0], &mut work).unwrap();
                let change = I::rational(overlap(&before).sub(overlap(&after)).unwrap());
                let change = change.hi.max(-change.lo);
                assert!(
                    change <= bound + 1e-9,
                    "δ={size} n={count} {change} > {bound}"
                );
                largest = largest.max(change / bound.max(f64::MIN_POSITIVE));

                // 整列上界不得小於單格上界。
                let mut left = 1 << 16;
                let mut meter = Meter {
                    pool: &pool,
                    cancel: &cancel,
                    left: &mut left,
                };
                let row = slack(&[shape], size, 0, 4, &mut meter).unwrap();
                assert!(row >= bound || size > MAX_SLACK);
            }
        }
        // 上界不能鬆到失去意義。
        assert!(largest > 0.02, "{largest}");
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn oversized_drift_requires_exact_coordinates() {
        let pool = BufferPool::new(1 << 16);
        let cancel = AtomicBool::new(false);
        let mut left = 100;
        let mut meter = Meter {
            pool: &pool,
            cancel: &cancel,
            left: &mut left,
        };
        assert_eq!(slack(&[], 0., 4, 8, &mut meter), Ok(0.));
        assert_eq!(slack(&[], 1., 4, 8, &mut meter), Ok(f64::INFINITY));
        assert_eq!(slack(&[], f64::NAN, 4, 8, &mut meter), Ok(f64::INFINITY));
        let small = slack(&[], 1e-12, 4, 8, &mut meter).unwrap();
        assert!((4.8e-11..4.9e-11).contains(&small), "{small:e}");
        *meter.left = 3;
        assert_eq!(slack(&[], 1e-12, 4, 8, &mut meter), Err(Error::Limit));
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        *meter.left = 100;
        assert!(slack(&[], 1e-12, 4, 8, &mut meter).is_err());
    }
}
