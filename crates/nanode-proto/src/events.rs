//! The event schema (`docs/contracts/events.md`): the durable event envelope,
//! its typed view, ephemeral deltas and the snapshot of open items. Items are
//! in `item`, the rule for which events the daemon may write in `daemon_rules`.

mod daemon_rules;
mod item;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::codes::ErrorCode;
use crate::common::{
    AbortReason, ApprovalDecision, ApprovalKind, ArtifactKind, CancelReason, ControlHolder, DeltaKind,
    ErrorInfo, HarnessUsage, MessageMode, RepoRef, ResolvedBy, TerminalInfo, ThreadState, ThreadStateReason,
    TurnStatus, TurnUsage,
};
use crate::macros::null_default;

pub use daemon_rules::{DaemonEventVerdict, check_daemon_event};
pub use item::*;

/// A durable event as it is stored and forwarded (events.md, Envelope).
///
/// `data` is kept as JSON so that an event of a type this build does not know
/// passes through unchanged. [`Event::parse`] gives the typed view. For the
/// same reason `Debug` prints the size of `data`, not its content.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// The thread the event belongs to.
    pub thread_id: Uuid,
    /// Position in the thread's log, assigned by the control plane.
    pub seq: i64,
    /// When the event happened at its origin. Not used for ordering.
    #[serde(with = "crate::time::ts")]
    pub ts: DateTime<Utc>,
    /// Dotted type name, such as `item.completed`.
    #[serde(rename = "type")]
    pub event_type: String,
    /// The agent turn the event belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<Uuid>,
    /// Type-specific object. Always present, possibly empty; `null` or absent
    /// reads as `{}`.
    #[serde(default = "empty_object", deserialize_with = "object_or_empty")]
    pub data: Value,
}

impl std::fmt::Debug for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Event")
            .field("thread_id", &self.thread_id)
            .field("seq", &self.seq)
            .field("ts", &self.ts)
            .field("type", &self.event_type)
            .field("turn_id", &self.turn_id)
            .field("data_bytes", &crate::json::encoded_len(&self.data).unwrap_or(0))
            .finish()
    }
}

impl Event {
    /// An event built from its typed data.
    pub fn new(
        thread_id: Uuid,
        seq: i64,
        ts: DateTime<Utc>,
        turn_id: Option<Uuid>,
        data: &EventData,
    ) -> Result<Self, serde_json::Error> {
        let (event_type, data) = data.to_parts()?;
        Ok(Self {
            thread_id,
            seq,
            ts,
            event_type,
            turn_id,
            data,
        })
    }

    /// The typed view of `type` and `data`. An unknown type is
    /// [`EventData::Unknown`]; a known type whose `data` does not match is an
    /// error. Copies only what the typed view keeps.
    pub fn parse(&self) -> Result<EventData, serde_json::Error> {
        EventData::from_parts_ref(&self.event_type, &self.data)
    }
}

pub(crate) fn empty_object() -> Value {
    Value::Object(Map::new())
}

pub(crate) fn object_or_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Null => empty_object(),
        other => other,
    })
}

