//! 封包標頭與資料（ISO/IEC 15444-1 B.9 至 B.12）。

use std::ops::Range;

use super::block::span;
use super::codestream::{Order, Progression};
use super::tile::{Layout, NONE, Precinct};
use super::{Env, Failure, Outcome, index};
use crate::buffers::ManagedVec;

/// 標籤樹的節點：目前的下限，以及是否已經確定。
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Node {
    low: u16,
    is_known: bool,
}

/// 標籤樹的節點數（B.10.2）。
pub(super) fn tree_size([mut width, mut height]: [u32; 2]) -> usize {
    let mut count = 0;
    loop {
        count += index(width) * index(height);
        if width <= 1 && height <= 1 {
            return count;
        }
        (width, height) = (width.div_ceil(2), height.div_ceil(2));
    }
}

/// 讀到能判斷葉節點 `at` 的數值是否小於 `threshold` 為止。
fn below(
    nodes: &mut [Node],
    [mut width, mut height]: [u32; 2],
    at: [u32; 2],
    threshold: u16,
    bits: &mut Bits<'_>,
) -> Outcome<bool> {
    // 由葉到根的節點位置。面積不超過 2²²，因此至多 23 層。
    let mut path = [0; 33];
    let mut depth = 0;
    let mut start = 0;
    loop {
        let [x, y] = at.map(|at| at >> depth);
        path[depth] = start + index(y) * index(width) + index(x);
        depth += 1;
        start += index(width) * index(height);
        if width <= 1 && height <= 1 {
            break;
        }
        (width, height) = (width.div_ceil(2), height.div_ceil(2));
    }
    let mut low = 0;
    let mut is_below = false;
    for &at in path[..depth].iter().rev() {
        let node = &mut nodes[at];
        node.low = node.low.max(low);
        while !node.is_known && node.low < threshold {
            if bits.bit()? == 0 {
                node.low += 1;
            } else {
                node.is_known = true;
            }
        }
        low = node.low;
        is_below = node.is_known && low < threshold;
    }
    Ok(is_below)
}

/// 封包標頭的位元。0xff 之後的位元組只有 7 個有效位元。
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    byte: u8,
    left: u32,
}

impl Bits<'_> {
    fn bit(&mut self) -> Outcome<u32> {
        if self.left == 0 {
            self.left = if self.byte == 0xff { 7 } else { 8 };
            self.byte = *self.data.get(self.at).ok_or(Failure::Malformed)?;
            self.at += 1;
        }
        self.left -= 1;
        Ok(u32::from(self.byte >> self.left & 1))
    }

    fn bits(&mut self, count: u32) -> Outcome<u32> {
        (0..count).try_fold(0, |value, _| Ok(value << 1 | self.bit()?))
    }

    /// 移到下一個完整的位元組。
    fn finish(&self) -> usize {
        self.at + usize::from(self.byte == 0xff)
    }

    /// 表 B.4：新增的編碼階段數。
    fn passes(&mut self) -> Outcome<u32> {
        if self.bit()? == 0 {
            return Ok(1);
        }
        if self.bit()? == 0 {
            return Ok(2);
        }
        Ok(match self.bits(2)? {
            3 => match self.bits(5)? {
                31 => 37 + self.bits(7)?,
                more => 6 + more,
            },
            more => 3 + more,
        })
    }
}

/// 一個碼塊在一個封包內的一段資料。
#[derive(Debug, Clone, Copy)]
pub(super) struct Chunk {
    start: u32,
    length: u32,
    pub(super) next: u32,
    pub(super) passes: u8,
    /// 資料在檔案中就不完整。
    pub(super) is_cut: bool,
}

pub(super) struct Chunks<'a> {
    data: &'a [u8],
    pub(super) list: ManagedVec<Chunk>,
}

impl<'a> Chunks<'a> {
    pub(super) fn bytes(&self, chunk: &Chunk) -> &'a [u8] {
        let start = index(chunk.start);
        &self.data[start..start + index(chunk.length)]
    }
}

/// 依序讀取一個圖磚的封包。
pub(super) struct Reader<'a> {
    chunks: Chunks<'a>,
    /// 各圖磚部分剩餘的資料。
    bodies: std::vec::IntoIter<Range<usize>>,
    body: Range<usize>,
    /// 另外存放的封包標頭，以及讀到的位置。
    headers: Option<(ManagedVec<u8>, usize)>,
}

