//! The terminal relay (client-protocol.md, `term.*` and Binary frames;
//! daemon-protocol.md, Terminals).
//!
//! A client's `term.open` wakes the thread, waits for it to be `active`
//! with its daemon connected, and asks that connection for `term.open`.
//! The daemon's `number` is mapped to a `channel` on the client socket,
//! never reused there. Binary frames are relayed both ways with only the
//! header rewritten: their bytes are not read, stored, logged or batched.
//!
//! Everything here is in memory under one lock that is never held across
//! an await. What one socket or thread can hold is bounded:
//!
//! - a socket holds at most [`MAX_CHANNELS_PER_SOCKET`] channels and a
//!   thread [`MAX_ATTACHES_PER_THREAD`] attaches, attaches being opened
//!   included;
//! - input waits in one queue per daemon connection of at most
//!   [`INPUT_QUEUE_FRAMES`] frames of at most [`MAX_INPUT_BYTES`]; a
//!   client whose frame does not fit is not read until it does;
//! - output to a client goes through the socket's queue, which closes the
//!   socket with 4408 past [`crate::hub::MAX_QUEUED_BINARY_BYTES`];
//! - while an attach is being answered, a connection holds at most
//!   [`EARLY_OUTPUT_BYTES`] of output for numbers it has no route for, and
//!   it leaves at most [`MAX_OPENS_IN_FLIGHT`] `term.open` unanswered.
//!
//! Nothing here outlives the process: after a restart clients and daemons
//! reconnect, and a client attaches again.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bytes::{BufMut, Bytes, BytesMut};
use nanode_proto::client::{ServerMsg, TermAttached, TermClosed, TermFrame};
use nanode_proto::common::{ErrorInfo, ThreadState, ThreadStateReason, is_valid_opaque_id};
use nanode_proto::daemon::{ControlCall, DaemonFrame, TermDetach, TermOpenResult, TermResize};
use nanode_proto::frame::FrameKind;
use nanode_proto::{ErrorCode, client};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::hub::{ClientSink, ConnId, DaemonCmd, SocketId, next_id};

/// Channels one client socket may hold, attaches being opened included.
pub const MAX_CHANNELS_PER_SOCKET: usize = 8;

/// Attaches one thread may have across all sockets, those being opened
/// included.
pub const MAX_ATTACHES_PER_THREAD: usize = 16;

/// The most terminal bytes in one input frame; a longer one closes the
/// client socket with 1009.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

/// Input frames queued for one daemon connection. A client with a frame
/// that does not fit is not read until there is room.
pub const INPUT_QUEUE_FRAMES: usize = 16;

/// Output is sent to a client in frames of at most this many bytes.
pub const OUTPUT_CHUNK_BYTES: usize = 64 * 1024;

/// Output a daemon connection holds, while an attach is being answered,
/// for numbers it has no route for yet (the daemon may send an attach's
/// scrollback before its answer).
pub const EARLY_OUTPUT_BYTES: usize = 1024 * 1024;

/// `term.open` requests one daemon connection may leave unanswered.
pub const MAX_OPENS_IN_FLIGHT: usize = 64;

/// `cols` a terminal may have.
pub const COLS: RangeInclusive<u16> = 2..=500;

/// `rows` a terminal may have.
pub const ROWS: RangeInclusive<u16> = 1..=200;

/// Terminal traffic moves `last_used_at` at most this often per thread.
const TOUCH_EVERY: Duration = Duration::from_secs(60);

/// How long an opening waits before asking again when the connection it
/// sent to ended before taking the request.
const RESEND_AFTER: Duration = Duration::from_millis(100);

/// How often an opening wakes a thread it finds asleep again. It also
/// looks at the thread this often when no notice came, in case one was
/// missed.
const REWAKE_EVERY: Duration = Duration::from_secs(5);

/// Where one channel's frames go at the daemon.
#[derive(Debug, Clone)]
struct Route {
    thread_id: Uuid,
    conn: ConnId,
    number: u32,
    terminal_id: String,
}

#[derive(Debug)]
struct SocketTerms {
    sink: ClientSink,
    /// The next channel to give; channels are never reused on a socket.
    next_channel: u32,
    channels: HashMap<u16, Route>,
}