tagged_union! {
    /// The typed view of an event's `type` and `data`, one variant per type in
    /// events.md.
    pub enum EventData {
        /// A user message was accepted. An input.
        "message.user" => MessageUser(MessageUser),
        /// A webhook, schedule or recovery woke the thread. An input.
        "trigger.received" => TriggerReceived(TriggerReceived),
        /// A turn started.
        "turn.started" => TurnStarted(TurnStarted),
        /// The harness took an input.
        "input.consumed" => InputConsumed(InputConsumed),
        /// Inputs were dropped before the harness took them.
        "input.cancelled" => InputCancelled(InputCancelled),
        /// A turn ended.
        "turn.completed" => TurnCompleted(TurnCompleted),
        /// An item started.
        "item.started" => ItemStarted(ItemEvent),
        /// An item completed, in its final form.
        "item.completed" => ItemCompleted(ItemEvent),
        /// The harness compacted its context.
        "context.compacted" => ContextCompacted(ContextCompacted),
        /// The agent asks the user to approve something.
        "approval.requested" => ApprovalRequested(ApprovalRequested),
        /// GitHub accepted a ref update pushed through the git proxy.
        /// Control plane only.
        "git.pushed" => GitPushed(GitPushed),
        /// An approval was decided.
        "approval.resolved" => ApprovalResolved(ApprovalResolved),
        /// An artifact exists.
        "artifact.created" => ArtifactCreated(ArtifactCreated),
        /// A notice for the user.
        "notice" => Notice(Notice),
        /// The thread was created.
        "thread.created" => ThreadCreated(ThreadCreated),
        /// The thread changed lifecycle state.
        "thread.state" => ThreadState(ThreadStateChanged),
        /// A capsule was committed.
        "capsule.written" => CapsuleWritten(CapsuleWritten),
        /// A cold restore completed.
        "thread.restored" => ThreadRestored(ThreadRestored),
        /// A terminal opened.
        "terminal.opened" => TerminalOpened(TerminalInfo),
        /// A terminal closed.
        "terminal.closed" => TerminalClosed(TerminalClosed),
        /// The desktop started, stopped or changed hands.
        "desktop.state" => DesktopState(DesktopState),
        /// A background task started.
        "task.started" => TaskStarted(TaskStarted),
        /// A background task ended.
        "task.ended" => TaskEnded(TaskEnded),
        /// The agent started another thread from this one. Control plane only.
        "thread.spawned" => ThreadSpawned(ThreadSpawned),
    }
}

/// Whether an event type is an input (events.md, Conversation).
pub fn is_input_type(event_type: &str) -> bool {
    matches!(event_type, "message.user" | "trigger.received")
}

string_enum! {
    /// What woke a thread with `trigger.received`.
    pub enum TriggerSource {
        /// A GitHub CI result.
        GithubCi => "github_ci",
        /// A schedule.
        Schedule => "schedule",
        /// A webhook.
        Webhook => "webhook",
        /// An interrupted turn (daemon-protocol.md, Liveness).
        Recovery => "recovery",
        /// Another thread's agent started this thread (`thread.start`);
        /// `ref` carries `parent_thread_id`.
        Thread => "thread",
    }
}

string_enum! {
    /// What started a turn (`turn.started.trigger`).
    pub enum TurnTrigger {
        /// A user message.
        User => "user",
        /// A trigger.
        Trigger => "trigger",
    }
}

string_enum! {
    /// The level of a `notice`.
    pub enum NoticeLevel {
        /// For information.
        Info => "info",
        /// Something went wrong and was handled.
        Warning => "warning",
        /// Something failed.
        Error => "error",
    }
}

/// `message.user`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageUser {
    /// The sender's handle for the message.
    pub client_msg_id: String,
    /// The message.
    pub text: String,
    /// How it enters a running turn. Always written; absent reads as `queue`.
    #[serde(default)]
    pub mode: MessageMode,
}

/// `trigger.received`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TriggerReceived {
    /// The trigger's id. The contract does not give its form; it is kept as
    /// an opaque string.
    pub trigger_id: String,
    /// What woke the thread.
    pub source: TriggerSource,
    /// The prompt the agent will see.
    pub text: String,
    /// One line for the UI.
    pub summary: String,
    /// Free-form: repository, branch, run URL. Always written, possibly `{}`.
    #[serde(rename = "ref", default, deserialize_with = "null_default")]
    pub reference: Map<String, Value>,
}

/// `turn.started`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnStarted {
    /// What started the turn.
    pub trigger: TurnTrigger,
    /// The inputs that started it.
    pub input_seqs: Vec<i64>,
}

/// `input.consumed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputConsumed {
    /// The input's `seq`.
    pub input_seq: i64,
}

/// `input.cancelled`. Never carries a `turn_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputCancelled {
    /// The inputs dropped.
    pub input_seqs: Vec<i64>,
    /// Why.
    pub reason: CancelReason,
}

/// `turn.completed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCompleted {
    /// How the turn ended.
    pub status: TurnStatus,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    /// The cause of an abort, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aborted_by: Option<AbortReason>,
    /// Authoritative usage, added by the control plane. Absent in the event
    /// as the daemon sends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TurnUsage>,
    /// What the harness counted. Absent when the control plane closed the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_usage: Option<HarnessUsage>,
    /// How long the turn ran.
    pub duration_ms: u64,
}

/// `item.started` and `item.completed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemEvent {
    /// The item, as known at the start or in its final form.
    pub item: Item,
}

