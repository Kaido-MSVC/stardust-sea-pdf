//! 原始數值的不可變有界運算圖，契約見 ADR-017。
//!
//! 節點只能引用較早建立的節點，因此沒有循環。每個節點保存 binary64 外包區間，
//! 平常只讀區間，未決時才以 checked i128 重算所需的祖先。
use super::{coverage::Rational as Q, interval::Interval as I, storage};
use crate::buffers::{BufferPool, ManagedVec};
use crate::syntax::number::{Decimal, Number};
use crate::syntax::object::{Value, cancelled};
use crate::{Error, Result};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

const MAX_NODES: usize = 1 << 19;
const MAX_IDS: usize = 1 << 20;
const MAX_RECORDS: usize = 1 << 16;
const MAX_DEPTH: u16 = 1024;

/// 運算圖節點編號。[`Id::MISSING`] 會沿運算傳遞，精確入口遇到時拒絕。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Id(u32);

impl Id {
    pub(crate) const MISSING: Self = Self(0);
    pub(crate) const ZERO: Self = Self(1);
    pub(crate) const ONE: Self = Self(2);
    pub(crate) const TEN: Self = Self(3);
    pub(crate) const IDENTITY: [Self; 6] = [
        Self::ONE,
        Self::ZERO,
        Self::ZERO,
        Self::ONE,
        Self::ZERO,
        Self::ZERO,
    ];

    fn index(self) -> usize {
        usize::try_from(self.0).unwrap_or(usize::MAX)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Missing,
    /// `coefficient × 10^-scale`，末尾的零已移除。
    Literal {
        coefficient: i64,
        scale: u8,
    },
    Sum(Id, Id),
    Product(Id, Id),
    Min(Id, Id),
    Max(Id, Id),
}

#[derive(Clone, Copy)]
struct Node {
    bounds: I,
    depth: u16,
    op: Op,
}

/// `ids` 內的連續範圍。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Span {
    start: u32,
    len: u32,
}

/// 圖形狀態的數值來源。
#[derive(Clone, Copy)]
pub(crate) struct State {
    pub(crate) ctm: [Id; 6],
    pub(crate) clip: [Id; 4],
    pub(crate) width: Id,
    pub(crate) miter: Id,
    pub(crate) phase: Id,
    pub(crate) dash: Span,
    pub(crate) size: Id,
    pub(crate) char_space: Id,
    pub(crate) word_space: Id,
    pub(crate) horizontal: Id,
    pub(crate) leading: Id,
    pub(crate) rise: Id,
}

impl Default for State {
    fn default() -> Self {
        Self {
            ctm: Id::IDENTITY,
            clip: [Id::MISSING; 4],
            width: Id::ONE,
            miter: Id::TEN,
            phase: Id::ZERO,
            dash: Span::default(),
            size: Id::ZERO,
            char_space: Id::ZERO,
            word_space: Id::ZERO,
            horizontal: Id::ONE,
            leading: Id::ZERO,
            rise: Id::ZERO,
        }
    }
}

/// 與 `Scene::events` 逐項對應的來源。
#[derive(Clone, Copy)]
pub(super) struct Record {
    pub(super) state: State,
    pub(super) data: Span,
}

/// 單一字碼的位移及字形原點偏移。
#[derive(Clone, Copy)]
pub(crate) struct Advance {
    pub(crate) step: [Id; 2],
    pub(crate) offset: [Id; 2],
}

impl Default for Advance {
    fn default() -> Self {
        Self {
            step: [Id::ZERO; 2],
            offset: [Id::ZERO; 2],
        }
    }
}

/// 文字事件的資料列：文字矩陣、字級、水平比例、升降及原點偏移。
#[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
pub(crate) fn text_data(matrix: [Id; 6], state: &State, advance: Advance) -> [Id; 11] {
    let [a, b, c, d, e, f] = matrix;
    let [x, y] = advance.offset;
    [
        a,
        b,
        c,
        d,
        e,
        f,
        state.size,
        state.horizontal,
        state.rise,
        x,
        y,
    ]
}

