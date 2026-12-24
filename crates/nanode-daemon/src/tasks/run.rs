//! One task from its start to its end: its process, its log and its tail.

use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use chrono::Utc;
use nanode_proto::events::{TaskEndStatus, TaskEnded, TaskStarted, TaskStoppedBy};
use nanode_proto::{ErrorInfo, TaskInfo, TaskState, codes};
use nix::sys::signal::Signal;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio::time::Instant;

use super::wording::{notice_section, shown};
use super::{Report, Task, Tasks, Why, duration_ms, forget, remove_logs};
use crate::sync::lock;
use crate::term::procs::{self, Target};
use crate::users::Runner;

/// The line a log ends with once it reached its cap.
pub(super) const CAP_MARKER: &str =
    "\n[nanode: this log reached its size limit; later output is not in this file]\n";

/// After a task's process exited, how long what it printed last is read.
const DRAIN: Duration = Duration::from_secs(2);

/// The longest command taken.
const MAX_COMMAND: usize = 16 * 1024;

/// The shell, by a fixed path the agent cannot change.
const BASH: &str = "/bin/bash";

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

impl Tasks {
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
                        procs::signal(Target::task(pid, mark.clone()), Signal::SIGTERM).await;
                        kill_at = Some(Instant::now() + grace);
                    }
                }
                () = timer => {
                    tracing::info!(task_id = %id, "a background task ran past its timeout");
                    why = Some(Why::Timeout);
                    procs::signal(Target::task(pid, mark.clone()), Signal::SIGTERM).await;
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
            procs::wait_gone(marked.clone(), at).await;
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

/// A new task id: `t-` and six random lower-case base32 characters.
pub(super) fn new_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut id = String::from("t-");
    for _ in 0..6 {
        id.push(char::from(ALPHABET[rand::random_range(0..ALPHABET.len())]));
    }
    id
}

/// A process's exit code: its status, or 128 and the signal that killed it.
pub(super) fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(1)
}
