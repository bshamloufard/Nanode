//! The local provider: each machine is a directory and a process group on
//! this computer (`docs/specs/p0-local-and-check.md`, and "Local" in
//! `docs/contracts/sandbox-provider.md`). There is no isolation whatsoever;
//! it exists for development and tests.
//!
//! A machine is `<root>/<key>/`, holding `meta.json` (key, labels, state,
//! created time, process group id). The provider keeps nothing in memory but
//! its exposed ports (see [`proxy`]), so a second provider value over the
//! same root sees the same machines. The
//! contract's absolute paths are mapped under the machine directory:
//!
//! | Contract path | Here |
//! |---|---|
//! | `/run/nanode/boot.json` | `<dir>/run/nanode/boot.json` |
//! | `NANODE_HOME` (`/var/lib/nanode`) | `<dir>/var/lib/nanode` |
//! | the workspace | `<dir>/workspace` (also the working directory of `exec`) |
//! | the agent user's home | `<dir>/home` (`HOME` of the daemon and of `exec`) |
//!
//! With [`LocalConfig::agent_user`] set (the provider runs as root), the
//! daemon is told to run the agent as that user (`NANODE_AGENT_USER`), and
//! the machine directory and `NANODE_HOME`, with the directories between
//! them, are made passable (0711) so the agent can reach what the daemon
//! hands it there. They stay root's, so the
//! agent can neither list them nor swap their entries. Without one, every
//! machine directory is 0700.
//!
//! A running machine has a process group whose leader is a placeholder
//! process (`sleep`), standing in for the machine's kernel: every `exec`
//! joins that group, and the machine stays up when its daemon exits. A
//! machine whose group has no live process is reported `Stopped`.
//!
//! The daemon puts some of its programs (the agent, the desktop, the
//! browser, the recorder) in process groups of their own, so it does not
//! run in the machine's group: on Linux each daemon is started in a session
//! of its own (with util-linux `setsid`), led by another placeholder
//! (`sh`, which starts the daemon and becomes `sleep`). Every process the
//! daemon starts stays in that session, whatever its group, unless it
//! starts a session of its own (a terminal's shell does: a pseudo-terminal
//! needs one). So the machine's processes are found afresh each time they
//! are signalled: the machine's group and the members of its daemons'
//! sessions, every process below one of them, and the members of every
//! session one of those leads. `pause` (`SIGSTOP`), `resume` (`SIGCONT`),
//! `force_stop` and `destroy` (`SIGKILL`) reach all of them. A session
//! whose daemon has gone, with nothing but its placeholder left, is ended
//! when the next daemon starts.
//!
//! Every operation that changes a machine takes an exclusive `flock` on
//! `<dir>/.lock` first, so concurrent calls from any number of provider
//! values (in one process or several) are serialised per machine.
//!
//! A process group id is remembered across calls, so before the provider
//! signals or trusts one it checks that the group is still the one it
//! started: an id above 1, not the provider's own group, and a leader whose
//! `/proc/<pgid>/stat` names that group and carries the start time recorded
//! in `meta.json` at create. A group that fails the check is treated as
//! dead and is never signalled, so a reused id cannot make the provider
//! signal someone else's processes. A daemon's session is checked the same
//! way (an id above 1, not the provider's own session, a leader that leads
//! it and started when recorded); a process of a trusted session is
//! signalled through its process group, which cannot belong to another
//! session. A process found below one of them is signalled through its
//! group too: a group lies within the session of the process that made it,
//! which is the machine's, or one a process of the machine made.
//!
//! **The run log.** `<root>/.running.log` records, one line per change, when
//! a machine may start running (`up`: written by `create` and `resume`
//! before any of its processes start or continue) and when it has stopped
//! (`down`: written by `pause`, `destroy` and `force_stop` once every
//! process is stopped or dead). Lines are appended in the order the changes
//! happen, so reading them in order never shows fewer machines running than
//! there were; [`most_running`] gives the high-water mark. It exists so a
//! test can check a limit on running machines from the provider's side
//! ([`read_run_log`]). A machine whose processes die by themselves stays
//! `up` in the log until it is destroyed or force-stopped.
//!
//! Known limits: a process that starts a session of its own and whose
//! parent then exits (`setsid` from a process group leader, a program that
//! makes itself a daemon) is no longer below the machine and escapes
//! `pause` and `destroy` (the daemon itself ends such processes of its
//! terminals, by a mark in their environment), as does an `exec` program
//! that leaves the machine's group; if something outside the provider kills a placeholder
//! leader, the rest of its group or session can no longer be told from a
//! stranger, so it is treated as dead and left running; and without
//! `setsid` (or `/proc`) the daemon joins the machine's group as before,
//! and its programs in groups of their own escape. All are acceptable for a
//! development provider only.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::time::Instant;
use url::Url;

use crate::types::{
    BootFile, Capabilities, EXEC_OUTPUT_CAP, ExecOutput, ExecSpec, ExposedPort, Isolation, LiveViewKind,
    PauseKind, ProviderCheckHooks, ProviderError, Rates, ResumeOutcome, SandboxInfo, SandboxProvider,
    SandboxRef, SandboxSpec, SandboxState, SizeClass,
};

/// The provider name in [`SandboxRef::provider`].
pub const PROVIDER: &str = "local";

/// The one size class this provider offers. Nothing is enforced.
pub const SIZE: &str = "local";

/// Where the daemon keeps its single-instance lock, relative to
/// `NANODE_HOME`. The daemon (`crates/nanode-daemon`) uses the same path; the
/// provider tries the lock to learn whether a daemon is running.
pub const DAEMON_LOCK_FILE: &str = "run/nanoded.lock";

/// How long an operation waits for processes to stop, die or appear.
const SETTLE_DEADLINE: Duration = Duration::from_secs(20);
/// How long one stop signal is given before the group is let run and
/// stopped again.
const STOP_ATTEMPT: Duration = Duration::from_millis(500);

/// How long `create` waits for a concurrent `create` of the same key.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

pub use crate::EXEC_TIMEOUT_EXIT_CODE;

/// The run log's file name under the provider's root (see the module
/// documentation). Hidden, so it is never taken for a machine.
pub const RUN_LOG: &str = ".running.log";

/// One line of the run log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunChange {
    /// When it was written.
    pub at: DateTime<Utc>,
    /// The machine's key.
    pub key: String,
    /// `true` (`up`): the machine may run from here on; `false` (`down`):
    /// none of its processes runs any more.
    pub running: bool,
}

