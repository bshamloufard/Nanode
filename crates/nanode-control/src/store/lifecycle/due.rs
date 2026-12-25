//! What the reaper's tick and sweep find due.

use std::time::Duration;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::pause::{WARM_DUE, WARM_DUE_AT};
use super::secs;
use crate::store::{Store, StoreResult, THREAD_COLS, ThreadRow};

/// What the reaper's first query found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DueThreads {
    /// Threads some step of the tick may act on now, and accounts being
    /// deleted that are not waiting for their next try.
    pub due: i64,
    /// Threads `waking`, `active`, `pausing`, `archiving` or `deleting`.
    pub busy: i64,
    /// When the next `warm` thread ages past its `warm_to_cold_secs`; the
    /// tick makes it sooner for later work it knows of (a webhook's, an
    /// account deletion's next try).
    pub next_at: Option<DateTime<Utc>>,
}

/// A `failed` thread wakes only for an input newer than its failure: the
/// inputs that were waiting when it failed would make a thread that cannot
/// start loop.
const FAILED_WAKES: &str = "t.state = 'failed' AND t.last_input_seq > t.delivered_input_seq
      AND t.last_input_seq > COALESCE(
      (SELECT max(seq) FROM events e WHERE e.thread_id = t.id AND e.type = 'thread.state'), 0)";

impl Store {
    /// Take the re-drive of a thread in `state` past its deadline: the
    /// deadline moves on and the attempt is counted, so a concurrent tick
    /// does not drive it too. The attempts so far, this one included, or
    /// `None` when another caller took it or the thread moved.
    pub async fn claim_redrive(
        &self,
        thread_id: Uuid,
        state: &str,
        deadline: Duration,
    ) -> StoreResult<Option<i32>> {
        Ok(sqlx::query_scalar(
            "UPDATE threads SET state_deadline = now() + make_interval(secs => $3),
               wake_attempts = wake_attempts + 1
             WHERE id = $1 AND state = $2 AND state_deadline < now()
             RETURNING wake_attempts",
        )
        .bind(thread_id)
        .bind(state)
        .bind(secs(deadline))
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The reaper's first query: whether any step of the tick has
    /// anything to do, whether any thread is awake or in a transition, and
    /// when the next `warm` thread ages. A queued thread is always due, so
    /// the in-process timer keeps running while anything waits.
    pub async fn due_threads(&self) -> StoreResult<DueThreads> {
        self.due_threads_besides(&[]).await
    }

    /// [`Store::due_threads`], not counting the deletions of the accounts
    /// in `waiting` (each waiting for its next try after a failed pass).
    pub async fn due_threads_besides(&self, waiting: &[Uuid]) -> StoreResult<DueThreads> {
        let sql = format!(
            "SELECT count(*) FILTER (WHERE
                      t.state IN ('waking', 'active', 'pausing', 'archiving', 'deleting')
                   OR (t.state IN ('warm', 'cold') AND t.last_input_seq > t.delivered_input_seq)
                   OR ({FAILED_WAKES})
                   OR (t.state = 'warm' AND {WARM_DUE} AND {WARM_DUE_AT} < now())
                   OR t.waiting_for_slot_at IS NOT NULL)
                      + (SELECT count(*) FROM account_deletions
                         WHERE completed_at IS NULL AND user_id <> ALL($1)),
                    count(*) FILTER (WHERE
                      t.state IN ('waking', 'active', 'pausing', 'archiving', 'deleting')),
                    min({WARM_DUE_AT}) FILTER (WHERE t.state = 'warm' AND {WARM_DUE})
             FROM threads t
             WHERE t.state <> 'cold' OR t.last_input_seq > t.delivered_input_seq
                OR t.waiting_for_slot_at IS NOT NULL"
        );
        let (due, busy, next_at): (i64, i64, Option<DateTime<Utc>>) =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(waiting)
                .fetch_one(&self.pool)
                .await?;
        Ok(DueThreads { due, busy, next_at })
    }

    /// Transitional threads (and `deleting` ones) past their deadline.
    pub async fn overdue(&self) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads
             WHERE state IN ('waking', 'pausing', 'archiving', 'deleting')
               AND COALESCE(state_deadline, state_since) < now()"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Threads the reaper wakes: `warm` and `cold` threads with inputs
    /// waiting, and `failed` threads with an input newer than the failure
    /// (a new message retries; the inputs that were waiting when the thread
    /// failed do not by themselves, or a thread that cannot start would
    /// loop). Not queued ones: [`Store::waiting_to_start`] has those, in
    /// order.
    pub async fn threads_to_wake(&self) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads t
             WHERE t.waiting_for_slot_at IS NULL
               AND ((t.state IN ('cold', 'warm') AND t.last_input_seq > t.delivered_input_seq)
                    OR ({FAILED_WAKES}))
             ORDER BY t.state_since"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// `active` threads whose current sandbox has not been seen for
    /// `after` (or never, and the thread has been active that long).
    pub async fn unseen_active(&self, after: Duration) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads t
             WHERE t.state = 'active'
               AND t.state_since < now() - make_interval(secs => $1)
               AND COALESCE((SELECT s.last_seen_at FROM sandboxes s
                              WHERE s.thread_id = t.id AND s.generation = t.generation), t.state_since)
                   < now() - make_interval(secs => $1)"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(secs(after))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Delete `daemon_requests` rows older than `ttl`. Returns how many rows
    /// went. (Artifacts past `expires_at` keep their rows; the sweep
    /// deletes their bytes: [`Store::expire_artifacts`].)
    pub async fn delete_expired(&self, ttl: Duration) -> StoreResult<u64> {
        Ok(
            sqlx::query("DELETE FROM daemon_requests WHERE created_at < now() - make_interval(secs => $1)")
                .bind(secs(ttl))
                .execute(&self.pool)
                .await?
                .rows_affected(),
        )
    }
}
