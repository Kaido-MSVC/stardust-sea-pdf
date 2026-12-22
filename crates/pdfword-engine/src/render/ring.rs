//! 軸對齊閉合矩形的實線描邊。外框與內框都是單純輪廓，不需要三角化。
//!
//! 圓接角以三次曲線表示，徑向誤差由區間運算逐段驗證，不信任三角函數的精度。
use super::coverage::Rational as Q;
use super::curve::Cubic;
use super::decimal::{Scalar, aligned};
use super::interval::Interval as I;
use super::numeric::Id;
use super::scan::Point;
use super::source::{Frame, Meter, Precision, Source};
use super::storage::push_charged;
use crate::buffers::ManagedVec;
use crate::content::{Path, PathSegment, Scene};
use crate::{Error, Result};

/// 每個四分之一圓的曲線段數。
const PIECES: usize = 32;

type Unit = [f64; 2];

/// 描邊外框。`outer` 是外框的點數，其後為內框。
pub(super) struct Ring {
    pub(super) points: ManagedVec<Point>,
    pub(super) curves: ManagedVec<Cubic>,
    pub(super) outer: usize,
    pub(super) drift: f64,
}

/// 圓接角與斜切角可另以直角外框計算，供接角影響不到的像素使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outline {
    Square,
    Joined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Corner {
    Miter,
    Round,
    Bevel,
}

/// 裝置座標的中心線矩形，以及兩軸的半線寬。
#[derive(Clone, Copy)]
struct Band<T> {
    low: [T; 2],
    high: [T; 2],
    half: [T; 2],
}

impl<T: Scalar> Band<T> {
    #[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
    /// `ctm` 只含線性項，且每軸只有一項不為零。
    fn new(device: Frame<T>, corners: [T; 4], ctm: [T; 4], width: T) -> Result<Self> {
        let zero = T::integer(0)?;
        let [x0, y0, x1, y1] = corners;
        let (p, q) = (device.point([x0, y0])?, device.point([x1, y1])?);
        let [a, b, c, d] = ctm;
        let [x, y, u, v, ..] = device.compose(Frame([a, b, c, d, zero, zero]))?.0;
        let half = |p: T, q: T| {
            let sum = p.plus(q)?;
            let size = sum.greatest(zero.minus(sum)?);
            size.times(width)?.times(T::HALF)
        };
        Ok(Self {
            low: [p[0].least(q[0]), p[1].least(q[1])],
            high: [p[0].greatest(q[0]), p[1].greatest(q[1])],
            half: [half(x, u)?, half(y, v)?],
        })
    }

    /// 由所在角落與單位偏移取得一點。
    fn vertex(
        &self,
        side: [bool; 2],
        unit: Unit,
        lift: impl Fn(f64) -> Result<T>,
    ) -> Result<[T; 2]> {
        let axis = |k: usize| {
            let center = if side[k] { self.high[k] } else { self.low[k] };
            center.plus(self.half[k].times(lift(unit[k])?)?)
        };
        Ok([axis(0)?, axis(1)?])
    }

    /// 內框在兩軸的寬度。
    fn hole(&self) -> Result<[T; 2]> {
        let axis = |k: usize| {
            let inset = self.half[k].plus(self.half[k])?;
            self.high[k].minus(self.low[k])?.minus(inset)
        };
        Ok([axis(0)?, axis(1)?])
    }
}

fn rotate([x, y]: Unit, quarter: usize) -> Unit {
    match quarter {
        0 => [x, y],
        1 => [-y, x],
        2 => [-x, -y],
        _ => [y, -x],
    }
}

/// 第一象限的單位圓弧，以及曲線與圓弧的最大徑向距離。
fn quarter() -> Result<([[Unit; 4]; PIECES], f64)> {
    let count = f64::from(u32::try_from(PIECES).map_err(|_| Error::Limit)?);
    let step = std::f64::consts::FRAC_PI_2 / count;
    let reach = (step / 4.).tan() * 4. / 3.;
    let mut pieces = [[[0.; 2]; 4]; PIECES];
    let mut start = [1., 0.];
    let mut worst = 0_f64;
    let mut angle = 0.;
    for (index, piece) in pieces.iter_mut().enumerate() {
        angle += step;
        let end = if index + 1 == PIECES {
            [0., 1.]
        } else {
            [angle.cos(), angle.sin()]
        };
        *piece = [
            start,
            [start[0] - reach * start[1], start[1] + reach * start[0]],
            [end[0] + reach * end[1], end[1] - reach * end[0]],
            end,
        ];
        worst = worst.max(deviation(*piece)?);
        start = end;
    }
    Ok((pieces, worst))
}

