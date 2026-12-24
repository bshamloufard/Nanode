//! Types shared by more than one contract: thread states, turn status,
//! approval kinds and decisions, message modes, background tasks, the error
//! body, usage, and the README's size limits and identifier rules.

use std::ops::RangeInclusive;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::codes::ErrorCode;

/// The version of every wire contract (README, Protocol version).
pub const PROTOCOL_VERSION: u32 = 1;

/// One JSON message is at most 1 MiB (README, Size limits).
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// One durable event is at most 256 KiB once serialised.
pub const MAX_EVENT_BYTES: usize = 256 * 1024;
/// The longest opaque identifier (`item_id`, `terminal_id`, `task_id`,
/// `client_msg_id`, `req_id`, the daemon's request `key`), in ASCII
/// characters.
pub const MAX_OPAQUE_ID_LEN: usize = 64;

/// Whether `id` is a valid opaque identifier: 1 to 64 ASCII characters.
///
/// The README says "at most 64 ASCII characters"; an empty string is refused
/// here because no sender has a reason to choose one.
pub fn is_valid_opaque_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_OPAQUE_ID_LEN && id.is_ascii()
}

string_enum! {
    /// A thread's lifecycle state (data-model.md, Thread lifecycle).
    pub enum ThreadState {
        /// Only the capsule exists.
        Cold => "cold",
        /// Sandbox being created or resumed; inputs wait.
        Waking => "waking",
        /// Running, daemon connected.
        Active => "active",
        /// The final capsule is being written, then the VM is paused.
        Pausing => "pausing",
        /// Paused; disk only.
        Warm => "warm",
        /// The latest capsule is verified, then the VM is destroyed.
        Archiving => "archiving",
        /// A transition failed more times than allowed.
        Failed => "failed",
        /// The thread is being removed.
        Deleting => "deleting",
    }
}

/// The plan's three states, which a client may show instead of the full
/// lifecycle (client-protocol.md, `Thread`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThreadSummaryState {
    /// `waking`, `active`, `pausing`.
    Active,
    /// `warm`, `archiving`.
    Warm,
    /// `cold`, `failed`.
    Cold,
}

impl ThreadState {
    /// The plan's three states; `None` for `deleting` (hidden) and for a state
    /// this build does not know (shown as the last one the client understood).
    pub fn summary(&self) -> Option<ThreadSummaryState> {
        match self {
            Self::Waking | Self::Active | Self::Pausing => Some(ThreadSummaryState::Active),
            Self::Warm | Self::Archiving => Some(ThreadSummaryState::Warm),
            Self::Cold | Self::Failed => Some(ThreadSummaryState::Cold),
            Self::Deleting | Self::Unknown(_) => None,
        }
    }

    /// Whether the control plane accepts daemon connections and proxy calls
    /// in this state (daemon-protocol.md, Tokens).
    pub fn admits_daemon(&self) -> bool {
        matches!(self, Self::Waking | Self::Active | Self::Pausing)
    }
}

string_enum! {
    /// Why a thread changed state (`thread.state.reason`). The contract lists
    /// these as examples of a stable string, so others may appear.
    pub enum ThreadStateReason {
        /// A user message woke it.
        UserMessage => "user_message",
        /// Inputs were waiting.
        PendingInput => "pending_input",
        /// Idle past `idle_to_warm_secs`.
        Idle => "idle",
        /// Warm past `warm_to_cold_secs`.
        Aged => "aged",
        /// A trigger woke it.
        Trigger => "trigger",
        /// It waited for a slot under `max_active_threads`.
        Capacity => "capacity",
        /// Woken to write a capsule that a pause could not.
        CapsuleStale => "capsule_stale",
        /// Shut down early: the provider was full and another of the
        /// user's threads was waiting for a machine.
        MakeRoom => "make_room",
        /// The user paused it (`POST …/pause`).
        UserPause => "user_pause",
        /// The user started it to watch it (`POST …/wake`).
        UserWake => "user_wake",
        /// Deleted by the user.
        Deleted => "deleted",
        /// A failure.
        Error => "error",
    }
}

string_enum! {
    /// How a turn ended (`turn.completed.status`).
    pub enum TurnStatus {
        /// It finished.
        Completed => "completed",
        /// It was aborted.
        Aborted => "aborted",
        /// It failed; `error` says why.
        Failed => "failed",
    }
}

