//! The thread lifecycle (data-model.md, Thread lifecycle): waking (fresh,
//! restoring a capsule, or resuming a paused machine), pausing to `warm`,
//! archiving to `cold`, re-driving a thread whose daemon is lost, deleting,
//! and the reaper's tick and sweep.
//!
//! Every move is a compare-and-swap in the store; what a driver read before
//! an `await` is read again before it acts. A driver that dies between two
//! steps leaves the thread past its deadline, and the tick drives it again
//! from the step the database says it is at.
//!
//! The cap and the queue: a thread starts holding a slot only through the
//! store's gate ([`crate::store::Store::begin_wake`]), from [`Core::wake`]
//! or [`Core::promote`]. A thread holds a slot while it is `waking`,
//! `active` or `pausing`, or while a machine of it may be running. Every
//! step that gives a slot back (a move out of those states once the machine
//! is paused or gone, and each destroy of a machine whose thread is in none
//! of them) and a raised `max_active_threads` call [`Core::slot_freed`],
//! which starts the queue at once, coalesced ([`Promotions`]); the tick's
//! last step and the sweep do the same for any start that was missed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use chrono::Utc;
use nanode_proto::ErrorCode;
use nanode_proto::common::{AbortReason, ErrorInfo, ThreadState, ThreadStateReason};
use nanode_proto::daemon::{
    Abort, CapsuleWrite, CapsuleWriteReason, CapsuleWriteResult, ControlCall, Response, Shutdown, close,
};
use nanode_sandbox::{
    BootFile, LABEL_ENV, LABEL_KEY, LABEL_NANODE, ProviderError, SandboxRef, SandboxSpec, standard_labels,
};
use serde::Serialize;
use uuid::Uuid;

use crate::capsule::{CapsuleThread, VerifyOutcome};
use crate::core::Core;
use crate::hub::DaemonCmd;
use crate::store::{
    CapacityTimes, CapacityWait, Committed, DueThreads, Move, PauseAsk, PauseRule, RestoreFailed,
    ResumeRetry, StoreResult, ThreadRow, WaitWhy, WakeBegin, WakeStep, WakeWay,
};
use crate::tokens::TokenKind;

/// The close code that tells a daemon its machine is being paused.
const GOING_AWAY: u16 = 1001;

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

/// What one sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SweepReport {
    /// Machines destroyed.
    pub machines_destroyed: u64,
    /// `sandboxes` rows whose create never reached the provider, cleared.
    pub rows_cleared: u64,
    /// Capsule blobs deleted.
    pub blobs_deleted: u64,
    /// Expired `daemon_requests` rows deleted.
    pub rows_expired: u64,
    /// Stored artifacts past `expires_at` whose bytes were deleted.
    pub artifacts_expired: u64,
    /// Artifacts begun and never committed, deleted with their bytes.
    pub artifacts_abandoned: u64,
}

