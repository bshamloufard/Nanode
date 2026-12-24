//! The in-memory hub: per thread, fan-out of committed events in `seq`
//! order to subscribed client sockets, the gate and coalescing of deltas,
//! and the open-item text a subscriber gets in `caught_up` (events.md,
//! guarantees 2 and 7 to 10). Also the registry of client sockets per user
//! (for `thread.patch`, one socket per device, and each socket's
//! `presence`, which push decisions read) and of the one daemon connection
//! per thread (for inputs and control messages).
//!
//! Everything here is synchronous under one lock and never awaits, so the
//! order in which callers publish is the order subscribers see. Callers
//! publish a thread's events in `seq` order ([`crate::core::Core::commit`]
//! holds a per-thread lock from the append to the publish).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use axum::extract::ws::Utf8Bytes;
use nanode_proto::Event;
use nanode_proto::client::{Baseline, CaughtUp, EventMsg, ServerMsg, Thread, ThreadPatch};
use nanode_proto::common::{ControlHolder, DeltaKind, DesktopInfo, TaskInfo, TaskState, TerminalInfo};
use nanode_proto::daemon::{Abort, ApprovalResolution, ControlCall, Response, Tokens};
use nanode_proto::events::{Delta, EventData, OpenItem, is_input_type};
use nanode_proto::text::{STREAM_WINDOW_BYTES, char_len, cut_to_bytes, cut_to_chars, tail_bytes};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::store::ThreadRow;

/// Identifies one client socket for the life of the process.
pub type SocketId = u64;

/// Identifies one daemon connection for the life of the process.
pub type ConnId = u64;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A fresh process-unique id for a socket or connection.
pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Closes a socket with a code; the first code wins.
#[derive(Debug, Default)]
pub struct Closer {
    token: CancellationToken,
    code: OnceLock<u16>,
}

impl Closer {
    /// Ask the socket to close with `code`.
    pub fn close(&self, code: u16) {
        let _ = self.code.set(code);
        self.token.cancel();
    }

    /// The code asked for, once closed.
    pub fn code(&self) -> Option<u16> {
        self.code.get().copied()
    }

    /// Resolves when a close is asked for.
    pub async fn closed(&self) {
        self.token.cancelled().await;
    }
}

/// The most terminal output bytes queued for one client socket. Past it
/// the socket is closed with 4408, as for a full queue.
pub const MAX_QUEUED_BINARY_BYTES: usize = 4 * 1024 * 1024;

/// A frame queued for a client socket.
#[derive(Debug)]
pub enum Outbound {
    /// A JSON message. Its bytes are shared by every socket it goes to.
    Text(Utf8Bytes),
    /// A terminal output frame, header included.
    Binary(bytes::Bytes),
}

/// The receiving end of a client socket's queue.
#[derive(Debug)]
pub struct ClientQueue {
    rx: mpsc::Receiver<Outbound>,
    binary_bytes: Arc<AtomicUsize>,
}

impl ClientQueue {
    /// The next frame to write; `None` once every sender is gone.
    pub async fn recv(&mut self) -> Option<Outbound> {
        let frame = self.rx.recv().await?;
        Some(self.taken(frame))
    }

    /// The next frame to write if one is queued already.
    pub fn try_recv(&mut self) -> Option<Outbound> {
        let frame = self.rx.try_recv().ok()?;
        Some(self.taken(frame))
    }

    fn taken(&self, frame: Outbound) -> Outbound {
        if let Outbound::Binary(bytes) = &frame {
            self.binary_bytes.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
        frame
    }
}

/// The sending half of a client socket: a bounded queue of frames. A
/// socket whose queue is full, or holds more than
/// [`MAX_QUEUED_BINARY_BYTES`] of terminal output, is closed with 4408
/// (client too slow).
#[derive(Debug, Clone)]
pub struct ClientSink {
    /// The socket.
    pub id: SocketId,
    /// Its user.
    pub user_id: Uuid,
    tx: mpsc::Sender<Outbound>,
    binary_bytes: Arc<AtomicUsize>,
    closer: Arc<Closer>,
}

impl ClientSink {
    /// A sink and the queue's receiving end.
    pub fn new(user_id: Uuid, capacity: usize) -> (Self, ClientQueue, Arc<Closer>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let closer = Arc::new(Closer::default());
        let binary_bytes = Arc::new(AtomicUsize::new(0));
        (
            Self {
                id: next_id(),
                user_id,
                tx,
                binary_bytes: binary_bytes.clone(),
                closer: closer.clone(),
            },
            ClientQueue { rx, binary_bytes },
            closer,
        )
    }

    /// Queue a frame; a full queue closes the socket with 4408.
    pub fn send_text(&self, text: Utf8Bytes) {
        if self.closer.code().is_some() {
            return;
        }
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(Outbound::Text(text)) {
            self.too_slow();
        }
    }

    /// Queue a terminal output frame; a full queue, or one past
    /// [`MAX_QUEUED_BINARY_BYTES`], closes the socket with 4408.
    pub fn send_binary(&self, frame: bytes::Bytes) {
        if self.closer.code().is_some() {
            return;
        }
        let len = frame.len();
        let queued = self.binary_bytes.fetch_add(len, Ordering::Relaxed) + len;
        if queued > MAX_QUEUED_BINARY_BYTES {
            self.binary_bytes.fetch_sub(len, Ordering::Relaxed);
            self.too_slow();
            return;
        }
        if let Err(e) = self.tx.try_send(Outbound::Binary(frame)) {
            self.binary_bytes.fetch_sub(len, Ordering::Relaxed);
            if matches!(e, mpsc::error::TrySendError::Full(_)) {
                self.too_slow();
            }
        }
    }

    fn too_slow(&self) {
        tracing::info!(socket = self.id, "client too slow, closing");
        self.closer.close(nanode_proto::client::close::TOO_SLOW);
    }

    /// Queue a message.
    pub fn send(&self, msg: &ServerMsg) {
        if let Some(text) = encode(msg) {
            self.send_text(text);
        }
    }

    /// Ask the socket to close.
    pub fn close(&self, code: u16) {
        self.closer.close(code);
    }

    /// Resolves when the socket is asked to close.
    pub async fn closed(&self) {
        self.closer.closed().await;
    }

