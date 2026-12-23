//! 預乘 RGBA8 的整數混色。
//!
//! 顏色與透明度先量化為 16 位元，其餘運算以單一公分母完成，每次混色只捨入一次。
//! 公分母是奇數，因此結果不會恰好落在兩階的中點。
use crate::content::BlendMode;
use crate::{Error, Result};

pub(super) type Pixel = [u8; 4];

/// 顏色與透明度的滿刻度，是 255 的倍數，8 位元顏色可精確表示。
const FULL: u64 = 65535;
const COMMON: u64 = 255 * FULL * FULL;

/// 單一顏色與透明度的來源。
#[derive(Clone, Copy)]
pub(super) struct Paint {
    /// 顏色與透明度的乘積，滿刻度為 `FULL`²。
    tint: [u64; 3],
    opacity: u64,
    mode: BlendMode,
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "先確認位於 0 至 1"
)]
fn quantize(value: f64) -> Result<u64> {
    if (0. ..=1.).contains(&value) {
        Ok((value * 65535. + 0.5) as u64)
    } else {
        Err(Error::InvalidGeometry)
    }
}

fn round(value: u64) -> u8 {
    // 呼叫端的分子不超過 255 倍公分母。
    u8::try_from((value + COMMON / 2) / COMMON).unwrap_or(u8::MAX)
}

impl Paint {
    pub(super) fn new([r, g, b]: [f64; 3], opacity: f64, mode: BlendMode) -> Result<Self> {
        let opacity = quantize(opacity)?;
        Ok(Self {
            tint: [
                quantize(r)? * opacity,
                quantize(g)? * opacity,
                quantize(b)? * opacity,
            ],
            opacity,
            mode,
        })
    }

    /// 已預乘 alpha 的顏色，例如圖片像素，再整體乘上 `opacity`。
    #[inline]
    pub(super) fn premultiplied(
        [r, g, b, a]: [f64; 4],
        opacity: f64,
        mode: BlendMode,
    ) -> Result<Self> {
        // 面積平均的捨入可能略超出範圍。NaN 仍會被拒絕。
        let scale = |v: f64| quantize((v * opacity).min(1.));
        let alpha = scale(a)?;
        let tint = |v: f64| Ok::<_, Error>(scale(v)?.min(alpha) * FULL);
        Ok(Self {
            tint: [tint(r)?, tint(g)?, tint(b)?],
            opacity: alpha,
            mode,
        })
    }

    /// 以覆蓋率 `coverage` 疊到目的像素。覆蓋率與透明度各乘一次。
    #[inline]
    pub(super) fn over(&self, destination: Pixel, coverage: u8) -> Pixel {
        // 其餘模式需要除法，改用浮點。目的地透明時結果與 `Normal` 相同。
        if !matches!(self.mode, BlendMode::Normal | BlendMode::Multiply) && destination[3] > 0 {
            return self.mix(destination, coverage);
        }
        let source = u64::from(coverage) * self.opacity;
        let rest = (255 * FULL - source) * FULL;
        let [.., alpha] = destination.map(u64::from);
        let mut output = destination;
        for (slot, tint) in output.iter_mut().zip(self.tint) {
            let behind = u64::from(*slot);
            // 目的地顏色與 alpha 都已預乘，相乘項即 αs·αb·Cs·Cb。
            let share = if self.mode == BlendMode::Multiply {
                255 - alpha + behind
            } else {
                255
            };
            *slot = round(tint * u64::from(coverage) * share + behind * rest);
        }
        output[3] = round(FULL * source * 255 + alpha * rest);
        output
    }
}

