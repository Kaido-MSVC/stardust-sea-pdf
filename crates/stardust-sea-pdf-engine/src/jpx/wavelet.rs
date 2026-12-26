//! 反離散小波轉換（ISO/IEC 15444-1 附錄 F）。

use super::Env;
use crate::Result;
use crate::buffers::ManagedVec;

/// 垂直方向一次處理的欄數。
const LANES: usize = 16;

/// 一種小波使用的係數。
pub(super) trait Wave: Copy + Default {
    /// 由低頻與高頻還原，各自留在原本的陣列。`shift` 為 1 時，區間由奇數位置開始。
    fn synthesize<const N: usize>(low: &mut [[Self; N]], high: &mut [[Self; N]], shift: usize);

    /// 只有一個係數，而且位於奇數位置。
    fn halved(self) -> Self;
}

/// 5/3 可逆小波（F.3.8.1）。損壞的資料可能溢位，結果沒有意義但不影響其他圖磚。
impl Wave for i32 {
    fn synthesize<const N: usize>(low: &mut [[Self; N]], high: &mut [[Self; N]], shift: usize) {
        lift(low, high, shift, |value, a, b| {
            value.wrapping_sub(a.wrapping_add(b).wrapping_add(2) >> 2)
        });
        lift(high, low, 1 - shift, |value, a, b| {
            value.wrapping_add(a.wrapping_add(b) >> 1)
        });
    }

    fn halved(self) -> Self {
        self >> 1
    }
}

/// 9/7 不可逆小波（F.3.8.2，係數見表 F.4）。
impl Wave for f32 {
    fn synthesize<const N: usize>(low: &mut [[Self; N]], high: &mut [[Self; N]], shift: usize) {
        const ALPHA: f32 = -1.586_134_3;
        const BETA: f32 = -0.052_980_12;
        const GAMMA: f32 = 0.882_911_1;
        const DELTA: f32 = 0.443_506_85;
        const K: f32 = 1.230_174_1;
        for value in low.as_flattened_mut() {
            *value *= K;
        }
        for value in high.as_flattened_mut() {
            *value *= 1. / K;
        }
        lift(low, high, shift, |value, a, b| value - DELTA * (a + b));
        lift(high, low, 1 - shift, |value, a, b| value - GAMMA * (a + b));
        lift(low, high, shift, |value, a, b| value - BETA * (a + b));
        lift(high, low, 1 - shift, |value, a, b| value - ALPHA * (a + b));
    }

    fn halved(self) -> Self {
        self * 0.5
    }
}

/// 以兩側的 `others` 修正每個 `targets`。
///
/// 第 n 項的兩側是 `others` 的第 n + shift - 1 與 n + shift 項。超出範圍的一側依對稱延伸，
/// 改用另一側。兩個陣列合計至少兩項，因此至少有一側存在。
#[inline]
fn lift<T: Copy, const N: usize>(
    targets: &mut [[T; N]],
    others: &[[T; N]],
    shift: usize,
    step: impl Fn(T, T, T) -> T,
) {
    let apply = |target: &mut [T; N], a: &[T; N], b: &[T; N]| {
        for ((value, &a), &b) in target.iter_mut().zip(a).zip(b) {
            *value = step(*value, a, b);
        }
    };
    let Some(last) = others.len().checked_sub(1) else {
        return;
    };
    // 第一項左側沒有係數時，由第二項開始才是一般情形。
    let start = 1 - shift;
    if start == 1 {
        if let Some(first) = targets.first_mut() {
            apply(first, &others[0], &others[0]);
        }
    }
    let inner = targets.get_mut(start..).unwrap_or_default();
    for (target, pair) in inner.iter_mut().zip(others.windows(2)) {
        apply(target, &pair[0], &pair[1]);
    }
    for target in inner.iter_mut().skip(last) {
        apply(target, &others[last], &others[last]);
    }
}

/// 一個解析度層級的範圍：左、上、右、下。
pub(super) type Rect = [u32; 4];

pub(super) fn size([x0, y0, x1, y1]: Rect) -> [usize; 2] {
    // 座標不超過 32 位元，在支援的平台上不會失敗。
    [x1.saturating_sub(x0), y1.saturating_sub(y0)]
        .map(|edge| usize::try_from(edge).unwrap_or(usize::MAX))
}

