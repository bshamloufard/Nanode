//! The shared shell: the `agent` terminal's marks, and `bash.run`, which
//! runs one of the agent's commands there (`docs/contracts/harness-pi.md`,
//! The shared shell).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanode_proto::ErrorInfo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use super::marks::{Mark, Parser, Piece, Tail, Utf8};
use super::{Budget, Term, Terminals};

/// The socket method.
pub const METHOD: &str = "bash.run";

/// `output` holds at most this much of the end of a command's output.
pub const OUTPUT_TAIL: usize = 64 * 1024;

/// How long a new shell may take to show its first prompt.
const START_WAIT: Duration = Duration::from_secs(15);

/// How long the shell may take to say it took a command.
const ACK_WAIT: Duration = Duration::from_secs(5);

/// After an interrupt, how long before what is left is killed; and after
/// that, how long before the shell is given up.
const INTERRUPT_GRACE: Duration = Duration::from_secs(2);

/// While a command runs, how often the shell is looked at; and how many
/// looks in a row must find it in its line editor before it is asked
/// whether it is at a new prompt.
const PROBE_TICK: Duration = Duration::from_millis(250);
const PROBE_AFTER: u32 = 2;

/// A prompt without the line editor's mark (a `PS1` the user's own
/// configuration rebuilt) counts as ready after this long.
const PROMPT_SETTLE: Duration = Duration::from_millis(300);

/// Where the shell is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// No prompt yet.
    Starting,
    /// A command ended; the prompt is being drawn.
    Prompt(Instant),
    /// The line editor reads keys.
    Ready,
    /// A command runs.
    Busy,
    /// The shell has exited.
    Gone,
}

/// The `agent` terminal's shell as its marks tell it.
pub struct Shell {
    pub token: String,
    st: Mutex<St>,
    changed: watch::Sender<u64>,
}

struct St {
    parser: Parser,
    phase: Phase,
    next_id: u64,
    capture: Option<Capture>,
    /// The shell's exit code, once it has exited.
    exit: Option<Option<i32>>,
}

/// The command the daemon handed the shell.
struct Capture {
    id: u64,
    /// The value the daemon made for this command, which its end mark
    /// must carry.
    nonce: String,
    acked: bool,
    /// The shell asked for the command again.
    again: bool,
    syntax: Option<String>,
    started: bool,
    status: Option<i32>,
    utf8: Utf8,
    notices: Notices,
    tail: Tail,
    deltas: Deltas,
}

impl Capture {
    fn text(&mut self, bytes: &[u8]) {
        let s = self.utf8.push(bytes);
        let s = self.notices.push(&s);
        self.emit(s);
    }

    /// Emits what is held back.
    fn flush(&mut self) {
        let rest = self.utf8.finish();
        let mut rest = self.notices.push(&rest);
        rest.push_str(&self.notices.finish());
        self.emit(rest);
    }

    fn emit(&mut self, s: String) {
        if s.is_empty() {
            return;
        }
        self.tail.push(&s);
        self.deltas.send(s);
    }

    /// The shell is back at its prompt without the command's end mark.
    fn end_unknown(&mut self) {
        self.flush();
        if !self.tail.ends_with_newline() {
            self.emit("\n".to_owned());
        }
        self.emit(UNKNOWN_STATUS.to_owned());
        self.status = Some(0);
    }
}

/// A command's output on its way to whoever asked for it. The queue holds
/// as much unsent as a connection's terminals may ([`super::MAX_UNSENT`]);
/// past that the terminal is not read, so the command stops at a full pipe
/// until its output is taken.
#[derive(Clone)]
pub struct Deltas {
    queue: mpsc::UnboundedSender<String>,
    unsent: Arc<Budget>,
}

/// The other end of [`Deltas`]. Dropped, it holds the command up no more.
pub struct DeltaReader {
    queue: mpsc::UnboundedReceiver<String>,
    unsent: Arc<Budget>,
}

