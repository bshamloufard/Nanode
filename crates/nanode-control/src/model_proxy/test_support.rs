//! Shared by the proxies' tests: an in-memory `ProxyBackend`, serving a
//! router on port 0, and an HTTP client that ignores the system proxy.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use async_trait::async_trait;
use axum::Router;
use chrono::{DateTime, Utc};
use nanode_proto::{ModelProvider, Secret};
use uuid::Uuid;

use crate::seams::{
    GateError, ModelCall, ModelCredential, PaidBy, ProxyBackend, PushedBranch, RefUpdate, RepoAccess,
    RepoName, ThreadGrant, UserCredential,
};
use crate::tokens::Claims;

/// One thread, held in memory.
pub(crate) struct MemBackend {
    pub grant: ThreadGrant,
    pub generation: AtomicI64,
    pub running: AtomicBool,
    pub over_budget: AtomicBool,
    pub calls: Mutex<Vec<ModelCall>>,
    /// The installation the thread's repository is linked through, first;
    /// empty when the user may not use it.
    pub linked: Mutex<Vec<u64>>,
    /// The access check answers that GitHub failed.
    pub access_fails: AtomicBool,
    /// Pushes GitHub accepted: thread, repository, branches.
    pub pushed: Mutex<Vec<(Uuid, String, Vec<PushedBranch>)>>,
    /// Approved, unused `push_default_branch` approvals.
    pub approvals: Mutex<Vec<MemApproval>>,
    /// What `model_credential` answers, by provider; a provider missing
    /// answers `UserCredential::None`. Anthropic starts with the user's key
    /// [`USER_KEY`].
    pub credentials: Mutex<HashMap<String, UserCredential>>,
    /// What `key_credential` answers, by provider; a provider missing
    /// answers `UserCredential::None`.
    pub keys: Mutex<HashMap<String, UserCredential>>,
    /// `plan_used_up` calls: provider, stored nonce and reset time. As the
    /// store does, each makes `model_credential` answer the provider's key
    /// from then on, or `Limited` when there is none.
    pub used_up: Mutex<Vec<UsedUp>>,
    /// `credential_refused` calls: provider and stored nonce.
    pub refused: Mutex<Vec<(String, Vec<u8>)>>,
    /// `credential_expired` calls: provider and stored nonce.
    pub expired: Mutex<Vec<(String, Vec<u8>)>>,
}

/// A `plan_used_up` call: provider, stored nonce, reset time.
pub(crate) type UsedUp = (String, Vec<u8>, DateTime<Utc>);

/// The user's Anthropic key the backend starts with.
pub(crate) const USER_KEY: &str = "sk-ant-fake-nanode-tests";
/// The nonce [`USER_KEY`] was sealed with.
pub(crate) const USER_KEY_NONCE: [u8; 12] = [1; 12];

/// The details of an approved `push_default_branch` approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemApproval {
    pub id: Uuid,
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
                effort: None,
                repo: repo.map(|(owner, name)| RepoName {
                    owner: owner.to_owned(),
                    name: name.to_owned(),
                }),
                harness: nanode_proto::Harness::Pi,
            },
            generation: AtomicI64::new(1),
            running: AtomicBool::new(true),
            over_budget: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
            linked: Mutex::new(vec![41]),
            access_fails: AtomicBool::new(false),
            pushed: Mutex::new(Vec::new()),
            approvals: Mutex::new(Vec::new()),
            credentials: Mutex::new(HashMap::from([(
                "anthropic".to_owned(),
                UserCredential::Usable(ModelCredential {
                    secret: Secret::new(USER_KEY),
                    paid_by: PaidBy::UserKey,
                    stored: Some(USER_KEY_NONCE.to_vec()),
                }),
            )])),
            keys: Mutex::new(HashMap::new()),
            used_up: Mutex::new(Vec::new()),
            refused: Mutex::new(Vec::new()),
            expired: Mutex::new(Vec::new()),
        }
    }

    /// Answer `key` for `provider`'s `key_credential` from now on.
    pub(crate) fn set_key(&self, provider: &str, key: UserCredential) {
        self.keys.lock().unwrap().insert(provider.to_owned(), key);
    }

    /// Answer `credential` for `provider` from now on.
    pub(crate) fn set_credential(&self, provider: &str, credential: UserCredential) {
        self.credentials
            .lock()
            .unwrap()
            .insert(provider.to_owned(), credential);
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

    async fn model_credential(
        &self,
        _user_id: Uuid,
        provider: &ModelProvider,
    ) -> Result<UserCredential, GateError> {
        Ok(self
            .credentials
            .lock()
            .unwrap()
            .get(provider.as_str())
            .cloned()
            .unwrap_or(UserCredential::None))
    }

    async fn key_credential(
        &self,
        _user_id: Uuid,
        provider: &ModelProvider,
    ) -> Result<UserCredential, GateError> {
        Ok(self
            .keys
            .lock()
            .unwrap()
            .get(provider.as_str())
            .cloned()
            .unwrap_or(UserCredential::None))
    }

    async fn plan_used_up(
        &self,
        _user_id: Uuid,
        provider: &ModelProvider,
        stored: &[u8],
        resets_at: DateTime<Utc>,
    ) {
        self.used_up
            .lock()
            .unwrap()
            .push((provider.as_str().to_owned(), stored.to_vec(), resets_at));
        let next = match self.keys.lock().unwrap().get(provider.as_str()) {
            Some(key @ UserCredential::Usable(_)) => key.clone(),
            _ => UserCredential::Limited { resets_at },
        };
        self.set_credential(provider.as_str(), next);
    }

    async fn credential_refused(&self, _user_id: Uuid, provider: &ModelProvider, stored: &[u8]) {
        self.refused
            .lock()
            .unwrap()
            .push((provider.as_str().to_owned(), stored.to_vec()));
    }

    async fn credential_expired(&self, _user_id: Uuid, provider: &ModelProvider, stored: &[u8]) {
        self.expired
            .lock()
            .unwrap()
            .push((provider.as_str().to_owned(), stored.to_vec()));
    }

    async fn repo_access(&self, user_id: Uuid, repo: &RepoName) -> Result<RepoAccess, GateError> {
        if self.access_fails.load(Ordering::SeqCst) {
            return Ok(RepoAccess::GitHubFailed);
        }
        let attached = self
            .grant
            .repo
            .as_ref()
            .is_some_and(|r| r.same_as(&repo.owner, &repo.name));
        let first = self.linked.lock().unwrap().first().copied();
        Ok(match first {
            Some(installation_id) if user_id == self.grant.user_id && attached => {
                RepoAccess::Allowed { installation_id }
            }
            _ => RepoAccess::Refused,
        })
    }

    async fn pushed(
        &self,
        thread_id: Uuid,
        repo: &RepoName,
        branches: &[PushedBranch],
        _answered_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), GateError> {
        self.pushed
            .lock()
            .unwrap()
            .push((thread_id, repo.full_name(), branches.to_vec()));
        Ok(())
    }

    async fn push_approved(
        &self,
        thread_id: Uuid,
        update: &RefUpdate<'_>,
    ) -> Result<Option<Uuid>, GateError> {
        if thread_id != self.grant.thread_id {
            return Ok(None);
        }
        let mut approvals = self.approvals.lock().unwrap();
        let found = approvals.iter().position(|a| {
            a.repo == update.repo
                && a.git_ref == update.git_ref
                && a.old_sha == update.old_sha
                && a.new_sha == update.new_sha
        });
        // Used once, as in the store.
        Ok(found.map(|i| approvals.remove(i).id))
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
