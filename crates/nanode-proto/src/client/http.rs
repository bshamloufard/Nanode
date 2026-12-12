//! Request and response bodies of the client HTTP API (client-protocol.md,
//! HTTP API). Query strings have structs too, for the server's extractor.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::codes::ErrorCode;
use crate::common::{
    ApprovalDecision, ControlHolder, ErrorInfo, Harness, MessageMode, ModelProvider, RepoRef, TaskInfo,
    TaskState, ThreadState, Usage,
};
use crate::events::Event;
use crate::secret::Secret;

/// The largest message `text`, in bytes (413 `payload_too_large`).
pub const MAX_MESSAGE_TEXT_BYTES: usize = 128 * 1024;
/// The largest secret value, in bytes.
pub const MAX_SECRET_VALUE_BYTES: usize = 64 * 1024;
/// Default `limit` of `GET …/events`.
pub const EVENTS_PAGE_DEFAULT: u32 = 500;
/// Largest `limit` of `GET …/events`.
pub const EVENTS_PAGE_MAX: u32 = 2000;

/// Every API error: `{"error": {"code", "message"}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    /// The error.
    pub error: ErrorInfo,
}

impl ErrorResponse {
    /// An error body with this code and message.
    pub fn new(code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        Self {
            error: ErrorInfo::new(code, message),
        }
    }
}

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

/// Query of `GET /v1/threads/{id}/files`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesQuery {
    /// The path to list or read.
    pub path: String,
}

/// `GET /v1/threads/{id}/files` and the daemon's `fs.read` result: a
/// directory listing or a file's contents. The two are told apart by the
/// presence of `entries`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FilesResult {
    /// A directory.
    Directory(DirectoryListing),
    /// A file.
    File(FileContents),
}

/// A directory listing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryListing {
    /// The entries, sorted by name; at most 2,000.
    pub entries: Vec<DirEntry>,
    /// Whether the directory holds more entries than were listed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

string_enum! {
    /// What a directory entry is. The contract names the field but not its
    /// values; these are this crate's reading.
    pub enum FileKind {
        /// A regular file.
        File => "file",
        /// A directory.
        Directory => "directory",
        /// A symbolic link.
        Symlink => "symlink",
        /// Anything else.
        Other => "other",
    }
}

/// One entry of a directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    /// Its name.
    pub name: String,
    /// What it is.
    pub kind: FileKind,
    /// Its size. Omitted where a size means nothing (a directory).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// A file's contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContents {
    /// Its path.
    pub path: String,
    /// Its size.
    pub bytes: u64,
    /// Its text; absent for a file that is not text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Whether `text` was cut.
    pub truncated: bool,
}

/// `GET /v1/threads/{id}/diff` and the daemon's `git.diff` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffResult {
    /// One per repository.
    pub repos: Vec<RepoDiff>,
}

/// One repository's diff against its base.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoDiff {
    /// The repository's directory.
    pub path: String,
    /// What the diff is against.
    pub base: String,
    /// The unified diff.
    pub diff: String,
    /// Whether `diff` was cut.
    pub truncated: bool,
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

/// `GET /v1/me`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    /// The user.
    pub user_id: Uuid,
    /// Their settings.
    pub settings: Settings,
    /// The server's caps.
    pub limits: Limits,
}

/// A user's settings, as `GET /v1/me` and `PATCH /v1/me/settings` return them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Idle time before an active thread pauses. 60 to 86400; default 300.
    pub idle_to_warm_secs: u64,
    /// Warm time before a thread is archived. 3600 to 2592000; default 259200.
    pub warm_to_cold_secs: u64,
    /// Threads awake at once. 1 to `limits.max_active_threads`; default 5.
    pub max_active_threads: u32,
    /// Longest turn. 300 to 86400; default 7200.
    pub max_turn_secs: u64,
    /// Per-thread budget; 0 means none.
    pub thread_budget_usd_micros: i64,
    /// Monthly budget; 0 means none.
    pub monthly_budget_usd_micros: i64,
    /// An `id` from `GET /v1/models`.
    pub default_model: String,
    /// Which pushes to send.
    pub notify: Notify,
}

/// Which pushes a user wants. All true by default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notify {
    /// When a turn ends.
    pub turn_done: bool,
    /// When an approval is requested.
    pub needs_input: bool,
    /// When a video or pull-request artifact is created.
    pub artifact: bool,
}

