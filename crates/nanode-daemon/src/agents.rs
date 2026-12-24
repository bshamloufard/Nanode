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

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nanode_proto::{ErrorInfo, HarnessUsage, codes};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, Semaphore, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::calls::{Calls, SEEN_WAIT};
use crate::harness::Launch;
use crate::sync::lock;
use crate::term::procs::{self, Target};
use crate::users::Runner;
use answer::{add, answer};
use child::{
    CONTEXT_VAR, FORK_PREAMBLE, FRESH_PREAMBLE, ID_VAR, RemoveOnDrop, Session, check_fork_file, child_args,
    remove_session, short_id, spawn,
};

mod answer;
mod child;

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

/// The answer to a call given up before its child started.
fn aborted_early() -> ErrorInfo {
    ErrorInfo::new(
        codes::INVALID_REQUEST,
        "the tool call was aborted before the subagent started",
    )
}

/// Resolves once the flag is raised; never when its sender is gone.
async fn raised(rx: &mut watch::Receiver<bool>) {
    if rx.wait_for(|v| *v).await.is_err() {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests;
