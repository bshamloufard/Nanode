//! The state every part of the service shares, and the one way events reach
//! sockets: [`Core::commit`].

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nanode_proto::daemon::GitUser;
use nanode_sandbox::SandboxProvider;
use uuid::Uuid;

use crate::auth::Verifier;
use crate::config::Config;
use crate::hub::Hub;
use crate::model_proxy::InFlight;
use crate::seams::GitHubApi;
use crate::store::{Committed, Store, StoreError, StoreResult};
use crate::tokens::TokenSigner;

/// Timings and limits that the contracts fix but tests need to shorten.
/// [`Tunables::default`] is what the contracts say.
#[derive(Debug, Clone)]
pub struct Tunables {
    /// How long a thread may stay `waking` (data-model.md: 10 minutes).
    pub waking_deadline: Duration,
    /// Wake attempts (generations) before the thread is `failed`. Also the
    /// resume attempts of a paused machine that holds unsaved work.
    pub max_wake_attempts: i32,
    /// After a resume of a paused machine holding unsaved work fails, the
    /// next is tried this long later, doubling each time (one minute).
    pub resume_retry_backoff: Duration,
    /// Provider calls retried on `Transient`, per step.
    pub provider_retries: u32,
    /// First backoff between provider retries; doubles each time.
    pub provider_backoff: Duration,
    /// A daemon socket closed this long while `active` is lost (120 s).
    pub daemon_lost_after: Duration,
    /// How long a new daemon connection has to send `hello`.
    pub hello_timeout: Duration,
    /// Server pings on the client socket (20 s; two missed close it).
    pub client_ping_interval: Duration,
    /// Pings on the daemon socket (15 s; two missed close it).
    pub daemon_ping_interval: Duration,
    /// Frames a client socket may have queued before it is closed with 4408.
    pub client_queue: usize,
    /// The least time between two flushes of coalesced deltas and thread
    /// patches (about 50 ms).
    pub delta_flush_interval: Duration,
    /// Fresh proxy and git tokens are sent this long after the last ones:
    /// when a third of their 15 minutes is left (daemon-protocol.md), so
    /// 10 minutes.
    pub token_refresh_interval: Duration,
    /// How long `turn.completed` waits for model calls in flight (5 s).
    pub usage_wait: Duration,
    /// A turn with nothing from the daemon for this long is aborted (15 min).
    pub turn_idle_limit: Duration,
    /// A turn still open this long after its abort was sent means the
    /// daemon is lost (60 s).
    pub abort_grace: Duration,
    /// Daemon events per second, averaged over [`Tunables::rate_window`].
    pub event_rate: u32,
    /// Daemon requests per second, averaged over the same window.
    pub request_rate: u32,
    /// Delta bytes per second from one daemon connection, averaged over the
    /// same window (1 MiB). Each delta counts its frame, at least
    /// [`crate::daemon_ws::DELTA_MIN_BYTES`], and the held text the hub
    /// walked for it.
    pub delta_byte_rate: u32,
    /// The averaging window of the rates (10 s).
    pub rate_window: Duration,
    /// Create the `auth.users` row on first sight of a user. Only for a
    /// plain Postgres without Supabase Auth (tests, local runs); never on
    /// Supabase.
    pub create_auth_users: bool,
    /// The identity the agent commits as (`welcome.config.git_user`).
    pub git_user: GitUser,
    /// Capsule sizes and lifetimes.
    pub capsule: crate::capsule::CapsuleLimits,
    /// How long a thread may stay `pausing` (10 minutes).
    pub pausing_deadline: Duration,
    /// How long a thread may stay `archiving` (30 minutes). Also how long
    /// one pass of a deletion has before the reaper takes it on again.
    pub archiving_deadline: Duration,
    /// How long `capsule.write` may take (300 s).
    pub capsule_write_timeout: Duration,
    /// How long `shutdown` is waited for before a deleted thread's machine
    /// is destroyed anyway.
    pub shutdown_wait: Duration,
    /// The least `idle_to_warm_secs` a user may set (60).
    pub min_idle_to_warm_secs: u64,
    /// The least `warm_to_cold_secs` a user may set (3600).
    pub min_warm_to_cold_secs: u64,
    /// How long a daemon request's stored answer is kept (24 hours).
    pub daemon_request_ttl: Duration,
    /// The first wait after a provider says it has no room (15 s). Doubles
    /// each time, up to [`Tunables::capacity_backoff_max`].
    pub capacity_backoff: Duration,
    /// The longest wait between two tries at a full provider (5 minutes).
    pub capacity_backoff_max: Duration,
    /// How long a wake with a user's input waiting keeps trying a full
    /// provider before the thread fails (1 hour).
    pub capacity_wait: Duration,
    /// Under the service-wide cap, how long a thread must have been idle
    /// before it is paused early to give its slot to a waiting user (60 s).
    pub fair_share_grace: Duration,
    /// Model calls one thread may have in flight (4).
    pub model_calls_per_thread: usize,
    /// How long an input may be offered to a connected daemon, with no
    /// turn open, before the thread stops holding its machine (10 minutes).
    pub unanswered_input_limit: Duration,
    /// Stored artifacts' sizes and lifetimes.
    pub artifacts: crate::artifacts::ArtifactLimits,
    /// How long a live-view URL is good for (15 minutes; at most one hour).
    pub live_view_ttl: Duration,
    /// How long `desktop.start` and `desktop.control` are waited for (the
    /// daemon protocol's 60 seconds).
    pub desktop_timeout: Duration,
    /// Live-view requests one user may make a minute (6).
    pub live_view_requests_per_minute: usize,
    /// The one limit on a `term.open`, from the request to the daemon's
    /// answer: waking the thread, its daemon connecting, and the answer
    /// (90 seconds).
    pub terminal_open_wait: Duration,
    /// How long `fs.read` is waited for (10 seconds).
    pub workspace_timeout: Duration,
    /// How long `task.list`, `task.read` and `task.stop` are waited for
    /// (20 seconds: a stop waits for the task's processes to end, and the
    /// API's own limit is 30).
    pub task_timeout: Duration,
    /// The most threads one thread's agent may start with `thread.start`
    /// between two of its user's messages (daemon-protocol.md, Quotas: 4).
    pub thread_spawn_limit: i32,
    /// How long `git.diff` is waited for: the daemon's 60 seconds and a
    /// margin (65 seconds). Its route's HTTP limit is
    /// [`crate::app::DIFF_REQUEST_TIMEOUT`].
    pub diff_timeout: Duration,
    /// GitHub (phase 6): how long GitHub's yes to "may this user push to
    /// this repository" is kept per user and repository (5 minutes).
    pub github_access_ttl: Duration,
    /// GitHub: how long its no to the same question is kept (30 seconds),
    /// so that someone given access soon sees it.
    pub github_refusal_ttl: Duration,
    /// GitHub: `GET /v1/github/install-url` calls one user may make a
    /// minute (6).
    pub install_urls_per_minute: usize,
    /// GitHub: how long `GET /v1/github/repos` is kept per user (1 minute).
    pub github_repos_ttl: Duration,
    /// Model accounts: API keys one user may have checked a minute (10).
    pub model_key_checks_per_minute: usize,
    /// Model accounts: ChatGPT sign-ins one user may start a minute (6).
    pub chatgpt_sign_ins_per_minute: usize,
    /// GitHub: how long a webhook delivery's work may stay undone before
    /// the tick takes it up (1 minute).
    pub webhook_work_stale: Duration,
    /// The request limit (client-protocol.md, Request limit): a user's
    /// requests to the HTTP API a second, on average (20).
    pub user_requests_per_sec: u32,
    /// The most a user may make at once after a quiet spell (200).
    pub user_request_burst: u32,
    /// Requests a second from one address without a valid token (5).
    pub address_requests_per_sec: u32,
    /// The most one address may make at once without a valid token (50).
    pub address_request_burst: u32,
    /// The most addresses with a bucket of their own; past it, new
    /// addresses share one (`rate::Buckets::admit`) (100 000).
    pub address_buckets_max: usize,
    /// How long after the start the service's own timer runs the first
    /// sweep (data-model.md, The reaper: shortly after start) (1 minute).
    pub sweep_first_after: Duration,
    /// How often the service's own timer runs the sweep after that
    /// (hourly).
    pub sweep_interval: Duration,
    /// After a failed pass of an account's deletion, how long until the
    /// tick tries it again; doubled after each further failure
    /// (data-model.md, Deleting an account: a minute).
    pub account_retry_first: Duration,
    /// The longest such wait (an hour).
    pub account_retry_max: Duration,
}

