//! Background tasks (decision 0026; harness-pi.md, Background tasks;
//! daemon-protocol.md, Background tasks): plain processes the daemon runs
//! beside the agent, a test run, a build, a dev server. The agent starts one
//! and keeps working; it is told when the task ends.
//!
//! A task is `bash -c <command>` as the agent user, in the harness's
//! directory and with the environment the agent's shell gets, in a process
//! group of its own, with standard input `/dev/null`. Every process of it
//! carries [`procs::MARK_VAR`] `<machine key>-task-<id>`, so its whole tree
//! is found and ended, and a daemon that starts after one that was killed
//! finds what that one left (the terminals' sweep of the machine key covers
//! it too). Standard output and error go, merged, to a log file under
//! `$NANODE_HOME/tasks/` that the agent user can read and not write (root
//! writes it, in a directory of root's), capped at [`LOG_CAP`], and to an
//! in-memory tail of the last [`TAIL`] bytes.
//!
//! The registry (every task the daemon remembers, the running ones and the
//! last [`MAX_ENDED`] ended ones, with the notices not yet given) is kept in
//! `run/tasks.json`, root's only, so that a daemon that starts reports the
//! tasks an earlier one left running as `lost`.
//!
//! The agent hears that a task ended through notices: one per ended task,
//! but none for a task it stopped itself. A notice is given once, at the
//! first of: the agent's next tool result ([`Tasks::take_notes`]), the end
//! of its run ([`Tasks::settle`], which holds the run open while a task
//! started with `notify` runs), the start of its next run.
//!
//! Local socket methods (the extension's):
//!
//! | `method` | `params` | `result` |
//! |---|---|---|
//! | `task.start` | `command`, `title?`, `notify?` (default true), `timeout_secs?`, `item_id?` | `task_id`, `log_path`, `text` |
//! | `task.output` | `task_id?` | `text`, and `task` (`TaskInfo`) with an id |
//! | `task.stop` | `task_id` | `text`, `task` |
//! | `notes.settle` | `hold?` (default true) | `text`, empty for nothing; held while a `notify` task runs (see [`Tasks::settle`]) |

use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::daemon::{TaskRead, TaskReadResult};
use nanode_proto::events::{TaskEndStatus, TaskEnded, TaskStarted, TaskStoppedBy};
use nanode_proto::{ErrorInfo, TaskInfo, TaskState, codes};
use nix::sys::signal::Signal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use crate::redact::Redactor;
use crate::socket::LocalReply;
use crate::term::EnvFn;
use crate::term::procs::{self, Target};
use crate::users::Runner;

/// At most this many tasks run at once on a machine.
pub const MAX_RUNNING: usize = 8;
/// The registry remembers this many ended tasks; an older one is forgotten
/// and its log deleted.
pub const MAX_ENDED: usize = 32;
/// A task's log file stops growing here.
pub const LOG_CAP: u64 = 16 * 1024 * 1024;
/// The last bytes of a task's output kept in memory.
pub const TAIL: usize = 256 * 1024;
/// The most output in one tool result or notice.
pub const RESULT_CAP: usize = 24 * 1024;
/// How long one wait at the end of a run lasts at most.
pub const HOLD: Duration = Duration::from_secs(30 * 60);
/// How long a task's processes have after SIGTERM before SIGKILL.
pub const GRACE: Duration = Duration::from_secs(3);

/// The socket method that waits at the end of a run.
pub const SETTLE: &str = "notes.settle";

/// The first line of every notice.
pub const NOTICE_HEADER: &str = "[Nanode notice: automated, not a message from the user]";

/// The line a log ends with once it reached its cap.
const CAP_MARKER: &str = "\n[nanode: this log reached its size limit; later output is not in this file]\n";

/// After a task's process exited, how long what it printed last is read.
const DRAIN: Duration = Duration::from_secs(2);
/// How long a stop waits for the task to end.
const STOP_WAIT: Duration = Duration::from_secs(30);
/// The last lines of output a notice quotes, and their bytes at most.
const NOTICE_LINES: usize = 30;
const NOTICE_BYTES: usize = 4 * 1024;
/// The longest command taken.
const MAX_COMMAND: usize = 16 * 1024;
/// The shell, by a fixed path the agent cannot change.
const BASH: &str = "/bin/bash";

/// The limits; tests shorten them.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_running: usize,
    pub max_ended: usize,
    pub log_cap: u64,
    pub tail: usize,
    pub result_cap: usize,
    pub hold: Duration,
    pub grace: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_running: MAX_RUNNING,
            max_ended: MAX_ENDED,
            log_cap: LOG_CAP,
            tail: TAIL,
            result_cap: RESULT_CAP,
            hold: HOLD,
            grace: GRACE,
        }
    }
}

/// What happens to tasks, for the core to append as events.
#[derive(Clone, Debug)]
pub enum Report {
    Started(TaskStarted),
    Ended(TaskEnded),
}

type ReportFn = Arc<dyn Fn(Report) + Send + Sync>;

/// Whether `method` is one of the agent's task methods served here
/// ([`Tasks::call`]); [`SETTLE`] is served by [`serve_settle`].
pub fn serves(method: &str) -> bool {
    matches!(method, "task.start" | "task.output" | "task.stop")
}

/// The machine's background tasks. Cheap to clone.
#[derive(Clone)]
pub struct Tasks {
    inner: Arc<Inner>,
}

struct Inner {
    runner: Runner,
    secrets: EnvFn,
    /// `$NANODE_HOME/tasks`, where the logs are.
    dir: PathBuf,
    /// `run/tasks.json`.
    registry: PathBuf,
    /// This machine's part of the marks.
    key: String,
    limits: Limits,
    state: Mutex<State>,
    report: Mutex<Option<ReportFn>>,
    /// A task ended, a notice is waiting, or a hold must end.
    changed: Notify,
}

struct State {
    cwd: PathBuf,
    env: Vec<(String, String)>,
    /// In the order they started.
    tasks: Vec<Task>,
    stopped: bool,
    refusal: Option<String>,
    /// The core lets the end of a run be told what it waits for (the
    /// harness runs, no abort is under way, the daemon is not stopping).
    /// When it does not, a wait ends at once, empty, and takes nothing.
    deliver: bool,
    /// The core lets a run wait (as `deliver`, and no input is queued in
    /// the harness).
    hold_allowed: bool,
    /// Waits at the end of a run going on now.
    holding: usize,
    /// Ended tasks forgotten before the agent was told of them; said in the
    /// next notice.
    dropped: usize,
    /// Reports made before [`Tasks::report_to`].
    early: Vec<Report>,
}

struct Task {
    info: TaskInfo,
    item_id: Option<String>,
    stopped_by: Option<TaskStoppedBy>,
    log: PathBuf,
    timeout_secs: Option<u64>,
    tail: VecDeque<u8>,
    /// Bytes of output so far (the log may hold fewer).
    produced: u64,
    /// `produced` when the agent last read the task's output.
    read_at: u64,
    capped: bool,
    /// A `notify` task that still keeps a run open.
    holds: bool,
    /// What the agent is to be told of its end, until it is told.
    notice: Option<String>,
    /// Asks the task's pump to end it.
    stop: Option<watch::Sender<Option<Why>>>,
    /// It ran on a machine that is gone (a capsule restored on another
    /// machine listed it running): no log, no output.
    elsewhere: bool,
}

