//! `usage_ledger` and the usage totals on `threads`, written together.

use nanode_proto::common::TurnUsage;
use uuid::Uuid;

use super::{Store, StoreResult, THREAD_COLS, ThreadRow};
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

impl Store {
    /// Write one model call to the ledger and the thread's totals in one
    /// transaction. Returns the thread after the commit (`None` if it is gone;
    /// the ledger row is then kept without a thread).
    pub async fn record_model_call(&self, call: &ModelCall) -> StoreResult<Option<ThreadRow>> {
        let mut tx = self.pool.begin().await?;
        let meta = serde_json::json!({
            "model": call.model,
            "status": call.status,
            "provider_request_id": call.provider_request_id,
            "started_at": nanode_proto::time::format_ts(&call.started_at),
        });
        let thread_exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM threads WHERE id = $1)")
            .bind(call.thread_id)
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO usage_ledger (user_id, thread_id, turn_id, kind, input_tokens, output_tokens,
               cache_read_tokens, cache_write_tokens, cost_usd_micros, ts, meta)
             VALUES ($1, $2, $3, 'model', $4, $5, $6, $7, $8, $9, $10)",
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
             WHERE id = $1
             RETURNING {THREAD_COLS}"
        );
        let thread = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(call.thread_id)
            .bind(call.usage.input_tokens)
            .bind(call.usage.output_tokens)
            .bind(call.usage.cache_read_tokens)
            .bind(call.usage.cache_write_tokens)
            .bind(call.cost_usd_micros)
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

    /// The user's spend this calendar month (UTC), every meter.
    pub async fn month_spend(&self, user_id: Uuid) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(
            "SELECT COALESCE(sum(cost_usd_micros), 0)::bigint FROM usage_ledger
             WHERE user_id = $1 AND ts >= date_trunc('month', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?)
    }
}
