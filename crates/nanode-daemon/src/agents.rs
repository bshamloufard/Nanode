//! Subagents (decision 0026; harness-pi.md, Subagents): a second Pi in the
//! same machine, started for one focused job by the main agent's
//! `run_subagent` tool call, which returns the child's final message only.
//! The main agent's context stays clean, and several jobs run side by side.
//!
//! The daemon, not the extension, starts and owns a child: a one-shot Pi
//! (`--mode json -p`) as the agent user, in the main Pi's directory, with
//! the main Pi's launch (same binary, provider, model, extension, agent
//! directory, environment), standard input `/dev/null` (with a pipe open a
//! one-shot Pi waits for it forever), in a process group of its own. Its
//! environment adds [`ID_VAR`] (the extension's "child mode") and
//! [`procs::MARK_VAR`] `<machine key>-agent-<random>`, so its whole tree is
//! found and ended, and a daemon that starts after one that was killed
//! finds what that one left.
//!
//! A fresh child gets the core tools only (`--tools`) and a message made of
//! [`FRESH_PREAMBLE`] and the job. A fork (`context: "fork"`) resumes a copy
//! of the main agent's session that the extension wrote into
//! [`Agents::dir`], with exactly the main Pi's other flags, so that its
//! system prompt and tools are the main agent's byte for byte and the
//! model's prompt cache is reused; its message is [`FORK_PREAMBLE`] and the
//! job.
//!
//! The answer is read from the child's records, never from its exit code
//! (Pi exits 0 when its model call failed): the text of its last assistant
//! message, unless that message failed or was aborted, or the child did not
//! settle. Its tool calls are reported to the core, which shows them as
//! items of the open turn with `agent_id`.
//!
//! A child lives inside the tool call that started it: it is ended (TERM,
//! then KILL, its process group and every process with its mark) when the
//! extension closes the request's connection (an abort), when the turn
//! ends, when the main Pi exits, at shutdown, when the firewall is lost, and
//! at [`Limits::timeout`]. At most [`MAX_RUNNING`] run at once (later ones
//! wait in order), at most [`MAX_PER_TURN`] start in one turn.
//!
//! Local socket method (the extension's), held open like `bash.run`:
//!
//! | `method` | `params` | `result` |
//! |---|---|---|
//! | `agent.run` | `item_id`, `prompt`, `context?` (`fresh`, `fork`), `session_file?` (a fork's copy), `title` (not used here: the item shows it) | `text`, `failed`, `usage` |

use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nanode_proto::{ErrorInfo, HarnessUsage, codes};
use nix::sys::signal::Signal;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, Semaphore, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::calls::{Calls, SEEN_WAIT};
use crate::harness::Launch;
use crate::term::procs::{self, Target};
use crate::users::Runner;

/// The socket method that runs a subagent.
pub const RUN: &str = "agent.run";
/// At most this many children run at once on a machine.
pub const MAX_RUNNING: usize = 4;
/// At most this many children start in one turn.
pub const MAX_PER_TURN: usize = 16;
/// A child is ended after this long.
pub const TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a child's processes have after SIGTERM before SIGKILL.
pub const GRACE: Duration = Duration::from_secs(2);
/// The most of a child's final message the main agent gets.
pub const RESULT_CAP: usize = 24 * 1024;
/// The longest job taken.
pub const MAX_PROMPT: usize = 32 * 1024;
/// The tools a fresh child has.
pub const CORE_TOOLS: &str = "read,bash,edit,write,grep,find,ls";
/// The variable that tells the extension it runs in a child: the item id of
/// the `run_subagent` call that started it.
pub const ID_VAR: &str = "NANODE_AGENT_ID";
/// The variable that tells the extension which child it runs in: `fresh` or
/// `fork`. A fresh child's `bash` says how its shell behaves; a fork keeps
/// the main agent's tool text byte for byte (the prompt cache) and its
/// message says how its shell differs.
pub const CONTEXT_VAR: &str = "NANODE_AGENT_CONTEXT";

/// The start of a fresh child's message; the job follows after a blank
/// line.
pub const FRESH_PREAMBLE: &str = "[Nanode: you are a subagent]\n\
You were started by the main agent of this thread to do one job. You work in the same checkout as the main \
agent, and other subagents may be working in it too: change only what your job needs. Your shell is private \
and nothing persists between commands. You cannot ask the user anything, start subagents, threads or \
background tasks, or open pull requests. When you are done, reply with a final message: it is the only thing \
the main agent will see, so put everything it needs there (what you found, file paths, what you changed, what \
you could not do). Your job:";

