//! Cancellation is scoped to a single scan or interactive read. Worker threads
//! explicitly inherit the token; unrelated jobs on the same pool never do.
use std::cell::RefCell;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

thread_local! {
    static CURRENT: RefCell<Option<CancellationToken>> = const { RefCell::new(None) };
}

pub fn run<T>(token: Option<&CancellationToken>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<CancellationToken>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0.take());
        }
    }
    let _restore = Restore(CURRENT.replace(token.cloned()));
    work()
}

pub(crate) fn current() -> Option<CancellationToken> {
    CURRENT.with_borrow(Clone::clone)
}

pub(crate) fn cancelled() -> bool {
    CURRENT.with_borrow(|t| t.as_ref().is_some_and(CancellationToken::is_cancelled))
}

#[test]
fn cancellation_stops_stream_and_discards_partial_cache_entry() {
    use crate::file_cache::{FileParseCache, FileStamp};
    let token = CancellationToken::new();
    let file = tempfile::NamedTempFile::new().unwrap();
    let stamp = FileStamp::of(file.path()).unwrap();
    let cache = FileParseCache::new();
    run(Some(&token), || {
        let result = crate::util::for_each_jsonl_line(&b"{}\n{}\n"[..], |_| token.cancel());
        assert_eq!(result, (1, 0));
        cache.insert_with_stamp(file.path().to_owned(), stamp, result);
    });
    assert!(!cancelled());
    assert!(cache.get_if_fresh(file.path(), stamp).is_none());
}
