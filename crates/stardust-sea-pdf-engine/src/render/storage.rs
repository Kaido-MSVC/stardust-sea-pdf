//! 渲染暫存的 precharge 成長。
use std::rc::Rc;

use crate::buffers::{BufferPool, ManagedVec};
use crate::{Error, Result};

/// 擴容時舊塊仍活著。先對新塊完整扣款，再移交內容。
pub(super) fn push<T: Copy>(
    slot: &mut ManagedVec<T>,
    value: T,
    pool: &Rc<BufferPool>,
) -> Result<()> {
    if slot.len() == slot.capacity() {
        let next = slot.capacity().checked_mul(2).ok_or(Error::Limit)?.max(4);
        let mut replacement = ManagedVec::new(pool);
        replacement.reserve_total(next)?;
        replacement.extend_from_slice(slot)?;
        *slot = replacement;
    }
    slot.push(value)
}

/// 追加本身由呼叫端的段或事件計量，舊容量搬移另在配置前預扣。
pub(super) fn push_charged<T: Copy>(
    slot: &mut ManagedVec<T>,
    value: T,
    pool: &Rc<BufferPool>,
    left: &mut usize,
) -> Result<()> {
    if slot.len() == slot.capacity() {
        let Some(rest) = left.checked_sub(slot.len()) else {
            *left = 0;
            return Err(Error::Limit);
        };
        *left = rest;
    }
    push(slot, value, pool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn growth_charges_before_allocating() {
        let pool = BufferPool::new(1024);
        let mut values = ManagedVec::new(&pool);
        values.resize(4, 7u32).expect("原資料");
        let n = values.capacity();
        values.resize(n, 7).expect("填滿");
        let before = pool.usage();
        let mut left = n - 1;
        assert_eq!(
            push_charged(&mut values, 9, &pool, &mut left),
            Err(Error::Limit)
        );
        assert_eq!(pool.usage().peak, before.peak);
        assert_eq!(left, 0);
        assert_eq!(values.len(), n);
        left = n;
        push_charged(&mut values, 9, &pool, &mut left).expect("足額");
        assert_eq!(left, 0);
        assert_eq!(values[n], 9);
        drop(values);
        assert_eq!(pool.usage().live, 0);
    }
}
