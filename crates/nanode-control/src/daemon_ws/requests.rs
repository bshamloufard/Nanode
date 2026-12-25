//! What the daemon asks of the control plane (daemon-protocol.md, Requests).
//! A request runs beside the connection's loop. Its answer, a refusal
//! included, is stored under the request's key in the transaction that does the
//! work, so one sent again is answered the same and done once.

mod approvals;
mod artifacts;
mod capsules;
mod pull_requests;
mod spawn;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use nanode_proto::ErrorCode;
use nanode_proto::common::{ErrorInfo, is_valid_opaque_id};
use nanode_proto::daemon::{DaemonCall, DaemonRequest, Response};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::Session;
use crate::core::Core;
use crate::model_accounts::claude_plan;
use crate::seams::{RepoAccess, RepoName};
use crate::store::{LinkedArtifact, StoreError, StoreResult, StoredResponse};

/// The requests being served, by thread and key.
static IN_PROGRESS: Mutex<BTreeSet<(Uuid, String)>> = Mutex::new(BTreeSet::new());

fn in_progress() -> MutexGuard<'static, BTreeSet<(Uuid, String)>> {
    IN_PROGRESS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Held while the request with a key is served, so a resend that arrives
/// meanwhile waits for it instead of acting again.
struct KeyGuard {
    key: (Uuid, String),
}

impl KeyGuard {
    /// Wait until no request of the thread's with `key` is being served.
    async fn acquire(thread_id: Uuid, key: &str) -> Self {
        let key = (thread_id, key.to_owned());
        while !in_progress().insert(key.clone()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self { key }
    }
}

impl Drop for KeyGuard {
    fn drop(&mut self) {
        in_progress().remove(&self.key);
    }
}

/// Why a request comes to no result.
#[derive(Debug)]
enum RequestError {
    /// A refusal, stored under the request's key: a resend is refused the same.
    Refused(ErrorInfo),
    /// Answered and not stored, so a resend is tried again.
    Unstored(ErrorInfo),
    /// The database failed: logged, and answered `internal`.
    Store(StoreError),
}

impl RequestError {
    fn refused(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Refused(ErrorInfo::new(code, message))
    }

    fn unstored(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Unstored(ErrorInfo::new(code, message))
    }

    /// `internal`: the daemon protocol's code for a fault on this side,
    /// tried again with the same key.
    fn internal() -> Self {
        Self::unstored(ErrorCode::Internal, "Try again.")
    }
}

impl From<StoreError> for RequestError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

impl From<serde_json::Error> for RequestError {
    fn from(e: serde_json::Error) -> Self {
        Self::Store(e.into())
    }
}

type RequestResult = Result<StoredResponse, RequestError>;

/// The `res` for request `id`.
fn response(id: u64, result: RequestResult) -> Response {
    match result {
        Ok(StoredResponse::Ok { result }) => Response {
            result,
            ..Response::done(id)
        },
        Ok(StoredResponse::Err { error })
        | Err(RequestError::Refused(error) | RequestError::Unstored(error)) => Response::failure(id, error),
        Err(RequestError::Store(_)) => response(id, Err(RequestError::internal())),
    }
}

/// One request of the daemon's while it is served.
struct Request {
    core: Core,
    thread_id: Uuid,
    user_id: Uuid,
    /// The connection's generation.
    generation: i64,
    /// Held by the connection's capsule request in progress: a second
    /// waits for it (one storage-bound request per daemon at a time).
    capsule_gate: Arc<tokio::sync::Mutex<()>>,
    /// What a resend repeats.
    key: String,
    method: String,
}

impl Session {
    pub(super) fn on_request(&self, req: DaemonRequest, res_tx: mpsc::UnboundedSender<Response>) {
        let allowed = self
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let DaemonRequest { id, key, call } = req;
        let request = Request {
            core: self.core.clone(),
            thread_id: self.thread_id,
            user_id: self.user_id,
            generation: self.generation,
            capsule_gate: self.capsule_gate.clone(),
            key,
            method: call.tag().to_owned(),
        };
        tokio::spawn(async move {
            let result = if allowed {
                request.answer(call).await
            } else {
                Err(RequestError::unstored(
                    ErrorCode::QuotaExceeded,
                    "Over the request rate.",
                ))
            };
            let _ = res_tx.send(response(id, result));
        });
    }
}

impl Request {
    async fn answer(&self, call: DaemonCall) -> RequestResult {
        if !is_valid_opaque_id(&self.key) {
            return Err(RequestError::unstored(
                ErrorCode::InvalidRequest,
                "key must be 1 to 64 ASCII characters.",
            ));
        }
        match call {
            // Answered afresh every time and never stored: its result holds
            // the secrets' values.
            DaemonCall::SecretsList(_) => {
                self.afresh(crate::secrets::for_daemon(&self.core, self.user_id).await)
            }
            // The same for the plan's token.
            DaemonCall::ClaudePlanGet(_) => {
                self.afresh(claude_plan::for_daemon(&self.core, self.user_id, self.thread_id).await)
            }
            // It only sets the plan's state, so a repeat does what the first
            // did.
            DaemonCall::ClaudePlanReport(params) => {
                match claude_plan::report(&self.core, self.user_id, self.thread_id, &params).await {
                    Ok(true) => Ok(StoredResponse::Ok { result: None }),
                    Ok(false) => Err(RequestError::unstored(
                        ErrorCode::InvalidRequest,
                        "Only a Claude Code thread reports on the Claude plan.",
                    )),
                    Err(e) => Err(self.failed(&e)),
                }
            }
            call => self.once(call).await,
        }
    }