    /// Whether the socket has been asked to close.
    pub fn is_closed(&self) -> bool {
        self.closer.code().is_some()
    }
}

/// Serialise a server message once, for any number of sockets.
pub fn encode(msg: &ServerMsg) -> Option<Utf8Bytes> {
    match serde_json::to_string(msg) {
        Ok(s) => Some(Utf8Bytes::from(s)),
        Err(e) => {
            tracing::error!(error = %e, "could not serialise a server message");
            None
        }
    }
}

/// What the hub tells a thread's daemon connection.
#[derive(Debug)]
pub enum DaemonCmd {
    /// A committed input event to deliver.
    Input(Event),
    /// Stop the open turn.
    Abort(Abort),
    /// A decision on an approval.
    Approval(ApprovalResolution),
    /// Fresh proxy and git tokens (sent by the connection itself; listed for
    /// completeness of what can reach the daemon).
    Tokens(Tokens),
    /// Close the connection with this code.
    Close(u16),
    /// Stop sending inputs: the thread is pausing.
    HoldInputs,
    /// Send the inputs held back, and make the thread `active` again if
    /// the harness runs: a message won over a pause.
    ReleaseInputs,
    /// A control-plane request (`capsule.write`, `shutdown`); the answer
    /// goes to `reply`. Dropped unanswered when the connection ends.
    Request {
        /// The method and its params.
        call: ControlCall,
        /// Where the answer goes.
        reply: tokio::sync::oneshot::Sender<Response>,
    },
    /// `term.open` for a client's attach. The connection hands the answer
    /// to the terminal relay under `ticket` before it reads another frame,
    /// then tells `reply` whether the attach was made.
    TermOpen {
        /// The params.
        open: nanode_proto::daemon::TermOpen,
        /// The relay's opening.
        ticket: u64,
        /// `Ok` once `term.attached` is queued to the client; the daemon's
        /// error otherwise. Dropped unanswered when the connection ends.
        reply: tokio::sync::oneshot::Sender<Result<(), nanode_proto::common::ErrorInfo>>,
    },
    /// A control-plane request whose answer nobody waits for
    /// (`term.resize`, `term.detach`).
    Notify(ControlCall),
    /// The user's secrets changed: send `secrets.changed`.
    SecretsChanged,
    /// The user's Claude plan or Anthropic key changed: send
    /// `claude_plan.changed`.
    ClaudePlanChanged,
}

/// The registered daemon connection of a thread.
#[derive(Debug, Clone)]
pub struct DaemonLink {
    /// The connection.
    pub conn: ConnId,
    /// The generation it holds a token for.
    pub generation: i64,
    /// Commands to it.
    pub tx: mpsc::UnboundedSender<DaemonCmd>,
}

/// The most text the hub holds for one open `text` or `reasoning` item: the
/// tail, for the snapshot in `caught_up` (daemon-protocol.md, Quotas). The
/// whole text arrives with `item.completed`.
pub const HELD_TEXT_BYTES: usize = 256 * 1024;

/// The most open items of one thread that hold text. Deltas for further
/// items are dropped until one completes.
pub const HELD_ITEMS_PER_THREAD: usize = 16;

/// The bytes held for an open item of this kind.
fn held_cap(kind: &DeltaKind) -> usize {
    match kind {
        DeltaKind::ToolOutput => STREAM_WINDOW_BYTES,
        _ => HELD_TEXT_BYTES,
    }
}

/// Text held for one open item and delta kind.
#[derive(Debug)]
struct HeldText {
    /// At least the last `cap` bytes of the text; up to a quarter more
    /// between trims, so that trimming is not a copy per delta.
    text: String,
    /// Characters cut off before `text`.
    base: u64,
    /// Characters in `text`.
    chars: u64,
    /// The snapshot's limit in bytes.
    cap: usize,
    /// A coalesced delta not yet forwarded: its offset, text and characters.
    pending: Option<(u64, String, u64)>,
}

impl HeldText {
    fn new(cap: usize) -> Self {
        Self {
            text: String::new(),
            base: 0,
            chars: 0,
            cap,
            pending: None,
        }
    }

    fn len(&self) -> u64 {
        self.base + self.chars
    }

    /// The last `cap` bytes, cut on a character boundary, and the number of
    /// characters before them.
    fn snapshot(&self) -> (u64, &str) {
        let tail = tail_bytes(&self.text, self.cap);
        let cut = &self.text[..self.text.len() - tail.len()];
        (self.base + char_len(cut) as u64, tail)
    }

