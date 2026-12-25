//! What the daemon asks of the control plane (daemon-protocol.md, Requests).
//! A request runs beside the connection's loop. Its answer, a refusal
//! included, is stored under the request's key in the transaction that does the
//! work, so one sent again is answered the same and done once.

mod approvals;
mod artifacts;
mod capsules;
mod pull_requests;
mod spawn;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nanode_proto::ErrorCode;
use nanode_proto::common::{ErrorInfo, ThreadState, is_valid_opaque_id};
use nanode_proto::daemon::{ArtifactLinkResult, DaemonCall, DaemonRequest, Response};
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::Session;
use crate::core::Core;
use crate::store::{LinkedArtifact, StoreResult, StoredResponse};

/// Daemon requests in progress, by thread and key, so a resend that
/// arrives while the first is running waits for it instead of acting again.
fn key_lock(thread_id: Uuid, key: &str) -> KeyGuard {
    static HELD: Mutex<Option<HashSet<(Uuid, String)>>> = Mutex::new(None);
    KeyGuard {
        held: &HELD,
        key: (thread_id, key.to_owned()),
    }
}

struct KeyGuard {
    held: &'static Mutex<Option<HashSet<(Uuid, String)>>>,
    key: (Uuid, String),
}

impl Drop for KeyGuard {
    fn drop(&mut self) {
        let mut held = self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(set) = held.as_mut() {
            set.remove(&self.key);
        }
    }
}

struct RequestCtx {
    core: Core,
    thread_id: Uuid,
    user_id: Uuid,
    /// The connection's generation.
    generation: i64,
    /// Held by the connection's capsule request in progress: a second
    /// waits for it (one storage-bound request per daemon at a time).
    capsule_gate: Arc<tokio::sync::Mutex<()>>,
}

fn stored_to_response(id: u64, stored: StoredResponse) -> Response {
    match stored {
        StoredResponse::Ok { result: Some(result) } => Response {
            id,
            ok: true,
            result: Some(result),
            error: None,
        },
        StoredResponse::Ok { result: None } => Response::done(id),
        StoredResponse::Err { error } => Response::failure(id, error),
    }
}

fn internal(id: u64) -> Response {
    Response::failure(id, ErrorInfo::new(ErrorCode::Internal, "Try again."))
}

impl Session {
    pub(super) fn on_request(&self, req: DaemonRequest, res_tx: mpsc::UnboundedSender<Response>) {
        let allowed = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let ctx = RequestCtx {
            core: self.core.clone(),
            thread_id: self.thread_id,
            user_id: self.user_id,
            generation: self.generation,
            capsule_gate: self.capsule_gate.clone(),
        };
        tokio::spawn(async move {
            let id = req.id;
            let res = if allowed {
                ctx.handle(req).await
            } else {
                Response::failure(
                    id,
                    ErrorInfo::new(ErrorCode::QuotaExceeded, "Over the request rate."),
                )
            };
            let _ = res_tx.send(res);
        });
    }
}

