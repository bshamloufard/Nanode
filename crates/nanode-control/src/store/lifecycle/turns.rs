//! The open turn as the lifecycle sees it: closed when its machine is gone,
//! aborted when asked, and inputs nothing answers.

use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::common::{CancelReason, ErrorInfo, ResolvedBy, TurnStatus};
use nanode_proto::events::{InputCancelled, Notice, NoticeLevel, TurnCompleted};
use nanode_proto::{ErrorCode, EventData};
use sqlx::PgConnection;
use uuid::Uuid;

use super::secs;
use crate::store::approvals::cancel_turn;
use crate::store::events::append_into;
use crate::store::{
    Committed, LedgerTotals, NewEvent, Store, StoreError, StoreResult, THREAD_COLS, ThreadRow,
};

/// An `active` thread `t` whose daemon has left an input untaken for `$1`
/// seconds: no turn that serves an input is open, an input waits above the
/// daemon's mark, and neither an input nor the end of a turn that served one
/// has moved the idle clock since.
const UNANSWERED: &str = "t.state = 'active' AND NOT (t.open_turn_id IS NOT NULL AND t.open_turn_for_input)
      AND t.last_input_seq > t.delivered_input_seq
      AND GREATEST(t.last_used_at, t.state_since) < now() - make_interval(secs => $1)";

/// Close the open turn `turn_id` in `conn`: `turn.completed` with `status:
/// failed`, its usage from the ledger, then its open approvals resolved
/// `cancelled` by `turn_closed`. `recovery`: the turn is owed a recovery
/// trigger. `false` when `turn_id` is not the open turn.
async fn close_turn_in(
    conn: &mut PgConnection,
    thread_id: Uuid,
    turn_id: Uuid,
    error: ErrorInfo,
    recovery: bool,
    committed: &mut Committed,
) -> StoreResult<bool> {
    let row: Option<(Option<Uuid>, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT open_turn_id, turn_started_at FROM threads WHERE id = $1 FOR UPDATE")
            .bind(thread_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((Some(open), started)) = row else {
        return Ok(false);
    };
    if open != turn_id {
        return Ok(false);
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
    .fetch_one(&mut *conn)
    .await?;
    let duration_ms = started
        .map(|s| u64::try_from((Utc::now() - s).num_milliseconds()).unwrap_or(0))
        .unwrap_or(0);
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
    append_into(conn, thread_id, completed, committed).await?;
    cancel_turn(conn, thread_id, turn_id, &ResolvedBy::TurnClosed, committed).await?;
    if recovery {
        sqlx::query("UPDATE threads SET recovery_turn_id = $2 WHERE id = $1")
            .bind(thread_id)
            .bind(turn_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(true)
}

impl Store {
    /// `active` threads whose daemon has left an input untaken: no turn
    /// serving inputs is open, an input waits above the daemon's mark, and
    /// nothing has moved the idle clock for `limit` (an input, or the end of
    /// a turn that served one). Whether the daemon is connected is the
    /// caller's to check.
    pub async fn unanswered_inputs(&self, limit: Duration) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads t
             WHERE {UNANSWERED}"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(secs(limit))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Give up on the inputs the daemon of `generation` has left untaken
    /// for `limit` (see [`Store::unanswered_inputs`]): the inputs it owes a
    /// turn get an outcome (`input.cancelled`, reason `no_events`, written
    /// by the control plane), the mark passes them so they wake nothing, a
    /// turn open that serves no input is closed, and a `notice` says so.
    /// The caller then stops the thread (pause, then `failed`). Returns what
    /// was committed and the newest input's `seq`; `None` when the thread no
    /// longer qualifies.
    pub async fn give_up_inputs(
        &self,
        thread_id: Uuid,
        generation: i64,
        limit: Duration,
    ) -> StoreResult<Option<(Committed, i64)>> {
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "SELECT t.open_turn_id, t.delivered_input_seq, t.last_input_seq FROM threads t
             WHERE t.id = $2 AND t.generation = $3 AND {UNANSWERED}
             FOR UPDATE OF t"
        );
        let row: Option<(Option<Uuid>, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(secs(limit))
            .bind(thread_id)
            .bind(generation)
            .fetch_optional(&mut *tx)
            .await?;
        let Some((open, mark, last)) = row else {
            return Ok(None);
        };
        let mut committed = Committed::none();
        if let Some(turn) = open {
            let error = ErrorInfo::new(
                ErrorCode::Unavailable,
                "The sandbox did not take the thread's messages.",
            );
            close_turn_in(&mut tx, thread_id, turn, error, false, &mut committed).await?;
        }
        let owed = crate::store::events::owed_inputs(&mut tx, thread_id, None, mark).await?;
        if !owed.is_empty() {
            let cancelled = NewEvent::control(
                None,
                &EventData::InputCancelled(InputCancelled {
                    input_seqs: owed,
                    reason: CancelReason::NoEvents,
                }),
            )?;
            append_into(&mut tx, thread_id, cancelled, &mut committed).await?;
        }
        let notice = NewEvent::control(
            None,
            &EventData::Notice(Notice {
                level: NoticeLevel::Error,
                code: ErrorCode::Unavailable,
                message: "The sandbox did not take the thread's messages, so they were cancelled and the \
                          thread was stopped. A new message starts it again."
                    .to_owned(),
            }),
        )?;
        append_into(&mut tx, thread_id, notice, &mut committed).await?;
        sqlx::query("UPDATE threads SET delivered_input_seq = last_input_seq WHERE id = $1")
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some((committed, last)))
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
        let mut committed = Committed::none();
        if !close_turn_in(&mut tx, thread_id, turn_id, error, true, &mut committed).await? {
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(committed))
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

    /// Threads with an open turn, for the turn limits.
    pub async fn threads_with_open_turn(&self) -> StoreResult<Vec<(ThreadRow, i32)>> {
        let sql = format!(
            "SELECT {THREAD_COLS}, COALESCE((SELECT max_turn_secs FROM user_settings s WHERE s.user_id = threads.user_id), 7200)
               AS max_turn_secs
             FROM threads WHERE open_turn_id IS NOT NULL"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|r| {
                use sqlx::Row;
                Ok((
                    <ThreadRow as sqlx::FromRow<_>>::from_row(r)?,
                    r.try_get::<i32, _>("max_turn_secs")?,
                ))
            })
            .collect()
    }
}
