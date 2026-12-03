//! The thread lifecycle of phase 1 (data-model.md, Thread lifecycle):
//! `cold → waking → active`, `failed` after repeated failure, and the
//! in-process reaper tick.
//!
//! Seats for later phases, marked `Seat (phase N)` where they go: pausing to
//! `warm` and archiving to `cold` with capsules, resume and restore on wake,
//! deletion, the sweep, and the cron endpoints that run [`Core::tick`] from
//! outside (`api.rs`).

use std::time::Duration;

use chrono::Utc;
use nanode_proto::ErrorCode;
use nanode_proto::common::{AbortReason, ErrorInfo, ThreadState, ThreadStateReason};
use nanode_sandbox::{BootFile, ProviderError, SandboxRef, SandboxSpec, standard_labels};
use uuid::Uuid;

use crate::core::Core;
use crate::store::{Committed, StoreResult, ThreadRow, WakeBegin, WakeStep};
use crate::tokens::TokenKind;

/// How one wake attempt ended.
enum Attempt {
    /// The daemon was started; it connects on its own.
    Started,
    /// The provider has no capacity: the thread waits in `cold`.
    NoCapacity,
    /// The attempt failed; another may follow.
    Failed(String),
    /// The thread moved on meanwhile; nothing more to do.
    Superseded,
}

