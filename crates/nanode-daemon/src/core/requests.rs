//! What the daemon asks of the control plane: each request has a key and a
//! deadline, is sent again under the same key on every new connection, and
//! ends with its answer or its deadline.

use std::time::Instant;

use nanode_proto::daemon::{
    ApprovalCancel, ApprovalRequestResult, DaemonCall, DaemonRequest, DaemonToControl, PrOpenResult, Response,
};
use nanode_proto::events::NoticeLevel;
use nanode_proto::{ApprovalDecision, ErrorInfo, codes};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::Core;
use super::approvals::Waiter;
use crate::secrets;
use crate::socket::LocalReply;

/// A `thread.start` the control plane did not answer before its deadline:
/// it may have started the thread. Worded so that the model tells the user
/// rather than asks again (a new call is a new request: a second thread).
pub(super) const THREAD_START_UNKNOWN: &str = "the control plane did not answer in time: the thread may or may not have \
                                        been started. Do not start it again in this turn; tell the user that it \
                                        may not have started";

/// What a daemon request's answer is for.
pub(super) enum Purpose {
    PrOpen(oneshot::Sender<LocalReply>),
    Approval,
    Cancel,
    /// `capsule.begin` or `capsule.commit` for the capsule writer.
    Capsule(oneshot::Sender<Result<Value, ErrorInfo>>),
    /// `artifact.*` for a screen tool. Dropped unanswered at its deadline,
    /// which the tool set: the tool then knows only that no answer came.
    Tool(oneshot::Sender<Result<Value, ErrorInfo>>),
    /// `secrets.list`.
    Secrets,
    /// `thread.start` for the agent's `start_thread` call.
    ThreadStart(oneshot::Sender<LocalReply>),
    /// `claude_plan.get` (`core/claude_code.rs`).
    ClaudePlanGet,
    /// `claude_plan.report`: nobody waits for its answer.
    ClaudePlanReport,
}

/// A request the capsule writer makes of the control plane.
pub(super) type CapsuleCall = (DaemonCall, oneshot::Sender<Result<Value, ErrorInfo>>);

pub(super) struct PendingRequest {
    pub(super) key: String,
    pub(super) call: DaemonCall,
    /// Its `id` on the current connection.
    pub(super) id: Option<u64>,
    pub(super) deadline: Instant,
    pub(super) purpose: Purpose,
}

impl Core {
    pub(super) fn new_key(&mut self, what: &str) -> String {
        self.next_key += 1;
        format!("{what}-{}-{}", self.boot_id.simple(), self.next_key)
    }

    pub(super) fn add_request(&mut self, key: String, call: DaemonCall, purpose: Purpose) {
        let deadline = Instant::now() + self.timing.request_timeout;
        self.add_request_until(key, call, purpose, deadline);
    }

    /// Sends a request now if the link is up, and again after every
    /// reconnect with the same key, until it is answered or `deadline`.
    pub(super) fn add_request_until(
        &mut self,
        key: String,
        call: DaemonCall,
        purpose: Purpose,
        deadline: Instant,
    ) {
        self.requests.push(PendingRequest {
            key,
            call,
            id: None,
            deadline,
            purpose,
        });
        let i = self.requests.len() - 1;
        self.send_request(i);
    }

    pub(super) fn send_request(&mut self, i: usize) {
        if !self.link_ready {
            return;
        }
        let id = self.next_req_id;
        self.next_req_id += 1;
        let request = &mut self.requests[i];
        request.id = Some(id);
        let msg = DaemonToControl::Req(DaemonRequest {
            id,
            key: request.key.clone(),
            call: request.call.clone(),
        });
        self.send(msg);
    }

    pub(super) fn on_response(&mut self, res: Response) {
        let Some(i) = self.requests.iter().position(|r| r.id == Some(res.id)) else {
            tracing::debug!(id = res.id, "a response to no pending request");
            return;
        };
        let request = self.requests.remove(i);
        let outcome: Result<Value, ErrorInfo> = if res.ok {
            Ok(res.result.clone().unwrap_or(Value::Null))
        } else {
            Err(res
                .error
                .clone()
                .unwrap_or_else(|| ErrorInfo::new(codes::INTERNAL, "no error given")))
        };
        self.finish_request(request, outcome);
    }

