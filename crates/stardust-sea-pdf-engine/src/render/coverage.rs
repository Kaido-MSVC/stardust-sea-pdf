//! 以 checked 有理數積分線性區間。超過數值表示範圍時回傳限額。
use std::cmp::Ordering;

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rational {
    num: i128,
    den: i128,
}

impl Rational {
    pub(super) const ZERO: Self = Self { num: 0, den: 1 };
    pub(super) const ONE: Self = Self { num: 1, den: 1 };
    pub(super) const HALF: Self = Self { num: 1, den: 2 };

    pub(super) fn new(num: i128, den: i128) -> Result<Self> {
        if den == 0 || num == i128::MIN || den == i128::MIN {
            return Err(Error::Limit);
        }
        let divisor = gcd(num.abs(), den.abs());
        if den < 0 {
            Ok(Self {
                num: -num / divisor,
                den: -den / divisor,
            })
        } else {
            Ok(Self {
                num: num / divisor,
                den: den / divisor,
            })
        }
    }

    pub(super) fn from_usize(n: usize) -> Result<Self> {
        Ok(Self {
            num: i128::try_from(n).map_err(|_| Error::Limit)?,
            den: 1,
        })
    }

    /// 逐位元組解讀 binary64 座標。超出本表示式時拒絕，
    /// 避免自動將輪廓降成固定網格。
    pub(super) fn from_f64(value: f64) -> Result<Self> {
        if !value.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        if value == 0. {
            return Ok(Self::ZERO);
        }
        let bits = value.to_bits();
        let exponent = i32::try_from((bits >> 52) & 0x7ff).map_err(|_| Error::Limit)?;
        let fraction = bits & ((1u64 << 52) - 1);
        let mantissa = if exponent == 0 {
            fraction
        } else {
            fraction | (1u64 << 52)
        };
        let zeros = mantissa.trailing_zeros();
        let mantissa = i128::from(mantissa >> zeros);
        let sign = if value.is_sign_negative() {
            -mantissa
        } else {
            mantissa
        };
        let power = exponent.max(1) - 1075 + i32::try_from(zeros).map_err(|_| Error::Limit)?;
        let factor = 1i128
            .checked_shl(power.unsigned_abs())
            .filter(|v| *v > 0)
            .ok_or(Error::Limit)?;
        if power < 0 {
            Self::new(sign, factor)
        } else {
            Self::new(checked_mul(sign, factor)?, 1)
        }
    }

    pub(super) fn pixel_bounds(self) -> Result<[i128; 2]> {
        let floor = self.num.div_euclid(self.den);
        let ceil = floor
            .checked_add(i128::from(self.num.rem_euclid(self.den) != 0))
            .ok_or(Error::Limit)?;
        Ok([floor, ceil])
    }

    /// 轉換到二進位格位的向外界，保留原值所在的閉區間。
    pub(super) fn grid(self, bits: u32) -> Result<[i64; 2]> {
        let denominator = self.den.unsigned_abs();
        let mut remainder = self.num.rem_euclid(self.den).unsigned_abs();
        let mut value = self.num.div_euclid(self.den);
        for _ in 0..bits {
            remainder *= 2;
            value = value.checked_mul(2).ok_or(Error::Limit)?;
            if remainder >= denominator {
                value += 1;
                remainder -= denominator;
            }
        }
        let low = i64::try_from(value).map_err(|_| Error::Limit)?;
        Ok([
            low,
            low.checked_add(i64::from(remainder != 0))
                .ok_or(Error::Limit)?,
        ])
    }

    pub(super) fn ratio(self) -> [i128; 2] {
        [self.num, self.den]
    }

    fn scaled(self, rhs: Self) -> Result<(i128, i128, i128)> {
        let g = gcd(self.den, rhs.den);
        let left = checked_mul(self.num, rhs.den / g)?;
        let right = checked_mul(rhs.num, self.den / g)?;
        Ok((left, right, g))
    }

