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
mod marks;
pub mod procs;
mod shell;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::daemon::{
    ControlCall, ControlRequest, DaemonFrame, DaemonToControl, Response, TermDetach, TermOpen,
    TermOpenResult, TermResize,
};
use nanode_proto::events::TerminalClosed;
use nanode_proto::frame::FrameKind;
use nanode_proto::{AGENT_TERMINAL_ID, ErrorInfo, TerminalInfo, TerminalOwner, codes};
use pty_process::Size;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};

use crate::users::Runner;

pub use agent::{METHOD as BASH_RUN, serve as serve_bash_run};

/// What a new terminal's environment gets on top of the harness's: the
/// user's secrets, asked for each time a terminal is made.
pub type EnvFn = Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

/// A machine has at most this many user terminals.
pub const MAX_USER_TERMINALS: usize = 8;

/// Each terminal's scrollback.
pub const SCROLLBACK: usize = 256 * 1024;

/// The most terminal output held unsent for the connection.
pub const MAX_UNSENT: usize = 1024 * 1024;

/// The most input queued for a terminal and not yet taken by it; more is
/// dropped.
pub const MAX_QUEUED_INPUT: usize = 4 * 1024 * 1024;

/// The most read from a terminal at once (one frame per read).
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

/// What the connection sends for the terminals.
pub enum LinkOut {
    /// A `res` to a `term.*` request.
    Text(Box<DaemonToControl>),
    /// An output frame, and how many of its bytes count against the bound.
    Frame(Vec<u8>, usize),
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

/// The current connection's attaches.
struct Conn {
    id: u64,
    out: mpsc::UnboundedSender<LinkOut>,
    budget: Arc<Budget>,
    next_number: u32,
    /// Number to terminal id.
    attaches: BTreeMap<u32, String>,
}

impl Conn {
    fn numbers_of(&self, terminal: &str) -> Vec<u32> {
        self.attaches
            .iter()
            .filter(|(_, t)| t.as_str() == terminal)
            .map(|(n, _)| *n)
            .collect()
    }
}

/// One terminal.
struct Term {
    id: String,
    owner: TerminalOwner,
    seq: u64,
    pid: i32,
    start: u64,
    input: mpsc::UnboundedSender<WriteOp>,
    /// Bytes of input queued and not yet written to the terminal.
    queued: Arc<AtomicUsize>,
    /// Input is being dropped (it was logged).
    dropping: AtomicBool,
    data: Mutex<TermData>,
    /// The `agent` terminal's marks.
    agent: Option<Arc<agent::Shell>>,
    /// The daemon ended it: no exit code is reported.
    ended_by_daemon: AtomicBool,
}

struct TermData {
    cols: u16,
    rows: u16,
    scrollback: VecDeque<u8>,
}

enum WriteOp {
    Bytes(Vec<u8>),
    Resize(u16, u16),
    Close,
}

impl Term {
    fn info(&self) -> TerminalInfo {
        let data = lock(&self.data);
        TerminalInfo {
            terminal_id: self.id.clone(),
            title: match self.owner {
                TerminalOwner::Agent => "Agent".to_owned(),
                _ => format!("Terminal {}", self.id.trim_start_matches('u')),
            },
            owner: self.owner.clone(),
            cols: data.cols,
            rows: data.rows,
        }
    }

    /// Queues input; whether it was taken. Past [`MAX_QUEUED_INPUT`] not
    /// yet written to the terminal (input pasted into a program that does
    /// not read), it is dropped, and that is logged once per burst.
    fn write(&self, bytes: Vec<u8>) -> bool {
        let n = bytes.len();
        let taken = self
            .queued
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |q| {
                (q + n <= MAX_QUEUED_INPUT).then_some(q + n)
            })
            .is_ok();
        if !taken {
            if !self.dropping.swap(true, Ordering::SeqCst) {
                tracing::warn!(terminal = %self.id, "the terminal takes no input; what is typed into it is dropped");
            }
            return false;
        }
        self.dropping.store(false, Ordering::SeqCst);
        if self.input.send(WriteOp::Bytes(bytes)).is_err() {
            self.queued.fetch_sub(n, Ordering::SeqCst);
        }
        true
    }