impl Default for Tunables {
    fn default() -> Self {
        Self {
            waking_deadline: Duration::from_secs(600),
            max_wake_attempts: 3,
            resume_retry_backoff: Duration::from_secs(60),
            provider_retries: 5,
            provider_backoff: Duration::from_secs(1),
            daemon_lost_after: Duration::from_secs(120),
            hello_timeout: Duration::from_secs(30),
            client_ping_interval: Duration::from_secs(20),
            daemon_ping_interval: Duration::from_secs(15),
            client_queue: 4096,
            delta_flush_interval: Duration::from_millis(50),
            token_refresh_interval: Duration::from_secs(10 * 60),
            usage_wait: Duration::from_secs(5),
            turn_idle_limit: Duration::from_secs(15 * 60),
            abort_grace: Duration::from_secs(60),
            event_rate: 100,
            request_rate: 20,
            delta_byte_rate: 1024 * 1024,
            rate_window: Duration::from_secs(10),
            create_auth_users: false,
            git_user: GitUser {
                name: "Nanode agent".to_owned(),
                email: "agent@nanode.invalid".to_owned(),
            },
            capsule: crate::capsule::CapsuleLimits::default(),
            pausing_deadline: Duration::from_secs(600),
            archiving_deadline: Duration::from_secs(1800),
            capsule_write_timeout: Duration::from_secs(nanode_proto::daemon::CAPSULE_WRITE_TIMEOUT_SECS),
            shutdown_wait: Duration::from_secs(10),
            min_idle_to_warm_secs: 60,
            min_warm_to_cold_secs: 3600,
            daemon_request_ttl: Duration::from_secs(24 * 60 * 60),
            capacity_backoff: Duration::from_secs(15),
            capacity_backoff_max: Duration::from_secs(5 * 60),
            capacity_wait: Duration::from_secs(60 * 60),
            fair_share_grace: Duration::from_secs(60),
            model_calls_per_thread: 4,
            unanswered_input_limit: Duration::from_secs(10 * 60),
            artifacts: crate::artifacts::ArtifactLimits::default(),
            live_view_ttl: Duration::from_secs(15 * 60),
            desktop_timeout: Duration::from_secs(nanode_proto::daemon::REQUEST_TIMEOUT_SECS),
            live_view_requests_per_minute: 6,
            terminal_open_wait: Duration::from_secs(90),
            workspace_timeout: Duration::from_secs(10),
            diff_timeout: Duration::from_secs(nanode_proto::daemon::REQUEST_TIMEOUT_SECS + 5),
            task_timeout: Duration::from_secs(20),
            thread_spawn_limit: 4,
            github_access_ttl: Duration::from_secs(5 * 60),
            github_refusal_ttl: Duration::from_secs(30),
            install_urls_per_minute: 6,
            github_repos_ttl: Duration::from_secs(60),
            model_key_checks_per_minute: 10,
            chatgpt_sign_ins_per_minute: 6,
            webhook_work_stale: Duration::from_secs(60),
            user_requests_per_sec: 20,
            user_request_burst: 200,
            address_requests_per_sec: 5,
            address_request_burst: 50,
            address_buckets_max: 100_000,
            sweep_first_after: Duration::from_secs(60),
            sweep_interval: Duration::from_secs(60 * 60),
            account_retry_first: Duration::from_secs(60),
            account_retry_max: Duration::from_secs(60 * 60),
        }
    }
}

