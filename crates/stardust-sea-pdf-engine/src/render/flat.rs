//! f64 面積覆蓋填色核心，契約見 ADR-019。
//!
//! 曲線攤平成弦，逐像素列在端點與交點分帶。帶內各邊的左右順序固定，
//! 依繞數規則找出填色邊界後，只對邊界累加帶號面積。
//! 自交、重疊、反向與孔洞因此不需要特殊處理。裁切路徑是另一層，與填色層取交集。
//!
//! 工作量超過上限的事件會重建一次，改以每列固定的取樣線計算，契約見 ADR-038。
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use super::storage::push;
use crate::buffers::{BufferPool, ManagedVec};
use crate::content::{FillRule, PathSegment};
use crate::syntax::object::cancelled;
use crate::{Error, Result};

pub(super) mod stroke;

pub(super) type Point = [f64; 2];
/// 裝置座標的裁切矩形 `[左, 上, 右, 下]`。
pub(super) type Window = [f64; 4];

/// 弦與曲線的最大距離，單位為裝置像素。
pub(super) const TOLERANCE: f64 = 1. / 256.;
/// 裝置座標的絕對值上限。此範圍內 f64 的間距小於 2⁻²⁹ 像素。
const MAX_COORDINATE: f64 = 1e7;
/// 填色加上裁切鏈的層數上限。
pub(super) const MAX_LAYERS: usize = 16;
/// 低於此高度的邊對面積沒有可見影響，略過以免斜率溢位。
const MIN_HEIGHT: f64 = 1e-12;
/// 交點與帶界的最小距離，確保每次切分都有進展。
const MIN_BAND: f64 = 1e-9;

/// 改用取樣時每列的取樣線數。
const SAMPLES: u8 = 32;
/// 本頁已改用取樣後，每個事件先以原方法試算的工作量。
const PROBE: usize = 1 << 16;
/// 取樣線上每個交點的工作量，含計算位置與排序。
const CROSSING: usize = 14;
/// 取樣線落在略過的水平邊時，往下移動再試的次數。
const NUDGES: u8 = 4;

/// 單一像素列中 A8 相同的連續像素，範圍為 `[start, end)`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Run {
    pub(super) y: usize,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) alpha: u8,
}

/// 目前事件的計算方式。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 本頁還沒有事件超過上限。
    Exact,
    /// 本頁已有事件改用取樣，之後的事件先以小額度試算精確面積。
    Probe,
    Sampled,
}

/// 單一事件與整頁共用的工作量。兩者只減不增，失敗後不能重試取得新額度。
pub(super) struct Meter<'a> {
    page: usize,
    event: usize,
    ceiling: usize,
    /// 整頁原本的額度。
    whole: usize,
    spent: usize,
    mode: Mode,
    cancel: &'a AtomicBool,
}

impl<'a> Meter<'a> {
    pub(super) fn new(page: usize, ceiling: usize, cancel: &'a AtomicBool) -> Self {
        Self {
            page,
            event: ceiling,
            ceiling,
            whole: page,
            spent: 0,
            mode: Mode::Exact,
            cancel,
        }
    }

    /// 開始下一個事件。
    pub(super) fn next(&mut self) {
        self.event = self.ceiling;
        if self.mode == Mode::Sampled {
            self.mode = Mode::Probe;
        }
    }

    #[inline]
    pub(super) fn pay(&mut self, amount: usize) -> Result<()> {
        cancelled(self.cancel)?;
        self.event = self.event.checked_sub(amount).ok_or(Error::Limit)?;
        self.page = self.page.checked_sub(amount).ok_or(Error::Limit)?;
        self.spent += amount;
        Ok(())
    }

    /// 本頁已有事件改用取樣。
    pub(super) fn sampling(&self) -> bool {
        self.mode != Mode::Exact
    }

    /// 改用取樣重算目前的事件。單一事件取得新的額度。
    ///
    /// 整頁的額度只在第一次調整：用盡時補足八分之一，其餘情況至多保留四分之三，
    /// 避免原本很快失敗的頁面花更多時間。
    pub(super) fn sample(&mut self) {
        if !self.sampling() {
            self.page = self.page.clamp(self.whole / 8, self.whole / 4 * 3);
        }
        self.mode = Mode::Sampled;
        self.event = self.ceiling;
    }

