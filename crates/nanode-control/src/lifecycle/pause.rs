//! Pausing to `warm`: the capsule is written first, then the machine paused.

use nanode_proto::common::{ThreadState, ThreadStateReason};
use nanode_proto::daemon::{CapsuleWrite, CapsuleWriteReason, CapsuleWriteResult, ControlCall};
use nanode_sandbox::{ProviderError, SandboxRef};
use uuid::Uuid;

use crate::core::Core;
use crate::hub::DaemonCmd;
use crate::store::{Committed, Move, PauseAsk, PauseRule, StoreResult, ThreadRow};

/// The close code that tells a daemon its machine is being paused.
pub(super) const GOING_AWAY: u16 = 1001;

impl Core {
    /// Pause a thread in the background if it is due.
    pub fn pause_soon(&self, thread_id: Uuid) {
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.pause(thread_id).await {
                tracing::warn!(%thread_id, error = %e, "pause failed");
            }
        });
    }

    /// `active → pausing` if the thread is due (idle with no turn, or woken
    /// for `capsule_stale`), then drive the pause. Inputs that arrive from
    /// now on are held back from the daemon.
    pub async fn pause(&self, thread_id: Uuid) -> StoreResult<()> {
        self.pause_with(thread_id, PauseAsk::Due).await
    }

    /// The user's pause (`POST …/pause`): `active → pausing` at once if the
    /// thread may pause at all (no turn open, nothing waiting, no restore
    /// pending), then the pause is driven in the background as any other,
    /// capsule first. `false` when the thread did not move.
    pub async fn pause_now(&self, thread_id: Uuid) -> StoreResult<bool> {
        let Some(reason) = self.begin_pause(thread_id, PauseAsk::User).await? else {
            return Ok(false);
        };
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.drive_pause(thread_id, reason).await {
                tracing::warn!(%thread_id, error = %e, "pause failed");
            }
        });
        Ok(true)
    }

    /// The rule that makes an `active` thread due to pause.
    pub(super) fn pause_rule(&self) -> PauseRule {
        PauseRule {
            max_sandboxes: self.config.max_sandboxes,
            fair_share_grace: self.tunables.fair_share_grace,
            waking_deadline: self.tunables.waking_deadline,
        }
    }

    /// [`Core::pause`] as `ask` allows; for [`PauseAsk::GivenUp`] the pause
    /// ends the thread `failed` (see [`Core::give_up_inputs`]).
    pub(super) async fn pause_with(&self, thread_id: Uuid, ask: PauseAsk) -> StoreResult<()> {
        match self.begin_pause(thread_id, ask).await? {
            Some(reason) => self.drive_pause(thread_id, reason).await,
            None => Ok(()),
        }
    }

    /// `active → pausing` as `ask` allows
    /// ([`crate::store::Store::begin_pause`]); the reason, when the thread
    /// moved.
    async fn begin_pause(&self, thread_id: Uuid, ask: PauseAsk) -> StoreResult<Option<ThreadStateReason>> {
        let deadline = self.tunables.pausing_deadline;
        let hub = self.hub.clone();
        let rule = self.pause_rule();
        self.commit(thread_id, move |store| async move {
            match store.begin_pause(thread_id, deadline, &rule, ask).await? {
                Some((reason, c)) => {
                    // Under the thread's lock: every input published after
                    // this is held.
                    hub.to_daemon(thread_id, DaemonCmd::HoldInputs);
                    Ok((Some(reason), c))
                }
                None => Ok((None, Committed::none())),
            }
        })
        .await
    }

    /// Drive a `pausing` thread from the step the database says it is at:
    /// `capsule.write` (unless the machine is already paused), then
    /// `provider.pause`, close the daemon (1001), and `warm`. A failed or
    /// timed-out capsule sets `capsule_stale` and the pause goes on. A
    /// provider that cannot pause goes on to archiving. An input that came
    /// meanwhile, or a failed `provider.pause`, sends the thread back to
    /// `waking` on the running machine.
    pub(super) async fn drive_pause(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<()> {
        let Some(thread) = self.store.thread(thread_id).await? else {
            return Ok(());
        };
        if thread.state() != ThreadState::Pausing {
            return Ok(());
        }
        let generation = thread.generation;
        let row = self
            .store
            .sandbox(thread_id, generation)
            .await?
            .filter(|r| r.destroyed_at.is_none() && !r.provider_ref.is_empty());
        let paused = row.as_ref().is_some_and(|r| r.paused_at.is_some());
        if !paused {
            if !self.write_capsule(&thread).await? {
                tracing::warn!(%thread_id, "no fresh capsule; pausing with capsule_stale");
                self.capsule_failed(thread_id).await?;
            }
            if self
                .store
                .thread(thread_id)
                .await?
                .is_some_and(|t| t.has_pending_inputs())
            {
                return self
                    .back_from_pausing(thread_id, generation, ThreadStateReason::PendingInput, None)
                    .await;
            }
            if let Some(row) = &row {
                let sandbox = SandboxRef {
                    provider: row.provider.clone(),
                    id: row.provider_ref.clone(),
                };
                let provider = self.provider.provider.clone();
                let outcome = if provider.capabilities().pause.is_none() {
                    Err(ProviderError::Unsupported)
                } else {
                    self.with_retries(|| {
                        let (provider, sandbox) = (provider.clone(), sandbox.clone());
                        async move { provider.pause(&sandbox).await }
                    })
                    .await
                };
                match outcome {
                    Ok(_) => self.store.sandbox_paused(row.id).await?,
                    Err(ProviderError::Unsupported) => {
                        // Nothing to keep warm: on to archiving. The daemon
                        // is closed first, as for a pause: if the capsule
                        // does not verify, the thread is `warm` on this
                        // running machine, and its daemon reconnects when
                        // the thread wakes.
                        self.close_daemon_of(thread_id, generation, GOING_AWAY);
                        // The machine still runs, so the thread keeps its slot
                        // until the archive destroys it.
                        let m = Move::new(&["pausing"], ThreadState::Archiving, reason.clone())
                            .deadline(self.tunables.archiving_deadline);
                        if self.move_thread(thread_id, Some(generation), m).await? {
                            return self.drive_archive(thread_id, reason).await;
                        }
                        return Ok(());
                    }
                    Err(ProviderError::NotFound) => {
                        // Gone already: a wake restores the capsule.
                        self.store.sandbox_destroyed(row.id).await?;
                    }
                    Err(e) => {
                        // Not parked in `pausing`: the machine still runs,
                        // so the thread runs again and pauses once idle.
                        tracing::warn!(%thread_id, error = %e, "provider pause failed; running again");
                        return self
                            .back_from_pausing(
                                thread_id,
                                generation,
                                ThreadStateReason::Error,
                                Some("The machine could not be paused.".to_owned()),
                            )
                            .await;
                    }
                }
            }
        }
        self.close_daemon_of(thread_id, generation, GOING_AWAY);
        let m = Move::new(&["pausing"], ThreadState::Warm, reason);
        if self.move_thread(thread_id, Some(generation), m).await? {
            tracing::info!(%thread_id, "thread warm");
            self.slot_freed(thread.user_id);
            self.no_stranded(thread_id).await?;
        }
        Ok(())
    }

    /// The pause stops before the machine was paused (an input arrived, or
    /// the provider could not pause it): back to `waking`, and the daemon
    /// (still running) gets its inputs and makes the thread `active` again.
    async fn back_from_pausing(
        &self,
        thread_id: Uuid,
        generation: i64,
        reason: ThreadStateReason,
        detail: Option<String>,
    ) -> StoreResult<()> {
        let mut m =
            Move::new(&["pausing"], ThreadState::Waking, reason).deadline(self.tunables.waking_deadline);
        m.detail = detail;
        if self.move_thread(thread_id, Some(generation), m).await? {
            tracing::info!(%thread_id, "the pause gave way; running again");
            // A daemon that is away gets its inputs when it reconnects; one
            // that never does is re-driven past the waking deadline.
            self.hub.to_daemon(thread_id, DaemonCmd::ReleaseInputs);
        }
        Ok(())
    }

    /// Ask the daemon for a capsule: reason `repair` when the latest one is
    /// stale (the daemon never skips it), `pause` otherwise. `true` when the
    /// thread's latest capsule is now fresh.
    async fn write_capsule(&self, thread: &ThreadRow) -> StoreResult<bool> {
        let reason = if thread.capsule_stale {
            CapsuleWriteReason::Repair
        } else {
            CapsuleWriteReason::Pause
        };
        let call = ControlCall::CapsuleWrite(CapsuleWrite { reason });
        let Some(res) = self
            .ask_daemon(
                thread.id,
                thread.generation,
                call,
                self.tunables.capsule_write_timeout,
            )
            .await
        else {
            return Ok(false);
        };
        if !res.ok {
            tracing::warn!(thread_id = %thread.id, code = ?res.error.as_ref().map(|e| e.code.as_str()), "capsule.write failed");
            return Ok(false);
        }
        let Ok(written) = res.result_as::<CapsuleWriteResult>() else {
            return Ok(false);
        };
        // A capsule the daemon wrote cleared `capsule_stale` when it was
        // committed. A skip clears nothing: a stale capsule may be one that
        // did not verify, whatever the daemon's workspace says.
        Ok(self
            .store
            .thread(thread.id)
            .await?
            .is_some_and(|t| t.capsule_n == Some(written.capsule_n) && !t.capsule_stale))
    }

    /// A capsule attempt failed: `capsule_stale`, the next attempt put
    /// off, and a `notice` the first time (data-model.md, Archiving
    /// destroys nothing unverified).
    pub async fn capsule_failed(&self, thread_id: Uuid) -> StoreResult<()> {
        self.commit_events(thread_id, move |store| async move {
            store.capsule_failed(thread_id).await
        })
        .await?;
        Ok(())
    }
}
