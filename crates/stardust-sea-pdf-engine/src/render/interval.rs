//! 向外取界的 binary64 區間運算。
use super::coverage::Rational as Q;

#[derive(Clone, Copy)]
pub(super) struct Interval {
    pub(super) lo: f64,
    pub(super) hi: f64,
}

impl Interval {
    pub(super) const ZERO: Self = Self::at(0.);
    pub(super) const ONE: Self = Self::at(1.);

    pub(super) const fn at(value: f64) -> Self {
        Self {
            lo: value,
            hi: value,
        }
    }

    #[expect(
        clippy::cast_precision_loss,
        clippy::as_conversions,
        reason = "轉換後向兩側擴一個相鄰浮點值"
    )]
    pub(super) fn integer(value: i128) -> Self {
        if (-1i128 << 53..=1i128 << 53).contains(&value) {
            return Self::at(value as f64);
        }
        let approx = value as f64;
        Self {
            lo: down(approx),
            hi: up(approx),
        }
    }

    pub(super) fn rational(value: Q) -> Self {
        let [numerator, denominator] = value.ratio();
        Self::integer(numerator).div_positive(Self::integer(denominator))
    }

    pub(super) fn add(self, rhs: Self) -> Self {
        Self {
            lo: down(self.lo + rhs.lo),
            hi: up(self.hi + rhs.hi),
        }
    }

    pub(super) fn sub(self, rhs: Self) -> Self {
        Self {
            lo: down(self.lo - rhs.hi),
            hi: up(self.hi - rhs.lo),
        }
    }

    pub(super) fn mul(self, rhs: Self) -> Self {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for left in [self.lo, self.hi] {
            for right in [rhs.lo, rhs.hi] {
                lo = lo.min(left * right);
                hi = hi.max(left * right);
            }
        }
        Self {
            lo: down(lo),
            hi: up(hi),
        }
    }

    pub(super) fn div_positive(self, rhs: Self) -> Self {
        debug_assert!(rhs.lo > 0., "區間除數必須嚴格為正");
        self.mul(Self {
            lo: down(1. / rhs.hi),
            hi: up(1. / rhs.lo),
        })
    }

    pub(super) fn min(self, rhs: Self) -> Self {
        Self {
            lo: self.lo.min(rhs.lo),
            hi: self.hi.min(rhs.hi),
        }
    }

    pub(super) fn max(self, rhs: Self) -> Self {
        Self {
            lo: self.lo.max(rhs.lo),
            hi: self.hi.max(rhs.hi),
        }
    }

    pub(super) fn unit(self) -> Self {
        Self {
            lo: self.lo.clamp(0., 1.),
            hi: self.hi.clamp(0., 1.),
        }
    }
}

// Rust 1.85 沒有 next_up／next_down。呼叫端須限制中間值的數值範圍。
pub(super) fn up(value: f64) -> f64 {
    let bits = value.to_bits();
    if value == 0. {
        f64::from_bits(1)
    } else if value.is_sign_positive() {
        f64::from_bits(bits + 1)
    } else {
        f64::from_bits(bits - 1)
    }
}

fn down(value: f64) -> f64 {
    -up(-value)
}
