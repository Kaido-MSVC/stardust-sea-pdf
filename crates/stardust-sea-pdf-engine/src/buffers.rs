//! 規格 §05 的文件內受管緩衝區計數。
//!
//! 每份文件共用一個 [`BufferPool`]。[`ManagedVec`] 依實際容量先扣除預算再配置，
//! 釋放時由 `Drop` 歸還，因此錯誤路徑與提前返回也會正確歸還。

use std::cell::Cell;
use std::fmt;
use std::io;
use std::mem;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::{Error, Result};

/// 同時存活的受管緩衝區上限。涵蓋解碼、暫存及快取，不代表整個程序的記憶體上限。
pub const MAX_MANAGED_BYTES: usize = 256 << 20;

/// 處理一頁時可執行的字型指令量，以程式數乘以其點數計。
///
/// 上游將每個程式限制在 1,000,000 道指令，單一指令的成本至多與點數成正比。
pub(crate) const MAX_INTERPRETED: usize = 1 << 22;
/// 單一文件執行字型指令的累計時間。
const MAX_INTERPRETING: Duration = Duration::from_secs(120);

const MEMORY: &str = "處理時需要的記憶體超過 256 MiB";

/// 受管緩衝區目前用量、峰值及上限，單位為位元組。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferUsage {
    pub live: usize,
    pub peak: usize,
    pub limit: usize,
}

#[derive(Debug)]
pub(crate) struct BufferPool {
    limit: usize,
    live: Cell<usize>,
    peak: Cell<usize>,
    /// 這一頁還能執行的字型指令量。
    interpreted: Cell<usize>,
    interpreting: Cell<Duration>,
    /// 最近一次超過的上限，供錯誤訊息使用。
    exceeded: Cell<Option<&'static str>>,
}

impl BufferPool {
    pub(crate) fn new(limit: usize) -> Rc<Self> {
        Rc::new(Self {
            limit: limit.min(MAX_MANAGED_BYTES),
            live: Cell::new(0),
            peak: Cell::new(0),
            interpreted: Cell::new(MAX_INTERPRETED),
            interpreting: Cell::new(Duration::ZERO),
            exceeded: Cell::new(None),
        })
    }

    /// 記下超過的上限，並回傳對應的錯誤。
    pub(crate) fn exceed(&self, what: &'static str) -> Error {
        self.exceeded.set(Some(what));
        Error::Limit
    }

    pub(crate) fn take_exceeded(&self) -> Option<&'static str> {
        self.exceeded.take()
    }

    /// 開始處理下一頁。
    pub(crate) fn next_page(&self) {
        self.interpreted.set(MAX_INTERPRETED);
        self.exceeded.set(None);
    }

    /// 扣除指令量後執行 `run`，並累計時間。指令量每頁重新計算，時間由整份文件累計。
    ///
    /// 執行中無法中斷，因此逾時在下一次執行前才會拒絕。
    pub(crate) fn interpret<T>(&self, amount: usize, run: impl FnOnce() -> T) -> Result<T> {
        let left = self.interpreted.get().checked_sub(amount);
        let left = left.ok_or_else(|| self.exceed("這一頁的字型指令過多"))?;
        self.interpreted.set(left);
        let spent = self.interpreting.get();
        if spent >= MAX_INTERPRETING {
            return Err(self.exceed("執行字型指令的時間合計超過 120 秒"));
        }
        let start = Instant::now();
        let output = run();
        self.interpreting.set(spent.saturating_add(start.elapsed()));
        Ok(output)
    }

    pub(crate) fn usage(&self) -> BufferUsage {
        BufferUsage {
            live: self.live.get(),
            peak: self.peak.get(),
            limit: self.limit,
        }
    }

    /// 超出上限時不變更計數。
    fn acquire(&self, bytes: usize) -> Result<()> {
        let total = self.live.get().checked_add(bytes).ok_or(Error::Limit)?;
        if total > self.limit {
            return Err(self.exceed(MEMORY));
        }
        self.set_live(total);
        Ok(())
    }

    /// 記錄已經配置的記憶體。超出上限時仍保留計數，由持有者釋放時歸還。
    fn record(&self, bytes: usize) -> Result<()> {
        let total = self.live.get().saturating_add(bytes);
        self.set_live(total);
        if total > self.limit {
            Err(self.exceed(MEMORY))
        } else {
            Ok(())
        }
    }

    fn release(&self, bytes: usize) {
        let live = self.live.get();
        debug_assert!(bytes <= live, "歸還 {bytes} 位元組超過現有 {live} 位元組");
        self.live.set(live.saturating_sub(bytes));
    }

    fn set_live(&self, total: usize) {
        self.live.set(total);
        self.peak.set(self.peak.get().max(total));
    }
}

/// 已向文件池預留的位元組，釋放時歸還。
///
/// 用於無法改存於 [`ManagedVec`] 的配置，例如影像解碼器的暫存及長實數來源。
#[derive(Debug)]
pub(crate) struct Lease {
    bytes: usize,
    pool: Rc<BufferPool>,
}

