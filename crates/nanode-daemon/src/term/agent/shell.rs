//! The `agent` terminal's shell as its marks tell it: where it is, and what
//! the command in it has printed.

use std::sync::Mutex;
use std::time::Instant;

use tokio::sync::watch;

use super::super::marks::{Mark, Parser, Piece, Tail, Utf8};
use super::super::procs;
use super::OUTPUT_TAIL;
use super::output::{Deltas, Notices};
use crate::sync::lock;

/// Where the shell is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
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

pub(super) struct St {
    pub(super) parser: Parser,
    pub(super) phase: Phase,
    pub(super) next_id: u64,
    pub(super) capture: Option<Capture>,
    /// The shell's exit code, once it has exited.
    pub(super) exit: Option<Option<i32>>,
}

/// The command the daemon handed the shell.
pub(super) struct Capture {
    pub(super) id: u64,
    /// The value the daemon made for this command, which its end mark
    /// must carry.
    pub(super) nonce: String,
    pub(super) acked: bool,
    /// The shell asked for the command again.
    pub(super) again: bool,
    pub(super) syntax: Option<String>,
    pub(super) started: bool,
    pub(super) status: Option<i32>,
    pub(super) utf8: Utf8,
    pub(super) notices: Notices,
    pub(super) tail: Tail,
    pub(super) deltas: Deltas,
}

impl Capture {
    fn text(&mut self, bytes: &[u8]) {
        let s = self.utf8.push(bytes);
        let s = self.notices.push(&s);
        self.emit(s);
    }

    /// Emits what is held back.
    pub(super) fn flush(&mut self) {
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

/// The line a command that replaced the shell's prompt settings ends with.
pub const UNKNOWN_STATUS: &str = "[nanode: the exit status is unknown: the command replaced the shell's \
                                  prompt settings (PROMPT_COMMAND, PS0 or PS1); reported as 0]\n";

impl St {
    /// A command about to be handed to the shell, which its marks will name
    /// by the id returned and by `nonce`.
    pub(super) fn start_capture(&mut self, nonce: &str, deltas: Deltas) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.capture = Some(Capture {
            id,
            nonce: nonce.to_owned(),
            acked: false,
            again: false,
            syntax: None,
            started: false,
            status: None,
            utf8: Utf8::default(),
            // The last process id given out tells the shell's job notices.
            notices: Notices::new(procs::last_pid()),
            tail: Tail::new(OUTPUT_TAIL),
            deltas,
        });
        id
    }

    /// The command is done with: the end of its output, whether some is
    /// missing before it, and how much there was in all.
    pub(super) fn take_output(&mut self) -> (String, bool, u64) {
        let Some(mut c) = self.capture.take() else {
            return (String::new(), false, 0);
        };
        c.flush();
        let total = c.tail.total;
        let (text, truncated) = c.tail.take();
        (text, truncated, total)
    }
}

impl Shell {
    pub fn new() -> Self {
        let token = hex::encode(rand::random::<[u8; 16]>());
        Self {
            st: Mutex::new(St {
                parser: Parser::new(&token),
                phase: Phase::Starting,
                next_id: 1,
                capture: None,
                exit: None,
            }),
            token,
            changed: watch::channel(0).0,
        }
    }

    /// The id the next command gets.
    #[cfg(test)]
    pub fn next_id(&self) -> u64 {
        self.lock().next_id
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, St> {
        lock(&self.st)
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
    pub(super) async fn wait<T>(
        &self,
        until: Instant,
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
            tokio::select! {
                r = changed.changed() => if r.is_err() { return None },
                r = cancel.changed() => if r.is_err() { cancel_closed(cancel) },
                () = tokio::time::sleep_until(until.into()) => return f(&mut self.lock()),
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
