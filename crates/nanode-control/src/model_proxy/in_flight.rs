//! The model calls in flight, counted per thread.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use uuid::Uuid;

use crate::sync::lock;

/// Counts model calls in flight per thread, so that closing a turn can wait
/// for the ledger to be complete (events.md, Usage), and so that the model
/// proxy can cap a thread's calls in flight ([`InFlight::try_start`]).
#[derive(Debug, Clone, Default)]
pub struct InFlight {
    inner: Arc<InFlightInner>,
}

#[derive(Debug, Default)]
struct InFlightInner {
    counts: Mutex<HashMap<Uuid, usize>>,
    changed: Notify,
}

impl InFlight {
    /// A new, empty counter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark a call as started, unless the thread already has `limit` calls
    /// in flight: then `None`, and nothing is counted. Hold the guard until
    /// the call's ledger row is written (or has failed to be).
    pub fn try_start(&self, thread_id: Uuid, limit: usize) -> Option<InFlightGuard> {
        let mut counts = lock(&self.inner.counts);
        let n = counts.entry(thread_id).or_insert(0);
        if *n >= limit {
            if *n == 0 {
                counts.remove(&thread_id);
            }
            return None;
        }
        *n += 1;
        Some(InFlightGuard {
            inner: Arc::clone(&self.inner),
            thread_id,
        })
    }

    /// How many calls the thread has in flight.
    pub fn count(&self, thread_id: Uuid) -> usize {
        lock(&self.inner.counts).get(&thread_id).copied().unwrap_or(0)
    }

    /// Wait until the thread has no call in flight, or `timeout` passes.
    /// Returns whether it became idle.
    pub async fn wait_idle(&self, thread_id: Uuid, timeout: Duration) -> bool {
        let wait = async {
            loop {
                let notified = self.inner.changed.notified();
                if self.count(thread_id) == 0 {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(timeout, wait).await.is_ok()
    }
}

/// Held for the length of one model call.
#[derive(Debug)]
pub struct InFlightGuard {
    inner: Arc<InFlightInner>,
    thread_id: Uuid,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut counts = lock(&self.inner.counts);
        if let Some(n) = counts.get_mut(&self.thread_id) {
            *n -= 1;
            if *n == 0 {
                counts.remove(&self.thread_id);
            }
        }
        drop(counts);
        self.inner.changed.notify_waiters();
    }
}
