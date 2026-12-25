//! Every SQL statement of the control plane, in one module tree.
//!
//! Queries are checked at run time (no `query!` macros), so a build never
//! needs a database. The rules of `docs/contracts/data-model.md` live here:
//! the append transaction, the idempotent message insert, compare-and-swap
//! state moves and the per-user advisory lock.
//!
//! Functions that change a thread return the events they committed and the
//! thread row as it is after the commit, in a [`Committed`], so the caller
//! can fan them out ([`crate::core::Core::commit`]).

mod accounts;
mod approvals;
mod artifacts;
mod capsules;
mod devices;
mod events;
mod gate;
pub(crate) mod installations;
mod lifecycle;
mod live;
mod model_accounts;
mod requests;
mod sandboxes;
mod secrets;
mod settings;
mod threads;
mod usage;
// GitHub: links, watches, webhook deliveries.
pub(crate) mod watches;
pub(crate) mod webhooks;

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use nanode_proto::Event;
use nanode_proto::client::Thread;
use nanode_proto::common::{Harness, RepoRef, ThreadState, Usage};
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

pub use approvals::{ApprovalRow, DecideOutcome, NewApproval};
pub use artifacts::{ArtifactRow, NewStoredArtifact};
pub use capsules::{CapsuleRecord, CapsuleRecorded, CapsuleThreadRow, CapsuleTx};
pub use devices::PushDevice;
pub use events::{DaemonAppend, NewEvent, Origin};
pub use gate::{Budgets, ThreadGate};
pub use installations::{
    FoundInstallation, FoundLink, FoundRepo, GitHubLink, LinkedInstallation, LinkedRepo,
};
pub use lifecycle::{
    ANY_STATE, CapacityTimes, CapacityWait, DeletedThread, DueThreads, Move, PauseAsk, PauseRule,
    RestoreFailed, ResumeRetry, WaitWhy, Waiter, WakeBegin, WakeStep, WakeWay,
};
pub use live::{LastLook, LiveActivity};
pub use model_accounts::{AccountUpdate, ChatgptSignInRow, ModelAccountRow, NewModelAccount};
pub use requests::{LinkedArtifact, StoredResponse, not_running};
pub use sandboxes::{SandboxRow, SessionCheck};
pub use secrets::{PutSecretOutcome, SealedSecret, SecretRow};
pub use settings::SettingsRow;
pub(crate) use threads::may_start_thread;
pub use threads::{CreateOutcome, MessageOutcome, NewThread, SpawnOutcome, SpawnedThread};
pub use usage::LedgerTotals;
pub use watches::{CiStep, MAX_WATCHES, WatchKey};
pub use webhooks::{CiRun, CiWork, DeliveryAction, Recorded};

use crate::config::Config;
use crate::seams::RepoName;

/// A database failure. Callers answer `unavailable` or `internal`.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The query failed.
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    /// A stored value could not be read back.
    #[error("stored value: {0}")]
    Corrupt(String),
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        Self::Corrupt(e.to_string())
    }
}

/// Result of a store call.
pub type StoreResult<T> = Result<T, StoreError>;

/// What a transaction committed: events in `seq` order and the thread row
/// after the commit, for fan-out and `thread.patch`.
#[derive(Debug, Default, Clone)]
pub struct Committed {
    /// Events appended, in `seq` order.
    pub events: Vec<Event>,
    /// The thread after the commit, when a field of the client's `Thread`
    /// may have changed.
    pub thread: Option<ThreadRow>,
    /// Of the client's `Thread` only `rev`, `last_seq` and
    /// `last_activity_at` moved: its `thread.patch` may wait for the next.
    pub only_log_moved: bool,
}

impl Committed {
    /// Nothing committed.
    pub fn none() -> Self {
        Self::default()
    }

    /// One event.
    fn one(event: Event, thread: ThreadRow) -> Self {
        let mut committed = Self::none();
        committed.push(event, thread);
        committed
    }

    fn push(&mut self, event: Event, thread: ThreadRow) {
        self.events.push(event);
        self.thread = Some(thread);
    }
}

/// What a store call answers, holding what it committed:
/// [`crate::core::Core::commit`] publishes that before it hands the answer on.
pub trait Commits {
    /// What was committed, if anything.
    fn committed(&self) -> Option<&Committed>;
}

impl Commits for Committed {
    fn committed(&self) -> Option<&Committed> {
        Some(self)
    }
}

