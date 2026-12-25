//! What went wrong: a thread that fails, a daemon that is lost, a restore that
//! failed, and inputs that no start could serve.

use nanode_proto::ErrorCode;
use nanode_proto::common::{AbortReason, ThreadState, ThreadStateReason};
use nanode_proto::daemon::{Abort, close};
use uuid::Uuid;

use crate::core::Core;
use crate::hub::DaemonCmd;
use crate::store::{Committed, Move, PauseAsk, RestoreFailed, StoreResult, ThreadRow, WakeStep, WakeWay};

impl Core {
    /// Move the thread to `failed` from one of `from`: its open turn closed
    /// (`daemon_lost`), its generation bumped, its daemon disconnected and
    /// every sandbox destroyed. `false` when the thread was not in `from`.
    pub async fn fail(
        &self,
        thread_id: Uuid,
        from: &'static [&'static str],
        detail: String,
    ) -> StoreResult<bool> {
        let Some(thread) = self.store.thread(thread_id).await? else {
            return Ok(false);
        };
        if !from.contains(&thread.state.as_str()) {
            return Ok(false);
        }
        if let Some(turn) = thread.open_turn_id {
            self.close_turn(
                thread_id,
                turn,
                ErrorCode::DaemonLost,
                "The sandbox stopped answering.",
            )
            .await?;
        }
        let moved = self
            .commit(thread_id, move |store| async move {
                let c = store.fail_thread(thread_id, from, Some(detail)).await?;
                Ok((c.is_some(), c.unwrap_or_default()))
            })
            .await?;
        if moved {
            tracing::warn!(%thread_id, "thread failed");
            self.hub.close_daemon(thread_id, close::STALE_GENERATION);
            self.destroy_sandboxes(thread_id, None).await;
            // Once its machines are gone, so the next one never runs beside them.
            self.slot_freed(thread.user_id);
        }
        Ok(moved)
    }

    /// The daemon of a `waking`, `active` or `pausing` thread is lost (gone
    /// too long, a revoked token presented again, or a turn still open
    /// after the abort grace): close its turn (`daemon_lost`), bump the
    /// generation, and restore the latest capsule into a new machine (a
    /// fresh one when there is none). The old machine is destroyed before
    /// the new one is made. `failed` only after the allowed attempts.
    /// `generation` is the one the caller saw lost: nothing happens once
    /// the thread has moved past it (another caller re-drove it already).
    pub async fn daemon_lost(&self, thread_id: Uuid, generation: i64) -> StoreResult<()> {
        let Some(thread) = self.store.thread(thread_id).await? else {
            return Ok(());
        };
        if thread.generation != generation {
            return Ok(());
        }
        let state = thread.state();
        if !matches!(
            state,
            ThreadState::Waking | ThreadState::Active | ThreadState::Pausing
        ) {
            return Ok(());
        }
        if let Some(turn) = thread.open_turn_id {
            self.close_turn(
                thread_id,
                turn,
                ErrorCode::DaemonLost,
                "The sandbox stopped answering.",
            )
            .await?;
        }
        let detail = "daemon lost".to_owned();
        let step = if state == ThreadState::Waking {
            let current = WakeStep {
                committed: Committed::none(),
                generation: thread.generation,
                sandbox_id: Uuid::nil(),
                key: String::new(),
                attempts: thread.wake_attempts,
                way: WakeWay::Fresh,
            };
            self.next_attempt(thread_id, &current, detail).await?
        } else {
            let deadline = self.tunables.waking_deadline;
            let (provider, size) = (self.provider.name.clone(), self.config.sandbox_size.clone());
            self.commit(thread_id, move |store| async move {
                let step = store
                    .redrive_lost(
                        thread_id,
                        generation,
                        &["active", "pausing"],
                        detail,
                        deadline,
                        (&provider, &size),
                    )
                    .await?;
                let c = step.as_ref().map(|s| s.committed.clone()).unwrap_or_default();
                Ok((step, c))
            })
            .await?
        };
        if let Some(step) = step {
            tracing::warn!(%thread_id, generation = step.generation, "daemon lost; restoring into a new machine");
            self.hub.close_daemon(thread_id, close::STALE_GENERATION);
            self.drive_soon(thread_id, step);
        }
        Ok(())
    }

    /// The daemon of `generation` reported `restore.done` with `ok: false`:
    /// destroy that machine and restore the older capsule into a new one,
    /// or fail the thread when there is none or that was the older one.
    pub async fn restore_failed(&self, thread_id: Uuid, generation: i64) -> StoreResult<()> {
        let outcome = self
            .store
            .restore_failed(
                thread_id,
                generation,
                self.tunables.waking_deadline,
                &self.provider.name,
                &self.config.sandbox_size,
            )
            .await?;
        match outcome {
            RestoreFailed::Retry(step) => {
                tracing::warn!(%thread_id, generation, "restore failed; trying the older capsule");
                self.hub.close_daemon(thread_id, close::STALE_GENERATION);
                self.drive_soon(thread_id, *step);
            }
            RestoreFailed::Fail => {
                self.fail(
                    thread_id,
                    &["waking"],
                    "the capsule could not be restored".to_owned(),
                )
                .await?;
            }
            RestoreFailed::Stale => {}
        }
        Ok(())
    }

    /// An `active` thread whose connected daemon has left an input untaken
    /// for `unanswered_input_limit` (data-model.md, The reaper): its owed
    /// inputs get an outcome and the daemon's run is stopped, then the
    /// machine is paused (a capsule asked for first, as for any pause) and
    /// the thread fails. The paused machine is kept when it holds work no
    /// capsule has, and destroyed otherwise. The user's next message starts
    /// the thread again.
    pub(super) async fn give_up_inputs(&self, thread: &ThreadRow) -> StoreResult<()> {
        let (thread_id, generation) = (thread.id, thread.generation);
        let limit = self.tunables.unanswered_input_limit;
        let hub = self.hub.clone();
        let given_up = self
            .commit(thread_id, move |store| async move {
                match store.give_up_inputs(thread_id, generation, limit).await? {
                    Some((c, last)) => {
                        let abort = Abort {
                            reason: AbortReason::NoEvents,
                            through_input_seq: last,
                        };
                        hub.to_daemon(thread_id, DaemonCmd::Abort(abort));
                        Ok((true, c))
                    }
                    None => Ok((false, Committed::none())),
                }
            })
            .await?;
        if !given_up {
            return Ok(());
        }
        tracing::warn!(%thread_id, "the daemon left inputs untaken; stopping the thread");
        self.pause_with(thread_id, PauseAsk::GivenUp).await?;
        let Some(now) = self.store.thread(thread_id).await? else {
            return Ok(());
        };
        if now.generation != generation || now.state() != ThreadState::Warm {
            // A message came meanwhile, or the pause went another way.
            return Ok(());
        }
        let detail = "The sandbox did not take the thread's messages.";
        if !now.holds_unsaved_work() {
            self.fail(thread_id, &["warm"], detail.to_owned()).await?;
            return Ok(());
        }
        let paused = self
            .store
            .sandbox(thread_id, generation)
            .await?
            .is_some_and(|r| r.destroyed_at.is_none() && r.paused_at.is_some());
        if !paused {
            // A machine that could not be paused, holding unsaved work: it
            // stays `warm`, so the archive keeps looking after it.
            return Ok(());
        }
        let m = Move::new(&["warm"], ThreadState::Failed, ThreadStateReason::Error).detail(detail);
        if self.move_thread(thread_id, Some(generation), m).await? {
            self.destroy_sandboxes(thread_id, Some(generation)).await;
        }
        Ok(())
    }
}
