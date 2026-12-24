//! The event schema (`docs/contracts/events.md`): the durable event envelope,
//! its typed view, items, ephemeral deltas and the snapshot of open items, and
//! the rule for which events the daemon may write.

use chrono::{DateTime, Utc};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::codes::ErrorCode;
use crate::common::{
    AbortReason, ApprovalDecision, ApprovalKind, ArtifactKind, CancelReason, ControlHolder, DeltaKind,
    ErrorInfo, HarnessUsage, MessageMode, RepoRef, ResolvedBy, TerminalInfo, ThreadState, ThreadStateReason,
    TurnStatus, TurnUsage,
};
use crate::macros::null_default;
use crate::tagged::{Payload, TaggedUnion, read_fields, write_unknown};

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

impl EventData {
    /// Whether this is one of the two input types (`message.user`,
    /// `trigger.received`).
    pub fn is_input(&self) -> bool {
        is_input_type(self.tag())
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

string_enum! {
    /// The channel a tool acts through.
    pub enum ToolChannel {
        /// A shell command.
        Shell => "shell",
        /// File reads and edits.
        Files => "files",
        /// The browser through DevTools.
        Browser => "browser",
        /// Screenshots, mouse and keyboard.
        Pixels => "pixels",
        /// The accessibility tree.
        Accessibility => "accessibility",
        /// Nanode's own tools.
        Nanode => "nanode",
        /// A subagent the call started (`run_subagent`).
        Agent => "agent",
        /// Anything else.
        Other => "other",
    }
}

string_enum! {
    /// The status of a tool call.
    pub enum ToolStatus {
        /// Still running.
        Running => "running",
        /// Finished without error.
        Ok => "ok",
        /// Finished with an error.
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

/// One visible step of a turn (events.md, Items).
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Unique within the thread; at most 64 ASCII characters.
    pub id: String,
    /// One line for the UI. A reader that does not know the kind shows this.
    pub title: String,
    /// `kind` and the fields that go with it.
    pub detail: ItemDetail,
}

impl Item {
    /// The item's `kind`.
    pub fn kind(&self) -> &str {
        self.detail.tag()
    }
}

impl Serialize for Item {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Fields<'a> {
            id: &'a str,
            kind: &'a str,
            title: &'a str,
            #[serde(flatten)]
            detail: Payload<'a, ItemDetail>,
        }
        let (id, title) = (&self.id, &self.title);
        if let ItemDetail::Unknown { tag, payload } = &self.detail {
            return write_unknown(
                &[("id", id), ("kind", tag), ("title", title)],
                payload,
                serializer,
            );
        }
        Fields {
            id,
            kind: self.kind(),
            title,
            detail: Payload(&self.detail),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Item {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ItemVisitor)
    }
}

struct ItemVisitor;

impl<'de> Visitor<'de> for ItemVisitor {
    type Value = Item;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a map")
    }

    fn visit_map<A: MapAccess<'de>>(self, object: A) -> Result<Item, A::Error> {
        let ([id, kind, title], detail) = read_fields(object, ["id", "kind", "title"])?;
        Ok(Item {
            id: id.into_owned(),
            title: title.into_owned(),
            detail: ItemDetail::read(&kind, detail.into_deserializer())?,
        })
    }
}

tagged_union! {
    /// An item's `kind` and its extra fields. An unknown kind keeps its fields.
    pub enum ItemDetail {
        /// Text from the model. Title `Message`.
        "agent_message" => AgentMessage(TextItem),
        /// A summary of the model's thinking. Title `Thinking`.
        "reasoning" => Reasoning(TextItem),
        /// A tool call. Title chosen per tool.
        "tool_call" => ToolCall(ToolCall),
    }
}

/// The fields of an `agent_message` or `reasoning` item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextItem {
    /// The text; empty in `item.started`.
    pub text: String,
}

/// The fields of a `tool_call` item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The tool's name.
    pub tool: String,
    /// The channel it acts through.
    pub channel: ToolChannel,
    /// Its input, as given to the tool.
    pub input: Value,
    /// `running` in `item.started`.
    pub status: ToolStatus,
    /// Its output; absent in `item.started`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<ToolOutput>,
    /// The command's exit code, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The terminal the command ran in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    /// How long it ran; on completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The subagent that made the call: the id of the `run_subagent` item
    /// that owns it. Absent for the main agent's own calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// A tool's output as an event carries it: at most 32 KiB, the first 8 KiB