/// The run log of the provider over `root`, in the order it was written;
/// empty when no machine was ever made there.
pub fn read_run_log(root: &Path) -> io::Result<Vec<RunChange>> {
    let text = match std::fs::read_to_string(root.join(RUN_LOG)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    text.lines()
        .map(|line| {
            let bad = || io::Error::new(io::ErrorKind::InvalidData, format!("bad run log line {line:?}"));
            let mut parts = line.splitn(3, ' ');
            let (Some(at), Some(change), Some(key)) = (parts.next(), parts.next(), parts.next()) else {
                return Err(bad());
            };
            let at = DateTime::parse_from_rfc3339(at)
                .map_err(|_| bad())?
                .with_timezone(&Utc);
            let running = match change {
                "up" => true,
                "down" => false,
                _ => return Err(bad()),
            };
            Ok(RunChange {
                at,
                key: key.to_owned(),
                running,
            })
        })
        .collect()
}

/// The most machines `log` shows running at once. A repeated `up` or
/// `down` of one machine changes nothing.
pub fn most_running(log: &[RunChange]) -> usize {
    let mut running = std::collections::BTreeSet::new();
    let mut most = 0;
    for change in log {
        if change.running {
            running.insert(change.key.as_str());
        } else {
            running.remove(change.key.as_str());
        }
        most = most.max(running.len());
    }
    most
}

/// Configuration of the local provider.
#[derive(Debug, Clone)]
pub struct LocalConfig {
    /// Directory that holds one sub-directory per machine.
    pub root: PathBuf,
    /// The daemon binary that `start_daemon` runs as
    /// `<daemon_bin> --boot-file <dir>/run/nanode/boot.json`.
    pub daemon_bin: PathBuf,
    /// Names of variables of this process's environment that are passed on
    /// to the daemon and to `exec` (for example `RUST_LOG`). Everything else
    /// is scrubbed except `PATH`, `HOME` and, for the daemon, `NANODE_HOME`.
    pub pass_env: Vec<String>,
    /// Variables given to the daemon and to nothing else, by value (for
    /// example `NANODE_PI_BIN`). They are the daemon's settings, read
    /// before it scrubs its own environment. `NANODE_HOME` and
    /// `NANODE_WORKSPACE` are always set by the provider and cannot be
    /// overridden here.
    pub daemon_env: Vec<(String, String)>,
    /// Fault mode: `pause` kills and removes the machine, so `get` and
    /// `resume` report `NotFound` (the warm-is-lost path).
    pub lose_paused: bool,
    /// An unprivileged user the daemon runs the agent as, given to it as
    /// `NANODE_AGENT_USER` (see the module documentation). Only useful when
    /// the provider, and so the daemon, runs as root.
    pub agent_user: Option<String>,
}

impl LocalConfig {
    /// A configuration with no variables passed on and no fault mode.
    pub fn new(root: impl Into<PathBuf>, daemon_bin: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            daemon_bin: daemon_bin.into(),
            pass_env: Vec::new(),
            daemon_env: Vec::new(),
            lose_paused: false,
            agent_user: None,
        }
    }
}

/// The local provider. See the module documentation.
#[derive(Debug, Clone)]
pub struct LocalProvider {
    config: LocalConfig,
    capabilities: Capabilities,
    proxies: proxy::Proxies,
}

impl LocalProvider {
    /// A provider over `config.root`. Machines already there are visible.
    pub fn new(config: LocalConfig) -> Self {
        let capabilities = Capabilities {
            pause: Some(PauseKind::Memory),
            isolation: Isolation::Process,
            // The desktop's web port, exposed through the proxy, serves the
            // noVNC page.
            live_view_kind: Some(LiveViewKind::NoVncPage),
            blocks_metadata: false,
            sizes: vec![SizeClass {
                name: SIZE.to_owned(),
                vcpus: 1,
                memory_mib: 1024,
                disk_gib: 1,
            }],
            regions: Vec::new(),
            pool: None,
            rates: Rates::default(),
            max_run: None,
            // Only the system's ports: a local machine is a process on
            // this host, for development.
            reserved_ports: Vec::new(),
        };
        Self {
            config,
            capabilities,
            proxies: proxy::Proxies::default(),
        }
    }

    /// The configuration this provider was made with.
    pub fn config(&self) -> &LocalConfig {
        &self.config
    }

    fn machine(&self, sandbox: &SandboxRef) -> Result<Machine, ProviderError> {
        if sandbox.provider != PROVIDER {
            return Err(ProviderError::fatal(format!(
                "sandbox belongs to provider {:?}, not {PROVIDER:?}",
                sandbox.provider
            )));
        }
        validate_name(&sandbox.id)?;
        Ok(Machine::new(self.config.root.join(&sandbox.id)))
    }