/// Why a task's processes were ended.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Why {
    Stop(Option<TaskStoppedBy>),
    Timeout,
}

/// A task as `run/tasks.json` keeps it.
#[derive(Serialize, Deserialize)]
struct Saved {
    info: TaskInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped_by: Option<TaskStoppedBy>,
    log: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
    /// Bytes of its log the agent read with `task_output`.
    #[serde(default)]
    read_at: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    elsewhere: bool,
}

/// `task.start` params.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct StartParams {
    pub command: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub notify: Option<bool>,
    #[serde(default)]
    pub timeout_secs: Option<f64>,
    #[serde(default)]
    pub item_id: Option<String>,
}

/// A task that started.
#[derive(Clone, Debug)]
pub struct Started {
    pub task_id: String,
    pub log_path: PathBuf,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl State {
    fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.info.task_id == id)
    }

    fn task_mut(&mut self, id: &str) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| t.info.task_id == id)
    }

    fn running(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.info.state == TaskState::Running)
            .count()
    }
}

impl Tasks {
    /// Reads the registry an earlier daemon left: what it ran and this
    /// daemon cannot have is ended and remembered as `lost`, with a notice
    /// for the agent and a report once [`Tasks::report_to`] is called.
    /// Blocks briefly; called once, at start.
    pub fn new(runner: Runner, home: &Path, secrets: EnvFn, workspace: PathBuf, limits: Limits) -> Self {
        let run = crate::files::run_dir(home);
        let dir = home.join("tasks");
        if let Err(e) = make_dir(&dir) {
            tracing::warn!(error = %e, "cannot make the tasks' directory");
        }
        let key = procs::machine_key(&run);
        let tasks = Self {
            inner: Arc::new(Inner {
                runner,
                secrets,
                dir,
                registry: run.join("tasks.json"),
                key,
                limits,
                state: Mutex::new(State {
                    cwd: workspace,
                    env: Vec::new(),
                    tasks: Vec::new(),
                    stopped: false,
                    refusal: None,
                    deliver: false,
                    hold_allowed: false,
                    holding: 0,
                    dropped: 0,
                    early: Vec::new(),
                }),
                report: Mutex::new(None),
                changed: Notify::new(),
            }),
        };
        tasks.load();
        tasks
    }

    fn load(&self) {
        let inner = &self.inner;
        // Whatever an earlier daemon's tasks left goes, recorded or not.
        if procs::end_now(&Target {
            sid: None,
            group: None,
            mark: format!("{}-task-", inner.key),
            prefix: true,
        }) {
            tracing::warn!("ended what a previous daemon's background tasks left running");
        }
        let saved: Vec<Saved> = match std::fs::read(&inner.registry) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "the tasks' registry does not parse; it is dropped");
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        let now = Utc::now();
        let mut st = lock(&inner.state);
        for s in saved {
            // What it printed is in its log: its end, for `task_output` and
            // a notice, and how much of it the agent read.
            let tail = read_tail(&s.log, inner.limits.tail);
            let logged = std::fs::metadata(&s.log).map_or(0, |m| m.len());
            let mut task = Task {
                info: s.info,
                item_id: s.item_id,
                stopped_by: s.stopped_by,
                log: s.log,
                timeout_secs: s.timeout_secs,
                tail,
                produced: logged,
                read_at: s.read_at.min(logged),
                capped: false,
                holds: false,
                notice: s.notice,
                stop: None,
                elsewhere: s.elsewhere,
            };
            task.info.output_bytes = logged;
            if task.info.state == TaskState::Running {
                task.info.state = TaskState::Lost;
                task.info.ended_at = Some(now);
                task.info.exit_code = None;
                task.notice = Some(notice_section(&task, TaskEndStatus::Lost));
                let duration_ms = duration_ms(task.info.started_at, now);
                tracing::warn!(task_id = %task.info.task_id, "a background task an earlier daemon ran is lost");
                st.early.push(Report::Ended(TaskEnded {
                    task_id: task.info.task_id.clone(),
                    status: TaskEndStatus::Lost,
                    exit_code: None,
                    stopped_by: None,
                    duration_ms,
                }));
            }
            st.tasks.push(task);
        }
        let forgotten = forget(&mut st, inner.limits.max_ended);
        // Logs no task in the registry names.
        let kept: Vec<PathBuf> = st.tasks.iter().map(|t| t.log.clone()).collect();
        if let Ok(entries) = std::fs::read_dir(&inner.dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !kept.contains(&path) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        for log in forgotten {
            let _ = std::fs::remove_file(log);
        }
        self.save(&st);
    }

    /// Where tasks report starting and ending. Reports made before (tasks
    /// found lost at start) are made now.
    pub fn report_to(&self, f: impl Fn(Report) + Send + Sync + 'static) {
        let f: ReportFn = Arc::new(f);
        // Under the state lock (taken first, as in `report`): the reports
        // kept so far go before any new one.
        let mut st = lock(&self.inner.state);
        *lock(&self.inner.report) = Some(f.clone());
        for report in std::mem::take(&mut st.early) {
            f(report);
        }
    }

    /// The tasks a restored capsule's machine was running (`state.json`,
    /// from the manifest) that this registry does not know: they ran on a
    /// machine that is gone. Each is remembered `lost`, reported, and the
    /// agent told at its next run, as a task an earlier daemon on this
    /// machine left running. A task the registry knows is left as it is.
    pub fn adopt_gone(&self, recorded: &[nanode_proto::capsule::RunningTask]) {
        let now = Utc::now();
        let mut st = lock(&self.inner.state);
        let mut adopted = 0;
        for r in recorded {
            if !is_task_id(&r.task_id) || st.task(&r.task_id).is_some() {
                continue;
            }
            let mut task = Task {
                info: TaskInfo {
                    task_id: r.task_id.clone(),
                    title: r.title.clone(),
                    command: r.command.clone(),
                    state: TaskState::Lost,
                    exit_code: None,
                    notify: r.notify,
                    started_at: r.started_at,
                    ended_at: Some(now),
                    output_bytes: 0,
                },
                item_id: None,
                stopped_by: None,
                log: self.inner.dir.join(format!("{}.log", r.task_id)),
                timeout_secs: None,
                tail: VecDeque::new(),
                produced: 0,
                read_at: 0,
                capped: false,
                holds: false,
                notice: None,
                stop: None,
                elsewhere: true,
            };
            task.notice = Some(notice_section(&task, TaskEndStatus::Lost));
            tracing::warn!(task_id = %r.task_id, "a background task ran on a machine that is gone; it is lost");
            self.report(
                &mut st,
                Report::Ended(TaskEnded {
                    task_id: r.task_id.clone(),
                    status: TaskEndStatus::Lost,
                    exit_code: None,
                    stopped_by: None,
                    duration_ms: duration_ms(r.started_at, now),
                }),
            );
            st.tasks.push(task);
            adopted += 1;
        }
        if adopted == 0 {
            return;
        }
        let forgotten = forget(&mut st, self.inner.limits.max_ended);
        self.save(&st);
        drop(st);
        remove_logs(forgotten);
        self.inner.changed.notify_waiters();
    }