/// The start of a fork's message; the job follows after a blank line.
pub const FORK_PREAMBLE: &str = "[Nanode: you are a fork]\n\
You are a copy of the main agent, started by its `run_subagent` call to do one job with what you already \
know from the conversation above. Tool calls above are history: their processes, terminals and background \
tasks belong to the main agent, not to you. Your `bash` runs each command in a fresh private shell. Several \
tools (subagents, threads, background tasks, approvals, pull requests, the screen) will refuse you. Do only \
this job, then reply with a final message: it is the only thing the main agent will see. Your job:";

/// After a child said it settled, how long it has to exit by itself.
const SETTLED_EXIT: Duration = Duration::from_secs(5);
/// After a child exited, how long what it printed last is read.
const DRAIN: Duration = Duration::from_secs(2);
/// Child output counts as activity at most this often.
const ACTIVITY_EVERY: Duration = Duration::from_secs(5);
/// The most of a failed model call's message quoted.
const ERROR_CHARS: usize = 2000;

/// The limits; tests shorten them.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_running: usize,
    pub max_per_turn: usize,
    pub timeout: Duration,
    pub grace: Duration,
    pub result_cap: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_running: MAX_RUNNING,
            max_per_turn: MAX_PER_TURN,
            timeout: TIMEOUT,
            grace: GRACE,
            result_cap: RESULT_CAP,
        }
    }
}

/// What happens to children, for the core.
#[derive(Clone, Debug)]
pub enum Report {
    /// A tool-call record of a child (`tool_execution_start`, `_update`,
    /// `_end`), made in turn `turn`.
    Tool {
        turn: Uuid,
        agent_id: String,
        record: Value,
    },
    /// A child ended: its items still open are closed. (What it used is
    /// counted as it is read: [`Agents::take_usage`].)
    Ended { turn: Uuid, agent_id: String },
    /// A child is working: activity.
    Activity,
}

type ReportFn = Arc<dyn Fn(Report) + Send + Sync>;

/// `agent.run` params.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct RunParams {
    /// The main agent's `run_subagent` tool call.
    #[serde(default)]
    pub item_id: String,
    #[serde(default)]
    pub prompt: String,
    /// `fresh` (the default) or `fork`.
    #[serde(default)]
    pub context: Option<String>,
    /// A fork's copy of the main agent's session, in [`Agents::dir`].
    #[serde(default)]
    pub session_file: Option<String>,
}

/// What a child came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    /// Its final message, or why there is none.
    pub text: String,
    /// There is no final message: `text` says why.
    pub failed: bool,
    pub usage: HarnessUsage,
}

impl Answer {
    fn json(&self) -> Value {
        json!({"text": self.text, "failed": self.failed, "usage": self.usage})
    }
}

/// Why a child was ended before it finished.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Why {
    /// The request's connection closed: the tool call was aborted.
    Gone,
    /// The turn ended or was aborted.
    TurnEnded,
    Timeout,
    /// The main Pi exited, the daemon stops, the firewall went away.
    Stopped(String),
}

/// The machine's subagents. Cheap to clone.
#[derive(Clone)]
pub struct Agents {
    inner: Arc<Inner>,
}

struct Inner {
    runner: Runner,
    /// `$NANODE_HOME/pi-agents`: the children's sessions, the agent's.
    dir: PathBuf,
    /// This machine's part of the marks.
    key: String,
    limits: Limits,
    /// The places to run; fair, so waiting calls start in order.
    slots: Arc<Semaphore>,
    state: Mutex<State>,
    report: Mutex<Option<ReportFn>>,
    /// A child ended.
    changed: Notify,
    /// Raised when children are refused ([`Agents::refuse`]): a wait for a
    /// place ends.
    refused: watch::Sender<bool>,
}

struct State {
    turn: Option<TurnSlot>,
    /// The running children: their id and what ends them.
    children: Vec<(String, watch::Sender<Option<Why>>)>,
    stopped: bool,
    refusal: Option<String>,
    /// What the open turn's children used, as their records are read, so
    /// that it counts in the turn's usage however the turn ends.
    usage: Option<(Uuid, HarnessUsage)>,
}