    /// Apply a delta (events.md, guarantee 10). Returns `None` for a gap,
    /// else the bytes of held text it had to walk, which the caller counts
    /// against the connection's quota along with the delta itself.
    fn apply(&mut self, offset: u64, text: &str) -> Option<usize> {
        if offset > self.len() {
            return None;
        }
        let mut walked = 0;
        if offset < self.base {
            self.text.clear();
            self.base = offset;
            self.chars = 0;
        } else if offset < self.len() {
            let keep = offset - self.base;
            let cut = cut_to_chars(&self.text, usize::try_from(keep).unwrap_or(usize::MAX)).len();
            walked += cut;
            self.text.truncate(cut);
            self.chars = keep;
        }
        let text_chars = char_len(text) as u64;
        self.text.push_str(text);
        self.chars += text_chars;
        let limit = self.cap + self.cap / 4;
        if self.text.len() > limit {
            let (base, tail) = self.snapshot();
            let cut = self.text.len() - tail.len();
            walked += self.text.len();
            self.chars -= base - self.base;
            self.base = base;
            self.text.drain(..cut);
        }
        self.pending = Some(match self.pending.take() {
            Some((p_off, mut p_text, p_chars)) if offset >= p_off && offset <= p_off + p_chars => {
                let keep = offset - p_off;
                if keep < p_chars {
                    let cut = cut_to_chars(&p_text, usize::try_from(keep).unwrap_or(usize::MAX)).len();
                    walked += cut;
                    p_text.truncate(cut);
                }
                p_text.push_str(text);
                (p_off, p_text, keep + text_chars)
            }
            // A rewind before what is pending (a repair delta), a jump the
            // held text already covers, or nothing pending: the new delta
            // alone brings any viewer up to date from its offset.
            _ => (offset, text.to_owned(), text_chars),
        });
        if self.pending.as_ref().is_some_and(|(_, p, _)| p.len() > limit) {
            // Forward the tail only; a viewer further behind sees a gap and
            // waits for `item.completed`.
            let (base, tail) = self.snapshot();
            walked += self.text.len();
            self.pending = Some((base, tail.to_owned(), self.len() - base));
        }
        Some(walked)
    }
}

/// One open item.
#[derive(Debug)]
struct OpenItemState {
    /// The delta kind its `kind` streams. An item restored after a restart
    /// takes the kind of its first delta.
    main_kind: Option<DeltaKind>,
    /// Held text of the main kind, once a delta has arrived.
    held: Option<HeldText>,
}

/// Where a subscriber is in its opening sequence.
#[derive(Debug)]
enum SubState {
    /// Registered; the socket is replaying from Postgres. Live events are
    /// buffered.
    Opening { ticket: u64, buffer: Vec<Event> },
    /// Replay done up to `last_sent`, but the hub has not yet published that
    /// far; `caught_up` goes out when it has.
    Awaiting { last_sent: i64 },
    /// `caught_up` sent: events and deltas flow.
    Live { last_sent: i64 },
}

#[derive(Debug)]
struct Subscriber {
    sink: ClientSink,
    state: SubState,
}

#[derive(Debug)]
struct ThreadHub {
    /// The highest `seq` published since the process started.
    last_seq: Option<i64>,
    subscribers: HashMap<SocketId, Subscriber>,
    items: HashMap<String, OpenItemState>,
    /// Items that hold text.
    holding: usize,
    terminals: Vec<TerminalInfo>,
    /// The background tasks the daemon last reported, with the
    /// `task.started` and `task.ended` published since applied, so that
    /// `caught_up` at `seq` agrees with the events up to `seq`.
    tasks: Vec<TaskInfo>,
    desktop: DesktopInfo,
    /// Some item has a pending delta, and the thread is in
    /// [`HubInner::dirty`].
    dirty: bool,
}

impl Default for ThreadHub {
    fn default() -> Self {
        Self {
            last_seq: None,
            subscribers: HashMap::new(),
            items: HashMap::new(),
            holding: 0,
            terminals: Vec::new(),
            tasks: Vec::new(),
            desktop: DesktopInfo {
                running: false,
                control: ControlHolder::Agent,
            },
            dirty: false,
        }
    }
}

impl ThreadHub {
    fn caught_up(&self, thread_id: Uuid, seq: i64) -> ServerMsg {
        let mut open_items = Vec::new();
        let mut ids: Vec<&String> = self.items.keys().collect();
        ids.sort();
        for id in ids {
            let item = &self.items[id];
            let Some(kind) = &item.main_kind else { continue };
            let (text_offset, text) = item.held.as_ref().map_or((0, ""), HeldText::snapshot);
            open_items.push(OpenItem {
                item_id: id.clone(),
                kind: kind.clone(),
                text: text.to_owned(),
                text_offset,
            });
        }
        ServerMsg::CaughtUp(CaughtUp {
            thread_id,
            seq,
            open_items,
            terminals: self.terminals.clone(),
            tasks: self.tasks.clone(),
            desktop: self.desktop.clone(),
        })
    }

    /// Whether a subscriber hears deltas now.
    fn is_watched(&self) -> bool {
        self.subscribers
            .values()
            .any(|sub| matches!(sub.state, SubState::Live { .. }))
    }

    /// Forward the pending deltas of one item (or of all items) to live
    /// subscribers.
    fn flush(&mut self, thread_id: Uuid, only: Option<&str>) {
        let mut out = Vec::new();
        for (id, item) in &mut self.items {
            if only.is_some_and(|o| o != id) {
                continue;
            }
            if let (Some(kind), Some(held)) = (&item.main_kind, &mut item.held)
                && let Some((offset, text, _)) = held.pending.take()
            {
                out.push(ServerMsg::Delta(Delta {
                    thread_id,
                    item_id: id.clone(),
                    kind: kind.clone(),
                    offset,
                    text,
                }));
            }
        }
        if only.is_none() {
            self.dirty = false;
        }
        if !self.is_watched() {
            return;
        }
        for msg in out {
            let Some(text) = encode(&msg) else { continue };
            for sub in self.subscribers.values() {
                if matches!(sub.state, SubState::Live { .. }) {
                    sub.sink.send_text(text.clone());
                }
            }
        }
    }
}

#[derive(Debug, Default)]
struct HubInner {
    threads: HashMap<Uuid, ThreadHub>,
    /// The threads whose deltas wait for [`Hub::flush`].
    dirty: Vec<Uuid>,
    /// The newest row of each thread whose patch waits for [`Hub::flush`].
    unsent_patches: HashMap<Uuid, ThreadRow>,
    /// Open client sockets per user.
    users: HashMap<Uuid, HashMap<SocketId, ClientSink>>,
    /// The socket of each `(user, device)`.
    devices: HashMap<(Uuid, Uuid), SocketId>,
    /// The thread on screen of each socket whose last `presence` was
    /// `foreground` with a thread. Push decisions read it.
    on_screen: HashMap<SocketId, Uuid>,
    /// The daemon connection of each thread.
    daemons: HashMap<Uuid, DaemonLink>,
}

impl HubInner {
    /// Forget `only` this thread, or any, that nobody watches and nothing is
    /// open in. A forgotten thread's state is rebuilt from the database and
    /// from the next status and events, so what the hub missed (a commit
    /// whose answer was lost) is not held against the next subscriber.
    fn forget_unwatched(&mut self, only: Option<Uuid>) {
        let Self { threads, daemons, .. } = self;
        let is_unwatched = |id: &Uuid, t: &mut ThreadHub| {
            t.subscribers.is_empty() && t.items.is_empty() && !daemons.contains_key(id)
        };
        match only {
            Some(id) => {
                if threads.get_mut(&id).is_some_and(|t| is_unwatched(&id, t)) {
                    threads.remove(&id);
                }
            }
            None => threads.retain(|id, t| !is_unwatched(id, t)),
        }
    }