impl Default for Notify {
    fn default() -> Self {
        Self {
            turn_done: true,
            needs_input: true,
            artifact: true,
        }
    }
}

/// `PATCH /v1/me/settings`: any of the settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsPatch {
    /// See [`Settings::idle_to_warm_secs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_to_warm_secs: Option<u64>,
    /// See [`Settings::warm_to_cold_secs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_to_cold_secs: Option<u64>,
    /// See [`Settings::max_active_threads`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_active_threads: Option<u32>,
    /// See [`Settings::max_turn_secs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turn_secs: Option<u64>,
    /// See [`Settings::thread_budget_usd_micros`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_budget_usd_micros: Option<i64>,
    /// See [`Settings::monthly_budget_usd_micros`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_budget_usd_micros: Option<i64>,
    /// See [`Settings::default_model`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Any of the three flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<NotifyPatch>,
}

/// Part of `notify` in a settings patch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyPatch {
    /// See [`Notify::turn_done`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_done: Option<bool>,
    /// See [`Notify::needs_input`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_input: Option<bool>,
    /// See [`Notify::artifact`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<bool>,
}

impl SettingsPatch {
    /// Check every range the contract gives, except `default_model`, which
    /// the caller checks against its model list (`unknown_model`).
    pub fn check_ranges(&self, limits: &Limits) -> Result<(), ErrorCode> {
        fn within<T: PartialOrd>(v: Option<T>, lo: T, hi: T) -> bool {
            v.is_none_or(|v| v >= lo && v <= hi)
        }
        let ok = within(self.idle_to_warm_secs, 60, 86_400)
            && within(self.warm_to_cold_secs, 3_600, 2_592_000)
            && within(self.max_active_threads, 1, limits.max_active_threads)
            && within(self.max_turn_secs, 300, 86_400)
            && self.thread_budget_usd_micros.is_none_or(|v| v >= 0)
            && self.monthly_budget_usd_micros.is_none_or(|v| v >= 0);
        if ok {
            Ok(())
        } else {
            Err(ErrorCode::SettingOutOfRange)
        }
    }

    /// Apply the patch to settings already checked.
    pub fn apply(&self, settings: &mut Settings) {
        if let Some(v) = self.idle_to_warm_secs {
            settings.idle_to_warm_secs = v;
        }
        if let Some(v) = self.warm_to_cold_secs {
            settings.warm_to_cold_secs = v;
        }
        if let Some(v) = self.max_active_threads {
            settings.max_active_threads = v;
        }
        if let Some(v) = self.max_turn_secs {
            settings.max_turn_secs = v;
        }
        if let Some(v) = self.thread_budget_usd_micros {
            settings.thread_budget_usd_micros = v;
        }
        if let Some(v) = self.monthly_budget_usd_micros {
            settings.monthly_budget_usd_micros = v;
        }
        if let Some(v) = &self.default_model {
            settings.default_model.clone_from(v);
        }
        if let Some(n) = &self.notify {
            if let Some(v) = n.turn_done {
                settings.notify.turn_done = v;
            }
            if let Some(v) = n.needs_input {
                settings.notify.needs_input = v;
            }
            if let Some(v) = n.artifact {
                settings.notify.artifact = v;
            }
        }
    }
}

/// The server's caps (`limits` in `GET /v1/me`). Caps added later are
/// ignored by this build.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// The largest `max_active_threads` a user may set.
    pub max_active_threads: u32,
    /// Whether `DELETE /v1/me` also deletes the sign-in user (the service
    /// holds the sign-in provider's admin key). Absent from an older
    /// server: `false`, the sign-in user stays.
    #[serde(default)]
    pub deletes_sign_in: bool,
}

/// Query of `GET /v1/usage`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageQuery {
    /// Start of the period (RFC 3339).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub from: Option<DateTime<Utc>>,
    /// End of the period (RFC 3339).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub to: Option<DateTime<Utc>>,
}

/// `GET /v1/usage`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    /// The user's total.
    pub total: Usage,
    /// Per thread.
    pub threads: Vec<ThreadUsage>,
}

/// One thread's line in a usage report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadUsage {
    /// The thread.
    pub thread_id: Uuid,
    /// Its title.
    pub title: String,
    /// Its usage.
    pub usage: Usage,
}

/// `GET /v1/models`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelList {
    /// The models a thread may use.
    pub models: Vec<ModelInfo>,
}