impl Core {
    /// How many background queue starts ([`Core::slot_freed`]) have run to
    /// the end, for tests that must know a start asked for has finished.
    pub fn queue_starts_finished(&self) -> u64 {
        self.promotions.finished.load(std::sync::atomic::Ordering::SeqCst)
    }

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
    async fn begin(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<WakeBegin> {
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

    /// A thread of `user_id` gave its machines up for good (archived or
    /// deleted): the provider has room again, so threads waiting out a
    /// `Capacity` backoff are tried now, and the user's slot goes to the
    /// queue.
    async fn machine_given_up(&self, user_id: Uuid) {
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

    fn drive_soon(&self, thread_id: Uuid, step: WakeStep) {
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

    /// Call the provider, retrying `Transient` with exponential backoff
    /// (at least what the vendor asked for).
    pub(crate) async fn with_retries<T, F, Fut>(&self, mut call: F) -> Result<T, ProviderError>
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

    /// Destroy one machine; `true` when it is gone.
    async fn destroy_machine(&self, sandbox: &SandboxRef) -> bool {
        let provider = self.provider.provider.clone();
        match self
            .with_retries(|| {
                let (provider, sandbox) = (provider.clone(), sandbox.clone());
                async move { provider.destroy(&sandbox).await }
            })
            .await
        {
            Ok(()) | Err(ProviderError::NotFound) => true,
            Err(e) => {
                tracing::warn!(machine = %sandbox.id, error = %e, "destroy failed");
                false
            }
        }
    }

    /// The machines carrying a sandbox key, for a row whose `create` never
    /// returned.
    async fn machines_by_key(&self, key: &str) -> Option<Vec<SandboxRef>> {
        let labels = BTreeMap::from([(LABEL_KEY.to_owned(), key.to_owned())]);
        match self.provider.provider.list(&labels).await {
            Ok(found) => Some(found.into_iter().map(|i| i.sandbox).collect()),
            Err(e) => {
                tracing::warn!(%key, error = %e, "listing machines failed");
                None
            }
        }
    }

    /// Destroy the thread's live sandboxes: all of them, or those of
    /// generations older than `below`. A row whose `create` never returned
    /// is looked up by its key; when nothing carries it yet the row stays
    /// live (the create may still be in flight, and a superseded attempt
    /// destroys its own machine); the sweep clears it once it is older than
    /// the waking deadline. Failures are logged and left for the next pass.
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
            let refs = if row.provider_ref.is_empty() {
                match self.machines_by_key(&row.key).await {
                    Some(found) if found.is_empty() => continue,
                    Some(found) => found,
                    None => continue,
                }
            } else {
                vec![SandboxRef {
                    provider: row.provider.clone(),
                    id: row.provider_ref.clone(),
                }]
            };
            let mut ok = true;
            for sandbox in refs {
                ok &= self.destroy_machine(&sandbox).await;
            }
            if ok && let Err(e) = self.store.sandbox_destroyed(row.id).await {
                tracing::warn!(%thread_id, error = %e, "recording a destroyed sandbox failed");
            }
        }
    }

    /// Whether a machine the provider confirmed is still recorded live. A
    /// row whose create never returned does not count: the sweep clears it,
    /// and destroys any machine that carries its key.
    async fn machines_left(&self, thread_id: Uuid) -> StoreResult<bool> {
        Ok(self
            .store
            .live_sandboxes(thread_id)
            .await?
            .iter()
            .any(|r| !r.provider_ref.is_empty()))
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

    /// Make `m` for the thread (at `generation`, when given) and publish
    /// it. `true` when the thread moved.
    async fn move_thread(
        &self,
        thread_id: Uuid,
        generation: Option<i64>,
        m: Move<'static>,
    ) -> StoreResult<bool> {
        self.commit(thread_id, move |store| async move {
            let c = store.transition(thread_id, generation, &m).await?;
            Ok((c.is_some(), c.unwrap_or_default()))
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
    async fn give_up_inputs(&self, thread: &ThreadRow) -> StoreResult<()> {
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

    /// After a move into `warm` or `cold`: wake the thread if inputs came
    /// meanwhile (data-model.md, Rules: no stranded messages).
    async fn no_stranded(&self, thread_id: Uuid) -> StoreResult<()> {
        if let Some(t) = self.store.thread(thread_id).await?
            && t.has_pending_inputs()
            && matches!(t.state(), ThreadState::Warm | ThreadState::Cold)
        {
            self.wake_soon(thread_id, ThreadStateReason::PendingInput);
        }
        Ok(())
    }

    /// Close the thread's daemon connection if it holds `generation`.
    fn close_daemon_of(&self, thread_id: Uuid, generation: i64, code: u16) {
        if self
            .hub
            .daemon(thread_id)
            .is_some_and(|l| l.generation == generation)
        {
            self.hub.close_daemon(thread_id, code);
        }
    }

    /// Send a control-plane request to the thread's daemon and wait up to
    /// `timeout` for the answer. `None` when no daemon of `generation` is
    /// connected, it went away, or it did not answer in time.
    pub(crate) async fn ask_daemon(
        &self,
        thread_id: Uuid,
        generation: i64,
        call: ControlCall,
        timeout: Duration,
    ) -> Option<Response> {
        if self
            .hub
            .daemon(thread_id)
            .is_none_or(|l| l.generation != generation)
        {
            return None;
        }
        let (reply, answer) = tokio::sync::oneshot::channel();
        if !self.hub.to_daemon(thread_id, DaemonCmd::Request { call, reply }) {
            return None;
        }
        tokio::select! {
            r = tokio::time::timeout(timeout, answer) => r.ok().and_then(Result::ok),
            () = self.shutdown.cancelled() => None,
        }
    }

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
    fn pause_rule(&self) -> PauseRule {
        PauseRule {
            max_sandboxes: self.config.max_sandboxes,
            fair_share_grace: self.tunables.fair_share_grace,
            waking_deadline: self.tunables.waking_deadline,
        }
    }

    /// [`Core::pause`] as `ask` allows; for [`PauseAsk::GivenUp`] the pause
    /// ends the thread `failed` (see [`Core::give_up_inputs`]).
    async fn pause_with(&self, thread_id: Uuid, ask: PauseAsk) -> StoreResult<()> {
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
    async fn drive_pause(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<()> {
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

    fn make_room_soon(&self, user_id: Uuid) {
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
    async fn drive_archive(&self, thread_id: Uuid, reason: ThreadStateReason) -> StoreResult<()> {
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

    /// `DELETE /v1/threads/{id}`: move the thread to `deleting` and carry
    /// the deletion on in the background. `false` when it was already
    /// `deleting` or gone.
    pub async fn delete_thread(&self, thread_id: Uuid) -> StoreResult<bool> {
        let deadline = self.tunables.archiving_deadline;
        let moved = self
            .commit(thread_id, move |store| async move {
                let c = store.begin_delete(thread_id, deadline).await?;
                Ok((c.is_some(), c.unwrap_or_default()))
            })
            .await?;
        if moved {
            self.delete_soon(thread_id);
        }
        Ok(moved)
    }

    pub(crate) fn delete_soon(&self, thread_id: Uuid) {
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.carry_delete(thread_id).await {
                tracing::warn!(%thread_id, error = %e, "deletion failed; the reaper carries it on");
            }
        });
    }

    /// The steps of "Deleting", each safe to repeat: destroy every machine,
    /// delete the thread's objects, delete its rows (usage kept with a null
    /// thread), and tell its owner's sockets.
    pub async fn carry_delete(&self, thread_id: Uuid) -> StoreResult<()> {
        let Some(thread) = self.store.thread(thread_id).await? else {
            return Ok(());
        };
        if thread.state() != ThreadState::Deleting {
            return Ok(());
        }
        if let Some(link) = self.hub.daemon(thread_id) {
            let call = ControlCall::Shutdown(Shutdown {
                reason: "deleted".to_owned(),
            });
            let _ = self
                .ask_daemon(thread_id, link.generation, call, self.tunables.shutdown_wait)
                .await;
            self.hub.close_daemon(thread_id, close::STALE_GENERATION);
        }
        // 1. Machines. Then the slot (if the thread held one) goes to the
        //    queue, so the next machine never runs beside this one.
        self.destroy_sandboxes(thread_id, None).await;
        if self.machines_left(thread_id).await? {
            tracing::warn!(%thread_id, "a machine is still there; deleting again later");
            return Ok(());
        }
        self.machine_given_up(thread.user_id).await;
        // 2. Objects in storage: artifacts, then capsules (whose deletion
        //    writes the storage meter's last row for the thread).
        if let Err(e) = crate::artifacts::delete_all(self, thread.user_id, thread_id).await {
            tracing::warn!(%thread_id, error = %e, "deleting the thread's artifacts failed; trying later");
            return Ok(());
        }
        let ct = CapsuleThread {
            thread_id,
            user_id: thread.user_id,
            generation: thread.generation,
        };
        if let Err(e) = self.capsules.delete_all(ct).await {
            tracing::warn!(%thread_id, error = %e, "deleting the thread's objects failed; trying later");
            return Ok(());
        }
        // 3, 4. Rows, then the patch.
        if let Some(deleted) = self.store.delete_thread_row(thread_id).await? {
            let user_id = deleted.user_id;
            tracing::info!(%thread_id, children = deleted.children.len(), "thread deleted");
            self.hub.thread_deleted(thread_id, user_id, deleted.rev);
            // The threads started from it lost their `parent_thread_id`.
            for child in &deleted.children {
                self.hub.thread_patch(child);
            }
            // The account's deletion goes on once its last thread is gone,
            // without waiting for the reaper.
            if self.store.account_deleting(user_id).await? {
                crate::account::carry_soon(self, user_id);
            }
        }
        Ok(())
    }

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

    /// Start a sweep in the background, unless one runs in this process
    /// (data-model.md, The reaper: a second asked for meanwhile is not
    /// started). `false` when one was running. The service's timer and
    /// `POST /internal/cron/sweep` both start it this way, so neither a
    /// request's time limit nor a caller that hangs up cuts it short.
    pub fn sweep_soon(&self) -> bool {
        let Ok(held) = self.sweeping.clone().try_lock_owned() else {
            return false;
        };
        let core = self.clone();
        tokio::spawn(async move {
            match core.sweep_held().await {
                Ok(report) => tracing::info!(?report, "sweep done"),
                Err(e) => tracing::warn!(error = %e, "sweep failed"),
            }
            drop(held);
        });
        true
    }

    /// One sweep now, unless one runs in this process: `None` then.
    pub async fn sweep(&self) -> StoreResult<Option<SweepReport>> {
        let Ok(_held) = self.sweeping.try_lock() else {
            return Ok(None);
        };
        self.sweep_held().await.map(Some)
    }

    /// The sweep (data-model.md, The reaper), with [`CoreInner::sweeping`]
    /// held: destroy machines carrying Nanode's label (for this
    /// environment) that the database does not know, believes destroyed,
    /// holds for an older generation, or whose thread should have none;
    /// skip any younger than the waking deadline. Then clear rows whose
    /// create never reached the provider, unreferenced capsule blobs, and
    /// expired rows.
    async fn sweep_held(&self) -> StoreResult<SweepReport> {
        let mut report = SweepReport::default();
        let young =
            Utc::now() - chrono::Duration::from_std(self.tunables.waking_deadline).unwrap_or_default();
        let labels = BTreeMap::from([
            (LABEL_NANODE.to_owned(), "1".to_owned()),
            (LABEL_ENV.to_owned(), self.config.env.clone()),
        ]);
        let machines = match self.provider.provider.list(&labels).await {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(error = %e, "sweep: listing machines failed");
                Vec::new()
            }
        };
        for info in machines {
            let key = info.labels.get(LABEL_KEY).cloned().unwrap_or_default();
            let known = if key.is_empty() {
                None
            } else {
                self.store.sandbox_by_key(&key).await?
            };
            let created = info.created_at.or(known.as_ref().map(|(r, _, _)| r.created_at));
            if created.is_some_and(|c| c > young) {
                continue;
            }
            // A row is written before every create, so a machine with no
            // row (or whose thread is gone) was never one this database
            // waits for.
            let unwanted = match &known {
                None => true,
                Some((row, state, generation)) => {
                    // A `failed` thread's paused machine at its generation
                    // was kept on purpose: it holds unsaved work.
                    let kept = state == "failed" && row.generation == *generation && row.paused_at.is_some();
                    row.destroyed_at.is_some()
                        || row.generation < *generation
                        || matches!(state.as_str(), "cold" | "deleting")
                        || (state == "failed" && !kept)
                }
            };
            if !unwanted {
                continue;
            }
            tracing::info!(machine = %info.sandbox.id, %key, "sweep: destroying a machine");
            if self.destroy_machine(&info.sandbox).await {
                report.machines_destroyed += 1;
                if let Some((row, _, _)) = known {
                    self.store.sandbox_destroyed(row.id).await?;
                }
            }
        }
        // Rows whose create never returned (phase 1, Known gaps 7).
        for row in self
            .store
            .unconfirmed_sandboxes(self.tunables.waking_deadline)
            .await?
        {
            let Some(found) = self.machines_by_key(&row.key).await else {
                continue;
            };
            let mut ok = true;
            for sandbox in found {
                ok &= self.destroy_machine(&sandbox).await;
            }
            if ok {
                self.store.sandbox_destroyed(row.id).await?;
                report.rows_cleared += 1;
            }
        }
        match self.capsules.sweep_blobs().await {
            Ok(n) => report.blobs_deleted = n,
            Err(e) => tracing::warn!(error = %e, "sweep: deleting unreferenced blobs failed"),
        }
        let artifacts = crate::artifacts::sweep(self).await;
        report.artifacts_expired = artifacts.expired;
        report.artifacts_abandoned = artifacts.abandoned;
        report.rows_expired = self
            .store
            .delete_expired(self.tunables.daemon_request_ttl)
            .await?;
        // GitHub: old webhook deliveries and linking attempts.
        crate::webhooks::sweep(self).await;
        crate::account::sweep(self).await;
        crate::model_accounts::sweep(self).await;
        if report.machines_destroyed > 0 || report.rows_cleared > 0 {
            // Each may have held a slot.
            self.promote(None).await?;
        }
        Ok(report)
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

/// Sleep for `d`, or forever when `None`.
async fn sleep_for(d: Option<Duration>) {
    match d {
        Some(d) => tokio::time::sleep(d).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::Promotions;
    use uuid::Uuid;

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