    /// Reports `r`, under the state lock: a change of state and its report
    /// are seen together, so that whoever saw a task end (a stop, the end
    /// of a shutdown) finds its report already sent, and reports keep the
    /// order of the changes.
    fn report(&self, st: &mut State, r: Report) {
        let f = lock(&self.inner.report).clone();
        match f {
            Some(f) => f(r),
            None => st.early.push(r),
        }
    }

    /// The directory and environment tasks start with: the agent's shell's.
    pub fn set_base(&self, cwd: PathBuf, env: Vec<(String, String)>) {
        let mut st = lock(&self.inner.state);
        st.cwd = cwd;
        st.env = env;
    }

    /// No task is started from now on, for this reason: the agent's
    /// processes cannot run safely.
    pub fn refuse(&self, why: String) {
        lock(&self.inner.state).refusal = Some(why);
    }

    /// What the end of a run may do now ([`Tasks::settle`]): be told
    /// (`deliver`) and wait (`hold`). A wait that may no longer wait ends at
    /// once, empty; one that may no longer be told (an abort, the harness
    /// gone, the daemon stopping) takes nothing, so its notices stay for
    /// the next run.
    pub fn set_gate(&self, deliver: bool, hold: bool) {
        let hold = hold && deliver;
        let mut st = lock(&self.inner.state);
        let closed = (st.deliver && !deliver) || (st.hold_allowed && !hold);
        st.deliver = deliver;
        st.hold_allowed = hold;
        drop(st);
        if closed {
            self.inner.changed.notify_waiters();
        }
    }

    /// The running tasks no longer keep any run open (the user aborted the
    /// run that waited for them, or may have); they are still told of.
    pub fn stop_holding(&self) {
        let mut st = lock(&self.inner.state);
        for t in st.tasks.iter_mut().filter(|t| t.info.state == TaskState::Running) {
            t.holds = false;
        }
    }

    /// Whether a run is waiting for its tasks.
    pub fn holding(&self) -> bool {
        lock(&self.inner.state).holding > 0
    }

    /// Every task remembered, in the order they started.
    pub fn list(&self) -> Vec<TaskInfo> {
        lock(&self.inner.state)
            .tasks
            .iter()
            .map(|t| t.info.clone())
            .collect()
    }

    /// Task `id`'s mark.
    fn mark(&self, id: &str) -> String {
        format!("{}-task-{id}", self.inner.key)
    }

    /// Writes the registry. Under the state lock, so writes keep their order.
    fn save(&self, st: &State) {
        let saved: Vec<Saved> = st
            .tasks
            .iter()
            .map(|t| Saved {
                info: t.info.clone(),
                item_id: t.item_id.clone(),
                stopped_by: t.stopped_by.clone(),
                log: t.log.clone(),
                timeout_secs: t.timeout_secs,
                notice: t.notice.clone(),
                read_at: t.read_at,
                elsewhere: t.elsewhere,
            })
            .collect();
        let result = serde_json::to_vec(&saved)
            .map_err(std::io::Error::other)
            .and_then(|bytes| crate::files::write_atomic(&self.inner.registry, &bytes, 0o600));
        if let Err(e) = result {
            tracing::warn!(error = %e, "cannot save the tasks' registry");
        }
    }

