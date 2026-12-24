//! The daemon's core: one task that owns the harness, the inputs, the open
//! turn and its items, the approvals and the events on their way out. The
//! connection, Pi's output, the local socket and the set-up task all talk to
//! it through channels, so its state needs no locks.
//!
//! The rules it follows are `docs/contracts/harness-pi.md` (how Pi is
//! driven and what its events become), `docs/contracts/daemon-protocol.md`
//! (inputs, aborts, requests, liveness) and `docs/contracts/events.md`.
//!
//! This file holds the state and the loop: what arrives, what finished
//! elsewhere, and what only time decides. Each subject is a file of its own.
//!
//! - `start`, `setup`, `launch`, `stop`: the core, the workspace and the
//!   harness, from their start to their end.
//! - `link`, `served`, `requests`, `events`: the control plane: messages,
//!   what it asks, what it is asked, and the events on their way to it.
//! - `inputs`, `turn`, `approvals`, `children`, `claude_code`: the agent's
//!   run.
//! - `local`, `pushes`: the local socket's methods.
//! - `capsules`: when the sandbox is captured, and what a restored one says.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::Utc;
use nanode_proto::daemon::{
    ControlToDaemon, DaemonCall, DaemonConfig, DaemonToControl, HarnessStatus, InputKind, PrOpen, Restore,
    RestoreDone, Welcome,
};
use nanode_proto::events::{DesktopState, EventData, NoticeLevel};
use nanode_proto::{AbortReason, CancelReason, ErrorInfo, Secret, codes};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;
use uuid::Uuid;

use crate::capsule;
use crate::capsule::schedule::Schedule;
use crate::forwarder::Target;
use crate::harness::{Output, Running};
use crate::items::Items;
use crate::messages::HelloState;
use crate::outbox::Outbox;
use crate::redact::Redactor;
use crate::secrets::{Asking, Secrets};
use crate::settings::Settings;
use crate::socket::{self, LocalReply};
use crate::state::InputMark;
use crate::uplink::Uplink;
use crate::users::Runner;
use approvals::Approval;
use capsules::{RestoreOutcome, WriteWaiter};
use inputs::{Cmd, Held, Waiting};
use link::StatusState;
use pushes::PushApproval;
use requests::{CapsuleCall, PendingRequest, Purpose, THREAD_START_UNKNOWN, take_expired};
use turn::Turn;

mod approvals;
mod capsules;
mod children;
mod claude_code;
mod events;
mod inputs;
mod launch;
mod link;
mod local;
mod pushes;
mod requests;
mod served;
mod setup;
mod start;
mod stop;
mod turn;

#[cfg(test)]
mod delta_timing;
#[cfg(test)]
mod tests;

pub use start::{Servers, start};
pub use stop::STOP_BUDGET;

/// Messages from the connection to the core.
pub enum Msg {
    /// What `hello` should say.
    Hello(oneshot::Sender<HelloState>),
    /// A `welcome` arrived and its session token is saved. Messages for
    /// this connection go to `link`.
    Connected {
        welcome: Box<Welcome>,
        link: Uplink,
        control_url: Url,
        /// The token the connection opened with, kept out of events.
        opened_with: String,
    },
    /// Any later message on the connection.
    Control(Box<ControlToDaemon>),
    /// The connection is gone.
    Disconnected,
    /// The daemon is exiting: stop the harness, then answer.
    Stop(oneshot::Sender<()>),
}

