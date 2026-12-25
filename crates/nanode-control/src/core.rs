//! The state every part of the service shares, and the one way events reach
//! sockets: [`Core::commit`].

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use nanode_sandbox::SandboxProvider;
use uuid::Uuid;

use crate::auth::Verifier;
use crate::config::Config;
use crate::hub::Hub;
use crate::model_proxy::InFlight;
use crate::seams::GitHubApi;
use crate::store::{Commits, Committed, Store, StoreError, StoreResult};
use crate::tokens::TokenSigner;
use crate::tunables::Tunables;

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
    /// GitHub: the linking flow's client and the caches of the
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
    /// GitHub: see [`CoreInner::github_state`].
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
        T: Commits + Send + 'static,
        F: FnOnce(Store) -> Fut + Send + 'static,
        Fut: Future<Output = StoreResult<T>> + Send + 'static,
    {
        let lock = self.thread_lock(thread_id);
        let core = self.clone();
        tokio::spawn(async move {
            let _held = lock.lock_owned().await;
            let outcome = work(core.store.clone()).await?;
            if let Some(committed) = outcome.committed() {
                core.publish(thread_id, committed);
            }
            Ok(outcome)
        })
        .await
        .map_err(|e| StoreError::Corrupt(format!("commit task: {e}")))?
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

    /// [`Core::touch_used`] in the background, for a terminal's traffic: the
    /// relay says when it is due, and whose thread it is.
    pub(crate) fn touch_used_soon(&self, user_id: Uuid, thread_id: Uuid) {
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.touch_used(user_id, thread_id).await {
                tracing::debug!(%thread_id, error = %e, "recording terminal use failed");
            }
        });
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