    pub(super) fn finish_request(&mut self, request: PendingRequest, outcome: Result<Value, ErrorInfo>) {
        match request.purpose {
            Purpose::PrOpen(reply) => {
                let result = outcome.and_then(|v| {
                    serde_json::from_value::<PrOpenResult>(v)
                        .map(|r| json!({"url": r.url, "number": r.number}))
                        .map_err(|e| {
                            ErrorInfo::new(codes::INTERNAL, format!("a malformed pr.open result: {e}"))
                        })
                });
                let _ = reply.send(result);
            }
            Purpose::Approval => {
                let Some(i) = self.approvals.iter().position(|a| a.key == request.key) else {
                    return;
                };
                let id = outcome.and_then(|v| {
                    serde_json::from_value::<ApprovalRequestResult>(v)
                        .map(|r| r.approval_id)
                        .map_err(|e| ErrorInfo::new(codes::INTERNAL, e.to_string()))
                });
                match id {
                    Ok(id) if matches!(self.approvals[i].waiter, Waiter::Gone) => {
                        self.approvals.remove(i);
                        let key = self.new_key("cancel");
                        self.add_request(
                            key,
                            DaemonCall::ApprovalCancel(ApprovalCancel { approval_id: id }),
                            Purpose::Cancel,
                        );
                    }
                    Ok(id) => self.approvals[i].approval_id = Some(id),
                    Err(e) => {
                        tracing::warn!(code = %e.code, "approval.request failed");
                        let approval = self.approvals.remove(i);
                        self.answer_waiter(approval.waiter, &ApprovalDecision::Cancelled);
                    }
                }
            }
            Purpose::Cancel => {}
            Purpose::Capsule(reply) | Purpose::Tool(reply) => {
                let _ = reply.send(outcome);
            }
            Purpose::Secrets => self.on_secrets(outcome),
            Purpose::ClaudePlanGet => self.on_plan_answer(outcome),
            Purpose::ClaudePlanReport => {
                if let Err(e) = outcome {
                    tracing::warn!(code = %e.code, "claude_plan.report failed");
                }
            }
            Purpose::ThreadStart(reply) => {
                let result = outcome.and_then(|v| {
                    serde_json::from_value::<nanode_proto::daemon::ThreadStartResult>(v)
                        .map(|r| r.thread_id)
                        .map_err(|e| {
                            ErrorInfo::new(codes::INTERNAL, format!("a malformed thread.start result: {e}"))
                        })
                });
                let _ = reply.send(result.map(|id| json!({"thread_id": id})));
            }
        }
    }

    /// Asks `secrets.list` (after a `welcome`, or on `secrets.changed`
    /// when `changed`) unless the answer to one already out will do.
    pub(super) fn ask_secrets(&mut self, changed: bool) {
        let send = if changed {
            self.secrets_asking.on_change()
        } else {
            self.secrets_asking.on_connect()
        };
        if send {
            let key = self.new_key("secrets");
            self.add_request(
                key,
                DaemonCall::SecretsList(nanode_proto::Empty {}),
                Purpose::Secrets,
            );
        }
    }

    /// The answer to `secrets.list`: the scrub list grows at once, the
    /// environment function answers the new values, and the harness gets
    /// them at its next start. On a failure the secrets held are kept.
    fn on_secrets(&mut self, outcome: Result<Value, ErrorInfo>) {
        match secrets::read_answer(outcome) {
            secrets::Answer::List(list) => {
                self.redactor
                    .add_secrets(list.secrets.iter().map(|s| (s.name.as_str(), s.value.expose())));
                let count = list.secrets.len();
                let left_out = self.secrets.set(list);
                if !left_out.is_empty() {
                    tracing::warn!(names = ?left_out, "secrets left out of the environment");
                }
                tracing::info!(count, "secrets received");
                self.secrets_asking.failure_said = false;
            }
            secrets::Answer::Failed(why) => {
                tracing::warn!(%why, "secrets.list failed");
                if !std::mem::replace(&mut self.secrets_asking.failure_said, true) {
                    let message = format!(
                        "The user's secrets could not be fetched ({why}). The agent runs without the ones it \
                         does not have yet; they are asked for again at the next reconnect or change."
                    );
                    self.notice(NoticeLevel::Warning, codes::UNAVAILABLE, &message);
                }
            }
        }
        if self.secrets_asking.on_answer() {
            self.ask_secrets(true);
        }
        if std::mem::take(&mut self.pi_waits_for_secrets) {
            self.start_pi();
        }
    }
}

/// Removes the requests whose deadline has passed, in the order they were
/// made.
pub(super) fn take_expired(requests: &mut Vec<PendingRequest>, now: Instant) -> Vec<PendingRequest> {
    let (expired, kept) = std::mem::take(requests)
        .into_iter()
        .partition(|r| now >= r.deadline);
    *requests = kept;
    expired
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use uuid::Uuid;

    fn pending(key: &str, purpose: Purpose, deadline: Instant) -> PendingRequest {
        PendingRequest {
            key: key.to_owned(),
            call: DaemonCall::ArtifactCommit(nanode_proto::daemon::ArtifactCommit {
                artifact_id: Uuid::nil(),
            }),
            id: Some(1),
            deadline,
            purpose,
        }
    }

    #[test]
    fn a_tool_request_is_kept_until_the_deadline_its_tool_gave() {
        let now = Instant::now();
        let (tool_tx, mut tool_rx) = oneshot::channel();
        let (capsule_tx, _capsule_rx) = oneshot::channel();
        let mut requests = vec![
            pending("tool-1", Purpose::Tool(tool_tx), now + Duration::from_secs(600)),
            pending(
                "capsule-1",
                Purpose::Capsule(capsule_tx),
                now + Duration::from_secs(60),
            ),
        ];
        let keys = |r: &[PendingRequest]| r.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
        let gone = take_expired(&mut requests, now + Duration::from_secs(61));
        assert_eq!(keys(&gone), ["capsule-1"]);
        assert_eq!(keys(&requests), ["tool-1"]);
        assert!(take_expired(&mut requests, now + Duration::from_secs(599)).is_empty());
        let gone = take_expired(&mut requests, now + Duration::from_secs(600));
        assert_eq!(keys(&gone), ["tool-1"]);
        assert!(requests.is_empty());
        // Dropped, the tool hears there was no answer.
        drop(gone);
        assert!(matches!(
            tool_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }
}