    /// Appends a line to the run log: one `write` to a file opened for
    /// appending, so concurrent lines never interleave.
    async fn record_run(&self, key: &str, running: bool) -> Result<(), ProviderError> {
        let line = format!(
            "{} {} {key}\n",
            Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            if running { "up" } else { "down" }
        );
        let path = self.config.root.join(RUN_LOG);
        tokio::task::spawn_blocking(move || {
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&path)?
                .write_all(line.as_bytes())
        })
        .await
        .map_err(|e| ProviderError::fatal(format!("writing the run log: {e}")))?
        .map_err(|e| io_fatal("writing the run log", e))
    }

    fn sandbox_ref(id: &str) -> SandboxRef {
        SandboxRef {
            provider: PROVIDER.to_owned(),
            id: id.to_owned(),
        }
    }

    /// `PATH`, `HOME` and the configured pass-through variables.
    fn base_env(&self, machine: &Machine) -> Vec<(String, std::ffi::OsString)> {
        let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
        let mut env = vec![
            ("PATH".to_owned(), path),
            ("HOME".to_owned(), machine.user_home().into_os_string()),
        ];
        for name in &self.config.pass_env {
            if let Some(value) = std::env::var_os(name) {
                env.push((name.clone(), value));
            }
        }
        env
    }

    /// Starts the placeholder process that leads a new process group and
    /// returns the group id with its leader's start time, for [`Meta`].
    async fn start_group(&self, machine: &Machine) -> Result<(i32, Option<u64>), ProviderError> {
        let mut cmd = Command::new("sleep");
        cmd.arg("2147483647")
            .current_dir(machine.workspace())
            .env_clear()
            .envs(self.base_env(machine))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let child = cmd
            .spawn()
            .map_err(|e| ProviderError::fatal(format!("starting the machine's process group: {e}")))?;
        let pgid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or_else(|| ProviderError::fatal("the machine's first process exited at once"))?;
        // Read while the handle is held: the process is ours (alive or a
        // zombie not yet reaped), so its id cannot have been reused.
        let start = leader_start_time(pgid).await;
        // Dropping the handle leaves the process running; tokio reaps it
        // when it exits.
        drop(child);
        tracing::debug!(machine = %machine.name(), pgid, "machine process group started");
        Ok((pgid, start))
    }

    /// Starts the daemon, in a session of its own where `setsid` exists
    /// (see the module doc), and records that session in `meta` (the caller
    /// writes it). Sessions of earlier daemons with nothing but their
    /// placeholder left are ended and forgotten first.
    async fn spawn_daemon(&self, machine: &Machine, meta: &mut Meta, pgid: i32) -> Result<(), ProviderError> {
        prune_sessions(meta).await;
        let log = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(machine.daemon_log())
            .await
            .map_err(|e| io_fatal("opening daemon.log", e))?
            .into_std()
            .await;
        let log_err = log.try_clone().map_err(|e| io_fatal("opening daemon.log", e))?;
        #[cfg(target_os = "linux")]
        {
            let log_out = log.try_clone().map_err(|e| io_fatal("opening daemon.log", e))?;
            let log_err = log.try_clone().map_err(|e| io_fatal("opening daemon.log", e))?;
            // The child is not a group leader, so `setsid` makes it a
            // session's leader without forking: its id is the session's.
            let mut cmd = Command::new("setsid");
            cmd.arg("sh")
                .arg("-c")
                .arg(SESSION_LEADER)
                .arg(&self.config.daemon_bin)
                .arg("--boot-file")
                .arg(machine.boot_file());
            self.daemon_command(&mut cmd, machine, log_out, log_err);
            match cmd.spawn() {
                Ok(child) => {
                    let sid = child
                        .id()
                        .and_then(|id| i32::try_from(id).ok())
                        .ok_or_else(|| ProviderError::fatal("the daemon's session ended at once"))?;
                    // Read while the handle is held, so the id is not reused.
                    let start = leader_start_time(sid).await;
                    // Until `setsid` has run, the child is in the provider's
                    // own session, out of reach of `pause`.
                    let led = wait_until(SETTLE_DEADLINE, || async move {
                        tokio::fs::read_to_string(format!("/proc/{sid}/stat"))
                            .await
                            .ok()
                            .and_then(|stat| parse_session(&stat))
                            == Some(sid)
                    })
                    .await;
                    drop(child);
                    let Some(start) = start.filter(|_| led) else {
                        return Err(ProviderError::fatal("the daemon's session did not start"));
                    };
                    meta.sessions.push(Session { sid, start });
                    tracing::info!(machine = %machine.name(), pgid, sid, "daemon started in a session of its own");
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    tracing::warn!(machine = %machine.name(), "no setsid here: the daemon joins the machine's group");
                }
                Err(e) => {
                    return Err(ProviderError::fatal(format!(
                        "starting the daemon's session: {e}"
                    )));
                }
            }
        }
        let mut cmd = Command::new(&self.config.daemon_bin);
        cmd.arg("--boot-file").arg(machine.boot_file());
        self.daemon_command(&mut cmd, machine, log, log_err);
        cmd.process_group(pgid);
        let child = cmd.spawn().map_err(|e| {
            ProviderError::fatal(format!(
                "starting the daemon {}: {e}",
                self.config.daemon_bin.display()
            ))
        })?;
        tracing::info!(machine = %machine.name(), pgid, pid = child.id(), "daemon started");
        drop(child);
        Ok(())
    }

    /// The daemon's working directory, environment and output.
    fn daemon_command(
        &self,
        cmd: &mut Command,
        machine: &Machine,
        log: std::fs::File,
        log_err: std::fs::File,
    ) {
        cmd.current_dir(machine.workspace())
            .env_clear()
            .envs(self.base_env(machine))
            .envs(
                self.config
                    .daemon_env
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str())),
            )
            .env("NANODE_HOME", machine.nanode_home())
            .env("NANODE_WORKSPACE", machine.workspace())
            // The daemon runs on this computer: it must never change its
            // firewall, whatever `pass_env` or `daemon_env` say.
            .env_remove("NANODE_FIREWALL")
            .env_remove("NANODE_FIREWALL_CLOSED_PORTS")
            .envs(
                self.config
                    .agent_user
                    .iter()
                    .map(|u| ("NANODE_AGENT_USER", u.as_str())),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err));
    }

    /// Runs `exec` on a machine that is known to be running in group `pgid`.
    async fn run_program(
        &self,
        machine: &Machine,
        pgid: i32,
        spec: &ExecSpec,
        lock: MachineLock,
    ) -> Result<ExecOutput, ProviderError> {
        let mut cmd = Command::new(&spec.argv[0]);
        cmd.args(&spec.argv[1..])
            .current_dir(machine.workspace())
            .env_clear()
            .envs(self.base_env(machine))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(pgid)
            .kill_on_drop(true);
        let spawned = cmd.spawn();
        // Joined the group while the lock was held, so a concurrent pause
        // cannot miss the new process.
        drop(lock);
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => {
                // What a shell reports for a program it cannot run.
                let exit_code = match e.kind() {
                    io::ErrorKind::NotFound => 127,
                    io::ErrorKind::PermissionDenied => 126,
                    _ => return Err(io_fatal("starting the program", e)),
                };
                return Ok(ExecOutput {
                    exit_code,
                    output: format!("{}: {e}\n", spec.argv[0]).into_bytes(),
                    truncated: false,
                });
            }
        };

        let collected = Arc::new(Mutex::new(Collected::default()));
        let mut readers = tokio::task::JoinSet::new();
        if let Some(stdout) = child.stdout.take() {
            readers.spawn(collect(stdout, collected.clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            readers.spawn(collect(stderr, collected.clone()));
        }

        let exit_code = match tokio::time::timeout(spec.timeout, child.wait()).await {
            Ok(Ok(status)) => exit_code(status),
            Ok(Err(e)) => return Err(io_fatal("waiting for the program", e)),
            Err(_) => {
                tracing::info!(machine = %machine.name(), "exec timed out; killing the program");
                let _ = child.start_kill();
                let _ = child.wait().await;
                EXEC_TIMEOUT_EXIT_CODE
            }
        };

        // A program that left a background process behind may have handed it
        // its output pipes, which then never close: read what is there and
        // stop.
        let grace = tokio::time::sleep(Duration::from_millis(500));
        tokio::pin!(grace);
        loop {
            tokio::select! {
                next = readers.join_next() => if next.is_none() { break },
                () = &mut grace => { readers.abort_all(); break }
            }
        }

        let collected = std::mem::take(&mut *lock_collected(&collected));
        Ok(ExecOutput {
            exit_code,
            output: collected.output,
            truncated: collected.truncated,
        })
    }
}

#[async_trait]
impl SandboxProvider for LocalProvider {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, ProviderError> {
        validate_name(&spec.key)?;
        if !self.capabilities.sizes.iter().any(|s| s.name == spec.size) {
            return Err(ProviderError::fatal(format!(
                "unknown size class {:?}",
                spec.size
            )));
        }
        let root = &self.config.root;
        let staging = root.join(".creating").join(uuid::Uuid::new_v4().to_string());
        let target = root.join(&spec.key);