/// A model a thread may use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// What `model` fields hold.
    pub id: String,
    /// For people.
    pub name: String,
    /// Who runs it.
    pub provider: ModelProvider,
    /// Whether this user can run it now: they have a plan or an API key of
    /// their own connected for its provider that it has not refused.
    pub available: bool,
    /// One line on what it is for; omitted when the server knows none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The efforts a thread may ask of it, least first; empty when it has
    /// no effort setting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    /// The effort it runs at when a thread names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// Shown first, where a client picks a model; the rest are "more models".
    #[serde(default)]
    pub featured: bool,
}

/// `GET /v1/model-accounts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelAccountList {
    /// One per provider the server runs, in the order a page shows them.
    pub providers: Vec<ProviderAccount>,
}

/// A model provider and what the user has connected for it
/// (client-protocol.md, Model accounts; decision 0033). What `GET
/// /v1/model-accounts` lists and every connecting route returns.
///
/// Nanode holds no model key of its own: every call runs on the user's
/// plan, else on their own API key. A user may have both at once; the plan
/// pays first, and the key takes over while the plan is used up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccount {
    /// The provider.
    pub provider: ModelProvider,
    /// For people: `Anthropic`, `OpenAI`.
    pub name: String,
    /// The ways this server lets the user connect, in the order a page
    /// offers them: the plan's way first, then `api_key`.
    pub methods: Vec<ModelAccountKind>,
    /// The user's subscription: a Claude plan (Anthropic) or a ChatGPT
    /// sign-in (OpenAI). Absent when none is connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// The user's own API key. Absent when none is connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ApiKey>,
}

string_enum! {
    /// A way to connect a model provider.
    pub enum ModelAccountKind {
        /// An API key of the provider's.
        ApiKey => "api_key",
        /// A ChatGPT sign-in, whose plan pays (OpenAI).
        Chatgpt => "chatgpt",
        /// A Claude plan's setup token, which Claude Code runs on
        /// (Anthropic; decision 0032).
        ClaudePlan => "claude_plan",
    }
}

string_enum! {
    /// Where a connected plan stands.
    pub enum PlanStatus {
        /// Usable, as far as the server knows.
        Ok => "ok",
        /// The provider refused it: connect it again (a ChatGPT sign-in
        /// ended, or `claude setup-token` must be run again).
        NeedsSignIn => "needs_sign_in",
        /// Used up until `resets_at`; the user's own API key, if any, pays
        /// meanwhile.
        Limited => "limited",
    }
}

/// A user's subscription with a provider. Its token is never sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// `chatgpt` or `claude_plan`.
    pub kind: ModelAccountKind,
    /// What a person recognises it by: a ChatGPT account's email, or a
    /// Claude plan token's first characters and last four.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The plan's name as the provider writes it (`plus`), when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// When it was connected.
    #[serde(with = "crate::time::ts")]
    pub connected_at: DateTime<Utc>,
    /// Where it stands.
    pub status: PlanStatus,
    /// When a `limited` plan is usable again.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub resets_at: Option<DateTime<Utc>>,
}

string_enum! {
    /// Whether the provider still accepts a user's API key.
    pub enum ModelAccountStatus {
        /// It does, as far as the server knows.
        Ok => "ok",
        /// It refused it (the key was revoked): connect one again.
        NeedsSignIn => "needs_sign_in",
    }
}

/// A user's own API key with a provider. The key is never sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKey {
    /// Its first characters and last four (`sk-ant-api03…a1b2`).
    pub label: String,
    /// When it was connected.
    #[serde(with = "crate::time::ts")]
    pub connected_at: DateTime<Utc>,
    /// Whether the provider still accepts it.
    pub status: ModelAccountStatus,
}

/// `PUT /v1/model-accounts/{provider}/api-key`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutModelApiKey {
    /// The provider's API key: 1 to 512 bytes, no whitespace.
    pub key: Secret,
}

/// `PUT /v1/model-accounts/anthropic/claude-plan`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutClaudePlan {
    /// What `claude setup-token` printed: starts `sk-ant-oat`, 1 to 512
    /// bytes, no whitespace. The server checks only that shape.
    pub token: Secret,
}

/// `POST /v1/model-accounts/openai/chatgpt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartChatgptSignIn {
    /// `http://127.0.0.1:<port>/auth/callback`, where the client listens.
    pub redirect_uri: String,
}