impl Lease {
    pub(crate) fn reserve(pool: &Rc<BufferPool>, bytes: usize) -> Result<Self> {
        pool.acquire(bytes)?;
        Ok(Self {
            bytes,
            pool: Rc::clone(pool),
        })
    }

    /// 解碼完成後只保留實際像素容量。
    pub(crate) fn into_pixels(mut self, items: Vec<u8>) -> Result<ManagedVec<u8>> {
        let charged = items.capacity();
        let Some(rest) = self.bytes.checked_sub(charged) else {
            drop(items);
            return Err(Error::Limit);
        };
        self.bytes = rest;
        Ok(ManagedVec {
            items,
            charged,
            pool: Rc::clone(&self.pool),
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.pool.release(self.bytes);
    }
}

/// 依容量計入 [`BufferPool`] 的 `Vec`。不會縮減容量，因此計數只在成長及釋放時變動。
#[derive(Debug)]
pub(crate) struct ManagedVec<T> {
    items: Vec<T>,
    charged: usize,
    pool: Rc<BufferPool>,
}

impl<T> ManagedVec<T> {
    pub(crate) fn new(pool: &Rc<BufferPool>) -> Self {
        Self {
            items: Vec::new(),
            charged: 0,
            pool: Rc::clone(pool),
        }
    }

    pub(crate) fn pool(&self) -> &Rc<BufferPool> {
        &self.pool
    }

    /// 已計入預算的位元組數，等於目前容量所占的位元組。
    pub(crate) fn charged(&self) -> usize {
        self.charged
    }

    pub(crate) fn capacity(&self) -> usize {
        self.items.capacity()
    }

    /// 容量不足時先嘗試 `preferred`，超出預算再退回剛好的 `needed`。
    pub(crate) fn grow_to(&mut self, needed: usize, preferred: usize) -> Result<()> {
        if needed <= self.items.capacity() {
            return Ok(());
        }
        self.reserve_total(preferred.max(needed)).or_else(|_| {
            self.pool.exceeded.set(None);
            self.reserve_total(needed)
        })
    }

    /// 確保容量至少為 `capacity` 個元素。先扣預算再配置，配置失敗時歸還。
    pub(crate) fn reserve_total(&mut self, capacity: usize) -> Result<()> {
        if capacity <= self.items.capacity() {
            return Ok(());
        }
        let bytes = bytes_for::<T>(capacity)?;
        let additional = bytes.saturating_sub(self.charged);
        self.pool.acquire(additional)?;
        if self
            .items
            .try_reserve_exact(capacity - self.items.len())
            .is_err()
        {
            self.pool.release(additional);
            return Err(Error::Limit);
        }
        self.charged += additional;
        // 配置器可能給出比要求更多的容量，超出部分也要計入。
        let actual = bytes_for::<T>(self.items.capacity())?;
        let surplus = actual.saturating_sub(self.charged);
        self.charged += surplus;
        self.pool.record(surplus)
    }

    pub(crate) fn push(&mut self, item: T) -> Result<()> {
        let needed = self.items.len().checked_add(1).ok_or(Error::Limit)?;
        let doubled = self.items.capacity().saturating_mul(2).max(4);
        self.grow_to(needed, doubled)?;
        self.items.push(item);
        Ok(())
    }

    pub(crate) fn pop(&mut self) -> Option<T> {
        self.items.pop()
    }

    pub(crate) fn truncate(&mut self, len: usize) {
        self.items.truncate(len);
    }
}

impl<T: Clone> ManagedVec<T> {
    pub(crate) fn resize(&mut self, len: usize, value: T) -> Result<()> {
        self.reserve_total(len)?;
        self.items.resize(len, value);
        Ok(())
    }

    pub(crate) fn extend_from_slice(&mut self, items: &[T]) -> Result<()> {
        let needed = self
            .items
            .len()
            .checked_add(items.len())
            .ok_or(Error::Limit)?;
        self.reserve_total(needed)?;
        self.items.extend_from_slice(items);
        Ok(())
    }
}

impl<T> Deref for ManagedVec<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items
    }
}

impl<T> DerefMut for ManagedVec<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.items
    }
}

impl<T> Drop for ManagedVec<T> {
    fn drop(&mut self) {
        drop(mem::take(&mut self.items));
        self.pool.release(self.charged);
    }
}

impl<T> ManagedVec<T> {
    /// 交出內容並歸還預算。
    fn into_items(mut self) -> Vec<T> {
        mem::take(&mut self.items)
    }
}

/// 計入文件緩衝區上限的位元組，供輸出期間暫存已編碼的資料。
///
/// 由 [`PdfDocument::buffer`](crate::document::PdfDocument::buffer) 建立，釋放時歸還。
pub struct Buffer(ManagedVec<u8>);

impl Buffer {
    pub(crate) fn new(pool: &Rc<BufferPool>) -> Self {
        Self(ManagedVec::new(pool))
    }

