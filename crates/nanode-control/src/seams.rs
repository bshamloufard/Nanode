//! The seams between the control-plane core and the proxies.
//!
//! The model proxy and the git proxy never touch the database; they ask a
//! [`ProxyBackend`]. The core never speaks to GitHub; it asks a
//! [`GitHubApi`]. Each side is tested against a small implementation of the
//! other's trait.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::tokens::Claims;

/// A GitHub repository, `owner/name`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoName {
    /// The account that owns it.
    pub owner: String,
    /// Its name.
    pub name: String,
}

impl RepoName {
    /// `owner/name`.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// GitHub compares owner and name without regard to case.
    pub fn same_as(&self, owner: &str, name: &str) -> bool {
        self.owner.eq_ignore_ascii_case(owner) && self.name.eq_ignore_ascii_case(name)
    }
}

/// What a valid proxy or git token entitles its bearer to, read from the
/// database at the moment of the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadGrant {
    /// The thread the token speaks for.
    pub thread_id: Uuid,
    /// Its owner.
    pub user_id: Uuid,
    /// The model the thread may call: the one it runs on now, never a
    /// change still waiting for the thread to be idle.
    pub model: String,
    /// The effort its calls run at; `None` leaves each call's own.
    pub effort: Option<String>,
    /// The thread's repository, if it has one.
    pub repo: Option<RepoName>,
    /// The program that runs the thread's agent. A `claude_code` thread's
    /// calls run only on the user's own key (decision 0032).
    pub harness: nanode_proto::Harness,
}

/// Why a proxy call was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    /// The token's generation is not current, or the thread is gone.
    /// Answer 401 (`proxy_unauthorized` or `unauthorized`).
    #[error("token no longer valid for this thread")]
    Unauthorized,
    /// The thread is not `waking`, `active` or `pausing`. Answer 403
    /// `thread_not_running`.
    #[error("thread is not running")]
    ThreadNotRunning,
    /// The thread's or the month's budget is spent. Answer 402
    /// `budget_exceeded`.
    #[error("budget exceeded")]
    BudgetExceeded,
    /// The backend failed. Answer 503 `unavailable`.
    #[error("backend unavailable")]
    Unavailable,
}

/// Token counts of one model call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModelUsage {
    /// Uncached input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Input tokens read from the cache.
    pub cache_read_tokens: i64,
    /// Input tokens written to the cache.
    pub cache_write_tokens: i64,
}

/// Who paid for a model call (data-model.md, `usage_ledger.paid_by`;
/// decision 0031, rule 9). Always the user: Nanode holds no model key of
/// its own (decision 0033). The ledger's `server`, from rows written while
/// an operator's key ran calls, is never written now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaidBy {
    /// The user's own API key: priced at list price, counted toward the
    /// user's budgets.
    UserKey,
    /// The user's ChatGPT plan: costs nothing in Nanode's figures.
    Plan,
}

impl PaidBy {
    /// The ledger's value.
    pub fn as_str(self) -> &'static str {
        match self {
            PaidBy::UserKey => "user_key",
            PaidBy::Plan => "plan",
        }
    }
}

/// The credential the model proxy adds to one call.
#[derive(Debug, Clone)]
pub struct ModelCredential {
    /// The key or access token. Never logged.
    pub secret: nanode_proto::Secret,
    /// Who pays.
    pub paid_by: PaidBy,
    /// For a user's stored credential, the nonce it was sealed with, which
    /// names this write of it ([`ProxyBackend::credential_refused`]).
    pub stored: Option<Vec<u8>>,
}

/// What a user has for one provider, as the model proxy asks it.
#[derive(Debug, Clone)]
pub enum UserCredential {
    /// Nothing of theirs: refuse the call with `model_account_missing`.
    None,
    /// Their plan or key, ready to use.
    Usable(ModelCredential),
    /// What they have the provider no longer accepts: refuse the call with
    /// `model_account_missing`.
    Refused,
    /// Their plan is used up until `resets_at`, and they have no key of
    /// their own to go on with: refuse the call with the final usage-limit
    /// answer (daemon-protocol.md, Model proxy).
    Limited {
        /// When the plan is usable again.
        resets_at: DateTime<Utc>,
    },
}