        // The machine is assembled under a staging name and renamed into
        // place: the rename is the exclusive create. Two concurrent calls
        // with one key race on it and exactly one wins; the loser finds a
        // complete machine, never a half-made one.
        let staged = Machine::new(staging.clone());
        staged.make_dirs(self.config.agent_user.is_some()).await?;
        let lock = lock_file(staged.lock_file()).await?;
        let meta = Meta {
            key: spec.key.clone(),
            labels: spec.labels.clone(),
            state: StoredState::Running,
            created_at: Utc::now(),
            pgid: None,
            pgid_start: None,
            sessions: Vec::new(),
        };
        staged.write_meta(&meta).await?;

        match tokio::fs::rename(&staging, &target).await {
            Ok(()) => {
                let machine = Machine::new(target);
                self.record_run(&spec.key, true).await?;
                let (pgid, pgid_start) = self.start_group(&machine).await?;
                machine
                    .write_meta(&Meta {
                        pgid: Some(pgid),
                        pgid_start,
                        ..meta
                    })
                    .await?;
                drop(lock);
                tracing::info!(machine = %spec.key, pgid, "machine created");
                Ok(Self::sandbox_ref(&spec.key))
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists
                ) =>
            {
                drop(lock);
                let _ = tokio::fs::remove_dir_all(&staging).await;
                let machine = Machine::new(target);
                // Waits for the winner to finish (it holds the lock until
                // its process group is recorded).
                let _lock = machine.lock().await?;
                let mut meta = machine.read_meta().await?;
                if meta.state == StoredState::Running && meta.pgid.is_none() {
                    // The winner died between the rename and starting the
                    // group: finish its work.
                    self.record_run(&spec.key, true).await?;
                    let (pgid, start) = self.start_group(&machine).await?;
                    meta.pgid = Some(pgid);
                    meta.pgid_start = start;
                    machine.write_meta(&meta).await?;
                }
                // The key names a machine made earlier. Only a running one
                // is the machine this create asked for; any other is
                // reported, not silently handed back (the caller resumes it).
                match derive_state(&meta).await {
                    SandboxState::Running => Ok(Self::sandbox_ref(&spec.key)),
                    state => Err(ProviderError::fatal(format!(
                        "key {} belongs to a machine in state {state:?}; resume it instead",
                        spec.key
                    ))),
                }
            }
            Err(e) => {
                drop(lock);
                let _ = tokio::fs::remove_dir_all(&staging).await;
                Err(io_fatal("creating the machine directory", e))
            }
        }
    }

