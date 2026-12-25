//! `nanoded`, the daemon that runs inside every sandbox
//! (`docs/architecture.md`, `docs/contracts/daemon-protocol.md`). It reads and deletes its boot file, scrubs
//! its environment, keeps a single instance per `NANODE_HOME`, dials the
//! control plane and stays connected, and drives Pi for the agent.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

mod agentfs;
mod agents;
mod browser;
mod calls;
mod capsule;
mod claude;
mod conn;
mod core;
mod desktop;
mod files;
mod firewall;
mod forwarder;
mod gitsetup;
mod harness;
mod items;
mod mcp;
mod messages;
mod outbox;
mod piconfig;
mod process;
mod publish;
mod record;
mod redact;
mod screen;
mod secrets;
mod settings;
mod socket;
mod state;
mod sync;
mod tasks;
mod term;
mod tools;
mod uplink;
mod usage;
mod users;
mod workspace;

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use crate::settings::{
    DEFAULT_CLAUDE_BIN, DEFAULT_EXTENSION_DIR, DEFAULT_HOME, DEFAULT_PI_BIN, DEFAULT_WORKSPACE, Settings,
    TestLimits, path_setting,
};

/// Prefix of the variables the daemon removes from its own environment.
const SCRUBBED_PREFIX: &str = "NANODE_";

#[derive(Parser, Debug)]
#[command(
    name = "nanoded",
    version,
    about = "The Nanode sandbox daemon",
    args_conflicts_with_subcommands = true
)]
struct Args {
    /// The boot file the sandbox adapter wrote. Read, then deleted.
    #[arg(long)]
    boot_file: Option<PathBuf>,