/// 曲線與單位圓的最大徑向距離。
///
/// `|B|² - 1` 的 Bernstein 係數包住其值域，而 `||B| - 1| ≤ ||B|² - 1|`。
/// `B × B'` 的係數全為正時極角單調，曲線與圓弧可依極角逐點對應。
#[expect(clippy::many_single_char_names, reason = "Bernstein 係數的索引與座標")]
fn deviation(points: [Unit; 4]) -> Result<f64> {
    let points = points.map(|p| p.map(I::at));
    let sum = |terms: &mut dyn Iterator<Item = (i128, I)>, total: i128| {
        terms
            .fold(I::ZERO, |sum, (weight, term)| {
                sum.add(term.mul(I::integer(weight)))
            })
            .div_positive(I::integer(total))
    };
    let mut worst = 0_f64;
    for (k, total) in [1, 6, 15, 20, 15, 6, 1].into_iter().enumerate() {
        let mut terms = (0..4).filter(|&i| i <= k && k - i < 4).map(|i| {
            let ([a, b], [c, d]) = (points[i], points[k - i]);
            let weight = [1, 3, 3, 1];
            (weight[i] * weight[k - i], a.mul(c).add(b.mul(d)))
        });
        let excess = sum(&mut terms, total).sub(I::ONE);
        worst = worst.max(excess.hi).max(-excess.lo);
    }
    for (k, total) in [1, 5, 10, 10, 5, 1].into_iter().enumerate() {
        let mut terms = (0..4).filter(|&i| i <= k && k - i < 3).map(|i| {
            let j = k - i;
            let [a, b] = points[i];
            let [c, d] = [0, 1].map(|n| points[j + 1][n].sub(points[j][n]));
            ([1, 3, 3, 1][i] * [1, 2, 1][j], a.mul(d).sub(b.mul(c)))
        });
        if sum(&mut terms, total).lo <= 0. {
            return Err(Error::InvalidGeometry);
        }
    }
    Ok(worst)
}

fn corner(path: &Path, miter: I, outline: Outline) -> Result<Corner> {
    if outline == Outline::Square {
        return Ok(Corner::Miter);
    }
    match path.line_join {
        1 => Ok(Corner::Round),
        2 => Ok(Corner::Bevel),
        0 => {
            // 直角的斜接長度與線寬之比為 √2。
            let square = miter.mul(miter);
            if square.lo > 2. {
                Ok(Corner::Miter)
            } else if square.hi < 2. {
                Ok(Corner::Bevel)
            } else {
                Err(Error::Unsupported)
            }
        }
        _ => Err(Error::Unsupported),
    }
}

/// 接角是否為完整的直角，此時不需要另外處理角落。
pub(super) fn is_sharp(source: Source<'_>, path: &Path) -> Result<bool> {
    let state = source.trace.event(source.event)?.state;
    let corner = corner(path, source.trace.bounds(state.miter)?, Outline::Joined)?;
    Ok(corner == Corner::Miter)
}

/// 將外包區間換成可用的座標，並記錄與真值的最大距離。
fn settle(truth: [I; 2], drift: &mut f64) -> Result<Point> {
    let mut point = [Q::ZERO; 2];
    for (slot, bound) in point.iter_mut().zip(truth) {
        let used = bound.lo.midpoint(bound.hi);
        let gap = bound.sub(I::at(used));
        *drift = drift.max(gap.hi).max(-gap.lo);
        *slot = Q::from_f64(used)?;
    }
    Ok(point)
}

