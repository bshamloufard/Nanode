//! The daemon protocol (`docs/contracts/daemon-protocol.md`): messages both
//! ways tagged by `t`, the request and response envelopes with typed params
//! and results per `method`, the terminal frame codec and close codes.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::capsule::{BlobRef, Manifest, Sha256Hex};
use crate::client::{DiffResult, FilesResult, TaskList, TaskOutput, TaskStopped};
use crate::codes::ErrorCode;
use crate::common::{
    AbortReason, ApprovalDecision, ApprovalKind, ArtifactKind, ControlHolder, DeltaKind, DesktopInfo,
    ErrorInfo, Harness, MessageMode, ModelProvider, RepoRef, TaskInfo, TaskState, TerminalInfo,
};
use crate::events::{Event, EventData, TriggerSource, empty_object, object_or_empty};
use crate::frame::{FrameError, FrameKind};
use crate::json::encoded_len;
use crate::macros::{Empty, null_default};
use crate::secret::Secret;
use crate::tagged::{Payload, TaggedUnion};

/// WebSocket close codes the control plane uses on the daemon socket
/// (daemon-protocol.md, Handshake).
pub mod close {
    /// A message broke this protocol: log, reconnect with backoff.
    pub const PROTOCOL_VIOLATION: u16 = 4400;
    /// Token missing, invalid or expired: read the boot file again, reconnect.
    pub const UNAUTHORIZED: u16 = 4401;
    /// The thread is not `waking`, `active` or `pausing`: reconnect with backoff.
    pub const NOT_RUNNING: u16 = 4403;
    /// A newer connection for the same sandbox replaced this one.
    pub const REPLACED: u16 = 4409;
    /// The sandbox's generation is no longer current: stop the harness and exit.
    pub const STALE_GENERATION: u16 = 4410;
    /// Over the event rate: reconnect with backoff and resend.
    pub const RATE_LIMITED: u16 = 4429;
}

/// Seconds after which a request without an answer has failed.
pub const REQUEST_TIMEOUT_SECS: u64 = 60;
/// The same, for `capsule.write`.
pub const CAPSULE_WRITE_TIMEOUT_SECS: u64 = 300;

tagged_union! {
    /// A text frame from the daemon to the control plane.
    pub enum DaemonToControl {
        /// First message on every connection.
        "hello" => Hello(Hello),
        /// A durable event; the control plane assigns `seq`.
        "event" => Event(DaemonEvent),
        /// Ephemeral streamed text.
        "delta" => Delta(DaemonDelta),
        /// The daemon's state; on every change and at least every 30 seconds.
        "status" => Status(Status),
        /// The result of a requested restore.
        "restore.done" => RestoreDone(RestoreDone),
        /// A request to the control plane.
        "req" => Req(DaemonRequest),
        /// The answer to a control-plane request.
        "res" => Res(Response),
    }
}
internally_tagged!(DaemonToControl, "t");

tagged_union! {
    /// A text frame from the control plane to the daemon.
    pub enum ControlToDaemon {
        /// The reply to `hello`.
        "welcome" => Welcome(Welcome),
        /// Events up to `n` are taken.
        "event.ack" => EventAck(EventAck),
        /// The thread's model changed; it holds from the next run.
        "config" => Config(ConfigChange),
        /// An input to deliver to the harness.
        "input" => Input(Input),
        /// Stop the open turn.
        "abort" => Abort(Abort),
        /// The decision on an earlier `approval.request`.
        "approval.resolved" => ApprovalResolved(ApprovalResolution),
        /// Fresh proxy and git tokens.
        "token" => Token(Tokens),
        /// The user's secrets changed: ask `secrets.list` again.
        "secrets.changed" => SecretsChanged(Empty),
        /// The user's Claude plan or Anthropic API key changed: ask
        /// `claude_plan.get` again before the next run.
        "claude_plan.changed" => ClaudePlanChanged(Empty),
        /// A request to the daemon.
        "req" => Req(ControlRequest),
        /// The answer to a daemon request.
        "res" => Res(Response),
    }
}
internally_tagged!(ControlToDaemon, "t");

string_enum! {
    /// How the daemon process came to be connecting (`hello.start`).
    pub enum StartKind {
        /// A new VM; nothing restored yet.
        Fresh => "fresh",
        /// The same daemon process reconnecting, for example after a pause.
        Resumed => "resumed",
        /// A new daemon process in a VM that already holds the workspace.
        Restarted => "restarted",
    }
}

string_enum! {
    /// What the daemon's machine can do (`hello.capabilities`).
    pub enum Capability {
        /// Terminals.
        Terminals => "terminals",
        /// A desktop.
        Desktop => "desktop",
        /// Screen recording.
        Record => "record",
    }
}

string_enum! {
    /// The harness's state in `status`.
    pub enum HarnessStatus {
        /// Running.
        Running => "running",
        /// Being restarted after it died.
        Restarting => "restarting",
        /// Died three times in five minutes; not restarted.
        Unavailable => "unavailable",
    }
}

string_enum! {
    /// What an `input` is.
    pub enum InputKind {
        /// A user message.
        Message => "message",
        /// A trigger.
        Trigger => "trigger",
    }
}

string_enum! {
    /// Why the control plane asks for a capsule.
    pub enum CapsuleWriteReason {
        /// Before a pause.
        Pause => "pause",
        /// Asked for by hand.
        Manual => "manual",
        /// The stored capsule is known to be bad or incomplete: write one
        /// even if nothing changed since the last.
        Repair => "repair",
    }
}

