//! Archiving to `cold`: the capsule is verified, then the machine destroyed.

use nanode_proto::common::{ThreadState, ThreadStateReason};
use uuid::Uuid;

use super::pause::GOING_AWAY;
use crate::capsule::{CapsuleThread, VerifyOutcome};
use crate::core::Core;
use crate::store::{Move, StoreResult};

impl Core {
    /// Archive a thread in the background if it is due.
    pub fn archive_soon(&self, thread_id: Uuid) {
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.archive(thread_id).await {
                tracing::warn!(%thread_id, error = %e, "archive failed");
            }
        });
    }

    /// `warm → archiving` if the thread is due, then drive the archive.
    pub async fn archive(&self, thread_id: Uuid) -> StoreResult<()> {
        let deadline = self.tunables.archiving_deadline;
        let begun = self
            .commit(thread_id, move |store| async move {
                let c = store.begin_archive(thread_id, deadline).await?;
                Ok((c.is_some(), c.unwrap_or_default()))
            })
            .await?;
        if begun {
            self.drive_archive(thread_id, ThreadStateReason::Aged).await?;
        }
        Ok(())
    }

    pub(super) fn make_room_soon(&self, user_id: Uuid) {
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.make_room(user_id).await {
                tracing::warn!(%user_id, error = %e, "making room failed");
            }
        });
    }

    /// The provider is full and a thread of `user_id` waits for a machine:
    /// archive the user's least recently used paused thread early, so that
    /// its machine goes once its saved work is verified, and the waiting
    /// thread starts at once (`finish_archive`). Nothing is given up when
    /// no paused thread's work can be checked, and only one machine at a
    /// time: a full provider that stays full after it waits as before.
    pub async fn make_room(&self, user_id: Uuid) -> StoreResult<()> {
        let Some(thread_id) = self.store.room_giver(user_id).await? else {
            return Ok(());
        };
        let deadline = self.tunables.archiving_deadline;
        let begun = self
            .commit(thread_id, move |store| async move {
                let c = store.begin_archive_for_room(thread_id, deadline).await?;
                Ok((c.is_some(), c.unwrap_or_default()))
            })
            .await?;
        if begun {
            tracing::info!(%thread_id, %user_id, "the provider is full; archiving a paused thread to make room");
            self.drive_archive(thread_id, ThreadStateReason::MakeRoom).await?;
        }
        Ok(())
    }

    /// Drive an `archiving` thread: verify the latest capsule; only when
    /// every blob of the thread's current capsule was read back and matched
    /// is the machine destroyed and the thread `cold`. Otherwise (no
    /// capsule, a bad blob) `capsule_stale` is set, nothing is destroyed,
    /// and the thread goes back to `warm`. So does a storage failure,
    /// without `capsule_stale`; a later aging tries again. An incomplete
    /// capsule goes back to `warm` and waits for a later one.
    /// `reason` is why it is archived, carried into its `cold`.
    pub(super) async fn drive_archive(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<()> {
        for _ in 0..3 {
            let Some(thread) = self.store.thread(thread_id).await? else {
                return Ok(());
            };
            if thread.state() != ThreadState::Archiving {
                return Ok(());
            }
            let ct = CapsuleThread {
                thread_id,
                user_id: thread.user_id,
                generation: thread.generation,
            };
            let verified = match self.capsules.verify_latest(ct).await {
                Ok(v) => v,
                Err(e) => {
                    // Not parked in `archiving`, where a message would wait
                    // for the deadline: back to `warm`, nothing destroyed,
                    // archived on a later try. An input waiting wakes it.
                    tracing::warn!(%thread_id, error = %e, "verifying the capsule failed; trying later");
                    let m = Move::new(&["archiving"], ThreadState::Warm, ThreadStateReason::Error)
                        .detail("Storage could not be read; archiving later.");
                    if self.move_thread(thread_id, Some(thread.generation), m).await? {
                        self.no_stranded(thread_id).await?;
                    }
                    return Ok(());
                }
            };
            // Read again: what was true before the await is not trusted.
            let Some(now) = self
                .store
                .thread(thread_id)
                .await?
                .filter(|t| t.state() == ThreadState::Archiving)
            else {
                return Ok(());
            };
            match verified {
                VerifyOutcome::Verified { capsule_n } if now.capsule_n != Some(capsule_n) => {
                    // A newer capsule came meanwhile: verify that one.
                    continue;
                }
                VerifyOutcome::Verified { .. } if !now.capsule_stale => {
                    return self.finish_archive(thread_id, now.generation, reason).await;
                }
                VerifyOutcome::Incomplete { capsule_n, .. } if now.capsule_n != Some(capsule_n) => {
                    continue;
                }
                VerifyOutcome::Incomplete { capsule_n, paths } if !now.capsule_stale => {
                    // Not stale and no timer: the machine waits for a later
                    // capsule, which use of the thread writes.
                    tracing::warn!(%thread_id, capsule_n, ?paths, "latest capsule incomplete; nothing destroyed");
                    self.commit_events(thread_id, move |store| async move {
                        store.capsule_incomplete(thread_id, capsule_n, &paths).await
                    })
                    .await?;
                    let m = Move::new(
                        &["archiving"],
                        ThreadState::Warm,
                        ThreadStateReason::from("capsule_incomplete"),
                    )
                    .detail("The latest capsule is incomplete; the machine is kept.");
                    if self.move_thread(thread_id, Some(now.generation), m).await? {
                        self.no_stranded(thread_id).await?;
                    }
                    return Ok(());
                }
                other => {
                    tracing::warn!(%thread_id, outcome = ?other, "latest capsule not verified; nothing destroyed");
                    self.capsule_failed(thread_id).await?;
                    let m = Move::new(&["archiving"], ThreadState::Warm, ThreadStateReason::CapsuleStale)
                        .detail("The latest capsule could not be verified.");
                    if self.move_thread(thread_id, Some(now.generation), m).await? {
                        self.no_stranded(thread_id).await?;
                    }
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// The capsule is verified: destroy every machine, then `cold`. A
    /// machine that was still running (a provider that cannot pause) gives
    /// its slot back here.
    async fn finish_archive(
        &self,
        thread_id: Uuid,
        generation: i64,
        reason: ThreadStateReason,
    ) -> StoreResult<()> {
        self.close_daemon_of(thread_id, generation, GOING_AWAY);
        self.destroy_sandboxes(thread_id, None).await;
        if self.machines_left(thread_id).await? {
            tracing::warn!(%thread_id, "a machine is still there; archiving again later");
            return Ok(());
        }
        let m = Move::new(&["archiving"], ThreadState::Cold, reason).bump();
        if self.move_thread(thread_id, Some(generation), m).await? {
            tracing::info!(%thread_id, "thread cold");
            if let Some(t) = self.store.thread(thread_id).await? {
                self.machine_given_up(t.user_id).await;
            }
            self.no_stranded(thread_id).await?;
        }
        Ok(())
    }
}
