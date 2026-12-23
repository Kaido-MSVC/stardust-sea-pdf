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
    pub(super) fn over(&self, destination: Pixel, coverage: u8) -> Pixel {
        let source = u64::from(coverage) * self.opacity;
        let rest = (255 * FULL - source) * FULL;
        let [.., alpha] = destination.map(u64::from);
        let mut output = destination;
        for (slot, tint) in output.iter_mut().zip(self.tint) {
            let behind = u64::from(*slot);
            // 目的地顏色與 alpha 都已預乘，相乘項即 αs·αb·Cs·Cb。
            let share = match self.mode {
                BlendMode::Normal => 255,
                BlendMode::Multiply => 255 - alpha + behind,
            };
            *slot = round(tint * u64::from(coverage) * share + behind * rest);
        }
        output[3] = round(FULL * source * 255 + alpha * rest);
        output
    }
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