    /// One of the agent's methods ([`serves`]).
    pub async fn call(&self, method: &str, params: &Value) -> LocalReply {
        let id = || {
            params
                .get("task_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        match method {
            "task.start" => {
                let p: StartParams = serde_json::from_value(params.clone()).map_err(|e| {
                    ErrorInfo::new(codes::INVALID_REQUEST, format!("bad task.start params: {e}"))
                })?;
                let notify = p.notify.unwrap_or(true);
                let started = self.start(p).await?;
                let log = started.log_path.display().to_string();
                let text = if notify {
                    format!(
                        "Started background task {} (log: {log}). You are told when it ends, and your turn stays \
                         open until then: carry on with other work, and do not poll or sleep to wait for it.",
                        started.task_id
                    )
                } else {
                    format!(
                        "Started background task {} (log: {log}). It runs until it exits or you stop it with \
                         task_stop; you are told if it exits by itself.",
                        started.task_id
                    )
                };
                Ok(json!({"task_id": started.task_id, "log_path": log, "text": text}))
            }
            "task.output" => self.output(id()),
            "task.stop" => {
                let id = id().ok_or_else(|| ErrorInfo::new(codes::INVALID_REQUEST, "task_id is required"))?;
                let info = self.stop(id, Some(TaskStoppedBy::Agent)).await?;
                let text = {
                    let mut st = lock(&self.inner.state);
                    let text = st.task(id).map(|t| describe_end(t, true)).unwrap_or_default();
                    // Its end is in this answer: no notice says it again.
                    if let Some(task) = st.task_mut(id)
                        && task.notice.take().is_some()
                    {
                        self.save(&st);
                    }
                    text
                };
                Ok(json!({"text": text, "task": info}))
            }
            other => Err(ErrorInfo::new(
                codes::UNKNOWN_METHOD,
                format!("unknown method {other}"),
            )),
        }
    }

    /// Starts a task. Must run on one of the runtime's worker threads, not
    /// a blocking one: the agent user's child dies with the thread that
    /// started it (`setpriv --pdeathsig`).
    pub async fn start(&self, p: StartParams) -> Result<Started, ErrorInfo> {
        let command = p.command.trim_end().to_owned();
        if command.trim().is_empty() || command.len() > MAX_COMMAND {
            return Err(ErrorInfo::new(
                codes::INVALID_REQUEST,
                format!("command must be a non-empty string of at most {MAX_COMMAND} bytes"),
            ));
        }
        let timeout = match p.timeout_secs {
            None => None,
            Some(t) if t.is_finite() && t > 0.0 && t <= 7.0 * 86_400.0 => Some(Duration::from_secs_f64(t)),
            Some(_) => {
                return Err(ErrorInfo::new(
                    codes::INVALID_REQUEST,
                    "timeout_secs must be a positive number of seconds, at most a week",
                ));
            }
        };
        let notify = p.notify.unwrap_or(true);
        // The id of the tool call's item, as its events name it.
        let item_id = p
            .item_id
            .as_deref()
            .filter(|i| !i.is_empty())
            .map(crate::items::item_id);
        let title = p
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map_or_else(
                || shown(&command, 80),
                |t| nanode_proto::text::cut_to_chars(t, 200).to_owned(),
            );
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        if st.stopped {
            return Err(ErrorInfo::new(codes::INTERNAL, "the daemon is stopping"));
        }
        if let Some(why) = &st.refusal {
            return Err(ErrorInfo::new(codes::INTERNAL, why.clone()));
        }
        if st.running() >= inner.limits.max_running {
            return Err(ErrorInfo::new(
                codes::QUOTA_EXCEEDED,
                format!(
                    "{} background tasks are already running, the most a machine runs; stop one with task_stop \
                     or wait for one to end",
                    inner.limits.max_running
                ),
            ));
        }
        let id = loop {
            let id = new_id();
            if st.task(&id).is_none() && !inner.dir.join(format!("{id}.log")).exists() {
                break id;
            }
        };
        let log_path = inner.dir.join(format!("{id}.log"));
        let mut env = st.env.clone();
        // A secret never replaces what the machine set itself.
        for (name, value) in (inner.secrets)() {
            if !env.iter().any(|(n, _)| *n == name) {
                env.push((name, value));
            }
        }
        // Nobody reads its screen and nobody answers its prompts.
        for (name, value) in [
            ("PAGER", "cat"),
            ("GIT_PAGER", "cat"),
            ("GIT_TERMINAL_PROMPT", "0"),
        ] {
            env.retain(|(n, _)| n != name);
            env.push((name.to_owned(), value.to_owned()));
        }
        env.push((procs::MARK_VAR.to_owned(), self.mark(&id)));
        let spawned = spawn(&inner.runner, &st.cwd, &env, &command, &log_path).map_err(|e| {
            let _ = std::fs::remove_file(&log_path);
            ErrorInfo::new(codes::INTERNAL, format!("cannot start the task: {e:#}"))
        })?;
        let (stop_tx, stop_rx) = watch::channel(None);
        st.tasks.push(Task {
            info: TaskInfo {
                task_id: id.clone(),
                title: title.clone(),
                command: command.clone(),
                state: TaskState::Running,
                exit_code: None,
                notify,
                started_at: Utc::now(),
                ended_at: None,
                output_bytes: 0,
            },
            item_id: item_id.clone(),
            stopped_by: None,
            log: log_path.clone(),
            timeout_secs: timeout.map(|t| t.as_secs().max(1)),
            tail: VecDeque::new(),
            produced: 0,
            read_at: 0,
            capped: false,
            holds: notify,
            notice: None,
            stop: Some(stop_tx),
            elsewhere: false,
        });
        let forgotten = forget(&mut st, inner.limits.max_ended);
        self.save(&st);
        // Before its pump can report its end.
        self.report(
            &mut st,
            Report::Started(TaskStarted {
                task_id: id.clone(),
                title,
                command,
                notify,
                item_id,
            }),
        );
        drop(st);
        remove_logs(forgotten);
        tracing::info!(task_id = %id, pid = ?spawned.pid, notify, "background task started");
        tokio::spawn(self.clone().pump(id.clone(), spawned, stop_rx, timeout));
        Ok(Started {
            task_id: id,
            log_path,
        })
    }

    /// Reads a task's output into its tail and log, ends it when asked or
    /// at its timeout, and records its end.
    async fn pump(
        self,
        id: String,
        spawned: Spawned,
        mut stop: watch::Receiver<Option<Why>>,
        timeout: Option<Duration>,
    ) {
        let Spawned {
            mut child,
            mut reader,
            log,
            pid,
        } = spawned;
        let mut log = Some(tokio::fs::File::from_std(log));
        let mark = self.mark(&id);
        let grace = self.inner.limits.grace;
        let mut buf = vec![0u8; 16 * 1024];
        let mut eof = false;
        let mut stop_open = true;
        let mut why: Option<Why> = None;
        let mut kill_at: Option<Instant> = None;
        let deadline = timeout.map(|t| Instant::now() + t);
        let status = loop {
            let timer = if why.is_none() { deadline } else { None };
            let timer = async move {
                match timer {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            let killer = async move {
                match kill_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                read = reader.read(&mut buf), if !eof => match read {
                    Ok(0) | Err(_) => eof = true,
                    Ok(n) => self.write_output(&id, &buf[..n], &mut log).await,
                },
                status = child.wait() => break status.ok(),
                changed = stop.changed(), if stop_open && why.is_none() => {
                    let asked = match changed {
                        Ok(()) => stop.borrow_and_update().clone(),
                        Err(_) => {
                            stop_open = false;
                            None
                        }
                    };
                    if let Some(asked) = asked {
                        why = Some(asked);
                        signal(Target::task(pid, mark.clone()), Signal::SIGTERM).await;
                        kill_at = Some(Instant::now() + grace);
                    }
                }
                () = timer => {
                    tracing::info!(task_id = %id, "a background task ran past its timeout");
                    why = Some(Why::Timeout);
                    signal(Target::task(pid, mark.clone()), Signal::SIGTERM).await;
                    kill_at = Some(Instant::now() + grace);
                }
                () = killer => {
                    procs::end(Target::task(pid, mark.clone())).await;
                    kill_at = None;
                }
            }
        };
        // Its leader is reaped: from here its processes are found by the
        // mark alone. What it left goes too, after what is left of the
        // grace a stop gave it.
        let marked = Target::task(None, mark);
        if let Some(at) = kill_at {
            wait_gone(marked.clone(), at).await;
        }
        procs::end(marked).await;
        let drain_until = Instant::now() + DRAIN;
        while !eof {
            match tokio::time::timeout_at(drain_until, reader.read(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => self.write_output(&id, &buf[..n], &mut log).await,
                _ => eof = true,
            }
        }
        if let Some(file) = log.as_mut() {
            let _ = file.flush().await;
        }
        self.finish(&id, why, status);
    }

    /// Output of task `id`: to its tail, and to its log up to the cap.
    async fn write_output(&self, id: &str, bytes: &[u8], log: &mut Option<tokio::fs::File>) {
        let limits = &self.inner.limits;
        let (take, marker) = {
            let mut st = lock(&self.inner.state);
            let Some(task) = st.task_mut(id) else {
                return;
            };
            task.tail.extend(bytes);
            let over = task.tail.len().saturating_sub(limits.tail);
            task.tail.drain(..over);
            task.produced += bytes.len() as u64;
            let room =
                usize::try_from(limits.log_cap.saturating_sub(task.info.output_bytes)).unwrap_or(usize::MAX);
            let take = room.min(bytes.len());
            let marker = take < bytes.len() && !task.capped;
            if marker {
                task.capped = true;
            }
            (take, marker)
        };
        let Some(file) = log.as_mut() else {
            return;
        };
        // Only what is in the file counts: `task.read` offsets are offsets
        // into it.
        let mut logged = 0;
        let mut written = file.write_all(&bytes[..take]).await;
        if written.is_ok() {
            logged += take;
            if marker {
                written = file.write_all(CAP_MARKER.as_bytes()).await;
                if written.is_ok() {
                    logged += CAP_MARKER.len();
                }
            }
        }
        if logged > 0
            && let Some(task) = lock(&self.inner.state).task_mut(id)
        {
            task.info.output_bytes += logged as u64;
        }
        if let Err(e) = written {
            tracing::warn!(task_id = %id, error = %e, "cannot write a background task's log; its output goes on in memory only");
            *log = None;
        }
    }

    /// Records the end of task `id`.
    fn finish(&self, id: &str, why: Option<Why>, status: Option<std::process::ExitStatus>) {
        let (state, end, exit_code, stopped_by) = match why {
            Some(Why::Stop(by)) => (TaskState::Stopped, TaskEndStatus::Stopped, None, by),
            Some(Why::Timeout) => (TaskState::TimedOut, TaskEndStatus::TimedOut, None, None),
            None => (
                TaskState::Exited,
                TaskEndStatus::Exited,
                status.map(exit_code),
                None,
            ),
        };
        let now = Utc::now();
        let forgotten = {
            let mut st = lock(&self.inner.state);
            let Some(task) = st.task_mut(id) else {
                return;
            };
            task.info.state = state;
            task.info.exit_code = exit_code;
            task.info.ended_at = Some(now);
            task.stopped_by = stopped_by.clone();
            task.holds = false;
            task.stop = None;
            // The agent knows of the end of a task it stopped itself.
            task.notice =
                (stopped_by != Some(TaskStoppedBy::Agent)).then(|| notice_section(task, end.clone()));
            let report = TaskEnded {
                task_id: id.to_owned(),
                status: end,
                exit_code,
                stopped_by,
                duration_ms: duration_ms(task.info.started_at, now),
            };
            let forgotten = forget(&mut st, self.inner.limits.max_ended);
            self.save(&st);
            tracing::info!(task_id = %id, status = %report.status, exit_code = ?report.exit_code, "background task ended");
            self.report(&mut st, Report::Ended(report));
            forgotten
        };
        remove_logs(forgotten);
        self.inner.changed.notify_waiters();
    }

    /// `task.output`: task `id`'s output since the agent last read it, and
    /// its state; with no id, the list of tasks.
    fn output(&self, id: Option<&str>) -> LocalReply {
        let mut st = lock(&self.inner.state);
        let Some(id) = id else {
            let now = Utc::now();
            let mut text = String::new();
            if st.tasks.is_empty() {
                text.push_str("No background tasks.");
            } else {
                text.push_str("Background tasks:\n");
                for t in &st.tasks {
                    let log = if t.elsewhere {
                        "its output is gone".to_owned()
                    } else {
                        format!("log {}", t.log.display())
                    };
                    text.push_str(&format!(
                        "- {} `{}`: {}; {log}\n",
                        t.info.task_id,
                        shown(&t.info.command, 120),
                        state_phrase(t, now),
                    ));
                }
            }
            return Ok(json!({ "text": cut_tail(&text, self.inner.limits.result_cap) }));
        };
        let cap = self.inner.limits.result_cap;
        let Some(task) = st.task_mut(id) else {
            return Err(not_found(id));
        };
        if task.elsewhere {
            let text = format!(
                "Task {} (`{}`) {}. Its output is gone. Start it again if it is still needed.",
                task.info.task_id,
                shown(&task.info.command, 200),
                GONE_ELSEWHERE
            );
            let info = task.info.clone();
            if task.notice.take().is_some() {
                self.save(&st);
            }
            return Ok(json!({ "text": text, "task": info }));
        }
        let new = task.produced.saturating_sub(task.read_at);
        // The new bytes still in memory, the end of them that fits; what
        // is not shown counted in bytes of output.
        let held = usize::try_from(new).unwrap_or(usize::MAX).min(task.tail.len());
        let bytes: Vec<u8> = task.tail.range(task.tail.len() - held..).copied().collect();
        let (shown_output, used) = lossy_tail(&bytes, cap.saturating_sub(1024));
        let not_shown = new.saturating_sub(used as u64);
        task.read_at = task.produced;
        let mut text = format!(
            "Task {} (`{}`) {}.\n",
            task.info.task_id,
            shown(&task.info.command, 200),
            state_phrase(task, Utc::now())
        );
        if new == 0 {
            text.push_str("No new output since your last read.\n");
        } else {
            if not_shown > 0 {
                text.push_str(&format!(
                    "[{not_shown} earlier bytes of new output are not shown here; the whole output is in the log]\n"
                ));
            }
            text.push_str("New output since your last read:\n");
            text.push_str(&shown_output);
            if !shown_output.ends_with('\n') {
                text.push('\n');
            }
        }
        text.push_str(&format!("Log: {}", task.log.display()));
        let ended = task.info.state != TaskState::Running;
        let info = task.info.clone();
        // An end this answer shows is not given again as a notice.
        if ended {
            task.notice = None;
        }
        // How much was read is kept, for a daemon that starts after this one.
        self.save(&st);
        Ok(json!({ "text": text, "task": info }))
    }

    /// Ends task `id` and waits until it has ended; a task that has ended
    /// is answered as it is.
    pub async fn stop(&self, id: &str, by: Option<TaskStoppedBy>) -> Result<TaskInfo, ErrorInfo> {
        let ended = self.inner.changed.notified();
        tokio::pin!(ended);
        ended.as_mut().enable();
        {
            let st = lock(&self.inner.state);
            let task = st.task(id).ok_or_else(|| not_found(id))?;
            if task.info.state != TaskState::Running {
                return Ok(task.info.clone());
            }
            if let Some(stop) = &task.stop {
                stop.send_if_modified(|why| {
                    if why.is_none() {
                        *why = Some(Why::Stop(by.clone()));
                        true
                    } else {
                        false
                    }
                });
            }
        }
        let deadline = Instant::now() + STOP_WAIT;
        loop {
            {
                let st = lock(&self.inner.state);
                let task = st.task(id).ok_or_else(|| not_found(id))?;
                if task.info.state != TaskState::Running {
                    return Ok(task.info.clone());
                }
            }
            if tokio::time::timeout_at(deadline, ended.as_mut()).await.is_err() {
                let st = lock(&self.inner.state);
                let task = st.task(id).ok_or_else(|| not_found(id))?;
                return Ok(task.info.clone());
            }
            ended.set(self.inner.changed.notified());
            ended.as_mut().enable();
        }
    }

    /// Ends every running task (as the machine, `stopped` with no one
    /// named) and waits until they have ended.
    pub async fn end_all(&self) {
        let running: Vec<String> = lock(&self.inner.state)
            .tasks
            .iter()
            .filter(|t| t.info.state == TaskState::Running)
            .map(|t| t.info.task_id.clone())
            .collect();
        let stops = running.iter().map(|id| self.stop(id, None));
        futures_util::future::join_all(stops).await;
    }

    /// `shutdown`: no task starts from now on, no run waits, and every
    /// running task is ended.
    pub async fn shutdown(&self) {
        {
            let mut st = lock(&self.inner.state);
            st.stopped = true;
            st.deliver = false;
            st.hold_allowed = false;
        }
        self.inner.changed.notify_waiters();
        self.end_all().await;
    }

    /// `task.read` (the control plane): bytes of task `id`'s log; with no
    /// offset, the last `limit`. The text is scrubbed of secrets.
    pub async fn read(&self, p: &TaskRead, redactor: &Redactor) -> Result<TaskReadResult, ErrorInfo> {
        let (log, total, state, exit_code) = {
            let st = lock(&self.inner.state);
            let task = st.task(&p.task_id).ok_or_else(|| not_found(&p.task_id))?;
            (
                task.log.clone(),
                task.info.output_bytes,
                task.info.state.clone(),
                task.info.exit_code,
            )
        };
        let limit = nanode_proto::common::task_read_limit(p.limit);
        if total == 0 {
            // Nothing logged (or no log: it ran on a machine that is gone).
            return Ok(TaskReadResult {
                text: String::new(),
                offset: 0,
                next_offset: 0,
                total_bytes: 0,
                state,
                exit_code,
            });
        }
        let offset = match p.offset {
            Some(offset) => offset.min(total),
            None => total.saturating_sub(limit),
        };
        let want = limit.min(total - offset);
        // Read with the longest secret's length more on each side, so that
        // a secret only partly in the range is found whole and replaced.
        let margin = redactor.longest() as u64;
        let from = offset.saturating_sub(margin);
        let window_len = (offset - from) + want + margin;
        let window = tokio::task::spawn_blocking(move || read_at(&log, from, window_len))
            .await
            .map_err(|e| ErrorInfo::new(codes::INTERNAL, format!("reading the log: {e}")))?
            .map_err(|e| ErrorInfo::new(codes::INTERNAL, format!("reading the log: {e}")))?;
        let lead = usize::try_from(offset - from)
            .unwrap_or(usize::MAX)
            .min(window.len());
        let got = usize::try_from(want)
            .unwrap_or(usize::MAX)
            .min(window.len() - lead);
        Ok(TaskReadResult {
            text: redactor.bytes_in(&window, lead..lead + got),
            offset,
            next_offset: offset + got as u64,
            total_bytes: total,
            state,
            exit_code,
        })
    }

    /// The notices not yet given, as one text (empty for none). At the
    /// start of a run (`at_start`) the tasks still running are listed too,
    /// so that the agent knows of them whatever it remembers.
    pub fn take_notes(&self, at_start: bool) -> String {
        let mut st = lock(&self.inner.state);
        let taken = take_notices(&mut st);
        if !taken.is_empty() {
            self.save(&st);
        }
        let mut sections = taken.sections();
        if at_start {
            let now = Utc::now();
            let running: Vec<String> = st
                .tasks
                .iter()
                .filter(|t| t.info.state == TaskState::Running)
                .map(|t| {
                    format!(
                        "- {} `{}`, running for {}{}",
                        t.info.task_id,
                        shown(&t.info.command, 120),
                        human(duration_ms(t.info.started_at, now)),
                        if t.info.notify {
                            "; you are told when it ends"
                        } else {
                            ""
                        }
                    )
                })
                .collect();
            if !running.is_empty() {
                sections.push(format!(
                    "Background tasks still running (task_output reads their output, task_stop ends them):\n{}",
                    running.join("\n")
                ));
            }
        }
        drop(st);
        join_notices(&sections, self.inner.limits.result_cap)
    }

    /// The end of a run (Pi's `agent_before_settle`): the notices not yet
    /// given, at once if there are any. Otherwise, with `hold`, while a
    /// task started with `notify` runs, waits until one of: a task ends
    /// (its notice), [`Limits::hold`] passes (a notice naming the tasks
    /// still running, which from then on keep no run open), or the core no
    /// longer lets the run wait ([`Tasks::set_gate`]: an input for the
    /// harness, an abort, the harness gone, the daemon stopping; empty).
    /// Empty when there is nothing to say and nothing to wait for. While
    /// the core lets nothing be told (an abort, the harness gone, the
    /// daemon stopping), empty, and the notices stay.
    #[cfg(test)]
    pub async fn settle(&self, hold: bool) -> String {
        self.settle_taking(hold).await.0
    }

    /// [`Tasks::settle`], with what it took, to be given back
    /// ([`Tasks::give_back`]) if the answer cannot be given. Pi's extension
    /// asks it over the socket (`notes.settle`); under Claude Code the
    /// core asks it itself at the end of a run.
    pub async fn settle_taking(&self, hold: bool) -> (String, Taken) {
        let deadline = Instant::now() + self.inner.limits.hold;
        let mut guard: Option<HoldGuard<'_>> = None;
        loop {
            let changed = self.inner.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut st = lock(&self.inner.state);
                if st.stopped || !st.deliver {
                    return (String::new(), Taken::default());
                }
                let taken = take_notices(&mut st);
                if !taken.is_empty() {
                    self.save(&st);
                    drop(st);
                    let text = join_notices(&taken.sections(), self.inner.limits.result_cap);
                    return (text, taken);
                }
                let waits = st
                    .tasks
                    .iter()
                    .filter(|t| t.holds && t.info.state == TaskState::Running)
                    .count();
                if !hold || !st.hold_allowed || waits == 0 {
                    return (String::new(), Taken::default());
                }
                if guard.is_none() {
                    st.holding += 1;
                    guard = Some(HoldGuard(&self.inner));
                    tracing::info!(tasks = waits, "a run waits for its background tasks");
                }
            }
            if tokio::time::timeout_at(deadline, changed.as_mut()).await.is_err() {
                return (self.hold_ended(), Taken::default());
            }
        }
    }

    /// Notices taken for an answer that could not be given: they wait
    /// again, for the next delivery. A task forgotten meanwhile is counted
    /// as one more dropped.
    pub fn give_back(&self, taken: Taken) {
        if taken.is_empty() {
            return;
        }
        let mut st = lock(&self.inner.state);
        st.dropped += taken.dropped;
        for (id, notice) in taken.notices {
            match st.task_mut(&id) {
                Some(task) if task.notice.is_none() => task.notice = Some(notice),
                Some(_) => {}
                None => st.dropped += 1,
            }
        }
        self.save(&st);
        tracing::info!("background task notices kept for a later delivery");
    }

    /// A wait reached [`Limits::hold`]: the tasks that held it no longer
    /// hold any run, and the agent is told.
    fn hold_ended(&self) -> String {
        let mut st = lock(&self.inner.state);
        let now = Utc::now();
        let mut lines = Vec::new();
        for t in st
            .tasks
            .iter_mut()
            .filter(|t| t.holds && t.info.state == TaskState::Running)
        {
            t.holds = false;
            lines.push(format!(
                "- {} `{}`, running for {}",
                t.info.task_id,
                shown(&t.info.command, 120),
                human(duration_ms(t.info.started_at, now))
            ));
        }
        drop(st);
        if lines.is_empty() {
            return String::new();
        }
        tracing::info!(
            tasks = lines.len(),
            "a run stopped waiting for its background tasks"
        );
        let minutes = self.inner.limits.hold.as_secs() / 60;
        join_notices(
            &[format!(
                "These background tasks are still running after {minutes} minutes of waiting, and no longer keep \
                 your turn open:\n{}\nYou are still told when each ends: at a later tool result, or at the start \
                 of your next turn. Use task_output to look at one, task_stop to end one.",
                lines.join("\n")
            )],
            self.inner.limits.result_cap,
        )
    }
}

/// Counts a wait while it lasts.
struct HoldGuard<'a>(&'a Inner);

impl Drop for HoldGuard<'_> {
    fn drop(&mut self) {
        let mut st = lock(&self.0.state);
        st.holding = st.holding.saturating_sub(1);
    }
}

/// `notes.settle` on the local socket: answered by [`Tasks::settle`]; a
/// client that closes its side gives up the wait.
pub async fn serve_settle<R, W>(
    tasks: &Tasks,
    params: Value,
    mut read: R,
    mut write: W,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let hold = params.get("hold").and_then(Value::as_bool).unwrap_or(true);
    let settle = tasks.settle_taking(hold);
    tokio::pin!(settle);
    let mut buf = [0u8; 256];
    loop {
        tokio::select! {
            (text, taken) = &mut settle => {
                let body = json!({"ok": true, "result": {"text": text}});
                let sent = match write.write_all(format!("{body}\n").as_bytes()).await {
                    Ok(()) => write.shutdown().await,
                    Err(e) => Err(e),
                };
                if sent.is_err() {
                    // The run did not get them: the next delivery does.
                    tasks.give_back(taken);
                }
                return sent;
            }
            n = read.read(&mut buf) => {
                if matches!(n, Ok(0) | Err(_)) {
                    return Ok(());
                }
            }
        }
    }
}

/// A task's process as started.
struct Spawned {
    child: tokio::process::Child,
    reader: tokio::net::unix::pipe::Receiver,
    log: std::fs::File,
    /// Its pid, which is its process group's id.
    pid: Option<i32>,
}

/// Starts `bash -c <command>` as the agent user, in a process group of its
/// own, its output and errors into one pipe, and makes its log file.
fn spawn(
    runner: &Runner,
    cwd: &Path,
    env: &[(String, String)],
    command: &str,
    log_path: &Path,
) -> anyhow::Result<Spawned> {
    let log = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(log_path)?;
    // Not the umask's: readable by the agent user, written by root alone.
    log.set_permissions(std::fs::Permissions::from_mode(0o644))?;
    let (read, write) = std::io::pipe()?;
    let errors = write.try_clone()?;
    let reader = tokio::net::unix::pipe::Receiver::from_owned_fd(OwnedFd::from(read))?;
    let mut cmd = runner.command(BASH, cwd);
    cmd.arg("-c")
        .arg(command)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::from(write))
        .stderr(Stdio::from(errors))
        .process_group(0)
        .kill_on_drop(false);
    let child = cmd.spawn()?;
    // The pipe's write ends are the child's alone from here.
    drop(cmd);
    let pid = child.id().and_then(|p| i32::try_from(p).ok());
    Ok(Spawned {
        child,
        reader,
        log,
        pid,
    })
}

