//! 一般區域與一般精修區域（T.88 §6.2、§6.3）。

use super::Env;
use super::arith::{Arith, Stats, stats};
use super::bitmap::Bitmap;
use super::int;
use crate::buffers::ManagedVec;
use crate::{Error, Result, ccitt};

/// 相對於目前像素的位置。
pub(super) type Offset = [i64; 2];

/// 是否以參考列或參考點陣圖預測（TPGDON、TPGRON）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Prediction {
    Off,
    On,
}

impl Prediction {
    pub(super) fn new(flags: u8, bit: u8) -> Self {
        if flags & bit == 0 {
            Self::Off
        } else {
            Self::On
        }
    }
}

/// 圖 3 至 6 的一種範本。脈絡依閱讀順序排列，目前像素左邊一格為最低位元。
struct Layout {
    bits: u32,
    /// 前兩列與前一列：最右一格超前目前像素的格數，以及在脈絡中的位元。
    above: [(usize, u32); 2],
    /// 各 AT 像素的預設位置與在脈絡中的位元。
    adaptive: &'static [(Offset, u32)],
    /// 解碼 SLTP 使用的脈絡（圖 8 至 11）。
    typical: usize,
}

const LAYOUTS: [Layout; 4] = [
    Layout {
        bits: 16,
        above: [(2, 11), (3, 4)],
        adaptive: &[([3, -1], 4), ([-3, -1], 10), ([2, -2], 11), ([-2, -2], 15)],
        typical: 0x9b25,
    },
    Layout {
        bits: 13,
        above: [(2, 9), (3, 3)],
        adaptive: &[([3, -1], 3)],
        typical: 0x0795,
    },
    Layout {
        bits: 10,
        above: [(1, 7), (2, 2)],
        adaptive: &[([2, -1], 2)],
        typical: 0x00e5,
    },
    Layout {
        bits: 10,
        // 這個範本不使用前兩列。
        above: [(0, u32::MAX), (2, 4)],
        adaptive: &[([2, -1], 4)],
        typical: 0x0195,
    },
];

pub(super) struct Template {
    layout: &'static Layout,
    /// 不在預設位置的 AT 像素，以及在脈絡中的位元。
    moved: Vec<(Offset, u32)>,
}

impl Template {
    /// `number` 為 0 至 3。`adaptive` 是各 AT 像素的位置，數量不足時使用預設值。
    pub(super) fn new(number: u8, adaptive: &[Offset]) -> Result<Self> {
        let layout = &LAYOUTS[usize::from(number & 3)];
        let mut moved = Vec::new();
        for (&at, &(nominal, bit)) in adaptive.iter().zip(layout.adaptive) {
            if at[1] > 0 || (at[1] == 0 && at[0] >= 0) {
                return Err(Error::Malformed);
            }
            if at != nominal {
                moved.push((at, bit));
            }
        }
        Ok(Self { layout, moved })
    }

    /// 讀取 AT 像素欄位，回傳範本與其餘資料。
    pub(super) fn read(number: u8, data: &[u8]) -> Result<(Self, &[u8])> {
        let count = LAYOUTS[usize::from(number & 3)].adaptive.len();
        let (offsets, rest) = offsets(data, count)?;
        Ok((Self::new(number, &offsets[..count])?, rest))
    }

    pub(super) fn stats(&self, env: &Env<'_>) -> Result<Stats> {
        stats(1 << self.layout.bits, env)
    }
}

fn offsets(data: &[u8], count: usize) -> Result<([Offset; 4], &[u8])> {
    let (bytes, rest) = data.split_at_checked(2 * count).ok_or(Error::Malformed)?;
    let mut offsets = [[0; 2]; 4];
    for (offset, pair) in offsets.iter_mut().zip(bytes.chunks_exact(2)) {
        *offset = [pair[0], pair[1]].map(|byte| i64::from(i8::from_be_bytes([byte])));
    }
    Ok((offsets, rest))
}

/// 每個像素一個位元組，右邊多出三格 0。
type Line = ManagedVec<u8>;

fn pack(line: &[u8], row: &mut [u8]) {
    for (byte, pixels) in row.iter_mut().zip(line.chunks(8)) {
        let packed = pixels.iter().fold(0, |byte, pixel| byte << 1 | pixel);
        *byte = packed << (8 - pixels.len());
    }
}