/// 就地還原 `plane`。各子頻帶依 LL 在左上、HL 在右上、LH 在左下、HH 在右下排列，
/// `levels` 由最低的解析度開始。
pub(super) fn inverse<T: Wave>(
    plane: &mut [T],
    stride: usize,
    levels: &[Rect],
    env: &Env<'_>,
) -> Result<()> {
    let longest = levels.last().map_or(0, |&rect| {
        let [width, height] = size(rect);
        width.max(height)
    });
    let mut line = ManagedVec::new(env.pool);
    line.resize(longest, [T::default(); 1])?;
    let mut strip = ManagedVec::new(env.pool);
    strip.resize(longest, [T::default(); LANES])?;
    for pair in levels.windows(2) {
        let [[small_width, small_height], [width, height]] = [size(pair[0]), size(pair[1])];
        if width == 0 || height == 0 {
            continue;
        }
        let [across, down] = [pair[1][0], pair[1][1]].map(|start| usize::from(start % 2 == 1));
        for row in plane.chunks_mut(stride).take(height) {
            env.check()?;
            let row = &mut row[..width];
            for (cell, &value) in line.iter_mut().zip(&*row) {
                *cell = [value];
            }
            let (low, high) = line[..width].split_at_mut(small_width);
            restore(low, high, across);
            interleave(low, high, across, |at, [value]| row[at] = *value);
        }
        for left in (0..width).step_by(LANES) {
            env.check()?;
            let lanes = LANES.min(width - left);
            for (y, cell) in strip[..height].iter_mut().enumerate() {
                cell[..lanes].copy_from_slice(&plane[y * stride + left..][..lanes]);
            }
            let (low, high) = strip[..height].split_at_mut(small_height);
            restore(low, high, down);
            interleave(low, high, down, |y, cell| {
                plane[y * stride + left..][..lanes].copy_from_slice(&cell[..lanes]);
            });
        }
    }
    Ok(())
}

fn restore<T: Wave, const N: usize>(low: &mut [[T; N]], high: &mut [[T; N]], shift: usize) {
    if low.len() + high.len() > 1 {
        T::synthesize(low, high, shift);
    } else {
        // 只有一個係數時不經過濾波（F.3.6）。
        for value in high.as_flattened_mut() {
            *value = value.halved();
        }
    }
}

/// 依原本的位置交錯排列。`shift` 為 1 時，第一個位置是高頻。
fn interleave<T, const N: usize>(
    low: &[[T; N]],
    high: &[[T; N]],
    shift: usize,
    mut put: impl FnMut(usize, &[T; N]),
) {
    for (at, value) in low.iter().enumerate() {
        put(2 * at + shift, value);
    }
    for (at, value) in high.iter().enumerate() {
        put(2 * at + 1 - shift, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 逐項套用 F.3.6 的定義：先對稱延伸，再對整段執行各個步驟。
    fn reference(values: &[f64], start: i64) -> Vec<f64> {
        let count = i64::try_from(values.len()).expect("長度");
        if count == 1 {
            return vec![values[0] / if start % 2 == 0 { 1. } else { 2. }];
        }
        let mirrored = |at: i64| {
            let period = 2 * (count - 1);
            let at = (at - start).rem_euclid(period);
            values[usize::try_from(at.min(period - at)).expect("位置")]
        };
        let margin = 6;
        let first = start - margin;
        let mut line: Vec<_> = (first..start + count + margin).map(mirrored).collect();
        let is_odd = |at: usize| (i64::try_from(at).expect("位置") + first) % 2 != 0;
        let k = 1.230_174_104_914_001;
        for (at, value) in line.iter_mut().enumerate() {
            *value *= if is_odd(at) { 1. / k } else { k };
        }
        for (odd, factor) in [
            (false, 0.443_506_852_043_971),
            (true, 0.882_911_075_530_934),
            (false, -0.052_980_118_572_961),
            (true, -1.586_134_342_059_924),
        ] {
            for at in 1..line.len() - 1 {
                if is_odd(at) == odd {
                    line[at] -= factor * (line[at - 1] + line[at + 1]);
                }
            }
        }
        let margin = usize::try_from(margin).expect("邊界");
        line[margin..margin + values.len()].to_vec()
    }

    /// 每種長度與起點都和規格的定義相同。
    #[test]
    fn lifting_matches_the_definition() {
        for start in 0..2_u8 {
            for length in 1..=17_u8 {
                let values: Vec<_> = (0..length)
                    .map(|at| f64::from(u16::from(at) * 37 % 23) - 9.)
                    .collect();
                let expected = reference(&values, i64::from(start));
                let shift = usize::from(start);
                let part = |odd: usize| -> Vec<[f32; 1]> {
                    let skip = (odd + shift) % 2;
                    let kept = values.iter().skip(skip).step_by(2);
                    kept.map(|&value| [format!("{value}").parse().expect("數值")])
                        .collect()
                };
                let (mut low, mut high) = (part(0), part(1));
                restore(&mut low, &mut high, shift);
                interleave(&low, &high, shift, |at, [value]| {
                    let error = (f64::from(*value) - expected[at]).abs();
                    assert!(error < 1e-3, "{start} {length} {at}: {error}");
                });
            }
        }
    }
}