/// One finished model call, for the usage ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCall {
    /// The thread that made it.
    pub thread_id: Uuid,
    /// The thread's owner.
    pub user_id: Uuid,
    /// The turn it belongs to, from the forwarder's `x-nanode-turn` header.
    pub turn_id: Option<Uuid>,
    /// The model called.
    pub model: String,
    /// Tokens seen before the call ended, however it ended.
    pub usage: ModelUsage,
    /// Cost from the price table, in micro-dollars.
    pub cost_usd_micros: i64,
    /// The provider's HTTP status, or 0 when it never answered.
    pub status: u16,
    /// The provider's request id, for support.
    pub provider_request_id: Option<String>,
    /// When the proxy received the call.
    pub started_at: DateTime<Utc>,
    /// When it ended.
    pub finished_at: DateTime<Utc>,
    /// Whether the call was cut short before the provider's final usage, so
    /// part of `usage` is the proxy's estimate (data-model.md, Usage).
    pub estimated: bool,
    /// Who paid for it.
    pub paid_by: PaidBy,
}

/// What the proxies need from the rest of the control plane.
#[async_trait]
pub trait ProxyBackend: Send + Sync {
    /// Check a verified token against the thread as it is now: the thread
    /// exists, the token's generation is current, the thread is running.
    async fn authorize(&self, claims: &Claims) -> Result<ThreadGrant, GateError>;

    /// Refuse when the thread's or the user's monthly budget is spent.
    async fn check_budget(&self, grant: &ThreadGrant) -> Result<(), GateError>;

    /// Write one model call to the ledger and the thread's totals.
    async fn record_model_call(&self, call: ModelCall) -> Result<(), GateError>;

    /// The user's credential for `provider`: their plan while it is usable
    /// (a ChatGPT sign-in refreshed first when about to expire), else their
    /// own key (decision 0033).
    async fn model_credential(
        &self,
        user_id: Uuid,
        provider: &nanode_proto::ModelProvider,
    ) -> Result<UserCredential, GateError>;

    /// The user's own API key for `provider` alone, for the call a used-up
    /// plan hands over.
    async fn key_credential(
        &self,
        user_id: Uuid,
        provider: &nanode_proto::ModelProvider,
    ) -> Result<UserCredential, GateError>;

    /// The provider found the user's plan, whose credential is sealed with
    /// `stored`, used up until `resets_at` (already bounded): mark it
    /// `limited`, unless it was replaced since.
    async fn plan_used_up(
        &self,
        user_id: Uuid,
        provider: &nanode_proto::ModelProvider,
        stored: &[u8],
        resets_at: DateTime<Utc>,
    );

    /// The provider refused the user's stored credential sealed with
    /// `stored` (a [`ModelCredential::stored`]): the account needs signing
    /// in again, unless it was replaced since.
    async fn credential_refused(&self, user_id: Uuid, provider: &nanode_proto::ModelProvider, stored: &[u8]);

    /// The provider refused a ChatGPT plan's access token sealed with
    /// `stored` (401): the next call refreshes it rather than giving up on
    /// the sign-in, since a token can lapse between the check and the call.
    async fn credential_expired(&self, user_id: Uuid, provider: &nanode_proto::ModelProvider, stored: &[u8]);

    /// Whether the user may use the repository now: it is in the user's
    /// linked set, the installation GitHub reports for it is that link's,
    /// and GitHub says the linked account can still push to it
    /// (client-protocol.md, Linking GitHub; `crate::github::access`).
    async fn repo_access(&self, user_id: Uuid, repo: &RepoName) -> Result<RepoAccess, GateError>;

    /// GitHub accepted a push of the thread's: record the branches it
    /// updated as the thread's watches (webhooks.md, Watches), and each as
    /// a `git.pushed` event (events.md).
    /// `answered_at` is when GitHub's answer was read; a watch moves only
    /// in that order.
    async fn pushed(
        &self,
        thread_id: Uuid,
        repo: &RepoName,
        branches: &[PushedBranch],
        answered_at: DateTime<Utc>,
    ) -> Result<(), GateError>;