    pub(super) fn cancel_flag(&self) -> &'a AtomicBool {
        self.cancel
    }

    /// 整頁已用的工作量。
    pub(super) fn spent(&self) -> usize {
        self.spent
    }
}

#[derive(Clone, Copy)]
struct Edge {
    x: f64,
    top: f64,
    bottom: f64,
    slope: f64,
    weight: i32,
    layer: usize,
}

impl Edge {
    fn at(&self, y: f64) -> f64 {
        self.x + (y - self.top) * self.slope
    }
}

/// 一條邊在目前帶內的頂端與底端位置。
#[derive(Clone, Copy)]
struct Cut {
    top: f64,
    bottom: f64,
    weight: i32,
    layer: usize,
}

/// 取樣線上的一個交點，依位置、圖層、繞數排列。
///
/// 高 32 位元是相對於視窗左緣的位置，接著各 16 位元是圖層與繞數。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Mark(u64);

impl Mark {
    /// 位置的單位為 2⁻¹⁶ 像素。輸出邊長至多 4,096，不會超出 32 位元。
    const SCALE: f64 = 65536.;
    const BIAS: i32 = 1 << 15;

    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "呼叫端保證位置在視窗內，超出時飽和"
    )]
    fn pack(x: f64, layer: usize, weight: i32) -> Result<Self> {
        let layer = u16::try_from(layer).map_err(|_| Error::Limit)?;
        // 加上偏移，讓負的繞數也依大小排列。
        let weight = weight.checked_add(Self::BIAS).ok_or(Error::Limit)?;
        let weight = u16::try_from(weight).map_err(|_| Error::Limit)?;
        let place = (x * Self::SCALE) as u32;
        Ok(Self(
            u64::from(place) << 32 | u64::from(layer) << 16 | u64::from(weight),
        ))
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "依 pack 的配置取出各欄位"
    )]
    fn unpack(self) -> (f64, usize, i32) {
        let weight = i32::from(self.0 as u16) - Self::BIAS;
        let layer = usize::from((self.0 >> 16) as u16);
        let place = (self.0 >> 32) as u32;
        (f64::from(place) / Self::SCALE, layer, weight)
    }
}

/// 所有層都在內側。
#[inline]
fn covered(winding: &[i32], rules: &[FillRule], layers: usize) -> bool {
    let mut pairs = winding.iter().zip(rules).take(layers);
    pairs.all(|(&n, rule)| match rule {
        FillRule::NonZero => n != 0,
        FillRule::EvenOdd => n % 2 != 0,
    })
}

const EMPTY: Window = [
    f64::INFINITY,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NEG_INFINITY,
];

pub(super) fn meet(a: Window, b: Window) -> Window {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

/// 各緩衝區跨事件重複使用，全部計入文件池。
pub(super) struct Raster<'a> {
    pool: &'a Rc<BufferPool>,
    pub(super) meter: Meter<'a>,
    max_edges: usize,
    edges: ManagedVec<Edge>,
    active: ManagedVec<usize>,
    breaks: ManagedVec<f64>,
    cuts: ManagedVec<Cut>,
    /// 通過目前取樣線的邊。
    live: ManagedVec<Edge>,
    marks: ManagedVec<Mark>,
    /// 取樣線在視窗左緣的繞數。
    before: [i32; MAX_LAYERS],
    area: ManagedVec<f64>,
    rules: [FillRule; MAX_LAYERS],
    hulls: [Window; MAX_LAYERS],
    layers: usize,
}

impl<'a> Raster<'a> {
    pub(super) fn new(pool: &'a Rc<BufferPool>, meter: Meter<'a>, max_edges: usize) -> Self {
        Self {
            pool,
            meter,
            max_edges,
            edges: ManagedVec::new(pool),
            active: ManagedVec::new(pool),
            breaks: ManagedVec::new(pool),
            cuts: ManagedVec::new(pool),
            live: ManagedVec::new(pool),
            marks: ManagedVec::new(pool),
            before: [0; MAX_LAYERS],
            area: ManagedVec::new(pool),
            rules: [FillRule::NonZero; MAX_LAYERS],
            hulls: [EMPTY; MAX_LAYERS],
            layers: 0,
        }
    }

    /// 是否還沒有任何一層。
    pub(super) fn is_empty(&self) -> bool {
        self.layers == 0
    }

    pub(super) fn clear(&mut self) {
        self.edges.truncate(0);
        self.layers = 0;
    }