/// The harness the daemon drives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessInfo {
    /// `pi`.
    pub name: String,
    /// Its version.
    pub version: String,
}

/// `hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The version the daemon speaks: 1.
    pub protocol: u32,
    /// The daemon's own version.
    pub daemon_version: String,
    /// New each time the daemon process starts.
    pub boot_id: Uuid,
    /// The harness.
    pub harness: HarnessInfo,
    /// How the process came to be connecting.
    pub start: StartKind,
    /// The daemon's input mark.
    pub last_input_seq: i64,
    /// The `n` of the next durable event the daemon will send.
    pub next_event_n: i64,
    /// The daemon's open turn; omitted when none is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<Uuid>,
    /// Approvals the daemon is still waiting on.
    pub open_approvals: Vec<Uuid>,
    /// What the machine can do.
    pub capabilities: Vec<Capability>,
}

/// `welcome`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// The version the control plane speaks: 1.
    pub protocol: u32,
    /// The thread, fixed from the connection's token.
    pub thread_id: Uuid,
    /// The next session token; written to disk before anything else.
    pub session_token: Secret,
    /// For model calls.
    pub proxy_token: Secret,
    /// For the git proxy.
    pub git_token: Secret,
    /// The highest `n` taken for this `boot_id`; 0 for a new one.
    pub acked_event_n: i64,
    /// The daemon's open turn, which the control plane has already closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_turn_id: Option<Uuid>,
    /// Decisions on `open_approvals` made while the daemon was away. Always
    /// written, possibly empty.
    #[serde(default, deserialize_with = "null_default")]
    pub resolved_approvals: Vec<ApprovalResolution>,
    /// An abort that could not be delivered while the daemon was away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abort: Option<Abort>,
    /// The thread's configuration.
    pub config: DaemonConfig,
    /// A capsule to restore before accepting input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Restore>,
}

/// `welcome.config`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonConfig {
    /// The program that runs the thread's agent, fixed for its life
    /// (decision 0032). Absent reads as `pi`.
    #[serde(default)]
    pub harness: Harness,
    /// The thread's model.
    pub model: String,
    /// The models of `GET /v1/models` that run in the thread's harness,
    /// which the thread may change to: the harness is told of them all when
    /// it starts, so a change is the harness's own switch (daemon-protocol.md,
    /// Model changes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// The provider of each model in `model` and `models` that is not
    /// Anthropic's; a model absent from it is Anthropic's (what a control
    /// plane before decision 0031 sends). The harness reaches each provider
    /// through its own forwarder route.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_providers: BTreeMap<String, ModelProvider>,
    /// The thread's repository; omitted for a thread without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoRef>,
    /// Limits for the daemon. The contract does not define its fields, so it
    /// is kept as an object.
    #[serde(default, deserialize_with = "null_default")]
    pub limits: Map<String, Value>,
    /// The identity the agent commits as.
    pub git_user: GitUser,
    /// The git proxy's base URL, for `insteadOf`.
    pub git_proxy_url: String,
}

/// The identity the agent commits as.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitUser {
    /// `user.name`.
    pub name: String,
    /// `user.email`.
    pub email: String,
}

/// `welcome.restore`: a capsule and signed URLs for its blobs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restore {
    /// The manifest, with `n`.
    pub manifest: Manifest,
    /// A signed GET URL per blob.
    pub blobs: BTreeMap<BlobRef, Secret>,
}

/// `approval.resolved` (and each of `welcome.resolved_approvals`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalResolution {
    /// The approval.
    pub approval_id: Uuid,
    /// The decision.
    pub decision: ApprovalDecision,
}

/// `abort` (and `welcome.abort`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Abort {
    /// `user`, `max_turn` or `no_events`.
    pub reason: AbortReason,
    /// The thread's newest input when the abort was asked for. Inputs at or
    /// below it that reach the daemon later are cancelled.
    pub through_input_seq: i64,
}

/// `event` from the daemon: a durable event before it has a `seq`. `data`
/// may be of a type this build does not know, so `Debug` prints its size,
/// not its content.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonEvent {
    /// Counter per `boot_id`, from 1.
    pub n: i64,
    /// When it happened, by the daemon's clock.
    #[serde(with = "crate::time::ts")]
    pub ts: DateTime<Utc>,
    /// The event type.
    #[serde(rename = "type")]
    pub event_type: String,
    /// Its turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<Uuid>,
    /// Type-specific object; `{}` when absent.
    #[serde(default = "empty_object", deserialize_with = "object_or_empty")]
    pub data: Value,
}

impl std::fmt::Debug for DaemonEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonEvent")
            .field("n", &self.n)
            .field("ts", &self.ts)
            .field("type", &self.event_type)
            .field("turn_id", &self.turn_id)
            .field("data_bytes", &encoded_len(&self.data).unwrap_or(0))
            .finish()
    }
}

impl DaemonEvent {
    /// An event built from its typed data.
    pub fn new(
        n: i64,
        ts: DateTime<Utc>,
        turn_id: Option<Uuid>,
        data: &EventData,
    ) -> Result<Self, serde_json::Error> {
        let (event_type, data) = data.to_parts()?;
        Ok(Self {
            n,
            ts,
            event_type,
            turn_id,
            data,
        })
    }

