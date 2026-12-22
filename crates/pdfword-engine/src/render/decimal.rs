//! 從解碼後的原始運算元重放單一軸對齊圖形，像素以頁面單位表示。
use super::{clip::Mask, scan::Run, storage::push_charged};
use super::{coverage::Rational as Q, curve::quantize, interval::Interval as I};
use crate::buffers::{BufferPool, ManagedVec};
use crate::syntax::object::{Meter, Parser, cancelled};
use crate::{
    Error, Result, Rotation,
    content::Scene,
    document::{PdfDocument, ReadError},
};
use std::rc::Rc;

use std::sync::atomic::AtomicBool;

/// 以不可分離的方式保存數值來源，避免公開 Scene 被修改後重用舊數值。
pub(crate) struct RenderScene {
    scene: Scene,
    source: Option<Source>,
}

impl RenderScene {
    pub(crate) fn read(
        doc: &mut PdfDocument<'_>,
        index: usize,
    ) -> std::result::Result<Self, ReadError> {
        let mut source = None;
        let scene = doc.read_scene_inner(index, Some(&mut source))?;
        Ok(Self { scene, source })
    }
    pub(crate) fn parts(&self) -> (&Scene, Option<&Source>) {
        (&self.scene, self.source.as_ref())
    }
}

pub(crate) struct Source {
    bytes: [u8; 512],
    len: usize,
}

impl Source {
    pub(crate) fn capture(data: &[u8]) -> Option<Self> {
        let mut bytes = [0; 512];
        bytes.get_mut(..data.len())?.copy_from_slice(data);
        Some(Self {
            bytes,
            len: data.len(),
        })
    }

    pub(super) fn mask(
        &self,
        scene: &Scene,
        dims: [usize; 2],
        pool: &Rc<BufferPool>,
        cancel: &AtomicBool,
        mut left: usize,
    ) -> Result<Mask> {
        let [width, height] = dims;
        let [x0, y0, x1, y1] = scene.geometry.visible;
        let integer = |v: f64| -> Result<u16> {
            if !(0.0..=65535.).contains(&v) || v.fract() != 0. {
                return Err(Error::Unsupported);
            }
            Q::from_f64(v).and_then(|n| u16::try_from(n.ratio()[0]).map_err(|_| Error::Limit))
        };
        let x0 = integer(x0)?;
        let y0 = integer(y0)?;
        if scene.geometry.rotation != Rotation::R0
            || integer(x1)?.checked_sub(x0).map(usize::from) != Some(width)
            || integer(y1)?.checked_sub(y0).map(usize::from) != Some(height)
        {
            return Err(Error::Unsupported);
        }
        let data = &self.bytes[..self.len];
        let enclosure = evaluate::<I>(data, cancel, &mut left)?;
        let mut exact = None;
        let mut runs = ManagedVec::new(pool);
        for y in 0..height {
            let py = y0 + u16::try_from(height - 1 - y).map_err(|_| Error::Limit)?;
            let mut prior = 0;
            let mut start = 0;
            for x in 0..=width {
                cancelled(cancel)?;
                left = left.checked_sub(1).ok_or(Error::Limit)?;
                let alpha = if x == width {
                    0
                } else {
                    let origin = [x0 + u16::try_from(x).map_err(|_| Error::Limit)?, py];
                    if let Some(a) = quantize(enclosure.area(origin)?.unit())? {
                        a
                    } else {
                        left = left.checked_sub(32).ok_or(Error::Limit)?;
                        if exact.is_none() {
                            exact = Some(evaluate::<Q>(data, cancel, &mut left)?);
                        }
                        exact.ok_or(Error::Limit)?.area(origin)?.alpha()?
                    }
                };
                if alpha != prior {
                    if prior > 0 {
                        left = left.checked_sub(1).ok_or(Error::Limit)?;
                        push_charged(
                            &mut runs,
                            Run {
                                y,
                                start,
                                end: x,
                                alpha: prior,
                            },
                            pool,
                            &mut left,
                        )?;
                    }
                    prior = alpha;
                    start = x;
                }
            }
        }
        Ok(Mask { runs, left })
    }