/// The answer to `POST /v1/model-accounts/openai/chatgpt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatgptSignInUrl {
    /// OpenAI's sign-in page for this attempt. Carries its `state`.
    pub authorize_url: Secret,
    /// When the attempt stops working.
    #[serde(with = "crate::time::ts")]
    pub expires_at: DateTime<Utc>,
}

/// `POST /v1/model-accounts/openai/chatgpt/finish`: the query of the
/// request the browser sent to `redirect_uri`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishChatgptSignIn {
    /// The attempt's `state`. Works once.
    pub state: Secret,
    /// OpenAI's authorization code.
    pub code: Secret,
    /// The client id OpenAI issued, when the query carries one: a first
    /// sign-in's always does; a later one, which reuses the id issued
    /// before, may not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}

string_enum! {
    /// Which APNs environment a device token belongs to.
    pub enum ApnsEnvironment {
        /// Development builds.
        Sandbox => "sandbox",
        /// App Store and TestFlight builds.
        Production => "production",
    }
}

/// `PUT /v1/devices/{device_id}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterDevice {
    /// The APNs device token. Treated as a credential.
    pub apns_token: Secret,
    /// Its APNs environment.
    pub environment: ApnsEnvironment,
    /// The app's bundle id.
    pub bundle_id: String,
}

/// `GET /v1/secrets`. Values are never returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretList {
    /// The user's secrets.
    pub secrets: Vec<SecretInfo>,
}

/// A secret's name and age.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInfo {
    /// Matches `[A-Z_][A-Z0-9_]{0,63}`.
    pub name: String,
    /// When it was last set.
    #[serde(with = "crate::time::ts")]
    pub updated_at: DateTime<Utc>,
}

/// `PUT /v1/secrets/{name}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutSecret {
    /// At most 64 KiB.
    pub value: Secret,
}

/// Whether `name` is a valid secret name: `[A-Z_][A-Z0-9_]{0,63}`.
pub fn is_valid_secret_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    (first.is_ascii_uppercase() || first == b'_')
        && rest.len() <= 63
        && rest
            .iter()
            .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether `name` is one a secret may not have, because the machine sets
/// it itself or because it would change how the agent's own programs run
/// or where their traffic goes (client-protocol.md, Secrets). The control
/// plane refuses to store one and the daemon leaves one out.
pub fn is_reserved_secret_name(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "PATH",
        "HOME",
        "USER",
        "SHELL",
        "TERM",
        "ENV",
        "BASH_ENV",
        "PROMPT_COMMAND",
        "PS0",
        "PS1",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "NODE_OPTIONS",
        "NODE_EXTRA_CA_CERTS",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_CA_BUNDLE",
        "REQUESTS_CA_BUNDLE",
        "GIT_SSH_COMMAND",
        "GIT_PROXY_COMMAND",
        "GIT_ASKPASS",
        "GIT_TERMINAL_PROMPT",
    ];
    const PREFIXES: &[&str] = &["NANODE_", "PI_", "LD_", "GIT_CONFIG_"];
    NAMES.contains(&name) || PREFIXES.iter().any(|p| name.starts_with(p))
}

/// `GET /v1/github/repos`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRepos {
    /// The GitHub account the user linked; absent when nothing is linked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_login: Option<String>,
    /// The installations of Nanode's GitHub App the user reaches, with the
    /// repositories the user has linked in each.
    pub installations: Vec<GithubInstallation>,
}

/// One installation of the GitHub App.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubInstallation {
    /// GitHub's installation id.
    pub installation_id: i64,
    /// The account it is installed on (its login).
    pub account: String,
    /// The repositories it reaches.
    pub repos: Vec<GithubRepo>,
}

/// A repository an installation reaches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRepo {
    /// Its owner.
    pub owner: String,
    /// Its name.
    pub name: String,
    /// Its default branch.
    pub default_branch: String,
}

/// `GET /v1/github/install-url`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallUrl {
    /// Where the user installs the GitHub App or adds repositories to it.
    /// Carries the linking `state`; a credential for ten minutes.
    pub url: Secret,
    /// Where a user whose repositories already have the App lets Nanode
    /// read again which of them they can reach. Carries the same `state`.
    pub authorize_url: Secret,
    /// When both stop working.
    #[serde(with = "crate::time::ts")]
    pub expires_at: DateTime<Utc>,
}