/// `$NANODE_HOME/tasks`: root's, readable and traversable by everyone.
fn make_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))
}

/// Whether `id` is a task id as [`new_id`] makes them (a recorded one
/// names a log file).
fn is_task_id(id: &str) -> bool {
    id.strip_prefix("t-").is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 32
            && rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// A new task id: `t-` and six random lower-case base32 characters.
fn new_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut id = String::from("t-");
    for _ in 0..6 {
        id.push(char::from(ALPHABET[rand::random_range(0..ALPHABET.len())]));
    }
    id
}

/// Forgets the oldest ended tasks beyond `keep`; returns their logs. A
/// task whose notice the agent has not had is kept, up to `keep` more of
/// them; beyond that the oldest are forgotten and counted in
/// `State::dropped`, so that the next notice says so.
fn forget(st: &mut State, keep: usize) -> Vec<PathBuf> {
    let mut ended: Vec<(DateTime<Utc>, bool, String)> = st
        .tasks
        .iter()
        .filter(|t| t.info.state != TaskState::Running)
        .map(|t| {
            (
                t.info.ended_at.unwrap_or(t.info.started_at),
                t.notice.is_some(),
                t.info.task_id.clone(),
            )
        })
        .collect();
    if ended.len() <= keep {
        return Vec::new();
    }
    ended.sort_by_key(|(at, _, _)| *at);
    let mut remaining = ended.len();
    let mut gone: Vec<String> = Vec::new();
    // Those the agent was told of first, oldest first.
    for (_, _, id) in ended.iter().filter(|(_, pending, _)| !pending) {
        if remaining <= keep {
            break;
        }
        gone.push(id.clone());
        remaining -= 1;
    }
    // Those it was not, only beyond twice as many.
    for (_, _, id) in ended.iter().filter(|(_, pending, _)| *pending) {
        if remaining <= 2 * keep {
            break;
        }
        gone.push(id.clone());
        st.dropped += 1;
        remaining -= 1;
    }
    let mut logs = Vec::new();
    st.tasks.retain(|t| {
        if gone.contains(&t.info.task_id) {
            logs.push(t.log.clone());
            false
        } else {
            true
        }
    });
    logs
}