/// `context.compacted`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCompacted {
    /// Context size before.
    pub tokens_before: u64,
    /// Context size after.
    pub tokens_after: u64,
    /// Length of the summary, in characters.
    pub summary_chars: u64,
}

/// `approval.requested`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequested {
    /// The approval.
    pub approval_id: Uuid,
    /// What it is for.
    pub kind: ApprovalKind,
    /// One line for the UI.
    pub summary: String,
    /// Kind-specific; `{repo, ref, old_sha, new_sha}` for `push_default_branch`.
    #[serde(default, deserialize_with = "null_default")]
    pub details: Map<String, Value>,
    /// The tool call that asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// When it times out.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub expires_at: Option<DateTime<Utc>>,
}

/// `details` of a `push_default_branch` approval. The git proxy lets a push
/// through only against an approved, unused approval with these same four
/// values, and marks it used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushDefaultBranchDetails {
    /// `owner/name`.
    pub repo: String,
    /// `refs/heads/<branch>`; no other ref can be pushed.
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// The commit the branch points at before the push.
    pub old_sha: String,
    /// The commit the push will set the branch to.
    pub new_sha: String,
}

impl PushDefaultBranchDetails {
    /// Read from an approval's `details`.
    pub fn from_details(details: &Map<String, Value>) -> Result<Self, serde_json::Error> {
        Self::deserialize(details)
    }
}

/// `git.pushed`: one ref update GitHub accepted from a push that went
/// through the git proxy, as the control plane itself saw it (decision
/// 0020, rule 5). The daemon can neither write it nor stop it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitPushed {
    /// `owner/name`.
    pub repo: String,
    /// The ref updated, `refs/heads/<branch>`.
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// The commit before; forty zeros when the push created the ref.
    pub old_sha: String,
    /// The commit after; forty zeros when the push deleted the ref.
    pub new_sha: String,
    /// The approval that let a default-branch push through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<Uuid>,
}

/// `approval.resolved`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalResolved {
    /// The approval.
    pub approval_id: Uuid,
    /// The decision.
    pub decision: ApprovalDecision,
    /// Who made it.
    pub by: ResolvedBy,
}

/// `artifact.created`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactCreated {
    /// The artifact.
    pub artifact_id: Uuid,
    /// What it is.
    pub kind: ArtifactKind,
    /// What the UI shows.
    pub title: String,
    /// Its media type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// Its size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// A video's length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Where a thing that lives elsewhere is, such as a pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Whether the bytes are in Nanode's storage.
    pub stored: bool,
    /// When the stored bytes expire.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub expires_at: Option<DateTime<Utc>>,
}

/// `notice`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    /// How serious.
    pub level: NoticeLevel,
    /// Stable code from client-protocol.md, Codes.
    pub code: ErrorCode,
    /// For people.
    pub message: String,
}

/// `thread.created`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadCreated {
    /// The thread's title.
    pub title: String,
    /// Its repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoRef>,
    /// Its model.
    pub model: String,
    /// The thread whose agent started this one (`thread.start`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<Uuid>,
}

/// `thread.state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadStateChanged {
    /// The new state.
    pub state: ThreadState,
    /// Why.
    pub reason: ThreadStateReason,
    /// More, for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `capsule.written`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapsuleWritten {
    /// The capsule's number.
    pub capsule_n: i64,
    /// Its `at_seq`.
    pub at_seq: i64,
    /// Its total size.
    pub bytes: u64,
    /// Bytes uploaded this time.
    pub new_bytes: u64,
}

/// `thread.restored`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRestored {
    /// The capsule restored.
    pub capsule_n: i64,
    /// Its `at_seq`.
    pub at_seq: i64,
}

/// `terminal.closed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalClosed {
    /// The terminal.
    pub terminal_id: String,
    /// Its process's exit code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// `desktop.state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopState {
    /// Whether the desktop runs.
    pub running: bool,
    /// Who holds it.
    pub control: ControlHolder,
    /// Why it changed. The contract lists no values.
    pub reason: String,
}

