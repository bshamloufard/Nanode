//! The daemon protocol (`docs/contracts/daemon-protocol.md`): messages both
//! ways tagged by `t`, and close codes. The request and response envelopes
//! are in `requests`, their methods in `calls`, the model proxy in
//! `model_proxy` and the terminal frames in [`crate::frame`].

mod calls;
mod model_proxy;
mod requests;

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::capsule::{BlobRef, Manifest};
use crate::common::{
    AbortReason, ApprovalDecision, DeltaKind, DesktopInfo, ErrorInfo, Harness, MessageMode, ModelProvider,
    RepoRef, TaskInfo, TerminalInfo,
};
use crate::events::{Event, EventData, TriggerSource, empty_object, object_or_empty};
use crate::json::encoded_len;
use crate::macros::{Empty, null_default};
use crate::secret::Secret;

pub use calls::*;
pub use model_proxy::*;
pub use requests::*;

pub use crate::frame::{DaemonFrame, DaemonFrameRef};

/// WebSocket close codes the control plane uses on the daemon socket
/// (daemon-protocol.md, Handshake).
pub mod close {
    /// The machine was paused: reconnect at once when it resumes.
    pub const GOING_AWAY: u16 = 1001;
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

/// The path of the daemon's WebSocket.
pub const SOCKET_PATH: &str = "/v1/daemon/ws";
/// The username of the git proxy's HTTP Basic; the password is the git token
/// (daemon-protocol.md, Git).
pub const GIT_USERNAME: &str = "x-nanode";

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn tokens_are_redacted() {
        let msg = ControlToDaemon::Token(Tokens {
            proxy_token: Secret::new("nanode-dummy-proxy-token"),
            git_token: Secret::new("nanode-dummy-git-token"),
        });
        let debug = format!("{msg:?}");
        assert!(!debug.contains("nanode-dummy"), "{debug}");
    }
}