fn remove_logs(logs: Vec<PathBuf>) {
    if logs.is_empty() {
        return;
    }
    tokio::task::spawn_blocking(move || {
        for log in logs {
            let _ = std::fs::remove_file(log);
        }
    });
}

/// Notices taken from the tasks, for one delivery.
#[derive(Default)]
pub struct Taken {
    /// Task id and notice, oldest end first.
    notices: Vec<(String, String)>,
    /// Ended tasks forgotten before their notice was given.
    dropped: usize,
}

impl Taken {
    fn is_empty(&self) -> bool {
        self.notices.is_empty() && self.dropped == 0
    }

    /// What the agent is told, one section each.
    fn sections(&self) -> Vec<String> {
        let mut sections = Vec::new();
        if self.dropped > 0 {
            sections.push(format!(
                "{} earlier background tasks ended and are no longer remembered; task_output with no id lists \
                 the tasks still known.",
                self.dropped
            ));
        }
        sections.extend(self.notices.iter().map(|(_, n)| n.clone()));
        sections
    }
}

/// The notices waiting, oldest end first, each taken.
fn take_notices(st: &mut State) -> Taken {
    let mut waiting: Vec<(DateTime<Utc>, String, String)> = st
        .tasks
        .iter_mut()
        .filter_map(|t| {
            let at = t.info.ended_at.unwrap_or(t.info.started_at);
            t.notice.take().map(|n| (at, t.info.task_id.clone(), n))
        })
        .collect();
    waiting.sort_by_key(|(at, _, _)| *at);
    Taken {
        notices: waiting.into_iter().map(|(_, id, n)| (id, n)).collect(),
        dropped: std::mem::take(&mut st.dropped),
    }
}