/// 讀取期間累積的運算圖。資源不足時釋放並停用，不影響一般 Scene 讀取。
pub(crate) struct Trace {
    live: bool,
    pool: Rc<BufferPool>,
    nodes: ManagedVec<Node>,
    ids: ManagedVec<Id>,
    records: ManagedVec<Record>,
    clips: ManagedVec<Span>,
    view: [Id; 4],
}

impl Trace {
    pub(crate) fn off(pool: &Rc<BufferPool>) -> Self {
        Self {
            live: false,
            pool: Rc::clone(pool),
            nodes: ManagedVec::new(pool),
            ids: ManagedVec::new(pool),
            records: ManagedVec::new(pool),
            clips: ManagedVec::new(pool),
            view: [Id::MISSING; 4],
        }
    }

    pub(crate) fn new(pool: &Rc<BufferPool>, view: Option<[Decimal; 4]>) -> Self {
        let mut trace = Self::off(pool);
        trace.live = true;
        let missing = Node {
            bounds: I::ZERO,
            depth: 0,
            op: Op::Missing,
        };
        if storage::push(&mut trace.nodes, missing, pool).is_err() {
            trace.stop();
        }
        for (coefficient, id) in [(0, Id::ZERO), (1, Id::ONE), (10, Id::TEN)] {
            let made = trace.node(
                Op::Literal {
                    coefficient,
                    scale: 0,
                },
                literal_bounds(coefficient, 0),
                0,
            );
            debug_assert!(!trace.live || made == id, "固定節點順序");
        }
        if let Some(view) = view {
            trace.view = view.map(|value| trace.decimal(Some(value)));
        }
        trace
    }

    pub(crate) fn is_live(&self) -> bool {
        self.live
    }

    pub(crate) fn view(&self) -> [Id; 4] {
        self.view
    }

    /// 來源必須涵蓋每個事件，否則不得提供精確回查。
    pub(crate) fn finish(self, events: usize, clips: usize) -> Option<Self> {
        (self.live && self.records.len() == events && self.clips.len() == clips).then_some(self)
    }

    fn stop(&mut self) {
        self.live = false;
        self.nodes = ManagedVec::new(&self.pool);
        self.ids = ManagedVec::new(&self.pool);
        self.records = ManagedVec::new(&self.pool);
        self.clips = ManagedVec::new(&self.pool);
    }

    fn node(&mut self, op: Op, bounds: I, depth: u16) -> Id {
        if !self.live || depth > MAX_DEPTH || !(bounds.lo.is_finite() && bounds.hi.is_finite()) {
            return Id::MISSING;
        }
        let Some(id) = u32::try_from(self.nodes.len())
            .ok()
            .filter(|_| self.nodes.len() < MAX_NODES)
        else {
            self.stop();
            return Id::MISSING;
        };
        if storage::push(&mut self.nodes, Node { bounds, depth, op }, &self.pool).is_err() {
            self.stop();
            return Id::MISSING;
        }
        Id(id)
    }

    fn get(&self, id: Id) -> Option<Node> {
        self.nodes
            .get(id.index())
            .copied()
            .filter(|node| node.op != Op::Missing)
    }

    fn literal(&mut self, mut coefficient: i64, mut scale: u8) -> Id {
        while scale > 0 && coefficient % 10 == 0 {
            coefficient /= 10;
            scale -= 1;
        }
        match (coefficient, scale) {
            (0, _) if self.live => Id::ZERO,
            (1, 0) if self.live => Id::ONE,
            _ => self.node(
                Op::Literal { coefficient, scale },
                literal_bounds(coefficient, scale),
                0,
            ),
        }
    }

    pub(crate) fn decimal(&mut self, value: Option<Decimal>) -> Id {
        const SPLIT: i128 = 1_000_000_000_000_000_000;
        let Some(Decimal { coefficient, scale }) = value.filter(|_| self.live) else {
            return Id::MISSING;
        };
        if let Ok(short) = i64::try_from(coefficient) {
            return self.literal(short, scale);
        }
        // 較長的係數拆成兩個節點。每段都可放進 i64。
        let (Ok(high), Ok(low)) = (
            i64::try_from(coefficient / SPLIT),
            i64::try_from(coefficient % SPLIT),
        ) else {
            return Id::MISSING;
        };
        let high = self.literal(high, scale);
        let factor = self.literal(1_000_000_000_000_000_000, 0);
        let high = self.product(high, factor);
        let low = self.literal(low, scale);
        self.sum(high, low)
    }

