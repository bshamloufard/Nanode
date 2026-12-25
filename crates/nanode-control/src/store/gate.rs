//! What the proxies let a thread's call through on: the thread as it is
//! now, and the budgets it is held to. One read each, since every model
//! call and git request makes them.

use nanode_proto::common::{RepoRef, ThreadState};
use nanode_proto::events::{Notice, NoticeLevel};
use nanode_proto::{ErrorCode, EventData};
use serde_json::Value;
use uuid::Uuid;

use super::events::{NewEvent, append_into};
use super::{Committed, Store, StoreResult};

/// A thread as the proxies' token check reads it ([`Store::thread_gate`]).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ThreadGate {
    /// Its owner.
    pub user_id: Uuid,
    /// Its machine's generation: a token of an older one is refused.
    pub generation: i64,
    /// The model it runs on now.
    pub model: String,
    /// Its effort; `None` for the model's default.
    pub effort: Option<String>,
    /// The owner's account is being deleted.
    pub account_deleting: bool,
    state: String,
    repo: Option<Value>,
}

impl ThreadGate {
    /// The lifecycle state.
    pub fn state(&self) -> ThreadState {
        ThreadState::from(self.state.as_str())
    }

    /// The repository.
    pub fn repo(&self) -> Option<RepoRef> {
        self.repo.clone().and_then(|v| serde_json::from_value(v).ok())
    }
}

/// The budgets a thread is held to, and what the check of them needs of
/// the thread ([`Store::budgets`]).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Budgets {
    /// Micro-dollars a thread may spend; 0 is no budget.
    pub thread_limit: i64,
    /// Micro-dollars the user may spend in a month; 0 is no budget.
    pub month_limit: i64,
    /// The thread's model and sandbox cost so far.
    pub spent: i64,
    /// The thread budget whose notice was posted last (`thread:<limit>`).
    pub thread_notice: Option<String>,
    /// The monthly budget whose notice was posted last
    /// (`month:<yyyy-mm>:<limit>`).
    pub month_notice: Option<String>,
}

impl Store {
    /// The thread, as the proxies' token check needs it.
    pub async fn thread_gate(&self, thread_id: Uuid) -> StoreResult<Option<ThreadGate>> {
        Ok(sqlx::query_as(
            "SELECT t.user_id, t.generation, t.model, t.effort, t.state, t.repo,
                    EXISTS (SELECT 1 FROM account_deletions d
                            WHERE d.user_id = t.user_id AND d.completed_at IS NULL) AS account_deleting
             FROM threads t WHERE t.id = $1",
        )
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The budgets a thread of `user_id` is held to, read without a lock.
    /// `None` when the user has no settings, or the thread is gone or not
    /// the user's.
    pub async fn budgets(&self, thread_id: Uuid, user_id: Uuid) -> StoreResult<Option<Budgets>> {
        Ok(sqlx::query_as(
            "SELECT s.thread_budget_usd_micros AS thread_limit, s.monthly_budget_usd_micros AS month_limit,
                    t.model_cost_usd_micros + t.sandbox_cost_usd_micros AS spent,
                    t.budget_notice AS thread_notice, t.budget_notice_month AS month_notice
             FROM threads t JOIN user_settings s ON s.user_id = t.user_id
             WHERE t.id = $1 AND t.user_id = $2",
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
            append_into(&mut tx, thread_id, notice, &mut committed).await?;
        }
        tx.commit().await?;
        Ok(committed)
    }
}