impl<'a> Reader<'a> {
    pub(super) fn new(
        data: &'a [u8],
        bodies: Vec<Range<usize>>,
        headers: Option<Vec<Range<usize>>>,
        env: &Env<'_>,
    ) -> Outcome<Self> {
        let headers = match headers {
            None => None,
            Some(ranges) => {
                let mut bytes = ManagedVec::new(env.pool);
                for range in ranges {
                    bytes.extend_from_slice(&data[range])?;
                }
                Some((bytes, 0))
            }
        };
        Ok(Self {
            chunks: Chunks {
                data,
                list: ManagedVec::new(env.pool),
            },
            bodies: bodies.into_iter(),
            body: 0..0,
            headers,
        })
    }

    /// 讀取所有封包。回傳取得的資料，以及讀到的封包數。
    pub(super) fn run(
        mut self,
        layout: &mut Layout,
        progressions: &[Progression],
        env: &Env<'_>,
    ) -> Outcome<(Chunks<'a>, usize)> {
        let mut count = 0;
        for progression in progressions {
            match self.volume(layout, progression, &mut count, env) {
                Ok(()) => {}
                // 之後的封包無法定位，保留已取得的部分。
                Err(Failure::Malformed) => {
                    env.note_partial();
                    break;
                }
                Err(failure) => return Err(failure),
            }
        }
        Ok((self.chunks, count))
    }

    fn volume(
        &mut self,
        layout: &mut Layout,
        progression: &Progression,
        count: &mut usize,
        env: &Env<'_>,
    ) -> Outcome<()> {
        env.spend(layout.precincts.len())?;
        let mut order = ManagedVec::new(env.pool);
        for (at, precinct) in (0..).zip(&*layout.precincts) {
            if progression.levels.contains(&precinct.level)
                && progression.components.contains(&precinct.component)
            {
                order.push(at)?;
            }
        }
        let precincts = &layout.precincts;
        // 最後以編號區分同一位置的分區，即分區的順序。
        order.sort_unstable_by_key(|&at: &u32| {
            let Precinct {
                component,
                level,
                place: [y, x],
                ..
            } = precincts[index(at)];
            let (component, level) = (u32::from(component), u32::from(level));
            let key = match progression.order {
                Order::Lrcp | Order::Rlcp => [level, component, 0, 0],
                Order::Rpcl => [level, y, x, component],
                Order::Pcrl => [y, x, component, level],
                Order::Cprl => [component, y, x, level],
            };
            (key, at)
        });
        let mut start = 0;
        while start < order.len() {
            // 同一組內先走完所有分區才換下一層。
            let rest = &order[start..];
            let level = |at: u32| layout.precincts[index(at)].level;
            let length = match progression.order {
                Order::Lrcp => rest.len(),
                Order::Rlcp => rest.partition_point(|&at| level(at) == level(rest[0])),
                _ => 1,
            };
            for layer in 0..progression.layers {
                env.spend(length)?;
                for &at in &order[start..start + length] {
                    let at = index(at);
                    // 先前的漸進順序已經讀過。
                    if layout.precincts[at].layer != layer {
                        continue;
                    }
                    layout.precincts[at].layer = layer.saturating_add(1);
                    self.packet(layout, at, layer, env)?;
                    *count += 1;
                }
            }
            start += length;
        }
        Ok(())
    }