    /// Send a message to every socket of `user_id`; it is made only if there
    /// is one.
    fn send_to_user(&self, user_id: Uuid, msg: impl FnOnce() -> ServerMsg) {
        let Some(sockets) = self.users.get(&user_id) else {
            return;
        };
        let Some(text) = encode(&msg()) else { return };
        for sink in sockets.values() {
            sink.send_text(text.clone());
        }
    }
}

fn full_patch(thread: &ThreadRow) -> ServerMsg {
    ServerMsg::ThreadPatch(ThreadPatch::Full {
        thread: Box::new(thread.to_api()),
    })
}

/// The hub. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct Hub {
    inner: Arc<Mutex<HubInner>>,
    /// Told when something waits for [`Hub::flush`].
    flush_wanted: Arc<Notify>,
}

/// Item kinds and the delta kind each streams.
fn main_delta_kind(item_kind: &str) -> Option<DeltaKind> {
    match item_kind {
        "agent_message" => Some(DeltaKind::Text),
        "reasoning" => Some(DeltaKind::Reasoning),
        "tool_call" => Some(DeltaKind::ToolOutput),
        _ => None,
    }
}

fn item_of(event: &Event) -> Option<(String, String)> {
    let item = event.data.get("item")?;
    let id = item.get("id")?.as_str()?.to_owned();
    let kind = item.get("kind").and_then(|k| k.as_str()).unwrap_or("").to_owned();
    Some((id, kind))
}

impl Hub {
    /// An empty hub.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HubInner> {
        // A panic under this lock leaves maps that are still consistent
        // enough to serve; keep going rather than take the service down.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // ---- Client sockets -------------------------------------------------

    /// Register a client socket for `(user, device)`. Returns the socket it
    /// replaces, which the caller closes with 4409.
    pub fn register_socket(&self, device_id: Uuid, sink: &ClientSink) -> Option<ClientSink> {
        let mut inner = self.lock();
        let old = inner
            .devices
            .insert((sink.user_id, device_id), sink.id)
            .and_then(|old| inner.users.get(&sink.user_id).and_then(|m| m.get(&old)).cloned());
        inner
            .users
            .entry(sink.user_id)
            .or_default()
            .insert(sink.id, sink.clone());
        old
    }

    /// Forget a client socket and its subscriptions.
    pub fn unregister_socket(&self, device_id: Uuid, sink: &ClientSink) {
        let mut inner = self.lock();
        if inner.devices.get(&(sink.user_id, device_id)) == Some(&sink.id) {
            inner.devices.remove(&(sink.user_id, device_id));
        }
        inner.on_screen.remove(&sink.id);
        if let Some(m) = inner.users.get_mut(&sink.user_id) {
            m.remove(&sink.id);
            if m.is_empty() {
                inner.users.remove(&sink.user_id);
            }
        }
        for t in inner.threads.values_mut() {
            t.subscribers.remove(&sink.id);
        }
    }

    /// Record a socket's `presence`: the thread on screen when the app is
    /// in the foreground with a thread open, else `None`.
    pub fn set_presence(&self, sink: &ClientSink, on_screen: Option<Uuid>) {
        let mut inner = self.lock();
        match on_screen {
            Some(thread_id) => inner.on_screen.insert(sink.id, thread_id),
            None => inner.on_screen.remove(&sink.id),
        };
    }

    /// The user's devices whose open socket last said it is in the
    /// foreground on `thread_id` (client-protocol.md, Push notifications:
    /// the devices a push about the thread skips).
    pub fn devices_on_screen(&self, user_id: Uuid, thread_id: Uuid) -> Vec<Uuid> {
        let inner = self.lock();
        inner
            .devices
            .iter()
            .filter(|((user, _), socket)| {
                *user == user_id && inner.on_screen.get(*socket) == Some(&thread_id)
            })
            .map(|((_, device), _)| *device)
            .collect()
    }

    /// Every open client socket.
    pub fn all_sockets(&self) -> Vec<ClientSink> {
        self.lock()
            .users
            .values()
            .flat_map(|m| m.values().cloned())
            .collect()
    }

