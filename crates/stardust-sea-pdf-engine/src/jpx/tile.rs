//! 圖磚的分割（ISO/IEC 15444-1 附錄 B）與係數的還原。

use super::block::{Block, Completion, Kind, MAX_PLANES, NEGATIVE, Segment, span};
use super::codestream::{Coding, Component, Quantization, Settings};
use super::packet::{Chunk, Chunks, Node};
use super::wavelet::{self, Rect, Wave};
use super::{Env, Failure, Outcome, index};
use crate::buffers::ManagedVec;

/// 不存在的編號。
pub(super) const NONE: u32 = u32::MAX;

/// 除以二的次方並無條件進位。
pub(super) fn ceil_shift(value: u32, shift: u8) -> u32 {
    let raised = u64::from(value) + (1 << shift) - 1;
    u32::try_from(raised >> shift).unwrap_or(u32::MAX)
}

#[derive(Debug)]
pub(super) struct Band {
    pub(super) kind: Kind,
    rect: Rect,
    /// 在係數平面中的左上角。
    offset: [usize; 2],
    /// 位元平面數的上限（式 E-2 的 Mb，另加 `RGN` 的位移）。
    pub(super) planes: u32,
    /// 量化間距。可逆小波不使用。
    step: f32,
}

#[derive(Debug)]
pub(super) struct Level {
    pub(super) rect: Rect,
    pub(super) bands: Vec<Band>,
}

/// 一個圖磚內的一個成分。
#[derive(Debug)]
pub(super) struct Plane {
    pub(super) levels: Vec<Level>,
    pub(super) reversible: bool,
    pub(super) style: u8,
    shift: u8,
    /// 屬於此成分的分區。
    precincts: std::ops::Range<usize>,
}

