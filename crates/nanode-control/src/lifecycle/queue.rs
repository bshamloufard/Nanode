//! The queue for a sandbox slot: threads that wait are started when a slot is
//! freed, in queue order, each through the gate.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use nanode_proto::common::ThreadStateReason;
use uuid::Uuid;

use crate::core::Core;
use crate::store::{StoreResult, WaitWhy, WakeBegin};

/// Queue starts asked for and not yet run: for each key (a user, or
/// everyone under the service-wide cap), whether one runs and whether
/// another was asked for meanwhile. However many events ask, at most one
/// start runs per key and at most one waits behind it.
#[derive(Debug, Default)]
pub struct Promotions {
    pending: Mutex<HashMap<Option<Uuid>, bool>>,
    /// Starts that ran to the end with nothing more asked of them.
    finished: std::sync::atomic::AtomicU64,
}

impl Promotions {
    /// Ask for a start of `key`'s queue. `true` when the caller must run
    /// it; `false` when one runs already and will run once more.
    fn ask(&self, key: Option<Uuid>) -> bool {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match pending.get_mut(&key) {
            Some(again) => {
                *again = true;
                false
            }
            None => {
                pending.insert(key, false);
                true
            }
        }
    }

    /// The start of `key` ran. `true` when another was asked for meanwhile
    /// and must run now; otherwise `key` is done.
    fn ran(&self, key: Option<Uuid>) -> bool {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match pending.get_mut(&key) {
            Some(again) if *again => {
                *again = false;
                true
            }
            _ => {
                pending.remove(&key);
                self.finished.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                false
            }
        }
    }
}

impl Core {
    /// How many background queue starts ([`Core::slot_freed`]) have run to
    /// the end, for tests that must know a start asked for has finished.
    pub fn queue_starts_finished(&self) -> u64 {
        self.promotions.finished.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// A thread of `user_id` gave its machines up for good (archived or
    /// deleted): the provider has room again, so threads waiting out a
    /// `Capacity` backoff are tried now, and the user's slot goes to the
    /// queue.
    pub(super) async fn machine_given_up(&self, user_id: Uuid) {
        if let Err(e) = self.store.provider_room_freed().await {
            tracing::warn!(error = %e, "clearing the capacity backoff failed; the backoff runs out");
        }
        self.slot_freed(user_id);
    }

    /// A slot of `user_id` may have been given back, or their
    /// `max_active_threads` raised: start their queue (everyone's, under the
    /// global cap) in the background. Coalesced ([`Promotions`]).
    pub fn slot_freed(&self, user_id: Uuid) {
        let key = if self.config.max_sandboxes > 0 {
            None
        } else {
            Some(user_id)
        };
        if !self.promotions.ask(key) {
            return;
        }
        let core = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = core.promote(key).await {
                    tracing::warn!(?key, error = %e, "starting queued threads failed; the tick tries again");
                }
                if !core.promotions.ran(key) {
                    break;
                }
            }
        });
    }

    /// Start queued threads of `user` (of every user when `None`, and
    /// always under the global cap) in queue order, through the gate, until
    /// it answers that no slot is left. Each started thread's machine is
    /// made in the background. Under the global cap the queue is read again
    /// after each pass that started something, since who holds the fewest
    /// slots has changed.
    pub async fn promote(&self, user: Option<Uuid>) -> StoreResult<()> {
        let global = self.config.max_sandboxes > 0;
        let (scope, fair) = if global {
            (None, Some(self.tunables.waking_deadline))
        } else {
            (user, None)
        };
        loop {
            let started = self.promote_pass(scope, fair).await?;
            if !global || started == 0 {
                return Ok(());
            }
        }
    }

    /// One pass over the queue; how many threads it started.
    async fn promote_pass(&self, scope: Option<Uuid>, fair: Option<Duration>) -> StoreResult<usize> {
        let mut full = HashSet::new();
        let mut started = 0;
        for waiter in self.store.waiting_to_start(scope, fair).await? {
            if full.contains(&waiter.user_id) {
                continue;
            }
            let reason = if !waiter.for_input && waiter.capsule_stale {
                ThreadStateReason::CapsuleStale
            } else {
                ThreadStateReason::Capacity
            };
            match self.begin(waiter.thread_id, reason).await? {
                WakeBegin::Woken(step) => {
                    tracing::info!(thread_id = %waiter.thread_id, "queued thread starts");
                    self.drive_soon(waiter.thread_id, step);
                    started += 1;
                }
                WakeBegin::Waiting {
                    why: WaitWhy::GlobalCap,
                    ..
                } => return Ok(0),
                WakeBegin::Waiting {
                    why: WaitWhy::UserCap,
                    ..
                } => {
                    full.insert(waiter.user_id);
                }
                _ => {}
            }
        }
        Ok(started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promotions_run_one_at_a_time_with_at_most_one_waiting() {
        let p = Promotions::default();
        let user = Some(Uuid::nil());
        assert!(p.ask(user), "the first ask runs");
        assert!(!p.ask(user), "a second waits behind it");
        assert!(!p.ask(user), "a third joins the one waiting");
        assert!(p.ask(None), "another key runs on its own");
        assert!(p.ran(user), "the waiting one runs once");
        assert!(!p.ran(user), "then the key is done");
        assert!(p.ask(user), "and a new ask runs again");
        assert!(!p.ran(user));
        assert!(!p.ran(None));
    }
}