    async fn start_daemon(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<(), ProviderError> {
        let machine = self.machine(sandbox)?;
        let _lock = machine.lock().await?;
        let mut meta = machine.read_meta().await?;
        let pgid = match (meta.state, live_group(&meta).await) {
            (StoredState::Running, Some(pgid)) => pgid,
            _ => {
                return Err(ProviderError::fatal(format!(
                    "machine is not running (state {:?})",
                    derive_state(&meta).await
                )));
            }
        };
        machine.write_boot_file(boot).await?;
        if daemon_running(&machine).await {
            tracing::info!(machine = %machine.name(), "daemon already running; boot file written");
            return Ok(());
        }
        let spawned = self.spawn_daemon(&machine, &mut meta, pgid).await;
        machine.write_meta(&meta).await?;
        spawned
    }

    async fn get(&self, sandbox: &SandboxRef) -> Result<SandboxInfo, ProviderError> {
        let machine = self.machine(sandbox)?;
        let meta = machine.read_meta().await?;
        Ok(SandboxInfo {
            sandbox: sandbox.clone(),
            state: derive_state(&meta).await,
            labels: meta.labels,
            created_at: Some(meta.created_at),
        })
    }

    async fn pause(&self, sandbox: &SandboxRef) -> Result<PauseKind, ProviderError> {
        let machine = self.machine(sandbox)?;
        // Nothing of a paused machine answers, so neither do its URLs.
        self.proxies.revoke_machine(&sandbox.id);
        let lock = machine.lock().await?;
        let mut meta = machine.read_meta().await?;

        if self.config.lose_paused {
            tracing::warn!(machine = %machine.name(), "fault mode lose_paused: losing the machine");
            kill_procs(&machine_procs(&meta).await).await?;
            remove_machine_dir(&machine).await?;
            self.record_run(&sandbox.id, false).await?;
            drop(lock);
            return Ok(PauseKind::Memory);
        }

        if meta.state == StoredState::Stopped || meta.pgid.is_none() {
            // Already stopped: only the disk survives, and nothing runs.
            end_sessions(&machine, &mut meta).await?;
            self.record_run(&sandbox.id, false).await?;
            return Ok(PauseKind::Disk);
        }
        let Some(pgid) = live_group(&meta).await else {
            // The machine stopped by itself; what its daemons left running
            // ends with it.
            end_sessions(&machine, &mut meta).await?;
            meta.state = StoredState::Stopped;
            meta.pgid = None;
            meta.pgid_start = None;
            machine.write_meta(&meta).await?;
            self.record_run(&sandbox.id, false).await?;
            return Ok(PauseKind::Disk);
        };
        if meta.state != StoredState::Paused {
            meta.state = StoredState::Paused;
            machine.write_meta(&meta).await?;
        }
        // Repeated on a paused machine too, to catch a process that joined
        // the machine after the first signal.
        let procs = Procs {
            group: Some(pgid),
            sessions: our_sessions(&meta).await,
        };
        if !stop_procs(&procs).await? {
            tracing::warn!(machine = %machine.name(), pgid, "processes did not all stop in time");
            return Err(ProviderError::transient());
        }
        self.record_run(&sandbox.id, false).await?;
        tracing::info!(machine = %machine.name(), pgid, "machine paused");
        Ok(PauseKind::Memory)
    }

    async fn resume(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<ResumeOutcome, ProviderError> {
        let machine = self.machine(sandbox)?;
        let _lock = machine.lock().await?;
        let mut meta = machine.read_meta().await?;
        // The file is there before anything runs again, so a daemon that
        // wakes up and needs a boot token finds it.
        machine.write_boot_file(boot).await?;

        let live = match meta.state {
            StoredState::Stopped => None,
            _ => live_group(&meta).await,
        };
        self.record_run(&sandbox.id, true).await?;
        let outcome = match live {
            Some(pgid) => {
                if meta.state == StoredState::Paused {
                    let procs = Procs {
                        group: Some(pgid),
                        sessions: our_sessions(&meta).await,
                    };
                    cont_procs(&procs).await?;
                    meta.state = StoredState::Running;
                    machine.write_meta(&meta).await?;
                }
                if daemon_running(&machine).await {
                    ResumeOutcome::Memory
                } else {
                    let spawned = self.spawn_daemon(&machine, &mut meta, pgid).await;
                    machine.write_meta(&meta).await?;
                    spawned?;
                    ResumeOutcome::Restarted
                }
            }
            None => {
                // Nothing of the machine that stopped runs on into the new one.
                end_sessions(&machine, &mut meta).await?;
                let (pgid, start) = self.start_group(&machine).await?;
                meta.state = StoredState::Running;
                meta.pgid = Some(pgid);
                meta.pgid_start = start;
                machine.write_meta(&meta).await?;
                let spawned = self.spawn_daemon(&machine, &mut meta, pgid).await;
                machine.write_meta(&meta).await?;
                spawned?;
                ResumeOutcome::Restarted
            }
        };
        tracing::info!(machine = %machine.name(), ?outcome, "machine resumed");
        Ok(outcome)
    }

    async fn destroy(&self, sandbox: &SandboxRef) -> Result<(), ProviderError> {
        let machine = self.machine(sandbox)?;
        self.proxies.revoke_machine(&sandbox.id);
        let _lock = match machine.lock().await {
            Ok(lock) => lock,
            Err(ProviderError::NotFound) => return Ok(()),
            Err(e) => return Err(e),
        };
        match machine.read_meta().await {
            Ok(meta) => kill_procs(&machine_procs(&meta).await).await?,
            Err(ProviderError::NotFound) => {}
            Err(e) => return Err(e),
        }
        remove_machine_dir(&machine).await?;
        self.record_run(&sandbox.id, false).await?;
        tracing::info!(machine = %machine.name(), "machine destroyed");
        Ok(())
    }

    async fn list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<SandboxInfo>, ProviderError> {
        let mut entries = match tokio::fs::read_dir(&self.config.root).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_fatal("listing machines", e)),
        };
        let mut found = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| io_fatal("listing machines", e))?
        {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') || validate_name(&name).is_err() {
                continue;
            }
            let machine = Machine::new(entry.path());
            let meta = match machine.read_meta().await {
                Ok(meta) => meta,
                // Destroyed while we looked, or not a machine.
                Err(_) => continue,
            };
            if labels.iter().all(|(k, v)| meta.labels.get(k) == Some(v)) {
                found.push(SandboxInfo {
                    sandbox: Self::sandbox_ref(&name),
                    state: derive_state(&meta).await,
                    labels: meta.labels,
                    created_at: Some(meta.created_at),
                });
            }
        }
        found.sort_by(|a, b| a.sandbox.id.cmp(&b.sandbox.id));
        Ok(found)
    }

    /// Runs `argv` in `<dir>/workspace`, in the machine's process group, with
    /// the daemon's scrubbed environment. `spec.user` is ignored: every
    /// program runs as the user running this provider. On timeout the
    /// program (not its descendants) is killed and the exit code is
    /// [`EXEC_TIMEOUT_EXIT_CODE`]; a program that cannot be started gives 127
    /// or 126 as a shell would.
    async fn exec(&self, sandbox: &SandboxRef, spec: &ExecSpec) -> Result<ExecOutput, ProviderError> {
        if spec.argv.is_empty() {
            return Err(ProviderError::fatal("exec needs a program"));
        }
        let machine = self.machine(sandbox)?;
        let lock = machine.lock().await?;
        let meta = machine.read_meta().await?;
        let pgid = match (meta.state, live_group(&meta).await) {
            (StoredState::Running, Some(pgid)) => pgid,
            _ => {
                return Err(ProviderError::fatal(format!(
                    "machine is not running (state {:?})",
                    derive_state(&meta).await
                )));
            }
        };
        self.run_program(&machine, pgid, spec, lock).await
    }

    async fn expose_port(
        &self,
        sandbox: &SandboxRef,
        port: u16,
        ttl: Duration,
    ) -> Result<ExposedPort, ProviderError> {
        self.capabilities.check_exposable(port)?;
        let machine = self.machine(sandbox)?;
        machine.read_meta().await?;
        let exposed = self
            .proxies
            .expose(&sandbox.id, port, ttl)
            .await
            .map_err(|e| io_fatal("starting the port proxy", e))?;
        let url = Url::parse(&exposed.url)
            .map_err(|e| ProviderError::fatal(format!("building the port URL: {e}")))?;
        Ok(ExposedPort {
            url,
            expires_at: exposed.expires_at,
            handle: exposed.handle,
        })
    }

    /// Stops the proxy behind `exposed`: its URL stops answering at once
    /// and open connections are cut. Idempotent.
    async fn revoke_port(&self, sandbox: &SandboxRef, exposed: &ExposedPort) -> Result<(), ProviderError> {
        self.machine(sandbox)?;
        self.proxies.revoke(&sandbox.id, &exposed.handle);
        Ok(())
    }
}

#[async_trait]
impl ProviderCheckHooks for LocalProvider {
    /// The local provider has no timers.
    async fn timers_off(&self, sandbox: &SandboxRef) -> Result<bool, ProviderError> {
        self.machine(sandbox)?.read_meta().await?;
        Ok(true)
    }

    /// Kills the machine's process group and keeps its directory.
    async fn force_stop(&self, sandbox: &SandboxRef) -> Result<(), ProviderError> {
        let machine = self.machine(sandbox)?;
        self.proxies.revoke_machine(&sandbox.id);
        let _lock = machine.lock().await?;
        let mut meta = machine.read_meta().await?;
        kill_procs(&machine_procs(&meta).await).await?;
        meta.state = StoredState::Stopped;
        meta.pgid = None;
        meta.pgid_start = None;
        meta.sessions.clear();
        machine.write_meta(&meta).await?;
        self.record_run(&sandbox.id, false).await?;
        tracing::info!(machine = %machine.name(), "machine force-stopped");
        Ok(())
    }
}

/// What the provider stores about a machine, in `<dir>/meta.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Meta {
    key: String,
    labels: BTreeMap<String, String>,
    state: StoredState,
    created_at: DateTime<Utc>,
    /// The machine's process group; `None` while stopped.
    pgid: Option<i32>,
    /// The start time of the group's leader, in clock ticks since boot
    /// (field 22 of `/proc/<pid>/stat`), to tell the group from a later one
    /// with the same id. Absent in machines made before it was recorded;
    /// their group is then not trusted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pgid_start: Option<u64>,
    /// The sessions daemons were started in (see the module doc), until
    /// nothing but their placeholder is left.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sessions: Vec<Session>,
}

/// A daemon's session: its id (its placeholder leader's process id) and
/// the leader's start time, to tell it from a later session with that id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Session {
    sid: i32,
    start: u64,
}

