//! `usage_ledger` and the usage totals on `threads`, written together, and
//! what is read back from them: the usage endpoints and the budgets.
//!
//! Every write that adds a ledger row takes the user's row first
//! ([`lock_owner`]): the row's foreign key to `auth.users` needs it, and a
//! transaction that already held the thread's row could then deadlock with
//! the user's deletion (data-model.md, Tables).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use nanode_proto::ErrorCode;
use nanode_proto::EventData;
use nanode_proto::client::{ThreadUsage, UsageReport};
use nanode_proto::common::{TurnUsage, Usage};
use nanode_proto::events::{Notice, NoticeLevel};
use sqlx::PgConnection;
use uuid::Uuid;

use super::events::{NewEvent, append_into};
use super::{Committed, Store, StoreResult, THREAD_COLS, ThreadRow};
use crate::metering::{GIB, STORAGE_MONTH_SECS, month_start, next_month_start};
use crate::seams::ModelCall;

/// Sums of `model` ledger rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct LedgerTotals {
    /// Input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Cache reads.
    pub cache_read_tokens: i64,
    /// Cache writes.
    pub cache_write_tokens: i64,
    /// Rows.
    pub model_calls: i64,
    /// Cost.
    pub cost_usd_micros: i64,
}

fn unsigned(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

impl LedgerTotals {
    /// As a turn's `usage`.
    pub fn to_turn_usage(self) -> TurnUsage {
        TurnUsage {
            input_tokens: unsigned(self.input_tokens),
            output_tokens: unsigned(self.output_tokens),
            cache_read_tokens: unsigned(self.cache_read_tokens),
            cache_write_tokens: unsigned(self.cache_write_tokens),
            model_calls: unsigned(self.model_calls),
            model_cost_usd_micros: self.cost_usd_micros,
        }
    }
}

/// A thread as the budget check reads it ([`Store::budget_state`]).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct BudgetState {
    /// Model and sandbox cost so far.
    pub spent: i64,
    /// The thread budget whose notice was posted last (`thread:<limit>`).
    pub thread_notice: Option<String>,
    /// The monthly budget whose notice was posted last
    /// (`month:<yyyy-mm>:<limit>`).
    pub month_notice: Option<String>,
}

/// Sums of a thread's (or the deleted threads') `model` and `sandbox` rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, sqlx::FromRow)]
struct LedgerSums {
    thread_id: Option<Uuid>,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    model_calls: i64,
    model_cost_usd_micros: i64,
    sandbox_secs: i64,
    sandbox_cost_usd_micros: i64,
}

impl LedgerSums {
    fn usage(&self, stored_bytes: i64) -> Usage {
        Usage {
            input_tokens: unsigned(self.input_tokens),
            output_tokens: unsigned(self.output_tokens),
            cache_read_tokens: unsigned(self.cache_read_tokens),
            cache_write_tokens: unsigned(self.cache_write_tokens),
            model_calls: unsigned(self.model_calls),
            model_cost_usd_micros: self.model_cost_usd_micros,
            sandbox_secs: unsigned(self.sandbox_secs),
            sandbox_cost_usd_micros: self.sandbox_cost_usd_micros,
            stored_bytes: unsigned(stored_bytes),
        }
    }

    fn add(&mut self, o: &Self) {
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cache_read_tokens += o.cache_read_tokens;
        self.cache_write_tokens += o.cache_write_tokens;
        self.model_calls += o.model_calls;
        self.model_cost_usd_micros += o.model_cost_usd_micros;
        self.sandbox_secs += o.sandbox_secs;
        self.sandbox_cost_usd_micros += o.sandbox_cost_usd_micros;
    }
}