    #[cfg(test)]
    pub(crate) fn pixel(
        &self,
        origin: [u16; 2],
        cancel: &AtomicBool,
        left: &mut usize,
    ) -> Result<(u8, bool)> {
        let data = &self.bytes[..self.len];
        let area = evaluate::<I>(data, cancel, left)?.area(origin)?;
        if let Some(value) = quantize(area.unit())? {
            return Ok((value, false));
        }
        Ok((
            evaluate::<Q>(data, cancel, left)?.area(origin)?.alpha()?,
            true,
        ))
    }
}

trait Scalar: Copy {
    const ZERO: Self;
    const ONE: Self;
    const HALF: Self;
    fn literal(raw: &[u8], approx: f64) -> Result<Self>;
    fn integer(value: u16) -> Result<Self>;
    fn plus(self, other: Self) -> Result<Self>;
    fn minus(self, other: Self) -> Result<Self>;
    fn times(self, other: Self) -> Result<Self>;
    fn unit(self) -> Self;
}

impl Scalar for I {
    const ZERO: Self = I::ZERO;
    const ONE: Self = I::ONE;
    const HALF: Self = I::at(0.5);
    fn literal(_: &[u8], approx: f64) -> Result<Self> {
        use super::interval::up;
        Ok(Self {
            lo: -up(-approx),
            hi: up(approx),
        })
    }
    fn integer(value: u16) -> Result<Self> {
        Ok(I::at(f64::from(value)))
    }
    fn plus(self, rhs: Self) -> Result<Self> {
        Ok(self.add(rhs))
    }
    fn minus(self, rhs: Self) -> Result<Self> {
        Ok(self.sub(rhs))
    }
    fn times(self, rhs: Self) -> Result<Self> {
        Ok(self.mul(rhs))
    }
    fn unit(self) -> Self {
        self.unit()
    }
}

impl Scalar for Q {
    const ZERO: Self = Q::ZERO;
    const ONE: Self = Q::ONE;
    const HALF: Self = Q::HALF;
    fn literal(raw: &[u8], _: f64) -> Result<Self> {
        // 語法由 Parser::value 驗證。最多 32 bytes，係數與 10 的冪均可放進 i128。
        let mut coefficient = 0_i128;
        let mut base = 1_i128;
        let mut fraction = false;
        for &digit in raw {
            match digit {
                b'+' | b'-' => (),
                b'.' => fraction = true,
                b'0'..=b'9' => {
                    coefficient = coefficient * 10 + i128::from(digit - b'0');
                    if fraction {
                        base *= 10;
                    }
                }
                _ => return Err(Error::Malformed),
            }
        }
        Self::new(
            if raw.first() == Some(&b'-') {
                -coefficient
            } else {
                coefficient
            },
            base,
        )
    }
    fn integer(value: u16) -> Result<Self> {
        Self::new(i128::from(value), 1)
    }
    fn plus(self, rhs: Self) -> Result<Self> {
        self.add(rhs)
    }
    fn minus(self, rhs: Self) -> Result<Self> {
        self.sub(rhs)
    }
    fn times(self, rhs: Self) -> Result<Self> {
        self.mul(rhs)
    }
    fn unit(self) -> Self {
        if self.sign().is_lt() {
            Self::ZERO
        } else if self.compare(Self::ONE).is_gt() {
            Self::ONE
        } else {
            self
        }
    }
}

#[derive(Clone, Copy)]
struct Axis<T> {
    scale: T,
    offset: T,
}
impl<T: Scalar> Axis<T> {
    fn map(self, x: T) -> Result<T> {
        self.scale.times(x)?.plus(self.offset)
    }
}

#[derive(Clone, Copy)]
struct Rect<T>([[T; 2]; 2]);
impl<T: Scalar> Rect<T> {
    fn area(self, origin: [u16; 2]) -> Result<T> {
        let length = |i: usize| {
            let pixel = T::integer(origin[i])?;
            let [lo, hi] = self.0[i];
            hi.minus(pixel)?.unit().minus(lo.minus(pixel)?.unit())
        };
        length(0)?.times(length(1)?)
    }
}