/// The sandbox provider and the name its `sandboxes` rows carry.
#[derive(Clone)]
pub struct ProviderHandle {
    /// `local`, `daytona`, or a test's name.
    pub name: String,
    /// The provider.
    pub provider: Arc<dyn SandboxProvider>,
}

impl std::fmt::Debug for ProviderHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderHandle")
            .field("name", &self.name)
            .finish()
    }
}

/// Everything shared. Cheap to clone.
#[derive(Clone)]
pub struct Core(Arc<CoreInner>);

/// The fields of [`Core`].
pub struct CoreInner {
    /// Settings.
    pub config: Arc<Config>,
    /// Timings and limits.
    pub tunables: Tunables,
    /// The database.
    pub store: Store,
    /// Sockets and fan-out.
    pub hub: Hub,
    /// Nanode's own tokens.
    pub signer: TokenSigner,
    /// Client access tokens.
    pub verifier: Verifier,
    /// Sandboxes.
    pub provider: ProviderHandle,
    /// GitHub.
    pub github: Arc<dyn GitHubApi>,
    /// Capsules.
    pub capsules: Arc<dyn crate::capsule::Capsules>,
    /// Object storage, for stored artifacts.
    pub objects: Arc<dyn crate::objects::ObjectStore>,
    /// Live views handed out and not yet revoked.
    pub live_views: crate::desktop::LiveViews,
    /// Push notifications.
    pub push: Arc<dyn crate::push::Pusher>,
    /// Terminal attaches and the routes of their frames.
    pub terminals: crate::terminals::Relay,
    /// Model calls in flight, shared with the model proxy.
    pub in_flight: InFlight,
    /// GitHub (phase 6): the linking flow's client and the caches of the
    /// check at use and of the repository list.
    pub github_state: crate::github::access::GitHubState,
    /// Model accounts: the client for providers and the routes' limits.
    pub model_accounts: crate::model_accounts::ModelAccounts,
    /// Serialises append and fan-out per thread.
    thread_locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    /// Users whose settings row is known to exist.
    seen_users: Mutex<std::collections::HashSet<Uuid>>,
    /// The request limit's buckets (client-protocol.md, Request limit).
    pub requests: crate::rate::RequestLimits,
    /// Stops background work and sockets on shutdown.
    pub shutdown: tokio_util::sync::CancellationToken,
    /// When this process started. The reaper measures a daemon's absence and
    /// a turn's silence from no earlier than this, so daemons get the full
    /// interval to reconnect after a restart.
    pub started_at: chrono::DateTime<chrono::Utc>,
    /// Wakes the in-process reaper timer after it stopped for lack of work.
    timer: tokio::sync::Notify,
    /// Queue starts asked for and not yet run, coalesced.
    pub(crate) promotions: crate::lifecycle::Promotions,
    /// Held while a sweep runs: one at a time in this process.
    pub(crate) sweeping: Arc<tokio::sync::Mutex<()>>,
    /// Passes of account deletions: one per user at a time, and when a
    /// failed one may be tried again.
    pub(crate) account_passes: crate::account::Passes,
}