    pub(crate) fn value(&mut self, value: &Value) -> Id {
        if self.live {
            self.decimal(value.decimal())
        } else {
            Id::MISSING
        }
    }

    pub(crate) fn values<const N: usize>(&mut self, values: &[Value]) -> [Id; N] {
        let mut ids = [Id::MISSING; N];
        if self.live && values.len() == N {
            for (id, value) in ids.iter_mut().zip(values) {
                *id = self.value(value);
            }
        }
        ids
    }

    pub(crate) fn scaled(&mut self, id: Id, coefficient: i64, scale: u8) -> Id {
        let factor = self.literal(coefficient, scale);
        self.product(id, factor)
    }

    pub(crate) fn sum(&mut self, a: Id, b: Id) -> Id {
        match (a, b) {
            (Id::ZERO, other) | (other, Id::ZERO) => return other,
            _ => {}
        }
        let (Some(x), Some(y)) = (self.get(a), self.get(b)) else {
            return Id::MISSING;
        };
        if let (
            Op::Literal { coefficient, scale },
            Op::Literal {
                coefficient: c,
                scale: s,
            },
        ) = (x.op, y.op)
        {
            let common = scale.max(s);
            let aligned = |value: i64, from: u8| {
                10_i64
                    .checked_pow(u32::from(common - from))
                    .and_then(|factor| value.checked_mul(factor))
            };
            if let Some(total) = aligned(coefficient, scale)
                .zip(aligned(c, s))
                .and_then(|(left, right)| left.checked_add(right))
            {
                return self.literal(total, common);
            }
        }
        self.node(
            Op::Sum(a, b),
            x.bounds.add(y.bounds),
            x.depth.max(y.depth) + 1,
        )
    }

    pub(crate) fn product(&mut self, a: Id, b: Id) -> Id {
        match (a, b) {
            (Id::ONE, other) | (other, Id::ONE) => return other,
            (Id::ZERO, other) | (other, Id::ZERO) if other != Id::MISSING => return Id::ZERO,
            _ => {}
        }
        let (Some(x), Some(y)) = (self.get(a), self.get(b)) else {
            return Id::MISSING;
        };
        if let (
            Op::Literal { coefficient, scale },
            Op::Literal {
                coefficient: c,
                scale: s,
            },
        ) = (x.op, y.op)
        {
            if let Some((total, scale)) = coefficient.checked_mul(c).zip(scale.checked_add(s)) {
                return self.literal(total, scale);
            }
        }
        self.node(
            Op::Product(a, b),
            x.bounds.mul(y.bounds),
            x.depth.max(y.depth) + 1,
        )
    }

    fn select(&mut self, a: Id, b: Id, largest: Largest) -> Id {
        let (Some(x), Some(y)) = (self.get(a), self.get(b)) else {
            return Id::MISSING;
        };
        if a == b || x.op == y.op {
            return a;
        }
        if x.bounds.hi < y.bounds.lo || y.bounds.hi < x.bounds.lo {
            let below = x.bounds.hi < y.bounds.lo;
            return if below == (largest == Largest::Yes) {
                b
            } else {
                a
            };
        }
        let (op, bounds) = match largest {
            Largest::Yes => (Op::Max(a, b), x.bounds.max(y.bounds)),
            Largest::No => (Op::Min(a, b), x.bounds.min(y.bounds)),
        };
        self.node(op, bounds, x.depth.max(y.depth) + 1)
    }

