//! 以像素中心反向映射圖片，直接借用已解碼資產。
use std::sync::atomic::AtomicBool;

use crate::content::Matrix;
use crate::image::{Interpolation, Placement};
use crate::syntax::object::cancelled;
use crate::{Error, Result};

use super::blend::Premul;
use super::coverage::Rational as Q;

#[derive(Clone, Copy)]
pub(super) struct Transform([Q; 6]);

impl Transform {
    #[expect(clippy::many_single_char_names, reason = "沿用仿射係數記號")]
    pub(super) fn new(matrix: Matrix) -> Result<Self> {
        let [a, b, c, d, e, f] = matrix.0;
        Ok(Self([
            Q::from_f64(a)?,
            Q::from_f64(b)?,
            Q::from_f64(c)?,
            Q::from_f64(d)?,
            Q::from_f64(e)?,
            Q::from_f64(f)?,
        ]))
    }

    #[expect(clippy::many_single_char_names, reason = "沿用仿射係數記號")]
    pub(super) fn point(self, [x, y]: [Q; 2]) -> Result<[Q; 2]> {
        let [a, b, c, d, e, f] = self.0;
        Ok([
            a.mul(x)?.add(c.mul(y)?)?.add(e)?,
            b.mul(x)?.add(d.mul(y)?)?.add(f)?,
        ])
    }

    #[expect(clippy::many_single_char_names, reason = "沿用仿射係數記號")]
    fn composed(self, rhs: Self) -> Result<Self> {
        let [a, b, c, d, ..] = self.0;
        let [r, s, t, u, x, y] = rhs.0;
        let [e, f] = self.point([x, y])?;
        Ok(Self([
            a.mul(r)?.add(c.mul(s)?)?,
            b.mul(r)?.add(d.mul(s)?)?,
            a.mul(t)?.add(c.mul(u)?)?,
            b.mul(t)?.add(d.mul(u)?)?,
            e,
            f,
        ]))
    }

    #[expect(clippy::many_single_char_names, reason = "沿用仿射係數記號")]
    fn inverse(self) -> Result<Self> {
        let [a, b, c, d, e, f] = self.0;
        let det = a.mul(d)?.sub(b.mul(c)?)?;
        if det == Q::ZERO {
            return Err(Error::InvalidGeometry);
        }
        Ok(Self([
            d.div(det)?,
            Q::ZERO.sub(b)?.div(det)?,
            Q::ZERO.sub(c)?.div(det)?,
            a.div(det)?,
            c.mul(f)?.sub(d.mul(e)?)?.div(det)?,
            b.mul(e)?.sub(a.mul(f)?)?.div(det)?,
        ]))
    }
}

struct Image<'a> {
    width: usize,
    height: usize,
    rgba: &'a [u8],
    interpolation: Interpolation,
}

pub(super) struct Sampler<'a> {
    image: Image<'a>,
    inverse: Transform,
    cancel: &'a AtomicBool,
}

impl<'a> Sampler<'a> {
    pub(super) fn placement(
        placement: &'a Placement,
        page_to_device: Transform,
        cancel: &'a AtomicBool,
    ) -> Result<Self> {
        cancelled(cancel)?;
        let asset = &placement.asset;
        if let Some((dims, mode)) = asset.mask_grid {
            // 既有 RGBA 已合入外部遮罩。相同格位且皆最近鄰時，
            // 合併 alpha 可直接重用。其餘情形需保留獨立遮罩格位。
            if dims != [asset.width, asset.height]
                || mode != Interpolation::Off
                || placement.interpolate != Interpolation::Off
            {
                return Err(Error::Unsupported);
            }
        }
        Self::new(
            Image {
                width: asset.width,
                height: asset.height,
                rgba: asset.rgba(),
                interpolation: placement.interpolate,
            },
            page_to_device.composed(Transform::new(placement.transform)?)?,
            cancel,
        )
    }

    fn new(image: Image<'a>, map: Transform, cancel: &'a AtomicBool) -> Result<Self> {
        cancelled(cancel)?;
        let size = image
            .width
            .checked_mul(image.height)
            .and_then(|pixels| pixels.checked_mul(4));
        if image.width == 0 || image.height == 0 || size != Some(image.rgba.len()) {
            return Err(Error::InvalidGeometry);
        }
        Ok(Self {
            image,
            inverse: map.inverse()?,
            cancel,
        })
    }

    #[cfg(test)]
    fn pixel(&self, x: usize, y: usize) -> Result<Option<Premul>> {
        let [u, v] = self.coordinates(x, y)?;
        if u.sign().is_lt()
            || v.sign().is_lt()
            || !u.compare(Q::ONE).is_lt()
            || !v.compare(Q::ONE).is_lt()
        {
            return Ok(None);
        }
        self.at(u, v).map(Some)
    }

    fn coordinates(&self, x: usize, y: usize) -> Result<[Q; 2]> {
        cancelled(self.cancel)?;
        let [u, from_bottom] = self.inverse.point([
            Q::from_usize(x)?.add(Q::HALF)?,
            Q::from_usize(y)?.add(Q::HALF)?,
        ])?;
        Ok([u, Q::ONE.sub(from_bottom)?])
    }

