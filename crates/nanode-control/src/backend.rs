//! [`ProxyBackend`] over the store: what the model and git proxies ask of
//! the database.

use async_trait::async_trait;
use uuid::Uuid;

use crate::core::Core;
use crate::seams::{GateError, ModelCall, ProxyBackend, RepoName, ThreadGrant};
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
        Ok(ThreadGrant {
            thread_id: thread.id,
            user_id: thread.user_id,
            model: thread.model.clone(),
            repo: thread.repo().map(|r| RepoName {
                owner: r.owner,
                name: r.name,
            }),
        })
    }

    async fn check_budget(&self, grant: &ThreadGrant) -> Result<(), GateError> {
        let store = &self.core.store;
        let settings = store.settings(grant.user_id).await.map_err(unavailable)?;
        let Some(settings) = settings else {
            return Ok(());
        };
        if settings.thread_budget_usd_micros > 0 {
            let spent = store
                .thread(grant.thread_id)
                .await
                .map_err(unavailable)?
                .map_or(0, |t| t.model_cost_usd_micros + t.sandbox_cost_usd_micros);
            if spent >= settings.thread_budget_usd_micros {
                return Err(GateError::BudgetExceeded);
            }
        }
        if settings.monthly_budget_usd_micros > 0 {
            let spent = store.month_spend(grant.user_id).await.map_err(unavailable)?;
            if spent >= settings.monthly_budget_usd_micros {
                return Err(GateError::BudgetExceeded);
            }
        }
        // Seat (phase 4): budget notices and pausing on a spent budget.
        Ok(())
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

    async fn installation_linked(&self, user_id: Uuid, installation_id: u64) -> Result<bool, GateError> {
        self.core
            .store
            .installation_linked(user_id, installation_id)
            .await
            .map_err(unavailable)
    }

    async fn push_approved(
        &self,
        thread_id: Uuid,
        repo: &str,
        git_ref: &str,
        new_sha: &str,
    ) -> Result<bool, GateError> {
        self.core
            .store
            .push_approved(thread_id, repo, git_ref, new_sha)
            .await
            .map_err(unavailable)
    }
}