/// 以算術編碼解出整張點陣圖。失敗時 `out` 保留資料結束前的各列。
pub(super) fn decode(
    out: &mut Bitmap,
    template: &Template,
    prediction: Prediction,
    skip: Option<&Bitmap>,
    arith: &mut Arith<'_>,
    stats: &mut Stats,
    env: &mut Env<'_>,
) -> Result<()> {
    let layout = template.layout;
    // 三列輪流使用：前兩列、前一列、目前這一列。
    let mut lines = [(); 3].map(|()| ManagedVec::new(env.pool));
    for line in &mut lines {
        line.resize(out.width + 3, 0)?;
    }
    let mut is_same = false;
    let mut sound = 0;
    for y in 0..out.height {
        let done = env.pay(out.width + 8).and_then(|()| arith.check());
        if let Err(error) = done {
            out.clear(sound);
            return Err(error);
        }
        if prediction == Prediction::On {
            is_same ^= arith.decode(&mut stats[layout.typical]) == 1;
        }
        let [above2, above1, line] = &mut lines;
        if is_same {
            line.copy_from_slice(above1);
        } else if template.moved.is_empty() && skip.is_none() {
            plain_row(layout, [above2, above1], line, arith, stats);
        } else {
            moved_row(
                template,
                [above2, above1],
                (line, y),
                (out, skip),
                arith,
                stats,
            );
        }
        pack(&lines[2][..out.width], out.row_mut(y));
        lines.rotate_left(1);
        if arith.beyond == 0 {
            sound = y + 1;
        }
    }
    arith.check().inspect_err(|_| out.clear(sound))
}

/// 移入新像素前保留的位元。
fn keep(layout: &Layout) -> usize {
    let mut keep = (1 << layout.bits) - 2;
    for (_, bit) in layout.above {
        keep &= !1_usize.checked_shl(bit).unwrap_or(0);
    }
    keep
}

/// 目前像素在 x = 0 之前的脈絡。
fn lead(layout: &Layout, above: [&Line; 2]) -> usize {
    let keep = keep(layout);
    let longest = layout.above[1].0;
    (0..longest).fold(0, |context, x| {
        let mut context = context << 1 & keep;
        for ((ahead, bit), line) in layout.above.into_iter().zip(above) {
            if let Some(x) = (x + ahead).checked_sub(longest) {
                context |= usize::from(line[x]).checked_shl(bit).unwrap_or(0);
            }
        }
        context
    })
}

/// 所有 AT 像素都在預設位置。
fn plain_row(
    layout: &Layout,
    above: [&Line; 2],
    line: &mut Line,
    arith: &mut Arith<'_>,
    stats: &mut Stats,
) {
    let keep = keep(layout);
    let mut context = lead(layout, above);
    let [(ahead2, bit2), (ahead1, bit1)] = layout.above;
    // 沒有前兩列的範本，該列的像素不影響脈絡。
    let mask2 = 1_usize.checked_shl(bit2).unwrap_or(0);
    let stats = &mut stats[..1 << layout.bits];
    let width = line.len() - 3;
    let ahead = above[0][ahead2..].iter().zip(&above[1][ahead1..]);
    let mut last = 0;
    for (pixel, (&two, &one)) in line[..width].iter_mut().zip(ahead) {
        context = context << 1 & keep
            | (mask2 * usize::from(two))
            | usize::from(one) << bit1
            | usize::from(last);
        last = arith.decode(&mut stats[context]);
        *pixel = last;
    }
}

/// 有 AT 像素移動，或有略過的像素。
fn moved_row(
    template: &Template,
    above: [&Line; 2],
    (line, y): (&mut Line, usize),
    (out, skip): (&Bitmap, Option<&Bitmap>),
    arith: &mut Arith<'_>,
    stats: &mut Stats,
) {
    let layout = template.layout;
    let keep = keep(layout);
    let mut context = lead(layout, above);
    let mut last = 0;
    for x in 0..out.width {
        context = context << 1 & keep | usize::from(last);
        for ((ahead, bit), line) in layout.above.into_iter().zip(above) {
            context |= usize::from(line[x + ahead]).checked_shl(bit).unwrap_or(0);
        }
        let (column, row) = (int(x), int(y));
        last = 0;
        if skip.is_none_or(|skip| skip.get(column, row) == 0) {
            let mut actual = context;
            for &([dx, dy], bit) in &template.moved {
                let pixel = if dy == 0 {
                    let left = usize::try_from(column + dx).ok();
                    left.map_or(0, |left| line[left])
                } else {
                    out.get(column + dx, row + dy)
                };
                actual = actual & !(1 << bit) | usize::from(pixel) << bit;
            }
            last = arith.decode(&mut stats[actual]);
        }
        line[x] = last;
    }
}