/// Work finished outside the core.
enum Internal {
    SetupProblem(String),
    /// A step of the environment recipe failed; the thread goes on.
    RecipeStepFailed(String),
    SetupDone {
        cwd: PathBuf,
        /// What became of `welcome.restore`, when set-up restored one.
        restored: Option<Box<RestoreOutcome>>,
    },
    /// A capsule write ended.
    CapsuleWritten {
        result: Result<capsule::Written, String>,
        last: capsule::Last,
    },
    PrReady {
        call: PrOpen,
        reply: oneshot::Sender<LocalReply>,
    },
    /// `bash.check` let pushes through on these approvals.
    PushApprovalsUsed(Vec<PushApproval>),
    /// A screen tool's request to the control plane (`artifact.*`), kept
    /// until its deadline.
    ToolRequest {
        call: Box<DaemonCall>,
        deadline: Instant,
        reply: oneshot::Sender<Result<Value, ErrorInfo>>,
    },
    /// The desktop started, stopped or changed hands.
    Desktop(DesktopState),
    /// The desktop and the screen tools of a pause or a repair have
    /// stopped: its `capsule.write` (connection, request id) may be asked.
    ScreenStopped {
        request: (u64, u64),
        repair: bool,
    },
    /// Phase 6 (terminals): a terminal opened or closed.
    Terminal(crate::term::Report),
    /// A background task started or ended (`tasks.rs`).
    Task(crate::tasks::Report),
    /// A subagent's tool call, its end, its activity (`agents.rs`).
    Agent(crate::agents::Report),
    /// The firewall's rules went away and could not be put back: the
    /// owner's notice.
    FirewallLost(String),
    /// Claude Code's permission request was checked (`bash.check`'s rule):
    /// `block` is the reason to refuse it.
    ClaudePermission {
        generation: u64,
        request_id: String,
        input: Value,
        block: Option<String>,
    },
    /// Notices for a Claude Code run, taken after one of its tool calls.
    ClaudeNotes {
        generation: u64,
        text: String,
    },
    /// The end of a Claude Code run waited for its background tasks.
    ClaudeSettled {
        generation: u64,
        text: String,
        taken: crate::tasks::Taken,
    },
}

/// Timing the contract fixes; tests of the core may shorten it.
#[derive(Clone, Debug)]
pub struct Timing {
    pub status: Duration,
    pub offline_abort: Duration,
    pub request_timeout: Duration,
    pub crash_window: Duration,
    pub crash_limit: usize,
    pub restart_delay: Duration,
    /// A capsule is written this often while a turn is open.
    pub capsule_interval: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            status: Duration::from_secs(30),
            offline_abort: Duration::from_secs(90),
            request_timeout: Duration::from_secs(nanode_proto::daemon::REQUEST_TIMEOUT_SECS),
            crash_window: Duration::from_secs(300),
            crash_limit: 3,
            restart_delay: Duration::from_millis(500),
            capsule_interval: Duration::from_secs(600),
        }
    }
}

/// What reaches the core: one queue for each of the parts that talk to it.
struct Inbox {
    connection: mpsc::UnboundedReceiver<Msg>,
    harness: mpsc::Receiver<(u64, Output)>,
    socket: mpsc::UnboundedReceiver<socket::Incoming>,
    internal: mpsc::UnboundedReceiver<Internal>,
    capsules: mpsc::UnboundedReceiver<CapsuleCall>,
}

struct Core {
    settings: Settings,
    runner: Runner,
    /// The machine's one desktop (phase 5 seam; `desktop.rs`). The
    /// `desktop.*` requests and the screen tools share it.
    desktop: crate::desktop::Desktop,
    /// The browser, pixel and recording tools (`tools.rs`).
    tools: crate::tools::Tools,
    /// The terminals (phase 6; `term.rs`).
    terms: crate::term::Terminals,
    /// The background tasks (`tasks.rs`).
    tasks: crate::tasks::Tasks,
    /// The subagents (`agents.rs`).
    agents: crate::agents::Agents,
    /// The main agent's running tool calls, which the requests only it may
    /// make must name (`calls.rs`).
    calls: crate::calls::Calls,
    /// The open turn's subagents' tool calls, by agent id (the item id of
    /// the `run_subagent` call).
    child_items: BTreeMap<String, Items>,
    /// The open turn's subagents whose `run_subagent` call ended: their
    /// items were closed with it, and what they report now is dropped.
    ended_children: BTreeSet<String>,
    /// An abort of the current run was sent to Pi (or is about to be):
    /// no wait at the end of the run holds it.
    aborting: bool,
    /// That abort ended a wait at the end of the run: the run that ends
    /// next ended because of it.
    hold_aborted: bool,
    boot_id: Uuid,
    timing: Timing,
    harness_version: String,
    stop: watch::Sender<bool>,
    target: watch::Sender<Target>,
    forwarder: std::net::SocketAddr,
    /// Nanode's tools for Claude Code (`mcp.rs`).
    mcp: crate::mcp::Server,
    pi_tx: mpsc::Sender<(u64, Output)>,
    local_tx: mpsc::UnboundedSender<socket::Incoming>,
    internal_tx: mpsc::UnboundedSender<Internal>,

