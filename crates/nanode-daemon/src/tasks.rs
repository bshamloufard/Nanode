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
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::events::{TaskEndStatus, TaskEnded, TaskStarted, TaskStoppedBy};
use nanode_proto::{ErrorInfo, TaskInfo, TaskState, codes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use crate::socket::LocalReply;
use crate::sync::lock;
use crate::term::EnvFn;
use crate::term::procs::{self, Target};
use crate::users::Runner;
use output::read_tail;
use run::StartParams;
use wording::{describe_end, notice_section};

mod notices;
mod output;
mod run;
mod wording;

pub use notices::{SETTLE, Taken, serve_settle};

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

/// How long a stop waits for the task to end.
const STOP_WAIT: Duration = Duration::from_secs(30);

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

fn duration_ms(from: DateTime<Utc>, to: DateTime<Utc>) -> u64 {
    u64::try_from((to - from).num_milliseconds()).unwrap_or(0)
}

fn not_found(id: &str) -> ErrorInfo {
    ErrorInfo::new(
        codes::NOT_FOUND,
        format!("no background task {id}; task_output with no id lists them"),
    )
}

#[cfg(test)]
mod tests;