impl Paint {
    /// 群組自身的 alpha 疊上這個來源後的值。
    pub(super) fn union(&self, alpha: u8, coverage: u8) -> u8 {
        let normal = Self {
            mode: BlendMode::Normal,
            ..*self
        };
        normal.over([0, 0, 0, alpha], coverage)[3]
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "刻度不超過 2³²，可精確表示"
    )]
    #[inline(never)]
    fn mix(&self, destination: Pixel, coverage: u8) -> Pixel {
        let full = FULL as f64;
        let opacity = self.opacity as f64 / full;
        if opacity <= 0. {
            return destination;
        }
        let source = self.tint.map(|tint| tint as f64 / (full * full) / opacity);
        let alpha = opacity * f64::from(coverage) / 255.;
        let [.., under] = destination.map(|level| f64::from(level) / 255.);
        let behind = [0, 1, 2].map(|i| (f64::from(destination[i]) / 255. / under).min(1.));
        let mixed = mode(self.mode, behind, source);
        let mut output = [0; 4];
        for i in 0..3 {
            let level = (1. - under) * alpha * source[i]
                + under * alpha * mixed[i]
                + (1. - alpha) * under * behind[i];
            output[i] = level8(level);
        }
        output[3] = level8(under + alpha - under * alpha);
        // 捨入後仍須維持預乘。
        for i in 0..3 {
            output[i] = output[i].min(output[3]);
        }
        output
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "先限制在 0 至 255"
)]
fn level8(value: f64) -> u8 {
    (value * 255.).round().clamp(0., 255.) as u8
}

const WEIGHTS: [f64; 3] = [0.3, 0.59, 0.11];

fn brightness(color: [f64; 3]) -> f64 {
    color
        .iter()
        .zip(WEIGHTS)
        .map(|(level, weight)| level * weight)
        .sum()
}

fn spread(color: [f64; 3]) -> [f64; 2] {
    [
        color.iter().copied().fold(f64::INFINITY, f64::min),
        color.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    ]
}

/// 將亮度調整為 `target`，超出範圍的部分向灰色收攏。
fn with_brightness(color: [f64; 3], target: f64) -> [f64; 3] {
    let shift = target - brightness(color);
    let color = color.map(|level| level + shift);
    let [low, high] = spread(color);
    color.map(|level| {
        let mut level = level;
        if low < 0. {
            level = target + (level - target) * target / (target - low);
        }
        if high > 1. {
            level = target + (level - target) * (1. - target) / (high - target);
        }
        level.clamp(0., 1.)
    })
}

/// 保留 `color` 的色相，將飽和度調整為 `target`。
fn with_saturation(color: [f64; 3], target: f64) -> [f64; 3] {
    let [low, high] = spread(color);
    if high <= low {
        return [0.; 3];
    }
    color.map(|level| (level - low) * target / (high - low))
}

/// 混合函式 `B(Cb, Cs)`，公式見 ISO 32000-1 §11.3.5。
fn mode(mode: BlendMode, behind: [f64; 3], source: [f64; 3]) -> [f64; 3] {
    let saturation = |color| {
        let [low, high] = spread(color);
        high - low
    };
    match mode {
        BlendMode::Hue => {
            let color = with_saturation(source, saturation(behind));
            return with_brightness(color, brightness(behind));
        }
        BlendMode::Saturation => {
            let color = with_saturation(behind, saturation(source));
            return with_brightness(color, brightness(behind));
        }
        BlendMode::Color => return with_brightness(source, brightness(behind)),
        BlendMode::Luminosity => return with_brightness(behind, brightness(source)),
        _ => {}
    }
    let mut output = [0.; 3];
    for ((slot, b), s) in output.iter_mut().zip(behind).zip(source) {
        *slot = separable(mode, b, s);
    }
    output
}

fn separable(mode: BlendMode, b: f64, s: f64) -> f64 {
    let hard = |b: f64, s: f64| {
        if s <= 0.5 {
            2. * b * s
        } else {
            let s = 2. * s - 1.;
            b + s - b * s
        }
    };
    match mode {
        BlendMode::Multiply => b * s,
        BlendMode::Screen => b + s - b * s,
        BlendMode::Overlay => hard(s, b),
        BlendMode::HardLight => hard(b, s),
        BlendMode::Darken => b.min(s),
        BlendMode::Lighten => b.max(s),
        BlendMode::ColorDodge if b <= 0. => 0.,
        BlendMode::ColorDodge if s >= 1. => 1.,
        BlendMode::ColorDodge => (b / (1. - s)).min(1.),
        BlendMode::ColorBurn if b >= 1. => 1.,
        BlendMode::ColorBurn if s <= 0. => 0.,
        BlendMode::ColorBurn => 1. - ((1. - b) / s).min(1.),
        BlendMode::SoftLight if s <= 0.5 => b - (1. - 2. * s) * b * (1. - b),
        BlendMode::SoftLight => {
            let root = if b <= 0.25 {
                ((16. * b - 12.) * b + 4.) * b
            } else {
                b.sqrt()
            };
            b + (2. * s - 1.) * (root - b)
        }
        BlendMode::Difference => (b - s).abs(),
        BlendMode::Exclusion => b + s - 2. * b * s,
        _ => s,
    }
}