fn evaluate<T: Scalar>(data: &[u8], cancel: &AtomicBool, left: &mut usize) -> Result<Rect<T>> {
    let mut meter = Meter::new(cancel, 1);
    let mut parser = Parser::new(data, 0, &mut meter).without_references();
    let mut axes = [Axis {
        scale: T::ONE,
        offset: T::ZERO,
    }; 2];
    let mut args = [T::ZERO; 6];
    let mut values = [0.; 6];
    let mut raw_y: &[u8] = &[];
    let mut count = 0;
    let mut matrices = 0;
    let mut width: Option<T> = None;
    let mut start: Option<(T, T, f64, &[u8])> = None;
    loop {
        cancelled(cancel)?;
        *left = left.checked_sub(64).ok_or(Error::Limit)?;
        parser.skip()?;
        let pos = parser.pos;
        if matches!(parser.peek(), Some(b'+' | b'-' | b'.' | b'0'..=b'9')) {
            if count == 6 {
                return Err(Error::Limit);
            }
            let v = parser.value()?.number()?;
            let raw = &data[pos..parser.pos];
            if raw.len() > 32 || !v.is_finite() || v.abs() > 1e7 {
                return Err(Error::Limit);
            }
            if count == 1 {
                raw_y = raw;
            }
            values[count] = v;
            args[count] = T::literal(raw, v)?;
            count += 1;
            continue;
        }
        let op = parser.word()?;
        match (op, count, width, start) {
            (b"cm", 6, None, None)
                if values[0] > 0. && values[3] > 0. && values[1] == 0. && values[2] == 0. =>
            {
                matrices += 1;
                if matrices > 4 {
                    return Err(Error::Limit);
                }
                for (i, axis) in axes.iter_mut().enumerate() {
                    axis.offset = axis.map(args[i + 4])?;
                    axis.scale = axis.scale.times(args[i * 3])?;
                }
            }
            (b"w", 1, None, None) if values[0] > 0. => width = Some(args[0]),
            (b"m", 2, Some(_), None) => start = Some((args[0], args[1], values[0], raw_y)),
            (b"re", 4, None, None) if values[2] > 0. && values[3] > 0. => {
                parser.expect(b"f")?;
                parser.finish()?;
                return Ok(Rect([
                    [axes[0].map(args[0])?, axes[0].map(args[0].plus(args[2])?)?],
                    [axes[1].map(args[1])?, axes[1].map(args[1].plus(args[3])?)?],
                ]));
            }
            (b"l", 2, Some(w), Some((x, y, x0, y_token))) if values[0] > x0 && y_token == raw_y => {
                parser.expect(b"S")?;
                parser.finish()?;
                let radius = w.times(T::HALF)?;
                return Ok(Rect([
                    [axes[0].map(x)?, axes[0].map(args[0])?],
                    [
                        axes[1].map(y.minus(radius)?)?,
                        axes[1].map(y.plus(radius)?)?,
                    ],
                ]));
            }
            _ => return Err(Error::Unsupported),
        }
        count = 0;
    }
}

#[test]
fn rejects_unbounded_inputs() {
    let cancel = AtomicBool::new(false);
    let pixel = |data: &[u8], mut left| {
        Source::capture(data)
            .unwrap()
            .pixel([0, 0], &cancel, &mut left)
    };
    assert!(Source::capture(&[0; 513]).is_none());
    assert_eq!(
        pixel(b"0 0 .12345678901234567890123456789012 1 re f", 8192),
        Err(Error::Limit)
    );
    assert_eq!(pixel(b"0 0 .5 1 re f", 384), Err(Error::Limit));
    assert_eq!(
        pixel(b"1 0.00000000000000001 0 1 0 0 cm 0 0 .5 1 re f", 8192),
        Err(Error::Unsupported)
    );
    assert_eq!(
        pixel(b".5 w 0 .5 m 1 .50000000000000001 l S", 8192),
        Err(Error::Unsupported)
    );
    cancel.store(true, std::sync::atomic::Ordering::Release);
    assert_eq!(pixel(b"0 0 .5 1 re f", 8192), Err(Error::Cancelled));
}
