//! The connection's side of the terminals: numbers attached to terminals,
//! the `term.*` requests, and the frames of input and output
//! (daemon-protocol.md, Terminals).

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::Utc;
use nanode_proto::daemon::{
    ControlCall, ControlRequest, DaemonFrame, DaemonToControl, Response, TermDetach, TermOpen,
    TermOpenResult, TermResize,
};
use nanode_proto::frame::FrameKind;
use nanode_proto::{AGENT_TERMINAL_ID, ErrorInfo, codes};
use tokio::sync::mpsc;

use super::terminal::{Term, WriteOp};
use super::{MAX_UNSENT, Report, SCROLLBACK, Terminals};
use crate::sync::{Budget, lock};

/// What the connection sends for the terminals.
pub enum LinkOut {
    /// A `res` to a `term.*` request.
    Text(Box<DaemonToControl>),
    /// An output frame, and how many of its bytes count against the bound.
    Frame(Vec<u8>, usize),
}

/// The current connection's attaches.
pub(super) struct Conn {
    pub(super) id: u64,
    pub(super) out: mpsc::UnboundedSender<LinkOut>,
    pub(super) budget: Arc<Budget>,
    pub(super) next_number: u32,
    /// Number to terminal id.
    pub(super) attaches: BTreeMap<u32, String>,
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

/// Whether a request is one of the terminals'.
pub fn handles(call: &ControlCall) -> bool {
    matches!(
        call,
        ControlCall::TermOpen(_) | ControlCall::TermResize(_) | ControlCall::TermDetach(_)
    )
}

impl Terminals {
    /// A new connection: its attaches start at number 1. Any earlier
    /// connection's attaches end.
    pub fn connect(&self) -> Link {
        let (out, rx) = mpsc::unbounded_channel();
        let budget = Arc::new(Budget::new(MAX_UNSENT));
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
    pub(super) async fn output(&self, term: &Term, bytes: &[u8]) {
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
}

/// One connection's side of the terminals. Dropping it ends its attaches.
pub struct Link {
    pub(super) terms: Terminals,
    pub(super) id: u64,
    pub(super) rx: mpsc::UnboundedReceiver<LinkOut>,
    pub(super) budget: Arc<Budget>,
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