impl<T: Commits> Commits for Option<T> {
    fn committed(&self) -> Option<&Committed> {
        self.as_ref().and_then(T::committed)
    }
}

impl<T> Commits for (T, Committed) {
    fn committed(&self) -> Option<&Committed> {
        Some(&self.1)
    }
}

impl Commits for DecideOutcome {
    fn committed(&self) -> Option<&Committed> {
        match self {
            Self::Resolved(committed) => Some(committed),
            Self::Same | Self::Conflict | Self::NotFound => None,
        }
    }
}

/// The database. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Store {
    pool: PgPool,
    /// The rates the meters charge, and the periodic meter's clock.
    meter: std::sync::Arc<crate::metering::Meter>,
}

/// The migrations in `supabase/migrations/`, embedded at build time.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../supabase/migrations");

/// `supabase/local/auth.sql`: Supabase's `auth` parts for a plain Postgres.
pub const LOCAL_AUTH_SQL: &str = include_str!("../../../supabase/local/auth.sql");

/// A pool for the configured database: at most `DATABASE_MAX_CONNECTIONS`,
/// idle connections closed after `DATABASE_IDLE_TIMEOUT_SECS`, none kept open
/// when idle so the host can sleep.
pub async fn connect(config: &Config) -> StoreResult<PgPool> {
    Ok(pool_options(config).connect(config.database_url.expose()).await?)
}

/// How long a connection may have been idle and still be used without a
/// ping. A pooler or a restart closes idle connections, which the ping
/// finds; on one used a moment ago it is a wasted round trip per query.
const PING_AFTER_IDLE: Duration = Duration::from_secs(1);

/// The pool settings [`connect`] uses.
pub fn pool_options(config: &Config) -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(config.database_max_connections.max(1))
        .min_connections(0)
        .idle_timeout(config.database_idle_timeout)
        .acquire_timeout(Duration::from_secs(10))
        .test_before_acquire(false)
        .before_acquire(|connection, about| {
            Box::pin(async move {
                if about.idle_for >= PING_AFTER_IDLE {
                    // An error drops the connection and another is taken.
                    sqlx::Connection::ping(connection).await?;
                }
                Ok(true)
            })
        })
}

impl Store {
    /// A store over an existing pool, metering at the built-in rates.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            meter: std::sync::Arc::default(),
        }
    }

    /// The same store, metering at `rates` (`NANODE_RATES_FILE`).
    #[must_use]
    pub fn with_rates(self, rates: crate::metering::RateTable) -> Self {
        Self {
            pool: self.pool,
            meter: std::sync::Arc::new(crate::metering::Meter::new(rates)),
        }
    }

    /// The meters' rates and clock.
    pub fn meter(&self) -> &crate::metering::Meter {
        &self.meter
    }

    /// The pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Apply the embedded migrations.
    pub async fn migrate(&self) -> Result<(), sqlx::migrate::MigrateError> {
        MIGRATOR.run(&self.pool).await
    }

    /// Create the parts of Supabase that the migrations expect (the `auth`
    /// schema, `auth.users`, `auth.uid()`, the API roles) in a plain
    /// Postgres. Safe to run again. Never needed on Supabase.
    pub async fn apply_local_auth(&self) -> StoreResult<()> {
        sqlx::raw_sql(LOCAL_AUTH_SQL).execute(&self.pool).await?;
        Ok(())
    }
}

/// The columns of `threads` that [`ThreadRow`] reads.
pub(crate) const THREAD_COLS: &str = "id, user_id, title, repo, model, effort, next_model, next_effort, state, state_since, state_deadline, rev, \
     generation, waiting_for_slot_at, last_seq, last_read_seq, last_input_seq, delivered_input_seq, \
     last_activity_at, last_used_at, open_turn_id, turn_started_at, last_daemon_output_at, pending_abort, \
     abort_requested_at, recovery_turn_id, daemon_boot_id, acked_event_n, wake_attempts, archived_at, \
     created_at, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, model_calls, \
     model_cost_usd_micros, sandbox_secs, sandbox_cost_usd_micros, stored_bytes, capsule_stale, capsule_n, \
     woken_for, restore_n, restore_fallback_n, capsule_incomplete_n, parent_thread_id, spawned, spawn_count, harness, \
     public.user_idle_to_warm_secs(user_id) AS idle_to_warm_secs, \
     public.user_warm_to_cold_secs(user_id) AS warm_to_cold_secs";

