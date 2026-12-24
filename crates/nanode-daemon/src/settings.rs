//! The daemon's settings, read from the environment before it scrubs it
//! (`docs/specs/p1-daemon.md`, Layout and configuration).

use std::path::{Path, PathBuf};

/// Where the daemon keeps its state when `NANODE_HOME` is not set.
pub const DEFAULT_HOME: &str = "/var/lib/nanode";
/// The workspace when `NANODE_WORKSPACE` is not set.
pub const DEFAULT_WORKSPACE: &str = "/workspace";
/// Pi's binary when `NANODE_PI_BIN` is not set.
pub const DEFAULT_PI_BIN: &str = "/opt/nanode/pi/node_modules/.bin/pi";
/// Claude Code's binary when `NANODE_CLAUDE_BIN` is not set (the pinned
/// release the sandbox image installs).
pub const DEFAULT_CLAUDE_BIN: &str = "/opt/nanode/claude/claude";
/// Nanode's extension when `NANODE_EXTENSION_DIR` is not set.
pub const DEFAULT_EXTENSION_DIR: &str = "/opt/nanode/extensions/nanode";

/// Everything the daemon reads from its environment.
#[derive(Clone, Debug)]
pub struct Settings {
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub pi_bin: PathBuf,
    /// `NANODE_CLAUDE_BIN`: Claude Code, for threads whose harness is
    /// `claude_code` (decision 0032).
    pub claude_bin: PathBuf,
    pub extension_dir: PathBuf,
    /// `NANODE_AGENT_USER`.
    pub agent_user: Option<String>,
    /// `NANODE_ALLOW_ROOT_AGENT=1`: a root daemon with no agent user may run
    /// the agent as root (the local development provider sets it).
    pub allow_root_agent: bool,
    /// The daemon's own binary, for the git credential helper.
    pub exe: PathBuf,
    /// `NANODE_CHROMIUM_BIN`: the browser the browser tools start. Unset,
    /// it is looked up on `PATH` when first needed.
    pub chromium_bin: Option<PathBuf>,
    /// `NANODE_FIREWALL`: `metadata` makes the daemon refuse the cloud
    /// metadata addresses before the agent runs (`firewall.rs`).
    pub firewall: Option<String>,
    /// `NANODE_FIREWALL_CLOSED_PORTS`: TCP ports the daemon closes to the
    /// agent's user before the agent runs (`firewall.rs`).
    pub firewall_closed_ports: Option<String>,
    /// Limits that tests shorten; the contract's values otherwise.
    pub test: TestLimits,
}

/// `NANODE_TEST_OUTBOX_MAX_EVENTS`, `NANODE_TEST_OFFLINE_ABORT_MS`,
/// `NANODE_TEST_STATUS_MS`, `NANODE_TEST_TERM_BUSY_MS`,
/// `NANODE_TEST_TASK_HOLD_MS` and `NANODE_TEST_AGENT_TIMEOUT_MS`: for tests
/// only, so that a full outbox, the offline abort, the next `status`, a
/// busy `agent` terminal, the end of a run's wait for its tasks and a
/// subagent's time limit can be reached in seconds. Unset in every real
/// sandbox.
#[derive(Clone, Debug, Default)]
pub struct TestLimits {
    /// The most events the outbox holds (10,000 otherwise).
    pub outbox_max_events: Option<usize>,
    /// How long without the control plane before the run is aborted (90
    /// seconds otherwise).
    pub offline_abort_ms: Option<u64>,
    /// How often `status` is sent at least (30 seconds otherwise).
    pub status_ms: Option<u64>,
    /// How long the agent's command waits for a program the user runs in
    /// the `agent` terminal (10 seconds otherwise).
    pub term_busy_ms: Option<u64>,
    /// How long a run waits at its end for its background tasks (30
    /// minutes otherwise).
    pub task_hold_ms: Option<u64>,
    /// How long a subagent may run (30 minutes otherwise).
    pub agent_timeout_ms: Option<u64>,
    /// How long a request to the control plane waits for its answer (60
    /// seconds otherwise).
    pub request_timeout_ms: Option<u64>,
}

impl Settings {
    /// A daemon under `dir` for a test: no agent user, no firewall, and no
    /// program where one is looked for.
    #[cfg(test)]
    pub fn nothing_installed(dir: &std::path::Path) -> Self {
        Self {
            home: dir.join("home"),
            workspace: dir.join("workspace"),
            pi_bin: dir.join("no-pi"),
            claude_bin: dir.join("no-claude"),
            extension_dir: dir.join("no-extension"),
            agent_user: None,
            allow_root_agent: true,
            exe: dir.join("no-nanoded"),
            chromium_bin: None,
            firewall: None,
            firewall_closed_ports: None,
            test: TestLimits::default(),
        }
    }

    /// Pi's agent directory (`PI_CODING_AGENT_DIR`).
    pub fn pi_agent_dir(&self) -> PathBuf {
        self.home.join("pi-agent")
    }

    /// Pi's session directory (`--session-dir`).
    pub fn pi_sessions_dir(&self) -> PathBuf {
        self.home.join("pi-sessions")
    }

    /// The subagents' sessions (`agents.rs`), never in `pi-sessions/`: the
    /// capsule saves the thread's one session from there.
    pub fn pi_agents_dir(&self) -> PathBuf {
        self.home.join("pi-agents")
    }

    /// The agent's private global git configuration (`GIT_CONFIG_GLOBAL`).
    pub fn git_config(&self) -> PathBuf {
        self.home.join("gitconfig")
    }

    /// The agent's notes file.
    pub fn notes(&self) -> PathBuf {
        self.home.join("notes.md")
    }

    /// `HOME` for the agent's processes when the agent user has no home of
    /// its own.
    pub fn fallback_agent_home(&self) -> PathBuf {
        self.home.join("agent-home")
    }

    /// The extension's entry point.
    pub fn extension_entry(&self) -> PathBuf {
        self.extension_dir.join("index.ts")
    }
}

/// A path setting: the hidden argument (carried across the re-exec), else
/// the variable, else the default.
pub fn path_setting(arg: Option<PathBuf>, var: &str, default: &str) -> PathBuf {
    arg.or_else(|| std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from))
        .unwrap_or_else(|| Path::new(default).to_path_buf())
}