    pub(super) fn add(self, rhs: Self) -> Result<Self> {
        let (a, b, g) = self.scaled(rhs)?;
        let sum = a.checked_add(b).ok_or(Error::Limit)?;
        let reduce = gcd(sum.checked_abs().ok_or(Error::Limit)?, g);
        Self::new(sum / reduce, checked_mul(self.den / reduce, rhs.den / g)?)
    }

    pub(super) fn sub(self, rhs: Self) -> Result<Self> {
        self.add(Self {
            num: -rhs.num,
            den: rhs.den,
        })
    }

    pub(super) fn mul(self, rhs: Self) -> Result<Self> {
        let left = gcd(self.num.abs(), rhs.den);
        let right = gcd(rhs.num.abs(), self.den);
        Self::new(
            checked_mul(self.num / left, rhs.num / right)?,
            checked_mul(self.den / right, rhs.den / left)?,
        )
    }

    pub(super) fn div(self, rhs: Self) -> Result<Self> {
        self.mul(Self::new(rhs.den, rhs.num)?)
    }

    pub(super) fn compare(self, rhs: Self) -> Ordering {
        if self.den == rhs.den || self.sign() != rhs.sign() {
            return self.num.cmp(&rhs.num);
        }
        if let Ok((left, right, _)) = self.scaled(rhs) {
            return left.cmp(&right);
        }
        let order = compare_positive(self.num.abs(), self.den, rhs.num.abs(), rhs.den);
        if self.num < 0 { order.reverse() } else { order }
    }

    pub(super) fn sign(self) -> Ordering {
        self.num.cmp(&0)
    }

    pub(super) fn midpoint(self, rhs: Self) -> Result<Self> {
        self.add(rhs)?.mul(Self::HALF)
    }