string_enum! {
    /// The cause of an abort: `turn.completed.aborted_by`, and the `reason` of
    /// the daemon protocol's `abort` (which never carries `offline`).
    pub enum AbortReason {
        /// The user aborted.
        User => "user",
        /// The turn ran past `max_turn_secs`.
        MaxTurn => "max_turn",
        /// Nothing from the daemon for 15 minutes.
        NoEvents => "no_events",
        /// The daemon was without the control plane for 90 seconds.
        Offline => "offline",
    }
}

string_enum! {
    /// Why inputs were dropped (`input.cancelled.reason`).
    pub enum CancelReason {
        /// The user aborted.
        User => "user",
        /// The turn ran past `max_turn_secs`.
        MaxTurn => "max_turn",
        /// Nothing from the daemon for 15 minutes.
        NoEvents => "no_events",
        /// The daemon was offline for 90 seconds.
        Offline => "offline",
        /// The control plane had already closed the turn they were queued behind.
        TurnClosed => "turn_closed",
        /// The harness rejected the input.
        Refused => "refused",
    }
}

impl From<AbortReason> for CancelReason {
    fn from(reason: AbortReason) -> Self {
        match reason {
            AbortReason::User => Self::User,
            AbortReason::MaxTurn => Self::MaxTurn,
            AbortReason::NoEvents => Self::NoEvents,
            AbortReason::Offline => Self::Offline,
            AbortReason::Unknown(other) => Self::from(other),
        }
    }
}

string_enum! {
    /// How a message enters a running turn (events.md, `mode`).
    #[derive(Default)]
    pub enum MessageMode {
        /// Waits until the agent would otherwise stop, then joins the same turn.
        /// The default.
        #[default]
        Queue => "queue",
        /// Joins the running turn at the next point the harness can accept it.
        Steer => "steer",
    }
}

string_enum! {
    /// What an approval is for.
    pub enum ApprovalKind {
        /// A push to the repository's default branch; `details` is `{repo, ref, old_sha, new_sha}`.
        PushDefaultBranch => "push_default_branch",
        /// A deployment.
        Deploy => "deploy",
        /// Spending money.
        Spend => "spend",
        /// Anything else.
        Other => "other",
    }
}

string_enum! {
    /// The outcome of an approval. A client may only send `approved` or `denied`.
    pub enum ApprovalDecision {
        /// Approved.
        Approved => "approved",
        /// Denied.
        Denied => "denied",
        /// Withdrawn or closed without a decision.
        Cancelled => "cancelled",
    }
}

string_enum! {
    /// Who resolved an approval (`approval.resolved.by`).
    pub enum ResolvedBy {
        /// A decision from a client.
        User => "user",
        /// `expires_at` passed.
        Timeout => "timeout",
        /// A rule decided without asking.
        Policy => "policy",
        /// The daemon withdrew the request (decision `cancelled`).
        Daemon => "daemon",
        /// The control plane closed the turn (decision `cancelled`).
        TurnClosed => "turn_closed",
    }
}

string_enum! {
    /// What an artifact is.
    pub enum ArtifactKind {
        /// A video.
        Video => "video",
        /// A screenshot.
        Screenshot => "screenshot",
        /// A file.
        File => "file",
        /// A diff.
        Diff => "diff",
        /// A pull request, stored elsewhere.
        PullRequest => "pull_request",
        /// A preview, stored elsewhere.
        Preview => "preview",
    }
}

string_enum! {
    /// Who a terminal belongs to.
    pub enum TerminalOwner {
        /// The agent's own terminal.
        Agent => "agent",
        /// One the user opened.
        User => "user",
    }
}

string_enum! {
    /// Who holds the desktop's mouse and keyboard.
    pub enum ControlHolder {
        /// The agent.
        Agent => "agent",
        /// The user.
        User => "user",
    }
}

string_enum! {
    /// What a streamed delta extends.
    pub enum DeltaKind {
        /// The text of an `agent_message` item.
        Text => "text",
        /// The text of a `reasoning` item.
        Reasoning => "reasoning",
        /// The output of a `tool_call` item.
        ToolOutput => "tool_output",
    }
}