impl KeyGuard {
    async fn acquire(&self) {
        loop {
            {
                let mut held = self
                    .held
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let set = held.get_or_insert_with(HashSet::new);
                if set.insert(self.key.clone()) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl RequestCtx {
    async fn handle(&self, req: DaemonRequest) -> Response {
        let id = req.id;
        if !is_valid_opaque_id(&req.key) {
            return Response::failure(
                id,
                ErrorInfo::new(ErrorCode::InvalidRequest, "key must be 1 to 64 ASCII characters."),
            );
        }
        // Answered afresh every time and never stored: its result holds
        // the secrets' values.
        if matches!(req.call, DaemonCall::SecretsList(_)) {
            return match crate::secrets::for_daemon(&self.core, self.user_id).await {
                Ok(list) => Response::success(id, &list).unwrap_or_else(|_| internal(id)),
                Err(e) => {
                    tracing::warn!(thread_id = %self.thread_id, error = %e, "secrets.list failed");
                    internal(id)
                }
            };
        }
        // The same for the plan's token. Its report only sets the plan's
        // state, so a repeat does what the first did.
        match &req.call {
            DaemonCall::ClaudePlanGet(_) => {
                let plan = &crate::model_accounts::claude_plan::for_daemon;
                return match plan(&self.core, self.user_id, self.thread_id).await {
                    Ok(answer) => Response::success(id, &answer).unwrap_or_else(|_| internal(id)),
                    Err(e) => {
                        tracing::warn!(thread_id = %self.thread_id, error = %e, "claude_plan.get failed");
                        internal(id)
                    }
                };
            }
            DaemonCall::ClaudePlanReport(params) => {
                let report = &crate::model_accounts::claude_plan::report;
                return match report(&self.core, self.user_id, self.thread_id, params).await {
                    Ok(true) => Response::done(id),
                    Ok(false) => Response::failure(
                        id,
                        ErrorInfo::new(
                            ErrorCode::InvalidRequest,
                            "Only a Claude Code thread reports on the Claude plan.",
                        ),
                    ),
                    Err(e) => {
                        tracing::warn!(thread_id = %self.thread_id, error = %e, "claude_plan.report failed");
                        internal(id)
                    }
                };
            }
            _ => {}
        }
        let guard = key_lock(self.thread_id, &req.key);
        guard.acquire().await;
        match self.core.store.stored_request(self.thread_id, &req.key).await {
            Ok(Some(stored)) => {
                return match &req.call {
                    DaemonCall::CapsuleBegin(b) => self.begin_again(id, b, stored),
                    DaemonCall::ArtifactBegin(_) => match self.with_put_url(stored).await {
                        Ok(answer) => stored_to_response(id, answer),
                        Err(e) => {
                            tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.begin: answering a resend failed");
                            internal(id)
                        }
                    },
                    _ => stored_to_response(id, stored),
                };
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(error = %e, "reading a stored request failed");
                return internal(id);
            }
        }
        let method = req.call.tag().to_owned();
        let result = match req.call {
            DaemonCall::PrOpen(p) => self.pr_open(&req.key, p).await,
            DaemonCall::ArtifactLink(a) => self.artifact_link(&req.key, a).await,
            DaemonCall::ApprovalRequest(a) => self.approval_request(&req.key, a).await,
            DaemonCall::ApprovalCancel(a) => self.approval_cancel(&req.key, a.approval_id).await,
            DaemonCall::CapsuleBegin(b) => self.capsule_begin(&req.key, b).await,
            DaemonCall::CapsuleCommit(c) => self.capsule_commit(&req.key, c).await,
            DaemonCall::ArtifactBegin(b) => self.artifact_begin(&req.key, b).await,
            DaemonCall::ArtifactCommit(c) => self.artifact_commit(&req.key, c).await,
            DaemonCall::ThreadStart(t) => self.thread_start(&req.key, t).await,
            _ => {
                return Response::failure(
                    id,
                    ErrorInfo::new(ErrorCode::UnknownMethod, format!("{method} is not served yet.")),
                );
            }
        };
        drop(guard);
        match result {
            Ok(stored) => stored_to_response(id, stored),
            Err(e) => {
                tracing::warn!(thread_id = %self.thread_id, %method, error = %e, "daemon request failed");
                internal(id)
            }
        }
    }

    /// Store an error answer (not `internal`) for the key.
    async fn refuse(
        &self,
        key: &str,
        method: &str,
        code: ErrorCode,
        message: impl Into<String>,
    ) -> StoreResult<StoredResponse> {
        self.core
            .store
            .store_request(
                self.thread_id,
                key,
                method,
                StoredResponse::Err {
                    error: ErrorInfo::new(code, message),
                },
            )
            .await
    }

    async fn link(
        &self,
        key: &str,
        method: &'static str,
        artifact: LinkedArtifact,
        result: Value,
    ) -> StoreResult<StoredResponse> {
        let (thread_id, user_id, key) = (self.thread_id, self.user_id, key.to_owned());
        self.core
            .commit(thread_id, move |store| async move {
                store
                    .link_artifact(thread_id, user_id, &key, method, &artifact, move |artifact_id| {
                        let mut result = result;
                        if result.is_null() {
                            result = serde_json::to_value(ArtifactLinkResult { artifact_id })
                                .unwrap_or(Value::Null);
                        }
                        result
                    })
                    .await
            })
            .await
    }

    /// Whether the thread runs at this connection's generation, as far as a
    /// read outside any lock can tell. The store checks again under the
    /// thread's lock before anything is recorded.
    async fn runs_here(&self) -> StoreResult<bool> {
        Ok(self.core.store.thread(self.thread_id).await?.is_some_and(|t| {
            t.generation == self.generation
                && matches!(
                    t.state(),
                    ThreadState::Active | ThreadState::Pausing | ThreadState::Waking
                )
        }))
    }
}