/// The sums of [`LedgerSums`], over rows the query's `WHERE` picks.
const SUMS: &str = "COALESCE(sum(input_tokens) FILTER (WHERE kind = 'model'), 0)::bigint AS input_tokens,
     COALESCE(sum(output_tokens) FILTER (WHERE kind = 'model'), 0)::bigint AS output_tokens,
     COALESCE(sum(cache_read_tokens) FILTER (WHERE kind = 'model'), 0)::bigint AS cache_read_tokens,
     COALESCE(sum(cache_write_tokens) FILTER (WHERE kind = 'model'), 0)::bigint AS cache_write_tokens,
     count(*) FILTER (WHERE kind = 'model') AS model_calls,
     COALESCE(sum(cost_usd_micros) FILTER (WHERE kind = 'model'), 0)::bigint AS model_cost_usd_micros,
     COALESCE(sum(seconds) FILTER (WHERE kind = 'sandbox'), 0)::bigint AS sandbox_secs,
     COALESCE(sum(cost_usd_micros) FILTER (WHERE kind = 'sandbox'), 0)::bigint AS sandbox_cost_usd_micros";

/// Take a key-share lock on the user's row, as the ledger's foreign key
/// would, before anything of the thread's is locked. `false` when the user
/// does not exist (being deleted): no ledger row can be written for them.
pub(super) async fn lock_owner(conn: &mut PgConnection, user_id: Uuid) -> StoreResult<bool> {
    let found: Option<i32> = sqlx::query_scalar("SELECT 1 FROM auth.users WHERE id = $1 FOR KEY SHARE")
        .bind(user_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(found.is_some())
}

/// [`lock_owner`] for the owner of a thread.
pub(super) async fn lock_thread_owner(conn: &mut PgConnection, thread_id: Uuid) -> StoreResult<bool> {
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM auth.users WHERE id = (SELECT user_id FROM threads WHERE id = $1) FOR KEY SHARE",
    )
    .bind(thread_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(found.is_some())
}

/// The bytes the thread holds in storage: every capsule blob a commit
/// recorded a size for, and every committed artifact whose bytes are not
/// deleted. (Manifests are small and not counted.)
pub(super) async fn held_bytes(conn: &mut PgConnection, thread_id: Uuid) -> StoreResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT ((SELECT COALESCE(sum(bytes), 0) FROM capsule_blobs WHERE thread_id = $1 AND bytes IS NOT NULL)
               + (SELECT COALESCE(sum(bytes), 0) FROM artifacts
                  WHERE thread_id = $1 AND stored AND NOT pending AND bytes_deleted_at IS NULL))::bigint",
    )
    .bind(thread_id)
    .fetch_one(&mut *conn)
    .await?)
}

/// The `storage` meter: when the thread now holds `bytes` (at `at`, or the
/// database's clock), write a row that closes the span since its last one
/// and set `stored_bytes`. Nothing when the bytes did not change. The
/// caller has taken [`lock_owner`] in this transaction. Returns the thread
/// when it changed.
pub(super) async fn record_storage(
    conn: &mut PgConnection,
    thread_id: Uuid,
    bytes: i64,
    at: Option<DateTime<Utc>>,
) -> StoreResult<Option<ThreadRow>> {
    // The lock first, in a statement of its own: the read after it then
    // sees the rows of a write that held the lock before.
    sqlx::query("SELECT 1 FROM threads WHERE id = $1 FOR NO KEY UPDATE")
        .bind(thread_id)
        .execute(&mut *conn)
        .await?;
    // Owner, bytes held, the last row's time, now.
    type Held = (Uuid, i64, Option<DateTime<Utc>>, DateTime<Utc>);
    let row: Option<Held> = sqlx::query_as(
        "SELECT t.user_id, t.stored_bytes,
                (SELECT max(ts) FROM usage_ledger WHERE thread_id = t.id AND kind = 'storage'),
                COALESCE($2, now())
         FROM threads t WHERE t.id = $1",
    )
    .bind(thread_id)
    .bind(at)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((user_id, held, last, now)) = row else {
        return Ok(None);
    };
    if held == bytes {
        return Ok(None);
    }
    // A thread's rows move forward in time, each after the last, so the
    // latest is always the one that says what it holds.
    let ts = match last {
        Some(last) if now <= last => last + chrono::Duration::microseconds(1),
        _ => now,
    };
    sqlx::query(
        "INSERT INTO usage_ledger (user_id, thread_id, kind, bytes, ts, span_from, span_bytes)
         VALUES ($1, $2, 'storage', $3, $4, $5, $6)",
    )
    .bind(user_id)
    .bind(thread_id)
    .bind(bytes)
    .bind(ts)
    .bind(last)
    .bind(last.map(|_| held))
    .execute(&mut *conn)
    .await?;
    let sql =
        format!("UPDATE threads SET stored_bytes = $2, rev = rev + 1 WHERE id = $1 RETURNING {THREAD_COLS}");
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(thread_id)
        .bind(bytes)
        .fetch_optional(&mut *conn)
        .await?)
}