    /// The typed view of `type` and `data`. Copies only what it keeps.
    pub fn parse(&self) -> Result<EventData, serde_json::Error> {
        EventData::from_parts_ref(&self.event_type, &self.data)
    }

    /// The stored event, with its `seq` and a `ts` no later than the append's
    /// commit time (events.md, Envelope).
    pub fn into_event(self, thread_id: Uuid, seq: i64, commit_time: DateTime<Utc>) -> Event {
        Event {
            thread_id,
            seq,
            ts: self.ts.min(commit_time),
            event_type: self.event_type,
            turn_id: self.turn_id,
            data: self.data,
        }
    }
}

/// `delta` from the daemon. The thread is the connection's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonDelta {
    /// The item.
    pub item_id: String,
    /// What it extends.
    pub kind: DeltaKind,
    /// Characters before `text`.
    pub offset: u64,
    /// The text.
    pub text: String,
}

/// `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// The open turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<Uuid>,
    /// The daemon's input mark.
    pub last_input_seq: i64,
    /// Moves on every harness event, and at least once a minute while a tool
    /// call's process is alive.
    #[serde(with = "crate::time::ts")]
    pub last_activity_at: DateTime<Utc>,
    /// The open terminals.
    pub terminals: Vec<TerminalInfo>,
    /// Every background task the daemon knows: the running ones and the
    /// ended ones it still remembers. The whole list each time; absent reads
    /// as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskInfo>,
    /// The desktop.
    pub desktop: DesktopInfo,
    /// The workspace changed since the last capsule.
    pub dirty: bool,
    /// The harness's state.
    pub harness: HarnessStatus,
}

/// `restore.done`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreDone {
    /// Whether steps 1 to 4 of the restore succeeded.
    pub ok: bool,
    /// The manifest's `n`.
    pub capsule_n: i64,
    /// The input mark after the restore.
    pub last_input_seq: i64,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    /// What could not be carried: repository warnings (`merge_state_dropped`)
    /// and refused archive entries. Always written, possibly empty.
    #[serde(default, deserialize_with = "null_default")]
    pub warnings: Vec<String>,
}

/// `event.ack`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventAck {
    /// Everything up to this `n` is taken.
    pub n: i64,
    /// What `n` became; omitted when the event was dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
}

/// `config`: what of `welcome.config` changed since. Sent before the
/// first input that should run on it (daemon-protocol.md, Model changes).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigChange {
    /// The thread's model, in place of `welcome.config.model`.
    pub model: String,
}

/// `input`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Input {
    /// The input's `seq`.
    pub seq: i64,
    /// A message or a trigger.
    pub kind: InputKind,
    /// Always `queue` for a trigger.
    pub mode: MessageMode,
    /// The text for the harness.
    pub text: String,
    /// A trigger's source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TriggerSource>,
}

/// `token`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// The new proxy token.
    pub proxy_token: Secret,
    /// The new git token.
    pub git_token: Secret,
}

/// The `id` that pairs a `res` with its `req` on one connection. The contract
/// does not give its type; this crate uses an unsigned integer.
pub type RequestId = u64;

/// `req` from the daemon. `Debug` prints the method, never the params.
#[derive(Clone, PartialEq)]
pub struct DaemonRequest {
    /// Pairs the `res` on this connection.
    pub id: RequestId,
    /// Chosen by the daemon for one logical request and reused on every
    /// resend; the control plane answers a repeat with the stored result.
    pub key: String,
    /// The method and its params.
    pub call: DaemonCall,
}

/// `req` from the control plane. `Debug` prints the method, never the
/// params.
#[derive(Clone, PartialEq)]
pub struct ControlRequest {
    /// Pairs the `res` on this connection.
    pub id: RequestId,
    /// The method and its params.
    pub call: ControlCall,
}

/// The size of a call's params as written; 0 when they cannot be written.
fn params_len<C: TaggedUnion>(call: &C) -> usize {
    encoded_len(&Payload(call)).unwrap_or(0)
}

impl std::fmt::Debug for DaemonRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonRequest")
            .field("id", &self.id)
            .field("key", &self.key)
            .field("method", &self.call.tag())
            .field("params_bytes", &params_len(&self.call))
            .finish()
    }
}

impl std::fmt::Debug for ControlRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlRequest")
            .field("id", &self.id)
            .field("method", &self.call.tag())
            .field("params_bytes", &params_len(&self.call))
            .finish()
    }
}

/// Either request as it is written.
#[derive(Serialize)]
#[serde(bound(serialize = "C: TaggedUnion"))]
struct RequestFields<'a, C> {
    id: RequestId,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<&'a str>,
    method: &'a str,
    params: Payload<'a, C>,
}

/// Either request as it is read.
#[derive(Deserialize)]
struct RawRequest {
    id: RequestId,
    #[serde(default)]
    key: Option<String>,
    method: String,
    #[serde(default = "empty_object", deserialize_with = "object_or_empty")]
    params: Value,
}

impl Serialize for DaemonRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RequestFields {
            id: self.id,
            key: Some(&self.key),
            method: self.call.tag(),
            params: Payload(&self.call),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DaemonRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawRequest::deserialize(deserializer)?;
        let key = raw.key.ok_or_else(|| serde::de::Error::missing_field("key"))?;
        let call = DaemonCall::from_parts(&raw.method, raw.params).map_err(serde::de::Error::custom)?;
        Ok(Self {
            id: raw.id,
            key,
            call,
        })
    }
}