/// The open turn, as children start in it.
struct TurnSlot {
    id: Uuid,
    /// The main Pi's launch, from which a child's is made.
    launch: Launch,
    started: usize,
    /// Raised when the turn ends: its children end, its waits too.
    cancel: watch::Sender<bool>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Agents {
    /// Ends what an earlier daemon's children left, and empties (makes)
    /// the children's directory. Blocks briefly; called once, at start.
    pub fn new(runner: Runner, home: &Path, limits: Limits) -> Self {
        // `Settings::pi_agents_dir`.
        let run = crate::files::run_dir(home);
        let key = procs::machine_key(&run);
        if procs::end_now(&Target {
            sid: None,
            group: None,
            mark: format!("{key}-agent-"),
            prefix: true,
        }) {
            tracing::warn!("ended what a previous daemon's subagents left running");
        }
        let dir = home.join("pi-agents");
        // Every file there was a child's, and no child runs now. Removed
        // without following links (the agent owns what is inside), then
        // made again, new and empty, for the agent.
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(error = %e, "cannot empty the subagents' directory"),
        }
        if let Err(e) = crate::agentfs::fresh_dir(&runner, &dir) {
            tracing::warn!(error = format!("{e:#}"), "cannot make the subagents' directory");
        }
        let slots = Arc::new(Semaphore::new(limits.max_running));
        Self {
            inner: Arc::new(Inner {
                runner,
                dir,
                key,
                limits,
                slots,
                state: Mutex::new(State {
                    turn: None,
                    children: Vec::new(),
                    stopped: false,
                    refusal: None,
                    usage: None,
                }),
                report: Mutex::new(None),
                changed: Notify::new(),
                refused: watch::channel(false).0,
            }),
        }
    }

    /// The children's directory, where a fork's copy must be.
    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    /// Where children report.
    pub fn report_to(&self, f: impl Fn(Report) + Send + Sync + 'static) {
        *lock(&self.inner.report) = Some(Arc::new(f));
    }

    fn report(&self, r: Report) {
        let f = lock(&self.inner.report).clone();
        if let Some(f) = f {
            f(r);
        }
    }

    /// No child is started from now on, for this reason: the agent's
    /// processes cannot run safely.
    /// Calls waiting for a place end with that reason; running children are
    /// ended by [`Agents::end_all`].
    pub fn refuse(&self, why: String) {
        lock(&self.inner.state).refusal = Some(why);
        self.inner.refused.send_replace(true);
    }

    /// Turn `id` opened; its children start from `launch`, the main Pi's.
    pub fn turn_started(&self, id: Uuid, launch: Launch) {
        let (cancel, _) = watch::channel(false);
        let old = {
            let mut st = lock(&self.inner.state);
            st.usage = Some((id, HarnessUsage::default()));
            st.turn.replace(TurnSlot {
                id,
                launch,
                started: 0,
                cancel,
            })
        };
        if let Some(old) = old {
            old.cancel.send_replace(true);
        }
    }

    /// The turn ended or is being aborted: its children are ended, and no
    /// child starts until the next turn.
    pub fn turn_ended(&self) {
        let old = lock(&self.inner.state).turn.take();
        if let Some(old) = old {
            old.cancel.send_replace(true);
        }
    }

    /// Ends every running child, for this reason (the main Pi exited, the
    /// firewall went away); does not wait.
    pub fn end_all(&self, why: &str) {
        let st = lock(&self.inner.state);
        for (_, stop) in &st.children {
            stop.send_if_modified(|w| {
                if w.is_none() {
                    *w = Some(Why::Stopped(why.to_owned()));
                    true
                } else {
                    false
                }
            });
        }
    }

    /// What turn `turn`'s children used so far, taken (counted once): the
    /// core adds it to the turn's usage when the turn closes, so that what
    /// was read before an abort, a crash or the end of the turn counts.
    pub fn take_usage(&self, turn: Uuid) -> HarnessUsage {
        match lock(&self.inner.state).usage.as_mut() {
            Some((id, usage)) if *id == turn => std::mem::take(usage),
            _ => HarnessUsage::default(),
        }
    }

    fn add_usage(&self, turn: Uuid, used: &HarnessUsage) {
        if let Some((id, usage)) = lock(&self.inner.state).usage.as_mut()
            && *id == turn
        {
            add(usage, used);
        }
    }

    /// How many children run.
    pub fn running(&self) -> usize {
        lock(&self.inner.state).children.len()
    }

    /// `shutdown`: no child starts from now on, and every running one is
    /// ended; waits until they have ended (bounded).
    pub async fn shutdown(&self) {
        {
            let mut st = lock(&self.inner.state);
            st.stopped = true;
            // Dropped, not raised: the children are told why below, and a
            // wait for a place ends when the places close.
            st.turn = None;
        }
        self.inner.slots.close();
        self.end_all("the machine is stopping");
        let deadline = Instant::now() + self.inner.limits.grace * 2 + Duration::from_secs(5);
        loop {
            let changed = self.inner.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.running() == 0 {
                return;
            }
            if tokio::time::timeout_at(deadline, changed.as_mut()).await.is_err() {
                tracing::warn!(left = self.running(), "subagents still ran at shutdown");
                return;
            }
        }
    }