/// 以 MMR 解出整張點陣圖，回傳讀取的位元組數。失敗時保留已解出的列。
pub(super) fn decode_mmr(out: &mut Bitmap, data: &[u8], env: &mut Env<'_>) -> Result<usize> {
    if out.width == 0 || out.height == 0 {
        return Ok(0);
    }
    let params = ccitt::Params {
        k: -1,
        columns: out.width,
        rows: out.height,
        byte_align: false,
        end_of_block: true,
        black_is_one: true,
    };
    let buffers = [ManagedVec::new(env.pool), ManagedVec::new(env.pool)];
    let mut y = 0;
    let used = ccitt::decode(data, params, None, buffers, |row| {
        env.pay(row.len() + 8)?;
        out.row_mut(y).copy_from_slice(row);
        y += 1;
        Ok(())
    })?;
    if y < out.height {
        return Err(Error::Malformed);
    }
    Ok(used)
}

/// 精修範本：已解出的點陣圖與參考點陣圖中使用的像素，依閱讀順序。
pub(super) struct Refinement {
    decoded: [Offset; 4],
    reference: [Offset; 9],
    used: usize,
    /// 解碼 SLTP 使用的脈絡（圖 14、15）。
    typical: usize,
}

impl Refinement {
    /// 讀取範本 0 的 AT 像素欄位，回傳範本與其餘資料。
    pub(super) fn read(number: u8, data: &[u8]) -> Result<(Self, &[u8])> {
        if number == 1 {
            let mut reference = [[0; 2]; 9];
            reference[..6].copy_from_slice(&[[0, -1], [-1, 0], [0, 0], [1, 0], [0, 1], [1, 1]]);
            let template = Self {
                decoded: [[-1, -1], [0, -1], [1, -1], [-1, 0]],
                reference,
                used: 6,
                typical: 0x008,
            };
            return Ok((template, data));
        }
        let ([first, second, ..], rest) = offsets(data, 2)?;
        if first[1] > 0 || (first[1] == 0 && first[0] >= 0) {
            return Err(Error::Malformed);
        }
        let template = Self {
            decoded: [first, [0, -1], [1, -1], [-1, 0]],
            reference: [
                second,
                [0, -1],
                [1, -1],
                [-1, 0],
                [0, 0],
                [1, 0],
                [-1, 1],
                [0, 1],
                [1, 1],
            ],
            used: 9,
            typical: 0x0010,
        };
        Ok((template, rest))
    }

    pub(super) fn stats(env: &Env<'_>) -> Result<Stats> {
        stats(1 << 13, env)
    }
}

/// 參考 `reference` 解出整張點陣圖。`offset` 是參考點陣圖左上角在 `out` 中的位置。
pub(super) fn refine(
    out: &mut Bitmap,
    template: &Refinement,
    prediction: Prediction,
    (reference, [dx, dy]): (&Bitmap, Offset),
    arith: &mut Arith<'_>,
    stats: &mut Stats,
    env: &mut Env<'_>,
) -> Result<()> {
    let mut is_predicted = false;
    let mut sound = 0;
    for row in 0..out.height {
        let done = env
            .pay(out.width.saturating_mul(4) + 8)
            .and_then(|()| arith.check());
        if let Err(error) = done {
            out.clear(sound);
            return Err(error);
        }
        if prediction == Prediction::On {
            is_predicted ^= arith.decode(&mut stats[template.typical]) == 1;
        }
        let y = int(row);
        for column in 0..out.width {
            let x = int(column);
            let old = |[ax, ay]: Offset| reference.get(x - dx + ax, y - dy + ay);
            let predicted = is_predicted
                .then(|| {
                    let center = old([0, 0]);
                    let same = (-1..=1).all(|ay| (-1..=1).all(|ax| old([ax, ay]) == center));
                    same.then_some(center)
                })
                .flatten();
            let pixel = predicted.unwrap_or_else(|| {
                let mut context = 0;
                for [ax, ay] in template.decoded {
                    context = context << 1 | usize::from(out.get(x + ax, y + ay));
                }
                for &at in &template.reference[..template.used] {
                    context = context << 1 | usize::from(old(at));
                }
                arith.decode(&mut stats[context])
            });
            // 之後的像素會讀取這一格。
            out.row_mut(row)[column / 8] |= pixel << (7 - column % 8);
        }
        if arith.beyond == 0 {
            sound = row + 1;
        }
    }
    arith.check().inspect_err(|_| out.clear(sound))
}