    /// The answer of a method whose answers are not stored.
    fn afresh<T: Serialize>(&self, result: StoreResult<T>) -> RequestResult {
        match result.and_then(|value| Ok(serde_json::to_value(value)?)) {
            Ok(value) => Ok(StoredResponse::Ok { result: Some(value) }),
            Err(e) => Err(self.failed(&e)),
        }
    }

    fn failed(&self, e: &StoreError) -> RequestError {
        tracing::warn!(thread_id = %self.thread_id, error = %e, "{} failed", self.method);
        RequestError::internal()
    }

    /// Do the request's work, unless its key has an answer already. A refusal
    /// is stored for the key here; a success is stored with the work.
    async fn once(&self, call: DaemonCall) -> RequestResult {
        let _held = KeyGuard::acquire(self.thread_id, &self.key).await;
        match self.core.store.stored_request(self.thread_id, &self.key).await {
            Ok(Some(stored)) => return self.again(&call, stored).await,
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(error = %e, "reading a stored request failed");
                return Err(RequestError::internal());
            }
        }
        let result = match call {
            DaemonCall::PrOpen(p) => self.pr_open(p).await,
            DaemonCall::ArtifactLink(a) => self.artifact_link(a).await,
            DaemonCall::ApprovalRequest(a) => self.approval_request(a).await,
            DaemonCall::ApprovalCancel(a) => self.approval_cancel(a.approval_id).await,
            DaemonCall::CapsuleBegin(b) => self.capsule_begin(b).await,
            DaemonCall::CapsuleCommit(c) => self.capsule_commit(c).await,
            DaemonCall::ArtifactBegin(b) => self.artifact_begin(b).await,
            DaemonCall::ArtifactCommit(c) => self.artifact_commit(c).await,
            DaemonCall::ThreadStart(t) => self.thread_start(t).await,
            _ => Err(RequestError::unstored(
                ErrorCode::UnknownMethod,
                format!("{} is not served yet.", self.method),
            )),
        };
        let result = match result {
            Err(RequestError::Refused(error)) => self.store(error.into()).await,
            result => result,
        };
        if let Err(RequestError::Store(e)) = &result {
            tracing::warn!(thread_id = %self.thread_id, method = %self.method, error = %e, "daemon request failed");
        }
        result
    }

    /// The answer to a request whose key has one: the same, with fresh upload
    /// URLs where it holds any.
    async fn again(&self, call: &DaemonCall, stored: StoredResponse) -> RequestResult {
        match call {
            DaemonCall::CapsuleBegin(b) => self.begin_again(b, stored),
            DaemonCall::ArtifactBegin(_) => {
                let answer = self.with_put_url(stored).await;
                if let Err(RequestError::Store(e)) = &answer {
                    tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.begin: answering a resend failed");
                }
                answer
            }
            _ => Ok(stored),
        }
    }

    /// Store an answer whose work wrote nothing else.
    async fn store(&self, answer: StoredResponse) -> RequestResult {
        Ok(self
            .core
            .store
            .store_request(self.thread_id, &self.key, &self.method, answer)
            .await?)
    }

    /// Record an artifact that lives elsewhere; `result` builds the answer
    /// from its id.
    async fn link(
        &self,
        artifact: LinkedArtifact,
        result: impl FnOnce(Uuid) -> Value + Send + 'static,
    ) -> RequestResult {
        let (thread_id, user_id) = (self.thread_id, self.user_id);
        let (key, method) = (self.key.clone(), self.method.clone());
        let (answer, _) = self
            .core
            .commit(thread_id, move |store| async move {
                store
                    .link_artifact(thread_id, user_id, &key, &method, &artifact, result)
                    .await
            })
            .await?;
        Ok(answer)
    }

    /// Whether the thread runs at this connection's generation, as far as a
    /// read outside any lock can tell. The store checks again under the
    /// thread's lock before anything is recorded.
    async fn runs_here(&self) -> StoreResult<bool> {
        let thread = self.core.store.thread(self.thread_id).await?;
        Ok(thread.is_some_and(|t| t.generation == self.generation && t.state().admits_daemon()))
    }

    /// The check at use: the user must still have the repository linked and be
    /// able to push to it (client-protocol.md, Linking GitHub).
    async fn may_use_repo(&self, repo: &RepoName) -> Result<(), RequestError> {
        match crate::github::access::repo_access(&self.core, self.user_id, repo).await? {
            RepoAccess::Allowed { .. } => Ok(()),
            RepoAccess::Refused => Err(RequestError::refused(
                ErrorCode::RepoNotAccessible,
                "The repository is not one the user has linked, or their GitHub account can no longer push to it.",
            )),
            RepoAccess::GitHubFailed => {
                tracing::warn!(thread_id = %self.thread_id, "{}: the access check could not ask GitHub", self.method);
                Err(github_failed())
            }
        }
    }
}

fn github_failed() -> RequestError {
    RequestError::refused(ErrorCode::GithubError, "GitHub did not answer as expected.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_request_that_gives_up_waiting_leaves_the_key_held() {
        let thread_id = Uuid::now_v7();
        let short = Duration::from_millis(50);
        let first = KeyGuard::acquire(thread_id, "k").await;
        let gives_up = tokio::time::timeout(short, KeyGuard::acquire(thread_id, "k")).await;
        assert!(gives_up.is_err());
        let third = tokio::time::timeout(short, KeyGuard::acquire(thread_id, "k")).await;
        assert!(third.is_err(), "the first request is still served");
        drop(first);
        KeyGuard::acquire(thread_id, "k").await;
    }
}