    /// Every open socket of a user.
    pub fn user_sockets(&self, user_id: Uuid) -> Vec<ClientSink> {
        self.lock()
            .users
            .get(&user_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Number of open sockets of a user.
    pub fn user_socket_count(&self, user_id: Uuid) -> usize {
        self.lock().users.get(&user_id).map_or(0, HashMap::len)
    }

    /// Send the whole thread to every socket of its owner.
    pub fn thread_patch(&self, thread: &ThreadRow) {
        let mut inner = self.lock();
        let says_it_too = |unsent: &ThreadRow| unsent.rev <= thread.rev;
        if inner.unsent_patches.get(&thread.id).is_some_and(says_it_too) {
            inner.unsent_patches.remove(&thread.id);
        }
        inner.send_to_user(thread.user_id, || full_patch(thread));
    }

    /// Like [`Hub::thread_patch`], with the next [`Hub::flush`]: of the
    /// patches until then only the newest is sent (client-protocol.md allows
    /// it). For changes that nobody waits for.
    pub fn thread_patch_soon(&self, thread: &ThreadRow) {
        let mut inner = self.lock();
        let is_old = |unsent: &ThreadRow| unsent.rev >= thread.rev;
        if !inner.users.contains_key(&thread.user_id)
            || inner.unsent_patches.get(&thread.id).is_some_and(is_old)
        {
            return;
        }
        inner.unsent_patches.insert(thread.id, thread.clone());
        self.flush_wanted.notify_one();
    }

    // ---- Subscriptions --------------------------------------------------

    /// Start (or restart) a subscription: register the live listener before
    /// the caller reads the log (guarantee 8). For a thread nobody watched
    /// until now, how far it was published is read again
    /// ([`Hub::knows_published`]). Returns a number that
    /// [`Hub::subscribe_finish`] must present.
    pub fn subscribe_begin(&self, thread_id: Uuid, sink: &ClientSink) -> u64 {
        let ticket = next_id();
        let mut inner = self.lock();
        inner.forget_unwatched(Some(thread_id));
        inner.threads.entry(thread_id).or_default().subscribers.insert(
            sink.id,
            Subscriber {
                sink: sink.clone(),
                state: SubState::Opening {
                    ticket,
                    buffer: Vec::new(),
                },
            },
        );
        ticket
    }

    /// Whether the hub knows how far the thread's events were published.
    /// It does not after it forgot the thread.
    pub fn knows_published(&self, thread_id: Uuid) -> bool {
        self.lock()
            .threads
            .get(&thread_id)
            .is_some_and(|t| t.last_seq.is_some())
    }

    /// Record that every event up to `seq` was published. Only for a caller
    /// holding the thread's commit lock.
    pub fn seed_published(&self, thread_id: Uuid, seq: i64) {
        let mut inner = self.lock();
        let thread = inner.threads.entry(thread_id).or_default();
        thread.last_seq = Some(thread.last_seq.map_or(seq, |s| s.max(seq)));
    }

    /// Queue `baseline` for a subscription still opening. Kept in the hub so
    /// that nothing for the thread can overtake it.
    pub fn send_baseline(&self, sink: &ClientSink, thread: Thread) {
        sink.send(&ServerMsg::Baseline(Baseline {
            thread_id: thread.id,
            thread,
        }));
    }

    /// The replay up to `last_sent` has been queued: send the buffered live
    /// events above it, then `caught_up` once the hub has published that far.
    pub fn subscribe_finish(&self, thread_id: Uuid, sink: &ClientSink, ticket: u64, mut last_sent: i64) {
        let mut inner = self.lock();
        let Some(thread) = inner.threads.get_mut(&thread_id) else {
            return;
        };
        let Some(sub) = thread.subscribers.get_mut(&sink.id) else {
            return;
        };
        let buffer = match &mut sub.state {
            SubState::Opening { ticket: g, buffer } if *g == ticket => std::mem::take(buffer),
            _ => return,
        };
        for event in buffer {
            if event.seq > last_sent {
                last_sent = event.seq;
                sub.sink.send(&ServerMsg::Event(EventMsg { event }));
            }
        }
        let published = thread.last_seq.unwrap_or(last_sent);
        if published >= last_sent {
            let caught_up = thread.caught_up(thread_id, last_sent);
            let sub = thread
                .subscribers
                .get_mut(&sink.id)
                .unwrap_or_else(|| unreachable!());
            sub.sink.send(&caught_up);
            sub.state = SubState::Live { last_sent };
        } else {
            sub.state = SubState::Awaiting { last_sent };
        }
    }

    /// Drop a subscription.
    pub fn unsubscribe(&self, thread_id: Uuid, socket: SocketId) {
        let mut inner = self.lock();
        if let Some(t) = inner.threads.get_mut(&thread_id) {
            t.subscribers.remove(&socket);
        }
    }

    // ---- Events and deltas ----------------------------------------------

    /// Fan out committed events of one thread, in `seq` order. Inputs also
    /// go to the thread's daemon connection.
    pub fn publish(&self, thread_id: Uuid, events: &[Event]) {
        if events.is_empty() {
            return;
        }
        let mut inner = self.lock();
        let daemon = inner.daemons.get(&thread_id).cloned();
        let thread = inner.threads.entry(thread_id).or_default();
        for event in events {
            match event.event_type.as_str() {
                "item.started" => {
                    if let Some((id, kind)) = item_of(event) {
                        thread.items.entry(id).or_insert_with(|| OpenItemState {
                            main_kind: main_delta_kind(&kind),
                            held: None,
                        });
                    }
                }
                "item.completed" => {
                    if let Some((id, _)) = item_of(event) {
                        // Pending deltas go out before the completion
                        // (guarantee 9); later ones find no item and drop.
                        thread.flush(thread_id, Some(&id));
                        if thread.items.remove(&id).is_some_and(|i| i.held.is_some()) {
                            thread.holding -= 1;
                        }
                    }
                }
                "task.started" | "task.ended" => apply_task_event(thread_id, &mut thread.tasks, event),
                "turn.completed" => {
                    // Items of a turn cannot outlive it.
                    thread.flush(thread_id, None);
                    thread.items.clear();
                    thread.holding = 0;
                }
                _ => {}
            }
            thread.last_seq = Some(thread.last_seq.map_or(event.seq, |s| s.max(event.seq)));
            // Written once, when the first subscriber wants it.
            let mut text = None;
            let mut frame = || {
                text.get_or_insert_with(|| encode(&ServerMsg::Event(EventMsg { event: event.clone() })))
                    .clone()
            };
            let mut caught_up_for = Vec::new();
            for (id, sub) in &mut thread.subscribers {
                match &mut sub.state {
                    SubState::Opening { buffer, .. } => buffer.push(event.clone()),
                    SubState::Awaiting { last_sent } => {
                        if event.seq > *last_sent {
                            if let Some(text) = frame() {
                                sub.sink.send_text(text);
                            }
                            *last_sent = event.seq;
                        }
                        if event.seq >= *last_sent {
                            caught_up_for.push((*id, *last_sent));
                        }
                    }
                    SubState::Live { last_sent } => {
                        if event.seq > *last_sent {
                            if let Some(text) = frame() {
                                sub.sink.send_text(text);
                            }
                            *last_sent = event.seq;
                        }
                    }
                }
            }
            for (id, seq) in caught_up_for {
                let msg = thread.caught_up(thread_id, seq);
                if let Some(sub) = thread.subscribers.get_mut(&id) {
                    sub.sink.send(&msg);
                    sub.state = SubState::Live { last_sent: seq };
                }
            }
            if is_input_type(&event.event_type)
                && let Some(link) = &daemon
            {
                let _ = link.tx.send(DaemonCmd::Input(event.clone()));
            }
        }
    }

    /// Take a delta from the daemon. Dropped unless the item's
    /// `item.started` has been fanned out and its `item.completed` has not
    /// (guarantee 9), when it is not of the item's kind, when its offset
    /// leaves a gap, and when [`HELD_ITEMS_PER_THREAD`] other items already
    /// hold text. Returns the bytes of held text the hub walked, for the
    /// connection's quota.
    pub fn delta(&self, thread_id: Uuid, item_id: &str, kind: &DeltaKind, offset: u64, text: &str) -> usize {
        let mut inner = self.lock();
        let HubInner { threads, dirty, .. } = &mut *inner;
        let Some(thread) = threads.get_mut(&thread_id) else {
            return 0;
        };
        let is_watched = thread.is_watched();
        let holding = thread.holding;
        let Some(item) = thread.items.get_mut(item_id) else {
            return 0;
        };
        match &item.main_kind {
            Some(k) if k != kind => return 0,
            Some(_) => {}
            None => item.main_kind = Some(kind.clone()),
        }
        if item.held.is_none() {
            if holding >= HELD_ITEMS_PER_THREAD {
                return 0;
            }
            item.held = Some(HeldText::new(held_cap(kind)));
            thread.holding += 1;
        }
        let held = item.held.as_mut().unwrap_or_else(|| unreachable!());
        let Some(walked) = held.apply(offset, text) else {
            return 0;
        };
        if !is_watched {
            // Whoever subscribes next has it from `caught_up`.
            held.pending = None;
        } else if !thread.dirty {
            thread.dirty = true;
            dirty.push(thread_id);
            self.flush_wanted.notify_one();
        }
        walked
    }

    /// Mark items as open that were started before this process saw them
    /// (after a restart), so the daemon's repair deltas are taken.
    pub fn restore_open_items(&self, thread_id: Uuid, item_ids: &[String]) {
        let mut inner = self.lock();
        let thread = inner.threads.entry(thread_id).or_default();
        for id in item_ids {
            thread.items.entry(id.clone()).or_insert_with(|| OpenItemState {
                main_kind: None,
                held: None,
            });
        }
    }

    /// Resolves when something waits for [`Hub::flush`]. For one caller at
    /// a time.
    pub async fn flush_wanted(&self) {
        self.flush_wanted.notified().await;
    }

    /// Send the coalesced deltas and thread patches.
    pub fn flush(&self) {
        let mut inner = self.lock();
        for thread_id in std::mem::take(&mut inner.dirty) {
            if let Some(thread) = inner.threads.get_mut(&thread_id)
                && thread.dirty
            {
                thread.flush(thread_id, None);
            }
        }
        for thread in std::mem::take(&mut inner.unsent_patches).values() {
            inner.send_to_user(thread.user_id, || full_patch(thread));
        }
    }

    /// Forget threads nobody watches and nothing is open in, to hold no
    /// memory for them.
    pub fn forget_unwatched(&self) {
        self.lock().forget_unwatched(None);
    }

    /// The terminals, background tasks and desktop the daemon reported,
    /// for `caught_up`. Returns the desktop as it was before.
    pub fn set_machine(
        &self,
        thread_id: Uuid,
        terminals: Vec<TerminalInfo>,
        tasks: Vec<TaskInfo>,
        desktop: DesktopInfo,
    ) -> DesktopInfo {
        let mut inner = self.lock();
        let thread = inner.threads.entry(thread_id).or_default();
        thread.terminals = terminals;
        thread.tasks = tasks;
        cap_tasks(thread_id, &mut thread.tasks);
        std::mem::replace(&mut thread.desktop, desktop)
    }

    /// The desktop as a `desktop.state` event reported it, for `caught_up`.
    /// Returns the desktop as it was before.
    pub fn set_desktop(&self, thread_id: Uuid, desktop: DesktopInfo) -> DesktopInfo {
        let mut inner = self.lock();
        let thread = inner.threads.entry(thread_id).or_default();
        std::mem::replace(&mut thread.desktop, desktop)
    }

    // ---- Daemon connections ----------------------------------------------

    /// Make `link` the thread's daemon connection. Returns the one it
    /// replaces.
    pub fn register_daemon(&self, thread_id: Uuid, link: DaemonLink) -> Option<DaemonLink> {
        self.lock().daemons.insert(thread_id, link)
    }

    /// Forget the thread's daemon connection if it is still `conn`. With no
    /// daemon to report it, the desktop is not known to run: `caught_up`
    /// says it is not, with the agent holding it, until a daemon reports
    /// again. Nor are its background tasks known: `caught_up` lists none
    /// until a daemon reports them (a machine that sleeps stops them, and
    /// a replaced one has lost them).
    pub fn unregister_daemon(&self, thread_id: Uuid, conn: ConnId) {
        let mut inner = self.lock();
        if inner.daemons.get(&thread_id).is_some_and(|l| l.conn == conn) {
            inner.daemons.remove(&thread_id);
            if let Some(thread) = inner.threads.get_mut(&thread_id) {
                thread.desktop = DesktopInfo {
                    running: false,
                    control: ControlHolder::Agent,
                };
                thread.tasks.clear();
            }
        }
    }

    /// The desktop as the thread's daemon last reported it.
    pub fn desktop(&self, thread_id: Uuid) -> DesktopInfo {
        self.lock()
            .threads
            .get(&thread_id)
            .map_or_else(|| ThreadHub::default().desktop, |t| t.desktop.clone())
    }

    /// The thread's daemon connection.
    pub fn daemon(&self, thread_id: Uuid) -> Option<DaemonLink> {
        self.lock().daemons.get(&thread_id).cloned()
    }

    /// Send a command to the thread's daemon connection. False when none is
    /// connected.
    pub fn to_daemon(&self, thread_id: Uuid, cmd: DaemonCmd) -> bool {
        match self.lock().daemons.get(&thread_id) {
            Some(link) => link.tx.send(cmd).is_ok(),
            None => false,
        }
    }

    /// Close every daemon connection of the thread with `code`.
    pub fn close_daemon(&self, thread_id: Uuid, code: u16) {
        if let Some(link) = self.lock().daemons.remove(&thread_id) {
            let _ = link.tx.send(DaemonCmd::Close(code));
        }
    }

    /// Threads with a daemon connected.
    pub fn connected_threads(&self) -> HashSet<Uuid> {
        self.lock().daemons.keys().copied().collect()
    }

    /// No client socket and no daemon connection is open.
    pub fn is_idle(&self) -> bool {
        let inner = self.lock();
        inner.users.is_empty() && inner.daemons.is_empty()
    }

    /// The thread is gone: tell every socket of its owner, and forget what
    /// the hub held for it.
    pub fn thread_deleted(&self, thread_id: Uuid, user_id: Uuid, rev: i64) {
        let mut inner = self.lock();
        inner.threads.remove(&thread_id);
        // Nothing of the thread follows its end.
        inner.unsent_patches.remove(&thread_id);
        inner.send_to_user(user_id, || {
            ServerMsg::ThreadPatch(ThreadPatch::Deleted {
                thread_id,
                rev,
                deleted: true,
            })
        });
    }
}

/// The most running tasks the control plane keeps for a thread
/// (daemon-protocol.md, Background tasks).
pub const MAX_RUNNING_TASKS: usize = 8;
/// The most ended tasks it keeps.
pub const MAX_ENDED_TASKS: usize = 32;
/// The longest `title` or `command` it keeps, in bytes.
pub const MAX_TASK_TEXT_BYTES: usize = 512;

/// A task's text as the control plane keeps it: cut on a character
/// boundary.
fn cut_task_text(text: &mut String) {
    let cut = cut_to_bytes(text, MAX_TASK_TEXT_BYTES).len();
    text.truncate(cut);
}

/// Keeps at most [`MAX_RUNNING_TASKS`] running tasks (the first listed)
/// and [`MAX_ENDED_TASKS`] ended ones (the latest started), in the order
/// given, each with its text cut. A daemon may report what it likes; this
/// is all that reaches `caught_up`.
fn cap_tasks(thread_id: Uuid, tasks: &mut Vec<TaskInfo>) {
    for task in tasks.iter_mut() {
        cut_task_text(&mut task.title);
        cut_task_text(&mut task.command);
    }
    let before = tasks.len();
    let mut ended: Vec<_> = tasks
        .iter()
        .filter(|t| t.state != TaskState::Running)
        .map(|t| (t.started_at, t.task_id.clone()))
        .collect();
    ended.sort();
    let dropped_ended: HashSet<String> = ended
        .iter()
        .take(ended.len().saturating_sub(MAX_ENDED_TASKS))
        .map(|(_, id)| id.clone())
        .collect();
    let mut running = 0;
    tasks.retain(|t| {
        if t.state == TaskState::Running {
            running += 1;
            running <= MAX_RUNNING_TASKS
        } else {
            !dropped_ended.contains(&t.task_id)
        }
    });
    if tasks.len() < before {
        tracing::debug!(%thread_id, dropped = before - tasks.len(), "tasks past the limits dropped");
    }
}

/// Applies a published `task.started` or `task.ended` to the thread's task
/// list: a started task is listed as running, an ended one takes its end.
/// A `task.ended` for a task not listed changes nothing (its title and
/// command are not known here).
fn apply_task_event(thread_id: Uuid, tasks: &mut Vec<TaskInfo>, event: &Event) {
    match event.parse() {
        Ok(EventData::TaskStarted(t)) => {
            tasks.retain(|x| x.task_id != t.task_id);
            tasks.push(TaskInfo {
                task_id: t.task_id,
                title: t.title,
                command: t.command,
                state: TaskState::Running,
                exit_code: None,
                notify: t.notify,
                started_at: event.ts,
                ended_at: None,
                output_bytes: 0,
            });
        }
        Ok(EventData::TaskEnded(t)) => {
            // A task that already ended keeps its end: a second
            // `task.ended` (`lost`, from a daemon on a replaced machine) is
            // ignored, as events.md has readers do.
            if let Some(task) = tasks
                .iter_mut()
                .find(|x| x.task_id == t.task_id && x.state == TaskState::Running)
            {
                // The end statuses are task states of the same names.
                task.state = TaskState::from(t.status.as_str());
                task.exit_code = t.exit_code;
                task.ended_at = Some(event.ts);
            }
        }
        _ => return,
    }
    cap_tasks(thread_id, tasks);
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;

    use super::*;

    fn task_event(seq: i64, ts: &str, ty: &str, data: serde_json::Value) -> Event {
        serde_json::from_value(serde_json::json!({
            "thread_id": "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d", "seq": seq, "ts": ts,
            "type": ty, "data": data
        }))
        .expect("an event")
    }

    /// A started task is listed running; its end is applied once: a later
    /// `task.ended` (`lost`) for a task already ended changes nothing.
    #[test]
    fn a_task_ends_once() {
        let thread_id = Uuid::now_v7();
        let mut tasks = Vec::new();
        let started = task_event(
            1,
            "2026-12-03T01:00:00.000Z",
            "task.started",
            serde_json::json!({ "task_id": "t-1", "title": "Tests", "command": "cargo test", "notify": true }),
        );
        apply_task_event(thread_id, &mut tasks, &started);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].state, TaskState::Running);
        assert_eq!(tasks[0].started_at, started.ts);

        let ended = task_event(
            2,
            "2026-12-03T01:00:05.000Z",
            "task.ended",
            serde_json::json!({ "task_id": "t-1", "status": "exited", "exit_code": 0, "duration_ms": 5000 }),
        );
        apply_task_event(thread_id, &mut tasks, &ended);
        let after_end = tasks.clone();
        assert_eq!(after_end[0].state, TaskState::Exited);
        assert_eq!(after_end[0].exit_code, Some(0));
        assert_eq!(after_end[0].ended_at, Some(ended.ts));

        let lost = task_event(
            3,
            "2026-12-03T02:00:00.000Z",
            "task.ended",
            serde_json::json!({ "task_id": "t-1", "status": "lost", "duration_ms": 3_600_000 }),
        );
        apply_task_event(thread_id, &mut tasks, &lost);
        assert_eq!(tasks, after_end, "the first end stands");

        // A running task can still be lost.
        let other = task_event(
            4,
            "2026-12-03T02:00:01.000Z",
            "task.started",
            serde_json::json!({ "task_id": "t-2", "title": "", "command": "npm run dev", "notify": false }),
        );
        apply_task_event(thread_id, &mut tasks, &other);
        let lost = task_event(
            5,
            "2026-12-03T03:00:00.000Z",
            "task.ended",
            serde_json::json!({ "task_id": "t-2", "status": "lost", "duration_ms": 1 }),
        );
        apply_task_event(thread_id, &mut tasks, &lost);
        assert_eq!(tasks[1].state, TaskState::Lost);
        assert_eq!(tasks[1].ended_at, Some(lost.ts));
    }