/// A thread's daemon connection, as the relay knows it.
#[derive(Debug)]
struct Link {
    conn: ConnId,
    generation: i64,
    user_id: Uuid,
    cmd: mpsc::UnboundedSender<DaemonCmd>,
    input: mpsc::Sender<Bytes>,
    /// Attached numbers and the channel each goes to.
    numbers: HashMap<u32, (SocketId, u16)>,
    last_touch: Option<Instant>,
}

#[derive(Debug)]
struct Opening {
    socket: SocketId,
    thread_id: Uuid,
    req_id: String,
}

#[derive(Debug, Default)]
struct Inner {
    sockets: HashMap<SocketId, SocketTerms>,
    links: HashMap<Uuid, Link>,
    openings: HashMap<u64, Opening>,
}

impl Inner {
    fn socket_load(&self, socket: SocketId) -> usize {
        let channels = self.sockets.get(&socket).map_or(0, |s| s.channels.len());
        channels + self.openings.values().filter(|o| o.socket == socket).count()
    }

    fn thread_load(&self, thread_id: Uuid) -> usize {
        let attached = self.links.get(&thread_id).map_or(0, |l| l.numbers.len());
        attached
            + self
                .openings
                .values()
                .filter(|o| o.thread_id == thread_id)
                .count()
    }

    /// End every attach of `link`: each channel gets `term.closed` without
    /// an exit code.
    fn end_link(&mut self, link: &Link) {
        for (socket, channel) in link.numbers.values() {
            if let Some(s) = self.sockets.get_mut(socket)
                && s.channels.remove(channel).is_some()
            {
                s.sink.send(&closed_msg(*channel, None));
            }
        }
    }
}

fn closed_msg(channel: u16, exit_code: Option<i32>) -> ServerMsg {
    ServerMsg::TermClosed(TermClosed { channel, exit_code })
}

/// Why an answered `term.open` could not be given a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orphan {
    /// The opening was given up (its socket closed, or it timed out).
    GivenUp,
    /// The answer came on a connection that is no longer the thread's.
    StaleConnection,
    /// The daemon answered a number already attached.
    NumberInUse,
    /// The socket has used every channel number.
    NoChannel,
}

/// Where a client's input frame goes.
#[derive(Debug)]
pub struct InputTarget {
    /// The thread.
    pub thread_id: Uuid,
    /// The daemon's number.
    pub number: u32,
    /// The connection's input queue.
    pub queue: mpsc::Sender<Bytes>,
    /// The owner, when this frame should move `last_used_at`.
    pub touch: Option<Uuid>,
}

/// What [`Relay::output`] did with a frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Output {
    /// Sent to its channel. `touch` is the owner when it should move
    /// `last_used_at`.
    Sent {
        /// The owner, when due.
        touch: Option<Uuid>,
    },
    /// No channel is attached to that number on that connection.
    NoRoute,
}

/// The relay. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct Relay {
    inner: Arc<Mutex<Inner>>,
    dropped: Arc<AtomicU64>,
    /// Told when a daemon connects or a thread changes, so that openings
    /// waiting for a daemon look again (`term.open`).
    changed: Arc<tokio::sync::Notify>,
}

impl Relay {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // ---- Client sockets ---------------------------------------------------

    /// A client socket opened.
    pub fn socket_opened(&self, sink: &ClientSink) {
        self.lock().sockets.insert(
            sink.id,
            SocketTerms {
                sink: sink.clone(),
                next_channel: 1,
                channels: HashMap::new(),
            },
        );
    }

    /// A client socket closed: each of its attaches is detached at the
    /// daemon, and its openings are given up (an answer that comes later
    /// is detached when it comes).
    pub fn socket_closed(&self, socket: SocketId) {
        let mut inner = self.lock();
        inner.openings.retain(|_, o| o.socket != socket);
        let Some(terms) = inner.sockets.remove(&socket) else {
            return;
        };
        for route in terms.channels.into_values() {
            detach_at_daemon(&mut inner, &route);
        }
    }

