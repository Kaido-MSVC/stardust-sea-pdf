use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
static OWNER: OnceLock<std::thread::ThreadId> = OnceLock::new();
static LIVE: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static ROWS: AtomicUsize = AtomicUsize::new(0);
static MAX_ROW: AtomicUsize = AtomicUsize::new(0);

struct Life(usize);
impl Life {
    fn new(kind: usize) -> Self {
        let id = std::thread::current().id();
        assert_eq!(*OWNER.get_or_init(|| id), id);
        LIVE[kind].fetch_add(1, SeqCst);
        Self(kind)
    }
}
impl Drop for Life {
    fn drop(&mut self) {
        assert_eq!(LIVE[self.0].fetch_sub(1, SeqCst), 1);
    }
}
fn row(capacity: usize) {
    assert_eq!(OWNER.get(), Some(&std::thread::current().id()));
    ROWS.fetch_add(1, SeqCst);
    MAX_ROW.fetch_max(capacity * 2, SeqCst);
}
/// Probe only.
pub fn snapshot() -> [usize; 4] {
    [
        LIVE[0].load(SeqCst),
        LIVE[1].load(SeqCst),
        ROWS.load(SeqCst),
        MAX_ROW.load(SeqCst),
    ]
}