impl Serialize for ControlRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RequestFields {
            id: self.id,
            key: None,
            method: self.call.tag(),
            params: Payload(&self.call),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ControlRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawRequest::deserialize(deserializer)?;
        let call = ControlCall::from_parts(&raw.method, raw.params).map_err(serde::de::Error::custom)?;
        Ok(Self { id: raw.id, call })
    }
}

/// `res`, either way. A method whose result is "none" answers `ok: true`
/// with no `result`. `Debug` prints the size of `result`, never its content
/// (`secrets.list` answers with the user's secrets, `capsule.begin` with
/// signed URLs), and the error's code.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// The `id` of the `req`.
    pub id: RequestId,
    /// Whether it succeeded.
    pub ok: bool,
    /// The method's result; type it with [`Response::result_as`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("id", &self.id)
            .field("ok", &self.ok)
            .field(
                "result_bytes",
                &self
                    .result
                    .as_ref()
                    .map(|result| encoded_len(result).unwrap_or(0)),
            )
            .field("error_code", &self.error.as_ref().map(|e| e.code.as_str()))
            .finish()
    }
}

impl Response {
    /// A success carrying a result.
    pub fn success<T: Serialize>(id: RequestId, result: &T) -> Result<Self, serde_json::Error> {
        Ok(Self {
            id,
            ok: true,
            result: Some(serde_json::to_value(result)?),
            error: None,
        })
    }

    /// A success for a method with no result.
    pub fn done(id: RequestId) -> Self {
        Self {
            id,
            ok: true,
            result: None,
            error: None,
        }
    }

    /// A failure.
    pub fn failure(id: RequestId, error: ErrorInfo) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(error),
        }
    }

    /// The result as the type its method returns; `{}` when absent.
    pub fn result_as<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        match &self.result {
            None | Some(Value::Null) => T::deserialize(Map::new()),
            Some(result) => T::deserialize(result),
        }
    }
}

tagged_union! {
    /// A daemon request's `method` and `params` (daemon-protocol.md, Requests
    /// the daemon makes).
    pub enum DaemonCall {
        /// Which blobs does storage lack? Result [`CapsuleBeginResult`].
        "capsule.begin" => CapsuleBegin(CapsuleBegin),
        /// Commit a manifest. Result [`CapsuleCommitResult`].
        "capsule.commit" => CapsuleCommit(CapsuleCommit),
        /// Start an artifact upload. Result [`ArtifactBeginResult`].
        "artifact.begin" => ArtifactBegin(ArtifactBegin),
        /// Finish an upload; the control plane appends `artifact.created`. No result.
        "artifact.commit" => ArtifactCommit(ArtifactCommit),
        /// Record something stored elsewhere. Result [`ArtifactLinkResult`].
        "artifact.link" => ArtifactLink(ArtifactLink),
        /// Open a pull request. Result [`PrOpenResult`].
        "pr.open" => PrOpen(PrOpen),
        /// Ask for an approval. Result [`ApprovalRequestResult`].
        "approval.request" => ApprovalRequest(ApprovalRequest),
        /// Withdraw an approval. No result.
        "approval.cancel" => ApprovalCancel(ApprovalCancel),
        /// The user's secrets. Result [`SecretsListResult`].
        "secrets.list" => SecretsList(Empty),
        /// Start a new thread from this one. Result [`ThreadStartResult`].
        "thread.start" => ThreadStart(ThreadStart),
        /// The user's Claude plan token, for a `claude_code` thread. Result
        /// [`ClaudePlanGetResult`]; never logged.
        "claude_plan.get" => ClaudePlanGet(Empty),
        /// What Claude Code said of the plan. No result.
        "claude_plan.report" => ClaudePlanReport(ClaudePlanReportParams),
    }
}

tagged_union! {
    /// A control-plane request's `method` and `params` (daemon-protocol.md,
    /// Requests the control plane makes).
    pub enum ControlCall {
        /// Write a capsule. Result [`CapsuleWriteResult`].
        "capsule.write" => CapsuleWrite(CapsuleWrite),
        /// Open or attach a terminal. Result [`TermOpenResult`].
        "term.open" => TermOpen(TermOpen),
        /// Resize. No result.
        "term.resize" => TermResize(TermResize),
        /// Detach. No result.
        "term.detach" => TermDetach(TermDetach),
        /// List a directory or read a file. Result [`FilesResult`].
        "fs.read" => FsRead(FsRead),
        /// Per-repository diffs against base. Result [`DiffResult`].
        "git.diff" => GitDiff(Empty),
        /// Start the desktop. Result [`DesktopStartResult`].
        "desktop.start" => DesktopStart(DesktopStart),
        /// Stop the desktop. No result.
        "desktop.stop" => DesktopStop(Empty),
        /// Give the desktop to the user or the agent. No result.
        "desktop.control" => DesktopControl(DesktopControlParams),
        /// Stop the harness cleanly and exit. No result.
        "shutdown" => Shutdown(Shutdown),
        /// The background tasks. Result [`TaskList`].
        "task.list" => TaskList(Empty),
        /// Read a task's output. Result [`TaskReadResult`].
        "task.read" => TaskRead(TaskRead),
        /// Stop a task. Result [`TaskStopped`].
        "task.stop" => TaskStop(TaskStop),
    }
}