    /// Runs one child for the main agent's `run_subagent` call and returns
    /// what it came to. `gone` is raised when the caller gives up (the
    /// tool call was aborted): a wait for a place ends, a running child is
    /// ended. Must run on one of the runtime's worker threads, not a
    /// blocking one: the agent user's child dies with the thread that
    /// started it (`setpriv --pdeathsig`). The caller has checked that the
    /// call is the main agent's ([`Calls::claim`]).
    pub async fn run(&self, p: RunParams, mut gone: watch::Receiver<bool>) -> Result<Answer, ErrorInfo> {
        let invalid = |m: String| ErrorInfo::new(codes::INVALID_REQUEST, m);
        // Given up already: nothing is counted or started.
        if *gone.borrow() {
            return Err(aborted_early());
        }
        let fork = match p.context.as_deref().unwrap_or("fresh") {
            "fresh" => false,
            "fork" => true,
            other => return Err(invalid(format!("context must be fresh or fork, not {other:?}"))),
        };
        let prompt = p.prompt.trim();
        if prompt.is_empty() {
            return Err(invalid(
                "prompt is empty: say what the subagent is to do".to_owned(),
            ));
        }
        if p.prompt.len() > MAX_PROMPT {
            return Err(invalid(format!(
                "prompt is {} bytes, more than the {} KiB a subagent takes: shorten it, and point to files \
                 instead of pasting them",
                p.prompt.len(),
                MAX_PROMPT / 1024
            )));
        }
        let agent_id = crate::items::item_id(&p.item_id);
        let fork_file = if fork {
            let given = p
                .session_file
                .as_deref()
                .ok_or_else(|| invalid("a fork needs session_file".to_owned()))?;
            Some(check_fork_file(&self.inner.dir, given)?)
        } else {
            None
        };
        // The copy is the child's: it goes when the child does, or now.
        let _copy = fork_file.as_ref().map(|f| RemoveOnDrop(f.clone()));
        let (turn, launch, mut cancel) = {
            let mut st = lock(&self.inner.state);
            if st.stopped {
                return Err(ErrorInfo::new(codes::INTERNAL, "the machine is stopping"));
            }
            if let Some(why) = &st.refusal {
                return Err(ErrorInfo::new(codes::INTERNAL, why.clone()));
            }
            let max = self.inner.limits.max_per_turn;
            let Some(t) = st.turn.as_mut() else {
                return Err(invalid("no turn is open".to_owned()));
            };
            if t.started >= max {
                return Err(ErrorInfo::new(
                    codes::QUOTA_EXCEEDED,
                    format!(
                        "this turn has already started {max} subagents, the most one turn may: do the rest \
                         yourself"
                    ),
                ));
            }
            t.started += 1;
            (t.id, t.launch.clone(), t.cancel.subscribe())
        };
        // A place, in the order the calls came; an abort, the end of the
        // turn or a refusal (the firewall went away) ends the wait.
        let mut refused = self.inner.refused.subscribe();
        let permit = tokio::select! {
            biased;
            () = raised(&mut gone) => return Err(aborted_early()),
            () = raised(&mut refused) => {
                let why = lock(&self.inner.state).refusal.clone().unwrap_or_default();
                return Err(ErrorInfo::new(codes::INTERNAL, why));
            }
            () = raised(&mut cancel) => {
                return Err(ErrorInfo::new(codes::INVALID_REQUEST, "the turn ended before the subagent started"));
            }
            permit = self.inner.slots.clone().acquire_owned() => permit
                .map_err(|_| ErrorInfo::new(codes::INTERNAL, "the machine is stopping"))?,
        };
        let session_id = Uuid::new_v4();
        let preamble = if fork { FORK_PREAMBLE } else { FRESH_PREAMBLE };
        let message = format!("{preamble}\n\n{prompt}");
        let session = match &fork_file {
            Some(file) => Session::Fork(file.clone()),
            None => Session::Fresh(session_id),
        };
        let args = child_args(&launch.args, &self.inner.dir, &session, &message);
        let mark = format!("{}-agent-{}", self.inner.key, short_id());
        let mut env = launch.env.clone();
        env.retain(|(n, _)| n != ID_VAR && n != CONTEXT_VAR && n != procs::MARK_VAR);
        env.push((ID_VAR.to_owned(), agent_id.clone()));
        env.push((
            CONTEXT_VAR.to_owned(),
            if fork { "fork" } else { "fresh" }.to_owned(),
        ));
        env.push((procs::MARK_VAR.to_owned(), mark.clone()));
        let (stop_tx, stop) = watch::channel(None);
        let spawned = {
            let st = &mut *lock(&self.inner.state);
            if st.stopped {
                return Err(ErrorInfo::new(codes::INTERNAL, "the machine is stopping"));
            }
            // Refused while it waited: the places the ended children freed
            // start nothing.
            if let Some(why) = &st.refusal {
                return Err(ErrorInfo::new(codes::INTERNAL, why.clone()));
            }
            let spawned = spawn(&self.inner.runner, &launch, &args, &env)
                .map_err(|e| ErrorInfo::new(codes::INTERNAL, format!("cannot start the subagent: {e:#}")))?;
            st.children.push((agent_id.clone(), stop_tx));
            spawned
        };
        tracing::info!(agent_id = %agent_id, pid = ?spawned.pid, fork, "subagent started");
        let started = Instant::now();
        let (reading, why, status) = self
            .pump(&agent_id, turn, &mark, spawned, stop, gone, cancel)
            .await;
        drop(permit);
        // Its session file goes with it: the fork's copy (above), a fresh
        // child's by its id.
        if let Session::Fresh(id) = session {
            remove_session(&self.inner.dir, id);
        }
        lock(&self.inner.state).children.retain(|(id, _)| *id != agent_id);
        self.inner.changed.notify_waiters();
        let usage = reading.usage.clone();
        self.report(Report::Ended {
            turn,
            agent_id: agent_id.clone(),
        });
        let (text, failed) = answer(&reading, why.as_ref(), status.as_deref(), &self.inner.limits);
        tracing::info!(
            agent_id = %agent_id,
            failed,
            why = ?why,
            exit = ?status,
            duration_ms = started.elapsed().as_millis() as u64,
            model_calls = usage.model_calls,
            "subagent ended"
        );
        Ok(Answer { text, failed, usage })
    }