/// 分區在一個子頻帶內的碼塊。
#[derive(Debug, Clone, Copy)]
pub(super) struct Area {
    pub(super) band: u8,
    /// 橫向與縱向的碼塊數。
    pub(super) cells: [u32; 2],
    /// 第一個碼塊。
    pub(super) first: u32,
    /// 兩個標籤樹的第一個節點：首次出現的層，以及全為零的位元平面數。
    pub(super) trees: [u32; 2],
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Precinct {
    pub(super) component: u16,
    pub(super) level: u8,
    /// 下一個封包的層。
    pub(super) layer: u16,
    /// 依位置排列時的縱向與橫向座標（B.12.1.3 至 B.12.1.5）。
    pub(super) place: [u32; 2],
    /// 第一個區域，以及區域數。
    first: u32,
    count: u8,
}

impl Precinct {
    pub(super) fn areas(&self) -> std::ops::Range<usize> {
        let first = index(self.first);
        first..first + usize::from(self.count)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Cell {
    /// 在係數平面中的位置。
    at: [u32; 2],
    size: [u16; 2],
    /// 第一段與最後一段資料，尚未出現時為 [`NONE`]。
    pub(super) first: u32,
    pub(super) last: u32,
    /// 已知的編碼階段數。
    pub(super) passes: u16,
    /// 全為零的位元平面數。
    pub(super) zeros: u8,
    /// 長度欄位的位元數（B.10.7.1 的 Lblock）。
    pub(super) bits: u8,
}

/// 一個圖磚的所有分區與碼塊。
pub(super) struct Layout {
    pub(super) planes: Vec<Plane>,
    pub(super) precincts: ManagedVec<Precinct>,
    pub(super) areas: ManagedVec<Area>,
    pub(super) cells: ManagedVec<Cell>,
    pub(super) nodes: ManagedVec<Node>,
}

/// 解出一個碼塊，結果留在 `block`。
fn open(
    cell: &Cell,
    band: &Band,
    plane: &Plane,
    chunks: &Chunks<'_>,
    block: &mut Block,
    env: &Env<'_>,
) -> Outcome<()> {
    let size = cell.size.map(usize::from);
    block.start(size);
    let planes = band.planes.saturating_sub(cell.zeros.into());
    if planes == 0 || planes > MAX_PLANES {
        env.note_partial();
        return Ok(());
    }
    // 每個階段走訪所有係數。
    env.spend(size[0] * size[1] * usize::from(cell.passes).min(3 * 30))?;
    let mut data = env.scratch.take();
    let mut at = cell.first;
    let mut pass = 0;
    while at != NONE {
        // 同一段碼字可以分散在多個封包。
        data.clear();
        let left = span(pass, plane.style);
        let (mut passes, mut is_cut) = (0, false);
        while passes < left && at != NONE {
            let chunk: &Chunk = &chunks.list[index(at)];
            data.extend_from_slice(chunks.bytes(chunk));
            passes += u32::from(chunk.passes);
            is_cut |= chunk.is_cut;
            at = chunk.next;
        }
        let segment = Segment {
            data: &data,
            passes,
            is_cut,
        };
        let done = block.decode(&segment, band.kind, plane.style, planes);
        if done == Completion::Cut {
            env.note_partial();
            break;
        }
        pass += passes;
    }
    env.scratch.replace(data);
    Ok(())
}

impl Layout {
    pub(super) fn new(
        rect: Rect,
        components: &[Component],
        settings: &Settings,
        env: &Env<'_>,
    ) -> Outcome<Self> {
        let mut layout = Self {
            planes: Vec::new(),
            precincts: ManagedVec::new(env.pool),
            areas: ManagedVec::new(env.pool),
            cells: ManagedVec::new(env.pool),
            nodes: ManagedVec::new(env.pool),
        };
        for (number, component) in components.iter().enumerate() {
            let coding = settings.coding[number].as_ref().ok_or(Failure::Malformed)?;
            let quantization = settings.quantization[number].as_ref();
            let quantization = quantization.ok_or(Failure::Malformed)?;
            let [x0, y0, x1, y1] = rect;
            let [across, down] = component.step;
            let own = [
                x0.div_ceil(across),
                y0.div_ceil(down),
                x1.div_ceil(across),
                y1.div_ceil(down),
            ];
            let shift = settings.shifts[number];
            let start = layout.precincts.len();
            let mut plane = Plane {
                levels: Vec::with_capacity(usize::from(coding.levels) + 1),
                reversible: coding.reversible,
                style: coding.style,
                shift,
                precincts: start..start,
            };
            for level in 0..=coding.levels {
                let previous = plane.levels.last().map_or([0; 4], |level| level.rect);
                let bands = bands(own, level, coding, quantization, component.depth, shift)
                    .into_iter()
                    .map(|mut band| {
                        let [width, height] = wavelet::size(previous);
                        band.offset = match band.kind {
                            Kind::Ll => [0, 0],
                            Kind::Hl => [width, 0],
                            Kind::Lh => [0, height],
                            Kind::Hh => [width, height],
                        };
                        band
                    })
                    .collect();
                let level_rect = own.map(|edge| ceil_shift(edge, coding.levels - level));
                let entry = Level {
                    rect: level_rect,
                    bands,
                };
                let number = u16::try_from(number).map_err(|_| Failure::Malformed)?;
                layout.divide(&entry, [number, level.into()], rect, component, coding, env)?;
                plane.levels.push(entry);
            }
            plane.precincts.end = layout.precincts.len();
            layout.planes.push(plane);
        }
        Ok(layout)
    }

    /// 將一個解析度層級分成分區與碼塊（B.6、B.7）。
    fn divide(
        &mut self,
        level: &Level,
        [component, number]: [u16; 2],
        tile: Rect,
        Component { step, .. }: &Component,
        coding: &Coding,
        env: &Env<'_>,
    ) -> Outcome<()> {
        let [x0, y0, x1, y1] = level.rect;
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        let number = u8::try_from(number).map_err(|_| Failure::Malformed)?;
        let exponents = coding.precincts[usize::from(number)];
        let below = coding.levels - number;
        let first = [x0 >> exponents[0], y0 >> exponents[1]];
        let end = [ceil_shift(x1, exponents[0]), ceil_shift(y1, exponents[1])];
        let [wide, high] = [end[0] - first[0], end[1] - first[1]];
        env.count(index(wide).saturating_mul(index(high)))?;
        // 分區左上角在參考格線上的位置。第一個分區可能由圖磚的邊緣開始。
        let place = |axis: usize, at: u32| {
            let start = u64::from(at) << exponents[axis];
            if start < u64::from(level.rect[axis]) {
                return tile[axis];
            }
            let start = (start << below).saturating_mul(u64::from(step[axis]));
            u32::try_from(start).unwrap_or(u32::MAX)
        };
        // 較高的層級以子頻帶的座標分割，邊長減半。
        let half = u8::from(number > 0);
        let sizes = exponents.map(|exponent| exponent - half);
        let block = [0, 1].map(|axis| coding.block[axis].min(sizes[axis]));
        for row in first[1]..end[1] {
            env.check()?;
            for column in first[0]..end[0] {
                let precinct = Precinct {
                    component,
                    level: number,
                    layer: 0,
                    place: [place(1, row), place(0, column)],
                    first: u32::try_from(self.areas.len()).map_err(|_| Failure::Malformed)?,
                    count: u8::try_from(level.bands.len()).map_err(|_| Failure::Malformed)?,
                };
                self.precincts.push(precinct)?;
                for (number, band) in (0..).zip(&level.bands) {
                    self.fill(band, number, [column, row], sizes, block, env)?;
                }
            }
        }
        Ok(())
    }

    /// 加入一個分區在 `band` 內的碼塊與標籤樹。
    fn fill(
        &mut self,
        band: &Band,
        number: u8,
        at: [u32; 2],
        sizes: [u8; 2],
        block: [u8; 2],
        env: &Env<'_>,
    ) -> Outcome<()> {
        let mut rect = [0; 4];
        for axis in 0..2 {
            let start = u64::from(at[axis]) << sizes[axis];
            let clip = |edge: u64| {
                let edge = edge.clamp(band.rect[axis].into(), band.rect[axis + 2].into());
                u32::try_from(edge).unwrap_or(u32::MAX)
            };
            rect[axis] = clip(start);
            rect[axis + 2] = clip(start + (1 << sizes[axis]));
        }
        let [x0, y0, x1, y1] = rect;
        let position = |length: usize| u32::try_from(length).map_err(|_| Failure::Malformed);
        let mut area = Area {
            band: number,
            cells: [0; 2],
            first: position(self.cells.len())?,
            trees: [position(self.nodes.len())?; 2],
        };
        if x0 < x1 && y0 < y1 {
            let start = [x0 >> block[0], y0 >> block[1]];
            let end = [ceil_shift(x1, block[0]), ceil_shift(y1, block[1])];
            area.cells = [end[0] - start[0], end[1] - start[1]];
            let count = index(area.cells[0]).saturating_mul(index(area.cells[1]));
            env.count(count)?;
            for row in start[1]..end[1] {
                for column in start[0]..end[0] {
                    let left = (column << block[0]).max(x0);
                    let top = (row << block[1]).max(y0);
                    // 碼塊邊長不超過 1,024。
                    let edge = |start: u32, at: u32, size: u8, end: u32| {
                        let stop = (u64::from(at) + 1) << size;
                        let stop = u32::try_from(stop).unwrap_or(u32::MAX).min(end);
                        u16::try_from(stop - start).map_err(|_| Failure::Malformed)
                    };
                    let size = [
                        edge(left, column, block[0], x1)?,
                        edge(top, row, block[1], y1)?,
                    ];
                    let at = [
                        position(index(left - band.rect[0]) + band.offset[0])?,
                        position(index(top - band.rect[1]) + band.offset[1])?,
                    ];
                    self.cells.push(Cell {
                        at,
                        size,
                        first: NONE,
                        last: NONE,
                        passes: 0,
                        zeros: 0,
                        bits: 3,
                    })?;
                }
            }
            let nodes = super::packet::tree_size(area.cells);
            area.trees[1] = area.trees[0] + position(nodes)?;
            self.nodes
                .resize(self.nodes.len() + 2 * nodes, Node::default())?;
        }
        self.areas.push(area)?;
        Ok(())
    }

    /// 有碼塊沒有記錄到最低的位元平面，即編碼時捨棄了部分資料。
    ///
    /// 完整的碼塊除了第一個位元平面只有一個階段，其餘各有三個。沒有出現過的碼塊可能全為零，
    /// 使用關注區時位元平面數另有意義，這兩種情況都無法判斷。
    pub(super) fn is_reduced(&self, number: usize) -> bool {
        let plane = &self.planes[number];
        plane.shift == 0
            && self.precincts[plane.precincts.clone()]
                .iter()
                .any(|precinct| {
                    let bands = &plane.levels[usize::from(precinct.level)].bands;
                    self.areas[precinct.areas()].iter().any(|area| {
                        let planes = bands[usize::from(area.band)].planes;
                        let first = index(area.first);
                        let count = index(area.cells[0]) * index(area.cells[1]);
                        self.cells[first..first + count].iter().any(|cell| {
                            let coded = planes.saturating_sub(cell.zeros.into());
                            cell.first != NONE && u32::from(cell.passes) + 2 < 3 * coded
                        })
                    })
                })
    }

    /// 解出一個成分的係數並還原為樣本。只處理前 `count` 個解析度層級。
    pub(super) fn restore<T: Wave>(
        &self,
        number: usize,
        count: usize,
        chunks: &Chunks<'_>,
        block: &mut Block,
        convert: impl Fn(i32, f32) -> T,
        env: &Env<'_>,
    ) -> Outcome<ManagedVec<T>> {
        let plane = &self.planes[number];
        let levels = &plane.levels[..count];
        let [width, height] = levels
            .last()
            .map_or([0; 2], |level| wavelet::size(level.rect));
        let mut output = ManagedVec::new(env.pool);
        let area = width.checked_mul(height).ok_or(Failure::Malformed)?;
        output.resize(area, T::default())?;
        for precinct in &self.precincts[plane.precincts.clone()] {
            let Some(level) = levels.get(usize::from(precinct.level)) else {
                break;
            };
            for area in &self.areas[precinct.areas()] {
                let band = &level.bands[usize::from(area.band)];
                let first = index(area.first);
                let count = index(area.cells[0]) * index(area.cells[1]);
                for cell in &self.cells[first..first + count] {
                    if cell.first == NONE {
                        continue;
                    }
                    open(cell, band, plane, chunks, block, env)?;
                    let [x, y] = cell.at.map(index);
                    let [columns, _] = cell.size.map(usize::from);
                    let rows = output[y * width..].chunks_mut(width);
                    for (row, values) in rows.zip(block.values.chunks_exact(columns)) {
                        for (target, &value) in row[x..x + columns].iter_mut().zip(values) {
                            *target = convert(signed(value, plane.shift), band.step);
                        }
                    }
                }
            }
        }
        let rects: Vec<_> = levels.iter().map(|level| level.rect).collect();
        wavelet::inverse(&mut output, width, &rects, env)?;
        Ok(output)
    }
}

/// 換成兩倍的有號數值，並還原 `RGN` 的位移（附錄 H.1）。
fn signed(value: u32, shift: u8) -> i32 {
    let mut magnitude = value & !NEGATIVE;
    if shift > 0 && (magnitude >> 1).checked_shr(shift.into()).unwrap_or(0) != 0 {
        magnitude >>= shift;
    }
    let magnitude = i32::try_from(magnitude).unwrap_or(i32::MAX);
    if value & NEGATIVE == 0 {
        magnitude
    } else {
        -magnitude
    }
}

/// 一個解析度層級的子頻帶（式 B-15、E-2 至 E-5）。
fn bands(
    own: Rect,
    level: u8,
    coding: &Coding,
    quantization: &Quantization,
    depth: u8,
    shift: u8,
) -> Vec<Band> {
    let kinds: &[(Kind, [u32; 2], i32)] = if level == 0 {
        &[(Kind::Ll, [0, 0], 0)]
    } else {
        &[
            (Kind::Hl, [1, 0], 1),
            (Kind::Lh, [0, 1], 1),
            (Kind::Hh, [1, 1], 2),
        ]
    };
    // 子頻帶所在的分解層級。
    let depth_below = coding.levels - level + u8::from(level > 0);
    let first = usize::from(level.saturating_sub(1)) * 3 + usize::from(level > 0);
    let each = kinds.iter().enumerate().map(|(at, &(kind, high, gain))| {
        let edge = |value: u32, axis: usize| {
            if high[axis] == 0 {
                return ceil_shift(value, depth_below);
            }
            // 分子可能為負，進位後為 0。
            let value = u64::from(value).saturating_sub(1 << (depth_below - 1));
            let raised = value + (1 << depth_below) - 1;
            u32::try_from(raised >> depth_below).unwrap_or(u32::MAX)
        };
        // 缺少的項目視為沒有任何位元平面，對應的碼塊留白。
        let (exponent, mantissa) = quantization.step(first + at).unwrap_or((0, 0));
        let planes = u32::from(quantization.guard) + u32::from(exponent) + u32::from(shift);
        let power = i32::from(depth) + gain - i32::from(exponent);
        Band {
            kind,
            rect: [
                edge(own[0], 0),
                edge(own[1], 1),
                edge(own[2], 0),
                edge(own[3], 1),
            ],
            offset: [0; 2],
            planes: planes.saturating_sub(1),
            step: 2_f32.powi(power) * (1. + f32::from(mantissa) / 2048.),
        }
    });
    each.collect()
}
