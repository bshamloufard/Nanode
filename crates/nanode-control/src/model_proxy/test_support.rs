//! Shared by the proxies' tests: an in-memory `ProxyBackend`, serving a
//! router on port 0, and an HTTP client that ignores the system proxy.

use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use async_trait::async_trait;
use axum::Router;
use uuid::Uuid;

use crate::seams::{GateError, ModelCall, ProxyBackend, RefUpdate, RepoName, ThreadGrant};
use crate::tokens::Claims;

/// One thread, held in memory.
pub(crate) struct MemBackend {
    pub grant: ThreadGrant,
    pub generation: AtomicI64,
    pub running: AtomicBool,
    pub over_budget: AtomicBool,
    pub calls: Mutex<Vec<ModelCall>>,
    /// Installations linked to the thread's user.
    pub linked: Mutex<Vec<u64>>,
    /// Approved, unused `push_default_branch` approvals.
    pub approvals: Mutex<Vec<MemApproval>>,
}

/// The details of an approved `push_default_branch` approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemApproval {
    pub repo: String,
    pub git_ref: String,
    pub old_sha: String,
    pub new_sha: String,
}

impl MemBackend {
    pub(crate) fn new(model: &str, repo: Option<(&str, &str)>) -> Self {
        Self {
            grant: ThreadGrant {
                thread_id: Uuid::new_v4(),
                user_id: Uuid::new_v4(),
                model: model.to_owned(),
                repo: repo.map(|(owner, name)| RepoName {
                    owner: owner.to_owned(),
                    name: name.to_owned(),
                }),
            },
            generation: AtomicI64::new(1),
            running: AtomicBool::new(true),
            over_budget: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
            linked: Mutex::new(vec![41]),
            approvals: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn calls(&self) -> Vec<ModelCall> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl ProxyBackend for MemBackend {
    async fn authorize(&self, claims: &Claims) -> Result<ThreadGrant, GateError> {
        if claims.thread_id != self.grant.thread_id
            || claims.generation != self.generation.load(Ordering::SeqCst)
        {
            return Err(GateError::Unauthorized);
        }
        if !self.running.load(Ordering::SeqCst) {
            return Err(GateError::ThreadNotRunning);
        }
        Ok(self.grant.clone())
    }

    async fn check_budget(&self, _grant: &ThreadGrant) -> Result<(), GateError> {
        if self.over_budget.load(Ordering::SeqCst) {
            Err(GateError::BudgetExceeded)
        } else {
            Ok(())
        }
    }

    async fn record_model_call(&self, call: ModelCall) -> Result<(), GateError> {
        self.calls.lock().unwrap().push(call);
        Ok(())
    }

    async fn installation_linked(&self, user_id: Uuid, installation_id: u64) -> Result<bool, GateError> {
        Ok(user_id == self.grant.user_id && self.linked.lock().unwrap().contains(&installation_id))
    }

    async fn push_approved(&self, thread_id: Uuid, update: &RefUpdate<'_>) -> Result<bool, GateError> {
        if thread_id != self.grant.thread_id {
            return Ok(false);
        }
        let mut approvals = self.approvals.lock().unwrap();
        let found = approvals.iter().position(|a| {
            a.repo == update.repo
                && a.git_ref == update.git_ref
                && a.old_sha == update.old_sha
                && a.new_sha == update.new_sha
        });
        // Used once, as in the store.
        Ok(found.map(|i| approvals.remove(i)).is_some())
    }
}

/// Serve `router` on a free loopback port for the rest of the test.
pub(crate) async fn serve(router: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    addr
}

/// A client for talking to test servers: the upstream settings, without
/// the system proxy.
pub(crate) fn client() -> reqwest::Client {
    super::upstream_http_client_builder().no_proxy().build().unwrap()
}