impl std::ops::Deref for Core {
    type Target = CoreInner;
    fn deref(&self) -> &CoreInner {
        &self.0
    }
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Core")
    }
}

/// The parts [`Core::new`] takes.
pub struct CoreParts {
    /// Settings.
    pub config: Arc<Config>,
    /// Timings and limits.
    pub tunables: Tunables,
    /// The database.
    pub store: Store,
    /// Nanode's own tokens.
    pub signer: TokenSigner,
    /// Client access tokens.
    pub verifier: Verifier,
    /// Sandboxes.
    pub provider: ProviderHandle,
    /// GitHub.
    pub github: Arc<dyn GitHubApi>,
    /// Capsules.
    pub capsules: Arc<dyn crate::capsule::Capsules>,
    /// Object storage, for stored artifacts.
    pub objects: Arc<dyn crate::objects::ObjectStore>,
    /// Push notifications.
    pub push: Arc<dyn crate::push::Pusher>,
    /// Model calls in flight.
    pub in_flight: InFlight,
    /// GitHub (phase 6): see [`CoreInner::github_state`].
    pub github_state: crate::github::access::GitHubState,
    /// See [`CoreInner::model_accounts`].
    pub model_accounts: crate::model_accounts::ModelAccounts,
}

impl Core {
    /// Assemble the shared state.
    pub fn new(parts: CoreParts) -> Self {
        Self(Arc::new(CoreInner {
            config: parts.config,
            tunables: parts.tunables,
            store: parts.store,
            hub: Hub::new(),
            signer: parts.signer,
            verifier: parts.verifier,
            provider: parts.provider,
            github: parts.github,
            capsules: parts.capsules,
            objects: parts.objects,
            live_views: crate::desktop::LiveViews::default(),
            push: parts.push,
            in_flight: parts.in_flight,
            terminals: crate::terminals::Relay::default(),
            github_state: parts.github_state,
            model_accounts: parts.model_accounts,
            thread_locks: Mutex::new(HashMap::new()),
            seen_users: Mutex::new(std::collections::HashSet::new()),
            requests: crate::rate::RequestLimits::default(),
            shutdown: tokio_util::sync::CancellationToken::new(),
            started_at: chrono::Utc::now(),
            timer: tokio::sync::Notify::new(),
            promotions: crate::lifecycle::Promotions::default(),
            sweeping: Arc::default(),
            account_passes: crate::account::Passes::default(),
        }))
    }