    fn packet(&mut self, layout: &mut Layout, at: usize, layer: u16, env: &Env<'_>) -> Outcome<()> {
        let data = self.chunks.data;
        while self.body.is_empty() {
            self.body = match self.bodies.next() {
                Some(body) => body,
                // 封包標頭另外存放時，沒有資料的封包不佔空間。
                None if self.headers.is_some() => break,
                None => return Err(Failure::Malformed),
            };
        }
        // SOP 之後是標頭。標頭的開頭不會是 0xff91。
        if data[self.body.clone()].starts_with(&[0xff, 0x91]) {
            self.body.start = (self.body.start + 6).min(self.body.end);
        }
        let (source, start) = match &self.headers {
            Some((bytes, at)) => (&**bytes, *at),
            None => (&data[..self.body.end], self.body.start),
        };
        let mut bits = Bits {
            data: source,
            at: start,
            byte: 0,
            left: 0,
        };
        let before = self.chunks.list.len();
        if bits.bit()? != 0 {
            let done = header(layout, at, layer, &mut bits, &mut self.chunks.list, env);
            if done.is_err() {
                self.discard(before);
                return done;
            }
        }
        let mut end = bits.finish();
        if source
            .get(end..)
            .is_some_and(|rest| rest.starts_with(&[0xff, 0x92]))
        {
            end += 2;
        }
        match &mut self.headers {
            Some((_, at)) => *at = end,
            None => self.body.start = end.min(self.body.end),
        }
        for at in before..self.chunks.list.len() {
            let chunk = &mut self.chunks.list[at];
            let length = index(chunk.length);
            let available = self.body.len();
            chunk.start = u32::try_from(self.body.start).map_err(|_| Failure::Malformed)?;
            if length > available {
                chunk.length = u32::try_from(available).map_err(|_| Failure::Malformed)?;
                chunk.is_cut = true;
                self.body.start = self.body.end;
                self.discard(at + 1);
                return Err(Failure::Malformed);
            }
            self.body.start += length;
        }
        Ok(())
    }

    /// 由 `first` 開始的資料段沒有對應的資料。
    fn discard(&mut self, first: usize) {
        for chunk in &mut self.chunks.list[first..] {
            (chunk.start, chunk.length, chunk.is_cut) = (0, 0, true);
        }
    }
}

/// 解讀不為空的封包標頭（B.10）。新的資料段加入 `list`。
fn header(
    layout: &mut Layout,
    precinct: usize,
    layer: u16,
    bits: &mut Bits<'_>,
    list: &mut ManagedVec<Chunk>,
    env: &Env<'_>,
) -> Outcome<()> {
    let precinct = layout.precincts[precinct];
    let plane = &layout.planes[usize::from(precinct.component)];
    let level = &plane.levels[usize::from(precinct.level)];
    for area in &layout.areas[precinct.areas()] {
        let nodes = tree_size(area.cells);
        env.spend(index(area.cells[0]) * index(area.cells[1]))?;
        let planes = level.bands[usize::from(area.band)].planes;
        let mut number = index(area.first);
        for y in 0..area.cells[1] {
            for x in 0..area.cells[0] {
                let cell = &mut layout.cells[number];
                number += 1;
                let [inclusion, zeros] = area.trees.map(index);
                let is_new = cell.first == NONE;
                let is_included = if is_new {
                    let tree = &mut layout.nodes[inclusion..inclusion + nodes];
                    below(tree, area.cells, [x, y], layer.saturating_add(1), bits)?
                } else {
                    bits.bit()? != 0
                };
                if !is_included {
                    continue;
                }
                if is_new {
                    let tree = &mut layout.nodes[zeros..zeros + nodes];
                    let mut count = 0;
                    while !below(tree, area.cells, [x, y], count + 1, bits)? {
                        count += 1;
                        if u32::from(count) > planes {
                            return Err(Failure::Malformed);
                        }
                    }
                    cell.zeros = u8::try_from(count).map_err(|_| Failure::Malformed)?;
                }
                let mut left = bits.passes()?;
                while bits.bit()? != 0 {
                    cell.bits += 1;
                    if cell.bits > 32 {
                        return Err(Failure::Malformed);
                    }
                }
                while left > 0 {
                    // 每段碼字各有長度（B.10.7.2）。
                    let passes = left.min(span(cell.passes.into(), plane.style));
                    let width = u32::from(cell.bits) + passes.ilog2();
                    if width > 32 {
                        return Err(Failure::Malformed);
                    }
                    let length = bits.bits(width)?;
                    let at = u32::try_from(list.len()).map_err(|_| Failure::Malformed)?;
                    list.push(Chunk {
                        start: 0,
                        length,
                        next: NONE,
                        // 一次至多 164 個階段。
                        passes: u8::try_from(passes).map_err(|_| Failure::Malformed)?,
                        is_cut: false,
                    })?;
                    if cell.last == NONE {
                        cell.first = at;
                    } else {
                        list[index(cell.last)].next = at;
                    }
                    cell.last = at;
                    cell.passes = cell
                        .passes
                        .checked_add(u16::try_from(passes).map_err(|_| Failure::Malformed)?)
                        .ok_or(Failure::Malformed)?;
                    left -= passes;
                }
            }
        }
    }
    Ok(())
}