/// The state the provider last put a machine in. What `get` reports also
/// depends on whether the process group is still alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredState {
    Running,
    Paused,
    Stopped,
}

async fn derive_state(meta: &Meta) -> SandboxState {
    let alive = live_group(meta).await.is_some();
    match (meta.state, alive) {
        (StoredState::Running, true) => SandboxState::Running,
        (StoredState::Paused, true) => SandboxState::Paused,
        // A group that died without the provider stopping it is a machine
        // that stopped by itself: the disk is kept, memory is lost.
        _ => SandboxState::Stopped,
    }
}

/// The machine's process group, if it is still the one the provider
/// started (see the module doc). Only such a group is ever signalled.
async fn our_group(meta: &Meta) -> Option<i32> {
    let pgid = meta.pgid?;
    let start = meta.pgid_start;
    tokio::task::spawn_blocking(move || is_our_group(pgid, start))
        .await
        .unwrap_or(false)
        .then_some(pgid)
}

/// [`our_group`], when a process of it is alive.
async fn live_group(meta: &Meta) -> Option<i32> {
    let pgid = our_group(meta).await?;
    group_alive(pgid).await.then_some(pgid)
}

/// Whether `pgid` may be signalled at all: not init's, not a whole-system
/// id, and not the group of this very process.
fn signallable(pgid: i32) -> bool {
    pgid > 1 && pgid != nix::unistd::getpgrp().as_raw()
}

#[cfg(target_os = "linux")]
fn is_our_group(pgid: i32, start: Option<u64>) -> bool {
    if !signallable(pgid) {
        return false;
    }
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pgid}/stat")) else {
        // The leader is gone (see the module doc's known limits).
        return false;
    };
    matches!(parse_stat(&stat), Some((_, pgrp)) if pgrp == pgid)
        && start.is_some()
        && parse_start_time(&stat) == start
}

/// Without `/proc` the leader's start time cannot be read.
#[cfg(not(target_os = "linux"))]
fn is_our_group(pgid: i32, _start: Option<u64>) -> bool {
    signallable(pgid)
}

/// The start time of process `pid`, from `/proc`.
async fn leader_start_time(pid: i32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let stat = tokio::fs::read_to_string(format!("/proc/{pid}/stat"))
            .await
            .ok()?;
        parse_start_time(&stat)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// What `sh` runs as a daemon's session leader: the daemon (its arguments)
/// in the background, then `sleep` in the shell's place, to hold the
/// session for as long as the daemon or anything it started runs.
#[cfg(target_os = "linux")]
const SESSION_LEADER: &str = r#""$0" "$@" & exec sleep 2147483647"#;

/// The provider's own session, which is never signalled.
#[cfg(target_os = "linux")]
fn own_session() -> Option<i32> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    parse_session(&stat)
}

/// Whether `session` is still the one a daemon was started in: an id above
/// 1, not the provider's own session, and a leader that leads it and
/// started when recorded.
#[cfg(target_os = "linux")]
fn is_our_session(session: Session) -> bool {
    let sid = session.sid;
    if sid <= 1 || Some(sid) == own_session() {
        return false;
    }
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{sid}/stat")) else {
        return false;
    };
    parse_session(&stat) == Some(sid) && parse_start_time(&stat) == Some(session.start)
}

#[cfg(not(target_os = "linux"))]
fn is_our_session(_session: Session) -> bool {
    false
}

/// The ids of the machine's daemon sessions that may be signalled.
async fn our_sessions(meta: &Meta) -> Vec<i32> {
    let sessions = meta.sessions.clone();
    tokio::task::spawn_blocking(move || {
        sessions
            .into_iter()
            .filter(|s| is_our_session(*s))
            .map(|s| s.sid)
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// Every process of the machine that may be signalled: its group, if it
/// is still the provider's, and its daemons' sessions.
async fn machine_procs(meta: &Meta) -> Procs {
    Procs {
        group: our_group(meta).await,
        sessions: our_sessions(meta).await,
    }
}

/// Kill what is left in the machine's daemon sessions and forget them.
async fn end_sessions(machine: &Machine, meta: &mut Meta) -> Result<(), ProviderError> {
    if meta.sessions.is_empty() {
        return Ok(());
    }
    let procs = Procs {
        group: None,
        sessions: our_sessions(meta).await,
    };
    kill_procs(&procs).await?;
    meta.sessions.clear();
    machine.write_meta(meta).await
}

/// Forget the sessions that can no longer be trusted, and end those with
/// nothing but their placeholder left: their daemon and everything it
/// started are gone.
async fn prune_sessions(meta: &mut Meta) {
    let trusted = our_sessions(meta).await;
    let mut kept = Vec::new();
    for session in std::mem::take(&mut meta.sessions) {
        if !trusted.contains(&session.sid) {
            continue;
        }
        let procs = Procs {
            group: None,
            sessions: vec![session.sid],
        };
        let members = procs.members().await;
        if members.iter().all(|m| m.pid == session.sid) {
            if let Err(e) = kill_procs(&procs).await {
                tracing::warn!(sid = session.sid, error = %e, "ending an empty daemon session failed");
                kept.push(session);
            }
        } else {
            kept.push(session);
        }
    }
    meta.sessions = kept;
}

/// One machine directory.
struct Machine {
    dir: PathBuf,
}

/// The exclusive per-machine lock; released on drop.
type MachineLock = Flock<std::fs::File>;

impl Machine {
    fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn name(&self) -> String {
        self.dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn meta_file(&self) -> PathBuf {
        self.dir.join("meta.json")
    }

    fn lock_file(&self) -> PathBuf {
        self.dir.join(".lock")
    }

    fn boot_file(&self) -> PathBuf {
        self.dir.join("run/nanode/boot.json")
    }

    fn nanode_home(&self) -> PathBuf {
        self.dir.join("var/lib/nanode")
    }

    fn workspace(&self) -> PathBuf {
        self.dir.join("workspace")
    }

    fn user_home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn daemon_log(&self) -> PathBuf {
        self.dir.join("daemon.log")
    }

    /// Makes the machine's directories, all 0700, except that with
    /// `passable` the machine directory and `NANODE_HOME`, with the
    /// directories between them, are 0711 for an agent user.
    async fn make_dirs(&self, passable: bool) -> Result<(), ProviderError> {
        let open = if passable { 0o711 } else { 0o700 };
        for (dir, mode) in [
            (self.dir.clone(), open),
            (self.dir.join("run/nanode"), 0o700),
            (self.dir.join("var"), open),
            (self.dir.join("var/lib"), open),
            (self.nanode_home(), open),
            (self.workspace(), 0o700),
            (self.user_home(), 0o700),
        ] {
            tokio::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .await
                .map_err(|e| io_fatal("creating the machine directory", e))?;
            // Set apart from creating: the umask may narrow a created mode.
            tokio::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode))
                .await
                .map_err(|e| io_fatal("creating the machine directory", e))?;
        }
        Ok(())
    }

    /// Takes the machine's lock, waiting for whoever holds it. `NotFound`
    /// when the machine does not exist.
    async fn lock(&self) -> Result<MachineLock, ProviderError> {
        if !tokio::fs::try_exists(&self.dir).await.unwrap_or(false) {
            return Err(ProviderError::NotFound);
        }
        lock_file(self.lock_file()).await
    }

    async fn read_meta(&self) -> Result<Meta, ProviderError> {
        let bytes = match tokio::fs::read(self.meta_file()).await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ProviderError::NotFound),
            Err(e) => return Err(io_fatal("reading meta.json", e)),
        };
        serde_json::from_slice(&bytes)
            .map_err(|e| ProviderError::fatal(format!("meta.json of {} is malformed: {e}", self.name())))
    }

    async fn write_meta(&self, meta: &Meta) -> Result<(), ProviderError> {
        let bytes = serde_json::to_vec_pretty(meta)
            .map_err(|e| ProviderError::fatal(format!("encoding meta.json: {e}")))?;
        write_atomically(&self.meta_file(), &bytes).await
    }

    /// Writes the boot file with mode 0600, atomically, so the daemon never
    /// reads half of it.
    async fn write_boot_file(&self, boot: &BootFile) -> Result<(), ProviderError> {
        let bytes = serde_json::to_vec(boot)
            .map_err(|e| ProviderError::fatal(format!("encoding the boot file: {e}")))?;
        write_atomically(&self.boot_file(), &bytes).await
    }
}

