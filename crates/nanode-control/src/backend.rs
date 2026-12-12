//! [`ProxyBackend`] over the store: what the model and git proxies ask of
//! the database.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::core::Core;
use crate::seams::{
    GateError, ModelCall, ProxyBackend, PushedBranch, RefUpdate, RepoAccess, RepoName, ThreadGrant,
    UserCredential,
};
use crate::store::StoreError;
use crate::tokens::Claims;

/// The proxies' view of the control plane.
#[derive(Debug, Clone)]
pub struct StoreBackend {
    core: Core,
}

impl StoreBackend {
    /// A backend over the shared state.
    pub fn new(core: Core) -> Self {
        Self { core }
    }

    /// The budget check before a model call, as at `now` (data-model.md,
    /// Usage): the thread's model and sandbox cost against
    /// `thread_budget_usd_micros`, and the user's model, sandbox and storage
    /// cost in the calendar month (UTC) of `now` against
    /// `monthly_budget_usd_micros`; 0 is no budget. Settings are read on
    /// every call, so a raised budget counts at once. Over budget, the
    /// thread posts one `budget_exceeded` notice per budget period: per
    /// thread budget amount, and per month and amount, each remembered on
    /// its own. A call refused for a budget whose notice is already posted
    /// writes nothing and takes no lock.
    pub async fn check_budget_at(&self, grant: &ThreadGrant, now: DateTime<Utc>) -> Result<(), GateError> {
        let store = &self.core.store;
        let settings = store.settings(grant.user_id).await.map_err(unavailable)?;
        let Some(settings) = settings else {
            return Ok(());
        };
        let (thread_limit, month_limit) = (
            settings.thread_budget_usd_micros,
            settings.monthly_budget_usd_micros,
        );
        if thread_limit <= 0 && month_limit <= 0 {
            return Ok(());
        }
        let Some(state) = store
            .budget_state(grant.thread_id, grant.user_id)
            .await
            .map_err(unavailable)?
        else {
            return Ok(());
        };
        let mut spent_budget = None;
        if thread_limit > 0 && state.spent >= thread_limit {
            spent_budget = Some(Spent::Thread { limit: thread_limit });
        }
        if spent_budget.is_none() && month_limit > 0 {
            let spent = store
                .month_spend_at(grant.user_id, now)
                .await
                .map_err(unavailable)?;
            if spent >= month_limit {
                spent_budget = Some(Spent::Month {
                    limit: month_limit,
                    now,
                });
            }
        }
        let Some(budget) = spent_budget else {
            return Ok(());
        };
        let (month, period) = (matches!(budget, Spent::Month { .. }), budget.period());
        let posted_before = if month {
            &state.month_notice
        } else {
            &state.thread_notice
        };
        if posted_before.as_deref() == Some(period.as_str()) {
            return Err(GateError::BudgetExceeded);
        }
        let message = budget.message();
        let thread_id = grant.thread_id;
        let posted = self
            .core
            .commit_events(thread_id, move |store| async move {
                store
                    .post_budget_notice(thread_id, month, &period, &message)
                    .await
            })
            .await;
        if let Err(e) = posted {
            tracing::warn!(%thread_id, error = %e, "posting the budget notice failed");
        }
        Err(GateError::BudgetExceeded)
    }
}

/// A budget found spent.
enum Spent {
    /// The thread's own.
    Thread { limit: i64 },
    /// The user's for the month holding `now`.
    Month { limit: i64, now: DateTime<Utc> },
}

impl Spent {
    /// The period the notice is posted once for.
    fn period(&self) -> String {
        match self {
            Self::Thread { limit } => format!("thread:{limit}"),
            Self::Month { limit, now } => format!("month:{}:{limit}", now.format("%Y-%m")),
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Thread { limit } => format!(
                "This thread's budget of {} is spent. Raise it in settings to carry on.",
                dollars(*limit)
            ),
            Self::Month { limit, now } => format!(
                "Your monthly budget of {} for {} is spent. Raise it in settings to carry on.",
                dollars(*limit),
                now.format("%B %Y")
            ),
        }
    }
}

/// Micro-dollars as dollars and cents, rounded up to the cent (`$1.50`).
fn dollars(micros: i64) -> String {
    let cents = (micros.max(0) + 9_999) / 10_000;
    format!("${}.{:02}", cents / 100, cents % 100)
}

fn unavailable(e: StoreError) -> GateError {
    tracing::warn!(error = %e, "proxy backend: database failure");
    GateError::Unavailable
}

#[async_trait]
impl ProxyBackend for StoreBackend {
    async fn authorize(&self, claims: &Claims) -> Result<ThreadGrant, GateError> {
        let thread = self
            .core
            .store
            .thread(claims.thread_id)
            .await
            .map_err(unavailable)?
            .ok_or(GateError::Unauthorized)?;
        if thread.user_id != claims.user_id || thread.generation != claims.generation {
            return Err(GateError::Unauthorized);
        }
        if !thread.state().admits_daemon() {
            return Err(GateError::ThreadNotRunning);
        }
        // The model and git proxies serve nothing of an account being
        // deleted.
        if self
            .core
            .store
            .account_deleting(thread.user_id)
            .await
            .map_err(unavailable)?
        {
            return Err(GateError::ThreadNotRunning);
        }
        Ok(ThreadGrant {
            thread_id: thread.id,
            user_id: thread.user_id,
            model: thread.model.clone(),
            effort: thread.effort.clone(),
            repo: thread.repo().map(|r| RepoName {
                owner: r.owner,
                name: r.name,
            }),
            harness: thread.harness(),
        })
    }