impl Core {
    /// Wake a thread in the background.
    pub fn wake_soon(&self, thread_id: Uuid, reason: ThreadStateReason) {
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.wake(thread_id, reason).await {
                tracing::warn!(%thread_id, error = %e, "wake failed");
            }
        });
    }

    /// Wake a `cold` or `failed` thread: into `waking` under the user's lock
    /// (or waiting for a slot), then create the sandbox and start the daemon.
    /// Returns when the daemon has been started, or the attempt has ended.
    pub async fn wake(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<()> {
        let deadline = self.tunables.waking_deadline;
        let provider = self.provider.name.clone();
        let size = self.config.sandbox_size.clone();
        let begin = self
            .commit(thread_id, move |store| async move {
                let begin = store
                    .begin_wake(thread_id, reason, deadline, &provider, &size)
                    .await?;
                let committed = match &begin {
                    WakeBegin::Woken(step) => step.committed.clone(),
                    WakeBegin::Waiting(c) => c.clone(),
                    _ => Committed::none(),
                };
                Ok((begin, committed))
            })
            .await?;
        match begin {
            WakeBegin::Woken(step) => self.drive(thread_id, step).await,
            WakeBegin::Waiting(_) => {
                tracing::info!(%thread_id, "thread waits for a slot");
                Ok(())
            }
            WakeBegin::Awake | WakeBegin::NotNow => Ok(()),
        }
    }

    /// Run wake attempts until one starts a daemon, the provider has no
    /// capacity, or the attempts are used up and the thread is `failed`.
    async fn drive(&self, thread_id: Uuid, mut step: WakeStep) -> StoreResult<()> {
        loop {
            let outcome = self.attempt(thread_id, &step).await?;
            match outcome {
                Attempt::Started | Attempt::Superseded => return Ok(()),
                Attempt::NoCapacity => {
                    self.destroy_sandboxes(thread_id, None).await;
                    let generation = step.generation;
                    self.commit(thread_id, move |store| async move {
                        let c = store
                            .back_to_cold(thread_id, generation, ThreadStateReason::Capacity)
                            .await?
                            .unwrap_or_default();
                        Ok(((), c))
                    })
                    .await?;
                    return Ok(());
                }
                Attempt::Failed(detail) => {
                    tracing::warn!(%thread_id, generation = step.generation, %detail, "wake attempt failed");
                    match self.next_attempt(thread_id, &step, detail).await? {
                        Some(next) => step = next,
                        None => return Ok(()),
                    }
                }
            }
        }
    }

    /// After a failed attempt at `step`: a new generation, or `failed` when
    /// the attempts are used up. `None` when there is nothing more to do.
    async fn next_attempt(
        &self,
        thread_id: Uuid,
        step: &WakeStep,
        detail: String,
    ) -> StoreResult<Option<WakeStep>> {
        if step.attempts >= self.tunables.max_wake_attempts {
            self.fail(thread_id, &["waking"], detail).await?;
            return Ok(None);
        }
        self.store
            .redrive_waking(
                thread_id,
                step.generation,
                self.tunables.waking_deadline,
                &self.provider.name,
                &self.config.sandbox_size,
            )
            .await
    }

    /// One attempt: destroy earlier generations, create, record, start the
    /// daemon.
    async fn attempt(&self, thread_id: Uuid, step: &WakeStep) -> StoreResult<Attempt> {
        self.destroy_sandboxes(thread_id, Some(step.generation)).await;
        let Some(thread) = self.store.thread(thread_id).await? else {
            return Ok(Attempt::Superseded);
        };
        if thread.state() != ThreadState::Waking || thread.generation != step.generation {
            return Ok(Attempt::Superseded);
        }
        let spec = SandboxSpec {
            key: step.key.clone(),
            image: self.config.sandbox_image.clone(),
            size: self.config.sandbox_size.clone(),
            region: None,
            labels: standard_labels(thread_id, step.generation, &step.key, &self.config.env),
        };
        let provider = self.provider.provider.clone();
        let created = self
            .with_retries(|| {
                let (provider, spec) = (provider.clone(), spec.clone());
                async move { provider.create(&spec).await }
            })
            .await;
        let sandbox = match created {
            Ok(sandbox) => sandbox,
            Err(ProviderError::Capacity) => {
                // Nothing was made: the row need not wait for a label search.
                self.store.sandbox_destroyed(step.sandbox_id).await?;
                return Ok(Attempt::NoCapacity);
            }
            Err(e) => return Ok(Attempt::Failed(format!("create: {e}"))),
        };
        self.store
            .sandbox_created(step.sandbox_id, &self.provider.name, &sandbox.id)
            .await?;
        // A re-drive may have started meanwhile. It may have looked for this
        // machine before it existed, so destroy it here.
        if self.store.thread(thread_id).await?.map(|t| t.generation) != Some(step.generation) {
            tracing::info!(%thread_id, generation = step.generation, "wake superseded; destroying its machine");
            let destroyed = self
                .with_retries(|| {
                    let (provider, sandbox) = (provider.clone(), sandbox.clone());
                    async move { provider.destroy(&sandbox).await }
                })
                .await;
            match destroyed {
                Ok(()) | Err(ProviderError::NotFound) => {
                    self.store.sandbox_destroyed(step.sandbox_id).await?
                }
                Err(e) => tracing::warn!(%thread_id, error = %e, "destroying a superseded machine failed"),
            }
            return Ok(Attempt::Superseded);
        }
        let (boot_token, claims) = self.signer.mint(
            TokenKind::Boot,
            thread_id,
            thread.user_id,
            step.generation,
            Utc::now(),
        );
        self.store.sandbox_boot_token(step.sandbox_id, claims.jti).await?;
        let boot = BootFile {
            control_url: self.config.public_base_url.clone(),
            boot_token,
            thread_id,
        };
        let started = self
            .with_retries(|| {
                let (provider, sandbox, boot) = (provider.clone(), sandbox.clone(), boot.clone());
                async move { provider.start_daemon(&sandbox, &boot).await }
            })
            .await;
        match started {
            Ok(()) => {
                tracing::info!(%thread_id, generation = step.generation, "daemon started");
                Ok(Attempt::Started)
            }
            Err(ProviderError::Capacity) => Ok(Attempt::NoCapacity),
            Err(e) => Ok(Attempt::Failed(format!("start_daemon: {e}"))),
        }
    }

    /// Call the provider, retrying `Transient` with exponential backoff
    /// (at least what the vendor asked for).
    async fn with_retries<T, F, Fut>(&self, mut call: F) -> Result<T, ProviderError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, ProviderError>>,
    {
        let mut backoff = self.tunables.provider_backoff;
        let mut tries = 0;
        loop {
            match call().await {
                Err(ProviderError::Transient { retry_after }) if tries < self.tunables.provider_retries => {
                    tries += 1;
                    let wait = retry_after.map_or(backoff, |r| r.max(backoff));
                    tokio::select! {
                        () = tokio::time::sleep(wait) => {}
                        () = self.shutdown.cancelled() => return Err(ProviderError::Transient { retry_after }),
                    }
                    backoff = backoff.saturating_mul(2);
                }
                other => return other,
            }
        }
    }

    /// Destroy the thread's live sandboxes: all of them, or those of
    /// generations older than `below`. Failures are logged and left for the
    /// sweep (a later phase).
    pub async fn destroy_sandboxes(&self, thread_id: Uuid, below: Option<i64>) {
        let rows = match self.store.live_sandboxes(thread_id).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(%thread_id, error = %e, "listing sandboxes failed");
                return;
            }
        };
        for row in rows {
            if below.is_some_and(|b| row.generation >= b) {
                continue;
            }
            let provider = self.provider.provider.clone();
            let refs = if row.provider_ref.is_empty() {
                // The create may have succeeded without us learning the id.
                let labels = std::collections::BTreeMap::from([(
                    nanode_sandbox::LABEL_KEY.to_owned(),
                    row.key.clone(),
                )]);
                match provider.list(&labels).await {
                    // Nothing yet, but a create may still be in flight: the
                    // row stays live, and the next pass looks again.
                    Ok(found) if found.is_empty() => continue,
                    Ok(found) => found.into_iter().map(|i| i.sandbox).collect(),
                    Err(e) => {
                        tracing::warn!(%thread_id, error = %e, "listing machines failed");
                        continue;
                    }
                }
            } else {
                vec![SandboxRef {
                    provider: row.provider.clone(),
                    id: row.provider_ref.clone(),
                }]
            };
            let mut ok = true;
            for sandbox in refs {
                match self
                    .with_retries(|| {
                        let (provider, sandbox) = (provider.clone(), sandbox.clone());
                        async move { provider.destroy(&sandbox).await }
                    })
                    .await
                {
                    Ok(()) | Err(ProviderError::NotFound) => {}
                    Err(e) => {
                        ok = false;
                        tracing::warn!(%thread_id, generation = row.generation, error = %e, "destroy failed");
                    }
                }
            }
            if ok && let Err(e) = self.store.sandbox_destroyed(row.id).await {
                tracing::warn!(%thread_id, error = %e, "recording a destroyed sandbox failed");
            }
        }
    }

    /// Close the open turn `turn_id` with `code` on the daemon's behalf.
    pub async fn close_turn(
        &self,
        thread_id: Uuid,
        turn_id: Uuid,
        code: ErrorCode,
        message: &str,
    ) -> StoreResult<()> {
        let error = ErrorInfo::new(code, message);
        self.commit(thread_id, move |store| async move {
            let c = store
                .close_turn(thread_id, turn_id, error)
                .await?
                .unwrap_or_default();
            Ok(((), c))
        })
        .await
    }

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
            self.hub
                .close_daemon(thread_id, nanode_proto::daemon::close::STALE_GENERATION);
            self.destroy_sandboxes(thread_id, None).await;
        }
        Ok(moved)
    }

    /// The daemon of an `active` thread is lost: close its turn and, in
    /// phase 1 (no capsules to restore from), fail the thread. Seat
    /// (phase 3): re-drive through `waking` and restore instead.
    pub async fn daemon_lost(&self, thread_id: Uuid) -> StoreResult<()> {
        self.fail(thread_id, &["active", "waking"], "daemon lost".to_owned())
            .await
            .map(|_| ())
    }

    /// One reaper pass (data-model.md, The reaper), phase 1 steps. Safe to
    /// run concurrently with itself and with everything else.
    pub async fn tick(&self) -> StoreResult<()> {
        // 1. Cold threads with inputs waiting (and threads waiting for a
        //    slot, step 8, which are cold too): wake, longest waiting first.
        for thread in self.store.threads_to_wake().await? {
            let reason = if thread.waiting_for_slot_at.is_some() {
                ThreadStateReason::Capacity
            } else {
                ThreadStateReason::PendingInput
            };
            if let Err(e) = self.wake(thread.id, reason).await {
                tracing::warn!(thread_id = %thread.id, error = %e, "wake from tick failed");
            }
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
            self.daemon_lost(thread.id).await?;
        }
        // 4, 5. Seat (phase 3): pause idle `active` threads, archive `warm`.
        // 6. `waking` past its deadline: another attempt, or `failed`.
        for thread in self.store.overdue_waking().await? {
            self.redrive(&thread).await?;
        }
        // 7. Seat (phase 3): carry deletions on.
        self.prune_locks();
        Ok(())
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
                self.daemon_lost(thread.id).await?;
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

    /// A `waking` thread past its deadline: another generation, or `failed`
    /// when the attempts are used up.
    async fn redrive(&self, thread: &ThreadRow) -> StoreResult<()> {
        let step = WakeStep {
            committed: Committed::none(),
            generation: thread.generation,
            sandbox_id: Uuid::nil(),
            key: String::new(),
            attempts: thread.wake_attempts,
        };
        let detail = "the daemon did not connect in time".to_owned();
        if let Some(next) = self.next_attempt(thread.id, &step, detail).await? {
            // A daemon of the old generation that connected but never got
            // its harness running holds a stale token now.
            self.hub
                .close_daemon(thread.id, nanode_proto::daemon::close::STALE_GENERATION);
            let core = self.clone();
            let thread_id = thread.id;
            tokio::spawn(async move {
                if let Err(e) = core.drive(thread_id, next).await {
                    tracing::warn!(%thread_id, error = %e, "re-drive failed");
                }
            });
        }
        Ok(())
    }

    /// Run [`Core::tick`] every `tick_interval`, and forward coalesced
    /// deltas every `delta_flush_interval`, until shutdown.
    pub fn spawn_background(&self) -> tokio::task::JoinHandle<()> {
        let core = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(core.config.tick_interval.max(Duration::from_millis(100)));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut flush = tokio::time::interval(core.tunables.delta_flush_interval);
            flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut running: Option<tokio::task::JoinHandle<()>> = None;
            loop {
                tokio::select! {
                    () = core.shutdown.cancelled() => break,
                    _ = flush.tick() => core.hub.flush_deltas(),
                    _ = tick.tick() => {
                        if running.as_ref().is_some_and(|h| !h.is_finished()) {
                            continue;
                        }
                        let c = core.clone();
                        running = Some(tokio::spawn(async move {
                            if let Err(e) = c.tick().await {
                                tracing::warn!(error = %e, "tick failed");
                            }
                        }));
                    }
                }
            }
        })
    }
}