/// Writes `bytes` to a new file beside `path` with mode 0600 and renames it
/// over `path`.
async fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), ProviderError> {
    let file_name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{file_name}.{}", uuid::Uuid::new_v4()));
    let result = async {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&tmp).await;
        if e.kind() == io::ErrorKind::NotFound {
            // The directory is gone: the machine was destroyed meanwhile.
            return Err(ProviderError::NotFound);
        }
        return Err(io_fatal("writing a machine file", e));
    }
    Ok(())
}

async fn lock_file(path: PathBuf) -> Result<MachineLock, ProviderError> {
    tokio::task::spawn_blocking(move || {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => ProviderError::NotFound,
                _ => io_fatal("opening the machine lock", e),
            })?;
        Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_, errno)| ProviderError::fatal(format!("locking the machine: {errno}")))
    })
    .await
    .map_err(|e| ProviderError::fatal(format!("locking the machine: {e}")))?
}

/// Whether a daemon holds its single-instance lock in this machine.
async fn daemon_running(machine: &Machine) -> bool {
    let path = machine.nanode_home().join(DAEMON_LOCK_FILE);
    tokio::task::spawn_blocking(move || {
        let Ok(file) = std::fs::File::open(&path) else {
            return false;
        };
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            // Nobody held it; dropping releases it at once.
            Ok(_lock) => false,
            Err((_, errno)) => errno == Errno::EWOULDBLOCK,
        }
    })
    .await
    .unwrap_or(false)
}

async fn remove_machine_dir(machine: &Machine) -> Result<(), ProviderError> {
    match tokio::fs::remove_dir_all(&machine.dir).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_fatal("removing the machine directory", e)),
    }
}

/// Sends `signal` to the group. A group that is already gone is not an error.
fn signal_group(pgid: i32, signal: Signal) -> Result<(), ProviderError> {
    if !signallable(pgid) {
        return Err(ProviderError::fatal(format!(
            "refusing to signal process group {pgid}"
        )));
    }
    match killpg(Pid::from_raw(pgid), signal) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(errno) => Err(ProviderError::fatal(format!("signalling the machine: {errno}"))),
    }
}

/// A live process of a machine: its id, state letter (from `/proc`) and
/// process group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Member {
    pid: i32,
    state: char,
    pgrp: i32,
}

/// The processes of a machine that may be signalled: those of its process
/// group and of its daemons' sessions (each already checked to be the
/// provider's own).
#[derive(Debug, Clone, Default)]
struct Procs {
    group: Option<i32>,
    sessions: Vec<i32>,
}

impl Procs {
    /// Their live members.
    async fn members(&self) -> Vec<Member> {
        if self.group.is_none() && self.sessions.is_empty() {
            return Vec::new();
        }
        let (group, sessions) = (self.group, self.sessions.clone());
        tokio::task::spawn_blocking(move || machine_members(group, &sessions))
            .await
            .unwrap_or_default()
    }

    /// Sends `signal` to the machine's group and to the groups of
    /// `members`. A group lies within one session, so these hold nothing
    /// but the machine's processes.
    fn signal(&self, members: &[Member], signal: Signal) -> Result<(), ProviderError> {
        let mut groups: Vec<i32> = self.group.into_iter().collect();
        groups.extend(members.iter().map(|m| m.pgrp));
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            signal_group(group, signal)?;
        }
        Ok(())
    }
}

fn is_stopped(state: char) -> bool {
    matches!(state, 'T' | 't')
}