/// A `threads` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ThreadRow {
    /// The thread.
    pub id: Uuid,
    /// Its owner.
    pub user_id: Uuid,
    /// Title.
    pub title: String,
    /// Repository, as the client protocol's `repo` object.
    pub repo: Option<Value>,
    /// The model it runs on now: the only one the model proxy allows.
    pub model: String,
    /// Its effort; `None` for the model's default.
    pub effort: Option<String>,
    /// A model the user chose that waits for the thread to be idle
    /// (data-model.md, Model changes).
    pub next_model: Option<String>,
    /// That choice's effort; `None` for the model's default.
    pub next_effort: Option<String>,
    /// Lifecycle state.
    pub state: String,
    /// When it entered the state.
    pub state_since: DateTime<Utc>,
    /// When a transitional state is overdue.
    pub state_deadline: Option<DateTime<Utc>>,
    /// Client-visible revision.
    pub rev: i64,
    /// Current sandbox generation.
    pub generation: i64,
    /// Set while it waits for a slot.
    pub waiting_for_slot_at: Option<DateTime<Utc>>,
    /// Newest `seq`.
    pub last_seq: i64,
    /// What the user has seen.
    pub last_read_seq: i64,
    /// The newest input's `seq`.
    pub last_input_seq: i64,
    /// The daemon's input mark.
    pub delivered_input_seq: i64,
    /// Last input or daemon event.
    pub last_activity_at: DateTime<Utc>,
    /// The idle clock.
    pub last_used_at: DateTime<Utc>,
    /// The open turn.
    pub open_turn_id: Option<Uuid>,
    /// When it started.
    pub turn_started_at: Option<DateTime<Utc>>,
    /// Last event, delta or moving status from the daemon.
    pub last_daemon_output_at: Option<DateTime<Utc>>,
    /// An abort not yet confirmed by the daemon.
    pub pending_abort: Option<Value>,
    /// When the open turn was last asked to abort.
    pub abort_requested_at: Option<DateTime<Utc>>,
    /// A turn closed by the control plane, owed a recovery trigger.
    pub recovery_turn_id: Option<Uuid>,
    /// The last daemon boot seen.
    pub daemon_boot_id: Option<Uuid>,
    /// The highest `n` taken from it.
    pub acked_event_n: i64,
    /// Wake attempts since the thread was last active.
    pub wake_attempts: i32,
    /// When archived.
    pub archived_at: Option<DateTime<Utc>>,
    /// When created.
    pub created_at: DateTime<Utc>,
    /// Usage totals.
    pub input_tokens: i64,
    /// Usage totals.
    pub output_tokens: i64,
    /// Usage totals.
    pub cache_read_tokens: i64,
    /// Usage totals.
    pub cache_write_tokens: i64,
    /// Usage totals.
    pub model_calls: i64,
    /// Usage totals.
    pub model_cost_usd_micros: i64,
    /// Usage totals.
    pub sandbox_secs: i64,
    /// Usage totals.
    pub sandbox_cost_usd_micros: i64,
    /// Usage totals.
    pub stored_bytes: i64,
    /// A pause went ahead without a fresh capsule; cleared by the next
    /// committed capsule.
    pub capsule_stale: bool,
    /// The latest committed capsule.
    pub capsule_n: Option<i64>,
    /// Why the thread last entered `waking`.
    pub woken_for: Option<String>,
    /// The capsule the current generation is to restore, until
    /// `restore.done`.
    pub restore_n: Option<i64>,
    /// The capsule to try if `restore_n` fails.
    pub restore_fallback_n: Option<i64>,
    /// The latest capsule, when verification found it incomplete.
    pub capsule_incomplete_n: Option<i64>,
    /// The thread whose agent started this one (`thread.start`), or the
    /// one named at `POST /v1/threads`.
    pub parent_thread_id: Option<Uuid>,
    /// Made by `thread.start`; never cleared, also when the parent goes
    /// (a thread an agent started cannot start threads).
    pub spawned: bool,
    /// Threads this one started with `thread.start` since its user's last
    /// message.
    pub spawn_count: i32,
    /// `pi` or `claude_code`, fixed at creation (decision 0032).
    pub harness: String,
    /// Its user's `idle_to_warm_secs`, as the reaper reads it.
    pub idle_to_warm_secs: i32,
    /// Its user's `warm_to_cold_secs`, as the reaper reads it.
    pub warm_to_cold_secs: i32,
}

impl From<&RepoRef> for RepoName {
    fn from(repo: &RepoRef) -> Self {
        Self {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
        }
    }
}