    /// Use an approved, unused `push_default_branch` approval of the thread
    /// whose details are exactly this update's repository (`owner/name`),
    /// ref, old commit and new commit: mark it used, in the same statement
    /// that finds it, and return its id. An approval authorises one push
    /// (daemon-protocol.md, Git).
    async fn push_approved(&self, thread_id: Uuid, update: &RefUpdate<'_>)
    -> Result<Option<Uuid>, GateError>;
}

/// The answer to "may this user use this repository now".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoAccess {
    /// Yes, through this installation.
    Allowed {
        /// The installation the repository is linked through.
        installation_id: u64,
    },
    /// No: answer `repo_not_accessible`.
    Refused,
    /// GitHub did not answer as expected: answer `github_error`. Never a
    /// pass.
    GitHubFailed,
}

/// A branch a push updated, as GitHub accepted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushedBranch {
    /// The branch, without `refs/heads/`.
    pub branch: String,
    /// The commit it now points at; `None` when the push deleted it.
    pub head_sha: Option<String>,
    /// The commit the push's command named before, as pushed (forty zeros
    /// for a new branch).
    pub old_sha: String,
    /// The commit after, as pushed (forty zeros when deleted).
    pub new_sha: String,
    /// The `push_default_branch` approval the proxy used for this update.
    pub approval_id: Option<Uuid>,
}

/// One ref update of a push, as the push states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefUpdate<'a> {
    /// `owner/name`.
    pub repo: &'a str,
    /// The full ref, `refs/heads/<branch>`.
    pub git_ref: &'a str,
    /// The commit the branch is at now; forty zeros when it is created.
    pub old_sha: &'a str,
    /// The commit the push sets it to.
    pub new_sha: &'a str,
}

/// Counts model calls in flight per thread, so that closing a turn can wait
/// for the ledger to be complete (events.md, Usage), and so that the model
/// proxy can cap a thread's calls in flight ([`InFlight::try_start`]).
#[derive(Debug, Clone, Default)]
pub struct InFlight {
    inner: Arc<InFlightInner>,
}

#[derive(Debug, Default)]
struct InFlightInner {
    counts: Mutex<HashMap<Uuid, usize>>,
    changed: Notify,
}

impl InFlight {
    /// A new, empty counter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark a call as started. Hold the guard until its ledger row is
    /// written (or has failed to be).
    pub fn start(&self, thread_id: Uuid) -> InFlightGuard {
        *self.lock().entry(thread_id).or_insert(0) += 1;
        InFlightGuard {
            inner: Arc::clone(&self.inner),
            thread_id,
        }
    }

    /// [`InFlight::start`], unless the thread already has `limit` calls in
    /// flight: then `None`, and nothing is counted.
    pub fn try_start(&self, thread_id: Uuid, limit: usize) -> Option<InFlightGuard> {
        let mut counts = self.lock();
        let n = counts.entry(thread_id).or_insert(0);
        if *n >= limit {
            if *n == 0 {
                counts.remove(&thread_id);
            }
            return None;
        }
        *n += 1;
        Some(InFlightGuard {
            inner: Arc::clone(&self.inner),
            thread_id,
        })
    }

    /// How many calls the thread has in flight.
    pub fn count(&self, thread_id: Uuid) -> usize {
        self.lock().get(&thread_id).copied().unwrap_or(0)
    }