/// Stops every process of the machine and waits until all are stopped.
///
/// One signal is not always enough. A process that has just made a child
/// with `vfork` waits for the child to start its program, and cannot be
/// stopped while it waits; if the signal stops the child first, the parent
/// waits for ever and never shows as stopped. So when the machine has not
/// settled after a moment it is let run for an instant and stopped again.
/// A process started in a new group while the signal went out is found
/// and stopped on the next look.
async fn stop_procs(procs: &Procs) -> Result<bool, ProviderError> {
    let until = Instant::now() + SETTLE_DEADLINE;
    loop {
        procs.signal(&procs.members().await, Signal::SIGSTOP)?;
        let settled = wait_until(STOP_ATTEMPT, || async {
            let running: Vec<Member> = procs
                .members()
                .await
                .into_iter()
                .filter(|m| !is_stopped(m.state))
                .collect();
            if running.is_empty() {
                return true;
            }
            let fresh = Procs::default();
            let _ = fresh.signal(&running, Signal::SIGSTOP);
            false
        })
        .await;
        if settled {
            return Ok(true);
        }
        if Instant::now() >= until {
            return Ok(false);
        }
        procs.signal(&procs.members().await, Signal::SIGCONT)?;
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Continues every process of the machine.
async fn cont_procs(procs: &Procs) -> Result<(), ProviderError> {
    procs.signal(&procs.members().await, Signal::SIGCONT)
}

/// Kills every process of the machine and waits until none is left alive,
/// killing any that was started meanwhile.
async fn kill_procs(procs: &Procs) -> Result<(), ProviderError> {
    procs.signal(&procs.members().await, Signal::SIGKILL)?;
    let gone = wait_until(SETTLE_DEADLINE, || async {
        let members = procs.members().await;
        if members.is_empty() {
            return true;
        }
        let _ = procs.signal(&members, Signal::SIGKILL);
        false
    })
    .await;
    if gone {
        Ok(())
    } else {
        tracing::warn!(?procs, "processes did not die in time");
        Err(ProviderError::transient())
    }
}

/// Polls `condition` until it holds or `deadline` has passed.
async fn wait_until<F, Fut>(deadline: Duration, mut condition: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let until = Instant::now() + deadline;
    loop {
        if condition().await {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Whether any process of the group is alive (a zombie is not).
async fn group_alive(pgid: i32) -> bool {
    !group_members(pgid).await.is_empty()
}

/// Whether every live process of the group is stopped.
#[cfg(test)]
async fn group_stopped(pgid: i32) -> bool {
    group_members(pgid)
        .await
        .iter()
        .all(|(_, state)| matches!(state, 'T' | 't'))
}

/// The live processes of a group with their state letter from `/proc`.
#[cfg(target_os = "linux")]
async fn group_members(pgid: i32) -> Vec<(i32, char)> {
    tokio::task::spawn_blocking(move || proc_group_members(pgid))
        .await
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn proc_group_members(pgid: i32) -> Vec<(i32, char)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut members = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        // Gone between listing and reading: skip.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if let Some((state, pgrp)) = parse_stat(&stat)
            && pgrp == pgid
            && !matches!(state, 'Z' | 'X' | 'x')
        {
            members.push((pid, state));
        }
    }
    members
}

/// The live processes in group `group` or in one of `sessions`, every
/// process below one of them, and the members of every session one of
/// them leads (a session made later, such as a terminal's).
#[cfg(target_os = "linux")]
fn machine_members(group: Option<i32>, sessions: &[i32]) -> Vec<Member> {
    use std::collections::{HashMap, HashSet};
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    // Every live process: (member, parent, session).
    let mut all: Vec<(Member, i32, i32)> = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        // Gone between listing and reading: skip.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let (Some((state, pgrp)), Some(ppid), Some(sid)) =
            (parse_stat(&stat), parse_parent(&stat), parse_session(&stat))
        else {
            continue;
        };
        if !matches!(state, 'Z' | 'X' | 'x') {
            all.push((Member { pid, state, pgrp }, ppid, sid));
        }
    }
    let mut children: HashMap<i32, Vec<usize>> = HashMap::new();
    let mut in_session: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, (_, ppid, sid)) in all.iter().enumerate() {
        children.entry(*ppid).or_default().push(i);
        in_session.entry(*sid).or_default().push(i);
    }
    let mut todo: Vec<usize> = (0..all.len())
        .filter(|&i| Some(all[i].0.pgrp) == group || sessions.contains(&all[i].2))
        .collect();
    let mut found: HashSet<usize> = HashSet::new();
    while let Some(i) = todo.pop() {
        if !found.insert(i) {
            continue;
        }
        let (member, _, sid) = all[i];
        todo.extend(children.get(&member.pid).into_iter().flatten().copied());
        if sid == member.pid {
            todo.extend(in_session.get(&sid).into_iter().flatten().copied());
        }
    }
    let me = i32::try_from(std::process::id()).unwrap_or(-1);
    let mut members: Vec<Member> = found
        .into_iter()
        .map(|i| all[i].0)
        // Never the provider itself or a group it may not signal.
        .filter(|m| m.pid > 1 && m.pid != me && signallable(m.pgrp))
        .collect();
    members.sort_unstable_by_key(|m| m.pid);
    members
}

/// Field 4 (`ppid`) of a `/proc/<pid>/stat` line.
#[cfg(target_os = "linux")]
fn parse_parent(stat: &str) -> Option<i32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Field 6 (`session`) of a `/proc/<pid>/stat` line.
#[cfg(target_os = "linux")]
fn parse_session(stat: &str) -> Option<i32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // State, parent, group, session.
    rest.split_whitespace().nth(3)?.parse().ok()
}

/// The state letter and process group from a `/proc/<pid>/stat` line. The
/// command name is in parentheses and may contain anything, so fields are
/// counted from the last `)`.
#[cfg(target_os = "linux")]
fn parse_stat(stat: &str) -> Option<(char, i32)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let _ppid = fields.next()?;
    let pgrp = fields.next()?.parse().ok()?;
    Some((state, pgrp))
}

/// Field 22 (`starttime`) of a `/proc/<pid>/stat` line.
#[cfg(target_os = "linux")]
fn parse_start_time(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // Fields 3.. follow the name; field 22 is the 20th of them.
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// Without `/proc`, a group is alive while it can be signalled, and its
/// stopped state cannot be observed.
#[cfg(not(target_os = "linux"))]
async fn group_members(pgid: i32) -> Vec<(i32, char)> {
    match killpg(Pid::from_raw(pgid), None) {
        Ok(()) => vec![(pgid, 'T')],
        Err(_) => Vec::new(),
    }
}

/// Without `/proc`, sessions are not used (the daemon joins the machine's
/// group); the group is seen as one stopped member while it exists.
#[cfg(not(target_os = "linux"))]
fn machine_members(group: Option<i32>, _sessions: &[i32]) -> Vec<Member> {
    group
        .filter(|g| killpg(Pid::from_raw(*g), None).is_ok())
        .map(|g| Member {
            pid: g,
            state: 'T',
            pgrp: g,
        })
        .into_iter()
        .collect()
}

/// Machine names become directory names, so only a safe alphabet is
/// accepted.
fn validate_name(name: &str) -> Result<(), ProviderError> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(ProviderError::fatal(format!(
            "{name:?} is not a valid local machine name"
        )))
    }
}

fn io_fatal(what: &str, e: io::Error) -> ProviderError {
    ProviderError::fatal(format!("{what}: {e}"))
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}

#[derive(Default)]
struct Collected {
    output: Vec<u8>,
    truncated: bool,
}

fn lock_collected(collected: &Mutex<Collected>) -> std::sync::MutexGuard<'_, Collected> {
    // A reader that panicked leaves usable bytes behind.
    collected.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Appends what `stream` produces to `collected`, up to the cap, and keeps
/// draining past it so the program never blocks on a full pipe.
async fn collect(mut stream: impl AsyncRead + Unpin, collected: Arc<Mutex<Collected>>) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let mut c = lock_collected(&collected);
        let room = EXEC_OUTPUT_CAP.saturating_sub(c.output.len());
        if n > room {
            c.truncated = true;
        }
        let take = n.min(room);
        c.output.extend_from_slice(&buf[..take]);
    }
}

mod proxy;

#[cfg(all(test, target_os = "linux"))]
mod tests;