/// A new queue for one command's output.
pub fn deltas() -> (Deltas, DeltaReader) {
    let (tx, rx) = mpsc::unbounded_channel();
    let unsent = Arc::new(Budget::new());
    (
        Deltas {
            queue: tx,
            unsent: unsent.clone(),
        },
        DeltaReader { queue: rx, unsent },
    )
}

impl Deltas {
    fn send(&self, text: String) {
        self.unsent.add(text.len());
        let _ = self.queue.send(text);
    }

    /// Waits until the queue is within its bound, or nobody reads it.
    async fn room(&self) {
        tokio::select! {
            () = self.unsent.reserve(0) => {}
            () = self.queue.closed() => {}
        }
    }

    /// Lifts the bound: a command being stopped must be read to its end.
    fn unbind(&self) {
        self.unsent.close();
    }
}

impl DeltaReader {
    /// The output that has come, once there is any.
    async fn next(&mut self) -> Option<String> {
        let mut text = self.queue.recv().await?;
        text.push_str(&self.rest());
        Some(text)
    }

    /// The output that is there now.
    fn rest(&mut self) -> String {
        let mut text = String::new();
        while let Ok(more) = self.queue.try_recv() {
            text.push_str(&more);
        }
        text
    }

    /// `n` bytes of it went out.
    fn sent(&self, n: usize) {
        self.unsent.release(n);
    }
}

/// Takes bash's job notices out of a command's output: `[<job>] <pid>`,
/// which an interactive shell prints when a job starts in the background,
/// for a process given out since the command was sent. (With job control
/// off during the agent's commands, bash prints no `Done` notices.) A line
/// that could be one is held back until its end.
#[derive(Default)]
struct Notices {
    /// The start of the current line, while it could be a notice.
    line: Option<String>,
    /// The last process id given out when the command was sent; `None`
    /// when it cannot be read, and any process id is taken.
    from: Option<i32>,
}

impl Notices {
    fn new(from: Option<i32>) -> Self {
        Self {
            line: Some(String::new()),
            from,
        }
    }

    fn push(&mut self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            match &mut self.line {
                Some(line) => {
                    if ch == '\n' {
                        if !Self::is_notice(self.from, line) {
                            out.push_str(line);
                            out.push('\n');
                        }
                        self.line = Some(String::new());
                    } else {
                        line.push(ch);
                        if !could_be_notice(line) {
                            out.push_str(line);
                            self.line = None;
                        }
                    }
                }
                None => {
                    out.push(ch);
                    if ch == '\n' {
                        self.line = Some(String::new());
                    }
                }
            }
        }
        out
    }

    /// Releases what is held back.
    fn finish(&mut self) -> String {
        self.line.replace(String::new()).unwrap_or_default()
    }

    fn is_notice(from: Option<i32>, line: &str) -> bool {
        let Some((job, pid)) = line.strip_prefix('[').and_then(|l| l.split_once("] ")) else {
            return false;
        };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(job) || !digits(pid) {
            return false;
        }
        let Ok(pid) = pid.parse::<i32>() else {
            return false;
        };
        match (from, super::procs::last_pid()) {
            (Some(from), Some(to)) => super::procs::given_between(pid, from, to),
            _ => true,
        }
    }
}

/// Whether `line` could be the start of `[<digits>] <digits>`.
fn could_be_notice(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('[') else {
        return line.is_empty();
    };
    let (job, rest) = match rest.split_once(']') {
        Some((job, rest)) => (job, Some(rest)),
        None => (rest, None),
    };
    if !job.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match rest {
        None => true,
        Some(rest) => match rest.strip_prefix(' ') {
            None => rest.is_empty() && !job.is_empty(),
            Some(pid) => !job.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()),
        },
    }
}

/// The line a command that replaced the shell's prompt settings ends with.
pub const UNKNOWN_STATUS: &str = "[nanode: the exit status is unknown: the command replaced the shell's \
                                  prompt settings (PROMPT_COMMAND, PS0 or PS1); reported as 0]\n";

