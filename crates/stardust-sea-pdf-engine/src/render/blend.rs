//! 預乘像素合成。每個事件完成後一次量化，逐列交付時才轉直通。
use crate::content::BlendMode;
use crate::{Error, Result};

use super::coverage::Rational as Q;

#[derive(Clone, Copy)]
pub(super) struct Premul(pub(super) [Q; 4]);

fn byte(value: u8) -> Result<Q> {
    Q::new(i128::from(value), 255)
}

fn unit(value: Q) -> Result<Q> {
    if value.sign().is_lt() || value.compare(Q::ONE).is_gt() {
        return Err(Error::InvalidGeometry);
    }
    Ok(value)
}

impl Premul {
    pub(super) fn straight(color: [Q; 4]) -> Result<Self> {
        let [r, g, b, a] = color;
        let a = unit(a)?;
        Ok(Self([
            unit(r)?.mul(a)?,
            unit(g)?.mul(a)?,
            unit(b)?.mul(a)?,
            a,
        ]))
    }

    pub(super) fn rgba8(color: [u8; 4]) -> Result<Self> {
        let [r, g, b, a] = color;
        Self::straight([byte(r)?, byte(g)?, byte(b)?, byte(a)?])
    }

    fn stored([r, g, b, a]: [u8; 4]) -> Result<Self> {
        if r.max(g).max(b) > a {
            return Err(Error::InvalidGeometry);
        }
        Ok(Self([byte(r)?, byte(g)?, byte(b)?, byte(a)?]))
    }

    pub(super) fn encode(self) -> Result<[u8; 4]> {
        let [r, g, b, a] = self.0;
        Ok([r.alpha()?, g.alpha()?, b.alpha()?, a.alpha()?])
    }
}

fn composite(source: Premul, destination: Premul, factor: Q, mode: BlendMode) -> Result<Premul> {
    let scale = unit(factor)?;
    let u = source.0[3].mul(scale)?;
    let v = destination.0[3];
    let uncovered_source = Q::ONE.sub(u)?;
    let uncovered_destination = Q::ONE.sub(v)?;
    let mut out = [Q::ZERO; 4];
    for (i, channel) in out[..3].iter_mut().enumerate() {
        let src = source.0[i].mul(scale)?;
        let dst = destination.0[i];
        let behind = dst.mul(uncovered_source)?;
        *channel = match mode {
            BlendMode::Normal => src.add(behind)?,
            // src 和 dst 已包含各自 alpha，相乘即 u*v*B(b,s)。
            BlendMode::Multiply => src
                .mul(uncovered_destination)?
                .add(behind)?
                .add(src.mul(dst)?)?,
            _ => return Err(crate::Error::Unsupported),
        };
    }
    out[3] = u.add(v.mul(uncovered_source)?)?;
    Ok(Premul(out))
}

/// 覆蓋率與操作透明度各乘一次。來源若有影像遮罩，其 alpha
/// 已包含該遮罩。完成四個色頻後才修改目的像素。
pub(super) fn over(
    destination: &mut [u8; 4],
    source: Premul,
    coverage: u8,
    opacity: Q,
    mode: BlendMode,
) -> Result<()> {
    let factor = byte(coverage)?.mul(unit(opacity)?)?;
    *destination = composite(source, Premul::stored(*destination)?, factor, mode)?.encode()?;
    Ok(())
}

pub(super) fn to_straight([r, g, b, a]: [u8; 4]) -> Result<[u8; 4]> {
    if r.max(g).max(b) > a {
        return Err(Error::InvalidGeometry);
    }
    if a == 255 {
        return Ok([r, g, b, a]);
    }
    if a == 0 {
        return Ok([0; 4]);
    }
    let channel = |value| Q::new(i128::from(value), i128::from(a))?.alpha();
    Ok([channel(r)?, channel(g)?, channel(b)?, a])
}

#[cfg(test)]
mod tests {
    use super::{BlendMode, Premul, Q, composite, over, to_straight};
    use crate::Error;

    #[test]
    fn exact_normal_and_multiply_match_independent_rational_vectors() {
        let q = |a, b| Q::new(a, b).expect("有理數");
        let src = Premul::straight([q(1, 4), q(1, 4), q(1, 4), q(1, 2)]).expect("來源");
        let dst = Premul::straight([q(1, 2); 4]).expect("背景");
        for (mode, expected, byte) in [
            (BlendMode::Normal, q(1, 4), 64),
            (BlendMode::Multiply, q(7, 32), 56),
        ] {
            let out = composite(src, dst, Q::ONE, mode).expect("混合");
            assert_eq!(out.0, [expected, expected, expected, q(3, 4)]);
            assert_eq!(out.encode(), Ok([byte, byte, byte, 191]));
        }
    }

    #[test]
    fn stored_alpha_and_order_and_late_error() {
        let red = Premul::rgba8([255, 0, 0, 128]).expect("紅");
        let blue = Premul::rgba8([0, 0, 255, 128]).expect("藍");
        for (first, second, expected) in [
            (red, blue, [64, 0, 128, 192]),
            (blue, red, [128, 0, 64, 192]),
        ] {
            let mut out = [0; 4];
            over(&mut out, first, 255, Q::ONE, BlendMode::Normal).expect("先畫");
            over(&mut out, second, 255, Q::ONE, BlendMode::Normal).expect("後畫");
            assert_eq!(out, expected);
            over(&mut out, red, 0, Q::ONE, BlendMode::Multiply).expect("空覆蓋");
            assert_eq!(out, expected);
            assert_eq!(
                over(
                    &mut out,
                    red,
                    255,
                    Q::new(2, 1).expect("超界"),
                    BlendMode::Multiply
                ),
                Err(Error::InvalidGeometry)
            );
            assert_eq!(out, expected);
        }
        assert_eq!(to_straight([64, 0, 128, 192]), Ok([85, 0, 170, 192]));
        assert_eq!(to_straight([0; 4]), Ok([0; 4]));
        let mut half = [0; 4];
        over(&mut half, red, 128, Q::HALF, BlendMode::Normal).expect("只乘一次");
        assert_eq!(half, [32, 0, 0, 32]);
    }
}