    /// Frames dropped since the process started: client frames for a
    /// channel the socket does not hold or of the wrong kind, and daemon
    /// frames for a number with no channel.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Count a dropped frame.
    pub fn count_dropped(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// Channels the socket holds.
    pub fn channels_of(&self, socket: SocketId) -> usize {
        self.lock().sockets.get(&socket).map_or(0, |s| s.channels.len())
    }

    /// Take a place for an attach of `thread_id` on `socket`, under both
    /// limits. The place is held until [`Relay::attached`] or
    /// [`Relay::give_up`].
    pub fn reserve(&self, socket: SocketId, thread_id: Uuid, req_id: &str) -> ApiResult<u64> {
        let mut inner = self.lock();
        if !inner.sockets.contains_key(&socket) {
            return Err(ApiError::new(ErrorCode::Unavailable, "The socket is closing."));
        }
        if inner.socket_load(socket) >= MAX_CHANNELS_PER_SOCKET {
            return Err(ApiError::new(
                ErrorCode::TerminalLimit,
                format!("A socket holds at most {MAX_CHANNELS_PER_SOCKET} terminal channels."),
            ));
        }
        if inner.thread_load(thread_id) >= MAX_ATTACHES_PER_THREAD {
            return Err(ApiError::new(
                ErrorCode::TerminalLimit,
                format!("A thread has at most {MAX_ATTACHES_PER_THREAD} terminal attaches."),
            ));
        }
        let ticket = next_id();
        inner.openings.insert(
            ticket,
            Opening {
                socket,
                thread_id,
                req_id: req_id.to_owned(),
            },
        );
        Ok(ticket)
    }

    /// Give up an opening. An answer that comes later is detached. False
    /// when it was no longer open: it attached, or was given up already.
    pub fn give_up(&self, ticket: u64) -> bool {
        self.lock().openings.remove(&ticket).is_some()
    }

    /// The thread's daemon connection: its id, generation and commands.
    pub fn link(&self, thread_id: Uuid) -> Option<(ConnId, i64, mpsc::UnboundedSender<DaemonCmd>)> {
        self.lock()
            .links
            .get(&thread_id)
            .map(|l| (l.conn, l.generation, l.cmd.clone()))
    }

    /// The daemon answered `term.open` for `ticket` on `conn`: give the
    /// attach a channel and queue `term.attached`, before any output frame
    /// for it. On `Err` nothing is attached and the caller detaches the
    /// number at the daemon.
    pub fn attached(
        &self,
        ticket: u64,
        thread_id: Uuid,
        conn: ConnId,
        result: &TermOpenResult,
    ) -> Result<u16, Orphan> {
        let mut inner = self.lock();
        let Some(opening) = inner.openings.remove(&ticket) else {
            return Err(Orphan::GivenUp);
        };
        let Some(link) = inner.links.get(&thread_id).filter(|l| l.conn == conn) else {
            return Err(Orphan::StaleConnection);
        };
        if link.numbers.contains_key(&result.number) {
            return Err(Orphan::NumberInUse);
        }
        let Some(terms) = inner.sockets.get_mut(&opening.socket) else {
            return Err(Orphan::GivenUp);
        };
        let Ok(channel) = u16::try_from(terms.next_channel) else {
            return Err(Orphan::NoChannel);
        };
        terms.next_channel += 1;
        terms.channels.insert(
            channel,
            Route {
                thread_id,
                conn,
                number: result.number,
                terminal_id: result.terminal_id.clone(),
            },
        );
        terms.sink.send(&ServerMsg::TermAttached(TermAttached {
            req_id: opening.req_id,
            thread_id,
            terminal_id: result.terminal_id.clone(),
            channel,
            cols: result.cols,
            rows: result.rows,
        }));
        let socket = opening.socket;
        if let Some(link) = inner.links.get_mut(&thread_id) {
            link.numbers.insert(result.number, (socket, channel));
        }
        Ok(channel)
    }

    /// The client detached `channel`: it gets `term.closed` without an
    /// exit code, and the daemon is told if the attach's connection is
    /// still there. Nothing for a channel the socket does not hold.
    pub fn detach(&self, socket: SocketId, channel: u16) {
        let mut inner = self.lock();
        let Some(terms) = inner.sockets.get_mut(&socket) else {
            return;
        };
        let Some(route) = terms.channels.remove(&channel) else {
            return;
        };
        terms.sink.send(&closed_msg(channel, None));
        detach_at_daemon(&mut inner, &route);
    }

    /// Ask the daemon to resize the terminal of `channel`. False for a
    /// channel the socket does not hold.
    pub fn resize(&self, socket: SocketId, channel: u16, cols: u16, rows: u16) -> bool {
        let inner = self.lock();
        let Some(route) = inner.sockets.get(&socket).and_then(|s| s.channels.get(&channel)) else {
            return false;
        };
        if let Some(link) = inner.links.get(&route.thread_id).filter(|l| l.conn == route.conn) {
            let _ = link
                .cmd
                .send(DaemonCmd::Notify(ControlCall::TermResize(TermResize {
                    number: route.number,
                    cols,
                    rows,
                })));
        }
        true
    }

    /// Where an input frame for `channel` goes; `None` for a channel the
    /// socket does not hold.
    pub fn input_target(&self, socket: SocketId, channel: u16) -> Option<InputTarget> {
        let mut inner = self.lock();
        let route = inner.sockets.get(&socket)?.channels.get(&channel)?.clone();
        let link = inner
            .links
            .get_mut(&route.thread_id)
            .filter(|l| l.conn == route.conn)?;
        Some(InputTarget {
            thread_id: route.thread_id,
            number: route.number,
            queue: link.input.clone(),
            touch: touch_due(link),
        })
    }

    /// A thread changed (its state, its generation): openings waiting for
    /// a daemon look again. Called by `Core::publish`.
    pub fn thread_changed(&self) {
        self.changed.notify_waiters();
    }

    // ---- Daemon connections -------------------------------------------------

    /// A daemon connection of `thread_id` was accepted. Attaches through an
    /// older one end. Returns the receiving end of the input queue, which
    /// the connection writes to the daemon.
    pub fn daemon_connected(
        &self,
        thread_id: Uuid,
        user_id: Uuid,
        conn: ConnId,
        generation: i64,
        cmd: mpsc::UnboundedSender<DaemonCmd>,
    ) -> mpsc::Receiver<Bytes> {
        let (input, rx) = mpsc::channel(INPUT_QUEUE_FRAMES);
        {
            let mut inner = self.lock();
            let link = Link {
                conn,
                generation,
                user_id,
                cmd,
                input,
                numbers: HashMap::new(),
                last_touch: None,
            };
            if let Some(old) = inner.links.insert(thread_id, link) {
                inner.end_link(&old);
            }
        }
        self.changed.notify_waiters();
        rx
    }

    /// A daemon connection ended: every channel attached through it gets
    /// `term.closed` without an exit code.
    pub fn daemon_gone(&self, thread_id: Uuid, conn: ConnId) {
        let mut inner = self.lock();
        if inner.links.get(&thread_id).is_some_and(|l| l.conn == conn)
            && let Some(old) = inner.links.remove(&thread_id)
        {
            inner.end_link(&old);
        }
    }

    /// The daemon reported a terminal ended: its channels on `conn` get
    /// `term.closed` with the exit code.
    pub fn terminal_closed(&self, thread_id: Uuid, conn: ConnId, terminal_id: &str, exit_code: Option<i32>) {
        let mut inner = self.lock();
        let Some(link) = inner.links.get(&thread_id).filter(|l| l.conn == conn) else {
            return;
        };
        let attaches: Vec<(u32, SocketId, u16)> =
            link.numbers.iter().map(|(n, (s, c))| (*n, *s, *c)).collect();
        let mut ended = Vec::new();
        for (number, socket, channel) in attaches {
            let Some(terms) = inner.sockets.get_mut(&socket) else {
                continue;
            };
            if terms
                .channels
                .get(&channel)
                .is_some_and(|r| r.terminal_id == terminal_id)
            {
                terms.channels.remove(&channel);
                terms.sink.send(&closed_msg(channel, exit_code));
                ended.push(number);
            }
        }
        if let Some(link) = inner.links.get_mut(&thread_id) {
            for number in ended {
                link.numbers.remove(&number);
            }
        }
    }

    /// An output frame from the daemon on `conn`: sent to its channel with
    /// the header rewritten, in pieces of at most [`OUTPUT_CHUNK_BYTES`].
    pub fn output(&self, thread_id: Uuid, conn: ConnId, number: u32, data: &[u8]) -> Output {
        let mut inner = self.lock();
        let Some(link) = inner.links.get_mut(&thread_id).filter(|l| l.conn == conn) else {
            return Output::NoRoute;
        };
        let Some(&(socket, channel)) = link.numbers.get(&number) else {
            return Output::NoRoute;
        };
        let touch = touch_due(link);
        let Some(terms) = inner.sockets.get(&socket) else {
            return Output::NoRoute;
        };
        if data.is_empty() {
            terms.sink.send_binary(client_frame(channel, &[]));
        }
        for piece in data.chunks(OUTPUT_CHUNK_BYTES) {
            terms.sink.send_binary(client_frame(channel, piece));
        }
        Output::Sent { touch }
    }

    /// Input frames waiting for the thread's daemon connection.
    pub fn input_queue_len(&self, thread_id: Uuid) -> Option<usize> {
        self.lock()
            .links
            .get(&thread_id)
            .map(|l| l.input.max_capacity() - l.input.capacity())
    }
}

/// The owner, when terminal traffic should move `last_used_at` again.
fn touch_due(link: &mut Link) -> Option<Uuid> {
    let due = link.last_touch.is_none_or(|t| t.elapsed() >= TOUCH_EVERY);
    if due {
        link.last_touch = Some(Instant::now());
        Some(link.user_id)
    } else {
        None
    }
}

/// Forget `route`'s number and tell its connection, if it is still the
/// thread's. A connection that is gone has ended the attach already.
fn detach_at_daemon(inner: &mut Inner, route: &Route) {
    if let Some(link) = inner
        .links
        .get_mut(&route.thread_id)
        .filter(|l| l.conn == route.conn)
    {
        link.numbers.remove(&route.number);
        let _ = link
            .cmd
            .send(DaemonCmd::Notify(ControlCall::TermDetach(TermDetach {
                number: route.number,
            })));
    }
}

/// A client output frame.
fn client_frame(channel: u16, data: &[u8]) -> Bytes {
    let mut out = BytesMut::with_capacity(TermFrame::HEADER_LEN + data.len());
    out.put_u8(FrameKind::Output as u8);
    out.put_u16(channel);
    out.put_slice(data);
    out.freeze()
}

/// A daemon input frame.
pub fn daemon_input_frame(number: u32, data: &[u8]) -> Bytes {
    let mut out = BytesMut::with_capacity(DaemonFrame::HEADER_LEN + data.len());
    out.put_u8(FrameKind::Input as u8);
    out.put_u32(number);
    out.put_slice(data);
    out.freeze()
}

/// The header of a client frame: its kind byte and channel, and where its
/// data starts. `None` for a frame shorter than the header.
pub fn client_header(frame: &[u8]) -> Option<(u8, u16)> {
    let (&kind, rest) = frame.split_first()?;
    let (channel, _) = rest.split_first_chunk::<2>()?;
    Some((kind, u16::from_be_bytes(*channel)))
}

/// The header of a daemon frame: its kind byte and number. `None` for a
/// frame shorter than the header.
pub fn daemon_header(frame: &[u8]) -> Option<(u8, u32)> {
    let (&kind, rest) = frame.split_first()?;
    let (number, _) = rest.split_first_chunk::<4>()?;
    Some((kind, u32::from_be_bytes(*number)))
}

/// `cols` and `rows` within range, else `invalid_request`.
pub fn check_size(cols: u16, rows: u16) -> ApiResult<()> {
    if COLS.contains(&cols) && ROWS.contains(&rows) {
        Ok(())
    } else {
        Err(ApiError::invalid("cols is 2 to 500 and rows 1 to 200."))
    }
}

/// Answer a client's `term.open`: `term.attached` (sent by the relay) or
/// `error` with the `req_id`. Runs beside the socket's read loop; gives up
/// quietly when the socket closes.
pub async fn open(core: Core, sink: ClientSink, user_id: Uuid, op: client::TermOpen) {
    let req_id = op.req_id.clone();
    let result = tokio::select! {
        r = open_inner(&core, &sink, user_id, op) => r,
        () = core.shutdown.cancelled() => Ok(()),
    };
    if let Err(e) = result {
        sink.send(&ServerMsg::Error(client::ErrorMsg {
            code: e.code.clone(),
            message: e.message.clone(),
            reference: Some(req_id),
        }));
    }
}

/// Gives up the opening when dropped. After an attach the opening is gone
/// already and this does nothing.
struct Ticket<'a> {
    relay: &'a Relay,
    id: u64,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.relay.give_up(self.id);
    }
}