    /// 之後的邊都屬於新的一層。結果是所有層的交集。
    pub(super) fn layer(&mut self, rule: FillRule) -> Result<()> {
        *self.rules.get_mut(self.layers).ok_or(Error::Limit)? = rule;
        self.hulls[self.layers] = EMPTY;
        self.layers += 1;
        Ok(())
    }

    /// 加入一條有向邊。呼叫端負責讓每一層的邊都構成封閉輪廓。
    pub(super) fn edge(&mut self, a: Point, b: Point, weight: i32) -> Result<()> {
        // NaN 與無限大都不滿足比較。
        if !a.iter().chain(&b).all(|v| v.abs() <= MAX_COORDINATE) {
            return Err(Error::InvalidGeometry);
        }
        self.meter.pay(1)?;
        let layer = self.layers.checked_sub(1).ok_or(Error::InvalidGeometry)?;
        let (p, q, weight) = if a[1] <= b[1] {
            (a, b, weight)
        } else {
            (b, a, -weight)
        };
        let hull = &mut self.hulls[layer];
        *hull = [
            hull[0].min(p[0]).min(q[0]),
            hull[1].min(p[1]),
            hull[2].max(p[0]).max(q[0]),
            hull[3].max(q[1]),
        ];
        let height = q[1] - p[1];
        if height < MIN_HEIGHT {
            return Ok(());
        }
        if self.edges.len() >= self.max_edges {
            return Err(Error::Limit);
        }
        let edge = Edge {
            x: p[0],
            top: p[1],
            bottom: q[1],
            slope: (q[0] - p[0]) / height,
            weight,
            layer,
        };
        push(&mut self.edges, edge, self.pool)
    }

    fn cubic(&mut self, points: [Point; 4]) -> Result<()> {
        let mut last = points[0];
        let n = pieces(points, TOLERANCE)?;
        for i in 1..=n {
            let next = if i == n {
                points[3]
            } else {
                evaluate(points, f64::from(i) / f64::from(n))
            };
            self.edge(last, next, 1)?;
            last = next;
        }
        Ok(())
    }

    /// 將路徑加入目前的層。未閉合的子路徑依填色規則自動閉合。
    pub(super) fn path(
        &mut self,
        segments: &[PathSegment],
        map: impl Fn(Point) -> Result<Point>,
    ) -> Result<()> {
        let Some((&PathSegment::Move(first), rest)) = segments.split_first() else {
            return if segments.is_empty() {
                Ok(())
            } else {
                Err(Error::InvalidGeometry)
            };
        };
        let mut start = map(first)?;
        let mut last = start;
        for segment in rest {
            match *segment {
                PathSegment::Move(p) => {
                    self.edge(last, start, 1)?;
                    start = map(p)?;
                    last = start;
                }
                PathSegment::Line(p) => {
                    let p = map(p)?;
                    self.edge(last, p, 1)?;
                    last = p;
                }
                PathSegment::Cubic([b, c, d]) => {
                    let end = map(d)?;
                    self.cubic([last, map(b)?, map(c)?, end])?;
                    last = end;
                }
                PathSegment::Close => {
                    self.edge(last, start, 1)?;
                    last = start;
                }
            }
        }
        self.edge(last, start, 1)
    }

    /// 將目前各層的交集轉為 A8 區間。`window` 必須位於畫布內。
    pub(super) fn render(&mut self, window: Window, runs: &mut ManagedVec<Run>) -> Result<()> {
        runs.truncate(0);
        let window = self.hulls[..self.layers]
            .iter()
            .fold(window, |w, &hull| meet(w, hull));
        let [left, top, right, bottom] = window;
        if self.layers == 0 || !(left < right && top < bottom) {
            return Ok(());
        }
        if left < 0. || top < 0. {
            return Err(Error::InvalidGeometry);
        }
        self.meter.pay(self.edges.len())?;
        self.edges.sort_unstable_by(|a, b| a.top.total_cmp(&b.top));
        match self.meter.mode {
            Mode::Exact => self.exact(window, runs),
            Mode::Sampled => self.sampled(window, runs),
            Mode::Probe => {
                let rest = self.meter.event.saturating_sub(PROBE);
                self.meter.event -= rest;
                let result = self.exact(window, runs);
                self.meter.event += rest;
                result
            }
        }
    }