    /// The settings below carry `NANODE_*` across the daemon's own re-exec
    /// (which is how it removes them from its environment). Not for
    /// operators.
    #[arg(long, hide = true)]
    home: Option<PathBuf>,
    #[arg(long, hide = true)]
    workspace: Option<PathBuf>,
    #[arg(long, hide = true)]
    pi_bin: Option<PathBuf>,
    #[arg(long, hide = true)]
    claude_bin: Option<PathBuf>,
    #[arg(long, hide = true)]
    extension_dir: Option<PathBuf>,
    #[arg(long, hide = true)]
    agent_user: Option<String>,
    #[arg(long, hide = true)]
    allow_root_agent: bool,
    #[arg(long, hide = true)]
    chromium_bin: Option<PathBuf>,
    #[arg(long, hide = true)]
    firewall: Option<String>,
    #[arg(long, hide = true)]
    firewall_closed_ports: Option<String>,
    #[arg(long, hide = true)]
    test_outbox_max_events: Option<usize>,
    #[arg(long, hide = true)]
    test_offline_abort_ms: Option<u64>,
    #[arg(long, hide = true)]
    test_status_ms: Option<u64>,
    #[arg(long, hide = true)]
    test_term_busy_ms: Option<u64>,
    #[arg(long, hide = true)]
    test_task_hold_ms: Option<u64>,
    #[arg(long, hide = true)]
    test_agent_timeout_ms: Option<u64>,
    #[arg(long, hide = true)]
    test_request_timeout_ms: Option<u64>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Git's credential helper: asks the running daemon over its socket.
    GitCredential {
        /// The daemon's local socket.
        #[arg(long)]
        socket: PathBuf,
        /// `get`, `store` or `erase`.
        action: String,
    },
    /// Writes files into a directory the agent owns, as the agent user: the
    /// daemon runs it so that root never writes there itself.
    #[command(hide = true)]
    WriteFiles,
    /// Reads, packs, unpacks or writes the agent's files for a capsule, as
    /// the agent user: the daemon runs it so that root never touches them.
    #[command(hide = true)]
    AgentOp,
    /// The desktop's web port: serves noVNC and relays RFB over WebSocket
    /// to the VNC server, as the agent user. Serves on the listening socket
    /// it gets as standard input; the VNC password and the path come in
    /// its environment. The daemon runs it.
    #[command(hide = true)]
    DesktopBridge {
        /// The VNC server's loopback port.
        #[arg(long)]
        vnc_port: u16,
        /// noVNC's pages.
        #[arg(long)]
        web: PathBuf,
    },
    /// Adds the firewall rules that refuse the cloud metadata addresses,
    /// and close `NANODE_FIREWALL_CLOSED_PORTS` to the agent user when it is
    /// set, and reads them back, as the daemon does at start. For the
    /// image's checks.
    #[command(hide = true)]
    Firewall,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match &args.command {
        Some(Command::GitCredential { socket, action }) => return git_credential(socket, action),
        Some(Command::WriteFiles) => return agentfs::write_files_command(),
        Some(Command::AgentOp) => return capsule::agentop::agent_op_command(),
        Some(Command::DesktopBridge { vnc_port, web }) => {
            return desktop::bridge_command(*vnc_port, web.clone());
        }
        Some(Command::Firewall) => return firewall::command(),
        None => {}
    }
    let Some(boot_file) = args.boot_file.clone() else {
        eprintln!("nanoded: --boot-file is required");
        return ExitCode::from(2);
    };
    // Before anything is opened: what the daemon's parent left open must
    // not reach the agent's processes.
    close_inherited_fds();
    // Read what is needed from the environment before scrubbing it.
    let settings = Settings {
        home: path_setting(args.home.clone(), "NANODE_HOME", DEFAULT_HOME),
        workspace: path_setting(args.workspace.clone(), "NANODE_WORKSPACE", DEFAULT_WORKSPACE),
        pi_bin: path_setting(args.pi_bin.clone(), "NANODE_PI_BIN", DEFAULT_PI_BIN),
        claude_bin: path_setting(args.claude_bin.clone(), "NANODE_CLAUDE_BIN", DEFAULT_CLAUDE_BIN),
        extension_dir: path_setting(
            args.extension_dir.clone(),
            "NANODE_EXTENSION_DIR",
            DEFAULT_EXTENSION_DIR,
        ),
        agent_user: args
            .agent_user
            .clone()
            .or_else(|| std::env::var("NANODE_AGENT_USER").ok())
            .filter(|u| !u.is_empty()),
        allow_root_agent: args.allow_root_agent
            || std::env::var("NANODE_ALLOW_ROOT_AGENT").is_ok_and(|v| v == "1"),
        exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("nanoded")),
        chromium_bin: args
            .chromium_bin
            .clone()
            .or_else(|| std::env::var_os("NANODE_CHROMIUM_BIN").map(PathBuf::from))
            .filter(|p| !p.as_os_str().is_empty()),
        firewall: args
            .firewall
            .clone()
            .or_else(|| std::env::var("NANODE_FIREWALL").ok())
            .filter(|v| !v.is_empty()),
        firewall_closed_ports: args
            .firewall_closed_ports
            .clone()
            .or_else(|| std::env::var(firewall::CLOSED_PORTS_SETTING).ok())
            .filter(|v| !v.is_empty()),
        test: TestLimits {
            outbox_max_events: args
                .test_outbox_max_events
                .or_else(|| number_setting("NANODE_TEST_OUTBOX_MAX_EVENTS")),
            offline_abort_ms: args
                .test_offline_abort_ms
                .or_else(|| number_setting("NANODE_TEST_OFFLINE_ABORT_MS")),
            status_ms: args
                .test_status_ms
                .or_else(|| number_setting("NANODE_TEST_STATUS_MS")),
            term_busy_ms: args
                .test_term_busy_ms
                .or_else(|| number_setting("NANODE_TEST_TERM_BUSY_MS")),
            task_hold_ms: args
                .test_task_hold_ms
                .or_else(|| number_setting("NANODE_TEST_TASK_HOLD_MS")),
            agent_timeout_ms: args
                .test_agent_timeout_ms
                .or_else(|| number_setting("NANODE_TEST_AGENT_TIMEOUT_MS")),
            request_timeout_ms: args
                .test_request_timeout_ms
                .or_else(|| number_setting("NANODE_TEST_REQUEST_TIMEOUT_MS")),
        },
    };
    init_tracing();

    if let Some(error) = scrub_environment(&boot_file, &settings) {
        // Only reached when the re-exec failed. Children get a fresh
        // environment of their own, so carry on.
        tracing::warn!(%error, "could not scrub NANODE_* from the environment");
    }

    match run(boot_file, settings) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = format!("{e:#}"), "nanoded failed");
            ExitCode::FAILURE
        }
    }
}