    /// Start the in-process reaper timer again if it stopped (any request
    /// or socket does this).
    pub fn poke(&self) {
        self.timer.notify_one();
    }

    /// Wait for [`Core::poke`].
    pub(crate) async fn poked(&self) {
        self.timer.notified().await;
    }

    pub(crate) fn thread_lock(&self, thread_id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .thread_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.entry(thread_id).or_default().clone()
    }

    /// Drop per-thread locks nobody holds.
    pub fn prune_locks(&self) {
        let mut locks = self
            .thread_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, l| Arc::strong_count(l) > 1);
    }

    /// Run a store transaction that changes `thread_id` and fan out what it
    /// committed. One thread's transactions and their fan-out run one at a
    /// time and in their own task, so events reach subscribers in `seq`
    /// order and a caller that goes away cannot leave a commit unpublished.
    pub async fn commit<T, F, Fut>(&self, thread_id: Uuid, work: F) -> StoreResult<T>
    where
        T: Send + 'static,
        F: FnOnce(Store) -> Fut + Send + 'static,
        Fut: Future<Output = StoreResult<(T, Committed)>> + Send + 'static,
    {
        let lock = self.thread_lock(thread_id);
        let core = self.clone();
        tokio::spawn(async move {
            let _held = lock.lock_owned().await;
            let (value, committed) = work(core.store.clone()).await?;
            core.publish(thread_id, &committed);
            Ok(value)
        })
        .await
        .map_err(|e| StoreError::Corrupt(format!("commit task: {e}")))?
    }

    /// Like [`Core::commit`] for work that returns only what it committed.
    pub async fn commit_events<F, Fut>(&self, thread_id: Uuid, work: F) -> StoreResult<()>
    where
        F: FnOnce(Store) -> Fut + Send + 'static,
        Fut: Future<Output = StoreResult<Committed>> + Send + 'static,
    {
        self.commit(
            thread_id,
            move |store| async move { Ok(((), work(store).await?)) },
        )
        .await
    }

    /// Fan out committed events and the changed thread. Only for callers
    /// that hold the thread's lock or whose commit appended no event.
    pub fn publish(&self, thread_id: Uuid, committed: &Committed) {
        self.hub.publish(thread_id, &committed.events);
        if let Some(thread) = &committed.thread {
            // A terminal opening may be waiting for this thread.
            self.terminals.thread_changed();
            // A live view lives only while the thread is `active`.
            if thread.state() != nanode_proto::common::ThreadState::Active {
                self.revoke_live_views(thread_id, "thread not active");
            }
            if committed.only_log_moved {
                self.hub.thread_patch_soon(thread);
            } else {
                self.hub.thread_patch(thread);
            }
            if !committed.events.is_empty() {
                self.push.committed(self, thread.user_id, &committed.events);
            }
        }
    }

    /// The user used their `active` thread's machine: move its idle clock
    /// ([`Store::touch_used`]) and send the `thread.patch` for its new
    /// `pauses_at`. Every use outside the event log comes through here.
    pub async fn touch_used(&self, user_id: Uuid, thread_id: Uuid) -> StoreResult<()> {
        if let Some(thread) = self.store.touch_used(user_id, thread_id).await? {
            self.hub.thread_patch(&thread);
        }
        Ok(())
    }

    /// Make sure the user has a settings row (first sight of the user).
    /// `false` when the sign-in user no longer exists (deleted with the
    /// account): the caller refuses the token.
    pub async fn ensure_user(&self, user_id: Uuid) -> StoreResult<bool> {
        let known = self
            .seen_users
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&user_id);
        if known {
            return Ok(true);
        }
        if !self
            .store
            .ensure_user(user_id, self.tunables.create_auth_users)
            .await?
        {
            return Ok(false);
        }
        self.seen_users
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(user_id);
        Ok(true)
    }

    /// Forget what this process remembers of the user: that their
    /// settings row exists, their request limit, and cached GitHub answers
    /// (an account being deleted, at its first step and at its last).
    pub(crate) fn forget_user(&self, user_id: Uuid) {
        self.seen_users
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&user_id);
        self.requests.users.forget(&user_id);
        self.github_state.forget_user(user_id);
        self.github_state.install_urls.forget(user_id);
    }
}