/// A thread that cannot run is refused at once.
fn refuse_state(thread: &crate::store::ThreadRow) -> ApiResult<()> {
    match thread.state() {
        ThreadState::Deleting => Err(ApiError::thread_deleting()),
        ThreadState::Failed => Err(ApiError::new(
            ErrorCode::ThreadNotActive,
            "The thread has failed; send it a message to try again.",
        )),
        _ if thread.archived_at.is_some() => Err(ApiError::new(
            ErrorCode::ThreadNotActive,
            "The thread is archived.",
        )),
        _ => Ok(()),
    }
}

async fn open_inner(core: &Core, sink: &ClientSink, user_id: Uuid, op: client::TermOpen) -> ApiResult<()> {
    check_size(op.cols, op.rows)?;
    if op.terminal_id.as_deref().is_some_and(|t| !is_valid_opaque_id(t)) {
        return Err(ApiError::invalid("terminal_id must be 1 to 64 ASCII characters."));
    }
    let thread_id = op.thread_id;
    let thread = core
        .store
        .user_thread(user_id, thread_id)
        .await?
        .ok_or_else(ApiError::thread_not_found)?;
    refuse_state(&thread)?;
    let relay = &core.terminals;
    let ticket = Ticket {
        relay,
        id: relay.reserve(sink.id, thread_id, &op.req_id)?,
    };
    let deadline = tokio::time::Instant::now() + core.tunables.terminal_open_wait;
    let mut touched = false;
    loop {
        let Some(cmd) = (tokio::select! {
            r = wait_for_daemon(core, user_id, thread_id, !op.no_wake, deadline) => r?,
            () = sink.closed() => return Ok(()),
        }) else {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "The thread's machine did not come up in time.",
            ));
        };
        if !touched {
            // Opening a terminal counts as use, as a live view does.
            core.touch_used(user_id, thread_id).await?;
            touched = true;
        }
        let (reply, answer) = tokio::sync::oneshot::channel();
        let sent = cmd
            .send(DaemonCmd::TermOpen {
                open: nanode_proto::daemon::TermOpen {
                    terminal_id: op.terminal_id.clone(),
                    cols: op.cols,
                    rows: op.rows,
                },
                ticket: ticket.id,
                reply,
            })
            .is_ok();
        if !sent {
            // The connection ended before it took the request: nothing was
            // asked of the daemon, so ask the next one.
            tokio::time::sleep(RESEND_AFTER).await;
            continue;
        }
        // The answer is waited for within the same limit as the daemon:
        // one limit for the whole opening.
        let answered = tokio::select! {
            r = tokio::time::timeout_at(deadline, answer) => r,
            () = sink.closed() => return Ok(()),
        };
        match answered {
            Ok(Ok(Ok(()))) => return Ok(()),
            Ok(Ok(Err(info))) => return Err(daemon_refusal(info)),
            // The connection ended before answering. Attaching to a named
            // terminal is safe to ask again; making a new one is not (the
            // first may have made one, which `caught_up.terminals` lists).
            Ok(Err(_)) if op.terminal_id.is_some() && tokio::time::Instant::now() < deadline => {}
            Ok(Err(_)) => {
                return Err(ApiError::new(
                    ErrorCode::Unavailable,
                    "The connection to the thread's machine ended before the terminal opened.",
                ));
            }
            // No answer in time. One that comes now is detached; one that
            // came just before has attached.
            Err(_) if !relay.give_up(ticket.id) => return Ok(()),
            Err(_) => {
                return Err(ApiError::new(
                    ErrorCode::Unavailable,
                    "The thread's machine did not answer.",
                ));
            }
        }
    }
}