    /// Wait until the thread has no call in flight, or `timeout` passes.
    /// Returns whether it became idle.
    pub async fn wait_idle(&self, thread_id: Uuid, timeout: Duration) -> bool {
        let wait = async {
            loop {
                let notified = self.inner.changed.notified();
                if self.count(thread_id) == 0 {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(timeout, wait).await.is_ok()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, usize>> {
        // A poisoned lock only means another thread panicked mid-update of a
        // counter; the map is still usable.
        self.inner
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Held for the length of one model call.
#[derive(Debug)]
pub struct InFlightGuard {
    inner: Arc<InFlightInner>,
    thread_id: Uuid,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut counts = self
            .inner
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(n) = counts.get_mut(&self.thread_id) {
            *n -= 1;
            if *n == 0 {
                counts.remove(&self.thread_id);
            }
        }
        drop(counts);
        self.inner.changed.notify_waiters();
    }
}

/// A pull request to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPullRequest {
    /// The branch holding the work.
    pub head: String,
    /// The branch to merge into.
    pub base: String,
    /// Title.
    pub title: String,
    /// Body, Markdown.
    pub body: String,
    /// Whether to open it as a draft.
    pub draft: bool,
}

/// A pull request at GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    /// Its number in the repository.
    pub number: u64,
    /// Its page.
    pub url: String,
}

/// Why a GitHub call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitHubError {
    /// Nanode's App is not installed on the repository, or the repository
    /// does not exist.
    #[error("repository not accessible to the GitHub App")]
    NotAccessible,
    /// GitHub refused the request as invalid (for example no commits between
    /// head and base). `message` is GitHub's, safe to show the agent.
    #[error("GitHub refused the request: {message}")]
    Rejected {
        /// GitHub's explanation.
        message: String,
    },
    /// GitHub did not answer as expected. Maps to `github_error`.
    #[error("GitHub error (status {status:?})")]
    Upstream {
        /// The HTTP status, when there was one.
        status: Option<u16>,
    },
    /// No GitHub App is configured.
    #[error("GitHub App not configured")]
    NotConfigured,
}

/// An installation token and the installation it was minted for.
#[derive(Clone, PartialEq, Eq)]
pub struct InstallationToken {
    /// The token. A credential: never logged, never sent to a sandbox.
    pub token: String,
    /// The App installation that covers the repository.
    pub installation_id: u64,
}

impl std::fmt::Debug for InstallationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallationToken")
            .field("installation_id", &self.installation_id)
            .finish_non_exhaustive()
    }
}

/// What the control plane needs from GitHub. Tokens it returns never leave
/// the control plane.
#[async_trait]
pub trait GitHubApi: Send + Sync {
    /// The id of the App installation GitHub reports for the repository;
    /// `None` when the App is not installed on it or it does not exist.
    /// Whose installation that is, is for the caller to check
    /// ([`ProxyBackend::repo_access`]).
    async fn installation(&self, repo: &RepoName) -> Result<Option<u64>, GitHubError>;

    /// The repository's default branch.
    async fn default_branch(&self, repo: &RepoName) -> Result<String, GitHubError>;

    /// An installation token scoped to this one repository, for git over
    /// HTTP, with the installation it was minted for, so that the caller
    /// can check that installation is linked to the thread's user.
    async fn git_token(&self, repo: &RepoName) -> Result<InstallationToken, GitHubError>;

    /// Open a pull request, or return the open one for the same head and
    /// base.
    async fn open_pull_request(
        &self,
        repo: &RepoName,
        pr: &NewPullRequest,
    ) -> Result<PullRequest, GitHubError>;

    /// What GitHub says of `login`'s permission on the repository, asked
    /// with the installation's token; `None` when GitHub knows no such
    /// user or answers 404.
    async fn collaborator_permission(
        &self,
        repo: &RepoName,
        login: &str,
    ) -> Result<Option<Collaborator>, GitHubError>;

    /// Every repository an installation reaches, with its default branch,
    /// read with an installation token; `None` when the installation is
    /// gone.
    async fn installation_repositories(
        &self,
        installation_id: u64,
    ) -> Result<Option<Vec<RepoMeta>>, GitHubError>;

    /// The jobs of a workflow run's attempt that failed, in GitHub's order.
    async fn failed_jobs(&self, repo: &RepoName, run_id: u64, attempt: u64) -> Result<Vec<Job>, GitHubError>;

    /// The end of a job's log: its last `max_bytes`, of what could be read
    /// (the implementation bounds how much it reads). GitHub answers with
    /// a short-lived URL that is fetched without the token.
    async fn job_log(&self, repo: &RepoName, job_id: u64, max_bytes: usize) -> Result<Vec<u8>, GitHubError>;
}

/// A user's permission on a repository, as GitHub states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collaborator {
    /// GitHub's id of the user the answer is about.
    pub user_id: i64,
    /// `admin`, `write`, `read` or `none` (maintain counts as write).
    pub permission: String,
}

impl Collaborator {
    /// Whether the permission lets the user push.
    pub fn can_push(&self) -> bool {
        matches!(self.permission.as_str(), "admin" | "write")
    }
}

/// A repository an installation reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoMeta {
    /// GitHub's id.
    pub id: i64,
    /// `owner/name`.
    pub full_name: String,
    /// Its default branch.
    pub default_branch: String,
}

/// A job of a workflow run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// GitHub's id.
    pub id: u64,
    /// Its name, as the workflow gives it.
    pub name: String,
}