fn unsigned(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

impl ThreadRow {
    /// The lifecycle state.
    pub fn state(&self) -> ThreadState {
        ThreadState::from(self.state.as_str())
    }

    /// The repository.
    pub fn repo(&self) -> Option<RepoRef> {
        self.repo.clone().and_then(|v| serde_json::from_value(v).ok())
    }

    /// The model the thread's next turn runs on: a change waiting for the
    /// thread to be idle, else the one it runs on now.
    pub fn chosen_model(&self) -> &str {
        self.next_model.as_deref().unwrap_or(&self.model)
    }

    /// The effort that goes with [`Self::chosen_model`].
    pub fn chosen_effort(&self) -> Option<&str> {
        match &self.next_model {
            Some(_) => self.next_effort.as_deref(),
            None => self.effort.as_deref(),
        }
    }

    /// Whether inputs wait above the daemon's mark.
    pub fn has_pending_inputs(&self) -> bool {
        self.last_input_seq > self.delivered_input_seq
    }

    /// Whether the thread's machine holds work no capsule has: the latest
    /// capsule is stale, or was found incomplete. Such a machine is never
    /// destroyed after a failure (decision 0016, rules 4 and 5).
    pub fn holds_unsaved_work(&self) -> bool {
        self.capsule_stale || (self.capsule_n.is_some() && self.capsule_incomplete_n == self.capsule_n)
    }

    /// When the reaper pauses it if nothing moves the idle clock first:
    /// while `active` with no turn open, the idle clock plus the user's
    /// `idle_to_warm_secs` (the reaper's rule, `pause_due`). Under the
    /// service-wide cap it may pause sooner, to give another user a slot.
    pub fn pauses_at(&self) -> Option<DateTime<Utc>> {
        (self.state() == ThreadState::Active && self.open_turn_id.is_none()).then(|| {
            self.last_used_at.max(self.state_since) + TimeDelta::seconds(self.idle_to_warm_secs.into())
        })
    }

    /// When the reaper archives it, destroying its paused machine: while
    /// `warm`, `warm_to_cold_secs` after it became `warm`. Never for a
    /// machine that holds unsaved work, which is kept.
    pub fn shuts_down_at(&self) -> Option<DateTime<Utc>> {
        (self.state() == ThreadState::Warm && !self.holds_unsaved_work())
            .then(|| self.state_since + TimeDelta::seconds(self.warm_to_cold_secs.into()))
    }

    /// The usage totals.
    pub fn usage(&self) -> Usage {
        Usage {
            input_tokens: unsigned(self.input_tokens),
            output_tokens: unsigned(self.output_tokens),
            cache_read_tokens: unsigned(self.cache_read_tokens),
            cache_write_tokens: unsigned(self.cache_write_tokens),
            model_calls: unsigned(self.model_calls),
            model_cost_usd_micros: self.model_cost_usd_micros,
            sandbox_secs: unsigned(self.sandbox_secs),
            sandbox_cost_usd_micros: self.sandbox_cost_usd_micros,
            stored_bytes: unsigned(self.stored_bytes),
        }
    }

    /// The program that runs its agent.
    pub fn harness(&self) -> Harness {
        Harness::from(self.harness.as_str())
    }

    /// The client protocol's `Thread`.
    pub fn to_api(&self) -> Thread {
        Thread {
            id: self.id,
            title: self.title.clone(),
            repo: self.repo(),
            model: self.chosen_model().to_owned(),
            effort: self.chosen_effort().map(str::to_owned),
            state: self.state(),
            harness: self.harness(),
            rev: self.rev,
            last_seq: self.last_seq,
            last_read_seq: self.last_read_seq,
            last_activity_at: self.last_activity_at,
            created_at: self.created_at,
            archived: self.archived_at.is_some(),
            waiting_for_slot: self.waiting_for_slot_at.is_some(),
            pauses_at: self.pauses_at(),
            shuts_down_at: self.shuts_down_at(),
            usage: self.usage(),
            parent_thread_id: self.parent_thread_id,
        }
    }
}

/// A transaction-scoped advisory lock key for a user: the first eight bytes
/// of the id. Collisions only make two users share a lock.
pub(crate) fn user_lock_key(user_id: Uuid) -> i64 {
    let bytes = user_id.as_bytes();
    let mut first = [0u8; 8];
    first.copy_from_slice(&bytes[..8]);
    i64::from_be_bytes(first)
}