    fn scrollback(&self) -> Vec<u8> {
        let mut data = lock(&self.data);
        data.scrollback.make_contiguous().to_vec()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The bound on unsent output ([`MAX_UNSENT`]), for one connection or one
/// `bash.run`.
struct Budget {
    used: Mutex<usize>,
    closed: AtomicBool,
    room: Notify,
}

impl Budget {
    fn new() -> Self {
        Self {
            used: Mutex::new(0),
            closed: AtomicBool::new(false),
            room: Notify::new(),
        }
    }

    /// Waits until `n` more bytes fit, then counts them. Returns at once
    /// for a connection that has ended.
    async fn reserve(&self, n: usize) {
        loop {
            let notified = self.room.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut used = lock(&self.used);
                if self.closed.load(Ordering::SeqCst) || *used == 0 || *used + n <= MAX_UNSENT {
                    *used += n;
                    return;
                }
            }
            notified.await;
        }
    }

    fn add(&self, n: usize) {
        *lock(&self.used) += n;
    }

    fn release(&self, n: usize) {
        {
            let mut used = lock(&self.used);
            *used = used.saturating_sub(n);
        }
        self.room.notify_waiters();
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.room.notify_waiters();
    }
}

/// Whether a request is one of the terminals'.
pub fn handles(call: &ControlCall) -> bool {
    matches!(
        call,
        ControlCall::TermOpen(_) | ControlCall::TermResize(_) | ControlCall::TermDetach(_)
    )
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

    /// A new connection: its attaches start at number 1. Any earlier
    /// connection's attaches end.
    pub fn connect(&self) -> Link {
        let (out, rx) = mpsc::unbounded_channel();
        let budget = Arc::new(Budget::new());
        let id = {
            let mut st = lock(&self.inner.state);
            let id = st.next_conn;
            st.next_conn += 1;
            if let Some(old) = st.conn.take() {
                old.budget.close();
            }
            st.conn = Some(Conn {
                id,
                out,
                budget: budget.clone(),
                next_number: 1,
                attaches: BTreeMap::new(),
            });
            id
        };
        Link {
            terms: self.clone(),
            id,
            rx,
            budget,
        }
    }

    fn disconnect(&self, id: u64) {
        let mut st = lock(&self.inner.state);
        if st.conn.as_ref().is_some_and(|c| c.id == id)
            && let Some(conn) = st.conn.take()
        {
            conn.budget.close();
        }
    }

    /// Sends on connection `conn` when it is still the current one.
    fn answer(&self, conn: u64, res: Response) {
        let st = lock(&self.inner.state);
        if let Some(c) = st.conn.as_ref().filter(|c| c.id == conn) {
            let _ = c.out.send(LinkOut::Text(Box::new(DaemonToControl::Res(res))));
        }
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

    /// `term.open`.
    async fn open(&self, conn: u64, req: u64, p: TermOpen) {
        if !(2..=500).contains(&p.cols) || !(1..=200).contains(&p.rows) {
            let e = ErrorInfo::new(codes::INVALID_REQUEST, "cols must be 2 to 500 and rows 1 to 200");
            return self.answer(conn, Response::failure(req, e));
        }
        let found = match p.terminal_id.as_deref() {
            None => self.create_user(p.cols, p.rows),
            Some(AGENT_TERMINAL_ID) => self.get_or_create_agent(),
            Some(id) => {
                let st = lock(&self.inner.state);
                match st.terms.get(id) {
                    Some(t) => Ok((t.clone(), None)),
                    None => Err(ErrorInfo::new(
                        codes::TERMINAL_NOT_FOUND,
                        format!("no terminal {id}"),
                    )),
                }
            }
        };
        let (term, created) = match found {
            Ok(found) => found,
            Err(e) => return self.answer(conn, Response::failure(req, e)),
        };
        let created_now = created.is_some();
        if let Some(info) = created {
            self.report(Report::Opened(info));
        }
        // The newest attach's size wins.
        {
            let mut data = lock(&term.data);
            if (data.cols, data.rows) != (p.cols, p.rows) {
                data.cols = p.cols;
                data.rows = p.rows;
                let _ = term.input.send(WriteOp::Resize(p.cols, p.rows));
            }
        }
        // Room for the scrollback first, then the answer and the scrollback
        // in one go, so that nothing of the terminal's comes in between.
        let budget = lock(&self.inner.state)
            .conn
            .as_ref()
            .filter(|c| c.id == conn)
            .map(|c| c.budget.clone());
        let Some(budget) = budget else {
            return;
        };
        let reserved = lock(&term.data).scrollback.len();
        budget.reserve(reserved).await;
        let mut st = lock(&self.inner.state);
        // A terminal that ended meanwhile is not attached, and the answer
        // says so (daemon-protocol.md, `term.open`).
        let ended = !st.terms.get(&term.id).is_some_and(|t| Arc::ptr_eq(t, &term));
        let Some(c) = st.conn.as_mut().filter(|c| c.id == conn) else {
            return;
        };
        if !Arc::ptr_eq(&budget, &c.budget) {
            return;
        }
        if ended {
            budget.release(reserved);
            let e = ErrorInfo::new(
                codes::TERMINAL_NOT_FOUND,
                format!("terminal {} has ended", term.id),
            );
            let res = Response::failure(req, e);
            let _ = c.out.send(LinkOut::Text(Box::new(DaemonToControl::Res(res))));
            return;
        }
        let number = c.next_number;
        c.next_number += 1;
        let result = TermOpenResult {
            terminal_id: term.id.clone(),
            number,
            cols: p.cols,
            rows: p.rows,
            created: created_now,
        };
        let res = Response::success(req, &result)
            .unwrap_or_else(|e| Response::failure(req, ErrorInfo::new(codes::INTERNAL, e.to_string())));
        let _ = c.out.send(LinkOut::Text(Box::new(DaemonToControl::Res(res))));
        c.attaches.insert(number, term.id.clone());
        let scrollback = term.scrollback();
        let sent = scrollback.len();
        for chunk in scrollback.chunks(64 * 1024) {
            let frame = DaemonFrame {
                kind: FrameKind::Output,
                number,
                data: chunk.to_vec(),
            };
            let _ = c.out.send(LinkOut::Frame(frame.encode(), chunk.len()));
        }
        if sent > reserved {
            budget.add(sent - reserved);
        } else {
            budget.release(reserved - sent);
        }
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

    /// `term.resize`.
    fn resize(&self, conn: u64, req: u64, p: TermResize) {
        if !(2..=500).contains(&p.cols) || !(1..=200).contains(&p.rows) {
            let e = ErrorInfo::new(codes::INVALID_REQUEST, "cols must be 2 to 500 and rows 1 to 200");
            return self.answer(conn, Response::failure(req, e));
        }
        let term = {
            let st = lock(&self.inner.state);
            st.conn
                .as_ref()
                .filter(|c| c.id == conn)
                .and_then(|c| c.attaches.get(&p.number))
                .and_then(|id| st.terms.get(id))
                .cloned()
        };
        let res = match term {
            Some(term) => {
                let mut data = lock(&term.data);
                data.cols = p.cols;
                data.rows = p.rows;
                let _ = term.input.send(WriteOp::Resize(p.cols, p.rows));
                Response::done(req)
            }
            None => Response::failure(
                req,
                ErrorInfo::new(
                    codes::TERMINAL_NOT_FOUND,
                    format!("number {} is not attached", p.number),
                ),
            ),
        };
        self.answer(conn, res);
    }

    /// `term.detach`. A number already detached is no error.
    fn detach(&self, conn: u64, req: u64, p: TermDetach) {
        {
            let mut st = lock(&self.inner.state);
            if let Some(c) = st.conn.as_mut().filter(|c| c.id == conn) {
                c.attaches.remove(&p.number);
            }
        }
        self.answer(conn, Response::done(req));
    }

    /// An input frame.
    fn input(&self, conn: u64, bytes: &[u8]) {
        let Ok(frame) = DaemonFrame::decode(bytes) else {
            tracing::debug!("an unreadable binary frame dropped");
            return;
        };
        if frame.kind != FrameKind::Input {
            return;
        }
        let mut st = lock(&self.inner.state);
        let term = st
            .conn
            .as_ref()
            .filter(|c| c.id == conn)
            .and_then(|c| c.attaches.get(&frame.number))
            .and_then(|id| st.terms.get(id))
            .cloned();
        let Some(term) = term else {
            return;
        };
        if frame.data.is_empty() {
            return;
        }
        st.last_activity = Some(Utc::now());
        let _ = term.write(frame.data);
    }

    /// What a terminal printed: to its marks, its scrollback and its
    /// attaches. Waits while the connection, or the reader of the agent's
    /// command, holds too much unsent.
    async fn output(&self, term: &Term, bytes: &[u8]) {
        if let Some(shell) = &term.agent {
            shell.feed(bytes);
        }
        let (budget, count) = {
            let st = lock(&self.inner.state);
            match st.conn.as_ref() {
                Some(c) => (Some(c.budget.clone()), c.numbers_of(&term.id).len()),
                None => (None, 0),
            }
        };
        if let Some(budget) = &budget
            && count > 0
        {
            budget.reserve(bytes.len() * count).await;
        }
        self.deliver(term, bytes, budget, count);
        if let Some(shell) = &term.agent {
            shell.room().await;
        }
    }

    /// Puts `bytes` in the terminal's scrollback and sends them to its
    /// attaches. `reserved` is the room taken for them before, for `count`
    /// attaches: attaches may have come and gone since.
    fn deliver(&self, term: &Term, bytes: &[u8], reserved: Option<Arc<Budget>>, count: usize) {
        let mut st = lock(&self.inner.state);
        {
            let mut data = lock(&term.data);
            data.scrollback.extend(bytes);
            let over = data.scrollback.len().saturating_sub(SCROLLBACK);
            data.scrollback.drain(..over);
        }
        let mut sent = 0;
        if let Some(c) = st.conn.as_ref() {
            for number in c.numbers_of(&term.id) {
                let frame = DaemonFrame {
                    kind: FrameKind::Output,
                    number,
                    data: bytes.to_vec(),
                };
                let _ = c.out.send(LinkOut::Frame(frame.encode(), bytes.len()));
                sent += 1;
            }
            let expected = if reserved.as_ref().is_some_and(|b| Arc::ptr_eq(b, &c.budget)) {
                count
            } else {
                0
            };
            if sent > expected {
                c.budget.add((sent - expected) * bytes.len());
            } else if expected > sent {
                c.budget.release((expected - sent) * bytes.len());
            }
        }
        if sent > 0 {
            st.last_activity = Some(Utc::now());
        }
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
                    Ok(n) => self.output(&term, &buf[..n]).await,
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
        let terms: Vec<Arc<Term>> = {
            let mut st = lock(&self.inner.state);
            st.stopped = true;
            st.terms.values().cloned().collect()
        };
        for term in &terms {
            self.end_terminal(term).await;
        }
    }
}

/// A shell's exit code: its status, or 128 and the signal that killed it.
fn code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(1)
}

/// Writes a terminal's input in order, and resizes it.
async fn write_loop(
    mut writer: pty_process::OwnedWritePty,
    mut ops: mpsc::UnboundedReceiver<WriteOp>,
    queued: Arc<AtomicUsize>,
) {
    while let Some(op) = ops.recv().await {
        match op {
            WriteOp::Bytes(bytes) => {
                let written = writer.write_all(&bytes).await;
                queued.fetch_sub(bytes.len(), Ordering::SeqCst);
                if written.is_err() {
                    break;
                }
            }
            WriteOp::Resize(cols, rows) => {
                let _ = writer.resize(Size::new(rows, cols));
            }
            WriteOp::Close => break,
        }
    }
}

/// One connection's side of the terminals. Dropping it ends its attaches.
pub struct Link {
    terms: Terminals,
    id: u64,
    rx: mpsc::UnboundedReceiver<LinkOut>,
    budget: Arc<Budget>,
}

impl Link {
    /// The next thing to send.
    pub async fn recv(&mut self) -> Option<LinkOut> {
        self.rx.recv().await
    }

    /// `n` bytes of output went out.
    pub fn sent(&self, n: usize) {
        self.budget.release(n);
    }

    /// A binary frame from the control plane.
    pub fn input(&self, bytes: &[u8]) {
        self.terms.input(self.id, bytes);
    }

    /// A `term.*` request; its answer comes back through [`Link::recv`].
    pub fn request(&self, req: ControlRequest) {
        let terms = self.terms.clone();
        let conn = self.id;
        match req.call {
            ControlCall::TermOpen(p) => {
                // On a worker thread: the shell dies with the thread that
                // started it.
                tokio::spawn(async move { terms.open(conn, req.id, p).await });
            }
            ControlCall::TermResize(p) => terms.resize(conn, req.id, p),
            ControlCall::TermDetach(p) => terms.detach(conn, req.id, p),
            other => {
                let e = ErrorInfo::new(
                    codes::UNKNOWN_METHOD,
                    format!("{} is not a terminal request", other.tag()),
                );
                terms.answer(conn, Response::failure(req.id, e));
            }
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.terms.disconnect(self.id);
    }
}

#[cfg(test)]
mod tests;
