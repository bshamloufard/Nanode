//! Terminals (`docs/contracts/daemon-protocol.md`, Terminals): shells in
//! pseudo-terminals, run as the agent user in the workspace, that belong to
//! the daemon and outlive every attach. The connection attaches numbers to
//! them ([`Link`]); the agent's commands run in the `agent` one
//! (`agent.rs`, socket method `bash.run`).
//!
//! A terminal's bytes are kept only in memory (its scrollback) and sent
//! only to its attaches: never to a file or a log.
//!
//! Processes: each shell leads a session of its own, and every process in
//! a terminal carries its mark in the environment (`procs.rs`). When the
//! shell exits, or at `shutdown`, everything in its session and below, and
//! everything marked as its, goes with it. Every live shell's session is
//! recorded in `run/` (`terminals.pid`) and the marks name a key kept
//! there, so a daemon that starts after one that was killed ends what that
//! one left: after a daemon restart there are no terminals.

mod agent;
mod link;
mod marks;
pub mod procs;
mod shell;
mod terminal;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::FutureExt;
use nanode_proto::events::TerminalClosed;
use nanode_proto::{AGENT_TERMINAL_ID, ErrorInfo, TerminalInfo, TerminalOwner, codes};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{Notify, mpsc};

use crate::sync::lock;
use crate::users::Runner;

pub use agent::{METHOD as BASH_RUN, serve as serve_bash_run};
pub use link::{Link, LinkOut, handles};

use link::Conn;
use terminal::{Term, TermData, WriteOp, code, write_loop};

/// What a new terminal's environment gets on top of the harness's: the
/// user's secrets, asked for each time a terminal is made.
pub type EnvFn = Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

/// A machine has at most this many user terminals.
pub const MAX_USER_TERMINALS: usize = 8;

/// The most terminal output held unsent for the connection.
pub const MAX_UNSENT: usize = 1024 * 1024;

/// The most of a terminal's output taken at once (one frame each time).
const READ_CHUNK: usize = 16 * 1024;

/// How long the `agent` terminal waits for a program the user runs in it.
pub const BUSY_WAIT: Duration = Duration::from_secs(10);

/// The `agent` terminal's size until someone attaches.
const AGENT_SIZE: (u16, u16) = (160, 48);

/// After a shell exits, how long what it printed last is still read.
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);

/// What happens to terminals, for the core to append as events.
#[derive(Debug)]
pub enum Report {
    Opened(TerminalInfo),
    Closed(TerminalClosed),
}

/// Where terminals report what happens to them.
type ReportFn = Arc<dyn Fn(Report) + Send + Sync>;

/// The machine's terminals. Cheap to clone.
#[derive(Clone)]
pub struct Terminals {
    inner: Arc<Inner>,
}

struct Inner {
    runner: Runner,
    secrets: EnvFn,
    record: PathBuf,
    ids: PathBuf,
    rc: PathBuf,
    /// This machine's part of the terminals' marks.
    key: String,
    busy_wait: Duration,
    state: Mutex<State>,
    report: Mutex<Option<ReportFn>>,
    /// One `bash.run` at a time.
    run_lock: tokio::sync::Mutex<()>,
    /// A terminal ended; `shutdown` waits on it.
    ended: Notify,
}

struct State {
    cwd: PathBuf,
    env: Vec<(String, String)>,
    terms: BTreeMap<String, Arc<Term>>,
    /// The next user terminal's number; ids are never used twice.
    next_user: u64,
    next_seq: u64,
    conn: Option<Conn>,
    next_conn: u64,
    last_activity: Option<DateTime<Utc>>,
    /// The `agent` terminal ended since the agent's last command.
    agent_lost: bool,
    stopped: bool,
    /// Why no terminal may be made (the agent cannot run safely).
    refusal: Option<String>,
}

impl State {
    fn may_create(&self) -> Result<(), ErrorInfo> {
        if self.stopped {
            return Err(ErrorInfo::new(codes::INTERNAL, "the daemon is stopping"));
        }
        if let Some(why) = &self.refusal {
            return Err(ErrorInfo::new(codes::INTERNAL, why.clone()));
        }
        Ok(())
    }
}