    #[test]
    fn held_text_follows_guarantee_ten() {
        let mut h = HeldText::new(HELD_TEXT_BYTES);
        assert!(h.apply(0, "hello").is_some());
        assert!(h.apply(5, " world").is_some());
        assert_eq!(h.text, "hello world");
        assert_eq!(h.pending, Some((0, "hello world".into(), 11)));
        // A gap is refused and changes nothing.
        assert!(h.apply(20, "x").is_none());
        assert_eq!(h.text, "hello world");
        // A rewind truncates and appends.
        assert!(h.apply(5, "!").is_some());
        assert_eq!(h.text, "hello!");
        assert_eq!(h.pending, Some((0, "hello!".into(), 6)));
        h.pending = None;
        // A repair delta at offset 0 replaces everything.
        assert!(h.apply(0, "héllo").is_some());
        assert_eq!(h.text, "héllo");
        assert_eq!(h.len(), 5);
    }

    #[test]
    fn tool_output_keeps_a_window() {
        let mut h = HeldText::new(STREAM_WINDOW_BYTES);
        let big = "é".repeat(20_000);
        assert!(h.apply(0, &big).is_some());
        let (offset, text) = h.snapshot();
        assert!(text.len() <= STREAM_WINDOW_BYTES);
        assert_eq!(offset as usize + char_len(text), 20_000);
        assert_eq!(h.len(), 20_000);
        assert!(h.apply(20_000, "x").is_some());
        assert_eq!(h.len(), 20_001);
    }

