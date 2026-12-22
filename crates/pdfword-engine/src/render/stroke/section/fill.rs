//! 以單調列帶計算任意輪廓的填色。活動集合、交點隔離與積分沿用描邊核心，
//! 但不假設輪廓方向或彼此關係，並依每層的填色規則判定內外。
//!
//! 曲線以弦代替。弦到曲線的直線同倫掃過的區域，包含所有繞數可能不同的點，
//! 因此面積誤差的上界與填色規則、輪廓方向及重疊方式無關。
use super::{
    Affine, BUILD, Edge, Error, Grid, I, ID, ManagedVec, Meter, OUTPUT, REFINE, Result, Trial,
    Vector, abs, center, cross, extent, hull, span, sub, up, width,
};
use crate::buffers::BufferPool;
use crate::content::FillRule;
use crate::render::curve::{self, Shape};
use crate::render::scan::{Doubt, Settings, Work};
use crate::render::source;
use std::ops::Range;
use std::rc::Rc;

/// 同時相交的輪廓層數，含裁切。
pub(super) const LAYERS: usize = 8;
/// 首輪每條弦的面積誤差，之後逐輪縮小。
const START: f64 = 1. / 8192.;
const PASSES: usize = 7;
const DEPTH: u8 = 24;

/// 各層的填色規則。描邊只有一層，且使用非零規則。
#[derive(Clone, Copy)]
pub(super) struct Rules {
    even_odd: [bool; LAYERS],
    count: u8,
}

impl Rules {
    pub(super) const STROKE: Self = Self {
        even_odd: [false; LAYERS],
        count: 1,
    };

    fn new(shapes: &[Shape<'_>]) -> Option<Self> {
        if shapes.is_empty() || shapes.len() > LAYERS {
            return None;
        }
        let mut even_odd = [false; LAYERS];
        for (flag, shape) in even_odd.iter_mut().zip(shapes) {
            *flag = matches!(shape.layer.rule, FillRule::EvenOdd);
        }
        Some(Self {
            even_odd,
            count: u8::try_from(shapes.len()).ok()?,
        })
    }
}

/// 由左至右累計的各層繞數。
#[derive(Clone, Copy, Default)]
pub(super) struct Winding {
    counts: [i32; LAYERS],
    inside: u8,
}

impl Winding {
    /// 越過一條邊，回傳是否位於所有層的內部。
    pub(super) fn cross(&mut self, edge: Edge, rules: &Rules) -> bool {
        let layer = usize::from(edge.layer);
        let count = &mut self.counts[layer];
        let filled = |n: i32| {
            if rules.even_odd[layer] {
                n % 2 != 0
            } else {
                n != 0
            }
        };
        let before = filled(*count);
        *count += edge.weight;
        match (before, filled(*count)) {
            (false, true) => self.inside += 1,
            (true, false) => self.inside -= 1,
            _ => {}
        }
        self.inside == rules.count
    }

