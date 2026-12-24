//! Starting a machine's processes: the placeholder that leads its group, and
//! its daemon, in a session of its own where there is `setsid`.

use std::io;
use std::process::Stdio;

use tokio::process::Command;

use super::machine::{Machine, Meta, Session};
#[cfg(target_os = "linux")]
use super::proc_stat::ProcStat;
use super::procs::{Procs, SETTLE_DEADLINE, kill_procs, leader_start_time, our_sessions, wait_until};
use super::{LocalProvider, io_fatal};
use crate::types::ProviderError;

/// What `sh` runs as a daemon's session leader: the daemon (its arguments)
/// in the background, then `sleep` in the shell's place, to hold the
/// session for as long as the daemon or anything it started runs.
#[cfg(target_os = "linux")]
const SESSION_LEADER: &str = r#""$0" "$@" & exec sleep 2147483647"#;

impl LocalProvider {
    /// Starts the placeholder process that leads a new process group and
    /// returns the group id with its leader's start time, for [`Meta`].
    pub(super) async fn start_group(&self, machine: &Machine) -> Result<(i32, Option<u64>), ProviderError> {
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
    /// (see the module doc), and records that session. Sessions of earlier
    /// daemons with nothing but their placeholder left are ended and
    /// forgotten first, which is recorded even when the daemon does not
    /// start.
    pub(super) async fn spawn_daemon(
        &self,
        machine: &Machine,
        meta: &mut Meta,
        pgid: i32,
    ) -> Result<(), ProviderError> {
        prune_sessions(meta).await;
        let spawned = self.spawn_daemon_process(machine, meta, pgid).await;
        machine.write_meta(meta).await?;
        spawned
    }

    async fn spawn_daemon_process(
        &self,
        machine: &Machine,
        meta: &mut Meta,
        pgid: i32,
    ) -> Result<(), ProviderError> {
        let log = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(machine.daemon_log())
            .await
            .map_err(|e| io_fatal("opening daemon.log", e))?
            .into_std()
            .await;
        #[cfg(target_os = "linux")]
        {
            // The child is not a group leader, so `setsid` makes it a
            // session's leader without forking: its id is the session's.
            let mut cmd = Command::new("setsid");
            cmd.arg("sh")
                .arg("-c")
                .arg(SESSION_LEADER)
                .arg(&self.config.daemon_bin)
                .arg("--boot-file")
                .arg(machine.boot_file());
            self.daemon_command(&mut cmd, machine, &log)?;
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
                        ProcStat::read(sid).is_some_and(|p| p.session == sid)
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
        self.daemon_command(&mut cmd, machine, &log)?;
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
        log: &std::fs::File,
    ) -> Result<(), ProviderError> {
        let output = || {
            log.try_clone()
                .map(Stdio::from)
                .map_err(|e| io_fatal("opening daemon.log", e))
        };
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
            .stdout(output()?)
            .stderr(output()?);
        Ok(())
    }
}

/// Kill what is left in the machine's daemon sessions and forget them.
pub(super) async fn end_sessions(machine: &Machine, meta: &mut Meta) -> Result<(), ProviderError> {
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