    /// Reads a child's records until it exits, ends it when asked, at its
    /// timeout, or when it lingers after it settled, then ends what it
    /// left. Returns what was read, why it was ended, and how it exited.
    #[allow(clippy::too_many_arguments)]
    async fn pump(
        &self,
        agent_id: &str,
        turn: Uuid,
        mark: &str,
        spawned: Spawned,
        mut stop: watch::Receiver<Option<Why>>,
        mut gone: watch::Receiver<bool>,
        mut cancel: watch::Receiver<bool>,
    ) -> (Reading, Option<Why>, Option<String>) {
        let Spawned {
            mut child,
            stdout,
            pid,
        } = spawned;
        let limits = &self.inner.limits;
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        let mut reading = Reading::default();
        let mut eof = false;
        let mut why: Option<Why> = None;
        let mut ending = false;
        let mut kill_at: Option<Instant> = None;
        let mut settled_at: Option<Instant> = None;
        let mut last_activity: Option<Instant> = None;
        let deadline = Instant::now() + limits.timeout;
        let target = Target::task(pid, mark.to_owned());
        let status = loop {
            let linger = settled_at.filter(|_| !ending).map(|at| at + SETTLED_EXIT);
            tokio::select! {
                read = reader.read_until(b'\n', &mut buf), if !eof => {
                    match read {
                        Ok(0) | Err(_) => eof = true,
                        Ok(_) if buf.ends_with(b"\n") => {
                            self.line(&buf, agent_id, turn, &mut reading, &mut last_activity);
                            buf.clear();
                            if reading.settled && settled_at.is_none() {
                                settled_at = Some(Instant::now());
                            }
                        }
                        Ok(_) => {}
                    }
                }
                status = child.wait() => break status.ok().map(|s| s.to_string()),
                () = raised(&mut gone), if !ending => {
                    why = Some(Why::Gone);
                }
                () = raised(&mut cancel), if !ending => {
                    why = Some(Why::TurnEnded);
                }
                changed = stop.changed(), if !ending => {
                    match changed {
                        Ok(()) => why = stop.borrow_and_update().clone(),
                        // Never dropped while the child is registered.
                        Err(_) => why = Some(Why::Stopped("the daemon dropped the subagent".to_owned())),
                    }
                }
                () = sleep_until(Some(deadline)), if !ending => {
                    why = Some(Why::Timeout);
                }
                () = sleep_until(linger) => {
                    // It answered and settled, and does not exit.
                    tracing::info!(agent_id, "a subagent did not exit after it settled");
                    ending = true;
                    signal(target.clone(), Signal::SIGTERM).await;
                    kill_at = Some(Instant::now() + limits.grace);
                }
                () = sleep_until(kill_at) => {
                    procs::end(target.clone()).await;
                    kill_at = None;
                }
            }
            if why.is_some() && !ending {
                tracing::info!(agent_id, why = ?why, "ending a subagent");
                ending = true;
                signal(target.clone(), Signal::SIGTERM).await;
                kill_at = Some(Instant::now() + limits.grace);
            }
        };
        // Its leader is reaped: from here its processes are found by the
        // mark alone. What it left goes too, after what is left of the
        // grace an end gave it.
        let marked = Target::task(None, mark.to_owned());
        if let Some(at) = kill_at {
            wait_gone(marked.clone(), at).await;
        }
        procs::end(marked).await;
        let drain_until = Instant::now() + DRAIN;
        while !eof {
            match tokio::time::timeout_at(drain_until, reader.read_until(b'\n', &mut buf)).await {
                Ok(Ok(n)) if n > 0 => {
                    if buf.ends_with(b"\n") {
                        self.line(&buf, agent_id, turn, &mut reading, &mut last_activity);
                        buf.clear();
                    }
                }
                _ => eof = true,
            }
        }
        if !buf.is_empty() {
            self.line(&buf, agent_id, turn, &mut reading, &mut last_activity);
        }
        (reading, why, status)
    }

