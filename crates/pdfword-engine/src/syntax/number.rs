//! 保留原始十進位值的實數。
use std::cmp::Ordering;

const MAX_TOKEN: usize = 32;
const MAX_SHORT: u64 = 1_000_000_000_000_000;
const UNKNOWN: u8 = u8::MAX;
/// 10²² 以內的十的冪可由 binary64 精確表示。
const POWERS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// 精確值 `coefficient × 10^-scale`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Decimal {
    pub(crate) coefficient: i128,
    pub(crate) scale: u8,
}

impl Decimal {
    /// 讀取已通過語法檢查的十進位字串。超過 32 位元組時不保留來源。
    pub(crate) fn parse(raw: &[u8]) -> Option<Self> {
        if raw.len() > MAX_TOKEN {
            return None;
        }
        let (mut coefficient, mut scale, mut fraction) = (0_i128, 0_u8, false);
        for &byte in raw {
            match byte {
                b'0'..=b'9' => {
                    // 32 個位元組至多 32 位數，不會超出 i128。
                    coefficient = coefficient * 10 + i128::from(byte - b'0');
                    scale += u8::from(fraction);
                }
                b'.' => fraction = true,
                _ => {}
            }
        }
        while scale > 0 && coefficient % 10 == 0 {
            coefficient /= 10;
            scale -= 1;
        }
        if raw.first() == Some(&b'-') {
            coefficient = -coefficient;
        }
        Some(Self { coefficient, scale })
    }

    /// 對齊尺度後比較。超出 i128 時不判定。
    pub(crate) fn compare(self, other: Self) -> Option<Ordering> {
        let common = self.scale.max(other.scale);
        let align = |value: Self| {
            10_i128
                .checked_pow(u32::from(common - value.scale))
                .and_then(|factor| value.coefficient.checked_mul(factor))
        };
        Some(align(self)?.cmp(&align(other)?))
    }
}

/// binary64 值及小數位數。
///
/// 係數小於 10¹⁵ 且小數不超過 22 位時，捨入與相乘的總誤差小於 1/4，
/// 因此係數可由 `value × 10^scale` 取整還原，不必另存原始字串。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Number {
    value: f64,
    scale: u8,
}

impl Number {
    pub(crate) fn new(value: f64, exact: Option<Decimal>) -> Self {
        let scale = exact
            .filter(|exact| {
                exact.coefficient.unsigned_abs() < u128::from(MAX_SHORT)
                    && usize::from(exact.scale) < POWERS.len()
            })
            .map_or(UNKNOWN, |exact| exact.scale);
        Self { value, scale }
    }

    pub(crate) const fn whole(value: f64) -> Self {
        Self { value, scale: 0 }
    }

    pub(crate) fn value(self) -> f64 {
        self.value
    }

    /// 是否能只由本值還原十進位來源。
    pub(crate) fn is_complete(self) -> bool {
        self.scale != UNKNOWN
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "絕對值小於 10^15，取整後可由 i128 精確表示"
    )]
    pub(crate) fn decimal(self) -> Option<Decimal> {
        let power = POWERS.get(usize::from(self.scale))?;
        Some(Decimal {
            coefficient: (self.value * power).round() as i128,
            scale: self.scale,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_decimals_round_trip_from_binary64() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        for step in 0..200_000_u32 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let digits = 10_u64.pow(1 + step % 15);
            let scale = usize::try_from(step % 23).unwrap();
            let edge = [0, 1, digits - 1];
            let whole = match step % 16 {
                pick @ 0..=2 => edge[usize::try_from(pick).unwrap()],
                _ => state % digits,
            };
            let text = format!("{whole:0width$}", width = scale + 1);
            let (left, right) = text.split_at(text.len() - scale);
            let raw = format!("{}{left}.{right}", if step % 2 == 0 { "" } else { "-" });
            let exact = Decimal::parse(raw.as_bytes()).unwrap();
            let number = Number::new(raw.parse().unwrap(), Some(exact));
            assert!(number.is_complete(), "{raw}");
            assert_eq!(number.decimal(), Some(exact), "{raw}");
        }
    }

    #[test]
    fn long_decimals_are_marked_incomplete() {
        let exact = Decimal::parse(b"0.49999999999999999");
        assert_eq!(
            exact,
            Some(Decimal {
                coefficient: 49_999_999_999_999_999,
                scale: 17
            })
        );
        assert!(!Number::new(0.5, exact).is_complete());
        assert_eq!(Number::new(0.5, exact).decimal(), None);
        assert_eq!(Decimal::parse(&[b'1'; 33]), None);
        assert_eq!(
            Decimal::parse(b"-0.500"),
            Some(Decimal {
                coefficient: -5,
                scale: 1
            })
        );
    }
}