impl Terminals {
    /// Ends what a previous daemon's terminals left running, and writes the
    /// `agent` terminal's rc file into `run/`. `cwd` and the environment
    /// are the workspace and nothing until [`Terminals::set_base`].
    pub fn new(runner: Runner, home: &Path, workspace: PathBuf, secrets: EnvFn, busy_wait: Duration) -> Self {
        let run = crate::files::run_dir(home);
        let record = run.join("terminals.pid");
        let key = procs::machine_key(&run);
        let text = std::fs::read_to_string(&record).unwrap_or_default();
        if procs::end_left(&text, &key) {
            tracing::warn!("ended what a previous daemon's terminals left running");
        }
        let _ = std::fs::remove_file(&record);
        let rc = run.join("agent-shell.bashrc");
        if let Err(e) = crate::files::write_atomic(&rc, shell::AGENT_RC.as_bytes(), 0o644) {
            tracing::warn!(error = %e, "cannot write the agent terminal's rc file");
        }
        let ids = run.join("terminal-ids");
        let next_user = std::fs::read_to_string(&ids)
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(1);
        Self {
            inner: Arc::new(Inner {
                runner,
                secrets,
                record,
                ids,
                rc,
                key,
                busy_wait,
                state: Mutex::new(State {
                    cwd: workspace,
                    env: Vec::new(),
                    terms: BTreeMap::new(),
                    next_user,
                    next_seq: 0,
                    conn: None,
                    next_conn: 1,
                    last_activity: None,
                    agent_lost: false,
                    stopped: false,
                    refusal: None,
                }),
                report: Mutex::new(None),
                run_lock: tokio::sync::Mutex::new(()),
                ended: Notify::new(),
            }),
        }
    }

    /// No terminal is made from now on, for this reason: the agent's
    /// processes cannot run safely (a root daemon with no agent user, or a
    /// firewall that is not in place).
    pub fn refuse(&self, why: String) {
        lock(&self.inner.state).refusal = Some(why);
    }

    /// Where terminals report opening and closing.
    pub fn report_to(&self, f: impl Fn(Report) + Send + Sync + 'static) {
        *lock(&self.inner.report) = Some(Arc::new(f));
    }

    fn report(&self, r: Report) {
        let f = lock(&self.inner.report).clone();
        if let Some(f) = f {
            f(r);
        }
    }

    /// The directory and environment new shells start with: the harness's.
    pub fn set_base(&self, cwd: PathBuf, env: Vec<(String, String)>) {
        let mut st = lock(&self.inner.state);
        st.cwd = cwd;
        st.env = env;
    }

    /// The terminals that exist, in the order they were made.
    pub fn list(&self) -> Vec<TerminalInfo> {
        let st = lock(&self.inner.state);
        let mut terms: Vec<&Arc<Term>> = st.terms.values().collect();
        terms.sort_by_key(|t| t.seq);
        terms.into_iter().map(|t| t.info()).collect()
    }

    /// The last time output went to an attach or input came from one.
    pub fn last_activity(&self) -> Option<DateTime<Utc>> {
        lock(&self.inner.state).last_activity
    }

