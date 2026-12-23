//! 描邊的虛線相位。以呼叫端確認的使用者空間弧長為輸入。
mod arc;
mod normal;
mod outline;
mod runs;
pub(super) mod scene;
pub(super) mod section;
pub(super) use outline::Patch;

use std::ops::Range;
use std::sync::atomic::AtomicBool;

use crate::syntax::object::cancelled;
use crate::{Error, Result};

/// 沿子路徑前進。奇數間隔表的第二次走訪會交換開、關。
pub(super) struct Dash<'a> {
    pattern: &'a [f64],
    index: usize,
    count: usize,
    item: usize,
    remaining: f64,
    work: usize,
    cancel: &'a AtomicBool,
}

impl<'a> Dash<'a> {
    /// 空表由上層走實線分支。每條新子路徑建立獨立游標。
    pub(super) fn new(
        pattern: &'a [f64],
        phase: f64,
        work: usize,
        cancel: &'a AtomicBool,
    ) -> Result<Self> {
        cancelled(cancel)?;
        if pattern.is_empty() || pattern.len() > 256 || !phase.is_finite() || phase < 0. {
            return Err(Error::InvalidGeometry);
        }
        let repetitions = if pattern.len() % 2 == 0 { 1 } else { 2 };
        let count = pattern.len().checked_mul(repetitions).ok_or(Error::Limit)?;
        let mut cursor = Self {
            pattern,
            index: 0,
            count,
            item: 0,
            remaining: pattern[0],
            work,
            cancel,
        };
        let mut period = 0.;
        for &entry in pattern {
            cursor.tick()?;
            let next = period + entry;
            if !entry.is_finite() || entry < 0. || (entry > 0. && next <= period) {
                return Err(Error::InvalidGeometry);
            }
            period = next;
        }
        if repetitions == 2 {
            period *= 2.;
        }
        if period <= 0. || !period.is_finite() {
            return Err(Error::InvalidGeometry);
        }
        let mut phase = phase % period;
        // 限一次週期。恰落在分界時，保留下一項的零長訊號。
        for _ in 0..count {
            if phase == 0. {
                return Ok(cursor);
            }
            cursor.tick()?;
            if phase < cursor.remaining {
                cursor.remaining -= phase;
                return Ok(cursor);
            }
            phase -= cursor.remaining;
            cursor.advance()?;
        }
        Err(Error::InvalidGeometry)
    }

    fn tick(&mut self) -> Result<()> {
        cancelled(self.cancel)?;
        self.work = self.work.checked_sub(1).ok_or(Error::Limit)?;
        Ok(())
    }

    fn advance(&mut self) -> Result<()> {
        self.index = self.index.checked_add(1).ok_or(Error::Limit)? % self.count;
        self.remaining = self.pattern[self.index % self.pattern.len()];
        self.item = self.item.checked_add(1).ok_or(Error::Limit)?;
        Ok(())
    }

    /// 交付線段局部的開啟區間。零長的開啟段交給端帽處理。
    /// 邊界恰位在終點時，零長項留給下一段或子路徑收尾。
    /// 任一錯誤後由呼叫端捨棄整條子路徑的暫存與此游標。
    #[cfg(test)]
    fn spans(&mut self, length: f64, mut emit: impl FnMut(Range<f64>) -> Result<()>) -> Result<()> {
        self.walk(length, |_, span| emit(span))
    }

    fn walk(
        &mut self,
        length: f64,
        mut emit: impl FnMut(usize, Range<f64>) -> Result<()>,
    ) -> Result<()> {
        cancelled(self.cancel)?;
        if !length.is_finite() || length < 0. {
            return Err(Error::InvalidGeometry);
        }
        let mut offset = 0.;
        while offset < length {
            self.tick()?;
            let available = length - offset;
            let taken = self.remaining.min(available);
            let next = if self.remaining >= available {
                length
            } else {
                offset + taken
            };
            if taken > 0. && next <= offset {
                return Err(Error::InvalidGeometry);
            }
            if self.index % 2 == 0 {
                emit(self.item, offset..next)?;
            }
            offset = next;
            if taken >= self.remaining {
                self.advance()?;
            } else {
                let remaining = self.remaining - taken;
                if remaining >= self.remaining {
                    return Err(Error::InvalidGeometry);
                }
                self.remaining = remaining;
            }
        }
        cancelled(self.cancel)
    }

    fn finish(&mut self, mut dot: impl FnMut() -> Result<()>) -> Result<()> {
        while self.remaining == 0. {
            self.tick()?;
            if self.index % 2 == 0 {
                dot()?;
            }
            self.advance()?;
        }
        cancelled(self.cancel)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::{AtomicBool, Dash, Error};

    #[test]
    fn short_dash_preserves_each_gap_and_phase_across_lines() {
        let cancel = AtomicBool::new(false);
        let mut dash = Dash::new(&[0.5, 0.5], 0.25, 64, &cancel).expect("短虛線");
        let mut got = Vec::new();
        dash.spans(2.5, |span| {
            got.push(span);
            Ok(())
        })
        .expect("第一段");
        assert_eq!(got, [0. ..0.25, 0.75..1.25, 1.75..2.25]);
        got.clear();
        dash.spans(1.5, |span| {
            got.push(span);
            Ok(())
        })
        .expect("相位延續");
        assert_eq!(got, [0.25..0.75, 1.25..1.5]);
    }

    #[test]
    fn odd_pattern_and_zero_dash_keep_their_semantics() {
        let cancel = AtomicBool::new(false);
        let mut dash = Dash::new(&[0., 1., 2.], 6., 64, &cancel).expect("奇數虛線週期");
        let mut got = Vec::new();
        dash.spans(6., |span| {
            got.push(span);
            Ok(())
        })
        .expect("兩次走訪");
        assert_eq!(got, [0. ..0., 1. ..3., 3. ..4.]);
        assert!(matches!(
            Dash::new(&[0., 0.], 0., 64, &cancel),
            Err(Error::InvalidGeometry)
        ));
    }

    #[test]
    fn propagates_work_cancel_and_first_sink_failure() {
        let cancel = AtomicBool::new(false);
        let mut limited = Dash::new(&[0.5, 0.5], 0., 3, &cancel).expect("有限工作量");
        assert_eq!(limited.spans(8., |_| Ok(())), Err(Error::Limit));
        let mut dash = Dash::new(&[0.5, 0.5], 0., 64, &cancel).expect("可中止");
        assert_eq!(
            dash.spans(8., |_| {
                cancel.store(true, Ordering::Relaxed);
                Ok(())
            }),
            Err(Error::Cancelled)
        );
        cancel.store(false, Ordering::Relaxed);
        let mut dash = Dash::new(&[0.5, 0.5], 0., 64, &cancel).expect("可拒絕");
        assert_eq!(
            dash.spans(8., |_| Err(Error::Allocation("dash sink"))),
            Err(Error::Allocation("dash sink"))
        );
    }
}
