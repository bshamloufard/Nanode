//! Threads: the list, messages, events, approvals, background tasks and the
//! live view (client-protocol.md, Threads).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::codes::ErrorCode;
use crate::common::{
    ApprovalDecision, ControlHolder, Harness, MessageMode, RepoRef, TaskInfo, TaskState, ThreadState, Usage,
};
use crate::events::Event;
use crate::secret::Secret;

/// The largest message `text`, in bytes (413 `payload_too_large`).
pub const MAX_MESSAGE_TEXT_BYTES: usize = 128 * 1024;
/// Default `limit` of `GET …/events`.
pub const EVENTS_PAGE_DEFAULT: u32 = 500;
/// Largest `limit` of `GET …/events`.
pub const EVENTS_PAGE_MAX: u32 = 2000;

/// A thread as the API and `thread.patch` return it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    /// Chosen by the client at creation.
    pub id: Uuid,
    /// Its title.
    pub title: String,
    /// Its repository; omitted for a thread without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoRef>,
    /// Its model.
    pub model: String,
    /// How hard the model works (one of the model's `efforts`); omitted
    /// for the model's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Its lifecycle state.
    pub state: ThreadState,
    /// The program that runs its agent, fixed at creation (decision 0032).
    /// Always written; absent (an older server) reads as `pi`.
    #[serde(default)]
    pub harness: Harness,
    /// Increases on every change; a client keeps the highest it has seen.
    pub rev: i64,
    /// The newest event's `seq`.
    pub last_seq: i64,
    /// What the user has seen. Unread means `last_seq > last_read_seq`.
    pub last_read_seq: i64,
    /// Moves only on an accepted input or a daemon event.
    #[serde(with = "crate::time::ts")]
    pub last_activity_at: DateTime<Utc>,
    /// When it was created.
    #[serde(with = "crate::time::ts")]
    pub created_at: DateTime<Utc>,
    /// Whether the user archived it.
    pub archived: bool,
    /// True when it should be awake but the user is at `max_active_threads`.
    pub waiting_for_slot: bool,
    /// When its machine pauses if nothing uses it first: set while `active`
    /// with no turn open, moved by every use.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub pauses_at: Option<DateTime<Utc>>,
    /// When its paused machine is shut down and only the saved work is
    /// kept: set while `warm`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub shuts_down_at: Option<DateTime<Utc>>,
    /// Its usage so far.
    pub usage: Usage,
    /// The thread whose agent started this one; omitted for a thread a
    /// person started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<Uuid>,
}

impl Thread {
    /// Whether the user has events they have not seen.
    pub fn is_unread(&self) -> bool {
        self.last_seq > self.last_read_seq
    }
}

/// A message to send: the body of `POST …/messages` and `message` in
/// `POST /v1/threads`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMessage {
    /// The sender's idempotency key.
    pub client_msg_id: String,
    /// The message, at most 128 KiB.
    pub text: String,
    /// Default `queue`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<MessageMode>,
}

impl NewMessage {
    /// The mode, with its default applied.
    pub fn mode_or_default(&self) -> MessageMode {
        self.mode.clone().unwrap_or_default()
    }
}

/// `POST /v1/threads`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateThread {
    /// A UUID the client chooses; the idempotency key.
    pub id: Uuid,
    /// The title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The repository; `provider` is `github`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoRef>,
    /// The model; the user's default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The effort, one of the model's `efforts`; the model's default when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<NewMessage>,
    /// The thread this one is started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<Uuid>,
}

/// Query of `GET /v1/threads`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListThreadsQuery {
    /// Default false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_archived: Option<bool>,
}

/// `GET /v1/threads`: newest activity first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadList {
    /// The threads.
    pub threads: Vec<Thread>,
}

/// `PATCH /v1/threads/{id}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchThread {
    /// A new title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Archive or unarchive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// The model the thread runs on from its next turn; at its default
    /// effort unless `effort` is given too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The effort from the next turn, one the model takes; without
    /// `model` the thread keeps its model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// `PUT /v1/threads/{id}/read`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkRead {
    /// The newest `seq` the user has seen.
    pub seq: i64,
}

/// Query of `GET /v1/threads/{id}/events`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsQuery {
    /// Events with `seq` above this. Default 0 when `before_seq` is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<i64>,
    /// The last `limit` events with `seq` below this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_seq: Option<i64>,
    /// Default 500, at most 2000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Which way an events page reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventsPageRequest {
    /// The first `limit` events with `seq > after`.
    After {
        /// Exclusive lower bound.
        after: i64,
        /// Page size.
        limit: u32,
    },
    /// The last `limit` events with `seq < before`, in ascending order.
    Before {
        /// Exclusive upper bound.
        before: i64,
        /// Page size.
        limit: u32,
    },
}