string_enum! {
    /// How a background task ended (`task.ended.status`).
    pub enum TaskEndStatus {
        /// Its process exited by itself; `exit_code` says how.
        Exited => "exited",
        /// The agent or the user stopped it; `stopped_by` says which.
        Stopped => "stopped",
        /// It ran past its time limit and was stopped.
        TimedOut => "timed_out",
        /// The daemon lost it: a daemon that starts reports a task an earlier
        /// one started and it can no longer find.
        Lost => "lost",
    }
}

string_enum! {
    /// Who stopped a background task (`task.ended.stopped_by`).
    pub enum TaskStoppedBy {
        /// The agent, with `task_stop`.
        Agent => "agent",
        /// The user, through the client API.
        User => "user",
    }
}

/// `task.started`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStarted {
    /// Opaque, unique in the thread.
    pub task_id: String,
    /// What the UI shows.
    pub title: String,
    /// The shell command it runs.
    pub command: String,
    /// Whether the agent is told when it ends, and a run waits for it.
    pub notify: bool,
    /// The `task_start` tool call that started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
}

/// `task.ended`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEnded {
    /// The task.
    pub task_id: String,
    /// How it ended.
    pub status: TaskEndStatus,
    /// Its process's exit code, when it exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Who stopped it, for `stopped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<TaskStoppedBy>,
    /// How long it ran.
    pub duration_ms: u64,
}

/// `thread.spawned`: the agent started another thread (`thread.start`).
/// Written by the control plane in the parent's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSpawned {
    /// The new thread.
    pub thread_id: Uuid,
    /// Its title.
    pub title: String,
    /// The `start_thread` tool call that asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
}

/// An ephemeral delta as the control plane forwards it (events.md, Ephemeral
/// deltas; client-protocol.md `delta`). Never stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    /// The thread.
    pub thread_id: Uuid,
    /// The item it extends.
    pub item_id: String,
    /// What it extends.
    pub kind: DeltaKind,
    /// Characters of this item and kind before `text`.
    pub offset: u64,
    /// The text.
    pub text: String,
}

/// The snapshot of one open item in `caught_up`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenItem {
    /// The item.
    pub item_id: String,
    /// The delta kind.
    pub kind: DeltaKind,
    /// The text held (for `tool_output`, at most the last 32 KiB).
    pub text: String,
    /// Characters before `text`; 0 unless the window cut the start off.
    pub text_offset: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_event_type_round_trips() {
        let raw = json!({
            "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01",
            "seq": 7,
            "ts": "2026-12-03T01:02:03.123Z",
            "type": "plan.updated",
            "turn_id": "0193a6c2-8000-7000-8000-00000000a001",
            "data": {"steps": [{"title": "a", "done": false}], "n": 1.5}
        });
        let event: Event = serde_json::from_value(raw.clone()).unwrap();
        let typed = event.parse().unwrap();
        assert!(matches!(&typed, EventData::Unknown { tag, .. } if tag == "plan.updated"));
        let rebuilt = Event::new(event.thread_id, event.seq, event.ts, event.turn_id, &typed).unwrap();
        assert_eq!(serde_json::to_value(&rebuilt).unwrap(), raw);
    }

    #[test]
    fn missing_or_null_data_reads_as_empty_object() {
        let base = json!({"thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01", "seq": 1,
                          "ts": "2026-12-03T01:02:03.123Z", "type": "future"});
        let a: Event = serde_json::from_value(base.clone()).unwrap();
        assert_eq!(a.data, json!({}));
        let mut with_null = base;
        with_null["data"] = Value::Null;
        with_null["turn_id"] = Value::Null;
        let b: Event = serde_json::from_value(with_null).unwrap();
        assert_eq!(b.data, json!({}));
        assert_eq!(b.turn_id, None);
        let written = serde_json::to_value(&b).unwrap();
        assert!(
            written.get("turn_id").is_none(),
            "absent optional field is omitted"
        );
        assert_eq!(written["data"], json!({}), "data is always written");
    }

    #[test]
    fn push_details_round_trip() {
        let d = PushDefaultBranchDetails {
            repo: "acme/web".into(),
            git_ref: "refs/heads/main".into(),
            old_sha: "1a2b".into(),
            new_sha: "9c1e".into(),
        };
        let Value::Object(details) = serde_json::to_value(&d).unwrap() else {
            panic!("not an object")
        };
        assert_eq!(PushDefaultBranchDetails::from_details(&details).unwrap(), d);
    }
}