    /// One line of a child's output.
    fn line(
        &self,
        line: &[u8],
        agent_id: &str,
        turn: Uuid,
        reading: &mut Reading,
        last_activity: &mut Option<Instant>,
    ) {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            return;
        }
        let record: Value = match serde_json::from_slice(line) {
            Ok(record) => record,
            // serde_json's message names a position, never content.
            Err(e) => {
                tracing::warn!(agent_id, error = %e, "a line from a subagent is not JSON");
                return;
            }
        };
        match reading.record(&record) {
            Seen::Tool => self.report(Report::Tool {
                turn,
                agent_id: agent_id.to_owned(),
                record,
            }),
            Seen::Usage(used) => self.add_usage(turn, &used),
            Seen::Other => {}
        }
        if last_activity.is_none_or(|at| at.elapsed() >= ACTIVITY_EVERY) {
            *last_activity = Some(Instant::now());
            self.report(Report::Activity);
        }
    }
}

/// `agent.run` on the local socket: the call is checked to be the main
/// agent's running `run_subagent` call, then the child runs; one answer
/// line. A client that closes its side aborts: the wait or the child ends.
pub async fn serve_run<R, W>(
    agents: &Agents,
    calls: &Calls,
    params: Value,
    mut read: R,
    mut write: W,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (gone_tx, gone) = watch::channel(false);
    let work = async move {
        let p: RunParams = serde_json::from_value(params)
            .map_err(|e| ErrorInfo::new(codes::INVALID_REQUEST, format!("bad agent.run params: {e}")))?;
        // An abort during the wait for the call to be seen ends it there.
        let mut given_up = gone.clone();
        tokio::select! {
            biased;
            () = raised(&mut given_up) => return Err(aborted_early()),
            claimed = calls.claim(&p.item_id, "run_subagent", SEEN_WAIT) => claimed?,
        }
        agents.run(p, gone).await
    };
    tokio::pin!(work);
    let mut open = true;
    let mut buf = [0u8; 256];
    // Always polled to its end: a child is never left without its pump.
    let reply = loop {
        tokio::select! {
            reply = &mut work => break reply,
            n = read.read(&mut buf), if open => {
                if matches!(n, Ok(0) | Err(_)) {
                    open = false;
                    gone_tx.send_replace(true);
                }
            }
        }
    };
    if !open {
        return Ok(());
    }
    let body = match reply {
        Ok(answer) => json!({"ok": true, "result": answer.json()}),
        Err(error) => json!({"ok": false, "error": error}),
    };
    write.write_all(format!("{body}\n").as_bytes()).await?;
    write.shutdown().await
}

/// What was read of a child's records.
#[derive(Debug, Default)]
struct Reading {
    /// Its last assistant message.
    last: Option<Last>,
    usage: HarnessUsage,
    /// `agent_settled` came.
    settled: bool,
}

#[derive(Debug)]
struct Last {
    text: String,
    stop_reason: String,
    error: Option<String>,
}

/// What a record was, for the core.
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    /// A tool-call record: an item of the open turn.
    Tool,
    /// An assistant message: what its model call used.
    Usage(HarnessUsage),
    Other,
}

