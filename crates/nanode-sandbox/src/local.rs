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

mod exec;
mod machine;
mod procs;
mod proxy;
mod run_log;
mod start;
#[cfg(all(test, target_os = "linux"))]
mod tests;

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use url::Url;

pub use self::machine::DAEMON_LOCK_FILE;
pub use self::run_log::{RUN_LOG, RunChange, most_running, read_run_log};
pub use crate::EXEC_TIMEOUT_EXIT_CODE;

use self::machine::{
    Machine, Meta, StoredState, daemon_running, lock_file, remove_machine_dir, validate_name,
};
use self::procs::{
    Procs, cont_procs, derive_state, kill_procs, live_group, machine_procs, our_sessions, stop_procs,
};
use self::start::end_sessions;
use crate::types::{
    BootFile, Capabilities, ExecOutput, ExecSpec, ExposedPort, Isolation, LiveViewKind, PauseKind,
    ProviderCheckHooks, ProviderError, Rates, ResumeOutcome, SandboxInfo, SandboxProvider, SandboxRef,
    SandboxSpec, SandboxState, SizeClass,
};

/// The provider name in [`SandboxRef::provider`].
pub const PROVIDER: &str = "local";

/// The one size class this provider offers. Nothing is enforced.
pub const SIZE: &str = "local";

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

fn io_fatal(what: &str, e: io::Error) -> ProviderError {
    ProviderError::fatal(format!("{what}: {e}"))
}