/// `POST /v1/github/link`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubLink {
    /// The link code the linking page showed. Works once, for the user who
    /// asked for the install URL, for ten minutes.
    pub code: Secret,
}

/// `GET /healthz`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// Always true.
    pub ok: bool,
    /// The server's version.
    pub version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_names() {
        assert!(is_valid_secret_name("NPM_TOKEN"));
        assert!(is_valid_secret_name("_X"));
        assert!(is_valid_secret_name(&format!("A{}", "B".repeat(63))));
        assert!(!is_valid_secret_name(&format!("A{}", "B".repeat(64))));
        assert!(!is_valid_secret_name(""));
        assert!(!is_valid_secret_name("1ABC"));
        assert!(!is_valid_secret_name("npm_token"));
        assert!(!is_valid_secret_name("A-B"));
        for name in [
            "PATH",
            "HTTPS_PROXY",
            "NODE_OPTIONS",
            "NANODE_HOME",
            "PI_X",
            "LD_PRELOAD",
            "BASH_ENV",
            "PROMPT_COMMAND",
            "SSL_CERT_FILE",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_COUNT",
        ] {
            assert!(is_reserved_secret_name(name), "{name}");
        }
        for name in [
            "NPM_TOKEN",
            "PATHS",
            "MY_HTTPS_PROXY",
            "API_KEY",
            "GIT_TOKEN",
            "ENVIRONMENT",
        ] {
            assert!(!is_reserved_secret_name(name), "{name}");
        }
    }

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
            serde_json::from_str(include_str!("../../fixtures/client/http/thread.json")).unwrap();
        json.as_object_mut().unwrap().remove("harness");
        let thread: Thread = serde_json::from_value(json).unwrap();
        assert_eq!(thread.harness, Harness::Pi);
    }

    #[test]
    fn limits_from_an_older_server_do_not_delete_the_sign_in_user() {
        let limits: Limits = serde_json::from_str(r#"{"max_active_threads": 10}"#).expect("parses");
        assert!(!limits.deletes_sign_in);
    }

    #[test]
    fn settings_ranges() {
        let limits = Limits {
            max_active_threads: 10,
            deletes_sign_in: false,
        };
        let ok = SettingsPatch {
            idle_to_warm_secs: Some(60),
            max_active_threads: Some(10),
            ..Default::default()
        };
        assert_eq!(ok.check_ranges(&limits), Ok(()));
        for bad in [
            SettingsPatch {
                idle_to_warm_secs: Some(59),
                ..Default::default()
            },
            SettingsPatch {
                warm_to_cold_secs: Some(2_592_001),
                ..Default::default()
            },
            SettingsPatch {
                max_active_threads: Some(0),
                ..Default::default()
            },
            SettingsPatch {
                max_active_threads: Some(11),
                ..Default::default()
            },
            SettingsPatch {
                max_turn_secs: Some(299),
                ..Default::default()
            },
            SettingsPatch {
                monthly_budget_usd_micros: Some(-1),
                ..Default::default()
            },
        ] {
            assert_eq!(
                bad.check_ranges(&limits),
                Err(ErrorCode::SettingOutOfRange),
                "{bad:?}"
            );
        }

        let mut settings = Settings {
            idle_to_warm_secs: 300,
            warm_to_cold_secs: 259_200,
            max_active_threads: 5,
            max_turn_secs: 7200,
            thread_budget_usd_micros: 0,
            monthly_budget_usd_micros: 0,
            default_model: "claude-opus-5-5".into(),
            notify: Notify::default(),
        };
        let patch = SettingsPatch {
            max_turn_secs: Some(900),
            notify: Some(NotifyPatch {
                artifact: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        patch.apply(&mut settings);
        assert_eq!(settings.max_turn_secs, 900);
        assert_eq!(
            settings.notify,
            Notify {
                turn_done: true,
                needs_input: true,
                artifact: false
            }
        );
    }

    #[test]
    fn files_result_is_told_apart_by_entries() {
        let dir: FilesResult = serde_json::from_str(r#"{"entries": []}"#).unwrap();
        assert!(matches!(dir, FilesResult::Directory(_)));
        let file: FilesResult =
            serde_json::from_str(r#"{"path": "a", "bytes": 1, "truncated": false}"#).unwrap();
        assert!(matches!(file, FilesResult::File(_)));
    }
}
