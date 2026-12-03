//! Lifecycle moves (data-model.md, Thread lifecycle). Every move is a
//! compare-and-swap on `(id, state)`; every move into `waking` first takes
//! the user's transaction-scoped advisory lock and counts the user's awake
//! threads.

use std::time::Duration;

use chrono::Utc;
use nanode_proto::EventData;
use nanode_proto::common::{ErrorInfo, ResolvedBy, ThreadState, ThreadStateReason, TurnStatus};
use nanode_proto::events::{ThreadStateChanged, TurnCompleted};
use sqlx::PgConnection;
use uuid::Uuid;

use super::approvals::cancel_turn;
use super::events::append_into;
use super::{Committed, LedgerTotals, NewEvent, Store, StoreError, StoreResult, user_lock_key};

/// What an attempt to move a thread into `waking` did.
#[derive(Debug)]
pub enum WakeBegin {
    /// Moved into `waking` with a new generation and its sandbox row.
    Woken(WakeStep),
    /// The user is at `max_active_threads`: `waiting_for_slot_at` is set.
    Waiting(Committed),
    /// Already `waking`, `active` or `pausing`.
    Awake,
    /// In a state this phase does not wake from (`warm`, `archiving`,
    /// `deleting`), or gone.
    NotNow,
}

/// A generation to drive: its sandbox row was written before any provider
/// call (data-model.md, Rules).
#[derive(Debug)]
pub struct WakeStep {
    /// What was committed.
    pub committed: Committed,
    /// The new generation.
    pub generation: i64,
    /// Its `sandboxes` row.
    pub sandbox_id: Uuid,
    /// `nanode-{thread_id}-{generation}`.
    pub key: String,
    /// Attempts so far, this one included.
    pub attempts: i32,
}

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