/// and the last 24 KiB (see [`crate::text::truncate_tool_output`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// The text kept.
    pub text: String,
    /// Whether text was cut.
    pub truncated: bool,
    /// The real size of the whole output, in bytes.
    pub total_bytes: u64,
}

impl ToolOutput {
    /// The event form of a whole output.
    pub fn from_full(full: &str) -> Self {
        let (text, truncated) = crate::text::truncate_tool_output(full);
        Self {
            text,
            truncated,
            total_bytes: full.len() as u64,
        }
    }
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

    /// As an approval's `details`.
    pub fn to_details(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("repo".into(), Value::String(self.repo.clone()));
        map.insert("ref".into(), Value::String(self.git_ref.clone()));
        map.insert("old_sha".into(), Value::String(self.old_sha.clone()));
        map.insert("new_sha".into(), Value::String(self.new_sha.clone()));
        map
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

/// The only event types the daemon may append (events.md, What the daemon may write).
pub const DAEMON_WRITABLE_TYPES: &[&str] = &[
    "turn.started",
    "turn.completed",
    "item.started",
    "item.completed",
    "input.consumed",
    "input.cancelled",
    "context.compacted",
    "notice",
    "terminal.opened",
    "terminal.closed",
    "desktop.state",
    "task.started",
    "task.ended",
];

/// Whether the daemon may append an event of this type.
pub fn daemon_may_write(event_type: &str) -> bool {
    DAEMON_WRITABLE_TYPES.contains(&event_type)
}

/// What a daemon event's `turn_id` must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnIdRule {
    /// A new turn's id: absent from the log so far, with no turn open.
    NewTurn,
    /// The open turn.
    OpenTurn,
    /// The open turn, or absent.
    OpenTurnOrAbsent,
    /// Absent.
    Absent,
}

/// The `turn_id` rule for a type the daemon may write, or `None` for any
/// other type.
pub fn daemon_turn_rule(event_type: &str) -> Option<TurnIdRule> {
    Some(match event_type {
        "turn.started" => TurnIdRule::NewTurn,
        "turn.completed" | "item.started" | "item.completed" | "context.compacted" => TurnIdRule::OpenTurn,
        "input.consumed" | "notice" | "terminal.opened" | "terminal.closed" | "desktop.state"
        | "task.started" | "task.ended" => TurnIdRule::OpenTurnOrAbsent,
        "input.cancelled" => TurnIdRule::Absent,
        _ => return None,
    })
}

/// What the control plane does with an event from the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonEventVerdict {
    /// Append it.
    Append,
    /// Its `turn_id` names a turn already closed: acknowledge and drop it.
    Drop,
    /// A type the daemon may not write, or a wrong `turn_id`: close the
    /// socket with 4400.
    Reject,
}