    link: Option<Uplink>,
    /// Events may be sent on `link` (false while a `welcome` is acted on).
    link_ready: bool,
    disconnected_since: Option<Instant>,
    offline_aborted: bool,
    /// The run was aborted because the outbox is full (until it has room).
    full_aborted: bool,
    thread_id: Option<Uuid>,
    config: Option<DaemonConfig>,
    git_token: Option<Secret>,
    git_token_until: Option<chrono::DateTime<Utc>>,
    redactor: Redactor,
    /// The user's secrets (phase 6, `secrets.rs`).
    secrets: Secrets,
    secrets_asking: Asking,
    /// The harness was to start before the first `secrets.list` answer.
    pi_waits_for_secrets: bool,
    outbox: Outbox,
    mark: InputMark,
    last_activity: chrono::DateTime<Utc>,
    last_status: Option<StatusState>,
    last_status_at: Instant,

    harness: HarnessStatus,
    /// The harness must not be started (a start-up error).
    harness_blocked: bool,
    setup_started: bool,
    /// Pi's working directory, once set-up is done.
    cwd: Option<PathBuf>,
    /// The harness: Pi, or Claude Code behind its translator.
    pi: Option<Running>,
    pi_generation: u64,
    /// What is Claude Code's alone (`core/claude_code.rs`).
    claude: claude_code::ClaudeState,
    /// `get_state` was answered.
    pi_ready: bool,
    /// The model Pi runs on, and is started on. The thread's model
    /// (`config.model`) can move away from it; Pi is then given that one
    /// with `set_model` between runs (harness-pi.md, Changing model).
    pi_model: Option<String>,
    /// A model Pi refused: not asked for again.
    model_failed: Option<String>,
    restart_at: Option<Instant>,
    crashes: VecDeque<Instant>,
    cmd_queue: VecDeque<Cmd>,
    in_flight: Option<(String, Cmd)>,
    /// Commands written outside that order (a full outbox's abort).
    direct: Vec<(String, Cmd)>,
    next_cmd: u64,

    waiting: BTreeMap<i64, Waiting>,
    handed: Vec<Held>,
    /// Inputs Pi answered `started` for, for the next `turn.started`.
    pending_starts: Vec<(i64, InputKind)>,
    /// Inputs at or below this are cancelled when they arrive.
    abort_through: Option<(i64, CancelReason)>,
    /// The reason of the abort sent to Pi for the current run.
    run_abort: Option<AbortReason>,
    turn: Option<Turn>,
    /// The last turn the control plane closed (`welcome.closed_turn_id`).
    closed_turn: Option<Uuid>,
    items: Items,

    approvals: Vec<Approval>,
    approved_pushes: Vec<PushApproval>,
    requests: Vec<PendingRequest>,
    next_req_id: u64,
    next_key: u64,
    stopping: bool,