fn git_credential(socket: &Path, action: &str) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("nanoded git-credential: {e}");
            return ExitCode::SUCCESS;
        }
    };
    runtime.block_on(socket::git_credential(socket, action))
}

fn run(boot_file: PathBuf, settings: Settings) -> anyhow::Result<()> {
    let home = settings.home.clone();
    files::ensure_run_dir(&home)?;
    // The lock is taken before the boot file is touched, so a second daemon
    // leaves the file to the running one.
    let Some(_lock) = files::try_lock(&home)? else {
        tracing::info!(home = %home.display(), "another nanoded runs with this NANODE_HOME; exiting");
        return Ok(());
    };
    // One crypto provider for TLS; ignore "already installed".
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let users = users::resolve(
        users::is_root(),
        settings.agent_user.as_deref(),
        Path::new(users::AGENT_USER_FILE),
        settings.allow_root_agent,
    );
    if let users::Resolution::Switch(user) = &users {
        tracing::info!(user = %user.name, uid = user.uid, "the agent's processes run as the agent user");
        // The agent user reaches its files and the socket through here.
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o711))
            .with_context(|| format!("setting the mode of {}", home.display()))?;
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the runtime")?;
    runtime.block_on(async move {
        // Before anything of the agent's can run. When the rules are asked
        // for and not in place, the core does not start the harness.
        let firewall = firewall::at_start(
            settings.firewall.as_deref(),
            settings.firewall_closed_ports.as_deref(),
            firewall::Agent::of(&users),
        )
        .await;
        // `stop` asks the daemon to stop; `close` then closes its
        // connection, once the core has stopped and said how.
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let (close_tx, close_rx) = watch::channel(false);
        let mut term = signal(SignalKind::terminate()).context("installing the SIGTERM handler")?;
        let mut int = signal(SignalKind::interrupt()).context("installing the SIGINT handler")?;
        let signalled = stop_tx.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
            tracing::info!("signal received; stopping");
            let _ = signalled.send(true);
        });

        let (target_tx, target_rx) = watch::channel(forwarder::Target::default());
        // The harness reaches the forwarder as the agent's user, so it must
        // not land on a port closed to that user.
        let closed =
            firewall::parse_closed_ports(settings.firewall_closed_ports.as_deref()).unwrap_or_default();
        let forwarder = forwarder::start(target_rx, &closed)
            .await
            .context("starting the forwarder")?;
        tracing::info!(%forwarder, "forwarder listening");
        // Nanode's tools for Claude Code, reached by `claude` as the agent
        // user too.
        let mcp = mcp::Server::start(socket::path(&settings.home), &closed)
            .await
            .context("starting the MCP server")?;

        let boot_id = Uuid::new_v4();
        let (core_tx, core_task, terminals) = core::start(
            settings,
            users,
            firewall,
            boot_id,
            stop_tx,
            target_tx,
            core::Servers { forwarder, mcp },
        );
        let daemon = conn::Daemon::start(
            boot_file,
            home,
            boot_id,
            conn::Timing::default(),
            close_rx,
            core_tx.clone(),
            terminals,
        )
        .await;
        let stop_core = async {
            let (done_tx, done_rx) = oneshot::channel();
            if core_tx.send(core::Msg::Stop(done_tx)).is_ok()
                && tokio::time::timeout(core::STOP_BUDGET, done_rx).await.is_err()
            {
                tracing::warn!("the core did not stop in time");
            }
            let _ = close_tx.send(true);
        };
        let connection = daemon.run();
        tokio::pin!(connection);
        let gone = tokio::select! {
            exit = &mut connection => Some(exit),
            _ = stop_rx.wait_for(|stop| *stop) => None,
        };
        let exit = match gone {
            // Closed for good by the control plane: nobody is left to tell.
            Some(exit) => {
                stop_core.await;
                exit
            }
            // The connection stays open while the core stops, so that what
            // the core says on its way out (how its tasks ended) is sent.
            None => tokio::join!(connection, stop_core).0,
        };
        tracing::info!(?exit, "nanoded exiting");
        drop(core_task);
        Ok(())
    })
}