impl Reading {
    /// Takes in one record.
    fn record(&mut self, r: &Value) -> Seen {
        match r.get("type").and_then(Value::as_str).unwrap_or("") {
            "message_end" if r.pointer("/message/role").and_then(Value::as_str) == Some("assistant") => {
                let m = &r["message"];
                let usage = &m["usage"];
                let mut used = HarnessUsage {
                    input_tokens: usage["input"].as_u64().unwrap_or(0),
                    output_tokens: usage["output"].as_u64().unwrap_or(0),
                    cache_read_tokens: usage["cacheRead"].as_u64().unwrap_or(0),
                    cache_write_tokens: usage["cacheWrite"].as_u64().unwrap_or(0),
                    model_calls: 0,
                };
                used.model_calls = u64::from(crate::items::is_model_call(m, &used));
                add(&mut self.usage, &used);
                let text = m["content"]
                    .as_array()
                    .map(|parts| {
                        parts
                            .iter()
                            .filter(|p| p["type"] == "text")
                            .filter_map(|p| p["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .or_else(|| m["content"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                self.last = Some(Last {
                    text,
                    stop_reason: m["stopReason"].as_str().unwrap_or("").to_owned(),
                    error: m["errorMessage"].as_str().map(str::to_owned),
                });
                Seen::Usage(used)
            }
            "agent_settled" => {
                self.settled = true;
                Seen::Other
            }
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => Seen::Tool,
            _ => Seen::Other,
        }
    }
}

/// Adds `b` to `a`.
fn add(a: &mut HarnessUsage, b: &HarnessUsage) {
    a.input_tokens += b.input_tokens;
    a.output_tokens += b.output_tokens;
    a.cache_read_tokens += b.cache_read_tokens;
    a.cache_write_tokens += b.cache_write_tokens;
    a.model_calls += b.model_calls;
}

/// The answer to a call given up before its child started.
fn aborted_early() -> ErrorInfo {
    ErrorInfo::new(
        codes::INVALID_REQUEST,
        "the tool call was aborted before the subagent started",
    )
}

/// The main agent's result: the child's final message, cut to the cap, or
/// (failed) why there is none. Never made up.
fn answer(reading: &Reading, why: Option<&Why>, exit: Option<&str>, limits: &Limits) -> (String, bool) {
    let fail = |why: String| {
        (
            format!("The subagent ended without a final message: {why}."),
            true,
        )
    };
    // A child that settled with a final message answered: what ended it
    // afterwards (its time limit while it was exiting) takes nothing away.
    let usable = reading
        .last
        .as_ref()
        .filter(|l| !matches!(l.stop_reason.as_str(), "error" | "aborted") && !l.text.trim().is_empty());
    if reading.settled
        && let Some(last) = usable
    {
        return (final_text(last, limits.result_cap), false);
    }
    match why {
        Some(Why::Timeout) => return fail(format!("timed out after {}", human(limits.timeout))),
        Some(Why::Gone) => return fail("it was stopped because its tool call was aborted".to_owned()),
        Some(Why::TurnEnded) => return fail("it was stopped because the turn ended".to_owned()),
        Some(Why::Stopped(reason)) => return fail(format!("it was stopped: {reason}")),
        None => {}
    }
    if let Some(last) = &reading.last {
        match last.stop_reason.as_str() {
            "error" => {
                let message = last.error.as_deref().unwrap_or("no reason given");
                return fail(format!(
                    "its model call failed: {}",
                    nanode_proto::text::cut_to_chars(message.trim(), ERROR_CHARS)
                ));
            }
            "aborted" => return fail("it was aborted".to_owned()),
            _ => {}
        }
    }
    if !reading.settled {
        return fail(format!(
            "it exited before it finished ({})",
            exit.unwrap_or("it was not seen to exit")
        ));
    }
    match &reading.last {
        None => fail("it gave no answer".to_owned()),
        Some(_) => fail("its last message had no text".to_owned()),
    }
}

/// A usable final message, cut to `max` bytes; one that did not end as a
/// turn normally ends (`length`: the output limit) says it may be
/// incomplete.
fn final_text(last: &Last, max: usize) -> String {
    let text = last.text.trim();
    let note = match last.stop_reason.as_str() {
        "stop" | "" => return cap(text, max, ""),
        "length" => "[Nanode: the subagent's final message was cut off at the output limit and may be \
                     incomplete]"
            .to_owned(),
        other => format!(
            "[Nanode: the subagent's final message ended with stop reason `{}` and may be incomplete]",
            nanode_proto::text::cut_to_chars(other, 40)
        ),
    };
    cap(text, max, &format!("\n\n{note}"))
}

/// `text` and then `tail` within `max` bytes: when it is too long, the
/// start of `text`, a line that says it was cut, and `tail`.
fn cap(text: &str, max: usize, tail: &str) -> String {
    if text.len() + tail.len() <= max {
        return format!("{text}{tail}");
    }
    let note = format!(
        "\n\n[Nanode: the subagent's final message was cut here: it was {} bytes, and at most {} KiB is kept]",
        text.len(),
        max / 1024
    );
    let kept = nanode_proto::text::cut_to_bytes(text, max.saturating_sub(note.len() + tail.len()));
    format!("{kept}{note}{tail}")
}

/// Where a child's session is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Session {
    /// A new session with this id, in the children's directory.
    Fresh(Uuid),
    /// The copy of the main agent's session a fork resumes.
    Fork(PathBuf),
}

/// A child's arguments, made from the main Pi's so that they never drift:
/// `--mode json -p` for `--mode rpc`, the children's directory for the
/// session directory, its own session for the thread's, the rest as they
/// are; a fresh child gets the core tools only; the message last.
fn child_args(main: &[String], dir: &Path, session: &Session, message: &str) -> Vec<String> {
    let dir = dir.to_string_lossy().into_owned();
    let session_args = || match session {
        Session::Fresh(id) => vec!["--session-id".to_owned(), id.to_string()],
        Session::Fork(file) => vec!["--session".to_owned(), file.to_string_lossy().into_owned()],
    };
    let mut out = Vec::new();
    let (mut mode, mut session_dir, mut session_set) = (false, false, false);
    let mut args = main.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mode" => {
                args.next();
                out.extend(["--mode".to_owned(), "json".to_owned(), "-p".to_owned()]);
                mode = true;
            }
            "--session-dir" => {
                args.next();
                out.extend(["--session-dir".to_owned(), dir.clone()]);
                session_dir = true;
            }
            "--session-id" | "--session" => {
                args.next();
                out.extend(session_args());
                session_set = true;
            }
            _ => out.push(arg.clone()),
        }
    }
    if !mode {
        out.splice(0..0, ["--mode".to_owned(), "json".to_owned(), "-p".to_owned()]);
    }
    if !session_dir {
        out.extend(["--session-dir".to_owned(), dir]);
    }
    if !session_set {
        out.extend(session_args());
    }
    if matches!(session, Session::Fresh(_)) {
        out.extend(["--tools".to_owned(), CORE_TOOLS.to_owned()]);
    }
    out.push(message.to_owned());
    out
}

