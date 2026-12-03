//! Test-only record of which enum values and message tags were written while
//! the fixture walk ran, so a test can fail when one has no fixture.
//!
//! Recording is per thread and off unless [`collect`] is running, so values
//! that other tests build in code do not count.

use std::cell::RefCell;
use std::collections::BTreeSet;

thread_local! {
    static SEEN: RefCell<Option<BTreeSet<(String, String)>>> = const { RefCell::new(None) };
}

/// Note that `value` of enum `name` was written.
pub(crate) fn record(name: &str, value: &str) {
    SEEN.with(|seen| {
        if let Some(set) = seen.borrow_mut().as_mut() {
            set.insert((name.to_owned(), value.to_owned()));
        }
    });
}

/// Run `f` with recording on and return what it recorded.
pub(crate) fn collect(f: impl FnOnce()) -> BTreeSet<(String, String)> {
    SEEN.with(|seen| *seen.borrow_mut() = Some(BTreeSet::new()));
    f();
    SEEN.with(|seen| seen.borrow_mut().take().unwrap_or_default())
}