    /// 清空上一次留下的狀態，回傳最左的像素與像素數。
    fn begin(
        &mut self,
        [left, _, right, _]: Window,
        runs: &mut ManagedVec<Run>,
    ) -> Result<[usize; 2]> {
        let origin = cell(left)?;
        let columns = cell(right.ceil())? - origin;
        runs.truncate(0);
        self.active.truncate(0);
        self.live.truncate(0);
        self.area.truncate(0);
        self.area.resize(columns + 2, 0.)?;
        Ok([origin, columns])
    }

    /// 逐帶計算精確的覆蓋面積。
    fn exact(&mut self, window: Window, runs: &mut ManagedVec<Run>) -> Result<()> {
        let [left, top, right, bottom] = window;
        let [origin, columns] = self.begin(window, runs)?;
        let mut next = 0;
        for row in cell(top)?..cell(bottom.ceil())? {
            let line = coordinate(row)?;
            let (from, to) = (line.max(top), (line + 1.).min(bottom));
            self.meter.pay(1 + columns + self.active.len())?;
            self.activate(&mut next, [from, to])?;
            if self.active.is_empty() {
                continue;
            }
            self.row(from, to, coordinate(origin)?, [left, right])?;
            self.emit(row, origin, columns, runs)?;
        }
        Ok(())
    }

    /// 每列只計算固定的取樣線，水平方向仍是精確的覆蓋長度。
    fn sampled(&mut self, window: Window, runs: &mut ManagedVec<Run>) -> Result<()> {
        let [left, top, right, bottom] = window;
        let [origin, columns] = self.begin(window, runs)?;
        let mut next = 0;
        for row in cell(top)?..cell(bottom.ceil())? {
            let line = coordinate(row)?;
            let (from, to) = (line.max(top), (line + 1.).min(bottom));
            self.meter.pay(1 + columns)?;
            let height = (to - from) / f64::from(SAMPLES);
            for i in 0..SAMPLES {
                let y = from + height * (f64::from(i) + 0.5);
                self.slice(&mut next, [y, height], [left, right])?;
                self.strip(height, coordinate(origin)?, [left, right])?;
            }
            self.emit(row, origin, columns, runs)?;
        }
        Ok(())
    }

    /// 取得通過取樣線 `y` 的邊，由左至右排列。
    ///
    /// 加入時略過的水平邊會留下極小的缺口。取樣線剛好落在缺口時輪廓沒有閉合，
    /// 整列會填錯，因此往下移動一小段再試。
    fn slice(&mut self, next: &mut usize, [y, height]: [f64; 2], sides: [f64; 2]) -> Result<()> {
        for i in 0..NUDGES {
            let y = y + height * f64::from(i) / 64.;
            if self.cross(next, y, sides)? {
                return Ok(());
            }
        }
        Err(Error::Limit)
    }

    /// 將視窗內的交點存入 `marks`，回傳每一層是否都閉合。`y` 只能遞增。
    fn cross(&mut self, next: &mut usize, y: f64, [left, right]: [f64; 2]) -> Result<bool> {
        while let Some(&edge) = self.edges.get(*next).filter(|edge| edge.top <= y) {
            if edge.bottom > y {
                push(&mut self.live, edge, self.pool)?;
            }
            self.meter.pay(1)?;
            *next += 1;
        }
        self.meter.pay(1 + CROSSING * self.live.len())?;
        self.marks.truncate(0);
        self.before = [0; MAX_LAYERS];
        let mut open = [0_i32; MAX_LAYERS];
        let mut kept = 0;
        for i in 0..self.live.len() {
            let edge = self.live[i];
            if edge.bottom <= y {
                continue;
            }
            self.live[kept] = edge;
            kept += 1;
            open[edge.layer] += edge.weight;
            let x = edge.at(y);
            if x <= left {
                self.before[edge.layer] += edge.weight;
            } else if x < right {
                let mark = Mark::pack(x - left, edge.layer, edge.weight)?;
                push(&mut self.marks, mark, self.pool)?;
            }
        }
        self.live.truncate(kept);
        // 整個值都參與比較，結果不受排序演算法影響。
        self.marks.sort_unstable();
        Ok(open.iter().all(|&n| n == 0))
    }