    async fn check_budget(&self, grant: &ThreadGrant) -> Result<(), GateError> {
        self.check_budget_at(grant, Utc::now()).await
    }

    async fn record_model_call(&self, call: ModelCall) -> Result<(), GateError> {
        let thread_id = call.thread_id;
        let thread = self
            .core
            .store
            .record_model_call(&call)
            .await
            .map_err(unavailable)?;
        if let Some(thread) = thread {
            self.core.hub.thread_patch(&thread.to_api(), thread.user_id);
        }
        tracing::debug!(%thread_id, status = call.status, "model call recorded");
        Ok(())
    }

    async fn model_credential(
        &self,
        user_id: Uuid,
        provider: &nanode_proto::ModelProvider,
    ) -> Result<UserCredential, GateError> {
        crate::model_accounts::credential(&self.core, user_id, provider)
            .await
            .map_err(|e| {
                tracing::warn!(%user_id, provider = provider.as_str(), error = %e, "proxy backend: no model credential");
                GateError::Unavailable
            })
    }

    async fn key_credential(
        &self,
        user_id: Uuid,
        provider: &nanode_proto::ModelProvider,
    ) -> Result<UserCredential, GateError> {
        crate::model_accounts::key_credential(&self.core, user_id, provider)
            .await
            .map_err(|e| {
                tracing::warn!(%user_id, provider = provider.as_str(), error = %e, "proxy backend: no model key");
                GateError::Unavailable
            })
    }

    async fn plan_used_up(
        &self,
        user_id: Uuid,
        provider: &nanode_proto::ModelProvider,
        stored: &[u8],
        resets_at: DateTime<Utc>,
    ) {
        match self
            .core
            .store
            .model_plan_limited(user_id, provider.as_str(), stored, resets_at)
            .await
        {
            Ok(true) => {
                tracing::info!(%user_id, provider = provider.as_str(), %resets_at, "a plan is used up")
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(%user_id, error = %e, "marking a used-up plan failed"),
        }
    }

    async fn credential_refused(&self, user_id: Uuid, provider: &nanode_proto::ModelProvider, stored: &[u8]) {
        match self
            .core
            .store
            .model_account_refused(user_id, provider.as_str(), stored)
            .await
        {
            Ok(true) => {
                tracing::info!(%user_id, provider = provider.as_str(), "the provider refused a model account");
                // Claude Code threads fall back to this key: they learn it
                // is gone before they reach for it.
                if *provider == nanode_proto::ModelProvider::Anthropic {
                    crate::model_accounts::claude_plan::tell_daemons(&self.core, user_id).await;
                }
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(%user_id, error = %e, "marking a refused model account failed"),
        }
    }

    async fn credential_expired(&self, user_id: Uuid, provider: &nanode_proto::ModelProvider, stored: &[u8]) {
        match self
            .core
            .store
            .model_account_token_expired(user_id, provider.as_str(), stored)
            .await
        {
            Ok(true) => {
                tracing::info!(%user_id, provider = provider.as_str(), "the provider refused a plan's access token; it is refreshed next")
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(%user_id, error = %e, "marking a plan's access token expired failed"),
        }
    }

    async fn repo_access(&self, user_id: Uuid, repo: &RepoName) -> Result<RepoAccess, GateError> {
        crate::github::access::repo_access(&self.core, user_id, repo)
            .await
            .map_err(unavailable)
    }

    async fn pushed(
        &self,
        thread_id: Uuid,
        repo: &RepoName,
        branches: &[PushedBranch],
        answered_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), GateError> {
        let (repo, branches) = (repo.full_name(), branches.to_vec());
        self.core
            .commit_events(thread_id, move |store| async move {
                store
                    .record_pushed_branches(thread_id, &repo, &branches, answered_at)
                    .await
            })
            .await
            .map(drop)
            .map_err(unavailable)
    }

    async fn push_approved(
        &self,
        thread_id: Uuid,
        update: &RefUpdate<'_>,
    ) -> Result<Option<Uuid>, GateError> {
        self.core
            .store
            .use_push_approval(thread_id, update)
            .await
            .map_err(unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_read_in_dollars() {
        assert_eq!(dollars(5_000_000), "$5.00");
        assert_eq!(dollars(30_000), "$0.03");
        assert_eq!(dollars(1), "$0.01");
        assert_eq!(dollars(123_450_000), "$123.45");
    }

    #[test]
    fn each_budget_has_its_own_period() {
        let now = DateTime::parse_from_rfc3339("2026-12-03T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(Spent::Thread { limit: 30_000 }.period(), "thread:30000");
        assert_eq!(
            Spent::Month { limit: 30_000, now }.period(),
            "month:2026-12:30000"
        );
        assert!(
            Spent::Month { limit: 30_000, now }
                .message()
                .contains("December 2026")
        );
    }
}