/// One blob in `capsule.begin`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobSize {
    /// The hex digest (the blob's storage key, without `sha256:`).
    pub sha256: Sha256Hex,
    /// Its size.
    pub bytes: u64,
}

/// `capsule.begin` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapsuleBegin {
    /// Every blob of the capsule being written.
    pub blobs: Vec<BlobSize>,
}

/// `capsule.begin` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapsuleBeginResult {
    /// The blobs storage lacks, each with a URL that accepts that one object.
    pub missing: Vec<MissingBlob>,
}

/// A blob to upload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingBlob {
    /// The hex digest.
    pub sha256: Sha256Hex,
    /// Signed; a credential.
    pub put_url: Secret,
}

/// `capsule.commit` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapsuleCommit {
    /// The manifest, without `n`.
    pub manifest: Manifest,
}

/// `capsule.commit` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapsuleCommitResult {
    /// The `n` assigned.
    pub capsule_n: i64,
}

/// `artifact.begin` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactBegin {
    /// What it is.
    pub kind: ArtifactKind,
    /// What the UI shows.
    pub title: String,
    /// Its media type.
    pub mime: String,
    /// Its size.
    pub bytes: u64,
    /// A video's length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// `artifact.begin` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactBeginResult {
    /// The artifact.
    pub artifact_id: Uuid,
    /// Signed; a credential.
    pub put_url: Secret,
}

/// `artifact.commit` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactCommit {
    /// The artifact.
    pub artifact_id: Uuid,
}

/// `artifact.link` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactLink {
    /// What it is.
    pub kind: ArtifactKind,
    /// What the UI shows.
    pub title: String,
    /// Where it lives.
    pub url: String,
}

/// `artifact.link` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactLinkResult {
    /// The artifact.
    pub artifact_id: Uuid,
}

/// `pr.open` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrOpen {
    /// `owner/name`; must be the thread's repository.
    pub repo: String,
    /// The branch with the work.
    pub head: String,
    /// The branch to merge into.
    pub base: String,
    /// The pull request's title.
    pub title: String,
    /// Its description.
    pub body: String,
    /// Open as a draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<bool>,
}

/// `pr.open` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrOpenResult {
    /// The pull request's page.
    pub url: String,
    /// Its number.
    pub number: u64,
}

/// `approval.request` params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// What it is for.
    pub kind: ApprovalKind,
    /// One line for the UI.
    pub summary: String,
    /// Kind-specific object.
    #[serde(default, deserialize_with = "null_default")]
    pub details: Map<String, Value>,
    /// The tool call that asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
}

/// `approval.request` result. The decision arrives later as `approval.resolved`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequestResult {
    /// The approval.
    pub approval_id: Uuid,
}

/// `approval.cancel` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalCancel {
    /// The approval.
    pub approval_id: Uuid,
}

/// `secrets.list` result. Never logged, never in a capsule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretsListResult {
    /// The user's secrets.
    pub secrets: Vec<SecretValue>,
}

/// One secret, with its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretValue {
    /// The environment variable name.
    pub name: String,
    /// The value.
    pub value: Secret,
}

/// `thread.start` params: a new thread for the same user, repository, model
/// and effort, whose first input is `prompt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadStart {
    /// The new thread's title.
    pub title: String,
    /// Its first input, a `trigger.received` with source `thread`.
    pub prompt: String,
    /// The branch it starts from; the parent's base branch when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    /// The `start_thread` tool call that asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
}

/// `thread.start` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadStartResult {
    /// The new thread.
    pub thread_id: Uuid,
}

/// `claude_plan.get` result. Never logged, never in a capsule. The token
/// goes only into the environment of the `claude` process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudePlanGetResult {
    /// The plan's setup token, for `CLAUDE_CODE_OAUTH_TOKEN`; absent when
    /// the user has no plan, or its status is `needs_sign_in`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Secret>,
    /// When a plan reported used up is usable again; absent when it is not
    /// known to be used up.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub resets_at: Option<DateTime<Utc>>,
    /// Which plan `token` is: when it was connected. Present with `token`;
    /// a report about this token echoes it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub connected_at: Option<DateTime<Utc>>,
    /// Whether the user has an Anthropic API key of their own, so a run can
    /// go on on it through the model proxy when the plan is used up.
    pub user_key: bool,
}

string_enum! {
    /// What Claude Code said of the plan (`claude_plan.report`).
    pub enum ClaudePlanReportStatus {
        /// Used up until `resets_at`.
        Limited => "limited",
        /// Anthropic refused the token.
        Refused => "refused",
        /// A run on the plan worked.
        Ok => "ok",
    }
}

/// `claude_plan.report` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudePlanReportParams {
    /// What happened.
    pub status: ClaudePlanReportStatus,
    /// The `connected_at` of the `claude_plan.get` answer whose token the
    /// run used: a report about a plan since replaced is ignored.
    #[serde(with = "crate::time::ts")]
    pub connected_at: DateTime<Utc>,
    /// For `limited`, required: when the plan resets, as Claude Code said.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub resets_at: Option<DateTime<Utc>>,
}

/// `capsule.write` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapsuleWrite {
    /// Why.
    pub reason: CapsuleWriteReason,
}

