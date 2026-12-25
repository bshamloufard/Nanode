//! Lifecycle moves (data-model.md, Thread lifecycle). Every move is a
//! compare-and-swap on `(id, state)`.
//!
//! The slot gate is [`Store::begin_wake`], the only move that makes a
//! thread start holding a slot: it takes the user's transaction-scoped
//! advisory lock (and, under `NANODE_MAX_SANDBOXES`, the lock of all
//! slots), counts the threads that hold a slot ([`holds_slot`]: `waking`,
//! `active` or `pausing`, or with a machine that may be running), and
//! either moves the thread into `waking` or queues it
//! (`waiting_for_slot_at`). Every other move into `waking` starts from
//! `waking`, `active` or `pausing`, so it keeps the slot the thread already
//! holds.

mod due;
mod gate;
mod pause;
mod restore;
mod turns;
mod wake;

use std::time::Duration;

use nanode_proto::EventData;
use nanode_proto::common::{ThreadState, ThreadStateReason};
use nanode_proto::events::ThreadStateChanged;
use sqlx::PgConnection;
use uuid::Uuid;

use super::events::append_into;
use super::{Committed, NewEvent, Store, StoreResult, THREAD_COLS, ThreadRow, user_lock_key};

pub use self::due::DueThreads;
pub use self::gate::{CapacityTimes, CapacityWait, WaitWhy, Waiter};
pub use self::pause::{PauseAsk, PauseRule};
pub use self::restore::RestoreFailed;
pub use self::wake::{ResumeRetry, WakeBegin, WakeStep, WakeWay};

/// One compare-and-swap move.
#[derive(Debug, Clone)]
pub struct Move<'a> {
    /// The states it may start from.
    pub from: &'a [&'a str],
    /// The state it ends in.
    pub to: ThreadState,
    /// `thread.state.reason`.
    pub reason: ThreadStateReason,
    /// `thread.state.detail`.
    pub detail: Option<String>,
    /// The new state's deadline; `None` clears it.
    pub deadline: Option<Duration>,
    /// Bump the generation, so no token of the current machine is accepted
    /// again.
    pub bump_generation: bool,
}

impl<'a> Move<'a> {
    /// A move with no detail, deadline or generation bump.
    pub fn new(from: &'a [&'a str], to: ThreadState, reason: ThreadStateReason) -> Self {
        Self {
            from,
            to,
            reason,
            detail: None,
            deadline: None,
            bump_generation: false,
        }
    }

    /// With a deadline.
    #[must_use]
    pub fn deadline(mut self, deadline: Duration) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Bumping the generation.
    #[must_use]
    pub fn bump(mut self) -> Self {
        self.bump_generation = true;
        self
    }

    /// With a detail for people.
    #[must_use]
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// Every state, for a move that may start anywhere.
pub const ANY_STATE: &[&str] = &[
    "cold",
    "waking",
    "active",
    "pausing",
    "warm",
    "archiving",
    "failed",
];

fn state_event(
    state: ThreadState,
    reason: ThreadStateReason,
    detail: Option<String>,
) -> StoreResult<NewEvent> {
    NewEvent::control(
        None,
        &EventData::ThreadState(ThreadStateChanged {
            state,
            reason,
            detail,
        }),
    )
}

pub(super) async fn lock_user(conn: &mut PgConnection, user_id: Uuid) -> StoreResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(user_lock_key(user_id))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

fn secs(d: Duration) -> f64 {
    d.as_secs_f64()
}

