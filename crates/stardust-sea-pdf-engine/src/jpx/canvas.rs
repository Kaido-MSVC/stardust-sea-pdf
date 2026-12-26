//! 還原後的成分樣本，以及圖磚的色彩轉換（ISO/IEC 15444-1 附錄 G）。

use super::{Env, Outcome};
use crate::buffers::ManagedVec;

/// 8 位元以下的樣本以 16 位元保存，其餘以 32 位元保存。兩者都是定點數。
enum Cells {
    Narrow(ManagedVec<i16>),
    Wide(ManagedVec<i32>),
}

/// 小數的位元數。16 位元時整數部分仍有 12 位元，足以容納 8 位元樣本的過衝。
const NARROW: u32 = 4;
const WIDE: u32 = 8;

/// 一個成分的所有樣本，尚未加上無號樣本的位移。
pub(super) struct Canvas {
    cells: Cells,
    /// 取樣位置的起點。
    pub(super) origin: [u32; 2],
    pub(super) size: [usize; 2],
}

/// 可以存入 [`Canvas`] 的還原結果。
pub(super) trait Value: Copy {
    /// 換成有 `bits` 個小數位元的定點數，超出範圍時取最接近的值。
    fn fixed(self, bits: u32) -> i32;
}

impl Value for i32 {
    fn fixed(self, bits: u32) -> i32 {
        self.saturating_mul(1 << bits)
    }
}

impl Value for f32 {
    fn fixed(self, bits: u32) -> i32 {
        rounded(self * f32::from(1_u16 << bits))
    }
}

/// 四捨五入，超出範圍時取最接近的值。
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "浮點數轉整數會飽和，NaN 為 0"
)]
pub(super) fn rounded(value: f32) -> i32 {
    (value + 0.5).floor() as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "超過 24 位元的係數只需要近似值"
)]
pub(super) fn real(value: i32) -> f32 {
    value as f32
}

impl Canvas {
    pub(super) fn new(
        origin: [u32; 2],
        size: [usize; 2],
        depth: u8,
        env: &Env<'_>,
    ) -> Outcome<Self> {
        let area = size[0] * size[1];
        let cells = if depth <= 8 {
            let mut cells = ManagedVec::new(env.pool);
            cells.resize(area, 0)?;
            Cells::Narrow(cells)
        } else {
            let mut cells = ManagedVec::new(env.pool);
            cells.resize(area, 0)?;
            Cells::Wide(cells)
        };
        Ok(Self {
            cells,
            origin,
            size,
        })
    }

    pub(super) fn bits(&self) -> u32 {
        match self.cells {
            Cells::Narrow(_) => NARROW,
            Cells::Wide(_) => WIDE,
        }
    }

    /// 存入一列還原結果。`x` 與 `y` 由 [`Self::origin`] 起算。
    pub(super) fn store<T: Value>(&mut self, [x, y]: [usize; 2], values: &[T]) {
        let start = y * self.size[0] + x;
        match &mut self.cells {
            Cells::Narrow(cells) => {
                for (cell, value) in cells[start..start + values.len()].iter_mut().zip(values) {
                    *cell = narrowed(value.fixed(NARROW));
                }
            }
            Cells::Wide(cells) => {
                for (cell, value) in cells[start..start + values.len()].iter_mut().zip(values) {
                    *cell = value.fixed(WIDE);
                }
            }
        }
    }

    /// 取出一列的定點數。
    pub(super) fn load(&self, [x, y]: [usize; 2], values: &mut [i32]) {
        let start = y * self.size[0] + x;
        match &self.cells {
            Cells::Narrow(cells) => {
                for (value, &cell) in values.iter_mut().zip(&cells[start..]) {
                    *value = cell.into();
                }
            }
            Cells::Wide(cells) => {
                let count = values.len();
                values.copy_from_slice(&cells[start..start + count]);
            }
        }
    }

    fn replace(&mut self, [x, y]: [usize; 2], values: &[i32]) {
        let start = y * self.size[0] + x;
        match &mut self.cells {
            Cells::Narrow(cells) => {
                for (cell, &value) in cells[start..].iter_mut().zip(values) {
                    *cell = narrowed(value);
                }
            }
            Cells::Wide(cells) => cells[start..start + values.len()].copy_from_slice(values),
        }
    }
}

fn narrowed(value: i32) -> i16 {
    let value = value.clamp(i16::MIN.into(), i16::MAX.into());
    i16::try_from(value).unwrap_or(0)
}

/// 色彩轉換的種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mix {
    Reversible,
    Irreversible,
}

/// 將圖磚範圍內的前三個成分還原為 RGB。三者的尺寸與位元數必須相同。
pub(super) fn unmix(
    mut canvases: [&mut Canvas; 3],
    [x, y]: [usize; 2],
    [width, height]: [usize; 2],
    mix: Mix,
    env: &Env<'_>,
) -> Outcome<()> {
    let bits = canvases[0].bits();
    let mut rows = [vec![0; width], vec![0; width], vec![0; width]];
    for y in y..y + height {
        env.check()?;
        for (canvas, row) in canvases.iter().zip(&mut rows) {
            canvas.load([x, y], row);
        }
        let [first, second, third] = &mut rows;
        let cells = first.iter_mut().zip(second).zip(third);
        match mix {
            Mix::Reversible => {
                for ((first, second), third) in cells {
                    let [luma, blue, red] = [*first, *second, *third].map(|value| value >> bits);
                    let green = luma.wrapping_sub(blue.wrapping_add(red) >> 2);
                    *first = red.wrapping_add(green).saturating_mul(1 << bits);
                    *second = green.saturating_mul(1 << bits);
                    *third = blue.wrapping_add(green).saturating_mul(1 << bits);
                }
            }
            Mix::Irreversible => {
                for ((first, second), third) in cells {
                    let [luma, blue, red] = [*first, *second, *third].map(real);
                    *first = rounded(luma + 1.402 * red);
                    *second = rounded(luma - 0.344_136 * blue - 0.714_136 * red);
                    *third = rounded(luma + 1.772 * blue);
                }
            }
        }
        for (canvas, row) in canvases.iter_mut().zip(&rows) {
            canvas.replace([x, y], row);
        }
    }
    Ok(())
}