    #[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
    pub(crate) fn compose(&mut self, m: [Id; 6], local: [Id; 6]) -> [Id; 6] {
        if !self.live {
            return m;
        }
        let [a, b, c, d, e, f] = m;
        let [u, v, w, x, y, z] = local;
        let mut dot = |p, q, r, s| {
            let left = self.product(p, q);
            let right = self.product(r, s);
            self.sum(left, right)
        };
        let [p, q, r, s, t, o] = [
            dot(a, u, c, v),
            dot(b, u, d, v),
            dot(a, w, c, x),
            dot(b, w, d, x),
            dot(a, y, c, z),
            dot(b, y, d, z),
        ];
        [p, q, r, s, self.sum(t, e), self.sum(o, f)]
    }

    pub(crate) fn translate(&mut self, m: [Id; 6], [x, y]: [Id; 2]) -> [Id; 6] {
        self.compose(m, [Id::ONE, Id::ZERO, Id::ZERO, Id::ONE, x, y])
    }

    pub(crate) fn point(&mut self, m: [Id; 6], point: [Id; 2]) -> [Id; 2] {
        let [_, _, _, _, e, f] = self.translate(m, point);
        [e, f]
    }

    pub(crate) fn pair(&mut self, m: [Id; 6], values: &[Value]) -> [Id; 2] {
        if !self.live {
            return [Id::MISSING; 2];
        }
        let point = self.values(values);
        self.point(m, point)
    }

    pub(crate) fn list(&mut self, values: &[Value]) -> Span {
        let start = self.ids.len();
        for value in values {
            let id = self.value(value);
            self.span(&[id]);
        }
        match (u32::try_from(start), u32::try_from(values.len())) {
            (Ok(start), Ok(len)) if self.live => Span { start, len },
            _ => Span::default(),
        }
    }

    /// 單一字碼的位移，算式與內容解譯器的文字流程相同。`word` 是此字碼的字間距。
    pub(crate) fn advance(
        &mut self,
        state: &State,
        type3: Option<&[Option<Decimal>; 6]>,
        width: Number,
        vertical: Option<([Number; 2], Option<Number>)>,
        word: Id,
    ) -> Advance {
        let mut result = Advance::default();
        if !self.live {
            return result;
        }
        let width = self.decimal(width.decimal());
        let spacing = self.sum(state.char_space, word);
        if let Some(&[a, b, ..]) = type3 {
            let along = [a, b].map(|n| {
                let factor = self.decimal(n);
                let scaled = self.product(width, factor);
                self.product(scaled, state.size)
            });
            let x = self.sum(along[0], spacing);
            result.step = [self.product(x, state.horizontal), along[1]];
            return result;
        }
        let scale = self.scaled(state.size, 1, 3);
        if let Some(([advance_y, origin_y], origin_x)) = vertical {
            let advance_y = self.decimal(advance_y.decimal());
            let origin_y = self.decimal(origin_y.decimal());
            let origin_x = match origin_x {
                Some(x) => self.decimal(x.decimal()),
                None => self.scaled(width, 5, 1),
            };
            let y = self.product(advance_y, scale);
            result.step = [Id::ZERO, self.sum(y, spacing)];
            let [x, y] = [origin_x, origin_y].map(|id| {
                let negative = self.scaled(id, -1, 0);
                self.product(negative, scale)
            });
            result.offset = [self.product(x, state.horizontal), y];
        } else {
            let x = self.product(width, scale);
            let x = self.sum(x, spacing);
            result.step = [self.product(x, state.horizontal), Id::ZERO];
        }
        result
    }

    /// Type 3 `CharProc` 的完整矩陣。
    pub(crate) fn glyph(
        &mut self,
        state: &State,
        text: [Id; 6],
        font: &[Option<Decimal>; 6],
    ) -> [Id; 6] {
        if !self.live {
            return Id::IDENTITY;
        }
        let matrix = self.compose(state.ctm, text);
        let matrix = self.translate(matrix, [Id::ZERO, state.rise]);
        let width = self.product(state.size, state.horizontal);
        let size = [width, Id::ZERO, Id::ZERO, state.size, Id::ZERO, Id::ZERO];
        let matrix = self.compose(matrix, size);
        let font = font.map(|n| self.decimal(n));
        self.compose(matrix, font)
    }