/// Make `m` (compare-and-swap) and append `thread.state`. `false` when the
/// thread was not in one of `m.from`.
pub(super) async fn cas_state(
    conn: &mut PgConnection,
    thread_id: Uuid,
    m: &Move<'_>,
    committed: &mut Committed,
) -> StoreResult<bool> {
    let from: Vec<String> = m.from.iter().map(|s| (*s).to_owned()).collect();
    let moved = sqlx::query(
        "UPDATE threads SET state = $3, state_since = now(),
           state_deadline = CASE WHEN $5::float8 IS NULL THEN NULL
                                 ELSE now() + make_interval(secs => $5::float8) END,
           generation = generation + CASE WHEN $4 THEN 1 ELSE 0 END,
           wake_attempts = CASE WHEN $3 IN ('active', 'cold', 'warm', 'pausing', 'archiving', 'deleting')
                                THEN 0 ELSE wake_attempts END,
           woken_for = CASE WHEN $3 = 'waking' THEN $6 ELSE woken_for END,
           resume_failures = CASE WHEN $3 IN ('active', 'cold', 'deleting') THEN 0 ELSE resume_failures END,
           resume_retry_at = CASE WHEN $3 IN ('active', 'cold', 'deleting') THEN NULL ELSE resume_retry_at END,
           restore_n = CASE WHEN $3 IN ('cold', 'failed', 'deleting', 'warm') THEN NULL ELSE restore_n END,
           restore_fallback_n = CASE WHEN $3 IN ('cold', 'failed', 'deleting', 'warm') THEN NULL
                                     ELSE restore_fallback_n END,
           waiting_for_slot_at = CASE WHEN $3 IN ('waking', 'active', 'pausing', 'failed', 'deleting') THEN NULL
                                      ELSE waiting_for_slot_at END,
           capacity_failures = CASE WHEN $3 IN ('active', 'failed', 'deleting') THEN 0 ELSE capacity_failures END,
           capacity_retry_at = CASE WHEN $3 IN ('active', 'failed', 'deleting') THEN NULL
                                    ELSE capacity_retry_at END,
           capacity_since = CASE WHEN $3 IN ('active', 'failed', 'deleting') THEN NULL ELSE capacity_since END,
           busy_noticed = CASE WHEN $3 IN ('active', 'failed', 'deleting') THEN false ELSE busy_noticed END,
           rev = rev + 1
         WHERE id = $1 AND state = ANY($2)",
    )
    .bind(thread_id)
    .bind(&from)
    .bind(m.to.as_str())
    .bind(m.bump_generation)
    .bind(m.deadline.map(secs))
    .bind(m.reason.as_str())
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if moved == 0 {
        return Ok(false);
    }
    append_into(
        conn,
        thread_id,
        state_event(m.to.clone(), m.reason.clone(), m.detail.clone())?,
        committed,
    )
    .await?;
    Ok(true)
}

/// What [`Store::delete_thread_row`] deleted.
#[derive(Debug)]
pub struct DeletedThread {
    /// The thread's last `rev`.
    pub rev: i64,
    /// Its owner.
    pub user_id: Uuid,
    /// The threads that were started from it, now with no parent.
    pub children: Vec<ThreadRow>,
}

impl Store {
    /// Make `m` for a thread at `generation` (any generation when `None`).
    /// `None` when the thread was not in `m.from` at that generation.
    pub async fn transition(
        &self,
        thread_id: Uuid,
        generation: Option<i64>,
        m: &Move<'_>,
    ) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let current: Option<(String, i64)> =
            sqlx::query_as("SELECT state, generation FROM threads WHERE id = $1 FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((state, at)) = current else {
            return Ok(None);
        };
        if !m.from.contains(&state.as_str()) || generation.is_some_and(|g| g != at) {
            return Ok(None);
        }
        let mut committed = Committed::none();
        cas_state(&mut tx, thread_id, m, &mut committed).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// Move to `failed` from any of `from`, bumping the generation so no
    /// token of the old sandboxes is accepted again. The caller destroys
    /// the sandboxes.
    pub async fn fail_thread(
        &self,
        thread_id: Uuid,
        from: &[&str],
        detail: Option<String>,
    ) -> StoreResult<Option<Committed>> {
        let mut m = Move::new(from, ThreadState::Failed, ThreadStateReason::Error).bump();
        m.detail = detail;
        self.transition(thread_id, None, &m).await
    }

    /// Any state but `deleting` → `deleting`, bumping the generation so no
    /// daemon token is accepted again. `None` when already `deleting` or
    /// gone.
    pub async fn begin_delete(&self, thread_id: Uuid, deadline: Duration) -> StoreResult<Option<Committed>> {
        self.transition(
            thread_id,
            None,
            &Move::new(ANY_STATE, ThreadState::Deleting, ThreadStateReason::Deleted)
                .deadline(deadline)
                .bump(),
        )
        .await
    }

    /// Delete a `deleting` thread's row. Every row that refers to it goes
    /// with it (the foreign keys cascade), except its `usage_ledger` rows,
    /// whose `thread_id` becomes null, and the threads started from it,
    /// which lose their `parent_thread_id` (and nothing else) in the same
    /// transaction. Returns the last `rev`, the owner and those threads as
    /// they are now, or `None` when there was no such `deleting` thread.
    pub async fn delete_thread_row(&self, thread_id: Uuid) -> StoreResult<Option<DeletedThread>> {
        let mut tx = self.pool.begin().await?;
        // The row first: from here no thread can be linked to it (linking
        // takes a key-share lock on it), so every child is found below.
        let found: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM threads WHERE id = $1 AND state = 'deleting' FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        if found.is_none() {
            tx.rollback().await?;
            return Ok(None);
        }
        let sql = format!(
            "UPDATE threads SET parent_thread_id = NULL, rev = rev + 1
             WHERE parent_thread_id = $1 RETURNING {THREAD_COLS}"
        );
        let children: Vec<ThreadRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_all(&mut *tx)
            .await?;
        let (rev, user_id): (i64, Uuid) =
            sqlx::query_as("DELETE FROM threads WHERE id = $1 RETURNING rev, user_id")
                .bind(thread_id)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(Some(DeletedThread {
            rev,
            user_id,
            children,
        }))
    }
}