/// 由含背景的結果移除背景，得到群組自身的預乘顏色。
///
/// 結果滿足「以 `Normal` 疊回原背景即得原結果」，與 ISO 32000-1 §11.4.8 的算式相同。
pub(super) fn without_backdrop(pixel: Pixel, backdrop: Pixel, shape: u8) -> [f64; 4] {
    let alpha = f64::from(shape) / 255.;
    let mut output = [alpha; 4];
    for i in 0..3 {
        let level = f64::from(pixel[i]) - (1. - alpha) * f64::from(backdrop[i]);
        output[i] = (level / 255.).clamp(0., alpha);
    }
    output
}

/// 疊在不透明的 `backdrop` 上之後的亮度。
pub(super) fn luminosity(pixel: Pixel, backdrop: [f64; 3]) -> u8 {
    let [r, g, b, a] = pixel.map(|level| f64::from(level) / 255.);
    let rest = 1. - a;
    level8(brightness([
        r + rest * backdrop[0],
        g + rest * backdrop[1],
        b + rest * backdrop[2],
    ]))
}

/// 預乘轉直通 alpha。
pub(super) fn straight([r, g, b, a]: Pixel) -> Pixel {
    match a {
        0 => [0; 4],
        255 => [r, g, b, a],
        _ => {
            let alpha = u32::from(a);
            let channel = |value: u8| {
                let value = (u32::from(value) * 510 + alpha) / (2 * alpha);
                u8::try_from(value).unwrap_or(u8::MAX)
            };
            [channel(r), channel(g), channel(b), a]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::blend::{self, Premul};
    use crate::render::coverage::Rational as Q;

    /// 與有理數混色逐值比較。8 位元顏色與透明度可精確表示，結果必須相同。
    #[test]
    fn matches_rational_blending() {
        let q = |v: u8| Q::new(i128::from(v), 255).expect("有理數");
        let levels = [0, 1, 7, 64, 127, 128, 200, 254, 255];
        let mut count = 0;
        for mode in [BlendMode::Normal, BlendMode::Multiply] {
            for (coverage, opacity) in levels.iter().flat_map(|&a| levels.map(|b| (a, b))) {
                for (color, alpha) in levels.iter().flat_map(|&a| levels.map(|b| (a, b))) {
                    let destination = [alpha, alpha / 2, alpha / 7, alpha];
                    let [c, o] = [color, opacity].map(|v| f64::from(v) / 255.);
                    let paint = Paint::new([c, 0.4, 1.], o, mode).expect("來源");
                    let mut expected = destination;
                    let source =
                        Premul::straight([q(color), q(102), Q::ONE, Q::ONE]).expect("來源");
                    blend::over(&mut expected, source, coverage, q(opacity), mode).expect("混色");
                    let actual = paint.over(destination, coverage);
                    assert_eq!(
                        actual, expected,
                        "{mode:?} {coverage} {opacity} {color} {alpha}"
                    );
                    assert!(actual[..3].iter().all(|&v| v <= actual[3]), "預乘");
                    assert_eq!(Ok(straight(actual)), blend::to_straight(actual));
                    count += 1;
                }
            }
        }
        assert_eq!(count, 2 * 9 * 9 * 9 * 9);
    }

    #[test]
    fn order_opacity_and_invalid_input() {
        let paint = |c, o| Paint::new(c, o, BlendMode::Normal).expect("來源");
        let (red, blue) = (paint([1., 0., 0.], 0.5), paint([0., 0., 1.], 0.5));
        assert_eq!(blue.over(red.over([0; 4], 255), 255), [64, 0, 128, 192]);
        assert_eq!(red.over(blue.over([0; 4], 255), 255), [128, 0, 64, 192]);
        assert_eq!(red.over([10, 20, 30, 40], 0), [10, 20, 30, 40]);
        for bad in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert!(Paint::new([bad, 0., 0.], 1., BlendMode::Normal).is_err());
            assert!(Paint::new([0.; 3], bad, BlendMode::Multiply).is_err());
        }
    }
}