impl Store {
    /// Write one model call to the ledger and the thread's totals in one
    /// transaction. Returns the thread after the commit (`None` if it is gone;
    /// the ledger row is then kept without a thread). The thread must still
    /// be the call's user's: a thread deleted and made again under the same
    /// id is not charged. A user who no longer exists (being deleted) gets
    /// no row, as the sandbox meter does.
    pub async fn record_model_call(&self, call: &ModelCall) -> StoreResult<Option<ThreadRow>> {
        let mut tx = self.pool.begin().await?;
        if !lock_owner(&mut tx, call.user_id).await? {
            tracing::warn!(thread_id = %call.thread_id, "model call not recorded: its user is gone");
            return Ok(None);
        }
        let meta = serde_json::json!({
            "model": call.model,
            "status": call.status,
            "provider_request_id": call.provider_request_id,
            "started_at": nanode_proto::time::format_ts(&call.started_at),
        });
        let thread_exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM threads WHERE id = $1 AND user_id = $2)")
                .bind(call.thread_id)
                .bind(call.user_id)
                .fetch_one(&mut *tx)
                .await?;
        sqlx::query(
            "INSERT INTO usage_ledger (user_id, thread_id, turn_id, kind, input_tokens, output_tokens,
               cache_read_tokens, cache_write_tokens, cost_usd_micros, ts, meta, estimated, paid_by)
             VALUES ($1, $2, $3, 'model', $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        )
        .bind(call.user_id)
        .bind(thread_exists.then_some(call.thread_id))
        .bind(call.turn_id)
        .bind(call.usage.input_tokens)
        .bind(call.usage.output_tokens)
        .bind(call.usage.cache_read_tokens)
        .bind(call.usage.cache_write_tokens)
        .bind(call.cost_usd_micros)
        .bind(call.finished_at)
        .bind(meta)
        .bind(call.estimated)
        .bind(call.paid_by.as_str())
        .execute(&mut *tx)
        .await?;
        let sql = format!(
            "UPDATE threads SET
               input_tokens = input_tokens + $2,
               output_tokens = output_tokens + $3,
               cache_read_tokens = cache_read_tokens + $4,
               cache_write_tokens = cache_write_tokens + $5,
               model_calls = model_calls + 1,
               model_cost_usd_micros = model_cost_usd_micros + $6,
               rev = rev + 1
             WHERE id = $1 AND user_id = $7
             RETURNING {THREAD_COLS}"
        );
        let thread = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(call.thread_id)
            .bind(call.usage.input_tokens)
            .bind(call.usage.output_tokens)
            .bind(call.usage.cache_read_tokens)
            .bind(call.usage.cache_write_tokens)
            .bind(call.cost_usd_micros)
            .bind(call.user_id)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(thread)
    }

    /// The sum of the turn's `model` ledger rows.
    pub async fn turn_usage(&self, thread_id: Uuid, turn_id: Uuid) -> StoreResult<LedgerTotals> {
        Ok(sqlx::query_as(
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
        .fetch_one(&self.pool)
        .await?)
    }

    /// The thread now holds `bytes` in storage (at `at`, or now): the
    /// `storage` meter's row and `stored_bytes`, when it changed.
    pub async fn storage_changed(
        &self,
        thread_id: Uuid,
        bytes: i64,
        at: Option<DateTime<Utc>>,
    ) -> StoreResult<Option<ThreadRow>> {
        let mut tx = self.pool.begin().await?;
        if !lock_thread_owner(&mut tx, thread_id).await? {
            return Ok(None);
        }
        let thread = record_storage(&mut tx, thread_id, bytes, at).await?;
        tx.commit().await?;
        Ok(thread)
    }

    /// The thread's objects in storage are all deleted: it holds nothing.
    pub async fn storage_cleared(&self, thread_id: Uuid) -> StoreResult<()> {
        self.storage_changed(thread_id, 0, None).await.map(drop)
    }

    /// What the user's storage cost over `[from, to)`: the byte-seconds of
    /// every span the `storage` rows close, and of each thread's open span
    /// up to `to`, at the configured price per GiB-month. Exact (numeric)
    /// until the one rounding at the end.
    pub async fn storage_cost(
        &self,
        user_id: Uuid,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> StoreResult<i64> {
        let price = self.meter().rates().storage_micros_per_gib_month();
        Ok(sqlx::query_scalar(
            "SELECT COALESCE(round(sum(bs) * $4::numeric / $5::numeric), 0)::bigint FROM (
               SELECT span_bytes::numeric * extract(epoch FROM (LEAST(ts, $3) - GREATEST(span_from, $2))) AS bs
               FROM usage_ledger
               WHERE user_id = $1 AND kind = 'storage' AND span_bytes > 0 AND ts > $2 AND span_from < $3
               UNION ALL
               SELECT t.stored_bytes::numeric * extract(epoch FROM ($3 - GREATEST(l.last_ts, $2)))
               FROM threads t
               CROSS JOIN LATERAL (SELECT max(ts) AS last_ts FROM usage_ledger
                                   WHERE thread_id = t.id AND kind = 'storage') l
               WHERE t.user_id = $1 AND t.stored_bytes > 0 AND l.last_ts < $3
             ) spans WHERE bs > 0",
        )
        .bind(user_id)
        .bind(from)
        .bind(to)
        .bind(price)
        .bind(GIB * STORAGE_MONTH_SECS)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The user's spend in the calendar month (UTC) holding `at`, up to
    /// `at`: model and sandbox rows, and storage.
    pub async fn month_spend_at(&self, user_id: Uuid, at: DateTime<Utc>) -> StoreResult<i64> {
        let start = month_start(at);
        let rows: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(cost_usd_micros), 0)::bigint FROM usage_ledger
             WHERE user_id = $1 AND ts >= $2 AND ts < $3",
        )
        .bind(user_id)
        .bind(start)
        .bind(next_month_start(at))
        .fetch_one(&self.pool)
        .await?;
        let storage = self.storage_cost(user_id, start, at).await?;
        Ok(rows.saturating_add(storage))
    }

    /// The user's spend this calendar month (UTC), every meter.
    pub async fn month_spend(&self, user_id: Uuid) -> StoreResult<i64> {
        self.month_spend_at(user_id, Utc::now()).await
    }

    /// `GET /v1/threads/{id}/usage`: the thread's ledger rows, summed, and
    /// what it holds in storage now.
    pub async fn thread_ledger_usage(&self, thread: &ThreadRow) -> StoreResult<Usage> {
        let sql = format!("SELECT NULL::uuid AS thread_id, {SUMS} FROM usage_ledger WHERE thread_id = $1");
        let sums: LedgerSums = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(thread.id)
            .fetch_one(&self.pool)
            .await?;
        Ok(sums.usage(thread.stored_bytes))
    }

    /// `GET /v1/usage`: the user's ledger rows with `ts` in `[from, to)`, per
    /// thread, and their total. A thread's `stored_bytes` is what it holds
    /// now. Threads deleted (or being deleted) are not listed; their rows
    /// count in the total.
    pub async fn usage_report(
        &self,
        user_id: Uuid,
        from: Option<DateTime<Utc>>,
        to: Option<DateTime<Utc>>,
    ) -> StoreResult<UsageReport> {
        let sql = format!(
            "SELECT thread_id, {SUMS} FROM usage_ledger
             WHERE user_id = $1 AND ($2::timestamptz IS NULL OR ts >= $2) AND ($3::timestamptz IS NULL OR ts < $3)
             GROUP BY thread_id"
        );
        let sums: Vec<LedgerSums> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .bind(from)
            .bind(to)
            .fetch_all(&self.pool)
            .await?;
        let threads: Vec<(Uuid, String, i64)> = sqlx::query_as(
            "SELECT id, title, stored_bytes FROM threads
             WHERE user_id = $1 AND state <> 'deleting'
             ORDER BY last_activity_at DESC, id",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        let mut total = LedgerSums::default();
        for s in &sums {
            total.add(s);
        }
        let by_thread: HashMap<Uuid, LedgerSums> = sums
            .into_iter()
            .filter_map(|s| s.thread_id.map(|id| (id, s)))
            .collect();
        let mut stored_total = 0i64;
        let threads = threads
            .into_iter()
            .map(|(thread_id, title, stored)| {
                stored_total = stored_total.saturating_add(stored);
                ThreadUsage {
                    thread_id,
                    title,
                    usage: by_thread
                        .get(&thread_id)
                        .copied()
                        .unwrap_or_default()
                        .usage(stored),
                }
            })
            .collect();
        Ok(UsageReport {
            total: total.usage(stored_total),
            threads,
        })
    }

    /// What the budget check needs of a thread of `user_id`, read without a
    /// lock: its spend and the budget notices it has posted. `None` when
    /// the thread is gone or not the user's.
    pub async fn budget_state(&self, thread_id: Uuid, user_id: Uuid) -> StoreResult<Option<BudgetState>> {
        Ok(sqlx::query_as(
            "SELECT model_cost_usd_micros + sandbox_cost_usd_micros AS spent,
                    budget_notice AS thread_notice, budget_notice_month AS month_notice
             FROM threads WHERE id = $1 AND user_id = $2",
        )
        .bind(thread_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Post the `budget_exceeded` notice for a budget `period` (for example
    /// `thread:5000000`, or `month:2026-12:5000000` with `month` set)
    /// unless the thread already posted it. The thread budget's notice and
    /// the month's are remembered apart.
    pub async fn post_budget_notice(
        &self,
        thread_id: Uuid,
        month: bool,
        period: &str,
        message: &str,
    ) -> StoreResult<Committed> {
        let mut tx = self.pool.begin().await?;
        let sql = if month {
            "UPDATE threads SET budget_notice_month = $2
             WHERE id = $1 AND state <> 'deleting' AND budget_notice_month IS DISTINCT FROM $2"
        } else {
            "UPDATE threads SET budget_notice = $2
             WHERE id = $1 AND state <> 'deleting' AND budget_notice IS DISTINCT FROM $2"
        };
        let marked = sqlx::query(sql)
            .bind(thread_id)
            .bind(period)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let mut committed = Committed::none();
        if marked == 1 {
            let notice = NewEvent::control(
                None,
                &EventData::Notice(Notice {
                    level: NoticeLevel::Warning,
                    code: ErrorCode::BudgetExceeded,
                    message: message.to_owned(),
                }),
            )?;
            append_into(&mut tx, thread_id, &notice, &mut committed).await?;
        }
        tx.commit().await?;
        Ok(committed)
    }
}