/// `capsule.write` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapsuleWriteResult {
    /// The capsule written, or the current one when skipped.
    pub capsule_n: i64,
    /// True when nothing changed.
    pub skipped: bool,
}

/// `term.open` params. Without `terminal_id` it creates another terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermOpen {
    /// Attach to this terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

/// `term.open` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermOpenResult {
    /// The terminal.
    pub terminal_id: String,
    /// The number for binary frames.
    pub number: u32,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
    /// Whether a terminal was created.
    pub created: bool,
}

/// `term.resize` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermResize {
    /// From `term.open`'s result.
    pub number: u32,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

/// `term.detach` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermDetach {
    /// From `term.open`'s result.
    pub number: u32,
}

/// `fs.read` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsRead {
    /// The path.
    pub path: String,
    /// The most bytes of a file to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// `desktop.start` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopStart {
    /// Screen width in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Screen height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// `desktop.start` result. Its `Debug` output leaves the path out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopStartResult {
    /// The X display, such as `:1`.
    pub display: String,
    /// The bridge's port on the machine's loopback.
    pub web_port: u16,
    /// The path the bridge serves under: `/`, a random segment made for
    /// this start, `/`. noVNC is at `{web_path}vnc.html` and RFB over
    /// WebSocket at `{web_path}websockify`; every other path is refused.
    /// It is a credential (a page that can reach the port cannot guess
    /// it) and is never logged. Empty from a daemon that has none, which
    /// the control plane reads as `/`.
    #[serde(default)]
    pub web_path: String,
}

impl std::fmt::Debug for DesktopStartResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopStartResult")
            .field("display", &self.display)
            .field("web_port", &self.web_port)
            .field("web_path", &"[redacted]")
            .finish()
    }
}

/// `desktop.control` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopControlParams {
    /// Who gets the desktop.
    pub holder: ControlHolder,
}

/// `task.read` params. Offsets count bytes of the task's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRead {
    /// The task.
    pub task_id: String,
    /// Where to start; absent for the last `limit` bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// The most bytes to return: default 64 KiB, at most 256 KiB
    /// ([`crate::common::task_read_limit`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

/// `task.read` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskReadResult {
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

impl TaskReadResult {
    /// The client API's answer for this read of `task_id`.
    pub fn into_output(self, task_id: String) -> TaskOutput {
        TaskOutput {
            task_id,
            text: self.text,
            offset: self.offset,
            next_offset: self.next_offset,
            total_bytes: self.total_bytes,
            state: self.state,
            exit_code: self.exit_code,
        }
    }
}

/// `task.stop` params. Stopping a task that has already ended does nothing
/// and answers it as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStop {
    /// The task.
    pub task_id: String,
}

/// `shutdown` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shutdown {
    /// Why. The contract lists no values.
    pub reason: String,
}

/// Methods whose `res` carries a `result`; every other known method answers
/// `ok: true` alone.
pub const METHODS_WITH_RESULT: &[&str] = &[
    "capsule.begin",
    "capsule.commit",
    "artifact.begin",
    "artifact.link",
    "pr.open",
    "approval.request",
    "secrets.list",
    "thread.start",
    "claude_plan.get",
    "capsule.write",
    "term.open",
    "fs.read",
    "git.diff",
    "desktop.start",
    "task.list",
    "task.read",
    "task.stop",
];

/// Read a `res.result` as the type of the method of its `req` and write it
/// back: checks the result has the method's shape. A method this build does
/// not know passes the value through unchanged.
pub fn check_result(method: &str, result: &Value) -> Result<Value, serde_json::Error> {
    fn re<T: Serialize + DeserializeOwned>(v: &Value) -> Result<Value, serde_json::Error> {
        serde_json::to_value(T::deserialize(v)?)
    }
    match method {
        "capsule.begin" => re::<CapsuleBeginResult>(result),
        "capsule.commit" => re::<CapsuleCommitResult>(result),
        "artifact.begin" => re::<ArtifactBeginResult>(result),
        "artifact.link" => re::<ArtifactLinkResult>(result),
        "pr.open" => re::<PrOpenResult>(result),
        "approval.request" => re::<ApprovalRequestResult>(result),
        "secrets.list" => re::<SecretsListResult>(result),
        "thread.start" => re::<ThreadStartResult>(result),
        "claude_plan.get" => re::<ClaudePlanGetResult>(result),
        "capsule.write" => re::<CapsuleWriteResult>(result),
        "term.open" => re::<TermOpenResult>(result),
        "fs.read" => re::<FilesResult>(result),
        "git.diff" => re::<DiffResult>(result),
        "desktop.start" => re::<DesktopStartResult>(result),
        "task.list" => re::<TaskList>(result),
        "task.read" => re::<TaskReadResult>(result),
        "task.stop" => re::<TaskStopped>(result),
        _ => Ok(result.clone()),
    }
}

/// The body of an error the model proxy makes itself (daemon-protocol.md,
/// Codes): the model provider's error envelope with Nanode's code added, so
/// the harness reads it as a provider error and Nanode's code survives.
///
/// ```json
/// { "type": "error", "error": { "type": "authentication_error", "message": "…", "code": "proxy_unauthorized" } }
/// ```
///
/// Errors the provider itself returns pass through unchanged and do not use
/// this type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProxyError {
    /// Always `"error"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The error.
    pub error: ModelProxyErrorInfo,
}