/// Wait until the thread is `active` with its daemon connected at its
/// generation, waking it while it sleeps if `wake`; without, a thread that
/// is not active or waking is refused. `None` at the deadline. Looks at
/// the thread when a daemon connects or a thread changes (the relay's
/// notice), and every [`REWAKE_EVERY`] in case a notice was missed.
async fn wait_for_daemon(
    core: &Core,
    user_id: Uuid,
    thread_id: Uuid,
    wake: bool,
    deadline: tokio::time::Instant,
) -> ApiResult<Option<mpsc::UnboundedSender<DaemonCmd>>> {
    let changed = core.terminals.changed.clone();
    let mut woken: Option<tokio::time::Instant> = None;
    loop {
        // Listening before looking: a notice given while the thread is
        // read is not lost.
        let notified = changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        tracing::trace!(%thread_id, "terminal open: looking at the thread");
        let thread = core
            .store
            .user_thread(user_id, thread_id)
            .await?
            .ok_or_else(ApiError::thread_not_found)?;
        refuse_state(&thread)?;
        match thread.state() {
            ThreadState::Active => {
                if let Some((_, generation, cmd)) = core.terminals.link(thread_id)
                    && generation == thread.generation
                {
                    return Ok(Some(cmd));
                }
            }
            ThreadState::Waking => {}
            _ if !wake => {
                return Err(ApiError::new(
                    ErrorCode::ThreadNotActive,
                    "The thread's machine is not running.",
                ));
            }
            ThreadState::Cold | ThreadState::Warm if woken.is_none_or(|t| t.elapsed() >= REWAKE_EVERY) => {
                core.wake_soon(thread_id, ThreadStateReason::from("terminal"));
                woken = Some(tokio::time::Instant::now());
            }
            _ => {}
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        tokio::select! {
            () = notified => {}
            () = tokio::time::sleep_until(deadline.min(now + REWAKE_EVERY)) => {}
        }
    }
}

/// The client's error for a daemon's refusal of `term.open`.
fn daemon_refusal(info: ErrorInfo) -> ApiError {
    match info.code {
        ErrorCode::TerminalNotFound | ErrorCode::TerminalLimit | ErrorCode::InvalidRequest => {
            ApiError::new(info.code, info.message)
        }
        _ => ApiError::new(ErrorCode::Unavailable, "The terminal could not be opened."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::{ClientQueue, Outbound};

    fn result(number: u32) -> TermOpenResult {
        TermOpenResult {
            terminal_id: "u1".to_owned(),
            number,
            cols: 80,
            rows: 24,
            created: true,
        }
    }

    async fn next_msg(queue: &mut ClientQueue) -> ServerMsg {
        match queue.recv().await {
            Some(Outbound::Text(t)) => serde_json::from_str(&t).unwrap(),
            other => panic!("expected a message, got {other:?}"),
        }
    }

    fn setup() -> (
        Relay,
        ClientSink,
        ClientQueue,
        Uuid,
        mpsc::UnboundedReceiver<DaemonCmd>,
        mpsc::Receiver<Bytes>,
    ) {
        let relay = Relay::default();
        let (sink, queue, _) = ClientSink::new(Uuid::new_v4(), 64);
        relay.socket_opened(&sink);
        let thread = Uuid::new_v4();
        let (cmd, cmds) = mpsc::unbounded_channel();
        let input = relay.daemon_connected(thread, sink.user_id, 1, 1, cmd);
        (relay, sink, queue, thread, cmds, input)
    }

    #[tokio::test]
    async fn an_answer_nobody_can_take_is_refused() {
        let (relay, sink, mut queue, thread, _cmds, _input) = setup();
        let t = relay.reserve(sink.id, thread, "r").unwrap();
        assert_eq!(
            relay.attached(t, thread, 2, &result(5)),
            Err(Orphan::StaleConnection)
        );
        let t = relay.reserve(sink.id, thread, "r").unwrap();
        assert_eq!(relay.attached(t, thread, 1, &result(5)), Ok(1));
        assert!(matches!(next_msg(&mut queue).await, ServerMsg::TermAttached(a) if a.channel == 1));
        let t = relay.reserve(sink.id, thread, "r").unwrap();
        assert_eq!(relay.attached(t, thread, 1, &result(5)), Err(Orphan::NumberInUse));
        let t = relay.reserve(sink.id, thread, "r").unwrap();
        assert!(relay.give_up(t));
        assert!(!relay.give_up(t));
        assert_eq!(relay.attached(t, thread, 1, &result(6)), Err(Orphan::GivenUp));
        relay.lock().sockets.get_mut(&sink.id).unwrap().next_channel = u32::from(u16::MAX) + 1;
        let t = relay.reserve(sink.id, thread, "r").unwrap();
        assert_eq!(relay.attached(t, thread, 1, &result(7)), Err(Orphan::NoChannel));
        // Every refused or given-up opening released its place.
        assert_eq!(relay.lock().openings.len(), 0);
    }

    #[tokio::test]
    async fn limits_count_openings() {
        let (relay, sink, _queue, thread, _cmds, _input) = setup();
        let tickets: Vec<u64> = (0..MAX_CHANNELS_PER_SOCKET)
            .map(|_| relay.reserve(sink.id, thread, "r").unwrap())
            .collect();
        let e = relay.reserve(sink.id, thread, "r").unwrap_err();
        assert_eq!(e.code, ErrorCode::TerminalLimit);
        relay.give_up(tickets[0]);
        assert!(relay.reserve(sink.id, thread, "r").is_ok());
        relay.socket_closed(sink.id);
        assert_eq!(relay.lock().openings.len(), 0);
        assert_eq!(
            relay.reserve(sink.id, thread, "r").unwrap_err().code,
            ErrorCode::Unavailable
        );
    }

    #[tokio::test]
    async fn ends_and_detaches() {
        let (relay, sink, mut queue, thread, mut cmds, _input) = setup();
        let t = relay.reserve(sink.id, thread, "r").unwrap();
        relay.attached(t, thread, 1, &result(5)).unwrap();
        let _ = next_msg(&mut queue).await;
        // A newer connection ends the older one's attaches.
        let (cmd, _cmds2) = mpsc::unbounded_channel();
        let _input2 = relay.daemon_connected(thread, sink.user_id, 2, 1, cmd);
        assert!(matches!(
            next_msg(&mut queue).await,
            ServerMsg::TermClosed(TermClosed {
                channel: 1,
                exit_code: None
            })
        ));
        assert_eq!(relay.channels_of(sink.id), 0);
        // The older connection going now changes nothing.
        relay.daemon_gone(thread, 1);
        assert!(relay.link(thread).is_some());
        // A socket's close detaches at the connection it attached through.
        let t = relay.reserve(sink.id, thread, "r").unwrap();
        relay.attached(t, thread, 2, &result(9)).unwrap();
        relay.socket_closed(sink.id);
        assert!(cmds.try_recv().is_err(), "nothing for the old connection");
        relay.daemon_gone(thread, 2);
        assert!(relay.link(thread).is_none());
        assert!(relay.lock().links.is_empty() && relay.lock().sockets.is_empty());
    }

    #[test]
    fn headers() {
        assert_eq!(client_header(&[1, 0, 7, 9]), Some((1, 7)));
        assert_eq!(client_header(&[1, 0]), None);
        assert_eq!(daemon_header(&[2, 0, 0, 1, 2, 9]), Some((2, 258)));
        assert_eq!(daemon_header(&[2, 0, 0, 1]), None);
        assert_eq!(&daemon_input_frame(258, b"x")[..], &[1, 0, 0, 1, 2, b'x']);
        assert_eq!(&client_frame(7, b"x")[..], &[2, 0, 7, b'x']);
    }
}