/// Replaces this process with itself minus every `NANODE_*` variable, with
/// the settings passed as hidden arguments instead. Returns only on
/// failure, or with `None` when there was nothing to scrub. Re-executing is
/// the only way to drop variables without `unsafe` (`std::env::remove_var`
/// is unsafe in edition 2024), and unlike `remove_var` it also clears what
/// `/proc/<pid>/environ` shows.
fn scrub_environment(boot_file: &Path, settings: &Settings) -> Option<String> {
    let has_nanode = std::env::vars_os().any(|(name, _)| is_scrubbed(&name));
    if !has_nanode {
        return None;
    }
    let kept: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| !is_scrubbed(name))
        .collect();
    let mut command = std::process::Command::new(&settings.exe);
    command
        .arg0("nanoded")
        .arg("--boot-file")
        .arg(boot_file)
        .arg("--home")
        .arg(&settings.home)
        .arg("--workspace")
        .arg(&settings.workspace)
        .arg("--pi-bin")
        .arg(&settings.pi_bin)
        .arg("--claude-bin")
        .arg(&settings.claude_bin)
        .arg("--extension-dir")
        .arg(&settings.extension_dir);
    if let Some(user) = &settings.agent_user {
        command.arg("--agent-user").arg(user);
    }
    if settings.allow_root_agent {
        command.arg("--allow-root-agent");
    }
    if let Some(bin) = &settings.chromium_bin {
        command.arg("--chromium-bin").arg(bin);
    }
    if let Some(firewall) = &settings.firewall {
        command.arg("--firewall").arg(firewall);
    }
    if let Some(ports) = &settings.firewall_closed_ports {
        command.arg("--firewall-closed-ports").arg(ports);
    }
    if let Some(n) = settings.test.outbox_max_events {
        command.arg("--test-outbox-max-events").arg(n.to_string());
    }
    if let Some(ms) = settings.test.offline_abort_ms {
        command.arg("--test-offline-abort-ms").arg(ms.to_string());
    }
    if let Some(ms) = settings.test.status_ms {
        command.arg("--test-status-ms").arg(ms.to_string());
    }
    if let Some(ms) = settings.test.term_busy_ms {
        command.arg("--test-term-busy-ms").arg(ms.to_string());
    }
    if let Some(ms) = settings.test.task_hold_ms {
        command.arg("--test-task-hold-ms").arg(ms.to_string());
    }
    if let Some(ms) = settings.test.agent_timeout_ms {
        command.arg("--test-agent-timeout-ms").arg(ms.to_string());
    }
    if let Some(ms) = settings.test.request_timeout_ms {
        command.arg("--test-request-timeout-ms").arg(ms.to_string());
    }
    let error = command.env_clear().envs(kept).exec();
    Some(error.to_string())
}

/// Closes every file descriptor above stderr that this process inherited.
/// Everything the daemon opens itself is close-on-exec (Rust's default), so
/// after this a child gets only the three standard ones. Runs first thing in
/// `main`, while nothing in this process owns a descriptor above 2.
fn close_inherited_fds() {
    let Ok(dir) = std::fs::read_dir("/proc/self/fd") else {
        return;
    };
    let fds: Vec<i32> = dir
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2)
        .collect();
    // The directory's own descriptor is in the list and already closed.
    for fd in fds {
        let _ = nix::unistd::close(fd);
    }
}

/// A number from the environment; `None` when unset or not a number.
fn number_setting<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok()?.parse().ok()
}

fn is_scrubbed(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.starts_with(SCRUBBED_PREFIX))
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        // Every record is scrubbed of the tokens and secrets the core knows.
        .with_writer(redact::LogWriter)
        .with_ansi(false)
        .init();
}
