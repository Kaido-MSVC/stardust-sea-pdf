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