/// Notices as the agent gets them: the header, then each, within `cap`
/// bytes. What does not fit is named, not quoted.
fn join_notices(sections: &[String], cap: usize) -> String {
    if sections.is_empty() {
        return String::new();
    }
    let mut text = String::from(NOTICE_HEADER);
    let mut left_out = 0;
    for section in sections {
        if left_out == 0 && text.len() + 2 + section.len() + 200 <= cap {
            text.push_str("\n\n");
            text.push_str(section);
        } else {
            left_out += 1;
        }
    }
    if left_out > 0 {
        text.push_str(&format!(
            "\n\n{left_out} more background task notices did not fit here; task_output with no id lists every task."
        ));
    }
    text
}

/// What the agent is told of a task's end.
fn notice_section(task: &Task, end: TaskEndStatus) -> String {
    if task.elsewhere {
        return format!(
            "Background task {} (`{}`) {}. Its output is gone. Start it again if it is still needed.",
            task.info.task_id,
            shown(&task.info.command, 200),
            GONE_ELSEWHERE
        );
    }
    let mut text = format!(
        "Background task {} (`{}`) {}.",
        task.info.task_id,
        shown(&task.info.command, 200),
        {
            let ran = human(duration_ms(
                task.info.started_at,
                task.info.ended_at.unwrap_or_else(Utc::now),
            ));
            match end {
                TaskEndStatus::Exited => match task.info.exit_code {
                    Some(code) => format!("exited with code {code} after {ran}"),
                    None => format!("exited after {ran}"),
                },
                TaskEndStatus::Stopped => match &task.stopped_by {
                    Some(TaskStoppedBy::User) => format!("was stopped by the user after {ran}"),
                    Some(TaskStoppedBy::Agent) => format!("was stopped by you after {ran}"),
                    _ => format!("was stopped by Nanode after {ran}, because the machine is stopping"),
                },
                TaskEndStatus::TimedOut => match task.timeout_secs {
                    Some(t) => format!("was stopped when it passed its timeout of {t} s"),
                    None => "was stopped when it passed its timeout".to_owned(),
                },
                TaskEndStatus::Lost => {
                    "is gone: the machine or Nanode's daemon restarted while it ran, and it no \
                                   longer runs"
                        .to_owned()
                }
                _ => format!("ended after {ran}"),
            }
        }
    );
    let lines = last_lines(&task.tail, NOTICE_LINES, NOTICE_BYTES);
    if lines.is_empty() {
        if task.produced == 0 && task.info.state != TaskState::Lost {
            text.push_str("\nIt printed nothing.");
        }
    } else {
        text.push_str("\nLast lines of its output:\n");
        text.push_str(&lines);
        if !lines.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("(end of output)");
    }
    text.push_str(&format!("\nFull log: {}", task.log.display()));
    text
}