    /// 依 `marks` 累加一條取樣線的覆蓋長度。
    fn strip(&mut self, height: f64, origin: f64, sides: [f64; 2]) -> Result<()> {
        let mut winding = self.before;
        let mut inside = covered(&winding, &self.rules, self.layers);
        let mut add = |x: f64, signed: f64| {
            let cost = boundary(&mut self.area, origin, [x, x], signed, sides)?;
            self.meter.pay(cost)
        };
        if inside {
            add(sides[0], height)?;
        }
        for mark in self.marks.iter() {
            let (x, layer, weight) = mark.unpack();
            winding[layer] += weight;
            let after = covered(&winding, &self.rules, self.layers);
            if inside != after {
                add(sides[0] + x, if after { height } else { -height })?;
            }
            inside = after;
        }
        // 右側的邊沒有列入，仍在內側時收在視窗右緣。
        if inside {
            add(sides[1], -height)?;
        }
        Ok(())
    }

    /// 更新與目前列相交的邊，並收集列內的端點。
    fn activate(&mut self, next: &mut usize, [from, to]: [f64; 2]) -> Result<()> {
        let mut kept = 0;
        for i in 0..self.active.len() {
            let id = self.active[i];
            if self.edges[id].bottom > from {
                self.active[kept] = id;
                kept += 1;
            }
        }
        self.active.truncate(kept);
        while let Some(edge) = self.edges.get(*next).filter(|edge| edge.top < to) {
            if edge.bottom > from {
                push(&mut self.active, *next, self.pool)?;
            }
            self.meter.pay(1)?;
            *next += 1;
        }
        self.breaks.truncate(0);
        push(&mut self.breaks, to, self.pool)?;
        for &id in self.active.iter() {
            let edge = self.edges[id];
            for y in [edge.top, edge.bottom] {
                if y > from && y < to {
                    push(&mut self.breaks, y, self.pool)?;
                }
            }
        }
        // 由大到小，從尾端取出下一個分界。
        self.breaks.sort_unstable_by(|a, b| b.total_cmp(a));
        Ok(())
    }

    /// 累加一列的面積。帶內有交點時在最早的交點切開。
    fn row(&mut self, from: f64, to: f64, origin: f64, sides: [f64; 2]) -> Result<()> {
        let mut top = from;
        while let Some(&bottom) = self.breaks.last() {
            if bottom <= top {
                self.breaks.truncate(self.breaks.len() - 1);
                continue;
            }
            self.collect(top, bottom)?;
            let mut cross = bottom;
            for pair in self.cuts.windows(2) {
                let (u, v) = (pair[1].top - pair[0].top, pair[1].bottom - pair[0].bottom);
                if u.min(v) < -MIN_BAND && u.max(v) > MIN_BAND {
                    cross = cross.min(top + (bottom - top) * (u / (u - v)));
                }
            }
            if cross > top + MIN_BAND && cross < bottom - MIN_BAND {
                push(&mut self.breaks, cross, self.pool)?;
                continue;
            }
            self.band(bottom - top, origin, sides)?;
            top = bottom;
            self.breaks.truncate(self.breaks.len() - 1);
        }
        debug_assert!(top >= to, "一列必須處理到底");
        Ok(())
    }

    /// 取得貫穿此帶的邊，依中點由左至右排列。
    fn collect(&mut self, top: f64, bottom: f64) -> Result<()> {
        self.cuts.truncate(0);
        self.meter.pay(1 + self.active.len())?;
        for i in 0..self.active.len() {
            let edge = self.edges[self.active[i]];
            if edge.top > top || edge.bottom < bottom {
                continue;
            }
            let cut = Cut {
                top: edge.at(top),
                bottom: edge.at(bottom),
                weight: edge.weight,
                layer: edge.layer,
            };
            let middle = cut.top + cut.bottom;
            let place = self
                .cuts
                .iter()
                .rposition(|c| c.top + c.bottom <= middle)
                .map_or(0, |i| i + 1);
            push(&mut self.cuts, cut, self.pool)?;
            self.meter.pay(self.cuts.len() - place)?;
            self.cuts[place..].rotate_right(1);
        }
        Ok(())
    }

    fn band(&mut self, height: f64, origin: f64, sides: [f64; 2]) -> Result<()> {
        let mut winding = [0_i32; MAX_LAYERS];
        let mut before = false;
        for cut in self.cuts.iter() {
            winding[cut.layer] += cut.weight;
            let after = covered(&winding, &self.rules, self.layers);
            if before != after {
                let signed = if after { height } else { -height };
                self.meter.pay(boundary(
                    &mut self.area,
                    origin,
                    [cut.top, cut.bottom],
                    signed,
                    sides,
                )?)?;
            }
            before = after;
        }
        Ok(())
    }