    /// Capsule writes asked for and running.
    capsules: Schedule<WriteWaiter>,
    /// What is remembered of the last capsule; a running write holds it.
    capsule_last: Option<capsule::Last>,
    capsule_calls: mpsc::UnboundedSender<CapsuleCall>,
    /// When the last write started (the ten minutes of an open turn count
    /// from it).
    last_capsule_at: Instant,
    /// Counts what may have changed the workspace (turns, recorded steps);
    /// `captured` is the count the last good capsule saw, `write_from` the
    /// count when the running write started.
    changes: u64,
    captured: u64,
    write_from: u64,
    /// The highest `seq` the control plane acknowledged (`at_seq`).
    acked_seq: i64,
    /// Counts connections, so an answer never goes to a later one.
    conn_gen: u64,
    /// `welcome.restore`, for set-up.
    pending_restore: Option<Restore>,
    restoring: bool,
    /// The `restore.done` sent, sent again while the control plane asks.
    restore_done: Option<RestoreDone>,
    restore_failed: bool,
    /// Set-up (and any restore) is over.
    setup_done: bool,
    /// `shutdown` arrived: the daemon exits once a running write ends.
    shutdown_requested: bool,
    http: reqwest::Client,
}

impl Core {
    async fn run(mut self, mut inbox: Inbox) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // The harness's output is not read while the outbox is full, or
            // while the connection is far behind: the harness stalls until
            // the control plane takes events again, or the connection text.
            let behind = self.link.as_ref().filter(|link| !link.has_room()).cloned();
            let read_harness = behind.is_none() && !self.outbox.is_full();
            tokio::select! {
                msg = inbox.connection.recv() => match msg {
                    Some(Msg::Stop(done)) => {
                        // Pi's reader stops waiting on a core that is gone.
                        inbox.harness.close();
                        self.shut_down().await;
                        self.drain_task_reports(&mut inbox.internal);
                        let _ = done.send(());
                        return;
                    }
                    Some(msg) => self.on_msg(msg),
                    None => {
                        inbox.harness.close();
                        self.shut_down().await;
                        self.drain_task_reports(&mut inbox.internal);
                        return;
                    }
                },
                Some((generation, output)) = inbox.harness.recv(), if read_harness => {
                    let only_text = output.only_adds_text();
                    self.on_pi(generation, output);
                    self.check_outbox();
                    if only_text {
                        // Nothing below looks at streamed text, and text
                        // comes many times faster than anything else.
                        continue;
                    }
                }
                () = room(behind.as_ref()), if behind.is_some() => {}
                Some(incoming) = inbox.socket.recv() => self.on_local(incoming),
                Some(internal) = inbox.internal.recv() => self.on_internal(internal),
                Some((call, reply)) = inbox.capsules.recv() => {
                    let key = self.new_key("capsule");
                    self.add_request(key, call, Purpose::Capsule(reply));
                }
                _ = tick.tick() => self.on_tick(),
            }
            self.check_outbox();
            self.pump();
            self.maybe_status(false);
            // Whatever the message changed, the forwarder ends up with the
            // turn as it is now: no change of `turn_expected` is missed.
            self.publish_turn();
            self.end_abort_if_idle();
            self.tasks.set_gate(self.deliver_allowed(), self.hold_allowed());
        }
    }

    fn on_internal(&mut self, internal: Internal) {
        match internal {
            Internal::SetupDone { cwd, restored } => {
                tracing::info!(cwd = %cwd.display(), "set-up done");
                self.terms.set_base(cwd.clone(), self.terminal_env());
                self.tasks.set_base(cwd.clone(), self.terminal_env());
                self.cwd = Some(cwd);
                self.setup_done = true;
                match restored {
                    Some(outcome) => self.on_restored(*outcome),
                    None => self.start_pi(),
                }
                self.maybe_write();
            }
            Internal::CapsuleWritten { result, last } => self.on_capsule_written(result, last),
            Internal::SetupProblem(message) => {
                self.notice(NoticeLevel::Error, codes::SETUP_STEP_FAILED, &message);
            }
            Internal::RecipeStepFailed(message) => {
                self.notice(NoticeLevel::Warning, codes::SETUP_STEP_FAILED, &message);
            }
            Internal::PrReady { call, reply } => {
                let key = self.new_key("pr");
                self.add_request(key, DaemonCall::PrOpen(call), Purpose::PrOpen(reply));
            }
            Internal::PushApprovalsUsed(used) => {
                for approval in used {
                    if let Some(i) = self.approved_pushes.iter().position(|a| *a == approval) {
                        self.approved_pushes.remove(i);
                    }
                }
            }
            Internal::ToolRequest {
                call,
                deadline,
                reply,
            } => {
                let key = self.new_key("tool");
                self.add_request_until(key, *call, Purpose::Tool(reply), deadline);
            }
            Internal::FirewallLost(message) => self.on_firewall_lost(&message),
            Internal::ClaudePermission {
                generation,
                request_id,
                input,
                block,
            } => self.on_permission_checked(generation, &request_id, &input, block),
            Internal::ClaudeNotes { generation, text } => self.on_claude_notes(generation, text),
            Internal::ClaudeSettled {
                generation,
                text,
                taken,
            } => self.on_claude_settled(generation, text, taken),
            Internal::Terminal(report) => {
                // `status` follows from the run loop, which sees the change.
                let data = match report {
                    crate::term::Report::Opened(info) => EventData::TerminalOpened(info),
                    crate::term::Report::Closed(closed) => EventData::TerminalClosed(closed),
                };
                self.emit(None, data);
            }
            Internal::Task(report) => self.on_task_report(report),
            Internal::Agent(report) => self.on_agent_report(report),
            Internal::Desktop(state) => {
                tracing::info!(running = state.running, control = %state.control, reason = %state.reason, "desktop");
                // `status` follows from the run loop, which sees the change.
                self.emit(None, EventData::DesktopState(state));
            }
            Internal::ScreenStopped {
                request: (conn, id),
                repair,
            } => {
                // The desktop's stop came through this same channel first,
                // so its event is already out.
                if conn != self.conn_gen {
                    return;
                }
                match self.refuse_write(id) {
                    Some(res) => {
                        // No capsule, so the control plane will not pause
                        // on this answer.
                        self.desktop.release();
                        self.send(DaemonToControl::Res(res));
                    }
                    None => self.ask_write(Some(id), repair),
                }
            }
        }
    }

    fn on_tick(&mut self) {
        let now = Instant::now();
        if self.restart_at.is_some_and(|at| now >= at) {
            self.start_pi();
        }
        // Every ten minutes of an open turn, counted from the last write.
        if self.turn.is_some()
            && now.duration_since(self.last_capsule_at) >= self.timing.capsule_interval
            && !self.capsules.is_running()
            && !self.capsules.is_pending()
        {
            self.ask_write(None, false);
        }
        let offline = self
            .disconnected_since
            .is_some_and(|since| now.duration_since(since) >= self.timing.offline_abort);
        if offline && !self.offline_aborted {
            tracing::warn!("the control plane is out of reach; aborting the run and holding new work");
            // Held until the next `welcome`.
            self.offline_aborted = true;
            self.abort_run(Some(AbortReason::Offline), CancelReason::Offline);
        }
        for request in take_expired(&mut self.requests, now) {
            tracing::warn!(key = %request.key, method = request.call.tag(), "a request got no answer in time");
            if matches!(request.purpose, Purpose::Tool(_)) {
                // The tool stopped waiting at this deadline; whether the
                // control plane carried it out is not known.
                continue;
            }
            let message = if matches!(request.purpose, Purpose::ThreadStart(_)) {
                // Sent, perhaps carried out: a new call would be a new
                // request, and perhaps a second thread.
                THREAD_START_UNKNOWN
            } else {
                "the control plane did not answer in time"
            };
            self.finish_request(request, Err(ErrorInfo::new(codes::INTERNAL, message)));
        }
    }
}

/// Waits until the connection has room for more text; for ever without one.
async fn room(link: Option<&Uplink>) {
    match link {
        Some(link) => link.room().await,
        None => std::future::pending().await,
    }
}
