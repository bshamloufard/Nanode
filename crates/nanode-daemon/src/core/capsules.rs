//! When capsules are written, and what a restored one hands the core
//! (capsule.md). The writing and restoring itself is `capsule/`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use nanode_proto::capsule::EnvPart;
use nanode_proto::daemon::{CapsuleWriteResult, DaemonToControl, HarnessStatus, Response, RestoreDone};
use nanode_proto::events::NoticeLevel;
use nanode_proto::{ErrorInfo, codes};

use super::{Core, Internal};
use crate::{capsule, gitsetup, harness};

/// A restore's result, with what of its manifest the core takes over.
pub(super) struct RestoreOutcome {
    pub(super) n: i64,
    pub(super) last_input_seq: i64,
    pub(super) consumed_input_seqs: Vec<i64>,
    pub(super) env: EnvPart,
    /// The background tasks the capsule's machine was running.
    pub(super) running_tasks: Vec<nanode_proto::capsule::RunningTask>,
    pub(super) result: Result<capsule::restore::Restored, String>,
}

/// A `capsule.write` waiting for its answer: the connection it came on
/// and its id there.
pub(super) type WriteWaiter = (u64, u64);

impl Core {
    /// Whether the workspace may have changed since the last capsule.
    pub(super) fn dirty(&self) -> bool {
        self.turn.is_some() || self.changes != self.captured
    }

    /// What the capsule writer and restorer work with, once the thread is
    /// known.
    pub(super) fn capsule_ctx(&self) -> Option<capsule::Ctx> {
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
    pub(super) fn refuse_write(&self, id: u64) -> Option<Response> {
        (self.restore_failed || self.shutdown_requested).then(|| {
            Response::failure(
                id,
                ErrorInfo::new(codes::INTERNAL, "no capsule can be written now"),
            )
        })
    }

    /// Asks for a capsule write; `request` is a `capsule.write` to answer
    /// when it ends, `repair` one that must not be skipped.
    pub(super) fn ask_write(&mut self, request: Option<u64>, repair: bool) {
        self.capsules.ask(request.map(|id| (self.conn_gen, id)), repair);
        self.maybe_write();
    }

    /// Starts the next write when one is asked for, none runs, and the
    /// workspace is ready (set-up and any restore are over).
    pub(super) fn maybe_write(&mut self) {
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

    pub(super) fn on_capsule_written(
        &mut self,
        result: Result<capsule::Written, String>,
        last: capsule::Last,
    ) {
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
    pub(super) fn on_restored(&mut self, outcome: RestoreOutcome) {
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
}