/// Checks a fork's copy: an absolute path to a regular file (not a link)
/// directly inside `dir`, with a plain `.jsonl` name. The daemon only hands
/// it to the child, which runs as the agent user; root never opens it.
pub fn check_fork_file(dir: &Path, given: &str) -> Result<PathBuf, ErrorInfo> {
    let refuse = |why: &str| {
        ErrorInfo::new(
            codes::INVALID_REQUEST,
            format!(
                "session_file {why}: a fork's copy must be a file directly in {}",
                dir.display()
            ),
        )
    };
    let path = PathBuf::from(given);
    if !path.is_absolute() {
        return Err(refuse("is not an absolute path"));
    }
    // `components` hides a `.`; the text does not.
    if given.split('/').any(|part| part == "." || part == "..")
        || path
            .components()
            .any(|c| !matches!(c, Component::RootDir | Component::Normal(_)))
    {
        return Err(refuse("is not a plain path"));
    }
    if path.parent() != Some(dir) {
        return Err(refuse("is not in the subagents' directory"));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name.starts_with('.') || !name.ends_with(".jsonl") {
        return Err(refuse("is not a .jsonl file"));
    }
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => Ok(path),
        Ok(_) => Err(refuse("is not a regular file")),
        Err(_) => Err(refuse("does not exist")),
    }
}

/// Removes a fresh child's session file (`<timestamp>_<id>.jsonl`). Root
/// only unlinks entries of the directory, which follows no link.
fn remove_session(dir: &Path, id: Uuid) {
    let suffix = format!("_{id}.jsonl");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(&suffix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// Removes a file when dropped.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A child as started.
struct Spawned {
    child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    /// Its pid, which is its process group's id.
    pid: Option<i32>,
}

/// Starts a child as the agent user, in a process group of its own, with
/// standard input `/dev/null`. Its standard error goes to the log, as the
/// main Pi's does.
fn spawn(
    runner: &Runner,
    launch: &Launch,
    args: &[String],
    env: &[(String, String)],
) -> anyhow::Result<Spawned> {
    let mut cmd = runner.command(&launch.program, &launch.cwd);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(false);
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("starting {}: {e}", launch.program.display()))?;
    let pid = child.id().and_then(|p| i32::try_from(p).ok());
    let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout"))?;
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(target: "pi", subagent = true, "{line}");
            }
        });
    }
    Ok(Spawned { child, stdout, pid })
}

/// Resolves once the flag is raised; never when its sender is gone.
async fn raised(rx: &mut watch::Receiver<bool>) {
    if rx.wait_for(|v| *v).await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Eight random lower-case base32 characters.
fn short_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    (0..8)
        .map(|_| char::from(ALPHABET[rand::random_range(0..ALPHABET.len())]))
        .collect()
}

/// "30 minutes", "1 minute", "45 seconds", "300 ms".
fn human(d: Duration) -> String {
    let s = d.as_secs();
    if d.as_millis() < 1000 {
        format!("{} ms", d.as_millis())
    } else if s < 60 || !s.is_multiple_of(60) {
        format!("{s} seconds")
    } else if s == 60 {
        "1 minute".to_owned()
    } else {
        format!("{} minutes", s / 60)
    }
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