/// What `task_stop` answers.
fn describe_end(task: &Task, stopped_here: bool) -> String {
    let now = Utc::now();
    let mut text = format!(
        "Task {} (`{}`) {}.",
        task.info.task_id,
        shown(&task.info.command, 200),
        state_phrase(task, now)
    );
    if stopped_here && task.info.state == TaskState::Exited {
        text.push_str(" It had already ended by itself.");
    }
    let lines = last_lines(&task.tail, NOTICE_LINES, NOTICE_BYTES);
    if !lines.is_empty() {
        text.push_str("\nLast lines of its output:\n");
        text.push_str(&lines);
        if !lines.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("(end of output)");
    }
    if task.elsewhere {
        text.push_str(" Its output is gone.");
    } else {
        text.push_str(&format!("\nLog: {}", task.log.display()));
    }
    text
}

/// "running for 1m 2s", "exited with code 0 after 3s", and so on.
/// How a task that ran on a machine that is gone ended.
const GONE_ELSEWHERE: &str =
    "is no longer running: the machine it ran on was replaced while this thread slept";

fn state_phrase(task: &Task, now: DateTime<Utc>) -> String {
    if task.elsewhere {
        return GONE_ELSEWHERE.to_owned();
    }
    let ran = human(duration_ms(
        task.info.started_at,
        task.info.ended_at.unwrap_or(now),
    ));
    match task.info.state {
        TaskState::Running => format!("is running, for {ran} so far"),
        TaskState::Exited => match task.info.exit_code {
            Some(code) => format!("exited with code {code} after {ran}"),
            None => format!("exited after {ran}"),
        },
        TaskState::Stopped => match &task.stopped_by {
            Some(TaskStoppedBy::Agent) => format!("was stopped by you after {ran}"),
            Some(TaskStoppedBy::User) => format!("was stopped by the user after {ran}"),
            _ => format!("was stopped by Nanode after {ran}"),
        },
        TaskState::TimedOut => format!("was stopped at its timeout after {ran}"),
        TaskState::Lost => "is gone: the machine or Nanode's daemon restarted while it ran".to_owned(),
        _ => format!("ended after {ran}"),
    }
}

/// The last `lines` lines of `tail`, at most `bytes` of them.
fn last_lines(tail: &VecDeque<u8>, lines: usize, bytes: usize) -> String {
    let start = tail.len().saturating_sub(bytes);
    let raw: Vec<u8> = tail.range(start..).copied().collect();
    let text = String::from_utf8_lossy(&raw);
    let trimmed = text.trim_end_matches('\n');
    if trimmed.trim().is_empty() {
        return String::new();
    }
    let all: Vec<&str> = trimmed.split('\n').collect();
    let from = all.len().saturating_sub(lines);
    all[from..].join("\n")
}

/// The last `max` bytes of a log, for a task found lost.
fn read_tail(log: &Path, max: usize) -> VecDeque<u8> {
    let Ok(meta) = std::fs::metadata(log) else {
        return VecDeque::new();
    };
    let len = meta.len();
    let from = len.saturating_sub(max as u64);
    read_at(log, from, len - from)
        .map(VecDeque::from)
        .unwrap_or_default()
}

/// `want` bytes of `path` from `offset`, fewer at its end.
fn read_at(path: &Path, offset: u64, want: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut out = Vec::new();
    file.take(want).read_to_end(&mut out)?;
    Ok(out)
}

/// `text` cut to its last `cap` bytes, at a character boundary.
fn cut_tail(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_owned();
    }
    let mut start = text.len() - cap;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// The end of `bytes` as text (invalid UTF-8 replaced, as
/// `String::from_utf8_lossy` does) within `cap` bytes of text, and how
/// many of `bytes` it shows.
fn lossy_tail(bytes: &[u8], cap: usize) -> (String, usize) {
    const REPLACEMENT: &str = "\u{FFFD}";
    let chunks: Vec<_> = bytes.utf8_chunks().collect();
    let mut parts: Vec<&str> = Vec::new();
    let mut len = 0;
    let mut used = 0;
    for chunk in chunks.iter().rev() {
        if !chunk.invalid().is_empty() {
            if len + REPLACEMENT.len() > cap {
                break;
            }
            parts.push(REPLACEMENT);
            len += REPLACEMENT.len();
            used += chunk.invalid().len();
        }
        let valid = chunk.valid();
        let room = cap - len;
        if valid.len() <= room {
            parts.push(valid);
            len += valid.len();
            used += valid.len();
        } else {
            let mut start = valid.len() - room;
            while !valid.is_char_boundary(start) {
                start += 1;
            }
            parts.push(&valid[start..]);
            used += valid.len() - start;
            break;
        }
    }
    parts.reverse();
    (parts.concat(), used)
}

/// A command as the agent's texts show it: its first line, cut.
fn shown(command: &str, max: usize) -> String {
    let first = command.trim().lines().next().unwrap_or("");
    let cut = nanode_proto::text::cut_to_chars(first, max);
    if cut.len() < command.trim().len() {
        format!("{cut}…")
    } else {
        cut.to_owned()
    }
}

fn duration_ms(from: DateTime<Utc>, to: DateTime<Utc>) -> u64 {
    u64::try_from((to - from).num_milliseconds()).unwrap_or(0)
}

/// "250 ms", "42s", "2m 13s", "1h 4m".
fn human(ms: u64) -> String {
    let s = ms / 1000;
    if ms < 1000 {
        format!("{ms} ms")
    } else if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    }
}

/// A process's exit code: its status, or 128 and the signal that killed it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(1)
}

fn not_found(id: &str) -> ErrorInfo {
    ErrorInfo::new(
        codes::NOT_FOUND,
        format!("no background task {id}; task_output with no id lists them"),
    )
}

/// Sends `signal` once to every process of the target, off the runtime.
async fn signal(target: Target, signal: Signal) {
    let _ = tokio::task::spawn_blocking(move || procs::signal_all(&target, signal)).await;
}

/// Waits until the target has no process, or `until`.
async fn wait_gone(target: Target, until: Instant) {
    loop {
        let t = target.clone();
        let left = tokio::task::spawn_blocking(move || procs::count(&t))
            .await
            .unwrap_or(0);
        if left == 0 || Instant::now() >= until {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests;
