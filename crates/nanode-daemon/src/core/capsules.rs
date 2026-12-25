//! When capsules are written, and what a restored one hands the core
//! (capsule.md). The writing and restoring itself is `capsule/`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nanode_proto::capsule::EnvPart;
use nanode_proto::daemon::{CapsuleWriteResult, DaemonToControl, Response, Restore, RestoreDone};
use nanode_proto::events::NoticeLevel;
use nanode_proto::{ErrorInfo, codes};
use tokio::sync::mpsc;

use super::events::note_unsaved;
use super::requests::CapsuleCall;
use super::{Core, Internal};
use crate::capsule::schedule::Schedule;
use crate::{capsule, gitsetup, messages};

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

/// Where `welcome.restore` stands.
pub(super) enum Restoring {
    /// None was asked for.
    No,
    /// Set-up is to do it.
    Asked(Box<Restore>),
    UnderWay,
    /// How it ended, said again while the control plane asks.
    Done(RestoreDone),
}

/// A `capsule.write` waiting for its answer: the connection it came on
/// and its id there.
type WriteWaiter = (u64, u64);

/// When capsules are written: the writes asked for, and whether the
/// workspace may have changed since the last one.
pub(super) struct Captures {
    writes: Schedule<WriteWaiter>,
    /// What is remembered of the last capsule; a running write holds it.
    last: Option<capsule::Last>,
    /// The writer's requests to the control plane, for the core to make.
    calls: mpsc::UnboundedSender<CapsuleCall>,
    /// When the last write started.
    started_at: Instant,
    /// Counts what may have changed the workspace (turns, recorded steps);
    /// `captured` is the count the last good capsule saw, `writing` the
    /// count when the running write started.
    changes: u64,
    captured: u64,
    writing: u64,
}

impl Captures {
    pub(super) fn new(last: capsule::Last, calls: mpsc::UnboundedSender<CapsuleCall>) -> Self {
        Self {
            writes: Schedule::default(),
            last: Some(last),
            calls,
            started_at: Instant::now(),
            changes: 0,
            captured: 0,
            writing: 0,
        }
    }

    /// The workspace may have changed.
    pub(super) fn changed(&mut self) {
        self.changes += 1;
    }

    pub(super) fn is_writing(&self) -> bool {
        self.writes.is_running()
    }

    /// Whether the last write started `interval` ago or longer and no other
    /// runs or waits.
    pub(super) fn due(&self, interval: Duration, now: Instant) -> bool {
        now.duration_since(self.started_at) >= interval
            && !self.writes.is_running()
            && !self.writes.is_pending()
    }

    /// The connection that asked for writes is gone: nobody is answered.
    pub(super) fn forget_waiters(&mut self) {
        self.writes.drain_waiters();
    }
}

impl Core {
    /// Whether the workspace may have changed since the last capsule.
    pub(super) fn dirty(&self) -> bool {
        self.turn.is_some() || self.captures.changes != self.captures.captured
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
            harness_version: self.harness_version(),
            redactor: self.redactor.clone(),
            file_cap,
            total_cap,
            blob_cap,
            capsule_cap,
            session_segment: capsule::session_segment(&config.limits),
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
        (self.restore_failed() || self.shutdown_requested).then(|| {
            Response::failure(
                id,
                ErrorInfo::new(codes::INTERNAL, "no capsule can be written now"),
            )
        })
    }

    fn restore_failed(&self) -> bool {
        matches!(&self.restoring, Restoring::Done(done) if !done.ok)
    }

    /// Asks for a capsule write; `request` is a `capsule.write` to answer
    /// when it ends, `repair` one that must not be skipped.
    pub(super) fn ask_write(&mut self, request: Option<u64>, repair: bool) {
        self.captures
            .writes
            .ask(request.map(|id| (self.link.generation, id)), repair);
        self.maybe_write();
    }

    /// Starts the next write when one is asked for, none runs, and the
    /// workspace is ready (set-up and any restore are over).
    pub(super) fn maybe_write(&mut self) {
        if !self.setup_done
            || matches!(self.restoring, Restoring::UnderWay)
            || self.restore_failed()
            || self.shutdown_requested
        {
            return;
        }
        let Some(ctx) = self.capsule_ctx() else {
            return;
        };
        let Some(repair) = self.captures.writes.next() else {
            return;
        };
        let last = self.captures.last.take().unwrap_or_default();
        let marks = capsule::Marks {
            at_seq: self.acked_seq,
            last_input_seq: self.mark.mark(),
            consumed_input_seqs: self.mark.consumed_above(),
            steps: self.mark.setup_steps().to_vec(),
            running_tasks: self.mark.running_tasks().to_vec(),
        };
        self.captures.writing = self.captures.changes;
        self.captures.started_at = Instant::now();
        let caller = capsule::Caller {
            tx: self.captures.calls.clone(),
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
        self.captures.last = Some(last);
        let waiters = self.captures.writes.finished();
        let answer = match &result {
            Ok(capsule::Written::Committed { n, uploaded }) => {
                tracing::info!(n, uploaded, "capsule written");
                self.captures.captured = self.captures.writing;
                Ok(CapsuleWriteResult {
                    capsule_n: *n,
                    skipped: false,
                })
            }
            Ok(capsule::Written::Skipped { n }) => {
                tracing::info!(n, "nothing changed since the last capsule");
                self.captures.captured = self.captures.writing;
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
            if conn != self.link.generation {
                continue;
            }
            let res = messages::answer(id, answer.clone());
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
        let done = match outcome.result {
            Ok(restored) => {
                note_unsaved(self.mark.restore(
                    outcome.n,
                    outcome.last_input_seq,
                    &outcome.consumed_input_seqs,
                    &outcome.env.installed.steps,
                    &outcome.running_tasks,
                ));
                // What the capsule's machine ran is gone with it.
                self.adopt_gone_tasks();
                self.captures.last = Some(capsule::Last {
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
                self.start_harness();
                done
            }
            Err(e) => {
                tracing::error!(error = %e, "the restore failed");
                self.harness.block();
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
        self.restoring = Restoring::Done(done.clone());
        if self.link.ready {
            self.send(DaemonToControl::RestoreDone(done));
        }
    }
}