impl Shell {
    pub fn new() -> Self {
        Self {
            token: hex::encode(rand::random::<[u8; 16]>()),
            st: Mutex::new(St {
                parser: Parser::new(""),
                phase: Phase::Starting,
                next_id: 1,
                capture: None,
                exit: None,
            }),
            changed: watch::channel(0).0,
        }
        .with_parser()
    }

    fn with_parser(self) -> Self {
        self.lock().parser = Parser::new(&self.token);
        self
    }

    /// The id the next command gets.
    #[cfg(test)]
    pub fn next_id(&self) -> u64 {
        self.lock().next_id
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn bump(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    /// Reads the terminal's output.
    pub fn feed(&self, bytes: &[u8]) {
        let mut pieces = Vec::new();
        {
            let mut st = self.lock();
            st.parser.feed(bytes, &mut pieces);
            for piece in pieces {
                apply(&mut st, piece);
            }
        }
        self.bump();
    }

    /// Waits while too much of the running command's output is unsent.
    pub async fn room(&self) {
        let deltas = self.lock().capture.as_ref().map(|c| c.deltas.clone());
        if let Some(deltas) = deltas {
            deltas.room().await;
        }
    }

    /// The shell has exited.
    pub fn gone(&self, exit: Option<i32>) {
        {
            let mut st = self.lock();
            st.phase = Phase::Gone;
            st.exit = Some(exit);
        }
        self.bump();
    }

    /// Waits until `f` gives `Some`, the deadline passes (`None`), or the
    /// command is cancelled (`None`, with `cancel` set).
    async fn wait<T>(
        &self,
        until: Option<Instant>,
        cancel: &mut watch::Receiver<bool>,
        mut f: impl FnMut(&mut St) -> Option<T>,
    ) -> Option<T> {
        let mut changed = self.changed.subscribe();
        loop {
            if let Some(v) = f(&mut self.lock()) {
                return Some(v);
            }
            if *cancel.borrow() {
                return None;
            }
            let sleep = async {
                match until {
                    Some(t) => tokio::time::sleep_until(t.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                r = changed.changed() => if r.is_err() { return None },
                r = cancel.changed() => if r.is_err() { cancel_closed(cancel) },
                () = sleep => return f(&mut self.lock()),
            }
        }
    }
}

/// A dropped sender means the client is gone: the same as cancelling.
fn cancel_closed(cancel: &mut watch::Receiver<bool>) {
    let (tx, rx) = watch::channel(true);
    drop(tx);
    *cancel = rx;
}

fn apply(st: &mut St, piece: Piece) {
    match piece {
        Piece::Text(bytes) => {
            if let Some(c) = st.capture.as_mut()
                && c.started
                && c.status.is_none()
            {
                c.text(&bytes);
            }
        }
        Piece::Mark(Mark::Ack { id, syntax }) => {
            if let Some(c) = st.capture.as_mut()
                && c.id == id
            {
                c.acked = true;
                c.syntax = syntax;
            }
        }
        Piece::Mark(Mark::Start) => {
            st.phase = Phase::Busy;
            if let Some(c) = st.capture.as_mut()
                && c.acked
            {
                c.started = true;
            }
        }
        Piece::Mark(Mark::Prompt { id, nonce, status }) => {
            // An end mark for this command without its value was not
            // printed by the shell: it is output, an escape sequence like
            // any other, and changes nothing.
            //
            // What remains: the terminal's value is in no process's
            // environment and the shell's descriptor for it is closed, but
            // the agent's own command can read the shell's variables (both
            // values among them), and a process that inherited the terminal
            // can still print into a later command's output, which nothing
            // here can tell from that command's own.
            if let Some(c) = st.capture.as_ref()
                && id == Some(c.id)
                && nonce != c.nonce
            {
                return;
            }
            st.phase = Phase::Prompt(Instant::now());
            if let Some(c) = st.capture.as_mut()
                && c.acked
                && id == Some(c.id)
                && c.status.is_none()
            {
                c.flush();
                let mut status = status;
                if !c.started {
                    // The shell ran nothing, and the status it gives is the
                    // last command's: a command that does not parse fails
                    // as bash fails it; an empty one, or a comment, does
                    // nothing and succeeds.
                    status = match c.syntax.take() {
                        Some(syntax) => {
                            c.emit(format!("{syntax}\n"));
                            2
                        }
                        None => 0,
                    };
                }
                c.status = Some(status);
            }
        }
        Piece::Mark(Mark::Ready) => {
            if st.phase != Phase::Gone {
                st.phase = Phase::Ready;
            }
            // A prompt after the command started and before its end mark:
            // the command replaced the hook that prints the end mark.
            if let Some(c) = st.capture.as_mut()
                && c.acked
                && c.started
                && c.status.is_none()
            {
                c.end_unknown();
            }
        }
        Piece::Mark(Mark::Again { id }) => {
            if let Some(c) = st.capture.as_mut()
                && c.id == id
                && !c.acked
            {
                c.again = true;
            }
        }
        Piece::Mark(Mark::Unknown { id, nonce }) => {
            if let Some(c) = st.capture.as_mut()
                && c.acked
                && c.id == id
                && c.nonce == nonce
                && c.status.is_none()
            {
                c.end_unknown();
                if st.phase != Phase::Gone {
                    st.phase = Phase::Ready;
                }
            }
        }
    }
}

/// `bash.run` params.
#[derive(Debug, Deserialize)]
pub struct RunParams {
    pub command: String,
    #[serde(default)]
    pub timeout_secs: Option<f64>,
}

/// `bash.run`'s result.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct RunResult {
    pub exit_code: i32,
    pub output: String,
    pub truncated: bool,
    pub total_bytes: u64,
    pub timed_out: bool,
    /// The shell's state (its directory, its variables) was lost: the
    /// shell had exited and this command ran in a new one, or this
    /// command could not be stopped and the next one runs in a new one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub state_lost: bool,
}

fn busy() -> ErrorInfo {
    ErrorInfo::new(
        "terminal_busy",
        "the user is using the agent's terminal: a program they started there is still running. \
         Try again later, or ask the user to finish it.",
    )
}

fn cancelled() -> ErrorInfo {
    ErrorInfo::new("aborted", "the command was cancelled")
}

impl Terminals {
    /// Runs one of the agent's commands in the `agent` terminal. Deltas of
    /// its output go to `deltas` as they arrive. Setting `cancel` (or
    /// dropping its sender) aborts the command.
    pub async fn run(
        &self,
        params: RunParams,
        deltas: Deltas,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<RunResult, ErrorInfo> {
        if params.command.contains('\0') {
            return Err(ErrorInfo::new("invalid_request", "the command holds a NUL byte"));
        }
        let timeout = params
            .timeout_secs
            .filter(|t| t.is_finite() && *t > 0.0)
            .map(|t| Duration::from_secs_f64(t.min(1e9)));
        // One command at a time; a second waits for the first.
        let _one = tokio::select! {
            guard = self.inner.run_lock.lock() => guard,
            () = cancelled_future(&mut cancel) => return Err(cancelled()),
        };
        let (term, mut state_lost) = self.agent_terminal()?;
        let Some(shell) = term.agent.clone() else {
            return Err(ErrorInfo::new("internal", "the agent terminal has no marks"));
        };

        self.wait_ready(&shell, &mut cancel).await?;

        let nonce = hex::encode(rand::random::<[u8; 8]>());
        // What is in the shell's process group before the command, and the
        // last process id given out: for the interrupt, and to know the
        // shell's job notices.
        let before = super::procs::group_members(term.pid, term.pid);
        let id = {
            let mut st = shell.lock();
            let id = st.next_id;
            st.next_id += 1;
            st.capture = Some(Capture {
                id,
                nonce: nonce.clone(),
                acked: false,
                again: false,
                syntax: None,
                started: false,
                status: None,
                utf8: Utf8::default(),
                notices: Notices::new(super::procs::last_pid()),
                tail: Tail::new(OUTPUT_TAIL),
                deltas,
            });
            id
        };
        let mut again = false;
        loop {
            let _ = term.write(super::shell::payload(id, &nonce, &params.command));
            let acked = shell
                .wait(Some(Instant::now() + ACK_WAIT), &mut cancel, |st| {
                    match (st.phase, st.capture.as_mut()) {
                        (_, Some(c)) if c.acked => Some(Ok(())),
                        (_, Some(c)) if c.again => {
                            c.again = false;
                            Some(Err(true))
                        }
                        (Phase::Gone, _) => Some(Err(false)),
                        _ => None,
                    }
                })
                .await;
            match acked {
                Some(Ok(())) => break,
                // The shell ran an empty line, so that its prompt hook puts
                // PS0 back, and asks for the command again: once.
                Some(Err(true)) if !again => {
                    again = true;
                    if let Err(e) = self.wait_ready(&shell, &mut cancel).await {
                        shell.lock().capture = None;
                        return Err(e);
                    }
                }
                _ => {
                    shell.lock().capture = None;
                    if *cancel.borrow() {
                        return Err(cancelled());
                    }
                    return Err(ErrorInfo::new(
                        "internal",
                        "the agent's shell did not take the command",
                    ));
                }
            }
        }

        let deadline = timeout.map(|t| Instant::now() + t);
        let mut idle = 0;
        let ended = loop {
            // Looked at again on a timer too: a command that replaced the
            // prompt settings ends with no mark at all.
            let tick = Instant::now() + PROBE_TICK;
            let until = deadline.map_or(tick, |d| d.min(tick));
            let got = shell
                .wait(Some(until), &mut cancel, |st| {
                    if let Some(status) = st.capture.as_ref().and_then(|c| c.status) {
                        return Some(Ok(status));
                    }
                    st.exit.map(Err)
                })
                .await;
            if got.is_some() || *cancel.borrow() || deadline.is_some_and(|d| Instant::now() >= d) {
                break got;
            }
            // The command started, its end mark has not come, and the shell
            // waits in its line editor: ask it, once each time it is found
            // so, whether it is at a new prompt. The answer comes after
            // anything the shell printed before, its end mark among them.
            let started = shell.lock().capture.as_ref().is_some_and(|c| c.started);
            if started && super::procs::in_line_editor(term.pid) {
                idle += 1;
                if idle == PROBE_AFTER {
                    let _ = term.write(super::shell::PROBE.to_vec());
                }
            } else {
                idle = 0;
            }
        };
        let (exit_code, timed_out) = match ended {
            Some(Ok(status)) => (status, false),
            Some(Err(shell_exit)) => {
                // The command ended the shell (`exit`, or it was killed).
                state_lost = true;
                (shell_exit.unwrap_or(1), false)
            }
            None => {
                let timed_out = !*cancel.borrow();
                match self.interrupt(&term, &shell, &before).await {
                    Some(status) => (status, timed_out),
                    None => {
                        state_lost = true;
                        (137, timed_out)
                    }
                }
            }
        };
        let (output, truncated, total_bytes) = {
            let mut st = shell.lock();
            match st.capture.take() {
                Some(mut c) => {
                    c.flush();
                    let total = c.tail.total;
                    let (text, truncated) = c.tail.take();
                    (text, truncated, total)
                }
                None => (String::new(), false, 0),
            }
        };
        Ok(RunResult {
            exit_code,
            output,
            truncated,
            total_bytes,
            timed_out,
            state_lost,
        })
    }

    /// Waits for the shell's prompt: a new shell gets time to start; a busy
    /// one, the busy wait.
    async fn wait_ready(&self, shell: &Shell, cancel: &mut watch::Receiver<bool>) -> Result<(), ErrorInfo> {
        let started_at = Instant::now();
        let busy_wait = self.inner.busy_wait;
        // The busy wait counts from when the shell is seen started: a new
        // shell slow to show its first prompt is not the user's program.
        let mut up_at: Option<Instant> = None;
        let mut check = |st: &mut St| {
            if st.phase != Phase::Starting && up_at.is_none() {
                up_at = Some(Instant::now());
            }
            match st.phase {
                Phase::Ready => Some(Ok(())),
                Phase::Prompt(at) if at.elapsed() >= PROMPT_SETTLE => Some(Ok(())),
                Phase::Gone => Some(Err(ErrorInfo::new(
                    "internal",
                    "the agent's shell exited before it could run the command",
                ))),
                Phase::Starting if started_at.elapsed() >= START_WAIT => {
                    Some(Err(ErrorInfo::new("internal", "the agent's shell did not start")))
                }
                Phase::Busy | Phase::Prompt(_) if up_at.is_some_and(|t| t.elapsed() >= busy_wait) => {
                    Some(Err(busy()))
                }
                _ => None,
            }
        };
        // Looked at again on a timer too: a busy shell may print nothing.
        loop {
            let tick = Some(Instant::now() + Duration::from_millis(100));
            if let Some(r) = shell.wait(tick, cancel, &mut check).await {
                return r;
            }
            if *cancel.borrow() {
                return Err(cancelled());
            }
        }
    }

    /// Stops the running command as Ctrl-C would, then kills what is left
    /// of it, then gives the shell up. The command's status when the shell
    /// came back to its prompt; `None` when the terminal was ended.
    async fn interrupt(&self, term: &Arc<Term>, shell: &Shell, before: &BTreeSet<(i32, u64)>) -> Option<i32> {
        // Its prompt comes after whatever output is still on the way.
        if let Some(c) = shell.lock().capture.as_ref() {
            c.deltas.unbind();
        }
        let (_keep, mut never) = watch::channel(false);
        let status = |st: &mut St| {
            if st.phase == Phase::Gone {
                return Some(None);
            }
            st.capture.as_ref().and_then(|c| c.status).map(Some)
        };
        super::procs::signal_foreground(term.pid, nix::sys::signal::Signal::SIGINT);
        if let Some(got) = shell
            .wait(Some(Instant::now() + INTERRUPT_GRACE), &mut never, status)
            .await
        {
            return got;
        }
        // What is left of it: the foreground job, or, with job control off,
        // what the command started in the shell's group, but not the shell.
        let killed = super::procs::kill_foreground(term.pid, before);
        if killed > 0 {
            tracing::info!(killed, "killed what was left of the agent's command");
        }
        if let Some(got) = shell
            .wait(Some(Instant::now() + INTERRUPT_GRACE), &mut never, status)
            .await
        {
            return got;
        }
        tracing::warn!("the agent's shell did not come back to its prompt; ending its terminal");
        self.end_terminal(term).await;
        None
    }
}

async fn cancelled_future(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await;
}

/// Serves `bash.run` on one socket connection: deltas, then the result,
/// one JSON line each. The client closing its side aborts the command.
pub async fn serve<R, W>(terms: &Terminals, params: Value, mut read: R, mut write: W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let params: RunParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            let error = ErrorInfo::new("invalid_request", format!("bad bash.run params: {e}"));
            write_line(&mut write, &json!({"ok": false, "error": error})).await?;
            return write.shutdown().await;
        }
    };
    let (delta_tx, mut output) = deltas();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let runner = terms.clone();
    let mut run = tokio::spawn(async move { runner.run(params, delta_tx, cancel_rx).await });
    let mut buf = [0u8; 256];
    loop {
        tokio::select! {
            biased;
            Some(text) = output.next() => {
                if write_line(&mut write, &json!({"delta": text})).await.is_err() {
                    let _ = cancel_tx.send(true);
                    return Ok(());
                }
                output.sent(text.len());
            }
            result = &mut run => {
                let text = output.rest();
                if !text.is_empty() {
                    write_line(&mut write, &json!({"delta": text})).await?;
                }
                let body = match result {
                    Ok(Ok(result)) => json!({"ok": true, "result": result}),
                    Ok(Err(error)) => json!({"ok": false, "error": error}),
                    Err(e) => json!({"ok": false, "error": ErrorInfo::new("internal", format!("bash.run failed: {e}"))}),
                };
                write_line(&mut write, &body).await?;
                return write.shutdown().await;
            }
            n = read.read(&mut buf) => {
                if matches!(n, Ok(0) | Err(_)) {
                    // The client went away: the command is aborted, and
                    // the run carries on alone until it has stopped it.
                    let _ = cancel_tx.send(true);
                    return Ok(());
                }
            }
        }
    }
}

async fn write_line<W: AsyncWrite + Unpin>(write: &mut W, value: &Value) -> std::io::Result<()> {
    write.write_all(format!("{value}\n").as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell_with_capture() -> (Shell, DeltaReader) {
        let shell = Shell::new();
        let (tx, rx) = deltas();
        shell.lock().capture = Some(Capture {
            id: 3,
            nonce: "n3".to_owned(),
            acked: false,
            again: false,
            syntax: None,
            started: false,
            status: None,
            utf8: Utf8::default(),
            notices: Notices::new(None),
            tail: Tail::new(OUTPUT_TAIL),
            deltas: tx,
        });
        (shell, rx)
    }

    fn mark(shell: &Shell, body: &str) -> Vec<u8> {
        format!("\x1b]6973;{};{body}\x07", shell.token).into_bytes()
    }

    #[test]
    fn output_between_the_start_and_the_prompt_is_the_commands() {
        let (shell, mut rx) = shell_with_capture();
        shell.feed(b"before ");
        shell.feed(&mark(&shell, "a;3"));
        shell.feed(b"$ echo hi\r\n");
        shell.feed(&mark(&shell, "s"));
        shell.feed(b"hi\r\n");
        // A mark printed by the command, without the token, is text.
        shell.feed(b"\x1b]6973;guess;p;3;n3;0\x07");
        shell.feed(&[b"]6973;".as_slice(), shell.token.as_bytes(), b";p;3;n3;9\n"].concat());
        assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), None);
        shell.feed(&mark(&shell, "p;3;n3;1"));
        shell.feed(&mark(&shell, "r"));
        let st = shell.lock();
        let c = st.capture.as_ref().expect("capture");
        assert_eq!(c.status, Some(1));
        assert_eq!(st.phase, Phase::Ready);
        drop(st);
        let got = rx.rest();
        assert_eq!(got, format!("hi\n]6973;{};p;3;n3;9\n", shell.token));
    }

    #[test]
    fn a_command_that_does_not_parse_reports_bash_s_complaint() {
        let (shell, mut rx) = shell_with_capture();
        shell.feed(&mark(&shell, "a;3;bash: syntax error near `then'"));
        shell.feed(b"$ if then\r\nbash: syntax error near unexpected token `then'\r\n");
        shell.feed(&mark(&shell, "p;3;n3;2"));
        assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), Some(2));
        assert_eq!(rx.rest(), "bash: syntax error near `then'\n");
    }

    #[test]
    fn another_commands_prompt_does_not_end_this_one() {
        let (shell, _rx) = shell_with_capture();
        shell.feed(&mark(&shell, "s"));
        shell.feed(&mark(&shell, "p;;;0"));
        shell.feed(&mark(&shell, "a;3"));
        shell.feed(&mark(&shell, "p;2;n2;0"));
        assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), None);
        shell.feed(&mark(&shell, "p;3;n3;0"));
        assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), Some(0));
    }

    #[test]
    fn an_end_mark_without_the_commands_value_is_output() {
        let (shell, mut rx) = shell_with_capture();
        shell.feed(&mark(&shell, "a;3"));
        shell.feed(&mark(&shell, "s"));
        shell.feed(b"one\r\n");
        // The terminal's value with another command value, or none.
        shell.feed(&mark(&shell, "p;3;n4;0"));
        shell.feed(&mark(&shell, "p;3;;0"));
        // The command's value with another terminal value.
        shell.feed(b"\x1b]6973;guess;p;3;n3;0\x07");
        shell.feed(b"two\r\n");
        {
            let st = shell.lock();
            assert_eq!(st.capture.as_ref().and_then(|c| c.status), None);
            assert_eq!(st.phase, Phase::Busy, "a forged mark changes nothing");
        }
        shell.feed(&mark(&shell, "p;3;n3;5"));
        assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), Some(5));
        let got = rx.rest();
        assert_eq!(got, "one\ntwo\n");
    }

    #[test]
    fn a_prompt_without_the_end_mark_ends_the_command_with_its_status_unknown() {
        // The prompt's own mark, after the command started.
        let (shell, _rx) = shell_with_capture();
        shell.feed(&mark(&shell, "a;3"));
        // The line editor's redraw before the command starts is not it.
        shell.feed(&mark(&shell, "r"));
        assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), None);
        shell.feed(&mark(&shell, "s"));
        shell.feed(b"out");
        shell.feed(&mark(&shell, "r"));
        let st = shell.lock();
        let c = st.capture.as_ref().expect("capture");
        assert_eq!(c.status, Some(0));
        assert_eq!(c.tail.clone_text(), format!("out\n{UNKNOWN_STATUS}"));
        drop(st);

        // The answer to the daemon's question, with the command's value
        // only.
        let (shell, _rx) = shell_with_capture();
        shell.feed(&mark(&shell, "a;3"));
        shell.feed(&mark(&shell, "s"));
        shell.feed(b"out\r\n");
        shell.feed(&mark(&shell, "u;3;n4"));
        shell.feed(&mark(&shell, "u;2;n3"));
        assert_eq!(shell.lock().capture.as_ref().and_then(|c| c.status), None);
        shell.feed(&mark(&shell, "u;3;n3"));
        let st = shell.lock();
        let c = st.capture.as_ref().expect("capture");
        assert_eq!(c.status, Some(0));
        assert_eq!(c.tail.clone_text(), format!("out\n{UNKNOWN_STATUS}"));
        assert_eq!(st.phase, Phase::Ready);
    }

    #[test]
    fn job_notices_are_taken_out_and_lines_like_them_held_only_to_their_end() {
        let mut n = Notices::new(None);
        // Split anywhere.
        let text = "a\n[1] 123\n[12] 4\n[x] 1\n[1]x\n[1] 2 3\nlast [1] 5\n[3] 9";
        for cut in 0..text.len() {
            let (a, b) = text.split_at(cut);
            let mut n = Notices::new(None);
            let mut got = n.push(a);
            got.push_str(&n.push(b));
            got.push_str(&n.finish());
            assert_eq!(got, "a\n[x] 1\n[1]x\n[1] 2 3\nlast [1] 5\n[3] 9", "cut at {cut}");
        }
        // Ordinary text is not held.
        assert_eq!(n.push("hello"), "hello");
        assert_eq!(n.push(" there\n[1"), " there\n");
        assert_eq!(n.push("0]"), "");
        assert_eq!(n.push(" go"), "[10] go");
        // A process id given out before the command was sent is output.
        assert!(!Notices::is_notice(Some(100), "[1] 100"));
        assert!(super::super::procs::given_between(101, 100, 105));
        assert!(super::super::procs::given_between(3, 32760, 5));
        assert!(!super::super::procs::given_between(50, 32760, 5));
    }

    #[test]
    fn the_shell_asks_again_only_for_a_command_it_did_not_take() {
        let (shell, _rx) = shell_with_capture();
        shell.feed(&mark(&shell, "w;2"));
        assert!(!shell.lock().capture.as_ref().expect("capture").again);
        shell.feed(&mark(&shell, "w;3"));
        assert!(shell.lock().capture.as_ref().expect("capture").again);
    }
}
