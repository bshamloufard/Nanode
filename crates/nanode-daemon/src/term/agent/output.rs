//! A command's output on its way to whoever asked for it, without the shell's
//! own notices.

use std::sync::Arc;

use tokio::sync::mpsc;

use super::super::{MAX_UNSENT, procs};
use crate::sync::Budget;

/// A command's output on its way to whoever asked for it. The queue holds
/// as much unsent as a connection's terminals may ([`MAX_UNSENT`]);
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
    let unsent = Arc::new(Budget::new(MAX_UNSENT));
    (
        Deltas {
            queue: tx,
            unsent: unsent.clone(),
        },
        DeltaReader { queue: rx, unsent },
    )
}

impl Deltas {
    pub(super) fn send(&self, text: String) {
        self.unsent.add(text.len());
        let _ = self.queue.send(text);
    }

    /// Waits until the queue is within its bound, or nobody reads it.
    pub(super) async fn room(&self) {
        tokio::select! {
            () = self.unsent.reserve(0) => {}
            () = self.queue.closed() => {}
        }
    }

    /// Lifts the bound: a command being stopped must be read to its end.
    pub(super) fn unbind(&self) {
        self.unsent.close();
    }
}

impl DeltaReader {
    /// The output that has come, once there is any.
    pub(super) async fn next(&mut self) -> Option<String> {
        let mut text = self.queue.recv().await?;
        text.push_str(&self.rest());
        Some(text)
    }

    /// The output that is there now.
    pub(super) fn rest(&mut self) -> String {
        let mut text = String::new();
        while let Ok(more) = self.queue.try_recv() {
            text.push_str(&more);
        }
        text
    }

    /// `n` bytes of it went out.
    pub(super) fn sent(&self, n: usize) {
        self.unsent.release(n);
    }
}

/// Takes bash's job notices out of a command's output: `[<job>] <pid>`,
/// which an interactive shell prints when a job starts in the background,
/// for a process given out since the command was sent. (With job control
/// off during the agent's commands, bash prints no `Done` notices.) A line
/// that could be one is held back until its end.
#[derive(Default)]
pub(super) struct Notices {
    /// The start of the current line, while it could be a notice.
    line: Option<String>,
    /// The last process id given out when the command was sent; `None`
    /// when it cannot be read, and any process id is taken.
    from: Option<i32>,
}

impl Notices {
    pub(super) fn new(from: Option<i32>) -> Self {
        Self {
            line: Some(String::new()),
            from,
        }
    }

    pub(super) fn push(&mut self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for part in s.split_inclusive('\n') {
            let ended = part.ends_with('\n');
            match &mut self.line {
                // The usual line: nothing of it looks like a notice.
                Some(line) if line.is_empty() && !part.starts_with('[') => {
                    out.push_str(part);
                    self.line = None;
                }
                Some(line) => {
                    line.push_str(part);
                    let dropped = ended && Self::is_notice(self.from, line.trim_end_matches('\n'));
                    if !dropped && (ended || !could_be_notice(line)) {
                        out.push_str(line);
                        self.line = None;
                    }
                }
                None => out.push_str(part),
            }
            if ended {
                self.line = Some(String::new());
            }
        }
        out
    }

    /// Releases what is held back.
    pub(super) fn finish(&mut self) -> String {
        self.line.replace(String::new()).unwrap_or_default()
    }

    pub(super) fn is_notice(from: Option<i32>, line: &str) -> bool {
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
        match (from, procs::last_pid()) {
            (Some(from), Some(to)) => procs::given_between(pid, from, to),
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