    /// 矩形四角。沒有旋轉或傾斜時共用座標節點，保留精確的軸對齊關係。
    #[expect(clippy::many_single_char_names, reason = "係數沿用 PDF 仿射矩陣記號")]
    pub(crate) fn rectangle(&mut self, m: [Id; 6], [x, y, w, h]: [Id; 4]) -> Option<[[Id; 2]; 4]> {
        if !self.live {
            return None;
        }
        let corners = [x, y, self.sum(x, w), self.sum(y, h)];
        self.corners(m, corners)
    }

    /// 未追蹤時沒有角點。
    pub(crate) fn corners(
        &mut self,
        m: [Id; 6],
        [x, y, right, top]: [Id; 4],
    ) -> Option<[[Id; 2]; 4]> {
        if !self.live {
            return None;
        }
        let first = self.point(m, [x, y]);
        let third = self.point(m, [right, top]);
        let [[x0, y0], [x1, y1]] = [first, third];
        Some(if m[1] == Id::ZERO && m[2] == Id::ZERO {
            [first, [x1, y0], third, [x0, y1]]
        } else if m[0] == Id::ZERO && m[3] == Id::ZERO {
            [first, [x0, y1], third, [x1, y0]]
        } else {
            let second = self.point(m, [right, y]);
            [first, second, third, self.point(m, [x, top])]
        })
    }

    /// 不必求值就能確認兩值相同。回傳假只表示尚未證明。
    pub(super) fn same(&self, a: Id, b: Id) -> bool {
        match (self.get(a), self.get(b)) {
            (Some(x), Some(y)) => a == b || x.op == y.op,
            _ => false,
        }
    }

    /// 將矩形路徑與現有裁切取交集。無法證明軸對齊時標示為缺少來源。
    pub(crate) fn clip(&mut self, old: [Id; 4], points: &[Id]) -> [Id; 4] {
        let &[ax, ay, bx, by, cx, cy, dx, dy] = points else {
            return [Id::MISSING; 4];
        };
        let [a, b, c, d] = [[ax, ay], [bx, by], [cx, cy], [dx, dy]];
        let aligned = |i: usize, j: usize| {
            self.same(a[i], b[i])
                && self.same(b[j], c[j])
                && self.same(c[i], d[i])
                && self.same(d[j], a[j])
        };
        if !(aligned(0, 1) || aligned(1, 0)) {
            return [Id::MISSING; 4];
        }
        let low = [0, 1].map(|i| self.select(a[i], c[i], Largest::No));
        let high = [0, 1].map(|i| self.select(a[i], c[i], Largest::Yes));
        [
            self.select(old[0], low[0], Largest::Yes),
            self.select(old[1], low[1], Largest::Yes),
            self.select(old[2], high[0], Largest::No),
            self.select(old[3], high[1], Largest::No),
        ]
    }

    pub(crate) fn span(&mut self, items: &[Id]) -> Span {
        if !self.live {
            return Span::default();
        }
        let start = self.ids.len();
        if start + items.len() > MAX_IDS
            || items
                .iter()
                .any(|&id| storage::push(&mut self.ids, id, &self.pool).is_err())
        {
            self.stop();
            return Span::default();
        }
        match (u32::try_from(start), u32::try_from(items.len())) {
            (Ok(start), Ok(len)) => Span { start, len },
            _ => Span::default(),
        }
    }

    pub(crate) fn record(&mut self, state: State, data: &[Id]) {
        let data = self.span(data);
        if self.live
            && (self.records.len() >= MAX_RECORDS
                || storage::push(&mut self.records, Record { state, data }, &self.pool).is_err())
        {
            self.stop();
        }
    }

    pub(crate) fn record_clip(&mut self, data: &[Id]) {
        let data = self.span(data);
        if self.live
            && (self.clips.len() >= MAX_RECORDS
                || storage::push(&mut self.clips, data, &self.pool).is_err())
        {
            self.stop();
        }
    }

    pub(super) fn event(&self, index: usize) -> Result<Record> {
        self.records.get(index).copied().ok_or(Error::Unsupported)
    }