    #[test]
    fn held_text_stays_near_its_cap_and_counts_its_work() {
        let cap = 1024;
        let mut h = HeldText::new(cap);
        let mut sent = 0u64;
        for _ in 0..1000 {
            let walked = h.apply(sent, "ab€").unwrap();
            sent += 3;
            assert!(h.text.len() <= cap + cap / 4);
            // Appending walks nothing unless it trims.
            assert!(walked == 0 || walked > cap);
        }
        assert_eq!(h.len(), sent);
        assert_eq!(h.chars, char_len(&h.text) as u64);
        let (offset, text) = h.snapshot();
        assert!(text.len() <= cap && text.len() > cap - 5);
        assert_eq!(offset + char_len(text) as u64, sent);
        // What is pending is cut to the same tail.
        let (p_off, p_text, p_chars) = h.pending.clone().unwrap();
        assert!(p_text.len() <= cap + cap / 4);
        assert_eq!(p_off + p_chars, sent);
        // A rewind into held text counts the bytes walked to find it.
        h.pending = None;
        let walked = h.apply(sent - 10, "z").unwrap();
        assert!(walked > cap / 2, "{walked}");
    }

    fn started(seq: i64, id: &str, kind: &str) -> Event {
        serde_json::from_value(serde_json::json!({
            "thread_id": Uuid::nil(), "seq": seq, "type": "item.started",
            "ts": "2026-12-03T00:00:00Z", "turn_id": null,
            "data": { "item": { "id": id, "kind": kind } }
        }))
        .unwrap()
    }

