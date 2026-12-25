//! Approvals (daemon-protocol.md, Approvals): who asked, what the control
//! plane decided, and what is withdrawn when a run ends.

use nanode_proto::daemon::{ApprovalCancel, ApprovalRequest, ApprovalResolution, DaemonCall};
use nanode_proto::events::NoticeLevel;
use nanode_proto::{ApprovalDecision, ApprovalKind, codes};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::Core;
use super::pushes::push_approval;
use super::requests::Purpose;
use crate::socket::LocalReply;

/// The title Nanode's extension gives its approval dialogs.
const APPROVAL_TITLE: &str = "nanode-approval";

/// Who waits for an approval's decision.
pub(super) enum Waiter {
    /// Pi's `extension_ui_request` with this id.
    Pi(String),
    /// A caller on the local socket.
    Socket(oneshot::Sender<LocalReply>),
    /// Nobody any more (cancelled before the control plane answered).
    Gone,
}

pub(super) struct Approval {
    pub(super) key: String,
    pub(super) approval_id: Option<Uuid>,
    pub(super) kind: ApprovalKind,
    pub(super) details: serde_json::Map<String, Value>,
    pub(super) waiter: Waiter,
}

impl Core {
    pub(super) fn on_ui_request(&mut self, r: &Value) {
        let Some(id) = r.get("id").and_then(Value::as_str).map(str::to_owned) else {
            return;
        };
        match r.get("method").and_then(Value::as_str).unwrap_or("") {
            "confirm" => {
                let title = r["title"].as_str().unwrap_or("");
                let message = r["message"].as_str().unwrap_or("");
                let request = if title == APPROVAL_TITLE {
                    serde_json::from_str::<ApprovalRequest>(message).ok()
                } else {
                    None
                };
                let request = request.unwrap_or_else(|| {
                    let mut details = serde_json::Map::new();
                    details.insert("message".into(), Value::String(message.to_owned()));
                    ApprovalRequest {
                        kind: ApprovalKind::Other,
                        summary: if title.is_empty() {
                            "Approval".to_owned()
                        } else {
                            title.to_owned()
                        },
                        details,
                        item_id: None,
                    }
                });
                if self.turn.is_none() {
                    self.answer_ui(&id, json!({"cancelled": true}));
                    return;
                }
                self.request_approval(request, Waiter::Pi(id));
            }
            "notify" => {
                let level = match r["notifyType"].as_str() {
                    Some("warning") => NoticeLevel::Warning,
                    Some("error") => NoticeLevel::Error,
                    _ => NoticeLevel::Info,
                };
                let message = r["message"].as_str().unwrap_or("").to_owned();
                self.notice(level, codes::EXTENSION_NOTIFY, &message);
            }
            _ => self.answer_ui(&id, json!({"cancelled": true})),
        }
    }

    fn answer_ui(&self, id: &str, answer: Value) {
        if let Some(pi) = &self.harness.running {
            let mut body = json!({"type": "extension_ui_response", "id": id});
            if let (Some(body), Some(answer)) = (body.as_object_mut(), answer.as_object()) {
                body.extend(answer.clone());
            }
            pi.write(&body);
        }
    }

    pub(super) fn request_approval(&mut self, request: ApprovalRequest, waiter: Waiter) {
        let key = self.new_key("approval");
        self.approvals.push(Approval {
            key: key.clone(),
            approval_id: None,
            kind: request.kind.clone(),
            details: request.details.clone(),
            waiter,
        });
        self.add_request(key, DaemonCall::ApprovalRequest(request), Purpose::Approval);
    }

    pub(super) fn on_resolved(&mut self, resolution: &ApprovalResolution) {
        let Some(i) = self
            .approvals
            .iter()
            .position(|a| a.approval_id == Some(resolution.approval_id))
        else {
            return;
        };
        let approval = self.approvals.remove(i);
        if approval.kind == ApprovalKind::PushDefaultBranch
            && resolution.decision == ApprovalDecision::Approved
            && let Some(details) = push_approval(&approval.details)
        {
            self.approved_pushes.push(details);
        }
        self.answer_waiter(approval.waiter, &resolution.decision);
    }

    pub(super) fn answer_waiter(&self, waiter: Waiter, decision: &ApprovalDecision) {
        match waiter {
            Waiter::Pi(id) => {
                let answer = match decision {
                    ApprovalDecision::Approved => json!({"confirmed": true}),
                    ApprovalDecision::Denied => json!({"confirmed": false}),
                    _ => json!({"cancelled": true}),
                };
                self.answer_ui(&id, answer);
            }
            Waiter::Socket(reply) => {
                let _ = reply.send(Ok(json!({"decision": decision})));
            }
            Waiter::Gone => {}
        }
    }

    /// Withdraws every open approval: answers its waiter `cancelled` and
    /// tells the control plane (`approval.cancel`).
    pub(super) fn cancel_approvals(&mut self) {
        let mut cancels = Vec::new();
        for approval in &mut self.approvals {
            let waiter = std::mem::replace(&mut approval.waiter, Waiter::Gone);
            match waiter {
                Waiter::Pi(id) => {
                    if let Some(pi) = &self.harness.running {
                        pi.write(&json!({"type": "extension_ui_response", "id": id, "cancelled": true}));
                    }
                }
                Waiter::Socket(reply) => {
                    let _ = reply.send(Ok(json!({"decision": ApprovalDecision::Cancelled})));
                }
                Waiter::Gone => {}
            }
            if let Some(id) = approval.approval_id {
                cancels.push(id);
            }
        }
        // Approvals still waiting for their id stay (as `Gone`) until it
        // arrives, then are cancelled.
        self.approvals.retain(|a| a.approval_id.is_none());
        for id in cancels {
            let key = self.new_key("cancel");
            self.add_request(
                key,
                DaemonCall::ApprovalCancel(ApprovalCancel { approval_id: id }),
                Purpose::Cancel,
            );
        }
    }
}
