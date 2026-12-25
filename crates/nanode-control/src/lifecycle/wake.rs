//! Waking: through the slot gate, then a machine created or resumed, tried again
//! while attempts are left.

use chrono::Utc;
use nanode_proto::common::{ThreadState, ThreadStateReason};
use nanode_proto::daemon::close;
use nanode_sandbox::{BootFile, ProviderError, SandboxRef, SandboxSpec, standard_labels};
use uuid::Uuid;

use crate::core::Core;
use crate::store::{
    CapacityTimes, CapacityWait, Committed, ResumeRetry, StoreResult, ThreadRow, WaitWhy, WakeBegin,
    WakeStep, WakeWay,
};
use crate::tokens::TokenKind;

/// How one wake attempt ended.
enum Attempt {
    /// The daemon was started (or the machine resumed); it connects on its
    /// own.
    Started,
    /// The provider has no capacity: the thread is queued again.
    NoCapacity,
    /// The attempt failed; another may follow.
    Failed(String),
    /// Resuming a paused machine that holds work no capsule has failed:
    /// the machine is kept and the resume tried again later.
    ResumeFailed(String),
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

    /// Wake a `cold`, `warm` or `failed` thread: into `waking` through the
    /// gate (or queued), then create or resume its machine. Returns when
    /// the daemon has been started, or the attempt has ended.
    pub async fn wake(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<()> {
        match self.gate(thread_id, reason).await? {
            Some(step) => self.drive(thread_id, step).await,
            None => Ok(()),
        }
    }

    /// Wake a thread through the gate now, and make its machine in the
    /// background. A caller that answers with the thread reads it after
    /// this, so the answer says `waking` (or waiting for a slot) rather
    /// than the state it is about to leave.
    pub async fn start(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<()> {
        if let Some(step) = self.gate(thread_id, reason).await? {
            self.drive_soon(thread_id, step);
        }
        Ok(())
    }

    /// The gate, and what follows a thread it did not wake: the step to
    /// drive, or `None` when the thread is queued, already awake or not to
    /// be woken now.
    async fn gate(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<Option<WakeStep>> {
        match self.begin(thread_id, reason).await? {
            WakeBegin::Woken(step) => Ok(Some(step)),
            WakeBegin::Waiting { why, user_id, .. } => {
                tracing::info!(%thread_id, ?why, "thread waits for a slot");
                // `Behind`: a slot is free and an older thread should have
                // it. At a cap: a slot given back while this thread was being
                // queued started the queue before this thread was in it, so
                // look again now that it is. (A slot given back later starts
                // the queue after this commit, and finds it.)
                if why != WaitWhy::Backoff {
                    self.slot_freed(user_id);
                }
                Ok(None)
            }
            WakeBegin::Awake | WakeBegin::NotNow => Ok(None),
        }
    }

    /// The gate, with what it committed published. A thread it queued
    /// pokes the reaper timer, so the queue is never left without one.
    pub(super) async fn begin(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<WakeBegin> {
        let deadline = self.tunables.waking_deadline;
        let provider = self.provider.name.clone();
        let size = self.config.sandbox_size.clone();
        let max_sandboxes = self.config.max_sandboxes;
        let begin = self
            .commit(thread_id, move |store| async move {
                let begin = store
                    .begin_wake(thread_id, reason, deadline, (&provider, &size), max_sandboxes)
                    .await?;
                let committed = match &begin {
                    WakeBegin::Woken(step) => step.committed.clone(),
                    WakeBegin::Waiting { committed, .. } => committed.clone(),
                    _ => Committed::none(),
                };
                Ok((begin, committed))
            })
            .await?;
        if matches!(begin, WakeBegin::Waiting { .. }) {
            self.poke();
        }
        Ok(begin)
    }

    pub(super) fn drive_soon(&self, thread_id: Uuid, step: WakeStep) {
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.drive(thread_id, step).await {
                tracing::warn!(%thread_id, error = %e, "re-drive failed");
            }
        });
    }

    /// Run wake attempts until one starts a daemon, the provider has no
    /// capacity, or the attempts are used up and the thread is `failed`.
    async fn drive(&self, thread_id: Uuid, mut step: WakeStep) -> StoreResult<()> {
        loop {
            let outcome = match step.way {
                WakeWay::Fresh => self.attempt(thread_id, &step).await?,
                WakeWay::Resume => self.resume_attempt(thread_id, &step).await?,
            };
            match outcome {
                Attempt::Started | Attempt::Superseded => return Ok(()),
                Attempt::NoCapacity => {
                    if step.way == WakeWay::Fresh {
                        self.destroy_sandboxes(thread_id, None).await;
                    }
                    return self.no_capacity(thread_id, &step).await;
                }
                Attempt::ResumeFailed(detail) => {
                    tracing::warn!(%thread_id, generation = step.generation, %detail, "resume failed; the machine is kept");
                    return self.resume_failed(thread_id, &step, detail).await;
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

    /// After a failed attempt at `step`: a new generation (restoring the
    /// latest capsule), or `failed` when the attempts are used up. `None`
    /// when there is nothing more to do.
    pub(super) async fn next_attempt(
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

    /// The provider had no machine for `step`: the thread is queued again
    /// with its backoff (a paused machine is kept), or, when a user's input
    /// has waited through `capacity_wait` of such answers, `failed`, still
    /// keeping any paused machine: destroying it would free nothing the
    /// thread needs. The slot it gave back is not offered to the queue now:
    /// the provider has just said it has no machine. The reaper timer is
    /// poked, so the backoff's end is never missed. While it waits, one of
    /// the user's paused threads may give its machine up for it
    /// ([`Core::make_room`]).
    async fn no_capacity(&self, thread_id: Uuid, step: &WakeStep) -> StoreResult<()> {
        let (generation, way) = (step.generation, step.way);
        let times = CapacityTimes {
            backoff: self.tunables.capacity_backoff,
            backoff_max: self.tunables.capacity_backoff_max,
            wait: self.tunables.capacity_wait,
        };
        let wait = self
            .commit(thread_id, move |store| async move {
                let wait = store.capacity_wait(thread_id, generation, way, times).await?;
                let c = match &wait {
                    Some(CapacityWait::Waiting(c) | CapacityWait::Failed(c)) => (**c).clone(),
                    None => Committed::none(),
                };
                Ok((wait, c))
            })
            .await?;
        match wait {
            Some(CapacityWait::Waiting(c)) => {
                tracing::info!(%thread_id, generation, "the provider has no machine free; the thread waits");
                self.poke();
                if let Some(t) = &c.thread {
                    self.make_room_soon(t.user_id);
                }
            }
            Some(CapacityWait::Failed(c)) => {
                tracing::warn!(%thread_id, generation, "the provider had no machine free for too long; thread failed");
                self.hub.close_daemon(thread_id, close::STALE_GENERATION);
                if way == WakeWay::Resume {
                    // Older generations go; the paused machine stays.
                    self.destroy_sandboxes(thread_id, Some(generation)).await;
                }
                if let Some(t) = &c.thread {
                    self.slot_freed(t.user_id);
                }
            }
            None => {}
        }
        Ok(())
    }

    /// A resume failed on a machine that holds work no capsule has: back to
    /// `warm` to try again later, or, once the attempts are used up,
    /// `failed` with the machine kept (data-model.md, Rules).
    async fn resume_failed(&self, thread_id: Uuid, step: &WakeStep, detail: String) -> StoreResult<()> {
        let (generation, max, backoff) = (
            step.generation,
            self.tunables.max_wake_attempts,
            self.tunables.resume_retry_backoff,
        );
        let why = detail.clone();
        let retry = self
            .commit(thread_id, move |store| async move {
                let retry = store
                    .resume_failed(thread_id, generation, max, backoff, why)
                    .await?;
                let c = match &retry {
                    Some(ResumeRetry::Later(c)) => (**c).clone(),
                    _ => Committed::none(),
                };
                Ok((retry, c))
            })
            .await?;
        match retry {
            Some(ResumeRetry::Later(c)) => {
                if let Some(t) = &c.thread {
                    self.slot_freed(t.user_id);
                }
                Ok(())
            }
            Some(ResumeRetry::Exhausted) => self.fail_keeping_machine(thread_id, generation, detail).await,
            None => Ok(()),
        }
    }

    /// `waking` at `generation` → `failed`, keeping the paused machine of
    /// that generation, which holds work no capsule has; older ones are
    /// destroyed. The thread holds no slot afterwards: its machine is not
    /// running.
    async fn fail_keeping_machine(
        &self,
        thread_id: Uuid,
        generation: i64,
        detail: String,
    ) -> StoreResult<()> {
        let failed = self
            .commit(thread_id, move |store| async move {
                let c = store.fail_keeping_machine(thread_id, generation, detail).await?;
                Ok((c.clone(), c.unwrap_or_default()))
            })
            .await?;
        if let Some(c) = failed {
            tracing::warn!(%thread_id, "thread failed; its paused machine is kept");
            self.destroy_sandboxes(thread_id, Some(generation)).await;
            if let Some(t) = &c.thread {
                self.slot_freed(t.user_id);
            }
        }
        Ok(())
    }

    /// A boot file with a fresh boot token for `step`'s machine; the token is
    /// recorded first, so the previous one is refused from now on.
    async fn boot_file(&self, thread: &ThreadRow, step: &WakeStep) -> StoreResult<BootFile> {
        let (boot_token, claims) = self.signer.mint(
            TokenKind::Boot,
            thread.id,
            thread.user_id,
            step.generation,
            Utc::now(),
        );
        self.store.sandbox_boot_token(step.sandbox_id, claims.jti).await?;
        Ok(BootFile {
            control_url: self.config.public_base_url.clone(),
            boot_token,
            thread_id: thread.id,
        })
    }

    /// The thread as it is now, if it is still `waking` at `step`'s
    /// generation.
    async fn still_waking(&self, thread_id: Uuid, step: &WakeStep) -> StoreResult<Option<ThreadRow>> {
        Ok(self
            .store
            .thread(thread_id)
            .await?
            .filter(|t| t.state() == ThreadState::Waking && t.generation == step.generation))
    }

    /// One fresh attempt: destroy earlier generations, create, record,
    /// start the daemon. The daemon restores `threads.restore_n` when the
    /// `welcome` carries it.
    async fn attempt(&self, thread_id: Uuid, step: &WakeStep) -> StoreResult<Attempt> {
        self.destroy_sandboxes(thread_id, Some(step.generation)).await;
        let Some(thread) = self.still_waking(thread_id, step).await? else {
            return Ok(Attempt::Superseded);
        };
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
            Err(e) => {
                // The create returned, so anything it made already carries
                // the key: clear the row now rather than let it count as a
                // possible machine (and a slot) until the sweep.
                if let Some(found) = self.machines_by_key(&step.key).await {
                    let mut ok = true;
                    for sandbox in found {
                        ok &= self.destroy_machine(&sandbox).await;
                    }
                    if ok {
                        self.store.sandbox_destroyed(step.sandbox_id).await?;
                    }
                }
                return Ok(Attempt::Failed(format!("create: {e}")));
            }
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
                    self.store.sandbox_destroyed(step.sandbox_id).await?;
                    // The machine held a slot while it ran.
                    self.slot_freed(thread.user_id);
                }
                Err(e) => tracing::warn!(%thread_id, error = %e, "destroying a superseded machine failed"),
            }
            return Ok(Attempt::Superseded);
        }
        let boot = self.boot_file(&thread, step).await?;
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

    /// Resume the paused machine of `step`'s generation with a fresh boot
    /// file. The daemon reconnects by itself (data-model.md, Rules: waking
    /// prefers the cheapest path). A machine that is gone, or any failure
    /// when the thread's capsule is fresh, leads to a new generation that
    /// restores the capsule. Any other failure while the machine holds work
    /// no capsule has ([`ThreadRow::holds_unsaved_work`]) keeps the machine,
    /// which holds the only copy of that work.
    async fn resume_attempt(&self, thread_id: Uuid, step: &WakeStep) -> StoreResult<Attempt> {
        let Some(thread) = self.still_waking(thread_id, step).await? else {
            return Ok(Attempt::Superseded);
        };
        let row = self
            .store
            .sandbox_by_id(step.sandbox_id)
            .await?
            .filter(|r| r.destroyed_at.is_none() && !r.provider_ref.is_empty());
        let Some(row) = row else {
            return Ok(Attempt::Failed("resume: the paused machine is gone".to_owned()));
        };
        if row.paused_at.is_none() {
            // Never paused (the provider cannot pause): the machine runs,
            // and its daemon reconnects by itself now that the thread is
            // `waking` again.
            tracing::info!(%thread_id, generation = step.generation, "machine still running; waiting for its daemon");
            return Ok(Attempt::Started);
        }
        let sandbox = SandboxRef {
            provider: row.provider.clone(),
            id: row.provider_ref.clone(),
        };
        let boot = self.boot_file(&thread, step).await?;
        let provider = self.provider.provider.clone();
        let resumed = self
            .with_retries(|| {
                let (provider, sandbox, boot) = (provider.clone(), sandbox.clone(), boot.clone());
                async move { provider.resume(&sandbox, &boot).await }
            })
            .await;
        match resumed {
            Ok(how) => {
                self.store.sandbox_resumed(row.id).await?;
                tracing::info!(%thread_id, generation = step.generation, ?how, "machine resumed");
                Ok(Attempt::Started)
            }
            Err(ProviderError::NotFound) => {
                self.store.sandbox_destroyed(row.id).await?;
                Ok(Attempt::Failed("resume: the paused machine is gone".to_owned()))
            }
            // The machine stays paused; the thread waits for the provider.
            Err(ProviderError::Capacity) => Ok(Attempt::NoCapacity),
            Err(e) if thread.holds_unsaved_work() => Ok(Attempt::ResumeFailed(format!("resume: {e}"))),
            Err(e) => Ok(Attempt::Failed(format!("resume: {e}"))),
        }
    }
}