async fn lock_user(conn: &mut PgConnection, user_id: Uuid) -> StoreResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(user_lock_key(user_id))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Bump the generation, set the waking deadline and write the new sandbox
/// row. The thread must be `waking` at generation `from_generation`.
async fn new_generation(
    conn: &mut PgConnection,
    thread_id: Uuid,
    from_generation: i64,
    deadline: Duration,
    provider: &str,
    size: &str,
) -> StoreResult<Option<(i64, Uuid, String, i32)>> {
    let sandbox_id = Uuid::now_v7();
    let row: Option<(i64, i32)> = sqlx::query_as(
        "UPDATE threads SET generation = generation + 1, wake_attempts = wake_attempts + 1,
           state_deadline = now() + make_interval(secs => $3), sandbox_id = $4
         WHERE id = $1 AND state = 'waking' AND generation = $2
         RETURNING generation, wake_attempts",
    )
    .bind(thread_id)
    .bind(from_generation)
    .bind(deadline.as_secs_f64())
    .bind(sandbox_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((generation, attempts)) = row else {
        return Ok(None);
    };
    let key = nanode_sandbox::sandbox_key(thread_id, generation);
    sqlx::query(
        "INSERT INTO sandboxes (id, thread_id, generation, key, provider, state, size)
         VALUES ($1, $2, $3, $4, $5, 'creating', $6)",
    )
    .bind(sandbox_id)
    .bind(thread_id)
    .bind(generation)
    .bind(&key)
    .bind(provider)
    .bind(size)
    .execute(&mut *conn)
    .await?;
    Ok(Some((generation, sandbox_id, key, attempts)))
}

/// Move the thread from one of `from` to `to` (compare-and-swap) and append
/// `thread.state`. `None` when the thread was not in one of `from`.
#[allow(clippy::too_many_arguments)]
async fn cas_state(
    conn: &mut PgConnection,
    thread_id: Uuid,
    from: &[&str],
    to: &ThreadState,
    reason: ThreadStateReason,
    detail: Option<String>,
    bump_generation: bool,
    committed: &mut Committed,
) -> StoreResult<bool> {
    let from: Vec<String> = from.iter().map(|s| (*s).to_owned()).collect();
    let moved = sqlx::query(
        "UPDATE threads SET state = $3, state_since = now(), state_deadline = NULL,
           generation = generation + CASE WHEN $4 THEN 1 ELSE 0 END,
           wake_attempts = CASE WHEN $3 IN ('active', 'cold') THEN 0 ELSE wake_attempts END,
           rev = rev + 1
         WHERE id = $1 AND state = ANY($2)",
    )
    .bind(thread_id)
    .bind(&from)
    .bind(to.as_str())
    .bind(bump_generation)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if moved == 0 {
        return Ok(false);
    }
    append_into(
        conn,
        thread_id,
        &state_event(to.clone(), reason, detail)?,
        committed,
    )
    .await?;
    Ok(true)
}

impl Store {
    /// Move a `cold` (or `failed`, by way of `cold`) thread into `waking`
    /// under the user's lock, or mark it waiting for a slot.
    pub async fn begin_wake(
        &self,
        thread_id: Uuid,
        reason: ThreadStateReason,
        deadline: Duration,
        provider: &str,
        size: &str,
    ) -> StoreResult<WakeBegin> {
        let Some(user_id): Option<Uuid> = sqlx::query_scalar("SELECT user_id FROM threads WHERE id = $1")
            .bind(thread_id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(WakeBegin::NotNow);
        };
        let mut tx = self.pool.begin().await?;
        lock_user(&mut tx, user_id).await?;
        let row: Option<(String, i64)> =
            sqlx::query_as("SELECT state, generation FROM threads WHERE id = $1 FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((state, generation)) = row else {
            return Ok(WakeBegin::NotNow);
        };
        let mut committed = Committed::none();
        match ThreadState::from(state.as_str()) {
            ThreadState::Cold => {}
            ThreadState::Failed => {
                cas_state(
                    &mut tx,
                    thread_id,
                    &["failed"],
                    &ThreadState::Cold,
                    reason.clone(),
                    None,
                    false,
                    &mut committed,
                )
                .await?;
            }
            ThreadState::Waking | ThreadState::Active | ThreadState::Pausing => return Ok(WakeBegin::Awake),
            // Warm and archiving threads wake in phase 3 (resume or restore).
            _ => return Ok(WakeBegin::NotNow),
        }
        let max_active: i32 = sqlx::query_scalar(
            "SELECT COALESCE((SELECT max_active_threads FROM user_settings WHERE user_id = $1), 5)",
        )
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        let awake: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM threads WHERE user_id = $1 AND state IN ('waking', 'active', 'pausing')",
        )
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        if awake >= i64::from(max_active) {
            let sql = format!(
                "UPDATE threads SET waiting_for_slot_at = COALESCE(waiting_for_slot_at, now()),
                   rev = rev + CASE WHEN waiting_for_slot_at IS NULL THEN 1 ELSE 0 END
                 WHERE id = $1 RETURNING {}",
                super::THREAD_COLS
            );
            let thread = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(thread_id)
                .fetch_one(&mut *tx)
                .await?;
            tx.commit().await?;
            committed.thread = Some(thread);
            return Ok(WakeBegin::Waiting(committed));
        }
        sqlx::query(
            "UPDATE threads SET state = 'waking', state_since = now(), waiting_for_slot_at = NULL,
               wake_attempts = 0, rev = rev + 1
             WHERE id = $1 AND state = 'cold'",
        )
        .bind(thread_id)
        .execute(&mut *tx)
        .await?;
        append_into(
            &mut tx,
            thread_id,
            &state_event(ThreadState::Waking, reason, None)?,
            &mut committed,
        )
        .await?;
        let Some((generation, sandbox_id, key, attempts)) =
            new_generation(&mut tx, thread_id, generation, deadline, provider, size).await?
        else {
            return Err(StoreError::Corrupt("waking thread lost its row".into()));
        };
        tx.commit().await?;
        Ok(WakeBegin::Woken(WakeStep {
            committed,
            generation,
            sandbox_id,
            key,
            attempts,
        }))
    }

    /// Start another attempt of a `waking` thread at `generation`: a new
    /// generation and sandbox row, the deadline moved. `None` when the thread
    /// moved meanwhile.
    pub async fn redrive_waking(
        &self,
        thread_id: Uuid,
        generation: i64,
        deadline: Duration,
        provider: &str,
        size: &str,
    ) -> StoreResult<Option<WakeStep>> {
        let mut tx = self.pool.begin().await?;
        let Some((generation, sandbox_id, key, attempts)) =
            new_generation(&mut tx, thread_id, generation, deadline, provider, size).await?
        else {
            return Ok(None);
        };
        tx.commit().await?;
        Ok(Some(WakeStep {
            committed: Committed::none(),
            generation,
            sandbox_id,
            key,
            attempts,
        }))
    }

    /// `waking` at `generation` → `active`.
    pub async fn activate(&self, thread_id: Uuid, generation: i64) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT generation FROM threads WHERE id = $1 AND state = 'waking' FOR UPDATE",
        )
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current != Some(generation) {
            return Ok(None);
        }
        let mut committed = Committed::none();
        cas_state(
            &mut tx,
            thread_id,
            &["waking"],
            &ThreadState::Active,
            ThreadStateReason::from("daemon_connected"),
            None,
            false,
            &mut committed,
        )
        .await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// Move to `cold` from `waking` (the provider has no capacity): the
    /// thread waits, and is woken again by the tick while inputs are pending.
    pub async fn back_to_cold(
        &self,
        thread_id: Uuid,
        generation: i64,
        reason: ThreadStateReason,
    ) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT generation FROM threads WHERE id = $1 AND state = 'waking' FOR UPDATE",
        )
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current != Some(generation) {
            return Ok(None);
        }
        let mut committed = Committed::none();
        cas_state(
            &mut tx,
            thread_id,
            &["waking"],
            &ThreadState::Cold,
            reason,
            None,
            true,
            &mut committed,
        )
        .await?;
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
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        if !cas_state(
            &mut tx,
            thread_id,
            from,
            &ThreadState::Failed,
            ThreadStateReason::Error,
            detail,
            true,
            &mut committed,
        )
        .await?
        {
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// Bump the generation without changing state: every token of the
    /// current sandbox is refused from now on (two machines held the
    /// thread's credentials, or the daemon is treated as lost).
    pub async fn bump_generation(&self, thread_id: Uuid, generation: i64) -> StoreResult<bool> {
        Ok(
            sqlx::query("UPDATE threads SET generation = generation + 1 WHERE id = $1 AND generation = $2")
                .bind(thread_id)
                .bind(generation)
                .execute(&self.pool)
                .await?
                .rows_affected()
                == 1,
        )
    }

    /// Close the open turn `turn_id` on the daemon's behalf (events.md,
    /// guarantee 5): `turn.completed` with `status: failed` and `code`, its
    /// usage from the ledger, then its open approvals resolved `cancelled`
    /// by `turn_closed`. Marks the turn as owed a recovery trigger. `None`
    /// when `turn_id` is no longer the open turn.
    pub async fn close_turn(
        &self,
        thread_id: Uuid,
        turn_id: Uuid,
        error: ErrorInfo,
    ) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let row: Option<(Option<Uuid>, Option<chrono::DateTime<Utc>>)> =
            sqlx::query_as("SELECT open_turn_id, turn_started_at FROM threads WHERE id = $1 FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((Some(open), started)) = row else {
            return Ok(None);
        };
        if open != turn_id {
            return Ok(None);
        }
        let totals: LedgerTotals = sqlx::query_as(
            "SELECT COALESCE(sum(input_tokens), 0)::bigint AS input_tokens,
                    COALESCE(sum(output_tokens), 0)::bigint AS output_tokens,
                    COALESCE(sum(cache_read_tokens), 0)::bigint AS cache_read_tokens,
                    COALESCE(sum(cache_write_tokens), 0)::bigint AS cache_write_tokens,
                    count(*)::bigint AS model_calls,
                    COALESCE(sum(cost_usd_micros), 0)::bigint AS cost_usd_micros
             FROM usage_ledger WHERE thread_id = $1 AND turn_id = $2 AND kind = 'model'",
        )
        .bind(thread_id)
        .bind(turn_id)
        .fetch_one(&mut *tx)
        .await?;
        let duration_ms = started
            .map(|s| u64::try_from((Utc::now() - s).num_milliseconds()).unwrap_or(0))
            .unwrap_or(0);
        let mut committed = Committed::none();
        let completed = NewEvent::control(
            Some(turn_id),
            &EventData::TurnCompleted(TurnCompleted {
                status: TurnStatus::Failed,
                error: Some(error),
                aborted_by: None,
                usage: Some(totals.to_turn_usage()),
                harness_usage: None,
                duration_ms,
            }),
        )?;
        append_into(&mut tx, thread_id, &completed, &mut committed).await?;
        cancel_turn(
            &mut tx,
            thread_id,
            turn_id,
            &ResolvedBy::TurnClosed,
            &mut committed,
        )
        .await?;
        sqlx::query("UPDATE threads SET recovery_turn_id = $2 WHERE id = $1")
            .bind(thread_id)
            .bind(turn_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// The daemon completed a turn: resolve any approval of it still pending
    /// as `cancelled` by `daemon` (the run that asked has ended).
    pub async fn cancel_turn_approvals(&self, thread_id: Uuid, turn_id: Uuid) -> StoreResult<Committed> {
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        cancel_turn(&mut tx, thread_id, turn_id, &ResolvedBy::Daemon, &mut committed).await?;
        tx.commit().await?;
        Ok(committed)
    }

    /// Record a new daemon boot: `daemon_boot_id` and `acked_event_n = 0`.
    pub async fn set_daemon_boot(&self, thread_id: Uuid, boot_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE threads SET daemon_boot_id = $2, acked_event_n = 0
             WHERE id = $1 AND daemon_boot_id IS DISTINCT FROM $2",
        )
        .bind(thread_id)
        .bind(boot_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Store an abort of `turn`, for the next `welcome`, if that turn is
    /// still open. `delivered`: it reached a connected daemon, which starts
    /// the abort clock.
    pub async fn set_pending_abort(
        &self,
        thread_id: Uuid,
        turn: Uuid,
        abort: &nanode_proto::daemon::Abort,
        delivered: bool,
    ) -> StoreResult<()> {
        let value = serde_json::to_value(abort).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        sqlx::query(
            "UPDATE threads SET pending_abort = $3,
               abort_requested_at = CASE WHEN $4 THEN COALESCE(abort_requested_at, now())
                                         ELSE abort_requested_at END
             WHERE id = $1 AND open_turn_id = $2",
        )
        .bind(thread_id)
        .bind(turn)
        .bind(value)
        .bind(delivered)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A `welcome` carried the pending abort: its clock starts now, unless
    /// it already runs.
    pub async fn abort_delivered(&self, thread_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE threads SET abort_requested_at = COALESCE(abort_requested_at, now())
             WHERE id = $1 AND pending_abort IS NOT NULL AND open_turn_id IS NOT NULL",
        )
        .bind(thread_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The daemon confirmed a `welcome` that carried the pending abort.
    pub async fn clear_pending_abort(&self, thread_id: Uuid) -> StoreResult<()> {
        sqlx::query("UPDATE threads SET pending_abort = NULL WHERE id = $1 AND pending_abort IS NOT NULL")
            .bind(thread_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Take the turn owed a recovery trigger, clearing it, so the trigger is
    /// appended at most once.
    pub async fn take_recovery_turn(&self, thread_id: Uuid) -> StoreResult<Option<Uuid>> {
        Ok(sqlx::query_scalar(
            "UPDATE threads t SET recovery_turn_id = NULL
             FROM (SELECT id, recovery_turn_id FROM threads WHERE id = $1 FOR UPDATE) old
             WHERE t.id = old.id AND old.recovery_turn_id IS NOT NULL
             RETURNING old.recovery_turn_id",
        )
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Threads in `state`, for the tick.
    pub async fn threads_in_state(&self, state: &str) -> StoreResult<Vec<super::ThreadRow>> {
        let sql = format!(
            "SELECT {} FROM threads WHERE state = $1 ORDER BY waiting_for_slot_at NULLS LAST, state_since",
            super::THREAD_COLS
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(state)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Threads with an open turn, for the turn limits.
    pub async fn threads_with_open_turn(&self) -> StoreResult<Vec<(super::ThreadRow, i32)>> {
        let sql = format!(
            "SELECT {}, COALESCE((SELECT max_turn_secs FROM user_settings s WHERE s.user_id = threads.user_id), 7200)
               AS max_turn_secs
             FROM threads WHERE open_turn_id IS NOT NULL",
            super::THREAD_COLS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|r| {
                use sqlx::Row;
                Ok((
                    <super::ThreadRow as sqlx::FromRow<_>>::from_row(r)?,
                    r.try_get::<i32, _>("max_turn_secs")?,
                ))
            })
            .collect()
    }

    /// Threads the reaper wakes: `cold` threads with inputs waiting, and
    /// `failed` threads with an input newer than the failure (a new message
    /// retries; the inputs that were waiting when the thread failed do not
    /// by themselves, or a thread that cannot start would loop). Longest
    /// waiting for a slot first.
    pub async fn threads_to_wake(&self) -> StoreResult<Vec<super::ThreadRow>> {
        let sql = format!(
            "SELECT {} FROM threads t
             WHERE t.last_input_seq > t.delivered_input_seq
               AND (t.state = 'cold'
                    OR (t.state = 'failed' AND t.last_input_seq > COALESCE(
                          (SELECT max(seq) FROM events e WHERE e.thread_id = t.id AND e.type = 'thread.state'), 0)))
             ORDER BY t.waiting_for_slot_at NULLS LAST, t.state_since",
            super::THREAD_COLS
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// `active` threads whose current sandbox has not been seen for
    /// `after` (or never, and the thread has been active that long).
    pub async fn unseen_active(&self, after: Duration) -> StoreResult<Vec<super::ThreadRow>> {
        let sql = format!(
            "SELECT {} FROM threads t
             WHERE t.state = 'active'
               AND t.state_since < now() - make_interval(secs => $1)
               AND COALESCE((SELECT s.last_seen_at FROM sandboxes s
                              WHERE s.thread_id = t.id AND s.generation = t.generation), t.state_since)
                   < now() - make_interval(secs => $1)",
            super::THREAD_COLS
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(after.as_secs_f64())
            .fetch_all(&self.pool)
            .await?)
    }

    /// `waking` threads past their deadline.
    pub async fn overdue_waking(&self) -> StoreResult<Vec<super::ThreadRow>> {
        let sql = format!(
            "SELECT {} FROM threads WHERE state = 'waking' AND state_deadline < now()",
            super::THREAD_COLS
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }
}