/// Check a daemon event against the thread's open turn (events.md, What the
/// daemon may write).
///
/// `open_turn` is the thread's open turn. `turn_in_log` says whether a turn id
/// already appears in the thread's log; a turn in the log that is not the open
/// one is closed.
pub fn check_daemon_event(
    event_type: &str,
    turn_id: Option<Uuid>,
    open_turn: Option<Uuid>,
    turn_in_log: impl Fn(Uuid) -> bool,
) -> DaemonEventVerdict {
    use DaemonEventVerdict::*;
    let Some(rule) = daemon_turn_rule(event_type) else {
        return Reject;
    };
    let Some(turn) = turn_id else {
        return match rule {
            TurnIdRule::OpenTurnOrAbsent | TurnIdRule::Absent => Append,
            TurnIdRule::NewTurn | TurnIdRule::OpenTurn => Reject,
        };
    };
    if open_turn == Some(turn) {
        return match rule {
            TurnIdRule::OpenTurn | TurnIdRule::OpenTurnOrAbsent => Append,
            TurnIdRule::NewTurn | TurnIdRule::Absent => Reject,
        };
    }
    if turn_in_log(turn) {
        // A closed turn: whatever the type, the event is late, not wrong.
        return Drop;
    }
    match rule {
        TurnIdRule::NewTurn if open_turn.is_none() => Append,
        _ => Reject,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn uuid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn allowlist_matches_rules() {
        for t in DAEMON_WRITABLE_TYPES {
            assert!(daemon_turn_rule(t).is_some(), "{t}");
            assert!(EventData::KNOWN.contains(t), "{t}");
        }
        assert!(!daemon_may_write("message.user"));
        assert!(!daemon_may_write("approval.requested"));
        assert!(!daemon_may_write("git.pushed"));
        assert!(!daemon_may_write("thread.spawned"));
        assert!(daemon_may_write("task.started"));
        assert!(daemon_may_write("task.ended"));
        assert_eq!(daemon_turn_rule("thread.state"), None);
    }

    #[test]
    fn daemon_event_checks() {
        use DaemonEventVerdict::*;
        let open = uuid(1);
        let closed = uuid(2);
        let fresh = uuid(3);
        let in_log = |t: Uuid| t == open || t == closed;

        assert_eq!(
            check_daemon_event("turn.started", Some(fresh), None, in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("turn.started", Some(fresh), Some(open), in_log),
            Reject
        );
        assert_eq!(
            check_daemon_event("turn.started", Some(open), Some(open), in_log),
            Reject
        );
        assert_eq!(check_daemon_event("turn.started", None, None, in_log), Reject);
        assert_eq!(
            check_daemon_event("turn.started", Some(closed), None, in_log),
            Drop
        );

        assert_eq!(
            check_daemon_event("item.completed", Some(open), Some(open), in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("item.completed", None, Some(open), in_log),
            Reject
        );
        assert_eq!(
            check_daemon_event("item.completed", Some(closed), Some(open), in_log),
            Drop
        );
        assert_eq!(
            check_daemon_event("item.completed", Some(fresh), Some(open), in_log),
            Reject
        );

        assert_eq!(check_daemon_event("input.consumed", None, None, in_log), Append);
        assert_eq!(
            check_daemon_event("input.consumed", Some(open), Some(open), in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("input.cancelled", None, Some(open), in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("input.cancelled", Some(open), Some(open), in_log),
            Reject
        );
        assert_eq!(check_daemon_event("notice", None, Some(open), in_log), Append);
        assert_eq!(
            check_daemon_event("desktop.state", Some(closed), None, in_log),
            Drop
        );
        assert_eq!(check_daemon_event("task.started", None, None, in_log), Append);
        assert_eq!(
            check_daemon_event("task.ended", Some(open), Some(open), in_log),
            Append
        );
        assert_eq!(
            check_daemon_event("task.ended", Some(fresh), Some(open), in_log),
            Reject
        );
        assert_eq!(check_daemon_event("thread.spawned", None, None, in_log), Reject);

        assert_eq!(check_daemon_event("message.user", None, None, in_log), Reject);
        assert_eq!(check_daemon_event("future.type", None, None, in_log), Reject);
    }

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
    fn unknown_item_kind_keeps_its_fields() {
        let raw = json!({"id": "it_9", "kind": "plan", "title": "Plan", "steps": ["a", "b"]});
        let item: Item = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(item.kind(), "plan");
        assert_eq!(item.title, "Plan");
        assert_eq!(serde_json::to_value(&item).unwrap(), raw);
    }

    #[test]
    fn tool_output_from_full() {
        let out = ToolOutput::from_full("hi");
        assert_eq!(
            out,
            ToolOutput {
                text: "hi".into(),
                truncated: false,
                total_bytes: 2
            }
        );
        let big = "x".repeat(40_000);
        let out = ToolOutput::from_full(&big);
        assert!(out.truncated);
        assert_eq!(out.total_bytes, 40_000);
        assert_eq!(out.text.len(), 32 * 1024);
    }

    #[test]
    fn push_details_round_trip() {
        let d = PushDefaultBranchDetails {
            repo: "acme/web".into(),
            git_ref: "refs/heads/main".into(),
            old_sha: "1a2b".into(),
            new_sha: "9c1e".into(),
        };
        assert_eq!(
            PushDefaultBranchDetails::from_details(&d.to_details()).unwrap(),
            d
        );
    }
}
