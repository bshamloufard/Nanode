//! What tasks share: locks, a timer that may not be set, and a bound on what
//! one makes for another.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;
use tokio::time::Instant;

/// Locks `mutex`, poisoned or not. A panic while a lock is held is a bug of
/// its own; it must not also take down everyone who needs the lock later.
pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sleeps until `at`; for ever when there is no such time.
pub async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// A bound, in bytes, on what waits in a queue that is not bounded itself.
/// Whoever fills the queue counts what goes in and waits for room; whoever
/// empties it gives the room back.
pub struct Budget {
    limit: usize,
    state: Mutex<State>,
    room: Notify,
}

#[derive(Default)]
struct State {
    used: usize,
    /// Nobody empties the queue any more, or its bound was lifted.
    closed: bool,
}

impl Budget {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            state: Mutex::default(),
            room: Notify::new(),
        }
    }

    /// Waits until `n` more bytes fit, then counts them. More than the
    /// whole limit fits an empty queue. Returns at once when closed.
    pub async fn reserve(&self, n: usize) {
        loop {
            let notified = self.room.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut state = lock(&self.state);
                if state.closed || state.used == 0 || state.used + n <= self.limit {
                    state.used += n;
                    return;
                }
            }
            notified.await;
        }
    }

    /// Whether [`Budget::reserve`] of nothing would return at once.
    pub fn has_room(&self) -> bool {
        let state = lock(&self.state);
        state.closed || state.used <= self.limit
    }

    /// Counts `n` bytes whether they fit or not.
    pub fn add(&self, n: usize) {
        lock(&self.state).used += n;
    }

    /// `n` bytes left the queue.
    pub fn release(&self, n: usize) {
        {
            let mut state = lock(&self.state);
            state.used = state.used.saturating_sub(n);
        }
        self.room.notify_waiters();
    }

    /// Lifts the bound for good.
    pub fn close(&self) {
        lock(&self.state).closed = true;
        self.room.notify_waiters();
    }
}