fn enclosed(source: Source<'_>, scene: &Scene, roots: [Id; 9]) -> Result<Band<I>> {
    let mut values = [I::ZERO; 9];
    for (slot, id) in values.iter_mut().zip(roots) {
        *slot = source.trace.bounds(id)?;
    }
    let [x0, y0, x1, y1, a, b, c, d, width] = values;
    Band::new(source.device(scene)?, [x0, y0, x1, y1], [a, b, c, d], width)
}

/// 四個圓角所在的方塊，向外擴大 2⁻²⁰ 像素以涵蓋座標偏差。
///
/// 呼叫端已由 [`build`] 確認路徑與變換在此範圍。
pub(super) fn corners(source: Source<'_>, scene: &Scene) -> Result<[[[f64; 2]; 2]; 4]> {
    const MARGIN: f64 = 1. / 1_048_576.;
    let record = source.trace.event(source.event)?;
    let &[ax, ay, _, _, cx, cy, _, _] = source.trace.slice(record.data)? else {
        return Err(Error::Unsupported);
    };
    let [a, b, c, d, ..] = record.state.ctm;
    let roots = [ax, ay, cx, cy, a, b, c, d, record.state.width];
    let band = enclosed(source, scene, roots)?;
    let margin = I {
        lo: -MARGIN,
        hi: MARGIN,
    };
    let mut boxes = [[[0.; 2]; 2]; 4];
    let sides = [[true, true], [false, true], [false, false], [true, false]];
    for (slot, side) in boxes.iter_mut().zip(sides) {
        for k in 0..2 {
            let (center, outer) = if side[k] {
                (band.high[k], band.high[k].add(band.half[k]))
            } else {
                (band.low[k], band.low[k].sub(band.half[k]))
            };
            if center.hi - center.lo > MARGIN || outer.hi - outer.lo > MARGIN {
                return Err(Error::Unsupported);
            }
            let (center, outer) = (center.add(margin), outer.add(margin));
            slot[0][k] = center.lo.min(outer.lo);
            slot[1][k] = center.hi.max(outer.hi);
        }
    }
    Ok(boxes)
}

/// 建立外框。不在此範圍的描邊回傳 `Unsupported`。
pub(super) fn build(
    source: Source<'_>,
    scene: &Scene,
    path: &Path,
    outline: Outline,
    meter: &mut Meter<'_>,
) -> Result<Ring> {
    let record = source.trace.event(source.event)?;
    let state = record.state;
    let &[ax, ay, bx, by, cx, cy, dx, dy] = source.trace.slice(record.data)? else {
        return Err(Error::Unsupported);
    };
    let closed = matches!(
        path.segments.as_slice(),
        [
            PathSegment::Move(_),
            PathSegment::Line(_),
            PathSegment::Line(_),
            PathSegment::Line(_),
            PathSegment::Close,
        ]
    );
    let [a, b, c, d, ..] = state.ctm;
    let straight = [b, c] == [Id::ZERO; 2] || [a, d] == [Id::ZERO; 2];
    if !closed || !straight || !path.dash.is_empty() {
        return Err(Error::Unsupported);
    }
    if !aligned(
        source.trace,
        &[[ay, by], [bx, cx], [cy, dy], [dx, ax]],
        meter,
    )? && !aligned(
        source.trace,
        &[[ax, bx], [by, cy], [cx, dx], [dy, ay]],
        meter,
    )? {
        return Err(Error::Unsupported);
    }
    let corner = corner(path, source.trace.bounds(state.miter)?, outline)?;
    let roots = [ax, ay, cx, cy, a, b, c, d, state.width];
    let band = enclosed(source, scene, roots)?;
    // 線寬零、退化矩形及無法確定是否有內框的情況都不在此範圍。
    let certain = (0..2).all(|k| band.half[k].lo > 0. && band.high[k].sub(band.low[k]).lo > 0.);
    let hole = band.hole()?;
    let hollow = hole.iter().all(|v| v.lo > 0.);
    if !certain || !(hollow || hole.iter().any(|v| v.hi < 0.)) {
        return Err(Error::Unsupported);
    }
    let exact = match source.exact_device(scene, meter)? {
        Some(device) if source.precision == Precision::Exact => {
            let [x0, y0, x1, y1, a, b, c, d, width] =
                source
                    .trace
                    .exact(roots, meter.pool, meter.cancel, meter.left)?;
            Some(Band::new(device, [x0, y0, x1, y1], [a, b, c, d], width)?)
        }
        _ => None,
    };
    draw(&band, exact.as_ref(), corner, meter)
}