    /// 裁切路徑各點的來源，順序同路徑片段。
    pub(super) fn clip_points(&self, id: usize) -> Result<&[Id]> {
        self.slice(self.clips.get(id).copied().ok_or(Error::Unsupported)?)
    }

    pub(super) fn slice(&self, span: Span) -> Result<&[Id]> {
        let start = usize::try_from(span.start).map_err(|_| Error::Limit)?;
        let len = usize::try_from(span.len).map_err(|_| Error::Limit)?;
        self.ids.get(start..start + len).ok_or(Error::Limit)
    }

    pub(super) fn bounds(&self, id: Id) -> Result<I> {
        self.get(id)
            .map(|node| node.bounds)
            .ok_or(Error::Unsupported)
    }

    /// 以顯式堆疊重算祖先，共用節點只算一次。每一步先扣工作量並查取消。
    pub(super) fn exact<const N: usize>(
        &self,
        roots: [Id; N],
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
        left: &mut usize,
    ) -> Result<[Q; N]> {
        let mut ready: ManagedVec<(Id, Q)> = ManagedVec::new(pool);
        let mut stack: ManagedVec<Id> = ManagedVec::new(pool);
        let mut output = [Q::ZERO; N];
        for (slot, root) in output.iter_mut().zip(roots) {
            storage::push_charged(&mut stack, root, pool, left)?;
            while let Some(&id) = stack.last() {
                cancelled(cancel)?;
                *left = left.checked_sub(32).ok_or(Error::Limit)?;
                let node = self.get(id).ok_or(Error::Unsupported)?;
                let known = |id: Id| {
                    ready
                        .binary_search_by_key(&id.0, |&(key, _)| key.0)
                        .map(|at| ready[at].1)
                };
                let Err(at) = known(id) else {
                    stack.truncate(stack.len() - 1);
                    continue;
                };
                let value = match node.op {
                    Op::Missing => return Err(Error::Unsupported),
                    Op::Literal { coefficient, scale } => Q::new(
                        i128::from(coefficient),
                        10_i128.checked_pow(u32::from(scale)).ok_or(Error::Limit)?,
                    )?,
                    Op::Sum(a, b) | Op::Product(a, b) | Op::Min(a, b) | Op::Max(a, b) => {
                        let (x, y) = match (known(a), known(b)) {
                            (Ok(x), Ok(y)) => (x, y),
                            (Err(_), _) => {
                                storage::push_charged(&mut stack, a, pool, left)?;
                                continue;
                            }
                            (_, Err(_)) => {
                                storage::push_charged(&mut stack, b, pool, left)?;
                                continue;
                            }
                        };
                        match node.op {
                            Op::Sum(..) => x.add(y)?,
                            Op::Product(..) => x.mul(y)?,
                            Op::Min(..) if x.compare(y).is_gt() => y,
                            Op::Max(..) if x.compare(y).is_lt() => y,
                            _ => x,
                        }
                    }
                };
                *left = left.checked_sub(ready.len() - at).ok_or(Error::Limit)?;
                storage::push_charged(&mut ready, (id, value), pool, left)?;
                ready[at..].rotate_right(1);
                stack.truncate(stack.len() - 1);
            }
            *slot = ready
                .binary_search_by_key(&root.0, |&(key, _)| key.0)
                .map(|at| ready[at].1)
                .map_err(|_| Error::Limit)?;
        }
        Ok(output)
    }