/// The `error` object of [`ModelProxyError`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProxyErrorInfo {
    /// The provider's error type for the HTTP status
    /// ([`ModelProxyError::provider_error_type`]).
    #[serde(rename = "type")]
    pub error_type: String,
    /// For people.
    pub message: String,
    /// Nanode's code.
    pub code: ErrorCode,
}

impl ModelProxyError {
    /// The body for an error answered with `status`.
    pub fn new(status: u16, code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        Self {
            kind: "error".to_owned(),
            error: ModelProxyErrorInfo {
                error_type: Self::provider_error_type(status).to_owned(),
                message: message.into(),
                code: code.into(),
            },
        }
    }

    /// The provider's error type for an HTTP status, as the proxy uses it:
    /// 401 `authentication_error`, 403 `permission_error`, 400 and 413
    /// `invalid_request_error`, 402 `billing_error`, anything else
    /// `api_error`.
    pub fn provider_error_type(status: u16) -> &'static str {
        match status {
            400 | 413 => "invalid_request_error",
            401 => "authentication_error",
            402 => "billing_error",
            403 => "permission_error",
            _ => "api_error",
        }
    }
}

/// A binary frame on the daemon socket.
///
/// ```text
/// byte 0      kind: 1 = input (control plane to daemon), 2 = output (daemon to control plane)
/// bytes 1-4   terminal number, u32 big-endian, from term.open's result
/// bytes 5-    raw bytes
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonFrame {
    /// Input or output.
    pub kind: FrameKind,
    /// The terminal number.
    pub number: u32,
    /// Raw bytes; may be empty.
    pub data: Vec<u8>,
}

impl DaemonFrame {
    /// Header length.
    pub const HEADER_LEN: usize = 5;