/// 依序加入外框與內框的頂點。`exact` 存在時改用精確座標。
fn draw(
    band: &Band<I>,
    exact: Option<&Band<Q>>,
    corner: Corner,
    meter: &mut Meter<'_>,
) -> Result<Ring> {
    let mut ring = Ring {
        points: ManagedVec::new(meter.pool),
        curves: ManagedVec::new(meter.pool),
        outer: 0,
        drift: 0.,
    };
    let mut rounding = 0.;
    let place = |ring: &mut Ring, side: [bool; 2], unit: Unit, meter: &mut Meter<'_>| {
        let point = match exact {
            Some(band) => band.vertex(side, unit, Q::from_f64)?,
            None => settle(band.vertex(side, unit, |v| Ok(I::at(v)))?, &mut ring.drift)?,
        };
        *meter.left = meter.left.checked_sub(4).ok_or(Error::Limit)?;
        Ok::<Point, Error>(point)
    };
    let (arcs, radial) = if corner == Corner::Round {
        *meter.left = meter.left.checked_sub(64 * PIECES).ok_or(Error::Limit)?;
        quarter()?
    } else {
        ([[[0.; 2]; 4]; PIECES], 0.)
    };
    for (turn, side) in [[true, true], [false, true], [false, false], [true, false]]
        .into_iter()
        .enumerate()
    {
        let ends: &[Unit] = match corner {
            Corner::Miter => &[[1., 1.]],
            Corner::Bevel => &[[1., 0.], [0., 1.]],
            Corner::Round => &[[1., 0.]],
        };
        for &unit in ends {
            let point = place(&mut ring, side, rotate(unit, turn), meter)?;
            push_charged(&mut ring.points, point, meter.pool, meter.left)?;
        }
        if corner == Corner::Round {
            for &[_, b, c, d] in &arcs {
                let mut next = |unit| place(&mut ring, side, rotate(unit, turn), meter);
                let (inner, end) = ([next(b)?, next(c)?], next(d)?);
                let curve = Cubic {
                    end: ring.points.len(),
                    inner,
                };
                push_charged(&mut ring.curves, curve, meter.pool, meter.left)?;
                push_charged(&mut ring.points, end, meter.pool, meter.left)?;
            }
            rounding = band.half[0].max(band.half[1]).mul(I::at(radial)).hi;
        }
    }
    ring.outer = ring.points.len();
    // 呼叫端已排除無法確定有沒有內框的情況。
    if band.hole()?.iter().all(|v| v.lo > 0.) {
        for side in [[true, true], [true, false], [false, false], [false, true]] {
            let inward = side.map(|high| if high { -1. } else { 1. });
            let point = place(&mut ring, side, inward, meter)?;
            push_charged(&mut ring.points, point, meter.pool, meter.left)?;
        }
    }
    // 圓弧本身沒有有理座標，精確模式仍保留已驗證的徑向誤差。
    if rounding > 0. {
        ring.drift = I::at(ring.drift).add(I::at(rounding)).hi;
    }
    Ok(ring)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_arc_is_certified_and_rejects_reversed_curves() {
        let (pieces, worst) = quarter().expect("圓弧");
        assert_eq!((pieces[0][0], pieces[PIECES - 1][3]), ([1., 0.], [0., 1.]));
        assert!(worst > 0. && worst < 1e-10, "{worst:e}");
        let [a, b, c, d] = pieces[3];
        assert!(deviation([d, c, b, a]).is_err());
        // 弦不是圓弧，誤差必須反映弓形高度。
        let third = |t: f64| [a[0] + (d[0] - a[0]) * t, a[1] + (d[1] - a[1]) * t];
        assert!(deviation([a, third(1. / 3.), third(2. / 3.), d]).expect("極角單調") > 1e-4);
    }
}