impl EventsQuery {
    /// The page asked for, with defaults applied, or `invalid_request` when
    /// both bounds are given. A `limit` above the maximum is clamped; the
    /// contract does not say whether it is refused instead.
    pub fn resolve(&self) -> Result<EventsPageRequest, ErrorCode> {
        let limit = self
            .limit
            .unwrap_or(EVENTS_PAGE_DEFAULT)
            .clamp(1, EVENTS_PAGE_MAX);
        match (self.after_seq, self.before_seq) {
            (Some(_), Some(_)) => Err(ErrorCode::InvalidRequest),
            (None, Some(before)) => Ok(EventsPageRequest::Before { before, limit }),
            (after, None) => Ok(EventsPageRequest::After {
                after: after.unwrap_or(0),
                limit,
            }),
        }
    }
}

/// `GET /v1/threads/{id}/events`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventsPage {
    /// Ascending `seq`.
    pub events: Vec<Event>,
    /// The thread's newest `seq` at the time of the call.
    pub last_seq: i64,
}

/// `POST /v1/threads/{id}/messages` answer (202).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAccepted {
    /// The `seq` of the `message.user` event.
    pub seq: i64,
}

/// `POST /v1/threads/{id}/approvals/{approval_id}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideApproval {
    /// `approved` or `denied`.
    pub decision: ApprovalDecision,
}

/// `GET …/artifacts/{artifact_id}/url`: a signed, short-lived URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedUrl {
    /// Signed; a credential.
    pub url: Secret,
    /// When it stops working.
    #[serde(with = "crate::time::ts")]
    pub expires_at: DateTime<Utc>,
}

/// `GET /v1/threads/{id}/tasks` and the daemon's `task.list` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    /// The running tasks and the ended ones the machine still remembers.
    pub tasks: Vec<TaskInfo>,
}

/// Query of `GET /v1/threads/{id}/tasks/{task_id}/output`. Offsets count
/// bytes of the task's log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskOutputQuery {
    /// Where to start; absent for the last `limit` bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// The most bytes to return: default 64 KiB, at most 256 KiB
    /// ([`crate::common::task_read_limit`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

/// `GET /v1/threads/{id}/tasks/{task_id}/output`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskOutput {
    /// The task.
    pub task_id: String,
    /// The bytes read, as lossy UTF-8, with secrets scrubbed.
    pub text: String,
    /// Where `text` starts in the log.
    pub offset: u64,
    /// Where the next read starts: the end of what was read.
    pub next_offset: u64,
    /// The log's size now.
    pub total_bytes: u64,
    /// The task's state.
    pub state: TaskState,
    /// Its process's exit code, when it exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// `POST /v1/threads/{id}/tasks/{task_id}/stop` and the daemon's
/// `task.stop` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStopped {
    /// The task as it is after the stop.
    pub task: TaskInfo,
}

string_enum! {
    /// What a live-view URL is (client-protocol.md, Live view).
    pub enum LiveViewKind {
        /// An HTTPS page that runs a VNC viewer.
        NovncPage => "novnc_page",
        /// A `wss` URL speaking RFB, for a native viewer.
        VncWebsocket => "vnc_websocket",
    }
}

/// `POST /v1/threads/{id}/desktop/live-view`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveView {
    /// Signed by the sandbox provider; a credential.
    pub url: Secret,
    /// What the URL is.
    pub kind: LiveViewKind,
    /// At most one hour ahead.
    #[serde(with = "crate::time::ts")]
    pub expires_at: DateTime<Utc>,
}

/// `POST /v1/threads/{id}/desktop/control`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopControl {
    /// Who gets the desktop.
    pub holder: ControlHolder,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_query_resolution() {
        let q = EventsQuery::default();
        assert_eq!(q.resolve(), Ok(EventsPageRequest::After { after: 0, limit: 500 }));
        let q = EventsQuery {
            before_seq: Some(97),
            limit: Some(5000),
            ..Default::default()
        };
        assert_eq!(
            q.resolve(),
            Ok(EventsPageRequest::Before {
                before: 97,
                limit: 2000
            })
        );
        let q = EventsQuery {
            after_seq: Some(1),
            before_seq: Some(9),
            limit: None,
        };
        assert_eq!(q.resolve(), Err(ErrorCode::InvalidRequest));
    }

    #[test]
    fn a_thread_from_an_older_server_runs_pi() {
        let mut json: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/client/http/thread.json")).unwrap();
        json.as_object_mut().unwrap().remove("harness");
        let thread: Thread = serde_json::from_value(json).unwrap();
        assert_eq!(thread.harness, Harness::Pi);
    }
}