    /// 幾何遮罩已判定像素有覆蓋。像素中心若在圖外，取最近的圖像邊界。
    pub(super) fn covered(&self, x: usize, y: usize) -> Result<Premul> {
        let [u, v] = self.coordinates(x, y)?;
        let clamp = |q: Q| {
            Ok(if q.sign().is_lt() {
                Q::ZERO
            } else if q.compare(Q::ONE).is_gt() {
                Q::ONE
            } else {
                q
            })
        };
        self.at(clamp(u)?, clamp(v)?)
    }

    fn at(&self, u: Q, v: Q) -> Result<Premul> {
        let u = u.mul(Q::from_usize(self.image.width)?)?;
        let v = v.mul(Q::from_usize(self.image.height)?)?;
        match self.image.interpolation {
            Interpolation::Off => self.tap(u.pixel_bounds()?[0], v.pixel_bounds()?[0]),
            Interpolation::On => self.bilinear(u.sub(Q::HALF)?, v.sub(Q::HALF)?),
        }
    }

    fn tap(&self, x: i128, y: i128) -> Result<Premul> {
        let clamp = |n: i128, size: usize| {
            let max = i128::try_from(size.checked_sub(1).ok_or(Error::InvalidGeometry)?)
                .map_err(|_| Error::Limit)?;
            usize::try_from(n.clamp(0, max)).map_err(|_| Error::Limit)
        };
        let x = clamp(x, self.image.width)?;
        let y = clamp(y, self.image.height)?;
        let offset = y
            .checked_mul(self.image.width)
            .and_then(|row| row.checked_add(x))
            .and_then(|index| index.checked_mul(4))
            .ok_or(Error::Limit)?;
        let raw = self
            .image
            .rgba
            .get(offset..)
            .and_then(|tail| tail.first_chunk::<4>())
            .ok_or(Error::InvalidGeometry)?;
        Premul::rgba8(*raw)
    }

    fn bilinear(&self, u: Q, v: Q) -> Result<Premul> {
        let left = u.pixel_bounds()?[0];
        let top = v.pixel_bounds()?[0];
        let right = left.checked_add(1).ok_or(Error::Limit)?;
        let bottom = top.checked_add(1).ok_or(Error::Limit)?;
        let dx = u.sub(Q::new(left, 1)?)?;
        let dy = v.sub(Q::new(top, 1)?)?;
        let weights = |t| -> Result<[Q; 2]> { Ok([Q::ONE.sub(t)?, t]) };
        let mut sample = [Q::ZERO; 4];
        for (y, wy) in [top, bottom].into_iter().zip(weights(dy)?) {
            for (x, wx) in [left, right].into_iter().zip(weights(dx)?) {
                let weight = wx.mul(wy)?;
                let tap = self.tap(x, y)?;
                for (out, value) in sample.iter_mut().zip(tap.0) {
                    *out = out.add(value.mul(weight)?)?;
                }
            }
        }
        Ok(Premul(sample))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::{AtomicBool, Error, Image, Interpolation, Matrix, Q, Sampler, Transform};
    const RGBA: &[u8] = &[
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 0,
    ];

    #[test]
    fn orientation_for_mirrored_rotated_and_sheared_images() {
        let cancel = AtomicBool::new(false);
        for (map, positions) in [
            (
                Matrix([2., 0., 0., -2., 0., 2.]),
                [(0, 0), (1, 0), (0, 1), (1, 1)],
            ),
            (
                Matrix([-2., 0., 0., -2., 2., 2.]),
                [(1, 0), (0, 0), (1, 1), (0, 1)],
            ),
            (
                Matrix([0., 2., 2., 0., 0., 0.]),
                [(1, 0), (1, 1), (0, 0), (0, 1)],
            ),
            (
                Matrix([2., 0., 2., -2., 0., 2.]),
                [(1, 0), (2, 0), (0, 1), (1, 1)],
            ),
        ] {
            let image = Image {
                width: 2,
                height: 2,
                rgba: RGBA,
                interpolation: Interpolation::Off,
            };
            let sampler =
                Sampler::new(image, Transform::new(map).expect("仿射"), &cancel).expect("可逆");
            for ((x, y), expected) in positions.into_iter().zip([
                [Q::ONE, Q::ZERO, Q::ZERO, Q::ONE],
                [Q::ZERO, Q::ONE, Q::ZERO, Q::ONE],
                [Q::ZERO, Q::ZERO, Q::ONE, Q::ONE],
                [Q::ZERO; 4],
            ]) {
                assert_eq!(
                    sampler.pixel(x, y).expect("取樣").expect("圖片內").0,
                    expected
                );
            }
            assert!(sampler.pixel(4, 4).expect("圖片外").is_none());
        }
    }

    #[test]
    fn interpolation_uses_premul_and_clamps_border() {
        let cancel = AtomicBool::new(false);
        let image = Image {
            width: 2,
            height: 2,
            rgba: RGBA,
            interpolation: Interpolation::On,
        };
        let map = Transform::new(Matrix([3., 0., 0., -3., 0., 3.])).expect("縮放");
        let sampler = Sampler::new(image, map, &cancel).expect("可逆");
        let quarter = Q::new(1, 4).expect("四分之一");
        assert_eq!(
            sampler.pixel(1, 1).expect("雙線性").expect("圖片內").0,
            [quarter, quarter, quarter, Q::new(3, 4).expect("四分之三")]
        );
        assert_eq!(
            sampler.pixel(0, 0).expect("夾取邊界").expect("圖片內").0,
            [Q::ONE, Q::ZERO, Q::ZERO, Q::ONE]
        );
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(sampler.pixel(1, 1), Err(Error::Cancelled)));
    }
}
