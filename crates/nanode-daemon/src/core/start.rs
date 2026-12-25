//! The core's start: everything it owns is made, what an earlier daemon left
//! behind is ended or reported, and the queues that reach it are tied to the
//! parts that fill them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use chrono::Utc;
use nanode_proto::codes;
use nanode_proto::daemon::HarnessStatus;
use nanode_proto::events::NoticeLevel;
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use super::launch::agent_home;
use super::stop::UNSAFE_TO_RUN;
use super::{Core, Inbox, Internal, Msg, Timing, claude_code};
use crate::capsule::schedule::Schedule;
use crate::forwarder::Target;
use crate::items::Items;
use crate::outbox::Outbox;
use crate::redact::Redactor;
use crate::secrets::{Asking, Secrets};
use crate::settings::Settings;
use crate::state::InputMark;
use crate::users::{Resolution, Runner};
use crate::{capsule, gitsetup, harness, socket};

/// Records from Pi waiting for the core. Bounded, so that Pi stalls on its
/// output while the core does not read it (the outbox is full).
const PI_OUTPUT_QUEUE: usize = 64;

/// The loopback servers the harness reaches, started before the core.
pub struct Servers {
    /// The forwarder to the model proxy (`forwarder.rs`).
    pub forwarder: std::net::SocketAddr,
    /// Nanode's tools for Claude Code (`mcp.rs`).
    pub mcp: crate::mcp::Server,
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
pub(super) fn assemble(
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
    let services = socket::Services {
        core: core.local_tx.clone(),
        terms: core.terms.clone(),
        tasks: core.tasks.clone(),
        agents: core.agents.clone(),
        calls: core.calls.clone(),
    };
    if let Err(e) = socket::serve(&core.settings.home, &core.runner, services) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use nanode_proto::daemon::DaemonCall;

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
}