    /// 草案的單次半階向上量化，以整數運算保留精確分界。
    pub(super) fn alpha(self) -> Result<u8> {
        if self.num < 0 || self.num > self.den {
            return Err(Error::InvalidGeometry);
        }
        if let Ok(v) = self.mul(Self::new(255, 1)?).and_then(|v| v.add(Self::HALF)) {
            return u8::try_from(v.num / v.den).map_err(|_| Error::InvalidGeometry);
        }
        // 每個半階都是 (2k-1)/510。用不會溢位的精確比較找最後一階。
        let (mut lo, mut hi) = (0u16, 256u16);
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            let threshold = Self::new(i128::from(2 * mid - 1), 510)?;
            if self.compare(threshold) == Ordering::Less {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        u8::try_from(lo).map_err(|_| Error::InvalidGeometry)
    }
}

/// 以連分數比較。取倒數時翻轉順序，分母依 Euclid 步驟遞減。
fn compare_positive(mut an: i128, mut ad: i128, mut bn: i128, mut bd: i128) -> Ordering {
    let mut direction = Ordering::Less;
    loop {
        let quotient = (an / ad).cmp(&(bn / bd));
        let (ar, br) = (an % ad, bn % bd);
        let current = if quotient != Ordering::Equal {
            quotient
        } else if ar == 0 || br == 0 {
            ar.cmp(&br)
        } else {
            (an, ad, bn, bd) = (ad, ar, bd, br);
            direction = direction.reverse();
            continue;
        };
        return if direction == Ordering::Less {
            current
        } else {
            current.reverse()
        };
    }
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn checked_mul(a: i128, b: i128) -> Result<i128> {
    a.checked_mul(b).ok_or(Error::Limit)
}

/// 高度為 1 的線性正部積分，交點恰為有理數。
fn positive(a: Rational, b: Rational) -> Result<Rational> {
    if a.sign() != Ordering::Less && b.sign() != Ordering::Less {
        a.midpoint(b)
    } else if a.sign() != Ordering::Greater && b.sign() != Ordering::Greater {
        Ok(Rational::ZERO)
    } else {
        let (top, bottom) = if a.sign() == Ordering::Greater {
            (a, b)
        } else {
            (b, a)
        };
        // 僅正部的小三角形，先縮約比例避免直接將分子平方。
        top.div(top.sub(bottom)?)?.mul(top)?.mul(Rational::HALF)
    }
}

fn clamped(a: Rational, b: Rational) -> Result<Rational> {
    if a.sign() != Ordering::Greater && b.sign() != Ordering::Greater {
        return Ok(Rational::ZERO);
    }
    if a.compare(Rational::ONE) != Ordering::Less && b.compare(Rational::ONE) != Ordering::Less {
        return Ok(Rational::ONE);
    }
    positive(a, b)?.sub(positive(a.sub(Rational::ONE)?, b.sub(Rational::ONE)?)?)
}

/// 以區間量化時，區間內每個值必須落在同一個位元組。
pub(super) fn alpha_interval([low, high]: [Rational; 2]) -> Result<u8> {
    if low.compare(high) == Ordering::Greater {
        return Err(Error::InvalidGeometry);
    }
    let a = low.alpha()?;
    let b = high.alpha()?;
    if a == b { Ok(a) } else { Err(Error::Limit) }
}

/// 維持精確面積，分母合併超出 i128 時改保留向外取界的面積。
/// 只有上下界量化一致時才交付 alpha。
#[derive(Clone, Copy)]
pub(super) enum Area {
    Exact(Rational),
    Bounded([u64; 2]),
}

impl Area {
    pub(super) const ZERO: Self = Self::Exact(Rational::ZERO);
    const FRACTION_BITS: u32 = 62;
    const SCALE: u64 = 1 << Self::FRACTION_BITS;

    fn bounds(area: Rational) -> Result<[u64; 2]> {
        if area.num < 0 || area.num > area.den {
            return Err(Error::InvalidGeometry);
        }
        if area.num == area.den {
            return Ok([Self::SCALE; 2]);
        }
        let mut remainder = area.num.unsigned_abs();
        let denominator = area.den.unsigned_abs();
        let mut lower = 0;
        // 二進位長除法。每一步餘數小於 i128::MAX，兩倍可用 u128 表示。
        for _ in 0..Self::FRACTION_BITS {
            remainder *= 2;
            lower *= 2;
            if remainder >= denominator {
                lower += 1;
                remainder -= denominator;
            }
        }
        Ok([lower, lower + u64::from(remainder != 0)])
    }

    pub(super) fn add(&mut self, area: Rational) -> Result<()> {
        let [lower, upper] = match *self {
            Self::Exact(total) => match total.add(area) {
                Ok(sum) => {
                    *self = Self::Exact(sum);
                    return Ok(());
                }
                Err(Error::Limit) => Self::bounds(total)?,
                Err(error) => return Err(error),
            },
            Self::Bounded(bounds) => bounds,
        };
        let [lo, hi] = Self::bounds(area)?;
        let lower = lower.checked_add(lo).ok_or(Error::Limit)?;
        let upper = upper.checked_add(hi).ok_or(Error::Limit)?;
        if lower > Self::SCALE {
            return Err(Error::InvalidGeometry);
        }
        // 掃描的帶與同帶的內部區間互斥，像素幾何覆蓋不超過 1。
        *self = Self::Bounded([lower, upper.min(Self::SCALE)]);
        Ok(())
    }

    pub(super) fn alpha(self) -> Result<u8> {
        match self {
            Self::Exact(area) => area.alpha(),
            Self::Bounded([lower, upper]) => {
                let scale = i128::from(Self::SCALE);
                alpha_interval([
                    Rational::new(i128::from(lower), scale)?,
                    Rational::new(i128::from(upper), scale)?,
                ])
            }
        }
    }
}

type Knot = [Rational; 2];

fn split([a, b, c, d]: [Knot; 4]) -> Result<[[Knot; 4]; 2]> {
    let mid =
        |a: Knot, b: Knot| -> Result<Knot> { Ok([a[0].midpoint(b[0])?, a[1].midpoint(b[1])?]) };
    let ab = mid(a, b)?;
    let bc = mid(b, c)?;
    let cd = mid(c, d)?;
    let left = mid(ab, bc)?;
    let right = mid(bc, cd)?;
    let center = mid(left, right)?;
    Ok([[a, ab, left, center], [center, right, cd, d]])
}

fn integral(points: [Knot; 4]) -> Result<Rational> {
    // y(t) 為三次，x'(t) 為二次。Bernstein 基底相乘後的
    // 積分是 C(3,i)*C(2,j)/(6*C(5,i+j))，導數另乘 3。
    let choose_three = [1, 3, 3, 1];
    let choose_two = [1, 2, 1];
    let choose_five = [1, 5, 10, 10, 5, 1];
    let mut integral = Rational::ZERO;
    for (i, point) in points.iter().enumerate() {
        for (j, pair) in points.windows(2).enumerate() {
            let weight = Rational::new(choose_three[i] * choose_two[j], 2 * choose_five[i + j])?;
            integral = integral.add(weight.mul(point[1])?.mul(pair[1][0].sub(pair[0][0])?)?)?;
        }
    }
    Ok(integral)
}

struct CurveWork<'a> {
    remaining: usize,
    cancel: &'a std::sync::atomic::AtomicBool,
}

impl CurveWork<'_> {
    fn bounds(&mut self, points: [Knot; 4], depth: u8) -> Result<[Rational; 2]> {
        crate::syntax::object::cancelled(self.cancel)?;
        self.remaining = self.remaining.checked_sub(1).ok_or(Error::Limit)?;
        let width = points[3][0].sub(points[0][0])?;
        let mut low = points[0][1];
        let mut high = low;
        for [_, y] in points {
            if y.compare(low) == Ordering::Less {
                low = y;
            }
            if y.compare(high) == Ordering::Greater {
                high = y;
            }
        }
        if high.sign() != Ordering::Greater {
            return Ok([Rational::ZERO; 2]);
        }
        if low.compare(Rational::ONE) != Ordering::Less {
            return Ok([width; 2]);
        }
        if low.sign() != Ordering::Less && high.compare(Rational::ONE) != Ordering::Greater {
            return Ok([integral(points)?; 2]);
        }
        if depth == 0 {
            let low = if low.sign() == Ordering::Less {
                Rational::ZERO
            } else {
                low
            };
            let high = if high.compare(Rational::ONE) == Ordering::Greater {
                Rational::ONE
            } else {
                high
            };
            return Ok([low.mul(width)?, high.mul(width)?]);
        }
        let [left, right] = split(points)?;
        let a = self.bounds(left, depth - 1)?;
        let b = self.bounds(right, depth - 1)?;
        Ok([a[0].add(b[0])?, a[1].add(b[1])?])
    }
}