string_enum! {
    /// Where a repository lives. Only GitHub for now.
    pub enum RepoProvider {
        /// github.com.
        Github => "github",
    }
}

string_enum! {
    /// A model provider: who runs a model, and whose account pays for it
    /// (client-protocol.md, Model accounts).
    pub enum ModelProvider {
        /// Anthropic's Messages API.
        Anthropic => "anthropic",
        /// OpenAI's Responses API.
        Openai => "openai",
    }
}

string_enum! {
    /// The program that runs a thread's agent (decision 0032). Fixed when
    /// the thread is created and kept for its life: transcripts of the two
    /// do not convert.
    #[derive(Default)]
    pub enum Harness {
        /// Pi, Nanode's own harness: every provider's models but
        /// Anthropic's, and every thread made before decision 0032. What an
        /// absent field reads as.
        #[default]
        Pi => "pi",
        /// The unmodified `claude` binary, on the user's Claude plan or
        /// their own Anthropic API key.
        ClaudeCode => "claude_code",
    }
}

/// The id of the terminal the agent's shell commands run in.
pub const AGENT_TERMINAL_ID: &str = "agent";
/// The widths a terminal may have, in columns (client-protocol.md, Client to server).
pub const TERMINAL_COLS: RangeInclusive<u16> = 2..=500;
/// The heights a terminal may have, in rows.
pub const TERMINAL_ROWS: RangeInclusive<u16> = 1..=200;

/// Whether a terminal may have this size.
pub fn is_valid_terminal_size(cols: u16, rows: u16) -> bool {
    TERMINAL_COLS.contains(&cols) && TERMINAL_ROWS.contains(&rows)
}

/// A thread's repository: `repo` in `POST /v1/threads`, `Thread`,
/// `thread.created` and the daemon's `welcome.config`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRef {
    /// Always `github` for now.
    pub provider: RepoProvider,
    /// The owner (user or organisation).
    pub owner: String,
    /// The repository name.
    pub name: String,
    /// The branch work starts from. Optional when creating a thread: when a
    /// client omits it, the control plane fills in the repository's default
    /// branch, so it is present on what the control plane sends back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
}

impl RepoRef {
    /// `owner/name`, the form approvals and the git proxy use.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// An open terminal, as `caught_up` and the daemon's `status` list it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    /// Its id; `agent` for the agent's terminal.
    pub terminal_id: String,
    /// What the UI shows.
    pub title: String,
    /// Whose it is.
    pub owner: TerminalOwner,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

string_enum! {
    /// A background task's state (`TaskInfo.state`).
    pub enum TaskState {
        /// Its process is running.
        Running => "running",
        /// Its process exited by itself; `exit_code` says how.
        Exited => "exited",
        /// The agent or the user stopped it.
        Stopped => "stopped",
        /// It ran past its time limit and was stopped.
        TimedOut => "timed_out",
        /// The daemon that started it is gone, and the one running now cannot
        /// find it (the machine was replaced or restarted).
        Lost => "lost",
    }
}

/// The most background tasks that run at once in a thread
/// (daemon-protocol.md, Background tasks).
pub const MAX_RUNNING_TASKS: usize = 8;
/// The most ended background tasks a thread remembers.
pub const MAX_ENDED_TASKS: usize = 32;
/// The default `limit` of a task output read, in bytes.
pub const TASK_READ_DEFAULT_BYTES: u64 = 64 * 1024;
/// The largest `limit` of a task output read, in bytes.
pub const TASK_READ_MAX_BYTES: u64 = 256 * 1024;

/// The bytes a task output read returns at most: `limit` with its default
/// applied, clamped to 1 byte to [`TASK_READ_MAX_BYTES`].
pub fn task_read_limit(limit: Option<u64>) -> u64 {
    limit
        .unwrap_or(TASK_READ_DEFAULT_BYTES)
        .clamp(1, TASK_READ_MAX_BYTES)
}

/// A background task: a process the daemon runs beside the agent, as the
/// daemon's `status`, `caught_up` and the task routes list it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInfo {
    /// Opaque, unique in the thread.
    pub task_id: String,
    /// What the UI shows.
    pub title: String,
    /// The shell command it runs.
    pub command: String,
    /// Running, or how it ended.
    pub state: TaskState,
    /// Its process's exit code, when it exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Whether the agent is told when it ends, and a run waits for it.
    pub notify: bool,
    /// When it started.
    #[serde(with = "crate::time::ts")]
    pub started_at: DateTime<Utc>,
    /// When it ended.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub ended_at: Option<DateTime<Utc>>,
    /// The size of its output so far, in bytes.
    pub output_bytes: u64,
}

