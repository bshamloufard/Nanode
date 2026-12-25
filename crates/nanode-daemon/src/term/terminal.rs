//! One terminal: its input, its size and its scrollback.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use nanode_proto::{TerminalInfo, TerminalOwner};
use pty_process::Size;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use super::agent;
use crate::sync::lock;

/// The most input queued for a terminal and not yet taken by it; more is
/// dropped.
pub const MAX_QUEUED_INPUT: usize = 4 * 1024 * 1024;

/// One terminal.
pub(super) struct Term {
    pub(super) id: String,
    pub(super) owner: TerminalOwner,
    pub(super) seq: u64,
    pub(super) pid: i32,
    pub(super) start: u64,
    pub(super) input: mpsc::UnboundedSender<WriteOp>,
    /// Bytes of input queued and not yet written to the terminal.
    pub(super) queued: Arc<AtomicUsize>,
    /// Input is being dropped (it was logged).
    pub(super) dropping: AtomicBool,
    pub(super) data: Mutex<TermData>,
    /// The `agent` terminal's marks.
    pub(super) agent: Option<Arc<agent::Shell>>,
    /// The daemon ended it: no exit code is reported.
    pub(super) ended_by_daemon: AtomicBool,
}

pub(super) struct TermData {
    pub(super) cols: u16,
    pub(super) rows: u16,
    pub(super) scrollback: VecDeque<u8>,
}

pub(super) enum WriteOp {
    Bytes(Vec<u8>),
    Resize(u16, u16),
    Close,
}

impl Term {
    pub(super) fn info(&self) -> TerminalInfo {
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

    pub(super) fn resize(&self, cols: u16, rows: u16) {
        let mut data = lock(&self.data);
        data.cols = cols;
        data.rows = rows;
        let _ = self.input.send(WriteOp::Resize(cols, rows));
    }

    /// Queues input; whether it was taken. Past [`MAX_QUEUED_INPUT`] not
    /// yet written to the terminal (input pasted into a program that does
    /// not read), it is dropped, and that is logged once per burst.
    pub(super) fn write(&self, bytes: Vec<u8>) -> bool {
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
}

/// A shell's exit code: its status, or 128 and the signal that killed it.
pub(super) fn code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(1)
}

/// Writes a terminal's input in order, and resizes it.
pub(super) async fn write_loop(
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