/// 單像素內 x 單調的參數三次曲線。由 y=0 起積分，並裁至 1。
/// 每輪僅細分跨裁切線的部分，所有輪次共用同一工作計數。
pub(super) fn curve_alpha(
    points: [Knot; 4],
    depth: u8,
    work: usize,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<u8> {
    if depth > 24 || points[0][0] != Rational::ZERO || points[3][0] != Rational::ONE {
        return Err(Error::Limit);
    }
    for pair in points.windows(2) {
        if pair[0][0].compare(pair[1][0]) == Ordering::Greater {
            return Err(Error::InvalidGeometry);
        }
    }
    let mut budget = CurveWork {
        remaining: work,
        cancel,
    };
    for level in 0..=depth {
        let bounds = budget.bounds(points, level)?;
        match alpha_interval(bounds) {
            Err(Error::Limit) if level < depth => {}
            result => return result,
        }
    }
    Err(Error::Limit)
}

/// 將同一子列上的左右邊線積分至一個像素。
pub(super) fn pixel(
    left: [Rational; 2],
    right: [Rational; 2],
    x: Rational,
    height: Rational,
) -> Result<Rational> {
    let left = clamped(left[0].sub(x)?, left[1].sub(x)?)?;
    let right = clamped(right[0].sub(x)?, right[1].sub(x)?)?;
    right.sub(left)?.mul(height)
}

#[cfg(test)]
mod tests {
    use super::{Area, Rational as Q, alpha_interval, curve_alpha, pixel};
    use crate::Error;

    #[test]
    fn rational_affine_area_at_the_alpha_boundary() {
        let one = Q::ONE;
        let zero = Q::ZERO;
        let three = Q::new(3, 1).expect("三");
        let area = pixel([zero; 2], [zero, three], zero, one).expect("裁切斜線");
        assert_eq!(area, Q::new(5, 6).expect("解析面積"));
        assert_eq!(area.alpha(), Ok(213));
        for (numerator, expected) in [(4999, 127), (5000, 128), (5001, 128)] {
            assert_eq!(Q::new(numerator, 10000).and_then(Q::alpha), Ok(expected));
        }
    }

    #[test]
    fn unrelated_denominators_keep_certified_alpha_after_overflow() {
        let p = (1i128 << 100) - 3;
        let q = (1i128 << 100) - 5;
        let first = Q::new(p / 3, p).expect("近三分之一");
        let second = Q::new(q / 7, q).expect("近七分之一");
        assert_eq!(first.add(second), Err(Error::Limit));
        let mut area = Area::ZERO;
        area.add(first).expect("精確記錄第一塊");
        area.add(second).expect("第二塊需保留上下界");
        assert!(matches!(area, Area::Bounded(_)));
        assert_eq!(area.alpha(), Ok(121));

        let mut half = Area::ZERO;
        half.add(Q::new(p / 3, p).expect("近三分之一"))
            .expect("第一塊");
        half.add(Q::new(q / 6, q).expect("近六分之一"))
            .expect("第二塊");
        assert_eq!(half.alpha(), Err(Error::Limit), "不可猜測半階邊界");
    }

    #[test]
    fn cubic_integral_and_clipped_curve_terminate_with_evidence() {
        use std::sync::atomic::AtomicBool;
        let fraction = |a, b| Q::new(a, b).expect("測例有理數");
        let cancel = AtomicBool::new(false);
        // x=t, y=3t(1-t)，解析面積 1/2，恰落在半階。
        let curve = [
            [Q::ZERO, Q::ZERO],
            [fraction(1, 3), Q::ONE],
            [fraction(2, 3), Q::ONE],
            [Q::ONE, Q::ZERO],
        ];
        assert_eq!(curve_alpha(curve, 12, 256, &cancel), Ok(128));
        // x=t, y=2t^3。被 y=1 裁切後面積為 1-3/(4*cbrt(2))。
        let clipped = [
            [Q::ZERO, Q::ZERO],
            [fraction(1, 3), Q::ZERO],
            [fraction(2, 3), Q::ZERO],
            [Q::ONE, fraction(2, 1)],
        ];
        assert_eq!(curve_alpha(clipped, 0, 256, &cancel), Err(Error::Limit));
        assert_eq!(curve_alpha(clipped, 18, 4096, &cancel), Ok(103));
        assert_eq!(curve_alpha(clipped, 18, 1, &cancel), Err(Error::Limit));
        assert_eq!(
            alpha_interval([fraction(4999, 10000), fraction(5001, 10000)]),
            Err(Error::Limit)
        );
    }

    #[test]
    fn exact_order_and_quantization_survive_cross_product_overflow() {
        use std::cmp::Ordering;
        let n = i128::MAX;
        let a = Q::new(n - 1, n).expect("有理數");
        let b = Q::new(n - 2, n - 1).expect("有理數");
        assert_eq!(a.compare(b), Ordering::Greater);
        assert_eq!(
            Q::ZERO
                .sub(a)
                .expect("負數")
                .compare(Q::ZERO.sub(b).expect("負數")),
            Ordering::Less
        );
        assert_eq!(a.alpha(), Ok(255));
        assert_eq!(Q::new(n / 2, n).and_then(Q::alpha), Ok(127));
        assert_eq!(Q::new(n / 2 + 1, n).and_then(Q::alpha), Ok(128));
    }

    #[test]
    fn overflow_is_reported_and_reducible_products_work() {
        assert_eq!(Q::new(i128::MIN, 1), Err(Error::Limit));
        let huge = Q::new(i128::MAX, 1).expect("最大值");
        assert_eq!(huge.add(Q::ONE), Err(Error::Limit));
        assert_eq!(huge.mul(Q::new(1, i128::MAX).expect("倒數")), Ok(Q::ONE));
    }
}