    /// The first to subscribe does not rely on what the hub last published:
    /// it may have missed a commit. One who joins others does.
    #[test]
    fn how_far_a_thread_was_published_is_read_again_for_its_first_subscriber() {
        let hub = Hub::new();
        let thread = Uuid::new_v4();
        let completed = |seq| {
            let mut event = started(seq, "it", "agent_message");
            event.event_type = "item.completed".to_owned();
            event
        };
        hub.publish(thread, &[completed(1)]);
        let (first, _queue, _closer) = ClientSink::new(Uuid::new_v4(), 16);
        hub.subscribe_begin(thread, &first);
        assert!(!hub.knows_published(thread));

        hub.seed_published(thread, 2);
        let (second, _queue, _closer) = ClientSink::new(Uuid::new_v4(), 16);
        hub.subscribe_begin(thread, &second);
        assert!(hub.knows_published(thread));
    }

    /// With nobody listening a delta wakes nothing and waits for nobody; the
    /// one who subscribes then has it from `caught_up`, and hears the next.
    #[test]
    fn a_delta_asks_for_a_flush_only_when_somebody_hears_it() {
        let hub = Hub::new();
        let thread = Uuid::new_v4();
        hub.publish(thread, &[started(1, "it", "agent_message")]);
        hub.delta(thread, "it", &DeltaKind::Text, 0, "un");
        assert!(hub.flush_wanted().now_or_never().is_none());

        let (sink, mut queue, _closer) = ClientSink::new(Uuid::new_v4(), 16);
        let mut next = || match queue.try_recv() {
            Some(Outbound::Text(text)) => Some(serde_json::from_str::<ServerMsg>(&text).unwrap()),
            _ => None,
        };
        let ticket = hub.subscribe_begin(thread, &sink);
        hub.subscribe_finish(thread, &sink, ticket, 1);
        let Some(ServerMsg::CaughtUp(caught_up)) = next() else {
            panic!("no caught_up");
        };
        assert_eq!(caught_up.open_items[0].text, "un");

        hub.delta(thread, "it", &DeltaKind::Text, 2, "der");
        hub.delta(thread, "it", &DeltaKind::Text, 5, "stood");
        assert!(hub.flush_wanted().now_or_never().is_some());
        hub.flush();
        let Some(ServerMsg::Delta(delta)) = next() else {
            panic!("no delta");
        };
        assert_eq!((delta.offset, delta.text.as_str()), (2, "derstood"));
        assert!(next().is_none());
        assert!(hub.flush_wanted().now_or_never().is_none(), "nothing waits");
    }

    #[test]
    fn deltas_are_held_for_the_items_kind_and_a_bounded_number_of_items() {
        let hub = Hub::new();
        let thread = Uuid::new_v4();
        let events: Vec<Event> = (0..HELD_ITEMS_PER_THREAD + 2)
            .map(|i| started(i as i64 + 1, &format!("it-{i}"), "agent_message"))
            .collect();
        hub.publish(thread, &events);
        // Another kind than the item's is dropped.
        hub.delta(thread, "it-0", &DeltaKind::ToolOutput, 0, "x");
        for i in 0..HELD_ITEMS_PER_THREAD + 2 {
            hub.delta(thread, &format!("it-{i}"), &DeltaKind::Text, 0, "hi");
        }
        let inner = hub.lock();
        let t = &inner.threads[&thread];
        assert_eq!(t.holding, HELD_ITEMS_PER_THREAD);
        assert_eq!(
            t.items.values().filter(|i| i.held.is_some()).count(),
            HELD_ITEMS_PER_THREAD
        );
        let ServerMsg::CaughtUp(c) = t.caught_up(thread, 1) else {
            unreachable!()
        };
        assert!(c.open_items.iter().all(|o| o.kind == DeltaKind::Text));
        assert_eq!(c.open_items.len(), HELD_ITEMS_PER_THREAD + 2);
    }
}