    fn emit(
        &mut self,
        y: usize,
        origin: usize,
        columns: usize,
        runs: &mut ManagedVec<Run>,
    ) -> Result<()> {
        let mut sum = 0.;
        let mut open: Option<Run> = None;
        for i in 0..columns {
            sum += std::mem::take(&mut self.area[i]);
            let alpha = byte(sum);
            let start = origin + i;
            match &mut open {
                Some(run) if run.alpha == alpha => run.end = start + 1,
                _ => {
                    if let Some(run) = open.take() {
                        push(runs, run, self.pool)?;
                    }
                    open = (alpha != 0).then_some(Run {
                        y,
                        start,
                        end: start + 1,
                        alpha,
                    });
                }
            }
        }
        if let Some(run) = open {
            push(runs, run, self.pool)?;
        }
        self.area[columns..].fill(0.);
        Ok(())
    }
}

/// 將一條邊右側的帶號面積加入目前列，回傳經過的像素數。
fn boundary(
    area: &mut [f64],
    origin: f64,
    [top, bottom]: [f64; 2],
    height: f64,
    [left, right]: [f64; 2],
) -> Result<usize> {
    let (low, high) = (top.min(bottom), top.max(bottom));
    // 同一像素欄內的一小段。
    let mut add = |x0: f64, x1: f64, height: f64| {
        let middle = x0.midpoint(x1);
        let column = middle.floor();
        let covered = column + 1. - middle;
        let index = cell(column - origin)?;
        let slots = area
            .get_mut(index..index + 2)
            .ok_or(Error::InvalidGeometry)?;
        slots[0] += height * covered;
        slots[1] += height * (1. - covered);
        Ok::<(), Error>(())
    };
    if high <= left {
        add(left, left, height)?;
        return Ok(1);
    }
    if low >= right {
        add(right, right, height)?;
        return Ok(1);
    }
    let width = high - low;
    if low >= left && high <= right && high <= low.floor() + 1. {
        add(low, high, height)?;
        return Ok(1);
    }
    let share = height / width;
    if low < left {
        add(left, left, share * (left - low))?;
    }
    if high > right {
        add(right, right, share * (high - right))?;
    }
    let end = high.min(right);
    let mut x = low.max(left);
    let mut steps = 1;
    while x < end {
        let next = (x.floor() + 1.).min(end);
        add(x, next, share * (next - x))?;
        x = next;
        steps += 1;
    }
    Ok(steps)
}

#[expect(clippy::many_single_char_names, reason = "控制點沿用數學記號")]
/// 三次曲線等分 n 段的弦高至多 (6/8)·max‖二階差分‖/n²。
fn pieces([a, b, c, d]: [Point; 4], tolerance: f64) -> Result<u32> {
    let bend =
        |p: Point, q: Point, r: Point| (p[0] - 2. * q[0] + r[0]).hypot(p[1] - 2. * q[1] + r[1]);
    let n = (0.75 * bend(a, b, c).max(bend(b, c, d)) / tolerance)
        .sqrt()
        .ceil();
    if n.is_nan() {
        return Err(Error::InvalidGeometry);
    }
    // 座標上限使合法曲線不會超過 2¹⁶ 段，更多時由邊數上限拒絕。
    if n > 65536. {
        return Err(Error::Limit);
    }
    u32::try_from(cell(n)?.max(1)).map_err(|_| Error::Limit)
}

fn evaluate(points: [Point; 4], t: f64) -> Point {
    let u = 1. - t;
    let w = [u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t];
    std::array::from_fn(|k| (0..4).map(|i| w[i] * points[i][k]).sum())
}

#[inline]
pub(super) fn coordinate(value: usize) -> Result<f64> {
    u32::try_from(value)
        .map(f64::from)
        .map_err(|_| Error::Limit)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "先確認位於 0 至 65536"
)]
pub(super) fn cell(value: f64) -> Result<usize> {
    if (0. ..=65536.).contains(&value) {
        Ok(value as usize)
    } else {
        Err(Error::InvalidGeometry)
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "先限制在 0 至 255.5"
)]
fn byte(area: f64) -> u8 {
    (area.clamp(0., 1.) * 255. + 0.5) as u8
}

#[cfg(test)]
mod tests;
