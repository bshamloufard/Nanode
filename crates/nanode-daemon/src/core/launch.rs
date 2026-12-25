//! Starting the harness: the environments the agent's processes get, Pi's
//! command line, and what a harness that cannot start means
//! (harness-pi.md, Launch).

use std::path::PathBuf;

use nanode_proto::codes;
use nanode_proto::daemon::HarnessStatus;
use nanode_proto::events::NoticeLevel;

use super::Core;
use super::inputs::Cmd;
use crate::gitsetup;
use crate::harness::{self, Launch, Process, Running};
use crate::settings::Settings;
use crate::users::Runner;

impl Core {
    /// `PATH`, `HOME`, `LANG` and `TERM` for the agent's processes.
    pub(super) fn base_env(&self) -> Vec<(String, String)> {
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

    /// A terminal's environment: the harness's without Pi's own
    /// variables and without the user's secrets. The terminals add the
    /// secrets themselves, afresh for each new shell, so one that was
    /// deleted does not linger here.
    pub(super) fn terminal_env(&self) -> Vec<(String, String)> {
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
    pub(super) fn pi_provider(&self, model: &str) -> &'static str {
        self.config
            .as_ref()
            .and_then(|c| crate::piconfig::provider_of(model, &c.model_providers))
            .unwrap_or(crate::piconfig::PROVIDER)
    }

    /// The user's secrets, under every name the daemon does not set
    /// itself: a secret never replaces the machine's own settings.
    pub(super) fn add_secrets(&self, env: &mut Vec<(String, String)>) {
        for (name, value) in self.secrets.pairs() {
            if !env.iter().any(|(n, _)| *n == name) {
                env.push((name, value));
            }
        }
    }

    pub(super) fn launch(&self) -> Launch {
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

    pub(super) fn start_pi(&mut self) {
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
    pub(super) fn spawned(&mut self, running: Running) {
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

    pub(super) fn spawn_failed(&mut self, e: &anyhow::Error) {
        self.claude.switching = None;
        self.harness_blocked = true;
        self.harness = HarnessStatus::Unavailable;
        let message = format!("the harness could not be started: {e:#}; inputs are held");
        tracing::error!(%message);
        self.notice(NoticeLevel::Error, codes::HARNESS_UNAVAILABLE, &message);
    }

    /// The version of the harness the thread runs.
    pub(super) fn harness_version(&self) -> String {
        if self.is_claude() {
            harness::version(&self.settings.claude_bin)
        } else {
            self.pi_version.clone()
        }
    }

    /// Whether the harness's binary is there; when it is not, says so once and
    /// marks the harness unavailable.
    pub(super) fn harness_installed(&mut self) -> bool {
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
}

/// `HOME` for the agent's processes: the agent user's home, else the
/// daemon's own `HOME` when children do not switch users, else a directory
/// in the daemon's home.
pub(super) fn agent_home(runner: &Runner, settings: &Settings) -> PathBuf {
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
