//! Set-up: the directories, the agent's git configuration, the repository or
//! the capsule that takes its place, Pi's files, and the environment recipe
//! of a restored capsule. All of it runs off the core's loop.

use std::path::PathBuf;

use nanode_proto::capsule::EnvPart;
use nanode_proto::codes;
use nanode_proto::daemon::{DaemonConfig, Restore};
use nanode_proto::events::NoticeLevel;
use tokio::sync::mpsc;

use super::capsules::{RestoreOutcome, Restoring};
use super::events::note_unsaved;
use super::turn::first_line;
use super::{Core, Internal};
use crate::gitsetup::{self, GitContext};
use crate::piconfig::PiFiles;
use crate::settings::Settings;
use crate::users::Runner;
use crate::{agentfs, capsule, socket};

impl Core {
    pub(super) fn start_setup(&mut self) {
        let Some(config) = self.config.clone() else {
            return;
        };
        let settings = self.settings.clone();
        let runner = self.runner.clone();
        let forwarder = self.forwarder;
        let internal = self.internal_tx.clone();
        let base_env = self.base_env();
        let restore = match (
            std::mem::replace(&mut self.restoring, Restoring::No),
            self.capsule_ctx(),
        ) {
            (Restoring::Asked(restore), Some(ctx)) => {
                // A restore an earlier daemon started and did not finish
                // left files behind. This one is recorded before it writes
                // anything.
                let clear = self.mark.restoring_n().is_some();
                note_unsaved(self.mark.begin_restore(restore.manifest.n.unwrap_or(0)));
                self.restoring = Restoring::UnderWay;
                Some((*restore, ctx, self.http.clone(), clear))
            }
            (restoring, _) => {
                self.restoring = restoring;
                None
            }
        };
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

    /// The environment recipe, in the background, as the agent user; each
    /// failing step is a `setup_step_failed` notice.
    pub(super) fn run_recipe(&mut self, env: &EnvPart, setup_script: Option<Vec<u8>>) {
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
