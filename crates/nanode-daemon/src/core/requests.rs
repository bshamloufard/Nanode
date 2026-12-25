//! What the daemon asks of the control plane: each request has a key and a
//! deadline, is sent again under the same key on every new connection, and
//! ends with its answer or its deadline.

use std::time::Instant;

use nanode_proto::daemon::{
    ApprovalCancel, ApprovalRequestResult, DaemonCall, DaemonRequest, DaemonToControl, PrOpenResult,
    Response, ThreadStartResult,
};
use nanode_proto::events::NoticeLevel;
use nanode_proto::{ApprovalDecision, ErrorInfo, codes};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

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
    id: Option<u64>,
    deadline: Instant,
    pub(super) purpose: Purpose,
}

/// The requests not answered yet, in the order they were made.
pub(super) struct Requests {
    pending: Vec<PendingRequest>,
    /// Makes the keys unique among daemons.
    boot_id: Uuid,
    last_key: u64,
    last_id: u64,
}

impl Requests {
    pub(super) fn new(boot_id: Uuid) -> Self {
        Self {
            pending: Vec::new(),
            boot_id,
            last_key: 0,
            last_id: 0,
        }
    }

    fn new_key(&mut self, what: &str) -> String {
        self.last_key += 1;
        format!("{what}-{}-{}", self.boot_id.simple(), self.last_key)
    }

    /// Every request as it is sent on this connection, each with a new id.
    pub(super) fn number_all(&mut self) -> Vec<DaemonRequest> {
        let last_id = &mut self.last_id;
        self.pending
            .iter_mut()
            .map(|request| request.number(last_id))
            .collect()
    }

    /// The connection is gone: an answer on another is to none of these ids.
    pub(super) fn forget_ids(&mut self) {
        for request in &mut self.pending {
            request.id = None;
        }
    }

    /// Takes the request that the answer with this id is to.
    fn take(&mut self, id: u64) -> Option<PendingRequest> {
        let i = self.pending.iter().position(|r| r.id == Some(id))?;
        Some(self.pending.remove(i))
    }

    /// Takes the requests whose deadline has passed, in the order they were
    /// made.
    pub(super) fn take_expired(&mut self, now: Instant) -> Vec<PendingRequest> {
        self.pending.extract_if(.., |r| now >= r.deadline).collect()
    }
}

impl PendingRequest {
    fn number(&mut self, last_id: &mut u64) -> DaemonRequest {
        *last_id += 1;
        self.id = Some(*last_id);
        DaemonRequest {
            id: *last_id,
            key: self.key.clone(),
            call: self.call.clone(),
        }
    }
}

impl Core {
    /// Asks the control plane; the answer is `purpose`'s, or its deadline's.
    /// Returns the request's key, which starts with `what`.
    pub(super) fn ask(&mut self, what: &str, call: DaemonCall, purpose: Purpose) -> String {
        let deadline = Instant::now() + self.timing.request_timeout;
        self.ask_until(what, call, purpose, deadline)
    }

    /// Sends a request now if the link is up, and again after every
    /// reconnect with the same key, until it is answered or `deadline`.
    pub(super) fn ask_until(
        &mut self,
        what: &str,
        call: DaemonCall,
        purpose: Purpose,
        deadline: Instant,
    ) -> String {
        let key = self.requests.new_key(what);
        let mut request = PendingRequest {
            key: key.clone(),
            call,
            id: None,
            deadline,
            purpose,
        };
        let sent = self
            .link
            .ready
            .then(|| request.number(&mut self.requests.last_id));
        self.requests.pending.push(request);
        if let Some(sent) = sent {
            self.send(DaemonToControl::Req(sent));
        }
        key
    }

    pub(super) fn on_response(&mut self, res: Response) {
        let Some(request) = self.requests.take(res.id) else {
            tracing::debug!(id = res.id, "a response to no pending request");
            return;
        };
        let outcome: Result<Value, ErrorInfo> = if res.ok {
            Ok(res.result.unwrap_or(Value::Null))
        } else {
            Err(res
                .error
                .unwrap_or_else(|| ErrorInfo::new(codes::INTERNAL, "no error given")))
        };
        self.finish_request(request, outcome);
    }

    pub(super) fn finish_request(&mut self, request: PendingRequest, outcome: Result<Value, ErrorInfo>) {
        match request.purpose {
            Purpose::PrOpen(reply) => {
                let result = outcome
                    .and_then(|v| read_result::<PrOpenResult>("pr.open", v))
                    .map(|r| json!({"url": r.url, "number": r.number}));
                let _ = reply.send(result);
            }
            Purpose::Approval => {
                let Some(i) = self.approvals.iter().position(|a| a.key == request.key) else {
                    return;
                };
                let id = outcome
                    .and_then(|v| read_result::<ApprovalRequestResult>("approval.request", v))
                    .map(|r| r.approval_id);
                match id {
                    Ok(id) if matches!(self.approvals[i].waiter, Waiter::Gone) => {
                        self.approvals.remove(i);
                        self.ask(
                            "cancel",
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
                let result = outcome
                    .and_then(|v| read_result::<ThreadStartResult>("thread.start", v))
                    .map(|r| json!({"thread_id": r.thread_id}));
                let _ = reply.send(result);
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
            self.ask(
                "secrets",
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
        if std::mem::take(&mut self.harness_waits_for_secrets) {
            self.start_harness();
        }
    }
}

/// Reads the result of the request `method`.
pub(super) fn read_result<T: DeserializeOwned>(method: &str, value: Value) -> Result<T, ErrorInfo> {
    serde_json::from_value(value)
        .map_err(|e| ErrorInfo::new(codes::INTERNAL, format!("a malformed {method} result: {e}")))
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
        let mut requests = Requests::new(Uuid::nil());
        requests.pending = vec![
            pending("tool-1", Purpose::Tool(tool_tx), now + Duration::from_secs(600)),
            pending(
                "capsule-1",
                Purpose::Capsule(capsule_tx),
                now + Duration::from_secs(60),
            ),
        ];
        let keys = |r: &[PendingRequest]| r.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
        let gone = requests.take_expired(now + Duration::from_secs(61));
        assert_eq!(keys(&gone), ["capsule-1"]);
        assert_eq!(keys(&requests.pending), ["tool-1"]);
        assert!(requests.take_expired(now + Duration::from_secs(599)).is_empty());
        let gone = requests.take_expired(now + Duration::from_secs(600));
        assert_eq!(keys(&gone), ["tool-1"]);
        assert!(requests.pending.is_empty());
        // Dropped, the tool hears there was no answer.
        drop(gone);
        assert!(matches!(
            tool_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }
}