    /// Makes a terminal, records it and reports it. Under the state lock,
    /// so the user terminals' limit and ids hold under concurrent opens.
    fn create(
        &self,
        st: &mut State,
        id: String,
        owner: TerminalOwner,
        cols: u16,
        rows: u16,
    ) -> anyhow::Result<Arc<Term>> {
        let mut env = st.env.clone();
        // A secret never replaces what the machine set itself.
        for (name, value) in (self.inner.secrets)() {
            if !env.iter().any(|(n, _)| *n == name) {
                env.push((name, value));
            }
        }
        env.push(("TERM".to_owned(), "xterm-256color".to_owned()));
        env.push(("SHELL".to_owned(), shell::BASH.to_owned()));
        env.push((procs::MARK_VAR.to_owned(), self.mark(&id)));
        let agent = (owner == TerminalOwner::Agent).then(|| Arc::new(agent::Shell::new()));
        if agent.is_some() {
            // The agent reads output, not a screen: no pagers, no prompts
            // for credentials.
            env.push(("PAGER".to_owned(), "cat".to_owned()));
            env.push(("GIT_PAGER".to_owned(), "cat".to_owned()));
            env.push(("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()));
        }
        let rc = agent
            .as_ref()
            .map(|shell| (self.inner.rc.as_path(), shell.token.as_str()));
        let spawned = shell::spawn(&self.inner.runner, &st.cwd, &env, rc, cols, rows)?;
        let (input, input_rx) = mpsc::unbounded_channel();
        let queued = Arc::new(AtomicUsize::new(0));
        st.next_seq += 1;
        let term = Arc::new(Term {
            id: id.clone(),
            owner,
            seq: st.next_seq,
            pid: spawned.pid,
            start: spawned.start,
            input,
            queued: queued.clone(),
            dropping: AtomicBool::new(false),
            data: Mutex::new(TermData {
                cols,
                rows,
                scrollback: VecDeque::new(),
            }),
            agent,
            ended_by_daemon: AtomicBool::new(false),
        });
        st.terms.insert(id, term.clone());
        self.save_record(st);
        tokio::spawn(write_loop(spawned.writer, input_rx, queued));
        tokio::spawn(self.clone().pump(term.clone(), spawned.reader, spawned.child));
        tracing::info!(terminal = %term.id, pid = term.pid, "terminal opened");
        Ok(term)
    }

    /// Terminal `id`'s mark.
    fn mark(&self, id: &str) -> String {
        format!("{}-{id}", self.inner.key)
    }

    /// A terminal's processes.
    fn target(&self, term: &Term) -> procs::Target {
        procs::Target::terminal(term.pid, self.mark(&term.id))
    }

    /// Writes every live shell's session to the record.
    fn save_record(&self, st: &State) {
        let text: String = st
            .terms
            .values()
            .map(|t| format!("{} {}\n", t.pid, t.start))
            .collect();
        let result = if text.is_empty() {
            match std::fs::remove_file(&self.inner.record) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            crate::files::write_atomic(&self.inner.record, text.as_bytes(), 0o600)
        };
        if let Err(e) = result {
            tracing::warn!(error = %e, "cannot record the terminals' sessions");
        }
    }

    /// The `agent` terminal, made when there is none. `true` when an
    /// earlier one ended since the agent's last command.
    fn agent_terminal(&self) -> Result<(Arc<Term>, bool), ErrorInfo> {
        let (term, created) = self.get_or_create_agent()?;
        let lost = {
            let mut st = lock(&self.inner.state);
            std::mem::take(&mut st.agent_lost)
        };
        if let Some(info) = created {
            self.report(Report::Opened(info));
        }
        Ok((term, lost))
    }

    fn get_or_create_agent(&self) -> Result<(Arc<Term>, Option<TerminalInfo>), ErrorInfo> {
        let mut st = lock(&self.inner.state);
        st.may_create()?;
        if let Some(term) = st.terms.get(AGENT_TERMINAL_ID) {
            return Ok((term.clone(), None));
        }
        let (cols, rows) = AGENT_SIZE;
        let term = self
            .create(
                &mut st,
                AGENT_TERMINAL_ID.to_owned(),
                TerminalOwner::Agent,
                cols,
                rows,
            )
            .map_err(|e| ErrorInfo::new(codes::INTERNAL, format!("cannot start the agent's shell: {e:#}")))?;
        let info = term.info();
        Ok((term, Some(info)))
    }

    fn create_user(&self, cols: u16, rows: u16) -> Result<(Arc<Term>, Option<TerminalInfo>), ErrorInfo> {
        let mut st = lock(&self.inner.state);
        st.may_create()?;
        let users = st
            .terms
            .values()
            .filter(|t| t.owner == TerminalOwner::User)
            .count();
        if users >= MAX_USER_TERMINALS {
            return Err(ErrorInfo::new(
                codes::TERMINAL_LIMIT,
                format!("this machine already has {MAX_USER_TERMINALS} user terminals"),
            ));
        }
        let n = st.next_user;
        st.next_user += 1;
        if let Err(e) =
            crate::files::write_atomic(&self.inner.ids, format!("{}\n", st.next_user).as_bytes(), 0o600)
        {
            tracing::warn!(error = %e, "cannot save the next terminal id");
        }
        let term = self
            .create(&mut st, format!("u{n}"), TerminalOwner::User, cols, rows)
            .map_err(|e| ErrorInfo::new(codes::INTERNAL, format!("cannot start a shell: {e:#}")))?;
        let info = term.info();
        Ok((term, Some(info)))
    }

    /// Reads a terminal until its shell has exited and everything of it is
    /// gone, then closes it.
    async fn pump(
        self,
        term: Arc<Term>,
        mut reader: pty_process::OwnedReadPty,
        mut child: tokio::process::Child,
    ) {
        let mut buf = vec![0u8; READ_CHUNK];
        let mut exit: Option<Option<i32>> = None;
        let mut drain_until: Option<tokio::time::Instant> = None;
        loop {
            let drain = async {
                match drain_until {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                r = reader.read(&mut buf) => match r {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let n = read_ready(&mut reader, &mut buf, n);
                        self.output(&term, &buf[..n]).await;
                    }
                },
                status = child.wait(), if exit.is_none() => {
                    exit = Some(status.ok().map(code));
                    // The shell is gone; what it left in its session goes
                    // too, which closes the terminal for the reader.
                    procs::end(self.target(&term)).await;
                    drain_until = Some(tokio::time::Instant::now() + DRAIN_AFTER_EXIT);
                }
                () = drain => break,
            }
        }
        let exit = match exit {
            Some(exit) => exit,
            None => {
                procs::end(self.target(&term)).await;
                child.wait().await.ok().map(code)
            }
        };
        drop(reader);
        let _ = term.input.send(WriteOp::Close);
        self.closed(&term, exit);
    }

    fn closed(&self, term: &Arc<Term>, exit: Option<i32>) {
        let by_daemon = term.ended_by_daemon.load(Ordering::SeqCst);
        let exit_code = if by_daemon { None } else { exit };
        {
            let mut st = lock(&self.inner.state);
            if st.terms.get(&term.id).is_some_and(|t| Arc::ptr_eq(t, term)) {
                st.terms.remove(&term.id);
            }
            if let Some(c) = st.conn.as_mut() {
                c.attaches.retain(|_, id| *id != term.id);
            }
            if term.owner == TerminalOwner::Agent && !st.stopped {
                st.agent_lost = true;
            }
            self.save_record(&st);
        }
        if let Some(shell) = &term.agent {
            shell.gone(exit);
        }
        tracing::info!(terminal = %term.id, ?exit_code, "terminal closed");
        self.report(Report::Closed(TerminalClosed {
            terminal_id: term.id.clone(),
            exit_code,
        }));
        self.inner.ended.notify_waiters();
    }

    /// Ends a terminal and everything in it, and waits until it is closed.
    async fn end_terminal(&self, term: &Arc<Term>) {
        term.ended_by_daemon.store(true, Ordering::SeqCst);
        let closed = self.inner.ended.notified();
        tokio::pin!(closed);
        closed.as_mut().enable();
        procs::end(self.target(term)).await;
        let gone = |t: &Self| !lock(&t.inner.state).terms.values().any(|x| Arc::ptr_eq(x, term));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !gone(self) {
            if tokio::time::timeout_at(deadline, closed.as_mut()).await.is_err() {
                return;
            }
            closed.set(self.inner.ended.notified());
            closed.as_mut().enable();
        }
    }

    /// Ends every terminal and everything in them. With
    /// [`Terminals::refuse`] first, no new one is made.
    pub async fn end_all(&self) {
        let terms: Vec<Arc<Term>> = lock(&self.inner.state).terms.values().cloned().collect();
        for term in &terms {
            self.end_terminal(term).await;
        }
    }

    /// `shutdown`: ends every terminal and everything in them, and makes
    /// no more.
    pub async fn shutdown(&self) {
        lock(&self.inner.state).stopped = true;
        self.end_all().await;
    }
}

/// Fills `buf` past its first `n` bytes with what can be read without
/// waiting: a terminal gives at most a page at a time, however much there
/// is. An error or the end is met again by the next read.
fn read_ready(reader: &mut (impl AsyncRead + Unpin), buf: &mut [u8], mut n: usize) -> usize {
    while n < buf.len()
        && let Some(Ok(more @ 1..)) = reader.read(&mut buf[n..]).now_or_never()
    {
        n += more;
    }
    n
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod timing;