/// The desktop's state, as `caught_up` and the daemon's `status` carry it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopInfo {
    /// Whether the desktop is running.
    pub running: bool,
    /// Who holds it.
    pub control: ControlHolder,
}

/// An error: `{code, message}`. The body of every client API error (inside
/// [`crate::client::ErrorResponse`]), the daemon protocol's `res.error`, and
/// `turn.completed.error`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    /// Stable and machine-readable.
    pub code: ErrorCode,
    /// For people.
    pub message: String,
}

impl ErrorInfo {
    /// An error with this code and message.
    pub fn new(code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// A turn's usage as the control plane computed it from its ledger
/// (`turn.completed.usage`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUsage {
    /// Input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Tokens read from the prompt cache.
    pub cache_read_tokens: u64,
    /// Tokens written to the prompt cache.
    pub cache_write_tokens: u64,
    /// Model calls.
    pub model_calls: u64,
    /// Cost of those calls.
    pub model_cost_usd_micros: i64,
}

/// A turn's usage as the harness counted it (`turn.completed.harness_usage`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessUsage {
    /// Input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Tokens read from the prompt cache.
    pub cache_read_tokens: u64,
    /// Tokens written to the prompt cache.
    pub cache_write_tokens: u64,
    /// Model calls.
    pub model_calls: u64,
}

/// A thread's or a user's usage (client-protocol.md, `Usage`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Tokens read from the prompt cache.
    pub cache_read_tokens: u64,
    /// Tokens written to the prompt cache.
    pub cache_write_tokens: u64,
    /// Model calls.
    pub model_calls: u64,
    /// Cost of those calls.
    pub model_cost_usd_micros: i64,
    /// Seconds of sandbox compute.
    pub sandbox_secs: u64,
    /// Cost of that compute.
    pub sandbox_cost_usd_micros: i64,
    /// Bytes the thread holds in storage now.
    pub stored_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_enum_values_survive() {
        let state: ThreadState = serde_json::from_str("\"hibernating\"").unwrap();
        assert_eq!(state, ThreadState::Unknown("hibernating".into()));
        assert_eq!(state.summary(), None);
        assert_eq!(serde_json::to_string(&state).unwrap(), "\"hibernating\"");

        let known: ThreadState = serde_json::from_str("\"warm\"").unwrap();
        assert_eq!(known, ThreadState::Warm);
        assert_eq!(known.summary(), Some(ThreadSummaryState::Warm));
        assert_eq!(ThreadState::from("pausing".to_owned()), ThreadState::Pausing);
    }

    #[test]
    fn opaque_ids() {
        assert!(is_valid_opaque_id("it_17"));
        assert!(is_valid_opaque_id(&"a".repeat(64)));
        assert!(!is_valid_opaque_id(&"a".repeat(65)));
        assert!(!is_valid_opaque_id(""));
        assert!(!is_valid_opaque_id("é"));
    }

    #[test]
    fn terminal_sizes() {
        for (cols, rows) in [(2, 1), (80, 24), (500, 200)] {
            assert!(is_valid_terminal_size(cols, rows), "{cols}x{rows}");
        }
        for (cols, rows) in [(1, 24), (501, 24), (80, 0), (80, 201)] {
            assert!(!is_valid_terminal_size(cols, rows), "{cols}x{rows}");
        }
    }

    #[test]
    fn task_read_limits() {
        assert_eq!(task_read_limit(None), 64 * 1024);
        assert_eq!(task_read_limit(Some(0)), 1);
        assert_eq!(task_read_limit(Some(10)), 10);
        assert_eq!(task_read_limit(Some(1 << 30)), 256 * 1024);
    }

    #[test]
    fn abort_reason_maps_to_cancel_reason() {
        assert_eq!(CancelReason::from(AbortReason::NoEvents), CancelReason::NoEvents);
        assert_eq!(
            CancelReason::from(AbortReason::Unknown("later".into())),
            CancelReason::Unknown("later".into())
        );
    }
}
