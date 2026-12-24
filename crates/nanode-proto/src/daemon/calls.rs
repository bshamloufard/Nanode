//! What each side may ask the other: a request's `method` with its `params`,
//! and the `result` it is answered with (daemon-protocol.md, Requests the
//! daemon makes, Requests the control plane makes).

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::capsule::{Manifest, Sha256Hex};
use crate::client::{DiffResult, FilesResult, TaskList, TaskOutput, TaskStopped};
use crate::common::{ApprovalKind, ArtifactKind, ControlHolder, TaskState};
use crate::macros::{Empty, null_default};
use crate::secret::Secret;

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

/// The longest `prompt` of `thread.start`, in bytes (daemon-protocol.md,
/// Starting a thread).
pub const MAX_THREAD_START_PROMPT_BYTES: usize = 32 * 1024;
/// The longest `title` of `thread.start`, in characters; a longer one is cut.
pub const MAX_THREAD_START_TITLE_CHARS: usize = 200;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::{ControlToDaemon, Response};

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
}