    /// 交出內容。之後不再計入文件的上限。
    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        self.0.into_items()
    }
}

impl fmt::Debug for Buffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Buffer")
            .field("len", &self.0.len())
            .finish_non_exhaustive()
    }
}

impl Deref for Buffer {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl io::Write for Buffer {
    /// 超過文件上限時的錯誤種類為 [`io::ErrorKind::OutOfMemory`]。
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let full = |_| io::Error::new(io::ErrorKind::OutOfMemory, "超過文件的緩衝區上限");
        let needed = self.0.len().saturating_add(data.len());
        self.0
            .grow_to(needed, self.0.capacity().saturating_mul(2))
            .map_err(full)?;
        self.0.extend_from_slice(data).map_err(full)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn bytes_for<T>(count: usize) -> Result<usize> {
    count.checked_mul(mem::size_of::<T>()).ok_or(Error::Limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_charges_capacity_and_drop_returns_it() {
        let pool = BufferPool::new(1024);
        let mut bytes = ManagedVec::<u8>::new(&pool);
        bytes.reserve_total(100).expect("預算足夠");
        assert_eq!(bytes.charged(), pool.usage().live);
        assert!(pool.usage().live >= 100, "容量應計入預算");
        bytes.extend_from_slice(&[7; 100]).expect("容量已足夠");
        assert_eq!(&bytes[..2], [7, 7]);
        drop(bytes);
        let usage = pool.usage();
        assert_eq!((usage.live, usage.limit), (0, 1024));
        assert!(usage.peak >= 100, "峰值保留最高用量");
    }

    #[test]
    fn element_size_is_counted_and_truncate_keeps_capacity_charge() {
        let pool = BufferPool::new(1024);
        let mut slots = ManagedVec::<(u32, usize)>::new(&pool);
        for index in 0..10 {
            slots.push((index, 0)).expect("預算足夠");
        }
        let charged = slots.charged();
        assert!(
            charged >= 10 * mem::size_of::<(u32, usize)>(),
            "依元素大小計算"
        );
        slots.truncate(1);
        assert_eq!((slots.len(), slots.charged()), (1, charged));
        assert_eq!(pool.usage().live, charged);
    }

    #[test]
    fn output_bytes_are_charged_until_they_are_handed_over() {
        use std::io::Write;
        let pool = BufferPool::new(64);
        let mut buffer = Buffer::new(&pool);
        buffer.write_all(&[7; 40]).expect("預算足夠");
        assert!(pool.usage().live >= 40, "計入文件預算");
        let error = buffer.write_all(&[7; 40]).expect_err("超過上限");
        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
        assert_eq!(buffer.into_vec(), [7; 40]);
        assert_eq!(pool.usage().live, 0);
    }

    #[test]
    fn exceeding_limit_fails_without_changing_live_bytes() {
        let pool = BufferPool::new(64);
        let mut first = ManagedVec::<u8>::new(&pool);
        first.reserve_total(48).expect("預算足夠");
        let live = pool.usage().live;
        let mut second = ManagedVec::<u8>::new(&pool);
        assert_eq!(second.reserve_total(32), Err(Error::Limit));
        assert_eq!((pool.usage().live, second.charged()), (live, 0));
        drop(first);
        second.reserve_total(32).expect("前一個緩衝區已歸還");
        assert_eq!(pool.usage().live, second.charged());
    }

    #[test]
    fn growth_falls_back_to_exact_capacity_near_limit() {
        let pool = BufferPool::new(10);
        let mut bytes = ManagedVec::<u8>::new(&pool);
        bytes.extend_from_slice(&[1; 6]).expect("預算足夠");
        for _ in 0..4 {
            bytes.push(2).expect("倍增超額時改用剛好的容量");
        }
        assert_eq!(bytes.len(), 10);
        assert_eq!(bytes.push(3), Err(Error::Limit));
        assert_eq!(bytes.len(), 10);
        assert_eq!(pool.usage().live, bytes.charged());
    }

    #[test]
    fn overflowing_requests_and_hard_limit_are_rejected() {
        let pool = BufferPool::new(usize::MAX);
        assert_eq!(pool.usage().limit, MAX_MANAGED_BYTES);
        let mut wide = ManagedVec::<u64>::new(&pool);
        assert_eq!(wide.reserve_total(usize::MAX), Err(Error::Limit));
        let mut bytes = ManagedVec::<u8>::new(&pool);
        assert_eq!(
            bytes.reserve_total(MAX_MANAGED_BYTES + 1),
            Err(Error::Limit)
        );
        assert_eq!(pool.usage().live, 0);
        assert_eq!(pool.usage().peak, 0);
    }

    #[test]
    fn recorded_surplus_over_limit_is_reported_and_returned_on_release() {
        let pool = BufferPool::new(8);
        assert_eq!(pool.record(12), Err(Error::Limit));
        assert_eq!(pool.usage().live, 12);
        pool.release(12);
        assert_eq!(pool.usage().live, 0);
        assert_eq!(pool.usage().peak, 12);
    }
}
