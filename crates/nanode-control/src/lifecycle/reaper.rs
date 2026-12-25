//! The background loop: the tick that drives every thread past its deadline, the
//! turn limits, and the timers beside it.

use std::time::Duration;

use chrono::Utc;
use nanode_proto::common::{AbortReason, ThreadState, ThreadStateReason};
use nanode_proto::daemon::close;
use uuid::Uuid;

use crate::core::Core;
use crate::store::{Committed, DueThreads, StoreResult, ThreadRow, WakeStep, WakeWay};

/// Sleep for `d`, or forever when `None`.
async fn sleep_for(d: Option<Duration>) {
    match d {
        Some(d) => tokio::time::sleep(d).await,
        None => std::future::pending().await,
    }
}

impl Core {
    /// One reaper pass (data-model.md, The reaper). Safe to run
    /// concurrently with itself and with everything else: each step starts
    /// with a compare-and-swap or a claim in the database. When nothing is
    /// due it is one query.
    pub async fn tick(&self) -> StoreResult<DueThreads> {
        // Accounts waiting to try their deletion again are not work now;
        // the soonest try keeps an idle timer from sleeping past it.
        let (waiting, retry_at) = crate::account::waiting(self);
        let mut due = self.store.due_threads_besides(&waiting).await?;
        if let Some(at) = retry_at {
            due.next_at = Some(due.next_at.map_or(at, |n| n.min(at)));
        }
        // GitHub webhooks' work left undone (webhooks.md); its next time
        // keeps an idle timer from sleeping past it.
        if let Some(at) = crate::webhooks::tick(self).await {
            due.next_at = Some(due.next_at.map_or(at, |n| n.min(at)));
        }
        // The meter's periodic rows. A failure there never stops the tick.
        if let Err(e) = crate::metering::tick(self, &due).await {
            tracing::warn!(error = %e, "tick: the meter failed");
        }
        if due.due == 0 {
            self.prune_locks();
            return Ok(due);
        }
        // 1. Sleeping threads with inputs waiting that are not queued: wake,
        //    in the background so a slow provider does not hold up the later
        //    steps. Queued ones start in step 8, in queue order.
        for thread in self.store.threads_to_wake().await? {
            self.wake_soon(thread.id, ThreadStateReason::PendingInput);
        }
        // 2. Turn limits.
        for (thread, max_turn_secs) in self.store.threads_with_open_turn().await? {
            self.check_turn_limits(&thread, max_turn_secs).await?;
        }
        // 3. Daemons gone for too long, counting from no earlier than this
        //    process's start: after a restart every daemon is away.
        let connected = self.hub.connected_threads();
        let up = (Utc::now() - self.started_at).to_std().unwrap_or_default();
        let unseen = if up >= self.tunables.daemon_lost_after {
            self.store.unseen_active(self.tunables.daemon_lost_after).await?
        } else {
            Vec::new()
        };
        for thread in unseen {
            if connected.contains(&thread.id) {
                continue;
            }
            tracing::warn!(thread_id = %thread.id, "daemon lost");
            self.daemon_lost(thread.id, thread.generation).await?;
        }
        // 3b. Inputs a connected daemon has left untaken, counting from no
        //     earlier than start-up: their outcome, and the thread stops.
        let limit = self.tunables.unanswered_input_limit;
        if up >= limit {
            for thread in self.store.unanswered_inputs(limit).await? {
                if !connected.contains(&thread.id) {
                    continue;
                }
                let core = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = core.give_up_inputs(&thread).await {
                        tracing::warn!(thread_id = %thread.id, error = %e, "giving up on untaken inputs failed");
                    }
                });
            }
        }
        // 4. Idle `active` threads, and those woken for `capsule_stale`.
        for thread in self.store.threads_to_pause(&self.pause_rule()).await? {
            self.pause_soon(thread.id);
        }
        // 5. Aged `warm` threads: archive, or wake to write a capsule.
        //    A queued thread is left to step 8: it starts on its paused
        //    machine once a slot frees.
        for thread in self.store.aged_warm().await? {
            if thread.waiting_for_slot_at.is_some() {
                continue;
            }
            if thread.capsule_stale {
                self.wake_soon(thread.id, ThreadStateReason::CapsuleStale);
            } else {
                self.archive_soon(thread.id);
            }
        }
        // 6, 7. Transitional and `deleting` threads past their deadline.
        for thread in self.store.overdue().await? {
            self.redrive(&thread).await?;
        }
        // 8. The queue, for every user with a free slot: starts that a lost
        //    task missed, and threads whose provider backoff has passed.
        self.promote(None).await?;
        // 9. Accounts being deleted: each in the background.
        crate::account::tick(self).await?;
        self.prune_locks();
        Ok(due)
    }

    async fn check_turn_limits(&self, thread: &ThreadRow, max_turn_secs: i32) -> StoreResult<()> {
        let Some(turn_id) = thread.open_turn_id else {
            return Ok(());
        };
        let now = Utc::now();
        // Silence and the abort grace count from no earlier than start-up.
        if let Some(asked) = thread.abort_requested_at.map(|a| a.max(self.started_at)) {
            let grace = chrono::Duration::from_std(self.tunables.abort_grace).unwrap_or_default();
            if now - asked > grace {
                tracing::warn!(thread_id = %thread.id, %turn_id, "turn still open after abort; daemon lost");
                self.daemon_lost(thread.id, thread.generation).await?;
            }
            return Ok(());
        }
        if thread.pending_abort.is_some() {
            // Asked for but not yet delivered: the next welcome carries it,
            // and an absent daemon is step 3's business.
            return Ok(());
        }
        let started = thread.turn_started_at.unwrap_or(now);
        let max_turn = chrono::Duration::seconds(i64::from(max_turn_secs));
        let idle = chrono::Duration::from_std(self.tunables.turn_idle_limit).unwrap_or_default();
        let last_output = thread
            .last_daemon_output_at
            .unwrap_or(started)
            .max(started)
            .max(self.started_at);
        let reason = if now - started > max_turn {
            AbortReason::MaxTurn
        } else if now - last_output > idle {
            AbortReason::NoEvents
        } else {
            return Ok(());
        };
        tracing::info!(thread_id = %thread.id, %turn_id, reason = reason.as_str(), "aborting turn");
        crate::ops::send_abort(self, thread, reason)
            .await
            .map_err(|e| crate::store::StoreError::Corrupt(e.message))
    }

    /// A thread past its deadline. `waking`: another generation, or
    /// `failed` when the attempts are used up. `pausing`, `archiving`,
    /// `deleting`: claim it (so a concurrent tick does not), then drive it
    /// again from where the database says it is.
    async fn redrive(&self, thread: &ThreadRow) -> StoreResult<()> {
        let thread_id = thread.id;
        match thread.state() {
            ThreadState::Waking => {
                let step = WakeStep {
                    committed: Committed::none(),
                    generation: thread.generation,
                    sandbox_id: Uuid::nil(),
                    key: String::new(),
                    attempts: thread.wake_attempts,
                    way: WakeWay::Fresh,
                };
                let detail = "the daemon did not connect in time".to_owned();
                if let Some(next) = self.next_attempt(thread_id, &step, detail).await? {
                    // A daemon of the old generation that connected but never
                    // got its harness running holds a stale token now.
                    self.hub.close_daemon(thread_id, close::STALE_GENERATION);
                    self.drive_soon(thread_id, next);
                }
            }
            ThreadState::Pausing => {
                let deadline = self.tunables.pausing_deadline;
                let Some(attempts) = self.store.claim_redrive(thread_id, "pausing", deadline).await? else {
                    return Ok(());
                };
                if attempts > self.tunables.max_wake_attempts {
                    self.fail(thread_id, &["pausing"], "pausing did not finish".to_owned())
                        .await?;
                    return Ok(());
                }
                let core = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = core.drive_pause(thread_id, ThreadStateReason::Idle).await {
                        tracing::warn!(%thread_id, error = %e, "pause re-drive failed");
                    }
                });
            }
            ThreadState::Archiving => {
                let deadline = self.tunables.archiving_deadline;
                if self
                    .store
                    .claim_redrive(thread_id, "archiving", deadline)
                    .await?
                    .is_some()
                {
                    let core = self.clone();
                    tokio::spawn(async move {
                        if let Err(e) = core.drive_archive(thread_id, ThreadStateReason::Aged).await {
                            tracing::warn!(%thread_id, error = %e, "archive re-drive failed");
                        }
                    });
                }
            }
            ThreadState::Deleting => {
                let deadline = self.tunables.archiving_deadline;
                if self
                    .store
                    .claim_redrive(thread_id, "deleting", deadline)
                    .await?
                    .is_some()
                {
                    self.delete_soon(thread_id);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Run [`Core::tick`] every `tick_interval` until shutdown. When a tick
    /// finds nothing due and no socket is open, it stops until
    /// [`Core::poke`] (any request) or until the next `warm` thread ages,
    /// so an idle service makes no query and can be put to sleep. Beside
    /// it, the sweep's own timer ([`Core::sweep_timer`]) and the forwarding
    /// of deltas and thread patches ([`Core::forward_coalesced`]).
    pub fn spawn_background(&self) -> tokio::task::JoinHandle<()> {
        let core = self.clone();
        let sweeps = self.clone().sweep_timer();
        let coalesced = self.clone().forward_coalesced();
        let reaper = async move {
            let mut tick = tokio::time::interval(core.config.tick_interval.max(Duration::from_millis(100)));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel::<Option<DueThreads>>();
            let mut ticking = false;
            loop {
                tokio::select! {
                    () = core.shutdown.cancelled() => break,
                    _ = tick.tick(), if !ticking => {
                        ticking = true;
                        let (c, tx) = (core.clone(), done_tx.clone());
                        tokio::spawn(async move {
                            let due = match c.tick().await {
                                Ok(due) => Some(due),
                                Err(e) => {
                                    tracing::warn!(error = %e, "tick failed");
                                    None
                                }
                            };
                            let _ = tx.send(due);
                        });
                    }
                    Some(done) = done_rx.recv() => {
                        ticking = false;
                        core.hub.forget_unwatched();
                        let Some(due) = done else { continue };
                        if due.due > 0 || !core.hub.is_idle() {
                            continue;
                        }
                        let until = due
                            .next_at
                            .map(|at| (at - Utc::now()).to_std().unwrap_or_default());
                        tracing::debug!(?until, "nothing to do; the reaper timer stops");
                        tokio::select! {
                            () = core.shutdown.cancelled() => break,
                            () = core.poked() => {}
                            () = sleep_for(until) => {}
                        }
                        tick.reset_immediately();
                    }
                }
            }
        };
        tokio::spawn(async move {
            tokio::join!(reaper, sweeps, coalesced);
        })
    }

    /// Forward coalesced deltas and thread patches when there are some, at
    /// most once every `delta_flush_interval`, until shutdown: one after a
    /// pause goes at once, and nothing runs while none come.
    async fn forward_coalesced(self) {
        let mut may_flush = tokio::time::interval(self.tunables.delta_flush_interval);
        may_flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let forward = async {
            loop {
                self.hub.flush_wanted().await;
                may_flush.tick().await;
                self.hub.flush();
            }
        };
        tokio::select! {
            () = self.shutdown.cancelled() => {}
            () = forward => {}
        }
    }

    /// Start the sweep `sweep_first_after` the start and then every
    /// `sweep_interval` (data-model.md, The reaper: shortly after start,
    /// then hourly), until shutdown. It does not stop when the service is
    /// idle; a host that puts the service to sleep stops it, and Supabase
    /// Cron's call starts the sweep then. A sweep still running when the
    /// next is due is not started again.
    async fn sweep_timer(self) {
        let first = tokio::time::Instant::now() + self.tunables.sweep_first_after;
        let mut every = tokio::time::interval_at(
            first,
            self.tunables.sweep_interval.max(Duration::from_millis(100)),
        );
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = self.shutdown.cancelled() => break,
                _ = every.tick() => {
                    if !self.sweep_soon() {
                        tracing::debug!("the previous sweep still runs; this one is not started");
                    }
                }
            }
        }
    }
}
