//! The daemon's core: one task that owns the harness, the inputs, the open
//! turn and its items, the approvals and the events on their way out. The
//! connection, Pi's output, the local socket and the set-up task all talk to
//! it through channels, so its state needs no locks.
//!
//! The rules it follows are `docs/contracts/harness-pi.md` (how Pi is
//! driven and what its events become), `docs/contracts/daemon-protocol.md`
//! (inputs, aborts, requests, liveness) and `docs/contracts/events.md`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use nanode_proto::capsule::EnvPart;
use nanode_proto::codes;
use nanode_proto::daemon::{
    Abort, ApprovalCancel, ApprovalRequest, ApprovalRequestResult, ApprovalResolution, Capability,
    CapsuleWriteReason, CapsuleWriteResult, ControlCall, ControlRequest, ControlToDaemon, DaemonCall,
    DaemonConfig, DaemonEvent, DaemonRequest, DaemonToControl, DesktopStartResult, HarnessStatus, InputKind,
    PrOpen, PrOpenResult, Response, Restore, RestoreDone, Welcome,
};
use nanode_proto::events::{
    ContextCompacted, DesktopState, EventData, InputCancelled, InputConsumed, Notice, NoticeLevel,
    PushDefaultBranchDetails, TurnCompleted, TurnStarted, TurnTrigger,
};
use nanode_proto::{
    AbortReason, ApprovalDecision, ApprovalKind, CancelReason, ErrorInfo, HarnessUsage, MessageMode, Secret,
    TurnStatus,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;
use uuid::Uuid;

use crate::agentfs;
use crate::capsule::{self, schedule::Schedule};
use crate::forwarder::Target;
use crate::gitsetup::{self, GitContext};
use crate::harness::{self, Launch, Output, Process, Running};
use crate::items::{Items, Out};
use crate::messages::{self, HelloState};
use crate::outbox::Outbox;
use crate::piconfig::PiFiles;
use crate::redact::Redactor;
use crate::secrets::{self, Asking, Secrets};
use crate::settings::Settings;
use crate::socket::{self, LocalReply};
use crate::state::{InputMark, Outcome};
use crate::uplink::Uplink;
use crate::users::{Resolution, Runner};

mod claude_code;
#[cfg(test)]
mod delta_timing;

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

/// What the last `status` said, to send one on every change.
type StatusState = (
    Option<Uuid>,
    i64,
    HarnessStatus,
    bool,
    nanode_proto::DesktopInfo,
    Vec<nanode_proto::TerminalInfo>,
    // The tasks, without their output's size: output alone sends none.
    Vec<nanode_proto::TaskInfo>,
);

/// A restore's result, with what of its manifest the core takes over.
struct RestoreOutcome {
    n: i64,
    last_input_seq: i64,
    consumed_input_seqs: Vec<i64>,
    env: EnvPart,
    /// The background tasks the capsule's machine was running.
    running_tasks: Vec<nanode_proto::capsule::RunningTask>,
    result: Result<capsule::restore::Restored, String>,
}

/// A `capsule.write` waiting for its answer: the connection it came on
/// and its id there.
type WriteWaiter = (u64, u64);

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

/// Records from Pi waiting for the core. Bounded, so that Pi stalls on its
/// output while the core does not read it (the outbox is full).
const PI_OUTPUT_QUEUE: usize = 64;

/// How long a git token is taken to be good for after it arrives. Tokens
/// are opaque to the sandbox; they live 15 minutes (daemon-protocol.md)
/// and the control plane sends new ones when a third of that is left.
const GIT_TOKEN_LIFE: chrono::TimeDelta = chrono::TimeDelta::minutes(14);

/// How long the harness has at each step of its stop (its input closed,
/// `SIGTERM`, `SIGKILL`) when the daemon exits.
const HARNESS_STOP_GRACE: Duration = Duration::from_secs(5);

/// How long the browser and a recording have to end when the daemon exits.
const TOOLS_STOP_WAIT: Duration = Duration::from_secs(20);

/// How long the core has to stop. Longer than the longest `shut_down` waits
/// for: the subagents (9 s), then the harness (three times
/// [`HARNESS_STOP_GRACE`]), then the longest of the screen, the terminals
/// and the background tasks (30 s). Cut short, it would leave the agent's
/// processes running and their ends unsaid.
pub const STOP_BUDGET: Duration = Duration::from_secs(60);

/// The user name the git proxy expects.
const GIT_USERNAME: &str = "x-nanode";

/// The title Nanode's extension gives its approval dialogs.
const APPROVAL_TITLE: &str = "nanode-approval";

/// How long `desktop.start` waits for the browser a bare screen gets
/// before it answers; well inside the control plane's request timeout,
/// with the desktop's own start before it.
const SHOW_WAIT: Duration = Duration::from_secs(15);

/// Why no terminal is made when the agent's processes may not run.
const UNSAFE_TO_RUN: &str = "the agent's processes cannot run safely on this machine; see the notice";

/// A `thread.start` the control plane did not answer before its deadline:
/// it may have started the thread. Worded so that the model tells the user
/// rather than asks again (a new call is a new request: a second thread).
pub const THREAD_START_UNKNOWN: &str = "the control plane did not answer in time: the thread may or may not have \
                                        been started. Do not start it again in this turn; tell the user that it \
                                        may not have started";

/// The loopback servers the harness reaches, started before the core.
pub struct Servers {
    /// The forwarder to the model proxy (`forwarder.rs`).
    pub forwarder: std::net::SocketAddr,
    /// Nanode's tools for Claude Code (`mcp.rs`).
    pub mcp: crate::mcp::Server,
}

/// What reaches the core: one queue for each of the parts that talk to it.
struct Inbox {
    connection: mpsc::UnboundedReceiver<Msg>,
    harness: mpsc::Receiver<(u64, Output)>,
    socket: mpsc::UnboundedReceiver<socket::Incoming>,
    internal: mpsc::UnboundedReceiver<Internal>,
    capsules: mpsc::UnboundedReceiver<CapsuleCall>,
}

/// Starts the core. Returns where the connection sends its messages, and
/// the terminals, whose requests and frames the connection hands them
/// directly.
pub fn start(
    settings: Settings,
    users: Resolution,
    firewall: crate::firewall::Report,
    boot_id: Uuid,
    stop: watch::Sender<bool>,
    target: watch::Sender<Target>,
    servers: Servers,
) -> (
    mpsc::UnboundedSender<Msg>,
    tokio::task::JoinHandle<()>,
    crate::term::Terminals,
) {
    let (core, inbox, tx) = assemble(settings, users, firewall, boot_id, stop, target, servers);
    let terms = core.terms.clone();
    (tx, tokio::spawn(core.run(inbox)), terms)
}

/// Makes the core, with everything it owns, ready to run; ends what an
/// earlier daemon left behind.
fn assemble(
    settings: Settings,
    users: Resolution,
    firewall: crate::firewall::Report,
    boot_id: Uuid,
    stop: watch::Sender<bool>,
    target: watch::Sender<Target>,
    servers: Servers,
) -> (Core, Inbox, mpsc::UnboundedSender<Msg>) {
    let Servers { forwarder, mcp } = servers;
    let (tx, rx) = mpsc::unbounded_channel();
    let (pi_tx, pi_rx) = mpsc::channel(PI_OUTPUT_QUEUE);
    let (local_tx, local_rx) = mpsc::unbounded_channel();
    let (internal_tx, internal_rx) = mpsc::unbounded_channel();
    let (capsule_tx, capsule_rx) = mpsc::unbounded_channel();
    let (runner, user_problem) = match users {
        Resolution::Same => (Runner::new(None), None),
        Resolution::SameWithWarning(w) => (Runner::new(None), Some((NoticeLevel::Warning, w))),
        Resolution::Switch(user) => (Runner::new(Some(user)), None),
        Resolution::Fatal(e) => (Runner::new(None), Some((NoticeLevel::Error, e))),
    };
    let user_fatal = matches!(user_problem, Some((NoticeLevel::Error, _)));
    // A firewall rule was asked for and is not in place (S10, H2).
    let fatal = user_fatal || firewall.problem.is_some();
    let desktop = crate::desktop::Desktop::with_setup(
        runner.clone(),
        &settings.workspace,
        crate::desktop::Setup::find(
            &settings.exe,
            agent_home(&runner, &settings),
            crate::files::run_dir(&settings.home),
        ),
    );
    if let Some(why) = desktop.unavailable() {
        tracing::info!(%why, "this machine has no desktop");
    }
    let reports = internal_tx.clone();
    desktop.report_to(move |state| {
        let _ = reports.send(Internal::Desktop(state));
    });
    let mut timing = Timing::default();
    if let Some(ms) = settings.test.offline_abort_ms {
        timing.offline_abort = Duration::from_millis(ms);
    }
    if let Some(ms) = settings.test.request_timeout_ms {
        timing.request_timeout = Duration::from_millis(ms);
    }
    // ---- Phase 6: terminals -------------------------------------------
    // The user's secrets, read afresh each time a terminal is made, so a
    // deleted secret is in no shell opened afterwards.
    let secrets = Secrets::default();
    crate::term::procs::harden_ptrace();
    let terms = crate::term::Terminals::new(
        runner.clone(),
        &settings.home,
        settings.workspace.clone(),
        secrets.environment(),
        settings
            .test
            .term_busy_ms
            .map_or(crate::term::BUSY_WAIT, Duration::from_millis),
    );
    let reports = internal_tx.clone();
    terms.report_to(move |report| {
        let _ = reports.send(Internal::Terminal(report));
    });
    // Background tasks: what an earlier daemon left running is ended
    // and reported lost before anything else runs.
    let tasks = crate::tasks::Tasks::new(
        runner.clone(),
        &settings.home,
        secrets.environment(),
        settings.workspace.clone(),
        task_limits(&settings),
    );
    let reports = internal_tx.clone();
    tasks.report_to(move |report| {
        let _ = reports.send(Internal::Task(report));
    });
    // Subagents: what an earlier daemon's left goes, and their directory
    // is emptied.
    let agents = crate::agents::Agents::new(runner.clone(), &settings.home, agent_limits(&settings));
    let reports = internal_tx.clone();
    agents.report_to(move |report| {
        let _ = reports.send(Internal::Agent(report));
    });
    if fatal {
        // A shell would run as root, or past a firewall that is missing.
        terms.refuse(UNSAFE_TO_RUN.to_owned());
        tasks.refuse(UNSAFE_TO_RUN.to_owned());
        agents.refuse(UNSAFE_TO_RUN.to_owned());
    }
    // The rules are read again on a timer: a root process that reloads the
    // machine's firewall removes them, and the agent must then stop.
    if let Some(rules) = firewall.watch.clone() {
        let lost = internal_tx.clone();
        tokio::spawn(crate::firewall::watch(rules, move |message| {
            let _ = lost.send(Internal::FirewallLost(message));
        }));
    }
    if let Some(ms) = settings.test.status_ms {
        timing.status = Duration::from_millis(ms);
    }
    // ---- end of phase 6 ------------------------------------------------
    let outbox = Outbox::with_limits(
        settings
            .test
            .outbox_max_events
            .unwrap_or(crate::outbox::MAX_EVENTS),
        crate::outbox::MAX_BYTES,
    );
    let mut core = Core {
        harness_version: harness::version(&settings.pi_bin),
        mark: InputMark::load(&settings.home),
        capsules: Schedule::default(),
        capsule_last: Some(capsule::Last::load(&settings.home.join("capsule"))),
        capsule_calls: capsule_tx,
        last_capsule_at: Instant::now(),
        changes: 0,
        captured: 0,
        write_from: 0,
        acked_seq: 0,
        conn_gen: 0,
        pending_restore: None,
        restoring: false,
        restore_done: None,
        restore_failed: false,
        setup_done: false,
        shutdown_requested: false,
        http: capsule::transfer::client(),
        tools: crate::tools::Tools::new(
            desktop.clone(),
            runner.clone(),
            &settings,
            tool_requests(internal_tx.clone()),
            open_run(target.subscribe()),
        ),
        desktop,
        terms: terms.clone(),
        tasks,
        agents,
        calls: crate::calls::Calls::default(),
        child_items: BTreeMap::new(),
        ended_children: BTreeSet::new(),
        aborting: false,
        hold_aborted: false,
        settings,
        runner,
        boot_id,
        timing,
        stop,
        target,
        forwarder,
        mcp,
        pi_tx,
        local_tx,
        internal_tx,
        link: None,
        link_ready: false,
        disconnected_since: Some(Instant::now()),
        offline_aborted: false,
        full_aborted: false,
        thread_id: None,
        config: None,
        git_token: None,
        git_token_until: None,
        // The log is scrubbed with the same list.
        redactor: Redactor::process(),
        secrets,
        secrets_asking: Asking::default(),
        pi_waits_for_secrets: false,
        outbox,
        last_activity: Utc::now(),
        last_status: None,
        last_status_at: Instant::now(),
        harness: if fatal {
            HarnessStatus::Unavailable
        } else {
            HarnessStatus::Restarting
        },
        harness_blocked: fatal,
        setup_started: false,
        cwd: None,
        pi: None,
        pi_generation: 0,
        claude: claude_code::ClaudeState::default(),
        pi_ready: false,
        pi_model: None,
        model_failed: None,
        restart_at: None,
        crashes: VecDeque::new(),
        cmd_queue: VecDeque::new(),
        in_flight: None,
        direct: Vec::new(),
        next_cmd: 0,
        waiting: BTreeMap::new(),
        handed: Vec::new(),
        pending_starts: Vec::new(),
        abort_through: None,
        run_abort: None,
        turn: None,
        closed_turn: None,
        items: Items::default(),
        approvals: Vec::new(),
        approved_pushes: Vec::new(),
        requests: Vec::new(),
        next_req_id: 1,
        next_key: 0,
        stopping: false,
    };
    // Fates an earlier daemon saved and the control plane did not take go
    // out first, without a turn (that daemon's turn is closed by now).
    core.resend_fates(&[]);
    // Tasks `state.json` lists as running that the registry does not know
    // ran on a machine that is gone.
    core.adopt_gone_tasks();
    // A Pi the previous daemon left running (it was killed with SIGKILL)
    // would run beside the one this daemon starts.
    harness::end_leftover(&core.settings.home);
    if let Some((level, message)) = user_problem {
        tracing::warn!(%message, "agent user");
        if user_fatal {
            let message = format!("{message}; the harness is not started");
            core.notice(level, codes::HARNESS_UNAVAILABLE, &message);
        } else {
            core.notice(level, codes::AGENT_RUNS_AS_ROOT, &message);
        }
    }
    if let Some(message) = firewall.problem {
        let message = format!("{message}; the harness is not started");
        core.notice(NoticeLevel::Error, codes::HARNESS_UNAVAILABLE, &message);
    }
    if let Some(message) = firewall.warning {
        core.notice(NoticeLevel::Warning, codes::AGENT_RUNS_AS_ROOT, &message);
    }
    // Terminals start with the harness's directory and environment.
    core.terms.set_base(core.launch().cwd, core.terminal_env());
    core.tasks.set_base(core.launch().cwd, core.terminal_env());
    if let Err(e) = socket::serve(
        &core.settings.home,
        &core.runner,
        core.local_tx.clone(),
        core.terms.clone(),
        core.tasks.clone(),
        core.agents.clone(),
        core.calls.clone(),
    ) {
        tracing::error!(error = format!("{e:#}"), "cannot serve the local socket");
    }
    // What a diff that timed out under an earlier daemon left in `.git`.
    let mut git_env = core.base_env();
    git_env.extend(gitsetup::git_env(&core.settings.git_config()));
    tokio::spawn(crate::workspace::remove_index_copies(
        capsule::git::Git {
            runner: core.runner.clone(),
            env: git_env,
            exe: core.settings.exe.clone(),
            limit: capsule::git::COMMAND_LIMIT,
        },
        core.settings.workspace.clone(),
        core.settings.home.clone(),
    ));
    let inbox = Inbox {
        connection: rx,
        harness: pi_rx,
        socket: local_rx,
        internal: internal_rx,
        capsules: capsule_rx,
    };
    (core, inbox, tx)
}

/// An input the daemon holds and has not handed to Pi.
#[derive(Clone, Debug)]
struct Waiting {
    seq: i64,
    kind: InputKind,
    mode: MessageMode,
    text: String,
}

/// An input handed to Pi and not yet seen in its session.
#[derive(Clone, Debug)]
struct Held {
    input: Waiting,
    /// The text Pi was given (with a space before a leading `/`).
    sent: String,
    /// Pi answered `started` (else `queued`).
    started: bool,
    /// Its `turn.started` was emitted.
    in_turn_started: bool,
    /// Pi wrote it to the session before its `turn.started` was emitted:
    /// settled when that is.
    seen: bool,
}

/// What became of the `turn.started` that records the fate of the inputs
/// that started the turn.
enum StartedFate {
    /// Not acknowledged yet: the event with this tag carries the fates.
    Held(u64),
    /// The control plane took it.
    Taken,
    /// It was dropped unacknowledged (or never emitted): the fates must go
    /// out as `input.consumed`.
    Dropped,
}

/// A command to Pi that expects a response.
#[derive(Debug)]
enum Cmd {
    GetState,
    /// Pi's `set_model`, to the thread's model (harness-pi.md, Changing model).
    SetModel(String),
    Prompt(Waiting),
    ClearQueue(CancelReason),
    Abort,
}

#[derive(Debug)]
struct Turn {
    id: Uuid,
    started: Instant,
    usage: HarnessUsage,
    /// `errorMessage` of the run's last assistant message, when it failed.
    last_error: Option<String>,
    /// The turn's failure as the daemon names it (Claude Code: the plan's
    /// limit, a refused token), before `last_error`.
    failure: Option<ErrorInfo>,
    /// The control plane closed it (`welcome.closed_turn_id`): its events
    /// are not sent.
    closed_by_control: bool,
    /// The outbox tag of its `turn.started`.
    started_tag: Option<u64>,
    /// That event was dropped unacknowledged.
    started_dropped: bool,
}

/// Who waits for an approval's decision.
enum Waiter {
    /// Pi's `extension_ui_request` with this id.
    Pi(String),
    /// A caller on the local socket.
    Socket(oneshot::Sender<LocalReply>),
    /// Nobody any more (cancelled before the control plane answered).
    Gone,
}

struct Approval {
    key: String,
    approval_id: Option<Uuid>,
    kind: ApprovalKind,
    details: serde_json::Map<String, Value>,
    waiter: Waiter,
}

/// An approved `push_default_branch`: lets one push of `ref` from `old_sha`
/// to `new_sha` through (events.md, approval details).
type PushApproval = PushDefaultBranchDetails;

/// The details of an approved push, with the commits in lower case; `None`
/// unless all four are strings.
fn push_approval(details: &serde_json::Map<String, Value>) -> Option<PushApproval> {
    let mut approval = PushDefaultBranchDetails::from_details(details).ok()?;
    approval.old_sha.make_ascii_lowercase();
    approval.new_sha.make_ascii_lowercase();
    Some(approval)
}

/// Whether `approval` lets this one update through.
fn push_allowed(approval: &PushApproval, repo: &str, git_ref: &str, old_sha: &str, new_sha: &str) -> bool {
    approval.repo.eq_ignore_ascii_case(repo)
        && approval.git_ref == git_ref
        && approval.old_sha == old_sha
        && approval.new_sha == new_sha
}

/// `old_sha` of a branch that does not exist.
const ZERO_SHA: &str = "0000000000000000000000000000000000000000";

/// What a daemon request's answer is for.
enum Purpose {
    PrOpen(oneshot::Sender<LocalReply>),
    Approval,
    Cancel,
    /// `capsule.begin` or `capsule.commit` for the capsule writer.
    Capsule(oneshot::Sender<Result<Value, ErrorInfo>>),
    /// `artifact.*` for a screen tool. Dropped unanswered at its deadline,
    /// which the tool set: the tool then knows only that no answer came.
    Tool(oneshot::Sender<Result<Value, ErrorInfo>>),
    /// `secrets.list`.
    Secrets,
    /// `thread.start` for the agent's `start_thread` call.
    ThreadStart(oneshot::Sender<LocalReply>),
    /// `claude_plan.get` (`core/claude_code.rs`).
    ClaudePlanGet,
    /// `claude_plan.report`: nobody waits for its answer.
    ClaudePlanReport,
}

/// A request the capsule writer makes of the control plane.
type CapsuleCall = (DaemonCall, oneshot::Sender<Result<Value, ErrorInfo>>);

struct PendingRequest {
    key: String,
    call: DaemonCall,
    /// Its `id` on the current connection.
    id: Option<u64>,
    deadline: Instant,
    purpose: Purpose,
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

    // ---- The connection ------------------------------------------------

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Hello(reply) => {
                // Saying hello again, the machine runs: after a pause it
                // was resumed, so the desktop may start again.
                self.desktop.release();
                let claude = self.is_claude();
                let _ = reply.send(HelloState {
                    harness: if claude {
                        nanode_proto::Harness::ClaudeCode
                    } else {
                        nanode_proto::Harness::Pi
                    },
                    harness_version: if claude {
                        harness::version(&self.settings.claude_bin)
                    } else {
                        self.harness_version.clone()
                    },
                    last_input_seq: self.mark.mark(),
                    next_event_n: self.outbox.next_n(),
                    turn_id: self.visible_turn(),
                    open_approvals: self
                        .approvals
                        .iter()
                        .filter(|a| !matches!(a.waiter, Waiter::Gone))
                        .filter_map(|a| a.approval_id)
                        .collect(),
                    capabilities: capabilities(
                        self.desktop.unavailable().is_none(),
                        crate::record::can_record(),
                    ),
                });
            }
            Msg::Connected {
                welcome,
                link,
                control_url,
                opened_with,
            } => self.on_welcome(*welcome, link, control_url, &opened_with),
            Msg::Control(msg) => self.on_control(*msg),
            Msg::Disconnected => {
                self.link = None;
                self.link_ready = false;
                self.disconnected_since = Some(Instant::now());
                for r in &mut self.requests {
                    r.id = None;
                }
                // A `capsule.write` is answered on its own connection only;
                // the control plane asks again on the next.
                self.conn_gen += 1;
                self.capsules.drain_waiters();
            }
            Msg::Stop(_) => unreachable!("handled in run"),
        }
    }

    fn on_welcome(&mut self, welcome: Welcome, link: Uplink, control_url: Url, opened_with: &str) {
        self.link = Some(link);
        self.link_ready = false;
        self.disconnected_since = None;
        self.offline_aborted = false;
        self.thread_id = Some(welcome.thread_id);
        self.redactor.add("daemon_token", opened_with);
        self.redactor.add("session_token", welcome.session_token.expose());
        self.set_tokens(&welcome.proxy_token, &welcome.git_token);
        self.target.send_modify(|t| t.control_url = Some(control_url));
        // Sent with the requests below, before the harness can start.
        self.ask_secrets(false);

        // The first message after `welcome` confirms the session token's save.
        self.maybe_status(true);

        // Number the held events against what the control plane has taken.
        let closed = welcome
            .closed_turn_id
            .filter(|t| self.turn.as_ref().is_some_and(|turn| turn.id == *t));
        let rebased = self.outbox.rebase(welcome.acked_event_n, welcome.closed_turn_id);
        self.acknowledge(&rebased.acked);
        if let Some(turn) = self.turn.as_mut()
            && turn.started_tag.is_some_and(|t| rebased.dropped.contains(&t))
        {
            turn.started_dropped = true;
        }
        // Fates carried by dropped events go out again, without the turn.
        self.resend_fates(&rebased.dropped);
        if let Some(turn) = closed.and(self.turn.as_mut()) {
            turn.closed_by_control = true;
            self.closed_turn = Some(turn.id);
            tracing::info!(turn_id = %turn.id, "the control plane closed the open turn; aborting it");
            self.abort_run(None, CancelReason::TurnClosed);
        }

        match self.config.as_mut() {
            None => self.config = Some(welcome.config.clone()),
            // A daemon resumed after a pause: the model may have changed
            // while it slept (daemon-protocol.md, Model changes).
            Some(config) => config.model.clone_from(&welcome.config.model),
        }
        for resolution in &welcome.resolved_approvals {
            self.on_resolved(resolution);
        }
        if let Some(abort) = &welcome.abort {
            self.on_abort(abort);
        }
        // The control plane offers a restore on every welcome until it has
        // its `restore.done`. One this daemon is running is ignored; the
        // result of one it finished is sent again (below).
        let asks_restore = welcome.restore.is_some();
        if let Some(restore) = welcome.restore {
            let n = restore.manifest.n.unwrap_or(0);
            if self.restore_done.is_none() && self.mark.restored_n() == Some(n) {
                // A daemon that started again in a home already restored.
                self.restore_done = Some(RestoreDone {
                    ok: true,
                    capsule_n: n,
                    last_input_seq: self.mark.mark(),
                    error: None,
                    warnings: Vec::new(),
                });
            } else if self.restore_done.is_none() && !self.setup_started {
                self.pending_restore = Some(restore);
            }
        }
        if !self.setup_started && !self.harness_blocked {
            self.setup_started = true;
            if self.harness_installed() {
                self.start_setup();
            }
        }

        // Resend what is not acknowledged, in order, then the repair deltas.
        self.link_ready = true;
        for event in self.outbox.held() {
            self.send(DaemonToControl::Event(event));
        }
        for i in 0..self.requests.len() {
            self.send_request(i);
        }
        if self.visible_turn().is_some() {
            let deltas: Vec<_> = self
                .items
                .repair()
                .into_iter()
                .chain(self.child_items.values().flat_map(Items::repair))
                .collect();
            for delta in deltas {
                self.send(DaemonToControl::Delta(delta));
            }
        }
        if asks_restore && let Some(done) = self.restore_done.clone() {
            self.send(DaemonToControl::RestoreDone(done));
        }
    }

    fn on_control(&mut self, msg: ControlToDaemon) {
        match msg {
            ControlToDaemon::EventAck(ack) => {
                if let Some(seq) = ack.seq {
                    self.acked_seq = self.acked_seq.max(seq);
                }
                let tags = self.outbox.ack(ack.n);
                self.acknowledge(&tags);
            }
            ControlToDaemon::Input(input) => {
                // An input means the thread runs: a pause, if one was on
                // its way, gave way, and the desktop may start again.
                self.desktop.release();
                self.on_input(Waiting {
                    seq: input.seq,
                    kind: input.kind,
                    mode: input.mode,
                    text: input.text,
                });
            }
            ControlToDaemon::Config(change) => {
                if let Some(config) = self.config.as_mut()
                    && config.model != change.model
                {
                    tracing::info!(model = %change.model, "the thread's model changed");
                    config.model = change.model;
                }
            }
            ControlToDaemon::Abort(abort) => self.on_abort(&abort),
            ControlToDaemon::ApprovalResolved(resolution) => self.on_resolved(&resolution),
            ControlToDaemon::Token(tokens) => self.set_tokens(&tokens.proxy_token, &tokens.git_token),
            ControlToDaemon::SecretsChanged(_) => self.ask_secrets(true),
            ControlToDaemon::ClaudePlanChanged(_) => self.on_plan_changed(),
            ControlToDaemon::Req(req) => self.on_control_request(req),
            ControlToDaemon::Res(res) => self.on_response(res),
            ControlToDaemon::Welcome(_) => tracing::warn!("a second welcome on one connection ignored"),
            ControlToDaemon::Unknown { tag, .. } => tracing::debug!(%tag, "unknown message ignored"),
        }
    }

    fn set_tokens(&mut self, proxy: &Secret, git: &Secret) {
        self.redactor.add("proxy_token", proxy.expose());
        self.redactor.add("git_token", git.expose());
        self.git_token = Some(git.clone());
        self.git_token_until = Some(Utc::now() + GIT_TOKEN_LIFE);
        self.target.send_modify(|t| t.proxy_token = Some(proxy.clone()));
    }

    fn on_control_request(&mut self, req: ControlRequest) {
        let res = match &req.call {
            ControlCall::Shutdown(s) => {
                tracing::info!(reason = %s.reason, "shutdown requested by the control plane");
                // A write in progress is finished first; the harness is
                // stopped on the way out, and starts no new work meanwhile.
                self.shutdown_requested = true;
                // The answer is queued before the stop: the connection
                // sends what is queued once it sees the stop, then closes.
                self.send(DaemonToControl::Res(Response::done(req.id)));
                if !self.capsules.is_running() {
                    let _ = self.stop.send(true);
                }
                return;
            }
            ControlCall::CapsuleWrite(w) => {
                tracing::info!(reason = ?w.reason, "capsule.write");
                let repair = w.reason == CapsuleWriteReason::Repair;
                if matches!(w.reason, CapsuleWriteReason::Pause | CapsuleWriteReason::Repair) {
                    // The machine may be frozen the moment this is answered,
                    // and the desktop runs outside its process group: the
                    // write is asked only once nothing of the desktop runs
                    // and its stop is reported.
                    // The browser and a recording end first, briefly, so
                    // that neither is left half-stopped by the kill. From
                    // here no desktop starts until the machine runs again
                    // (a hello, an input, or a write that fails).
                    self.desktop.hold();
                    let tools = self.tools.clone();
                    let desktop = self.desktop.clone();
                    let internal = self.internal_tx.clone();
                    let request = (self.conn_gen, req.id);
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(2), tools.stop()).await;
                        desktop.kill_now();
                        desktop.stop("pause").await;
                        let _ = internal.send(Internal::ScreenStopped { request, repair });
                    });
                    return;
                }
                match self.refuse_write(req.id) {
                    Some(res) => res,
                    None => {
                        self.ask_write(Some(req.id), repair);
                        return;
                    }
                }
            }
            ControlCall::DesktopStart(_) | ControlCall::DesktopStop(_) | ControlCall::DesktopControl(_) => {
                self.on_desktop_request(req);
                return;
            }
            // Phase 6: files and diffs, as the agent user, off the loop.
            ControlCall::FsRead(_) | ControlCall::GitDiff(_) => {
                crate::workspace::serve(self.capsule_ctx(), req, self.link.clone());
                return;
            }
            ControlCall::TaskList(_) | ControlCall::TaskRead(_) | ControlCall::TaskStop(_) => {
                self.on_task_request(req);
                return;
            }
            other => Response::failure(
                req.id,
                ErrorInfo::new(
                    codes::UNKNOWN_METHOD,
                    format!("{} is not served by this daemon version", other.tag()),
                ),
            ),
        };
        self.send(DaemonToControl::Res(res));
    }

    /// `desktop.start`, `desktop.stop` and `desktop.control`. Starting takes
    /// seconds, so each runs in a task of its own and answers on the
    /// connection it came on (none, if that one is gone by then).
    fn on_desktop_request(&mut self, req: ControlRequest) {
        let desktop = self.desktop.clone();
        let tools = self.tools.clone();
        let link = self.link.clone();
        let id = req.id;
        let unavailable = |why: String| ErrorInfo::new(codes::DESKTOP_UNAVAILABLE, why);
        // `desktop_unavailable` only for what has no desktop to offer; a
        // desktop that failed (to start, or held for a pause) is `internal`.
        let failure = move |e: crate::desktop::DesktopError| match e {
            crate::desktop::DesktopError::Unavailable(_) => unavailable(e.to_string()),
            _ => ErrorInfo::new(codes::INTERNAL, e.to_string()),
        };
        tokio::spawn(async move {
            let res = match req.call {
                ControlCall::DesktopStart(params) => {
                    match crate::desktop::check_size(params.width, params.height) {
                        Err(why) => Response::failure(id, ErrorInfo::new(codes::INVALID_REQUEST, why)),
                        Ok(size) => match desktop.start(size).await {
                            Ok(started) => {
                                // A bare screen gets the browser before the
                                // answer, so that a window opened once the
                                // viewer is told (by the agent, say) is not
                                // covered by it a moment later. A slow start
                                // goes on after the answer.
                                let tools = tools.clone();
                                let mut show = tokio::spawn(async move { tools.show_screen().await });
                                let _ = tokio::time::timeout(SHOW_WAIT, &mut show).await;
                                let result = DesktopStartResult {
                                    display: started.screen.display,
                                    web_port: started.web_port,
                                    web_path: started.web_path.expose().to_owned(),
                                };
                                Response::success(id, &result).unwrap_or_else(|e| {
                                    Response::failure(id, ErrorInfo::new(codes::INTERNAL, e.to_string()))
                                })
                            }
                            Err(e) => Response::failure(id, failure(e)),
                        },
                    }
                }
                ControlCall::DesktopStop(_) => match desktop.unavailable() {
                    Some(why) => Response::failure(id, unavailable(why.to_owned())),
                    None => {
                        // What draws on the desktop ends before it does.
                        let _ = tokio::time::timeout(Duration::from_secs(5), tools.stop()).await;
                        desktop.stop("stopped").await;
                        Response::done(id)
                    }
                },
                ControlCall::DesktopControl(params) => match desktop.unavailable() {
                    Some(why) => Response::failure(id, unavailable(why.to_owned())),
                    None => match desktop.control(params.holder).await {
                        Ok(()) => Response::done(id),
                        Err(e) => Response::failure(id, failure(e)),
                    },
                },
                other => Response::failure(
                    id,
                    ErrorInfo::new(
                        codes::UNKNOWN_METHOD,
                        format!("{} is not a desktop request", other.tag()),
                    ),
                ),
            };
            if let Some(link) = link {
                let _ = link.send(DaemonToControl::Res(res));
            }
        });
    }

    /// `task.list`, `task.read` and `task.stop`: off the loop (a stop waits
    /// for the task's processes to end), answered on the connection the
    /// request came on. A log's text is scrubbed as it is read.
    fn on_task_request(&mut self, req: ControlRequest) {
        let tasks = self.tasks.clone();
        let redactor = self.redactor.clone();
        let link = self.link.clone();
        let id = req.id;
        tokio::spawn(async move {
            fn answer<T: serde::Serialize>(id: u64, result: Result<T, ErrorInfo>) -> Response {
                match result {
                    Ok(value) => Response::success(id, &value).unwrap_or_else(|e| {
                        Response::failure(id, ErrorInfo::new(codes::INTERNAL, e.to_string()))
                    }),
                    Err(e) => Response::failure(id, e),
                }
            }
            let res = match req.call {
                ControlCall::TaskList(_) => {
                    answer(id, Ok(nanode_proto::client::TaskList { tasks: tasks.list() }))
                }
                ControlCall::TaskRead(p) => answer(id, tasks.read(&p, &redactor).await),
                ControlCall::TaskStop(p) => answer(
                    id,
                    tasks
                        .stop(&p.task_id, Some(nanode_proto::events::TaskStoppedBy::User))
                        .await
                        .map(|task| nanode_proto::client::TaskStopped { task }),
                ),
                other => Response::failure(
                    id,
                    ErrorInfo::new(
                        codes::UNKNOWN_METHOD,
                        format!("{} is not a task request", other.tag()),
                    ),
                ),
            };
            // Commands and titles are the agent's, as the log is.
            let res = secrets::scrub_message(&redactor, DaemonToControl::Res(res));
            if let Some(link) = link {
                let _ = link.send(res);
            }
        });
    }

    /// Whether the end of a run may be given the notices of ended
    /// background tasks (`notes.settle`): not while the run is being
    /// aborted, the harness is gone or the daemon stops; the notices then
    /// wait for the next run.
    fn deliver_allowed(&self) -> bool {
        self.pi.is_some()
            && !self.stopping
            && !self.shutdown_requested
            && !self.harness_blocked
            && !self.aborting
            && !self.offline_aborted
            && !self.full_aborted
    }

    /// Whether a run may wait at its end for the background tasks it
    /// started (`notes.settle`): not once anything would have it end, or
    /// would have to run in it. An input Pi queued (`queued`) runs in the
    /// same run once the wait ends; an abort, a harness that is gone or a
    /// daemon that stops end the run.
    fn hold_allowed(&self) -> bool {
        // Under Claude Code an input that waits is not handed while the
        // run waits (`claude_holds_run`): it ends the wait and runs next.
        self.deliver_allowed()
            && !self.handed.iter().any(|h| !h.started)
            && !(self.is_claude() && !self.waiting.is_empty())
    }

    /// Before an abort reaches Pi: a wait at the end of the run ends first
    /// (Pi's abort waits for it), and the run that ends next is reported
    /// aborted when it was such a wait. The tasks running then keep no
    /// later run open: the user stopped the run that waited for them.
    fn end_hold_for_abort(&mut self) {
        self.aborting = true;
        if self.tasks.holding() {
            self.hold_aborted = true;
        }
        self.tasks.stop_holding();
        self.tasks.set_gate(false, false);
    }

    /// An abort for a run that is over, or never started (its prompt was
    /// refused or handled without a run), is forgotten once nothing runs
    /// and no abort is left to write: the next run may be told and wait.
    fn end_abort_if_idle(&mut self) {
        if !self.aborting && !self.hold_aborted {
            return;
        }
        let running = self.turn.is_some() || !self.pending_starts.is_empty();
        if abort_over(running, &self.in_flight, &self.cmd_queue, &self.direct) {
            self.aborting = false;
            self.hold_aborted = false;
        }
    }

    /// Sends on the connection, when there is one. What the agent wrote
    /// into a request, an answer or a restore's result is scrubbed here;
    /// events are scrubbed before they are kept, deltas as they are made.
    fn send(&mut self, msg: DaemonToControl) {
        let msg = secrets::scrub_message(&self.redactor, msg);
        if let Some(link) = &self.link
            && link.send(msg).is_err()
        {
            self.link = None;
            self.link_ready = false;
        }
    }

    fn maybe_status(&mut self, force: bool) {
        if self.link.is_none() {
            return;
        }
        let now_state = (
            self.visible_turn(),
            self.mark.mark(),
            self.harness.clone(),
            self.dirty(),
            self.desktop.info(),
            self.terms.list(),
            self.tasks
                .list()
                .into_iter()
                .map(|t| nanode_proto::TaskInfo { output_bytes: 0, ..t })
                .collect::<Vec<_>>(),
        );
        let due = self.last_status_at.elapsed() >= self.timing.status;
        if !force && !due && self.last_status.as_ref() == Some(&now_state) {
            return;
        }
        if due && (self.items.tool_running() || self.tasks.holding()) && self.pi.is_some() {
            // A tool call is executing, or the run waits for its background
            // tasks: its silence is not inactivity.
            self.last_activity = Utc::now();
        }
        // Output sent to a terminal's attach, and input from one, count.
        if let Some(at) = self.terms.last_activity()
            && at > self.last_activity
        {
            self.last_activity = at;
        }
        self.last_status = Some(now_state.clone());
        self.last_status_at = Instant::now();
        let (turn, mark, harness, dirty, desktop, terminals, _) = now_state;
        let tasks = self.tasks.list();
        self.send(messages::status(
            turn,
            mark,
            self.last_activity,
            harness,
            dirty,
            desktop,
            terminals,
            tasks,
        ));
    }

    /// The open turn as the control plane knows it.
    fn visible_turn(&self) -> Option<Uuid> {
        self.turn.as_ref().filter(|t| !t.closed_by_control).map(|t| t.id)
    }

    // ---- Events --------------------------------------------------------

    /// Emits an event: kept in the outbox and sent. Returns its outbox tag
    /// (`None` when it is not sent at all).
    fn emit(&mut self, turn_id: Option<Uuid>, data: EventData) -> Option<u64> {
        let (event, tag) = self.stage(turn_id, data)?;
        self.transmit(event);
        Some(tag)
    }

    /// Puts an event in the outbox without sending it.
    fn stage(&mut self, mut turn_id: Option<Uuid>, data: EventData) -> Option<(DaemonEvent, u64)> {
        if turn_id.is_some() && turn_id == self.closed_turn {
            // The control plane closed this turn: its events are not sent,
            // but an input's fate and a background task's start or end
            // still are, without the turn.
            if !matches!(
                data,
                EventData::InputConsumed(_) | EventData::TaskStarted(_) | EventData::TaskEnded(_)
            ) {
                return None;
            }
            turn_id = None;
        }
        let mut event = match DaemonEvent::new(0, Utc::now(), turn_id, &data) {
            Ok(event) => event,
            Err(e) => {
                tracing::error!(error = %e, "cannot encode an event");
                return None;
            }
        };
        event.data = self.redactor.json(&event.data);
        self.last_activity = Utc::now();
        Some(self.outbox.push(event))
    }

    /// Sends a staged event, when events may be sent.
    fn transmit(&mut self, event: DaemonEvent) {
        if self.link_ready {
            self.send(DaemonToControl::Event(event));
        }
    }

    fn emit_outs(&mut self, outs: Vec<Out>) {
        let Some(turn) = self.turn.as_ref().map(|t| t.id) else {
            return;
        };
        let visible = self.visible_turn().is_some();
        for out in outs {
            match out {
                Out::Event(data) => {
                    self.emit(Some(turn), data);
                }
                Out::Delta(delta) if visible && self.link_ready => self.send(DaemonToControl::Delta(delta)),
                Out::Delta(_) => {}
            }
        }
    }

    fn notice(&mut self, level: NoticeLevel, code: &str, message: &str) {
        let message = nanode_proto::text::cut_to_bytes(message, 4096).to_owned();
        let turn = self.visible_turn();
        self.emit(
            turn,
            EventData::Notice(Notice {
                level,
                code: code.into(),
                message,
            }),
        );
    }

    /// Records inputs as settled in `state.json`, with the fates that are
    /// not yet acknowledged, before an event that says so is sent.
    fn settle(&mut self, seqs: &[i64], outcomes: Vec<(u64, Outcome)>) {
        if let Err(e) = self.mark.settle(seqs, outcomes) {
            tracing::error!(error = %e, "cannot write state.json");
        }
    }

    /// Settles the inputs `outcome` names and emits the event that carries
    /// it: staged first, saved with the mark, then sent.
    fn settle_with(&mut self, turn_id: Option<Uuid>, outcome: Outcome) {
        let seqs = match &outcome {
            Outcome::Consumed { input_seq } => vec![*input_seq],
            Outcome::Cancelled { input_seqs, .. } => input_seqs.clone(),
        };
        let staged = self.stage(turn_id, outcome_event(&outcome));
        let kept = staged
            .as_ref()
            .map(|(_, tag)| vec![(*tag, outcome)])
            .unwrap_or_default();
        self.settle(&seqs, kept);
        if let Some((event, _)) = staged {
            self.transmit(event);
        }
    }

    /// What became of the open turn's `turn.started`.
    fn started_fate(&self) -> StartedFate {
        match &self.turn {
            Some(turn) if !turn.started_dropped => match turn.started_tag {
                Some(tag) if self.outbox.holds(tag) => StartedFate::Held(tag),
                Some(_) => StartedFate::Taken,
                None => StartedFate::Dropped,
            },
            _ => StartedFate::Dropped,
        }
    }

    /// Settles inputs whose fate `turn.started` recorded.
    fn settle_started(&mut self, fate: StartedFate, seqs: Vec<i64>) {
        match fate {
            StartedFate::Held(tag) => {
                let outcomes = seqs
                    .iter()
                    .map(|&input_seq| (tag, Outcome::Consumed { input_seq }))
                    .collect();
                self.settle(&seqs, outcomes);
            }
            StartedFate::Taken => self.settle(&seqs, Vec::new()),
            StartedFate::Dropped => {
                for input_seq in seqs {
                    self.settle_with(None, Outcome::Consumed { input_seq });
                }
            }
        }
    }

    /// The control plane took the events with these tags.
    fn acknowledge(&mut self, tags: &[u64]) {
        if tags.is_empty() {
            return;
        }
        if let Err(e) = self.mark.acknowledge(tags) {
            tracing::error!(error = %e, "cannot write state.json");
        }
    }

    /// Sends again, without a turn, the kept fates whose events are gone
    /// (tags in `gone`) or were never sent by this daemon (read at start).
    fn resend_fates(&mut self, gone: &[u64]) {
        for (index, outcome) in self.mark.unsent(gone) {
            if let Some((event, tag)) = self.stage(None, outcome_event(&outcome)) {
                self.mark.resent(index, tag);
                self.transmit(event);
            }
        }
    }

    fn cancel_inputs(&mut self, seqs: Vec<i64>, reason: CancelReason) {
        if seqs.is_empty() {
            return;
        }
        self.settle_with(
            None,
            Outcome::Cancelled {
                input_seqs: seqs,
                reason,
            },
        );
    }

    // ---- Inputs and aborts --------------------------------------------

    fn on_input(&mut self, input: Waiting) {
        if self.mark.knows(input.seq)
            || self.waiting.contains_key(&input.seq)
            || self.handed.iter().any(|h| h.input.seq == input.seq)
        {
            return;
        }
        self.mark.open(input.seq);
        if let Some((through, reason)) = &self.abort_through
            && input.seq <= *through
        {
            let reason = reason.clone();
            self.cancel_inputs(vec![input.seq], reason);
            return;
        }
        self.waiting.insert(input.seq, input);
    }

    fn on_abort(&mut self, abort: &Abort) {
        let reason = CancelReason::from(abort.reason.clone());
        if self
            .abort_through
            .as_ref()
            .is_none_or(|(t, _)| abort.through_input_seq >= *t)
        {
            self.abort_through = Some((abort.through_input_seq, reason.clone()));
        }
        let late: Vec<i64> = self
            .waiting
            .range(..=abort.through_input_seq)
            .map(|(seq, _)| *seq)
            .collect();
        for seq in &late {
            self.waiting.remove(seq);
        }
        self.cancel_inputs(late, reason.clone());
        self.abort_run(Some(abort.reason.clone()), reason);
    }

    /// Stops Pi's current run, if there is one: answers its open approval
    /// dialogs (a dialog left open keeps the run from stopping), clears
    /// its queues (cancelling what they held), then aborts.
    fn abort_run(&mut self, by: Option<AbortReason>, reason: CancelReason) {
        let running = self.turn.is_some() || !self.pending_starts.is_empty() || self.prompt_in_flight();
        if running && self.pi.is_none() && self.is_claude() {
            if self.run_abort.is_none() {
                self.run_abort = by;
            }
            self.abort_claude_between();
            return;
        }
        if !running || self.pi.is_none() {
            return;
        }
        if self.run_abort.is_none() {
            self.run_abort = by;
        }
        self.end_hold_for_abort();
        self.cancel_approvals();
        // Its subagents end now; their tool calls then end with an error.
        self.agents.turn_ended();
        self.cmd_queue.push_back(Cmd::ClearQueue(reason));
        self.cmd_queue.push_back(Cmd::Abort);
    }

    fn prompt_in_flight(&self) -> bool {
        matches!(self.in_flight, Some((_, Cmd::Prompt(_))))
    }

    /// Pi holds a prompt that will open a turn (it is unanswered, or was
    /// answered `started`) and no turn is open yet.
    fn turn_expected(&self) -> bool {
        self.turn.is_none() && (self.prompt_in_flight() || !self.pending_starts.is_empty())
    }

    /// Tells the forwarder the open turn and whether one is about to open,
    /// so it tags each model call with its turn (events.md, Usage).
    fn publish_turn(&self) {
        let turn_id = self.turn.as_ref().map(|t| t.id);
        let expected = self.turn_expected();
        self.target.send_if_modified(|t| {
            let changed = t.turn_id != turn_id || t.turn_expected != expected;
            t.turn_id = turn_id;
            t.turn_expected = expected;
            changed
        });
    }

    // ---- Pi ------------------------------------------------------------

    fn start_setup(&mut self) {
        let Some(config) = self.config.clone() else {
            return;
        };
        let settings = self.settings.clone();
        let runner = self.runner.clone();
        let forwarder = self.forwarder;
        let internal = self.internal_tx.clone();
        let base_env = self.base_env();
        let restore = match (self.pending_restore.take(), self.capsule_ctx()) {
            (Some(restore), Some(ctx)) => {
                // A restore an earlier daemon started and did not finish
                // left files behind. This one is recorded before it writes
                // anything.
                let clear = self.mark.restoring_n().is_some();
                if let Err(e) = self.mark.begin_restore(restore.manifest.n.unwrap_or(0)) {
                    tracing::error!(error = %e, "cannot write state.json");
                }
                Some((restore, ctx, self.http.clone(), clear))
            }
            _ => None,
        };
        self.restoring = restore.is_some();
        tokio::spawn(async move {
            let (cwd, restored) = setup(
                &settings, &runner, &config, forwarder, base_env, &internal, restore,
            )
            .await;
            let _ = internal.send(Internal::SetupDone {
                cwd,
                restored: restored.map(Box::new),
            });
        });
    }

    /// `PATH`, `HOME`, `LANG` and `TERM` for the agent's processes.
    fn base_env(&self) -> Vec<(String, String)> {
        let mut env = Vec::new();
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        env.push((
            "PATH".to_owned(),
            var("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".to_owned()),
        ));
        let home = agent_home(&self.runner, &self.settings);
        env.push(("HOME".to_owned(), home.to_string_lossy().into_owned()));
        env.push((
            "LANG".to_owned(),
            var("LANG").unwrap_or_else(|| "C.UTF-8".to_owned()),
        ));
        if let Some(term) = var("TERM") {
            env.push(("TERM".to_owned(), term));
        }
        env
    }

    /// Phase 6: a terminal's environment, the harness's without Pi's own
    /// variables and without the user's secrets. The terminals add the
    /// secrets themselves, afresh for each new shell, so one that was
    /// deleted does not linger here.
    fn terminal_env(&self) -> Vec<(String, String)> {
        let mut env = self.machine_env();
        env.retain(|(name, _)| !name.starts_with("PI_"));
        env
    }

    /// What the daemon itself sets for the harness: everything in its
    /// environment but the user's secrets.
    fn machine_env(&self) -> Vec<(String, String)> {
        let mut env = self.base_env();
        env.push((
            "PI_CODING_AGENT_DIR".to_owned(),
            self.settings.pi_agent_dir().to_string_lossy().into_owned(),
        ));
        env.push(("PI_OFFLINE".to_owned(), "1".to_owned()));
        env.extend(gitsetup::git_env(&self.settings.git_config()));
        if let Some(file) = self.desktop.env_file() {
            // Pi runs commands with `bash -c`, which reads this first: once
            // the desktop is up it exports `DISPLAY`, before that nothing.
            env.push(("BASH_ENV".to_owned(), file.to_string_lossy().into_owned()));
        }
        env
    }

    /// The Pi provider that declares `model` (`piconfig.rs`), from what the
    /// control plane said of it.
    fn pi_provider(&self, model: &str) -> &'static str {
        self.config
            .as_ref()
            .and_then(|c| crate::piconfig::provider_of(model, &c.model_providers))
            .unwrap_or(crate::piconfig::PROVIDER)
    }

    /// The user's secrets, under every name the daemon does not set
    /// itself: a secret never replaces the machine's own settings.
    fn add_secrets(&self, env: &mut Vec<(String, String)>) {
        for (name, value) in self.secrets.pairs() {
            if !env.iter().any(|(n, _)| *n == name) {
                env.push((name, value));
            }
        }
    }

    fn launch(&self) -> Launch {
        let mut env = self.machine_env();
        self.add_secrets(&mut env);
        let thread = self.thread_id.map(|t| t.to_string()).unwrap_or_default();
        Launch {
            program: self.settings.pi_bin.clone(),
            args: vec![
                "--mode".into(),
                "rpc".into(),
                "--session-dir".into(),
                self.settings.pi_sessions_dir().to_string_lossy().into_owned(),
                "--session-id".into(),
                thread,
                // Pi would otherwise resume the session on the model it
                // last ran, which a refused change may have left it off.
                "--provider".into(),
                self.pi_provider(self.pi_model.as_deref().unwrap_or_default())
                    .into(),
                "--model".into(),
                self.pi_model.clone().unwrap_or_default(),
                "--no-approve".into(),
                "--no-extensions".into(),
                "-e".into(),
                self.settings.extension_entry().to_string_lossy().into_owned(),
            ],
            cwd: self
                .cwd
                .clone()
                .unwrap_or_else(|| self.settings.workspace.clone()),
            env,
            fds: Vec::new(),
        }
    }

    fn start_pi(&mut self) {
        self.restart_at = None;
        if self.stopping || self.harness_blocked {
            return;
        }
        if !self.harness_installed() {
            return;
        }
        if !self.secrets_asking.settled {
            // Started when the first `secrets.list` is answered or fails.
            self.pi_waits_for_secrets = true;
            return;
        }
        if self.is_claude() {
            self.start_claude();
            return;
        }
        if !self.settings.extension_entry().exists() {
            let message = format!(
                "Nanode's extension is missing: {} does not exist",
                self.settings.extension_entry().display()
            );
            self.notice(NoticeLevel::Error, codes::EXTENSION_ERROR, &message);
        }
        // A harness restarted after it died goes on with the model it ran.
        if self.pi_model.is_none() {
            self.pi_model = self.config.as_ref().map(|c| c.model.clone());
        }
        self.pi_generation += 1;
        match Process::spawn(
            &self.runner,
            &self.launch(),
            self.pi_generation,
            self.pi_tx.clone(),
        ) {
            Ok(process) => self.spawned(Running::pi(process)),
            Err(e) => self.spawn_failed(&e),
        }
    }

    /// The harness started: it is asked `get_state` first.
    fn spawned(&mut self, running: Running) {
        if let Some(pgid) = running.pgid() {
            harness::record(&self.settings.home, pgid);
        }
        // Its pid is its group's: the socket's methods are its alone
        // (`socket.rs`). Set before its extension can connect.
        self.calls.set_main_pid(running.pgid());
        self.pi = Some(running);
        self.pi_ready = false;
        self.cmd_queue.push_front(Cmd::GetState);
    }

    fn spawn_failed(&mut self, e: &anyhow::Error) {
        self.claude.switching = None;
        self.harness_blocked = true;
        self.harness = HarnessStatus::Unavailable;
        let message = format!("the harness could not be started: {e:#}; inputs are held");
        tracing::error!(%message);
        self.notice(NoticeLevel::Error, codes::HARNESS_UNAVAILABLE, &message);
    }

    /// Whether Pi's binary is there; when it is not, says so once and
    /// marks the harness unavailable.
    fn harness_installed(&mut self) -> bool {
        let program = if self.is_claude() {
            self.settings.claude_bin.clone()
        } else {
            self.settings.pi_bin.clone()
        };
        if program.exists() {
            return true;
        }
        self.harness_blocked = true;
        self.harness = HarnessStatus::Unavailable;
        let message = format!(
            "The harness is not installed: {} does not exist. Inputs are held.",
            program.display()
        );
        tracing::error!(%message);
        self.notice(NoticeLevel::Error, codes::HARNESS_UNAVAILABLE, &message);
        false
    }

    /// The model Pi should be given with `set_model` before the next
    /// input: the thread's, when Pi runs another and is idle, holding no
    /// run and no input, so nothing already sent changes model.
    fn model_due(&self) -> Option<String> {
        let wanted = &self.config.as_ref()?.model;
        let due = self.pi_model.as_ref() != Some(wanted)
            && self.model_failed.as_ref() != Some(wanted)
            && self.direct.is_empty()
            && self.turn.is_none()
            && self.pending_starts.is_empty()
            && self.handed.is_empty();
        due.then(|| wanted.clone())
    }

    /// Sends Pi its next command: queued commands first, then the lowest
    /// waiting input as a `prompt`. One command at a time.
    fn pump(&mut self) {
        if self.in_flight.is_some() {
            return;
        }
        if self.pi.is_none() {
            return;
        }
        let cmd = match self.cmd_queue.pop_front() {
            Some(cmd) => cmd,
            None => {
                // An agent that cannot report may not start new work, nor
                // one that is shutting down.
                if !self.pi_ready || self.offline_aborted || self.outbox.is_full() || self.shutdown_requested
                {
                    return;
                }
                if self.is_claude() {
                    // Claude Code changes model and credential by a restart,
                    // between runs (harness-claude-code.md, Credentials).
                    if self.waiting.is_empty() || self.claude_holds_run() {
                        return;
                    }
                    let Some((_, input)) = self.waiting.pop_first() else {
                        return;
                    };
                    Cmd::Prompt(input)
                } else {
                    match self.model_due() {
                        Some(model) if !self.waiting.is_empty() => Cmd::SetModel(model),
                        _ => {
                            let Some((_, input)) = self.waiting.pop_first() else {
                                return;
                            };
                            Cmd::Prompt(input)
                        }
                    }
                }
            }
        };
        if matches!(cmd, Cmd::Prompt(_)) && self.turn.is_none() {
            // Before Pi can read the prompt: its first model call follows
            // `agent_start` closely and may reach the forwarder before the
            // core reads `agent_start`. The call then waits for the turn.
            self.target.send_if_modified(|t| {
                let changed = !t.turn_expected;
                t.turn_expected = true;
                changed
            });
        }
        if let Some((id, records)) = self.write_cmd(&cmd) {
            self.in_flight = Some((id, cmd));
            self.on_records(records);
        }
    }

    /// Records the harness answered with at once (Claude Code's translator).
    fn on_records(&mut self, records: Vec<Value>) {
        for record in records {
            self.on_record(&record);
        }
    }

    /// Writes a command to the harness with a new id. Returns the id, and
    /// the records the harness answered with at once.
    fn write_cmd(&mut self, cmd: &Cmd) -> Option<(String, Vec<Value>)> {
        self.pi.as_ref()?;
        self.next_cmd += 1;
        let id = format!("c{}", self.next_cmd);
        let body = match cmd {
            Cmd::GetState => json!({"type": "get_state", "id": id}),
            Cmd::SetModel(model) => json!({
                "type": "set_model",
                "id": id,
                "provider": self.pi_provider(model),
                "modelId": model,
            }),
            Cmd::ClearQueue(_) => json!({"type": "clear_queue", "id": id}),
            Cmd::Abort => json!({"type": "abort", "id": id}),
            Cmd::Prompt(input) => {
                let mut body = json!({
                    "type": "prompt",
                    "id": id,
                    "message": prompt_text(&input.text),
                    "streamingBehavior": match input.mode {
                        MessageMode::Steer => "steer",
                        _ => "followUp",
                    },
                });
                // A prompt that starts a Claude Code run carries what Pi's
                // extension adds at `before_agent_start`.
                if self.is_claude() && !self.pi.as_ref().is_some_and(Running::claude_busy) {
                    let notes = self.claude_start_notes();
                    if !notes.is_empty() {
                        body["notes"] = Value::String(notes);
                    }
                }
                body
            }
        };
        let records = self.pi.as_mut()?.send(&body);
        Some((id, records))
    }

    fn on_pi(&mut self, generation: u64, output: Output) {
        if generation != self.pi_generation {
            return;
        }
        match output {
            Output::Record(record) => {
                self.last_activity = Utc::now();
                let claude = self.is_claude();
                let heard = match self.pi.as_mut() {
                    Some(running) => running.output(record),
                    // A Claude Code process being stopped: nothing it says
                    // now counts, and it has no translator left.
                    None if claude => return,
                    None => vec![crate::claude::Heard::Record(record)],
                };
                for heard in heard {
                    self.on_heard(heard);
                }
            }
            Output::Exited(how) => self.on_pi_exit(&how),
        }
    }

    fn on_record(&mut self, r: &Value) {
        let kind = r.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "response" => self.on_pi_response(r),
            "agent_start" => self.on_agent_start(),
            "agent_settled" => {
                let aborted = r.get("aborted").and_then(Value::as_bool).unwrap_or(false);
                self.on_settled(aborted);
            }
            "message_start" => {
                if role(r) == "assistant" {
                    self.items.message_start(&r["message"]);
                }
            }
            "message_update" => {
                let outs = self
                    .items
                    .message_update(&r["assistantMessageEvent"], &self.redactor);
                self.emit_outs(outs);
            }
            "message_end" => match role(r) {
                "assistant" => self.on_assistant_end(&r["message"]),
                "user" => self.on_user_message(&r["message"]),
                _ => {}
            },
            "tool_execution_start" => {
                if let (Some(id), Some(tool)) = (
                    r.get("toolCallId").and_then(Value::as_str),
                    r.get("toolName").and_then(Value::as_str),
                ) {
                    self.calls.started(id, tool);
                }
                let outs = self.items.tool_start(r, &self.redactor);
                self.emit_outs(outs);
            }
            "tool_execution_update" => {
                let outs = self.items.tool_update(r, &self.redactor);
                self.emit_outs(outs);
            }
            "tool_execution_end" => {
                let tool = r.get("toolName").and_then(Value::as_str).unwrap_or("");
                if let Some(id) = r.get("toolCallId").and_then(Value::as_str) {
                    self.calls.ended(id);
                    // A subagent's items close before its call does, as
                    // they would have had it ended first: an aborted call
                    // ends at once, its child some time later.
                    if crate::items::starts_subagent(tool) {
                        self.end_child(&crate::items::item_id(id));
                    }
                }
                let outs = self.items.tool_end(r, &self.redactor);
                self.emit_outs(outs);
                if self.is_claude() && self.turn.is_some() {
                    self.claude_tool_ended(tool);
                }
            }
            "compaction_end" => {
                if !r.get("aborted").and_then(Value::as_bool).unwrap_or(false)
                    && let Some(result) = r.get("result").filter(|v| v.is_object())
                {
                    let data = EventData::ContextCompacted(ContextCompacted {
                        tokens_before: result["tokensBefore"].as_u64().unwrap_or(0),
                        tokens_after: result["estimatedTokensAfter"].as_u64().unwrap_or(0),
                        summary_chars: result["summary"]
                            .as_str()
                            .map_or(0, |s| nanode_proto::text::char_len(s) as u64),
                    });
                    if let Some(turn) = self.turn.as_ref().map(|t| t.id) {
                        self.emit(Some(turn), data);
                    }
                }
            }
            "auto_retry_start" => {
                let message = format!(
                    "A model call failed ({}); retry {} of {} in {} ms",
                    first_line(r["errorMessage"].as_str().unwrap_or("unknown error")),
                    r["attempt"].as_u64().unwrap_or(0),
                    r["maxAttempts"].as_u64().unwrap_or(0),
                    r["delayMs"].as_u64().unwrap_or(0),
                );
                self.notice(NoticeLevel::Warning, codes::MODEL_RETRY, &message);
            }
            "auto_retry_end" => {
                if r.get("success").and_then(Value::as_bool) == Some(false) {
                    let message = format!(
                        "Retries of a model call ran out: {}",
                        first_line(r["finalError"].as_str().unwrap_or("unknown error"))
                    );
                    self.notice(NoticeLevel::Error, codes::MODEL_RETRY_EXHAUSTED, &message);
                }
            }
            "extension_error" => {
                let message = format!(
                    "{} ({}): {}",
                    r["extensionPath"].as_str().unwrap_or("extension"),
                    r["event"].as_str().unwrap_or("?"),
                    r["error"].as_str().unwrap_or("unknown error")
                );
                self.notice(NoticeLevel::Error, codes::EXTENSION_ERROR, &message);
            }
            "extension_ui_request" => self.on_ui_request(r),
            _ => {}
        }
    }

    fn on_pi_response(&mut self, r: &Value) {
        let id = r.get("id").and_then(Value::as_str);
        if let Some(i) = self.direct.iter().position(|(d, _)| Some(d.as_str()) == id) {
            let (_, cmd) = self.direct.remove(i);
            self.on_cmd_response(cmd, r);
            return;
        }
        let Some((expected, cmd)) = self.in_flight.take() else {
            tracing::debug!(?id, "a response with no command in flight");
            return;
        };
        if id != Some(expected.as_str()) {
            tracing::warn!(?id, %expected, "a response to another command; ignored");
            self.in_flight = Some((expected, cmd));
            return;
        }
        self.on_cmd_response(cmd, r);
    }

    fn on_cmd_response(&mut self, cmd: Cmd, r: &Value) {
        let success = r.get("success").and_then(Value::as_bool).unwrap_or(false);
        match cmd {
            Cmd::GetState => {
                if success {
                    self.pi_ready = true;
                    self.harness = HarnessStatus::Running;
                    tracing::info!("the harness is running");
                    if self.is_claude() {
                        self.on_claude_ready();
                    }
                } else {
                    tracing::warn!("get_state failed");
                }
            }
            Cmd::SetModel(model) => {
                if success {
                    tracing::info!(from = ?self.pi_model, to = %model, "the harness runs on the thread's new model");
                    self.pi_model = Some(model);
                } else {
                    let error = r
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("no reason given");
                    let message =
                        format!("Pi could not switch to {model} ({error}); it runs on the model it had");
                    tracing::error!(%message);
                    self.notice(NoticeLevel::Error, codes::MODEL_UNCHANGED, &message);
                    self.model_failed = Some(model);
                }
            }
            Cmd::Prompt(input) => self.on_prompt_response(input, r, success),
            Cmd::ClearQueue(reason) => {
                let mut removed: Vec<String> = Vec::new();
                for list in ["steering", "followUp"] {
                    if let Some(texts) = r.pointer(&format!("/data/{list}")).and_then(Value::as_array) {
                        removed.extend(texts.iter().filter_map(Value::as_str).map(str::to_owned));
                    }
                }
                let mut seqs = Vec::new();
                for text in removed {
                    if let Some(i) = self.handed.iter().position(|h| !h.started && h.sent == text) {
                        seqs.push(self.handed.remove(i).input.seq);
                    }
                }
                seqs.sort_unstable();
                self.cancel_inputs(seqs, reason);
            }
            Cmd::Abort => {}
        }
    }

    fn on_prompt_response(&mut self, input: Waiting, r: &Value, success: bool) {
        let disposition = r
            .pointer("/data/disposition")
            .and_then(Value::as_str)
            .unwrap_or("");
        let seq = input.seq;
        if !success {
            let error = r
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("refused")
                .to_owned();
            self.cancel_inputs(vec![seq], CancelReason::Refused);
            self.notice(
                NoticeLevel::Warning,
                codes::INPUT_REFUSED,
                &format!("The harness refused input {seq}: {error}"),
            );
            return;
        }
        let sent = prompt_text(&input.text);
        match disposition {
            "started" => {
                self.pending_starts.push((seq, input.kind.clone()));
                self.handed.push(Held {
                    input,
                    sent,
                    started: true,
                    in_turn_started: false,
                    seen: false,
                });
            }
            "handled" => {
                self.settle_with(None, Outcome::Consumed { input_seq: seq });
                self.notice(
                    NoticeLevel::Info,
                    codes::INPUT_HANDLED,
                    &format!("The harness handled input {seq} without starting a turn"),
                );
            }
            _ => self.handed.push(Held {
                input,
                sent,
                started: false,
                in_turn_started: false,
                seen: false,
            }),
        }
    }

    fn on_agent_start(&mut self) {
        if self.turn.is_some() {
            return;
        }
        let starts = std::mem::take(&mut self.pending_starts);
        let trigger = match starts.first() {
            Some((_, InputKind::Trigger)) => TurnTrigger::Trigger,
            _ => TurnTrigger::User,
        };
        let seqs: Vec<i64> = starts.iter().map(|(s, _)| *s).collect();
        for held in &mut self.handed {
            if seqs.contains(&held.input.seq) {
                held.in_turn_started = true;
            }
        }
        let id = Uuid::now_v7();
        self.changes += 1;
        self.turn = Some(Turn {
            id,
            started: Instant::now(),
            usage: HarnessUsage::default(),
            last_error: None,
            failure: None,
            closed_by_control: false,
            started_tag: None,
            started_dropped: false,
        });
        self.items = Items::for_turn(id);
        self.child_items.clear();
        self.ended_children.clear();
        // Its subagents start as the main Pi did, on its model.
        self.agents.turn_started(id, self.launch());
        self.publish_turn();
        // Staged, then the inputs Pi already wrote to its session settled
        // (below), then sent. The usual input is not written yet (Pi emits
        // `agent_start` before the user `message_end`) and is settled after
        // this event has gone, in `on_user_message`: a daemon killed in
        // between keeps the mark below it and is sent it again
        // (events.md, guarantee 12).
        let staged = self.stage(
            Some(id),
            EventData::TurnStarted(TurnStarted {
                trigger,
                input_seqs: seqs,
            }),
        );
        if let Some(turn) = self.turn.as_mut() {
            turn.started_tag = staged.as_ref().map(|(_, tag)| *tag);
        }
        // Inputs Pi wrote to the session before this point are settled now
        // that the event recording their fate exists.
        let seen: Vec<i64> = self
            .handed
            .iter()
            .filter(|h| h.seen && h.in_turn_started)
            .map(|h| h.input.seq)
            .collect();
        if !seen.is_empty() {
            self.handed.retain(|h| !(h.seen && h.in_turn_started));
            let fate = self.started_fate();
            self.settle_started(fate, seen);
        }
        if let Some((event, _)) = staged {
            self.transmit(event);
        }
    }

    fn on_assistant_end(&mut self, message: &Value) {
        let outs = self.items.message_end(&self.redactor);
        self.emit_outs(outs);
        let Some(turn) = self.turn.as_mut() else {
            return;
        };
        let usage = &message["usage"];
        let used = HarnessUsage {
            input_tokens: usage["input"].as_u64().unwrap_or(0),
            output_tokens: usage["output"].as_u64().unwrap_or(0),
            cache_read_tokens: usage["cacheRead"].as_u64().unwrap_or(0),
            cache_write_tokens: usage["cacheWrite"].as_u64().unwrap_or(0),
            model_calls: 0,
        };
        turn.usage.input_tokens += used.input_tokens;
        turn.usage.output_tokens += used.output_tokens;
        turn.usage.cache_read_tokens += used.cache_read_tokens;
        turn.usage.cache_write_tokens += used.cache_write_tokens;
        turn.usage.model_calls += u64::from(crate::items::is_model_call(message, &used));
        turn.last_error = (message["stopReason"].as_str() == Some("error")).then(|| {
            message["errorMessage"]
                .as_str()
                .unwrap_or("model error")
                .to_owned()
        });
    }

    /// A user message was written to Pi's session: the oldest handed input
    /// with its text is consumed.
    fn on_user_message(&mut self, message: &Value) {
        let text = match &message["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter(|p| p["type"] == "text")
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
            _ => return,
        };
        let Some(i) = self.handed.iter().position(|h| !h.seen && h.sent == text) else {
            return;
        };
        if self.handed[i].started && !self.handed[i].in_turn_started {
            // Its fate is the `turn.started` still to come.
            self.handed[i].seen = true;
            return;
        }
        let held = self.handed.remove(i);
        let seq = held.input.seq;
        if held.in_turn_started {
            let fate = self.started_fate();
            self.settle_started(fate, vec![seq]);
        } else {
            let turn = self.turn.as_ref().map(|t| t.id);
            self.settle_with(turn, Outcome::Consumed { input_seq: seq });
        }
    }

    fn on_settled(&mut self, aborted: bool) {
        // A wait at the end of the run that an abort ended lets Pi end the
        // run as if it had completed: it ended because of the abort.
        let aborted = aborted || std::mem::take(&mut self.hold_aborted);
        self.aborting = false;
        self.cancel_approvals();
        self.end_children("the turn ended");
        let outs = self.items.close_all(&self.redactor);
        self.emit_outs(outs);
        let by = self.run_abort.take();
        let fate = self.started_fate();
        let mut turn = self.turn.take();
        if let Some(turn) = turn.as_mut() {
            self.add_children_usage(turn);
        }
        self.publish_turn();
        // A recording the run did not stop is discarded with it, however the
        // run ended. After the turn is published as closed, so that no
        // recording starts in it once this discard has looked.
        let tools = self.tools.clone();
        tokio::spawn(async move { tools.run_ended().await });
        let Some(turn) = turn else {
            return;
        };
        let (status, error, aborted_by) = if aborted {
            (TurnStatus::Aborted, None, by)
        } else if let Some(error) = &turn.failure {
            (TurnStatus::Failed, Some(error.clone()), None)
        } else if let Some(message) = &turn.last_error {
            (TurnStatus::Failed, Some(model_error(message)), None)
        } else {
            (TurnStatus::Completed, None, None)
        };
        let data = EventData::TurnCompleted(TurnCompleted {
            status,
            error,
            aborted_by,
            usage: None,
            harness_usage: Some(turn.usage.clone()),
            duration_ms: turn.started.elapsed().as_millis() as u64,
        });
        self.emit(Some(turn.id), data);
        // Inputs that started this run and were never seen in the session
        // have their fate recorded by `turn.started`.
        let recorded: Vec<i64> = self
            .handed
            .iter()
            .filter(|h| h.in_turn_started)
            .map(|h| h.input.seq)
            .collect();
        self.handed.retain(|h| !h.in_turn_started);
        if !recorded.is_empty() {
            self.settle_started(fate, recorded);
        }
        // The end of every turn writes a capsule.
        self.changes += 1;
        self.ask_write(None, false);
    }

    fn on_pi_exit(&mut self, how: &str) {
        if self.is_claude() && self.on_planned_exit() {
            return;
        }
        tracing::warn!(%how, "the harness exited");
        self.pi = None;
        self.mcp.revoke();
        // A turn being carried on into this process ends with it.
        self.claude.switching = None;
        self.calls.set_main_pid(None);
        self.aborting = false;
        self.hold_aborted = false;
        // A wait the extension made ends with it, and gives nothing.
        self.tasks.set_gate(false, false);
        // The browser and a recording do not outlive the harness.
        let tools = self.tools.clone();
        tokio::spawn(async move { tools.stop().await });
        self.pi_ready = false;
        if let Some((_, Cmd::Prompt(input))) = self.in_flight.take() {
            self.waiting.insert(input.seq, input);
        }
        self.cmd_queue.clear();
        self.direct.clear();
        self.cancel_approvals();
        // Its subagents go with it.
        self.agents.end_all("the main agent's harness exited");
        if self.stopping {
            return;
        }
        self.end_children("the harness exited");
        let outs = self.items.close_all(&self.redactor);
        self.emit_outs(outs);
        let fate = self.started_fate();
        if let Some(mut turn) = self.turn.take() {
            self.add_children_usage(&mut turn);
            let data = EventData::TurnCompleted(TurnCompleted {
                status: TurnStatus::Failed,
                error: Some(ErrorInfo::new(
                    codes::HARNESS_CRASHED,
                    format!("the harness exited during the turn: {how}"),
                )),
                aborted_by: None,
                usage: None,
                harness_usage: Some(turn.usage.clone()),
                duration_ms: turn.started.elapsed().as_millis() as u64,
            });
            self.emit(Some(turn.id), data);
        }
        self.run_abort = None;
        self.pending_starts.clear();
        self.publish_turn();
        // Inputs Pi held and had not consumed go back, in order; those whose
        // fate `turn.started` recorded are settled.
        let mut recorded = Vec::new();
        for held in std::mem::take(&mut self.handed) {
            if held.in_turn_started {
                recorded.push(held.input.seq);
            } else {
                self.waiting.insert(held.input.seq, held.input);
            }
        }
        if !recorded.is_empty() {
            self.settle_started(fate, recorded);
        }
        // A turn the crash ended is a turn's end too.
        self.changes += 1;
        self.ask_write(None, false);
        if self.harness_blocked {
            // Stopped on purpose (the firewall is gone): not restarted.
            self.harness = HarnessStatus::Unavailable;
            return;
        }

        let now = Instant::now();
        self.crashes.push_back(now);
        while self
            .crashes
            .front()
            .is_some_and(|t| now.duration_since(*t) > self.timing.crash_window)
        {
            self.crashes.pop_front();
        }
        if self.crashes.len() >= self.timing.crash_limit {
            self.harness = HarnessStatus::Unavailable;
            self.harness_blocked = true;
            self.notice(
                NoticeLevel::Error,
                codes::HARNESS_UNAVAILABLE,
                &format!(
                    "The harness died {} times in five minutes and is not restarted; inputs are held. Last exit: {how}",
                    self.crashes.len()
                ),
            );
        } else {
            self.harness = HarnessStatus::Restarting;
            self.notice(
                NoticeLevel::Warning,
                codes::HARNESS_RESTARTED,
                &format!("The harness exited ({how}) and is being restarted on the same session"),
            );
            self.restart_at = Some(now + self.timing.restart_delay);
        }
    }

    // ---- Approvals ----------------------------------------------------

    fn on_ui_request(&mut self, r: &Value) {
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
        if let Some(pi) = &self.pi {
            let mut body = json!({"type": "extension_ui_response", "id": id});
            if let (Some(body), Some(answer)) = (body.as_object_mut(), answer.as_object()) {
                body.extend(answer.clone());
            }
            pi.write(&body);
        }
    }

    fn request_approval(&mut self, request: ApprovalRequest, waiter: Waiter) {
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

    fn on_resolved(&mut self, resolution: &ApprovalResolution) {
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

    fn answer_waiter(&self, waiter: Waiter, decision: &ApprovalDecision) {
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
    fn cancel_approvals(&mut self) {
        let mut cancels = Vec::new();
        for approval in &mut self.approvals {
            let waiter = std::mem::replace(&mut approval.waiter, Waiter::Gone);
            match waiter {
                Waiter::Pi(id) => {
                    if let Some(pi) = &self.pi {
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

    // ---- Requests to the control plane ---------------------------------

    fn new_key(&mut self, what: &str) -> String {
        self.next_key += 1;
        format!("{what}-{}-{}", self.boot_id.simple(), self.next_key)
    }

    fn add_request(&mut self, key: String, call: DaemonCall, purpose: Purpose) {
        let deadline = Instant::now() + self.timing.request_timeout;
        self.add_request_until(key, call, purpose, deadline);
    }

    /// Sends a request now if the link is up, and again after every
    /// reconnect with the same key, until it is answered or `deadline`.
    fn add_request_until(&mut self, key: String, call: DaemonCall, purpose: Purpose, deadline: Instant) {
        self.requests.push(PendingRequest {
            key,
            call,
            id: None,
            deadline,
            purpose,
        });
        let i = self.requests.len() - 1;
        self.send_request(i);
    }

    fn send_request(&mut self, i: usize) {
        if !self.link_ready {
            return;
        }
        let id = self.next_req_id;
        self.next_req_id += 1;
        let request = &mut self.requests[i];
        request.id = Some(id);
        let msg = DaemonToControl::Req(DaemonRequest {
            id,
            key: request.key.clone(),
            call: request.call.clone(),
        });
        self.send(msg);
    }

    fn on_response(&mut self, res: Response) {
        let Some(i) = self.requests.iter().position(|r| r.id == Some(res.id)) else {
            tracing::debug!(id = res.id, "a response to no pending request");
            return;
        };
        let request = self.requests.remove(i);
        let outcome: Result<Value, ErrorInfo> = if res.ok {
            Ok(res.result.clone().unwrap_or(Value::Null))
        } else {
            Err(res
                .error
                .clone()
                .unwrap_or_else(|| ErrorInfo::new(codes::INTERNAL, "no error given")))
        };
        self.finish_request(request, outcome);
    }

    fn finish_request(&mut self, request: PendingRequest, outcome: Result<Value, ErrorInfo>) {
        match request.purpose {
            Purpose::PrOpen(reply) => {
                let result = outcome.and_then(|v| {
                    serde_json::from_value::<PrOpenResult>(v)
                        .map(|r| json!({"url": r.url, "number": r.number}))
                        .map_err(|e| {
                            ErrorInfo::new(codes::INTERNAL, format!("a malformed pr.open result: {e}"))
                        })
                });
                let _ = reply.send(result);
            }
            Purpose::Approval => {
                let Some(i) = self.approvals.iter().position(|a| a.key == request.key) else {
                    return;
                };
                let id = outcome.and_then(|v| {
                    serde_json::from_value::<ApprovalRequestResult>(v)
                        .map(|r| r.approval_id)
                        .map_err(|e| ErrorInfo::new(codes::INTERNAL, e.to_string()))
                });
                match id {
                    Ok(id) if matches!(self.approvals[i].waiter, Waiter::Gone) => {
                        self.approvals.remove(i);
                        let key = self.new_key("cancel");
                        self.add_request(
                            key,
                            DaemonCall::ApprovalCancel(ApprovalCancel { approval_id: id }),
                            Purpose::Cancel,
                        );
                    }
                    Ok(id) => self.approvals[i].approval_id = Some(id),
                    Err(e) => {
                        tracing::warn!(code = %e.code, "approval.request failed");
                        let approval = self.approvals.remove(i);
                        self.answer_waiter(approval.waiter, &ApprovalDecision::Cancelled);
                    }
                }
            }
            Purpose::Cancel => {}
            Purpose::Capsule(reply) | Purpose::Tool(reply) => {
                let _ = reply.send(outcome);
            }
            Purpose::Secrets => self.on_secrets(outcome),
            Purpose::ClaudePlanGet => self.on_plan_answer(outcome),
            Purpose::ClaudePlanReport => {
                if let Err(e) = outcome {
                    tracing::warn!(code = %e.code, "claude_plan.report failed");
                }
            }
            Purpose::ThreadStart(reply) => {
                let result = outcome.and_then(|v| {
                    serde_json::from_value::<nanode_proto::daemon::ThreadStartResult>(v)
                        .map(|r| r.thread_id)
                        .map_err(|e| {
                            ErrorInfo::new(codes::INTERNAL, format!("a malformed thread.start result: {e}"))
                        })
                });
                let _ = reply.send(result.map(|id| json!({"thread_id": id})));
            }
        }
    }

    // ---- Secrets (phase 6) ---------------------------------------------

    /// Asks `secrets.list` (after a `welcome`, or on `secrets.changed`
    /// when `changed`) unless the answer to one already out will do.
    fn ask_secrets(&mut self, changed: bool) {
        let send = if changed {
            self.secrets_asking.on_change()
        } else {
            self.secrets_asking.on_connect()
        };
        if send {
            let key = self.new_key("secrets");
            self.add_request(
                key,
                DaemonCall::SecretsList(nanode_proto::Empty {}),
                Purpose::Secrets,
            );
        }
    }

    /// The answer to `secrets.list`: the scrub list grows at once, the
    /// environment function answers the new values, and the harness gets
    /// them at its next start. On a failure the secrets held are kept.
    fn on_secrets(&mut self, outcome: Result<Value, ErrorInfo>) {
        match secrets::read_answer(outcome) {
            secrets::Answer::List(list) => {
                self.redactor
                    .add_secrets(list.secrets.iter().map(|s| (s.name.as_str(), s.value.expose())));
                let count = list.secrets.len();
                let left_out = self.secrets.set(list);
                if !left_out.is_empty() {
                    tracing::warn!(names = ?left_out, "secrets left out of the environment");
                }
                tracing::info!(count, "secrets received");
                self.secrets_asking.failure_said = false;
            }
            secrets::Answer::Failed(why) => {
                tracing::warn!(%why, "secrets.list failed");
                if !std::mem::replace(&mut self.secrets_asking.failure_said, true) {
                    let message = format!(
                        "The user's secrets could not be fetched ({why}). The agent runs without the ones it \
                         does not have yet; they are asked for again at the next reconnect or change."
                    );
                    self.notice(NoticeLevel::Warning, codes::UNAVAILABLE, &message);
                }
            }
        }
        if self.secrets_asking.on_answer() {
            self.ask_secrets(true);
        }
        if std::mem::take(&mut self.pi_waits_for_secrets) {
            self.start_pi();
        }
    }

    // ---- The local socket ---------------------------------------------

    fn on_local(&mut self, incoming: socket::Incoming) {
        let socket::Incoming { request, reply } = incoming;
        match request.method.as_str() {
            "git.credential" => {
                let _ = reply.send(Ok(self.git_credential(&request.params)));
            }
            "approval.request" => match serde_json::from_value::<ApprovalRequest>(request.params) {
                Ok(_) if self.turn.is_none() => {
                    let _ = reply.send(Err(ErrorInfo::new(codes::INVALID_REQUEST, "no run is open")));
                }
                Ok(params) => self.request_approval(params, Waiter::Socket(reply)),
                Err(e) => {
                    let _ = reply.send(Err(ErrorInfo::new(codes::INVALID_REQUEST, e.to_string())));
                }
            },
            "pr.open" => self.prepare_pr(request.params, reply),
            "bash.check" => self.check_bash(request.params, reply),
            "record_setup_step" => {
                let _ = reply.send(self.record_setup_step(&request.params));
            }
            "notes.take" => self.take_notes(&request.params, reply),
            // The socket checked it names the main agent's running
            // `start_thread` call.
            "thread.start" => self.start_thread(&request.params, reply),
            method if crate::tools::serves(method) => {
                // A browser step or a recording takes seconds: off the loop.
                let tools = self.tools.clone();
                tokio::spawn(async move {
                    let answer = tools.call(&request.method, &request.params).await;
                    let _ = reply.send(answer);
                });
            }
            other => {
                let _ = reply.send(Err(ErrorInfo::new(
                    codes::UNKNOWN_METHOD,
                    format!("unknown method {other}"),
                )));
            }
        }
    }

    /// `notes.take` (`at`: `tool` or `start`, `record?`): what the agent is
    /// to be told with a tool's result, or at the start of a run. The notes
    /// of a recording (`record?`, for a tool that is not the daemon's) and
    /// the background tasks' notices, in one answer: `text`, empty for
    /// nothing.
    fn take_notes(&mut self, params: &Value, reply: oneshot::Sender<LocalReply>) {
        let at_start = params["at"].as_str() == Some("start");
        let record = !at_start && params["record"].as_bool().unwrap_or(true);
        let tools = self.tools.clone();
        let tasks = self.tasks.clone();
        tokio::spawn(async move {
            let mut parts = Vec::new();
            if record
                && let Ok(note) = tools.call("record.note", &json!({})).await
                && let Some(text) = note["text"].as_str().filter(|t| !t.is_empty())
            {
                parts.push(format!("Note: {text}"));
            }
            let notices = tasks.take_notes(at_start);
            if !notices.is_empty() {
                parts.push(notices);
            }
            let _ = reply.send(Ok(json!({"text": parts.join("\n\n")})));
        });
    }

    /// The git token for the git proxy's host; nothing for any other.
    fn git_credential(&self, params: &Value) -> Value {
        let (Some(config), Some(token)) = (&self.config, &self.git_token) else {
            return json!({});
        };
        let Ok(proxy) = Url::parse(&config.git_proxy_url) else {
            return json!({});
        };
        let host = match (proxy.host_str(), proxy.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            _ => return json!({}),
        };
        if params["protocol"].as_str() != Some(proxy.scheme())
            || params["host"].as_str() != Some(host.as_str())
        {
            return json!({});
        }
        let until = self.git_token_until.unwrap_or_else(Utc::now);
        json!({
            "username": GIT_USERNAME,
            "password": token.expose(),
            "expires_at": nanode_proto::time::format_ts(&until),
            "expires_at_unix": until.timestamp(),
        })
    }

    fn repo_dir(&self) -> Option<PathBuf> {
        let repo = self.config.as_ref()?.repo.as_ref()?;
        Some(gitsetup::repo_dir(&self.settings.workspace, repo))
    }

    fn git_context(&self) -> GitContext {
        let mut env = self.base_env();
        env.extend(gitsetup::git_env(&self.settings.git_config()));
        GitContext {
            runner: self.runner.clone(),
            env,
        }
    }

    fn prepare_pr(&mut self, params: Value, reply: oneshot::Sender<LocalReply>) {
        let (Some(repo), Some(dir)) = (self.config.as_ref().and_then(|c| c.repo.clone()), self.repo_dir())
        else {
            let _ = reply.send(Err(ErrorInfo::new(
                codes::REPO_NOT_ATTACHED,
                "this thread has no repository",
            )));
            return;
        };
        let text = |name: &str| params[name].as_str().map(str::to_owned);
        let (Some(title), body) = (text("title"), text("body").unwrap_or_default()) else {
            let _ = reply.send(Err(ErrorInfo::new(codes::INVALID_REQUEST, "title is required")));
            return;
        };
        let head = text("head").filter(|h| !h.is_empty());
        let base = text("base")
            .filter(|b| !b.is_empty())
            .or_else(|| repo.base_branch.clone());
        let draft = params["draft"].as_bool();
        let git = self.git_context();
        let internal = self.internal_tx.clone();
        tokio::spawn(async move {
            let head = match head {
                Some(head) => head,
                None => match git.output(&dir, &["symbolic-ref", "--short", "HEAD"]).await {
                    Ok(branch) => branch,
                    Err(e) => {
                        let _ = reply.send(Err(ErrorInfo::new(
                            codes::INVALID_REQUEST,
                            format!("no head branch given and none checked out: {e}"),
                        )));
                        return;
                    }
                },
            };
            let base = match base {
                Some(base) => base,
                None => default_branch(&git, &dir)
                    .await
                    .unwrap_or_else(|| "main".to_owned()),
            };
            let call = PrOpen {
                repo: repo.full_name(),
                head,
                base,
                title,
                body,
                draft,
            };
            let _ = internal.send(Internal::PrReady { call, reply });
        });
    }

    /// The extension's `tool_call` hook: does this shell command push a tag
    /// (which the git proxy refuses), or push to the default branch without
    /// an approved `push_default_branch` approval for exactly that update?
    /// An approval that lets a push through here is used up.
    fn check_bash(&mut self, params: Value, reply: oneshot::Sender<LocalReply>) {
        let command = params["command"].as_str().unwrap_or("").to_owned();
        let targets = gitsetup::push_targets(&command);
        let (Some(repo), Some(dir)) = (self.config.as_ref().and_then(|c| c.repo.clone()), self.repo_dir())
        else {
            let _ = reply.send(Ok(json!({"block": false})));
            return;
        };
        if targets.is_empty() {
            let _ = reply.send(Ok(json!({"block": false})));
            return;
        }
        let approved = self.approved_pushes.clone();
        let git = self.git_context();
        let internal = self.internal_tx.clone();
        tokio::spawn(async move {
            let answer = check_pushes(&git, &dir, &repo, targets, approved).await;
            let reply_value = match answer {
                Ok(used) => {
                    if !used.is_empty() {
                        let _ = internal.send(Internal::PushApprovalsUsed(used));
                    }
                    json!({"block": false})
                }
                Err(reason) => json!({"block": true, "reason": reason}),
            };
            let _ = reply.send(Ok(reply_value));
        });
    }

    /// A background task started or ended: its event, in the open turn when
    /// there is one, else in none (it is not the turn's work alone).
    /// `status` follows from the run loop, which sees the change.
    fn on_task_report(&mut self, report: crate::tasks::Report) {
        let data = match report {
            crate::tasks::Report::Started(started) => EventData::TaskStarted(started),
            crate::tasks::Report::Ended(ended) => EventData::TaskEnded(ended),
        };
        let turn = self.visible_turn();
        self.emit(turn, data);
        self.record_running_tasks();
    }

    /// Keeps the running background tasks in `state.json`, and so in the
    /// capsule, as `task.started` carried them (scrubbed of secrets).
    fn record_running_tasks(&mut self) {
        let running: Vec<nanode_proto::capsule::RunningTask> = self
            .tasks
            .list()
            .into_iter()
            .filter(|t| t.state == nanode_proto::TaskState::Running)
            .map(|t| nanode_proto::capsule::RunningTask {
                title: self.redactor.text(&t.title),
                command: self.redactor.text(&t.command),
                task_id: t.task_id,
                notify: t.notify,
                started_at: t.started_at,
            })
            .collect();
        if let Err(e) = self.mark.set_running_tasks(running) {
            tracing::error!(error = %e, "cannot write state.json");
        }
    }

    /// The tasks `state.json` lists as running that the registry does not
    /// know (it came with a restored capsule, from another machine) are
    /// reported lost, as a task an earlier daemon left running is.
    fn adopt_gone_tasks(&mut self) {
        let recorded = self.mark.running_tasks().to_vec();
        if !recorded.is_empty() {
            self.tasks.adopt_gone(&recorded);
        }
        self.record_running_tasks();
    }

    /// A subagent's report: its tool calls as items of the open turn with
    /// `agent_id`, its end, its activity. Reports of a turn that is no
    /// longer open are dropped (its items were closed with it).
    fn on_agent_report(&mut self, report: crate::agents::Report) {
        use crate::agents::Report;
        let open = self.turn.as_ref().map(|t| t.id);
        match report {
            Report::Activity => self.last_activity = Utc::now(),
            Report::Tool {
                turn,
                agent_id,
                record,
            } if Some(turn) == open => self.on_child_tool(agent_id, &record),
            Report::Ended { turn, agent_id } if Some(turn) == open => self.end_child(&agent_id),
            Report::Tool { .. } | Report::Ended { .. } => {}
        }
    }

    /// A tool record of the open turn's subagent `agent_id` (the item id of
    /// the call that started it): its items. Dropped once that call ended.
    fn on_child_tool(&mut self, agent_id: String, record: &Value) {
        if self.turn.is_none() || self.ended_children.contains(&agent_id) {
            return;
        }
        let items = self
            .child_items
            .entry(agent_id.clone())
            .or_insert_with(|| Items::for_agent(&agent_id));
        let outs = match record.get("type").and_then(Value::as_str) {
            Some("tool_execution_start") => items.tool_start(record, &self.redactor),
            Some("tool_execution_update") => items.tool_update(record, &self.redactor),
            Some("tool_execution_end") => items.tool_end(record, &self.redactor),
            _ => Vec::new(),
        };
        self.emit_outs(outs);
    }

    /// A subagent's call ended, or the child did: its items still open are
    /// closed, and nothing more of it is shown.
    fn end_child(&mut self, agent_id: &str) {
        self.ended_children.insert(agent_id.to_owned());
        if let Some(mut items) = self.child_items.remove(agent_id) {
            let outs = items.close_all(&self.redactor);
            self.emit_outs(outs);
        }
    }

    /// What the turn's subagents used, read so far, counted in its usage
    /// as it closes (not when each child's end is reported, which can come
    /// after an aborted turn closed).
    fn add_children_usage(&self, turn: &mut Turn) {
        let used = self.agents.take_usage(turn.id);
        turn.usage.input_tokens += used.input_tokens;
        turn.usage.output_tokens += used.output_tokens;
        turn.usage.cache_read_tokens += used.cache_read_tokens;
        turn.usage.cache_write_tokens += used.cache_write_tokens;
        turn.usage.model_calls += used.model_calls;
    }

    /// The run is over (it ended, or its harness exited): no tool call of
    /// the main agent runs, its subagents are ended, and their items still
    /// open are closed.
    fn end_children(&mut self, why: &str) {
        self.calls.clear();
        self.agents.turn_ended();
        if !self.child_items.is_empty() {
            tracing::info!(
                why,
                children = self.child_items.len(),
                "closing subagents' open items"
            );
        }
        for (_, mut items) in std::mem::take(&mut self.child_items) {
            let outs = items.close_all(&self.redactor);
            self.emit_outs(outs);
        }
    }

    /// `thread.start` (`title`, `prompt`, `base_branch?`, `item_id`): asks
    /// the control plane for a new thread (daemon-protocol.md, Starting a
    /// thread) and answers with its id, or with the control plane's
    /// refusal, so that the agent sees why.
    fn start_thread(&mut self, params: &Value, reply: oneshot::Sender<LocalReply>) {
        let invalid = |m: String| Err(ErrorInfo::new(codes::INVALID_REQUEST, m));
        let text = |name: &str| params.get(name).and_then(Value::as_str).map(str::to_owned);
        let title = text("title").unwrap_or_default();
        let prompt = text("prompt").unwrap_or_default();
        let base_branch = text("base_branch").filter(|b| !b.trim().is_empty());
        let item_id = text("item_id").unwrap_or_default();
        let answer = if self.turn.is_none() {
            invalid("no turn is open".to_owned())
        } else if prompt.trim().is_empty() {
            invalid("prompt is empty: say what the new thread is to do".to_owned())
        } else if prompt.len() > crate::agents::MAX_PROMPT {
            invalid(format!(
                "prompt is {} bytes, more than the {} KiB a thread's first message takes",
                prompt.len(),
                crate::agents::MAX_PROMPT / 1024
            ))
        } else {
            Ok(())
        };
        if let Err(e) = answer {
            let _ = reply.send(Err(e));
            return;
        }
        tracing::info!(item_id = %item_id, "the agent starts a thread");
        let key = self.new_key("thread");
        self.add_request(
            key,
            DaemonCall::ThreadStart(nanode_proto::daemon::ThreadStart {
                title: nanode_proto::text::cut_to_chars(title.trim(), 200).to_owned(),
                prompt,
                base_branch,
                item_id: Some(crate::items::item_id(&item_id)),
            }),
            Purpose::ThreadStart(reply),
        );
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

    // ---- Capsules ------------------------------------------------------

    /// Whether the workspace may have changed since the last capsule.
    fn dirty(&self) -> bool {
        self.turn.is_some() || self.changes != self.captured
    }

    /// What the capsule writer and restorer work with, once the thread is
    /// known.
    fn capsule_ctx(&self) -> Option<capsule::Ctx> {
        let thread_id = self.thread_id?;
        let config = self.config.as_ref()?;
        let (file_cap, total_cap) = capsule::caps(&config.limits);
        let (blob_cap, capsule_cap) = capsule::quota_caps(&config.limits);
        let mut env = self.base_env();
        env.extend(gitsetup::git_env(&self.settings.git_config()));
        let claude = config.harness == nanode_proto::Harness::ClaudeCode;
        Some(capsule::Ctx {
            home: self.settings.home.clone(),
            workspace: self.settings.workspace.clone(),
            sessions_dir: if claude {
                self.claude_config_dir().join("projects")
            } else {
                self.settings.pi_sessions_dir()
            },
            harness: config.harness.clone(),
            notes: self.settings.notes(),
            git: capsule::git::Git {
                runner: self.runner.clone(),
                env,
                exe: self.settings.exe.clone(),
                limit: capsule::git::COMMAND_LIMIT,
            },
            thread_id,
            harness_version: if claude {
                harness::version(&self.settings.claude_bin)
            } else {
                self.harness_version.clone()
            },
            redactor: self.redactor.clone(),
            file_cap,
            total_cap,
            blob_cap,
            capsule_cap,
            thread_repo: config.repo.as_ref().map(|r| capsule::ThreadRepo {
                path: gitsetup::repo_dir(Path::new(""), r)
                    .to_string_lossy()
                    .into_owned(),
                base_branch: r.base_branch.clone(),
                remote: gitsetup::remote_url(r),
            }),
            base_dir: PathBuf::from(capsule::recipe::BASE_DIR),
        })
    }

    /// The answer to `capsule.write` request `id` when no capsule can be
    /// written now.
    fn refuse_write(&self, id: u64) -> Option<Response> {
        (self.restore_failed || self.shutdown_requested).then(|| {
            Response::failure(
                id,
                ErrorInfo::new(codes::INTERNAL, "no capsule can be written now"),
            )
        })
    }

    /// Asks for a capsule write; `request` is a `capsule.write` to answer
    /// when it ends, `repair` one that must not be skipped.
    fn ask_write(&mut self, request: Option<u64>, repair: bool) {
        self.capsules.ask(request.map(|id| (self.conn_gen, id)), repair);
        self.maybe_write();
    }

    /// Starts the next write when one is asked for, none runs, and the
    /// workspace is ready (set-up and any restore are over).
    fn maybe_write(&mut self) {
        if !self.setup_done || self.restoring || self.restore_failed || self.shutdown_requested {
            return;
        }
        let Some(ctx) = self.capsule_ctx() else {
            return;
        };
        let Some(repair) = self.capsules.next() else {
            return;
        };
        let last = self.capsule_last.take().unwrap_or_default();
        let marks = capsule::Marks {
            at_seq: self.acked_seq,
            last_input_seq: self.mark.mark(),
            consumed_input_seqs: self.mark.consumed_above(),
            steps: self.mark.setup_steps().to_vec(),
            running_tasks: self.mark.running_tasks().to_vec(),
        };
        self.write_from = self.changes;
        self.last_capsule_at = Instant::now();
        let caller = capsule::Caller {
            tx: self.capsule_calls.clone(),
        };
        let client = self.http.clone();
        let internal = self.internal_tx.clone();
        tracing::info!(repair, "writing a capsule");
        tokio::spawn(async move {
            let (result, last) = capsule::write(&ctx, &marks, last, repair, &caller, &client).await;
            let _ = internal.send(Internal::CapsuleWritten { result, last });
        });
    }

    fn on_capsule_written(&mut self, result: Result<capsule::Written, String>, last: capsule::Last) {
        self.capsule_last = Some(last);
        let waiters = self.capsules.finished();
        let answer = match &result {
            Ok(capsule::Written::Committed { n, uploaded }) => {
                tracing::info!(n, uploaded, "capsule written");
                self.captured = self.write_from;
                Ok(CapsuleWriteResult {
                    capsule_n: *n,
                    skipped: false,
                })
            }
            Ok(capsule::Written::Skipped { n }) => {
                tracing::info!(n, "nothing changed since the last capsule");
                self.captured = self.write_from;
                Ok(CapsuleWriteResult {
                    capsule_n: n.unwrap_or(0),
                    skipped: true,
                })
            }
            Err(e) => {
                tracing::warn!(error = %e, "the capsule write failed; the previous capsule stays in force");
                // A pause waiting on it is not answered with a capsule:
                // the desktop is no longer held for it.
                self.desktop.release();
                Err(ErrorInfo::new(
                    codes::INTERNAL,
                    format!(
                        "the capsule was not written: {}",
                        nanode_proto::text::cut_to_chars(e, 1000)
                    ),
                ))
            }
        };
        for (conn, id) in waiters {
            if conn != self.conn_gen {
                continue;
            }
            let res = match &answer {
                Ok(result) => Response::success(id, result).unwrap_or_else(|e| {
                    Response::failure(id, ErrorInfo::new(codes::INTERNAL, e.to_string()))
                }),
                Err(e) => Response::failure(id, e.clone()),
            };
            self.send(DaemonToControl::Res(res));
        }
        if self.shutdown_requested {
            let _ = self.stop.send(true);
            return;
        }
        self.maybe_write();
    }

    /// Set-up restored a capsule (or failed to): the marks, `restore.done`,
    /// the notice, the recipe, the harness (capsule.md, Restoring steps 4
    /// to 6).
    fn on_restored(&mut self, outcome: RestoreOutcome) {
        self.restoring = false;
        let done = match outcome.result {
            Ok(restored) => {
                if let Err(e) = self.mark.restore(
                    outcome.n,
                    outcome.last_input_seq,
                    &outcome.consumed_input_seqs,
                    &outcome.env.installed.steps,
                    &outcome.running_tasks,
                ) {
                    tracing::error!(error = %e, "cannot write state.json");
                }
                // What the capsule's machine ran is gone with it.
                self.adopt_gone_tasks();
                self.capsule_last = Some(capsule::Last {
                    n: Some(outcome.n),
                    ..capsule::Last::default()
                });
                tracing::info!(n = outcome.n, "capsule restored");
                let done = RestoreDone {
                    ok: true,
                    capsule_n: outcome.n,
                    last_input_seq: self.mark.mark(),
                    error: None,
                    warnings: restored.warnings,
                };
                if !restored.secret_files.is_empty() {
                    let message = format!(
                        "These files were left out of the capsule because they may hold secrets, and were not \
                         restored: {}",
                        restored.secret_files.join(", ")
                    );
                    self.notice(NoticeLevel::Warning, codes::FILES_NOT_RESTORED, &message);
                }
                self.run_recipe(&outcome.env, restored.setup_script);
                self.start_pi();
                done
            }
            Err(e) => {
                tracing::error!(error = %e, "the restore failed");
                self.restore_failed = true;
                self.harness_blocked = true;
                self.harness = HarnessStatus::Unavailable;
                RestoreDone {
                    ok: false,
                    capsule_n: outcome.n,
                    last_input_seq: self.mark.mark(),
                    error: Some(ErrorInfo::new(
                        codes::INTERNAL,
                        nanode_proto::text::cut_to_chars(&e, 1000),
                    )),
                    warnings: Vec::new(),
                }
            }
        };
        self.restore_done = Some(done.clone());
        if self.link_ready {
            self.send(DaemonToControl::RestoreDone(done));
        }
    }

    /// The environment recipe, in the background, as the agent user; each
    /// failing step is a `setup_step_failed` notice.
    fn run_recipe(&mut self, env: &EnvPart, setup_script: Option<Vec<u8>>) {
        let (steps, problems) = capsule::recipe::steps(setup_script, &env.installed);
        for problem in problems {
            self.notice(NoticeLevel::Warning, codes::SETUP_STEP_FAILED, &problem);
        }
        if steps.is_empty() {
            return;
        }
        let runner = self.runner.clone();
        let base_env = self.base_env();
        let cwd = self.settings.workspace.clone();
        let internal = self.internal_tx.clone();
        tokio::spawn(async move {
            for step in steps {
                tracing::info!(step = %step.what, "running a recipe step");
                if let Err(e) =
                    capsule::recipe::run_step(&runner, &base_env, &cwd, &step, capsule::recipe::STEP_TIMEOUT)
                        .await
                {
                    let _ = internal.send(Internal::RecipeStepFailed(format!(
                        "The setup step `{}` failed: {e}",
                        nanode_proto::text::cut_to_chars(&step.what, 300)
                    )));
                }
            }
        });
    }

    /// `record_setup_step`: a command for the environment recipe.
    fn record_setup_step(&mut self, params: &Value) -> LocalReply {
        let command = params["command"].as_str().unwrap_or("").trim();
        if command.is_empty() || command.len() > 4096 {
            return Err(ErrorInfo::new(
                codes::INVALID_REQUEST,
                "command must be a non-empty string of at most 4096 bytes",
            ));
        }
        // Steps are kept in `state.json` and the capsule: no secret's value.
        if let Some(name) = self.redactor.find(command) {
            return Err(ErrorInfo::new(
                codes::INVALID_REQUEST,
                format!("the command holds the value of {name}; write ${name} instead"),
            ));
        }
        match self.mark.record_step(command) {
            Ok(Some(added)) => {
                self.changes += 1;
                Ok(json!({ "recorded": true, "new": added }))
            }
            Ok(None) => Err(ErrorInfo::new(
                codes::QUOTA_EXCEEDED,
                format!(
                    "at most {} set-up steps ({} KiB in all) are kept; put several commands in one step",
                    crate::state::MAX_STEPS,
                    crate::state::MAX_STEP_BYTES / 1024
                ),
            )),
            Err(e) => Err(ErrorInfo::new(
                codes::INTERNAL,
                format!("cannot save the step: {e}"),
            )),
        }
    }

    // ---- Time ----------------------------------------------------------

    /// A full outbox aborts the run at once (daemon-protocol.md, Liveness).
    /// Until it has room, Pi's output is not read, so Pi stalls, and no new
    /// input is prompted; the abort reaches Pi when the control plane takes
    /// events again.
    fn check_outbox(&mut self) {
        if !self.outbox.is_full() {
            self.full_aborted = false;
            return;
        }
        if self.full_aborted {
            return;
        }
        self.full_aborted = true;
        let running = self.turn.is_some() || !self.pending_starts.is_empty() || self.prompt_in_flight();
        if !running || self.pi.is_none() {
            return;
        }
        tracing::warn!("the outbox is full; aborting the run");
        if self.run_abort.is_none() {
            self.run_abort = Some(AbortReason::Offline);
        }
        self.end_hold_for_abort();
        self.cancel_approvals();
        self.agents.turn_ended();
        // Written now, beside whatever command is in flight: its response
        // is not read until the outbox has room.
        for cmd in [Cmd::ClearQueue(CancelReason::Offline), Cmd::Abort] {
            if let Some((id, records)) = self.write_cmd(&cmd) {
                self.direct.push((id, cmd));
                self.on_records(records);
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

    /// The firewall's rules went away while the daemon ran and could not be
    /// put back: the agent stops as if they had never been added. The
    /// harness and every terminal end, none starts again, and the owner
    /// gets the notice a firewall that cannot be added gives at start.
    fn on_firewall_lost(&mut self, message: &str) {
        self.harness_blocked = true;
        self.harness = HarnessStatus::Unavailable;
        self.restart_at = None;
        self.terms.refuse(UNSAFE_TO_RUN.to_owned());
        let terms = self.terms.clone();
        tokio::spawn(async move { terms.end_all().await });
        self.tasks.refuse(UNSAFE_TO_RUN.to_owned());
        let tasks = self.tasks.clone();
        tokio::spawn(async move { tasks.end_all().await });
        self.agents.refuse(UNSAFE_TO_RUN.to_owned());
        self.agents.end_all("the machine's firewall went away");
        // Its exit is handled as any other, and it is not restarted.
        if let Some(pi) = self.pi.take() {
            tokio::spawn(pi.stop(Duration::from_secs(1)));
        }
        let message = format!("{message}; the harness is stopped");
        self.notice(NoticeLevel::Error, codes::HARNESS_UNAVAILABLE, &message);
    }

    async fn shut_down(&mut self) {
        self.stopping = true;
        // A run waiting for its tasks lets the harness stop; their notices
        // stay in the registry.
        self.tasks.set_gate(false, false);
        self.cancel_approvals();
        // Before the harness: its `run_subagent` calls then end at once.
        self.agents.shutdown().await;
        if let Some(pi) = self.pi.take() {
            pi.stop(HARNESS_STOP_GRACE).await;
        }
        // All after the harness, so that no tool call or command starts one
        // again; none of the three needs another.
        let screen = async {
            if tokio::time::timeout(TOOLS_STOP_WAIT, self.tools.stop())
                .await
                .is_err()
            {
                tracing::warn!("the screen tools did not stop in time");
            }
            // Nothing starts it again on the way out.
            self.desktop.hold();
            self.desktop.stop("shutdown").await;
        };
        // The tasks' ends are reported by the run loop's caller
        // (`drain_task_reports`).
        tokio::join!(screen, self.terms.shutdown(), self.tasks.shutdown());
    }

    /// The task reports made while the core shut down, as events: the
    /// connection sends what is queued before it closes.
    fn drain_task_reports(&mut self, internal_rx: &mut mpsc::UnboundedReceiver<Internal>) {
        while let Ok(internal) = internal_rx.try_recv() {
            if let Internal::Task(report) = internal {
                self.on_task_report(report);
            }
        }
    }
}

/// The subagents' limits; tests may shorten a child's time.
fn agent_limits(settings: &Settings) -> crate::agents::Limits {
    let mut limits = crate::agents::Limits::default();
    if let Some(ms) = settings.test.agent_timeout_ms {
        limits.timeout = Duration::from_millis(ms);
    }
    limits
}

/// The background tasks' limits; tests may shorten the wait at the end of
/// a run.
fn task_limits(settings: &Settings) -> crate::tasks::Limits {
    let mut limits = crate::tasks::Limits::default();
    if let Some(ms) = settings.test.task_hold_ms {
        limits.hold = Duration::from_millis(ms);
    }
    limits
}

/// `hello.capabilities`: `terminals` always, `desktop` when the desktop
/// can run, and `record` when a recording can be made of it.
fn capabilities(desktop: bool, record: bool) -> Vec<Capability> {
    match (desktop, record) {
        (true, true) => vec![Capability::Terminals, Capability::Desktop, Capability::Record],
        (true, false) => vec![Capability::Terminals, Capability::Desktop],
        (false, _) => vec![Capability::Terminals],
    }
}

/// `HOME` for the agent's processes: the agent user's home, else the
/// daemon's own `HOME` when children do not switch users, else a directory
/// in the daemon's home.
fn agent_home(runner: &Runner, settings: &Settings) -> PathBuf {
    match runner.user() {
        Some(user) => user
            .home
            .clone()
            .unwrap_or_else(|| settings.fallback_agent_home()),
        None => std::env::var("HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map_or_else(|| settings.fallback_agent_home(), PathBuf::from),
    }
}

/// Removes the requests whose deadline has passed, in the order they were
/// made.
fn take_expired(requests: &mut Vec<PendingRequest>, now: Instant) -> Vec<PendingRequest> {
    let (expired, kept) = std::mem::take(requests)
        .into_iter()
        .partition(|r| now >= r.deadline);
    *requests = kept;
    expired
}

/// How the screen tools reach the control plane: through the core, which
/// keys, sends and resends the request like its own until the tool's
/// deadline.
fn tool_requests(internal: mpsc::UnboundedSender<Internal>) -> crate::publish::ControlFn {
    std::sync::Arc::new(move |call, deadline| {
        let (reply, answer) = oneshot::channel();
        let _ = internal.send(Internal::ToolRequest {
            call: Box::new(call),
            deadline,
            reply,
        });
        answer
    })
}

/// The run the screen tools see as open: the turn the core last published
/// ([`Core::publish_turn`]), which is current at the end of every message
/// the core handles and at once when a run ends ([`Core::on_settled`]).
fn open_run(target: watch::Receiver<Target>) -> crate::publish::RunFn {
    std::sync::Arc::new(move || target.borrow().turn_id)
}

/// Waits until the connection has room for more text; for ever without one.
async fn room(link: Option<&Uplink>) {
    match link {
        Some(link) => link.room().await,
        None => std::future::pending().await,
    }
}

/// The text Pi is given: a leading `/` gets a space before it, so Pi does
/// not run it as a command (verified against Pi 1.7.0).
fn prompt_text(text: &str) -> String {
    if text.starts_with('/') {
        format!(" {text}")
    } else {
        text.to_owned()
    }
}

/// The event that carries an input's fate.
fn outcome_event(outcome: &Outcome) -> EventData {
    match outcome {
        Outcome::Consumed { input_seq } => EventData::InputConsumed(InputConsumed {
            input_seq: *input_seq,
        }),
        Outcome::Cancelled { input_seqs, reason } => EventData::InputCancelled(InputCancelled {
            input_seqs: input_seqs.clone(),
            reason: reason.clone(),
        }),
    }
}

fn role(r: &Value) -> &str {
    r.pointer("/message/role").and_then(Value::as_str).unwrap_or("")
}

fn first_line(s: &str) -> String {
    nanode_proto::text::cut_to_chars(s.lines().next().unwrap_or(""), 500).to_owned()
}

/// `turn.completed.error` for a run whose last model call failed, from
/// Pi's `errorMessage`: the codes the model proxy and a ChatGPT plan answer
/// with first, then the HTTP status. Pi's Anthropic errors start with the
/// status (`429 {…}`); its OpenAI ones name it as `… API error (429): …`, or
/// carry no status when the stream failed (`<code>: <message>`).
fn model_error(message: &str) -> ErrorInfo {
    let code = if message.contains(codes::MODEL_ACCOUNT_MISSING) {
        codes::MODEL_ACCOUNT_MISSING
    } else if USAGE_LIMIT_CODES.iter().any(|c| message.contains(c)) {
        codes::USAGE_LIMIT
    } else {
        match error_status(message) {
            Some("401") => codes::PROXY_UNAUTHORIZED,
            Some("402") => codes::BUDGET_EXCEEDED,
            Some("429") => codes::RATE_LIMITED,
            Some("529") => codes::OVERLOADED,
            _ => codes::MODEL_ERROR,
        }
    };
    ErrorInfo::new(code, nanode_proto::text::cut_to_chars(message, 1000))
}

/// The codes OpenAI answers with when a ChatGPT plan's usage limit (or a
/// workspace's limit for the user) is reached.
const USAGE_LIMIT_CODES: [&str; 2] = [
    "subscription_sharing_usage_limit_exceeded",
    "subscription_sharing_workplace_individual_usage_limit_exceeded",
];

/// The HTTP status in one of Pi's error messages: three digits at the
/// start, or in `(NNN):` after the provider's name.
fn error_status(message: &str) -> Option<&str> {
    let three = |s: &str| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(lead) = message.get(..3).filter(|s| three(s))
        && !message[3..].starts_with(|c: char| c.is_ascii_digit())
    {
        return Some(lead);
    }
    let start = message.find(" API error (")? + " API error (".len();
    let status = message.get(start..start + 3)?;
    (three(status) && message[start + 3..].starts_with("):")).then_some(status)
}

/// The branch `origin/HEAD` names (the remote's default branch, recorded
/// by the clone).
async fn default_branch(git: &GitContext, dir: &std::path::Path) -> Option<String> {
    let full = git
        .output(dir, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .await
        .ok()?;
    full.strip_prefix("origin/").map(str::to_owned)
}

/// The code the git proxy refuses a push of anything but a branch with.
const REF_NOT_ALLOWED: &str = "ref_not_allowed";

/// `bash.check` for the pushes of one command: `Ok` with the approvals
/// they use up, or `Err` with the reason to give the agent.
async fn check_pushes(
    git: &GitContext,
    dir: &std::path::Path,
    repo: &nanode_proto::RepoRef,
    targets: Vec<gitsetup::PushTarget>,
    mut approved: Vec<PushApproval>,
) -> Result<Vec<PushApproval>, String> {
    let not_a_branch = |what: &str| {
        format!(
            "{REF_NOT_ALLOWED}: only branches can be pushed; the git proxy refuses {what}. Push your \
             work to a branch."
        )
    };
    let default = default_branch(git, dir)
        .await
        .or_else(|| repo.base_branch.clone())
        .unwrap_or_else(|| "main".to_owned());
    let current = git.output(dir, &["symbolic-ref", "--short", "HEAD"]).await.ok();
    let mut used = Vec::new();
    for target in targets {
        if target.dst.as_deref() == Some(gitsetup::TAGS) {
            return Err(not_a_branch("tags"));
        }
        if let Some(dst) = target.dst.as_deref().filter(|d| d.starts_with("refs/")) {
            return Err(not_a_branch(dst));
        }
        if let Some(src) = target.src.as_deref().filter(|s| !s.starts_with('@'))
            && git
                .output(
                    dir,
                    &["rev-parse", "--verify", "--quiet", &format!("refs/tags/{src}")],
                )
                .await
                .is_ok()
            && git
                .output(
                    dir,
                    &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{src}")],
                )
                .await
                .is_err()
        {
            return Err(not_a_branch(&format!("the tag {src}")));
        }
        let dst = if target.dst.as_deref() == Some("@all") {
            Some(default.clone())
        } else {
            target.dst.clone().or_else(|| current.clone())
        };
        if dst.as_deref() != Some(default.as_str()) {
            continue;
        }
        let src = match target.src.as_deref() {
            None | Some("@all") => "HEAD".to_owned(),
            Some(src) => src.to_owned(),
        };
        let git_ref = format!("refs/heads/{default}");
        let new_sha = git
            .output(dir, &["rev-parse", "--verify", &format!("{src}^{{commit}}")])
            .await
            .ok()
            .map(|s| s.to_ascii_lowercase());
        // Where the branch is on the remote now, as the push will state it.
        let old_sha = git
            .output(dir, &["ls-remote", "origin", &git_ref])
            .await
            .ok()
            .map(|out| {
                out.split_whitespace()
                    .next()
                    .map_or_else(|| ZERO_SHA.to_owned(), str::to_ascii_lowercase)
            });
        let full_name = repo.full_name();
        let found = match (&old_sha, &new_sha) {
            (Some(old), Some(new)) => approved
                .iter()
                .position(|a| push_allowed(a, &full_name, &git_ref, old, new)),
            _ => None,
        };
        let Some(i) = found else {
            let details = json!({
                "repo": full_name,
                "ref": git_ref,
                "old_sha": old_sha.unwrap_or_else(|| format!("<the commit {git_ref} is at on the remote now>")),
                "new_sha": new_sha.unwrap_or_else(|| "<the commit you push>".to_owned()),
            });
            return Err(format!(
                "{}: pushing to {default} needs approval (push_default_branch). Push a branch of your \
                 own and call open_pull_request, or call request_approval with kind \
                 \"push_default_branch\" and details {details} first. old_sha is the commit {git_ref} \
                 is at on the remote now (git ls-remote origin {git_ref}; forty zeros if it does not \
                 exist) and new_sha the commit you push. An approval lets exactly one push through.",
                codes::APPROVAL_REQUIRED
            ));
        };
        used.push(approved.remove(i));
    }
    Ok(used)
}

/// Lays out the directories, writes the agent's git configuration, clones
/// the repository (or restores the capsule `restore` names) and writes Pi's
/// files. Returns Pi's working directory, and the restore's outcome.
/// Problems are reported on `problems` and do not stop the harness.
///
/// Root never acts on a path the agent can change (see `agentfs`):
/// `$NANODE_HOME` and the workspace's parent are root's, so root creates
/// entries there and hands single entries over; what goes into the
/// directories the agent owns is written by the agent user.
async fn setup(
    settings: &Settings,
    runner: &Runner,
    config: &DaemonConfig,
    forwarder: std::net::SocketAddr,
    base_env: Vec<(String, String)>,
    problems: &mpsc::UnboundedSender<Internal>,
    restore: Option<(Restore, capsule::Ctx, reqwest::Client, bool)>,
) -> (PathBuf, Option<RestoreOutcome>) {
    let report = |message: String| {
        tracing::error!(%message, "set-up");
        let _ = problems.send(Internal::SetupProblem(message));
    };
    // The workspace itself only, never what is in it.
    if let Err(e) = std::fs::create_dir_all(&settings.workspace)
        .map_err(anyhow::Error::from)
        .and_then(|()| runner.give(&settings.workspace))
    {
        report(format!("preparing {}: {e:#}", settings.workspace.display()));
    }
    let mut dirs = vec![settings.pi_agent_dir(), settings.pi_sessions_dir()];
    if runner.user().is_some_and(|u| u.home.is_none()) || std::env::var_os("HOME").is_none() {
        dirs.push(settings.fallback_agent_home());
    }
    for dir in &dirs {
        if let Err(e) = agentfs::fresh_dir(runner, dir) {
            report(format!("preparing {}: {e:#}", dir.display()));
        }
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(settings.notes())
    {
        Ok(_) => {
            if let Err(e) = runner.give(&settings.notes()) {
                report(format!("{e:#}"));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => report(format!("creating {}: {e}", settings.notes().display())),
    }
    let helper = gitsetup::helper_command(&settings.exe, &socket::path(&settings.home));
    let git_config = gitsetup::config_text(&config.git_user, &config.git_proxy_url, &helper);
    if let Err(e) = crate::files::write_atomic(&settings.git_config(), git_config.as_bytes(), 0o644)
        .map_err(anyhow::Error::from)
        .and_then(|()| runner.give(&settings.git_config()))
    {
        report(format!("writing the git configuration: {e:#}"));
    }
    let socket_path = socket::path(&settings.home);
    let files = PiFiles {
        agent_dir: &settings.pi_agent_dir(),
        forwarder,
        model: &config.model,
        models: &config.models,
        providers: &config.model_providers,
        socket: &socket_path,
        notes: &settings.notes(),
        agents_dir: &settings.pi_agents_dir(),
    };
    if let Err(e) = agentfs::write_as_agent(runner, &settings.exe, files.files()).await {
        report(format!("writing Pi's configuration: {e:#}"));
    }

    if let Some((restore, ctx, client, clear)) = restore {
        // The repositories come from the capsule, not from a clone. Pi
        // starts in the thread's repository when the capsule had it.
        let repo_dir = config
            .repo
            .as_ref()
            .map(|r| gitsetup::repo_dir(&settings.workspace, r));
        let workspace = settings.workspace.clone();
        let pi_cwd = move || {
            repo_dir
                .clone()
                .filter(|d| d.join(".git").exists())
                .unwrap_or_else(|| workspace.clone())
        };
        let manifest = &restore.manifest;
        tracing::info!(n = ?manifest.n, "restoring a capsule");
        let result = capsule::restore::restore(&ctx, manifest, &restore.blobs, &pi_cwd, &client, clear).await;
        let outcome = RestoreOutcome {
            n: manifest.n.unwrap_or(0),
            last_input_seq: manifest.last_input_seq,
            consumed_input_seqs: manifest.consumed_input_seqs.clone(),
            env: manifest.env.clone(),
            running_tasks: manifest.running_tasks.clone(),
            result,
        };
        return (pi_cwd(), Some(outcome));
    }

    let Some(repo) = &config.repo else {
        return (settings.workspace.clone(), None);
    };
    let mut env = base_env;
    env.extend(gitsetup::git_env(&settings.git_config()));
    let git = GitContext {
        runner: runner.clone(),
        env,
    };
    let cwd = match git.clone_repo(repo, &settings.workspace).await {
        Ok(dir) => {
            tracing::info!(repo = %repo.full_name(), dir = %dir.display(), "repository ready");
            dir
        }
        Err(e) => {
            report(format!(
                "cloning {} failed; the agent starts in an empty workspace: {}",
                repo.full_name(),
                first_line(&e)
            ));
            settings.workspace.clone()
        }
    };
    (cwd, None)
}

/// Whether an abort is over: no run is open or about to open (`running`:
/// a turn, or a prompt answered `started`), no prompt is in flight, and no
/// `abort` is left to write or to be answered.
fn abort_over(
    running: bool,
    in_flight: &Option<(String, Cmd)>,
    queue: &VecDeque<Cmd>,
    direct: &[(String, Cmd)],
) -> bool {
    let busy = matches!(in_flight, Some((_, Cmd::Prompt(_) | Cmd::Abort)));
    let abort_left =
        queue.iter().any(|c| matches!(c, Cmd::Abort)) || direct.iter().any(|(_, c)| matches!(c, Cmd::Abort));
    !running && !busy && !abort_left
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_abort_is_over_once_nothing_runs_and_no_abort_is_left() {
        let none: Option<(String, Cmd)> = None;
        let queue = VecDeque::new();
        // A prompt handled or refused without a run, its abort answered.
        assert!(abort_over(false, &none, &queue, &[]));
        assert!(abort_over(
            false,
            &Some(("1".to_owned(), Cmd::GetState)),
            &queue,
            &[]
        ));
        // A run open or about to open.
        assert!(!abort_over(true, &none, &queue, &[]));
        // The abort still to write, or unanswered.
        let queued: VecDeque<Cmd> = [Cmd::ClearQueue(CancelReason::User), Cmd::Abort].into();
        assert!(!abort_over(false, &none, &queued, &[]));
        assert!(!abort_over(
            false,
            &Some(("2".to_owned(), Cmd::Abort)),
            &queue,
            &[]
        ));
        assert!(!abort_over(false, &none, &queue, &[("3".to_owned(), Cmd::Abort)]));
    }

    #[test]
    fn model_errors_map_by_status() {
        assert_eq!(
            model_error("401 {\"type\":\"error\"}").code,
            codes::PROXY_UNAUTHORIZED.into()
        );
        assert_eq!(model_error("402 budget").code, codes::BUDGET_EXCEEDED.into());
        assert_eq!(model_error("429 slow down").code, codes::RATE_LIMITED.into());
        assert_eq!(model_error("529 {}").code, codes::OVERLOADED.into());
        assert_eq!(model_error("500 {}").code, codes::MODEL_ERROR.into());
        assert_eq!(model_error("Connection error.").code, codes::MODEL_ERROR.into());
        assert_eq!(
            model_error("nanode-openai API error (529): 529 overloaded").code,
            codes::OVERLOADED.into()
        );
        assert_eq!(
            model_error("nanode-openai API error (429): 429 slow").code,
            codes::RATE_LIMITED.into()
        );
        assert_eq!(model_error("4290 x").code, codes::MODEL_ERROR.into());
    }

    #[test]
    fn model_errors_name_a_missing_account_and_a_plan_limit() {
        let missing = "403 {\"type\":\"error\",\"error\":{\"type\":\"permission_error\",\
                       \"code\":\"model_account_missing\",\"message\":\"…\"}}";
        assert_eq!(model_error(missing).code, codes::MODEL_ACCOUNT_MISSING.into());
        let openai = "nanode-openai API error (403): 403 {\"error\":{\"code\":\"model_account_missing\"}}";
        assert_eq!(model_error(openai).code, codes::MODEL_ACCOUNT_MISSING.into());
        let limit = "nanode-openai API error (429): 429 {\"error\":{\"code\":\
                     \"subscription_sharing_usage_limit_exceeded\"}}";
        assert_eq!(model_error(limit).code, codes::USAGE_LIMIT.into());
        let mid_stream = "subscription_sharing_usage_limit_exceeded: You have hit your usage limit.";
        assert_eq!(model_error(mid_stream).code, codes::USAGE_LIMIT.into());
    }

    fn pending(key: &str, purpose: Purpose, deadline: Instant) -> PendingRequest {
        PendingRequest {
            key: key.to_owned(),
            call: DaemonCall::ArtifactCommit(nanode_proto::daemon::ArtifactCommit {
                artifact_id: Uuid::nil(),
            }),
            id: Some(1),
            deadline,
            purpose,
        }
    }

    #[test]
    fn a_tool_request_is_kept_until_the_deadline_its_tool_gave() {
        let now = Instant::now();
        let (tool_tx, mut tool_rx) = oneshot::channel();
        let (capsule_tx, _capsule_rx) = oneshot::channel();
        let mut requests = vec![
            pending("tool-1", Purpose::Tool(tool_tx), now + Duration::from_secs(600)),
            pending(
                "capsule-1",
                Purpose::Capsule(capsule_tx),
                now + Duration::from_secs(60),
            ),
        ];
        let keys = |r: &[PendingRequest]| r.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
        let gone = take_expired(&mut requests, now + Duration::from_secs(61));
        assert_eq!(keys(&gone), ["capsule-1"]);
        assert_eq!(keys(&requests), ["tool-1"]);
        assert!(take_expired(&mut requests, now + Duration::from_secs(599)).is_empty());
        let gone = take_expired(&mut requests, now + Duration::from_secs(600));
        assert_eq!(keys(&gone), ["tool-1"]);
        assert!(requests.is_empty());
        // Dropped, the tool hears there was no answer.
        drop(gone);
        assert!(matches!(
            tool_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }

    #[test]
    fn a_tool_request_carries_the_deadline_its_tool_gave() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let deadline = Instant::now() + Duration::from_secs(600);
        let _answer = tool_requests(tx)(
            DaemonCall::ArtifactCommit(nanode_proto::daemon::ArtifactCommit {
                artifact_id: Uuid::nil(),
            }),
            deadline,
        );
        match rx.try_recv() {
            Ok(Internal::ToolRequest { deadline: got, .. }) => assert_eq!(got, deadline),
            _ => panic!("no tool request"),
        }
    }

    #[test]
    fn a_leading_slash_gets_a_space() {
        assert_eq!(prompt_text("/hello"), " /hello");
        assert_eq!(prompt_text("hello /x"), "hello /x");
    }

    #[test]
    fn hello_says_record_when_the_recorder_can_run() {
        assert_eq!(
            capabilities(true, true),
            [Capability::Terminals, Capability::Desktop, Capability::Record]
        );
        assert_eq!(
            capabilities(true, false),
            [Capability::Terminals, Capability::Desktop]
        );
        assert_eq!(capabilities(false, true), [Capability::Terminals]);
    }

    /// The connection sends what is queued once it sees the stop, and then
    /// closes: the answer to `shutdown` must be queued by then. Checked as
    /// the connection does it, from another thread, many times over.
    #[test]
    fn the_answer_to_shutdown_is_queued_before_the_stop() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let dir = tempfile::tempdir().expect("tmp");
        let settings = Settings::nothing_installed(dir.path());
        let (stop, mut stopped) = watch::channel(false);
        let (target, _target) = watch::channel(Target::default());
        let forwarder = "127.0.0.1:9".parse().expect("address");
        let mcp = rt
            .block_on(crate::mcp::Server::start(dir.path().join("no-socket"), &[]))
            .expect("mcp");
        let (core, _task, _terms) = {
            let _rt = rt.enter();
            start(
                settings,
                Resolution::Same,
                crate::firewall::Report::default(),
                Uuid::new_v4(),
                stop,
                target,
                Servers { forwarder, mcp },
            )
        };
        let welcome: Welcome = serde_json::from_value(json!({
            "protocol": 1,
            "thread_id": Uuid::new_v4(),
            "session_token": "fake-session-token",
            "proxy_token": "fake-proxy-token",
            "git_token": "fake-git-token",
            "acked_event_n": 0,
            "resolved_approvals": [],
            "config": {
                "model": "fake-model",
                "git_user": {"name": "Fake", "email": "fake@example.invalid"},
                "git_proxy_url": "http://127.0.0.1:9/git"
            }
        }))
        .expect("welcome");
        let (link, mut out) = crate::uplink::uplink();
        core.send(Msg::Connected {
            welcome: Box::new(welcome),
            link,
            control_url: Url::parse("ws://127.0.0.1:9/").expect("url"),
            opened_with: "fake-daemon-token".to_owned(),
        })
        .expect("core");
        for id in 1..=300 {
            stopped.borrow_and_update();
            core.send(Msg::Control(Box::new(ControlToDaemon::Req(ControlRequest {
                id,
                call: ControlCall::Shutdown(nanode_proto::daemon::Shutdown {
                    reason: "test".to_owned(),
                }),
            }))))
            .expect("core");
            while !stopped.has_changed().expect("stop") {
                std::hint::spin_loop();
            }
            let mut answered = false;
            while let Some(msg) = out.try_recv() {
                answered |= matches!(msg, DaemonToControl::Res(res) if res.id == id);
            }
            assert!(answered, "shutdown {id}: the stop came before its answer");
        }
        rt.shutdown_background();
    }

    /// Firewall rules that go away while the daemon runs, and cannot be
    /// put back, end the terminals and refuse new ones, with the notice
    /// the daemon gives at start when it cannot add them.
    #[test]
    fn a_firewall_that_goes_away_stops_the_agent() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let dir = tempfile::tempdir().expect("tmp");
        // A stand-in `nft`: the table is gone and cannot be added again.
        // Copied into place by another process, so that no child forked
        // meanwhile holds it open for writing.
        let source = dir.path().join("nft.sh");
        std::fs::write(
            &source,
            "#!/bin/sh\n\
             if [ \"$1\" = -f ]; then cat >/dev/null; echo 'Error: Operation not permitted' >&2; exit 1; fi\n\
             echo 'Error: No such file or directory' >&2; exit 1\n",
        )
        .expect("write");
        let nft = dir.path().join("nft");
        assert!(
            std::process::Command::new("install")
                .arg("-m")
                .arg("755")
                .arg(&source)
                .arg(&nft)
                .status()
                .expect("install")
                .success()
        );
        std::fs::create_dir_all(dir.path().join("home")).expect("home");
        std::fs::create_dir_all(dir.path().join("workspace")).expect("workspace");
        let settings = Settings {
            firewall: Some("metadata".to_owned()),
            ..Settings::nothing_installed(dir.path())
        };
        let firewall = crate::firewall::Report {
            watch: Some(crate::firewall::Watch {
                nft,
                plan: crate::firewall::Plan {
                    metadata: true,
                    closed: None,
                },
                // Long enough for a busy machine to open the terminal first.
                every: Duration::from_secs(2),
            }),
            ..Default::default()
        };
        let (stop, _stopped) = watch::channel(false);
        let (target, _target) = watch::channel(Target::default());
        let forwarder = "127.0.0.1:9".parse().expect("address");
        let mcp = rt
            .block_on(crate::mcp::Server::start(dir.path().join("no-socket"), &[]))
            .expect("mcp");
        let (core, _task, terms) = {
            let _rt = rt.enter();
            start(
                settings,
                Resolution::Same,
                firewall,
                Uuid::new_v4(),
                stop,
                target,
                Servers { forwarder, mcp },
            )
        };
        let welcome: Welcome = serde_json::from_value(json!({
            "protocol": 1,
            "thread_id": Uuid::new_v4(),
            "session_token": "fake-session-token",
            "proxy_token": "fake-proxy-token",
            "git_token": "fake-git-token",
            "acked_event_n": 0,
            "resolved_approvals": [],
            "config": {
                "model": "fake-model",
                "git_user": {"name": "Fake", "email": "fake@example.invalid"},
                "git_proxy_url": "http://127.0.0.1:9/git"
            }
        }))
        .expect("welcome");
        let (link, mut out) = crate::uplink::uplink();
        core.send(Msg::Connected {
            welcome: Box::new(welcome),
            link,
            control_url: Url::parse("ws://127.0.0.1:9/").expect("url"),
            opened_with: "fake-daemon-token".to_owned(),
        })
        .expect("core");

        let open = |id| ControlRequest {
            id,
            call: ControlCall::TermOpen(nanode_proto::daemon::TermOpen {
                terminal_id: None,
                cols: 80,
                rows: 24,
            }),
        };
        let answer = |res: crate::term::LinkOut| match res {
            crate::term::LinkOut::Text(msg) => match *msg {
                DaemonToControl::Res(res) => res,
                other => panic!("not an answer: {other:?}"),
            },
            crate::term::LinkOut::Frame(..) => panic!("a frame, not an answer"),
        };
        rt.block_on(async {
            let mut terminal = terms.connect();
            // A terminal opened while the rules are there.
            terminal.request(open(1));
            loop {
                let got = tokio::time::timeout(Duration::from_secs(10), terminal.recv())
                    .await
                    .expect("an answer in time")
                    .expect("an answer");
                if let crate::term::LinkOut::Text(_) = &got {
                    let res = answer(got);
                    assert!(res.error.is_none(), "{res:?}");
                    break;
                }
            }
            assert_eq!(terms.list().len(), 1);

            // The rules go: the owner is told as at start.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            let notice = loop {
                let msg = tokio::time::timeout_at(deadline, out.recv())
                    .await
                    .expect("the notice in time")
                    .expect("the link");
                if let DaemonToControl::Event(event) = msg {
                    let text = serde_json::to_string(&event).expect("json");
                    if text.contains("is not in place") {
                        break text;
                    }
                }
            };
            assert!(
                notice.contains(codes::HARNESS_UNAVAILABLE)
                    && notice.contains("The firewall that keeps the agent from")
                    && notice.contains("could not be added again")
                    && notice.contains("Operation not permitted"),
                "{notice}"
            );
            // The terminal is ended, and no new one is made.
            while !terms.list().is_empty() {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the terminal is still there"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            terminal.request(open(2));
            loop {
                let got = tokio::time::timeout(Duration::from_secs(10), terminal.recv())
                    .await
                    .expect("an answer in time")
                    .expect("an answer");
                if let crate::term::LinkOut::Text(_) = &got {
                    let res = answer(got);
                    let error = res.error.expect("refused");
                    assert!(error.message.contains("cannot run safely"), "{error:?}");
                    break;
                }
            }
            assert!(terms.list().is_empty());
        });
        rt.shutdown_background();
    }
}