    #[cfg(test)]
    pub(crate) fn usage(&self) -> [usize; 5] {
        [
            self.nodes.len(),
            self.ids.len(),
            self.records.len(),
            self.nodes.charged()
                + self.ids.charged()
                + self.records.charged()
                + self.clips.charged(),
            self.nodes
                .iter()
                .map(|node| usize::from(node.depth))
                .max()
                .unwrap_or(0),
        ]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Largest {
    Yes,
    No,
}

/// 能以 binary64 精確表示的十進位數取單點，其餘向外取界。
fn literal_bounds(coefficient: i64, scale: u8) -> I {
    let value = i128::from(coefficient);
    let fives = 5_i128.checked_pow(u32::from(scale));
    if let Some(quotient) = fives
        .filter(|five| value % five == 0)
        .map(|five| value / five)
        .filter(|quotient| quotient.unsigned_abs() <= 1 << 53)
    {
        // 除以二的冪只改變指數。scale 至多 255，不會進入次正規數。
        let point = I::integer(quotient);
        let factor = f64::from_bits((1023 - u64::from(scale)) << 52);
        return I::at(point.lo * factor);
    }
    match 10_i128.checked_pow(u32::from(scale)) {
        Some(ten) => I::integer(value).div_positive(I::integer(ten)),
        // i128 無法表示分母時，精確重算也會拒絕。
        None => I {
            lo: f64::NEG_INFINITY,
            hi: f64::INFINITY,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace() -> (Rc<BufferPool>, Trace) {
        let pool = BufferPool::new(256 << 20);
        let trace = Trace::new(&pool, None);
        (pool, trace)
    }

    fn number(trace: &mut Trace, raw: &str) -> Id {
        let value = Decimal::parse(raw.as_bytes());
        trace.decimal(value)
    }

    #[test]
    fn folds_exact_literals_and_keeps_long_operands() {
        let (pool, mut trace) = trace();
        let cancel = AtomicBool::new(false);
        let a = number(&mut trace, "0.10");
        let b = number(&mut trace, ".2");
        let folded = trace.sum(a, b);
        let direct = number(&mut trace, "0.3");
        assert!(trace.same(folded, direct));
        // binary64 的 0.1+0.2 不等於 0.3，運算圖保留十進位相等。
        assert!(trace.nodes.iter().all(|node| node.depth == 0));

        let long = number(&mut trace, "-0.12345678901234567890123456789");
        let mut left = 4096;
        let [value] = trace.exact([long], &pool, &cancel, &mut left).unwrap();
        assert_eq!(
            value,
            Q::new(-12_345_678_901_234_567_890_123_456_789, 10_i128.pow(29)).unwrap()
        );
        let bounds = trace.bounds(long).unwrap();
        assert!(bounds.lo <= -0.123_456_789_012_345_68 && -0.123_456_789_012_345_68 <= bounds.hi);
    }

    #[test]
    fn rejects_depth_missing_overflow_budget_and_cancel() {
        let (pool, mut trace) = trace();
        let cancel = AtomicBool::new(false);
        let seed = number(&mut trace, "1.234567890123456789");
        let mut chain = seed;
        for _ in 0..MAX_DEPTH {
            chain = trace.product(chain, seed);
        }
        assert_ne!(chain, Id::MISSING);
        assert_eq!(trace.product(chain, seed), Id::MISSING);
        assert_eq!(trace.sum(Id::MISSING, seed), Id::MISSING);
        assert_eq!(trace.product(Id::ZERO, Id::MISSING), Id::MISSING);
        let run =
            |root, mut left, cancel: &AtomicBool| trace.exact([root], &pool, cancel, &mut left);
        // 連乘超過 i128 時拒絕，不改用任意精度。
        assert_eq!(run(chain, 1 << 20, &cancel), Err(Error::Limit));
        assert_eq!(run(Id::MISSING, 1 << 20, &cancel), Err(Error::Unsupported));
        assert_eq!(run(seed, 8, &cancel), Err(Error::Limit));
        cancel.store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(run(seed, 1 << 20, &cancel), Err(Error::Cancelled));
    }

    #[test]
    fn exhausted_graph_releases_memory() {
        let (pool, mut trace) = trace();
        while trace.is_live() {
            assert!(trace.nodes.len() <= MAX_NODES);
            trace.literal(7, 1);
        }
        assert_eq!(pool.usage().live, 0);
        assert_eq!(trace.sum(Id::ONE, Id::ONE), Id::MISSING);
        assert!(trace.finish(0, 0).is_none());

        let small = BufferPool::new(1024);
        let mut trace = Trace::new(&small, None);
        for _ in 0..100 {
            trace.literal(7, 1);
        }
        assert!(!trace.is_live());
        assert_eq!(small.usage().live, 0);
    }
}