    /// The frame's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::HEADER_LEN + self.data.len());
        out.push(self.kind as u8);
        out.extend_from_slice(&self.number.to_be_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    /// Read a frame, refusing one shorter than its header or of an unknown kind.
    pub fn decode(bytes: &[u8]) -> Result<Self, FrameError> {
        let (&kind, rest) = bytes.split_first().ok_or(FrameError::TooShort {
            len: 0,
            min: Self::HEADER_LEN,
        })?;
        let kind = FrameKind::from_byte(kind)?;
        let (number, data) = rest.split_first_chunk::<4>().ok_or(FrameError::TooShort {
            len: bytes.len(),
            min: Self::HEADER_LEN,
        })?;
        Ok(Self {
            kind,
            number: u32::from_be_bytes(*number),
            data: data.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_desktops_path_is_not_in_debug_output() {
        let result = DesktopStartResult {
            display: ":1".to_owned(),
            web_port: 6080,
            web_path: "/0123456789abcdef/".to_owned(),
        };
        let shown = format!("{result:?}");
        assert!(shown.contains("6080"), "{shown}");
        assert!(!shown.contains("0123456789abcdef"), "{shown}");
    }

    #[test]
    fn daemon_frame_round_trip_and_rejections() {
        let frame = DaemonFrame {
            kind: FrameKind::Input,
            number: 0x0102_0304,
            data: vec![0x1b, b'['],
        };
        let bytes = frame.encode();
        assert_eq!(bytes, [1, 1, 2, 3, 4, 0x1b, b'[']);
        assert_eq!(DaemonFrame::decode(&bytes), Ok(frame));
        assert_eq!(DaemonFrame::decode(&[2, 0, 0, 0, 7]).map(|f| f.data.len()), Ok(0));

        assert_eq!(
            DaemonFrame::decode(&[]),
            Err(FrameError::TooShort { len: 0, min: 5 })
        );
        assert_eq!(
            DaemonFrame::decode(&[2, 0, 0, 1]),
            Err(FrameError::TooShort { len: 4, min: 5 })
        );
        assert_eq!(
            DaemonFrame::decode(&[9, 0, 0, 0, 1]),
            Err(FrameError::UnknownKind(9))
        );
    }

    #[test]
    fn unknown_method_round_trips() {
        let raw =
            json!({"t": "req", "id": 3, "key": "k-1", "method": "browser.snapshot", "params": {"tab": 2}});
        let msg: DaemonToControl = serde_json::from_value(raw.clone()).unwrap();
        let DaemonToControl::Req(req) = &msg else {
            panic!("{msg:?}")
        };
        assert!(matches!(&req.call, DaemonCall::Unknown { tag, .. } if tag == "browser.snapshot"));
        assert_eq!(serde_json::to_value(&msg).unwrap(), raw);
    }

    #[test]
    fn daemon_request_needs_a_key() {
        let raw = json!({"t": "req", "id": 3, "method": "secrets.list", "params": {}});
        assert!(serde_json::from_value::<DaemonToControl>(raw).is_err());
    }

    #[test]
    fn params_none_reads_absent_or_null() {
        for raw in [
            json!({"t": "req", "id": 1, "method": "git.diff"}),
            json!({"t": "req", "id": 1, "method": "git.diff", "params": null}),
        ] {
            let msg: ControlToDaemon = serde_json::from_value(raw).unwrap();
            assert!(matches!(
                msg,
                ControlToDaemon::Req(ControlRequest {
                    call: ControlCall::GitDiff(_),
                    ..
                })
            ));
            assert_eq!(
                serde_json::to_value(&msg).unwrap(),
                json!({"t": "req", "id": 1, "method": "git.diff", "params": {}})
            );
        }
    }

    #[test]
    fn response_helpers() {
        let res = Response::success(4, &CapsuleCommitResult { capsule_n: 8 }).unwrap();
        assert_eq!(res.result_as::<CapsuleCommitResult>().unwrap().capsule_n, 8);
        let done = Response::done(5);
        assert_eq!(serde_json::to_value(&done).unwrap(), json!({"id": 5, "ok": true}));
        assert_eq!(done.result_as::<Empty>().unwrap(), Empty {});
    }

    #[test]
    fn ts_is_clamped_to_commit_time() {
        let commit = crate::time::parse_ts("2026-12-03T01:00:00.000Z").unwrap();
        let later = crate::time::parse_ts("2026-12-03T01:00:05.000Z").unwrap();
        let ev = DaemonEvent {
            n: 1,
            ts: later,
            event_type: "notice".into(),
            turn_id: None,
            data: json!({}),
        };
        let stored = ev.into_event(Uuid::nil(), 9, commit);
        assert_eq!(stored.ts, commit);
        assert_eq!(stored.seq, 9);
    }

    #[test]
    fn envelopes_never_print_params_results_or_payloads() {
        let secret = "sk-ant-fake-user-secret-value";
        let url = "https://blobs.example/put?X-Signature=nanode-dummy-sig";
        let secrets = Response::success(
            7,
            &SecretsListResult {
                secrets: vec![SecretValue {
                    name: "API_KEY".into(),
                    value: Secret::new(secret),
                }],
            },
        )
        .unwrap();
        let begin = Response::success(
            8,
            &CapsuleBeginResult {
                missing: vec![MissingBlob {
                    sha256: serde_json::from_value(json!("ab".repeat(32))).unwrap(),
                    put_url: Secret::new(url),
                }],
            },
        )
        .unwrap();
        let unknown_req: ControlToDaemon = serde_json::from_value(
            json!({"t": "req", "id": 9, "method": "vault.read", "params": {"token": secret}}),
        )
        .unwrap();
        let known_req = DaemonToControl::Req(DaemonRequest {
            id: 10,
            key: "k-10".into(),
            call: DaemonCall::ArtifactLink(ArtifactLink {
                kind: ArtifactKind::from("link"),
                title: "t".into(),
                url: url.into(),
            }),
        });
        let unknown_msg: DaemonToControl =
            serde_json::from_value(json!({"t": "telemetry", "blob": secret})).unwrap();
        let event = DaemonEvent {
            n: 1,
            ts: crate::time::parse_ts("2026-12-03T01:00:00.000Z").unwrap(),
            event_type: "future.event".into(),
            turn_id: None,
            data: json!({"text": secret}),
        };
        let printed = [
            format!("{secrets:?}"),
            format!("{begin:?}"),
            format!("{:?}", ControlToDaemon::Res(secrets.clone())),
            format!("{:?}", DaemonToControl::Res(begin.clone())),
            format!("{unknown_req:?}"),
            format!("{known_req:?}"),
            format!("{unknown_msg:?}"),
            format!("{event:?}"),
            format!("{:?}", event.clone().into_event(Uuid::nil(), 1, event.ts)),
        ];
        for p in &printed {
            assert!(!p.contains("sk-ant-fake"), "{p}");
            assert!(!p.contains("blobs.example") && !p.contains("nanode-dummy"), "{p}");
        }
        // What is printed is enough to follow a conversation.
        assert!(
            printed[0].contains("id: 7") && printed[0].contains("ok: true"),
            "{}",
            printed[0]
        );
        assert!(printed[4].contains("vault.read"), "{}", printed[4]);
        assert!(
            printed[5].contains("artifact.link") && printed[5].contains("k-10"),
            "{}",
            printed[5]
        );
        assert!(printed[6].contains("telemetry"), "{}", printed[6]);
        assert!(printed[7].contains("future.event"), "{}", printed[7]);
    }

    #[test]
    fn a_welcome_without_harness_reads_pi() {
        let config: DaemonConfig = serde_json::from_value(json!({
            "model": "claude-opus-5-5",
            "limits": {},
            "git_user": {"name": "N", "email": "n@example"},
            "git_proxy_url": "https://cp.example/v1/git/github/"
        }))
        .unwrap();
        assert_eq!(config.harness, Harness::Pi);
        assert_eq!(serde_json::to_value(&config).unwrap()["harness"], json!("pi"));
    }

    #[test]
    fn the_plan_token_is_never_printed() {
        let token = "sk-ant-oat01-nanode-dummy-printed";
        let result = ClaudePlanGetResult {
            token: Some(Secret::new(token)),
            resets_at: None,
            connected_at: Some(Utc::now()),
            user_key: true,
        };
        let res = Response::success(3, &result).unwrap();
        for p in [
            format!("{result:?}"),
            format!("{res:?}"),
            format!("{:?}", ControlToDaemon::Res(res.clone())),
        ] {
            assert!(!p.contains("nanode-dummy-printed"), "{p}");
        }
    }

    #[test]
    fn tokens_are_redacted() {
        let msg = ControlToDaemon::Token(Tokens {
            proxy_token: Secret::new("nanode-dummy-proxy-token"),
            git_token: Secret::new("nanode-dummy-git-token"),
        });
        let debug = format!("{msg:?}");
        assert!(!debug.contains("nanode-dummy"), "{debug}");
    }
}