    /// 封閉輪廓的右側必須回到零。
    pub(super) fn is_closed(&self) -> bool {
        self.counts == [0; LAYERS]
    }
}

type Points = [Vector; 4];

/// 弦與曲線之間的面積上界。
///
/// 令 Dᵢ 為控制點的二階差分，L 為弦，則 B″ 落在 6D₀ 與 6D₁ 之間，且
/// B(u)−L(u) = −∫G(u,v)B″(v)dv，其中 Green 函數非負，∫G dv = u(1−u)/2。
/// 直線同倫的面積不超過 ∫|L×(B−L)| + ½|(B′−L)×(B−L)| du。第一項至多為
/// max|Dᵢ×L|/2。第二項使用 |B′−L| ≤ 3D 與 |B−L| ≤ 3D·u(1−u)，至多為
/// ¾D²，其中 D = max‖Dᵢ‖₂。
fn deviation(p: &Points) -> f64 {
    let chord = sub(p[3], p[0]);
    let (mut across, mut square) = (0_f64, 0_f64);
    for i in 0..2 {
        let second: Vector = std::array::from_fn(|k| {
            let twice = p[i + 1][k].mul(I::at(2.));
            p[i][k].sub(twice).add(p[i + 2][k])
        });
        across = across.max(abs(cross(second, chord)));
        square = square.max(second[0].mul(second[0]).add(second[1].mul(second[1])).hi);
    }
    let bound = I::at(across).mul(I::at(0.5));
    bound.add(I::at(square).mul(I::at(0.75))).hi
}

fn halves(p: &Points) -> [Points; 2] {
    let mid = |a: Vector, b: Vector| -> Vector {
        std::array::from_fn(|k| a[k].add(b[k]).mul(I::at(0.5)))
    };
    let [a, b, c] = [mid(p[0], p[1]), mid(p[1], p[2]), mid(p[2], p[3])];
    let [d, e] = [mid(a, b), mid(b, c)];
    let f = mid(d, e);
    [[p[0], a, d, f], [f, e, c, p[3]]]
}

fn bounds(p: &Points) -> Vector {
    std::array::from_fn(|k| p.iter().fold(p[0][k], |all, v| hull(all, v[k])))
}

impl Trial<'_> {
    /// 外框是否碰到仍未決定的像素。
    fn touches_pending(&mut self, area: Vector) -> Result<bool> {
        let [xs, ys] = [0, 1].map(|k| {
            let range = span(area[k], self.grid.hi[k]);
            range.start.max(self.grid.lo[k])..range.end
        });
        for y in ys {
            self.meter.pay(REFINE, 1)?;
            for x in xs.clone() {
                self.meter.pay(REFINE, 1)?;
                if self.grid.pending[self.grid.id(x, y)] {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// 加入一條弦。`error` 是弦與曲線之間的面積，已知不影響未決像素時為空。
    fn chord(
        &mut self,
        [a, b]: [Vector; 2],
        area: Vector,
        layer: u8,
        error: Option<f64>,
    ) -> Result<()> {
        self.meter.pay(BUILD, 1)?;
        if let Some(error) = error {
            // 端點取區間中值，另計端點移動掃過的面積。
            let shift = I::at(a.into_iter().chain(b).map(width).fold(0., f64::max));
            let twice = shift.mul(I::at(2.));
            let moved = twice.mul(I::at(extent(sub(b, a))).add(twice));
            let total = moved.add(I::at(error)).hi;
            if total > 0. {
                let pad = I {
                    lo: -shift.hi,
                    hi: shift.hi,
                };
                self.charge(area.map(|v| v.add(pad)), total)?;
            }
        }
        let (mut start, mut end, mut weight) = (a.map(center), b.map(center), 1);
        if start[1] > end[1] {
            std::mem::swap(&mut start, &mut end);
            weight = -1;
        }
        if start[1] < end[1] && self.has_wanted(start[1], end[1])? {
            if self.edges.len() >= self.max_edges {
                return Err(Error::Limit);
            }
            let edge = Edge {
                start,
                end,
                weight,
                layer,
            };
            self.meter.push(BUILD, &mut self.edges, edge, self.pool)?;
        }
        Ok(())
    }

    /// 高度範圍內是否有仍需計算的列。
    fn has_wanted(&self, low: f64, high: f64) -> Result<bool> {
        let rows = span(I { lo: low, hi: high }, self.grid.hi[1]);
        let first = rows.start.max(self.grid.lo[1]);
        if first >= rows.end {
            return Ok(false);
        }
        let row = |y: usize| {
            let i = y - self.grid.lo[1];
            self.wanted.get(i).copied().ok_or(Error::InvalidGeometry)
        };
        Ok(row(first)? != row(rows.end)?)
    }

    /// 依未決像素更新需要計算的列。
    pub(super) fn choose_rows(&mut self) -> Result<()> {
        self.wanted.truncate(0);
        let mut total = 0;
        self.meter.push(BUILD, &mut self.wanted, total, self.pool)?;
        for y in self.grid.lo[1]..self.grid.hi[1] {
            let mut found = false;
            for x in self.grid.lo[0]..self.grid.hi[0] {
                self.meter.pay(REFINE, 1)?;
                found |= self.grid.pending[self.grid.id(x, y)];
            }
            total += u32::from(found);
            self.meter.push(BUILD, &mut self.wanted, total, self.pool)?;
        }
        Ok(())
    }

    fn curve(&mut self, p: Points, layer: u8, depth: u8) -> Result<()> {
        self.meter.pay(BUILD, 1)?;
        let area = bounds(&p);
        if !self.touches_pending(area)? {
            // 弦與曲線都在外框內，框外每一點的繞數不變。
            return self.chord([p[0], p[3]], area, layer, None);
        }
        let error = deviation(&p);
        if !error.is_finite() {
            return Err(Error::Unsupported);
        }
        if error <= self.tol {
            return self.chord([p[0], p[3]], area, layer, Some(error));
        }
        if depth == DEPTH {
            return Err(Error::Limit);
        }
        for half in halves(&p) {
            self.curve(half, layer, depth + 1)?;
        }
        Ok(())
    }

    fn contours(&mut self, shapes: &[Shape<'_>]) -> Result<()> {
        for (layer, shape) in shapes.iter().enumerate() {
            let layer = u8::try_from(layer).map_err(|_| Error::Limit)?;
            source::for_edges(shape, |[a, b], inner| {
                let p = [a, inner[0], inner[1], b].map(|v| v.map(I::rational));
                if inner == [b; 2] {
                    self.chord([p[0], p[3]], bounds(&p), layer, Some(0.))
                } else {
                    self.curve(p, layer, 0)
                }
            })?;
        }
        Ok(())
    }

    /// 量化未決像素，回傳剩餘數量。`slack` 為座標偏差的面積上界。
    fn quantize(&mut self, slack: f64, work: &mut Work<'_>) -> Result<usize> {
        let mut left = 0;
        for y in self.grid.lo[1]..self.grid.hi[1] {
            for x in self.grid.lo[0]..self.grid.hi[0] {
                self.meter.pay(OUTPUT, 1)?;
                let i = self.grid.id(x, y);
                if !self.grid.pending[i] {
                    continue;
                }
                let e = std::mem::take(&mut self.grid.err[i]);
                let area = self.grid.area[i].add(I { lo: -e, hi: e });
                if !(area.lo.is_finite() && area.hi.is_finite()) || area.hi < 0. || area.lo > 1. {
                    return Err(Error::InvalidGeometry);
                }
                let Some(byte) = curve::quantize(area.unit())? else {
                    left += 1;
                    continue;
                };
                if !curve::confirmed(area, slack)? {
                    work.doubts.push(Doubt { cell: [x, y], area })?;
                }
                self.grid.pending[i] = false;
                self.grid.bytes[i] = byte;
            }
        }
        Ok(left)
    }
}

/// 計算 `cells` 內每個像素的 A8。工作量全部由 `work` 支付。
///
/// 層數超出範圍，或各輪結束仍有未決像素時回傳 `false`，不寫出任何像素。
pub(in crate::render) fn render(
    shapes: &[Shape<'_>],
    [cols, rows]: [Range<usize>; 2],
    limits: Settings,
    pool: &Rc<BufferPool>,
    work: &mut Work<'_>,
    put: impl FnMut(usize, usize, u8) -> Result<()>,
) -> Result<bool> {
    let Some(rules) = Rules::new(shapes) else {
        return Ok(false);
    };
    let available = work.left;
    let mut meter = Meter::limited(work.cancel, available, available);
    let grid = Grid::new(
        pool,
        &mut meter,
        [cols.start, rows.start],
        [cols.end, rows.end],
    )?;
    let mut trial = Trial {
        meter,
        pool,
        map: Affine::new(ID)?,
        r: 0.,
        det: I::ONE,
        edges: ManagedVec::new(pool),
        grid,
        tol: START,
        passes: 0,
        rules,
        max_edges: limits.edges,
        wanted: ManagedVec::new(pool),
    };
    let result = solve(&mut trial, shapes, limits.slack, work, put);
    work.left = trial.meter.left;
    result
}

fn solve(
    trial: &mut Trial<'_>,
    shapes: &[Shape<'_>],
    slack: f64,
    work: &mut Work<'_>,
    mut put: impl FnMut(usize, usize, u8) -> Result<()>,
) -> Result<bool> {
    for _ in 0..PASSES {
        trial.passes += 1;
        trial.edges.truncate(0);
        trial.choose_rows()?;
        trial.contours(shapes)?;
        trial.scan()?;
        let left = trial.quantize(slack, work)?;
        #[cfg(test)]
        if std::env::var_os("P3_FILL_TRACE").is_some() {
            println!(
                "fill pass={} edges={} pending={left} counts={:?} left={}",
                trial.passes,
                trial.edges.len(),
                trial.meter.counts,
                trial.meter.left
            );
        }
        if left == 0 {
            for y in trial.grid.lo[1]..trial.grid.hi[1] {
                for x in trial.grid.lo[0]..trial.grid.hi[0] {
                    trial.meter.pay(OUTPUT, 1)?;
                    put(x, y, trial.grid.bytes[trial.grid.id(x, y)])?;
                }
            }
            return Ok(true);
        }
        trial.tol = up(trial.tol / 8.);
    }
    Ok(false)
}
