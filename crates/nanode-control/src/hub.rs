//! The in-memory hub: per thread, fan-out of committed events in `seq`
//! order to subscribed client sockets, the gate and coalescing of deltas,
//! and the open-item text a subscriber gets in `caught_up` (events.md,
//! guarantees 2 and 7 to 10). Also the registry of client sockets per user
//! (for `thread.patch` and one socket per device) and of the one daemon
//! connection per thread (for inputs and control messages).
//!
//! Everything here is synchronous under one lock and never awaits, so the
//! order in which callers publish is the order subscribers see. Callers
//! publish a thread's events in `seq` order ([`crate::core::Core::commit`]
//! holds a per-thread lock from the append to the publish).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use nanode_proto::Event;
use nanode_proto::client::{Baseline, CaughtUp, EventMsg, ServerMsg, Thread, ThreadPatch};
use nanode_proto::common::{ControlHolder, DeltaKind, DesktopInfo, TerminalInfo};
use nanode_proto::daemon::{Abort, ApprovalResolution, Tokens};
use nanode_proto::events::{Delta, OpenItem, is_input_type};
use nanode_proto::text::{STREAM_WINDOW_BYTES, char_len, cut_to_chars, stream_window};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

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

/// The sending half of a client socket: a bounded queue of text frames.
/// A socket whose queue is full is closed with 4408 (client too slow).
#[derive(Debug, Clone)]
pub struct ClientSink {
    /// The socket.
    pub id: SocketId,
    /// Its user.
    pub user_id: Uuid,
    tx: mpsc::Sender<Arc<str>>,
    closer: Arc<Closer>,
}

impl ClientSink {
    /// A sink and the queue's receiving end.
    pub fn new(user_id: Uuid, capacity: usize) -> (Self, mpsc::Receiver<Arc<str>>, Arc<Closer>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let closer = Arc::new(Closer::default());
        (
            Self {
                id: next_id(),
                user_id,
                tx,
                closer: closer.clone(),
            },
            rx,
            closer,
        )
    }

    /// Queue a frame; a full queue closes the socket with 4408.
    pub fn send_text(&self, text: Arc<str>) {
        if self.closer.code().is_some() {
            return;
        }
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(text) {
            tracing::info!(socket = self.id, "client too slow, closing");
            self.closer.close(nanode_proto::client::close::TOO_SLOW);
        }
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
}

/// Serialise a server message once, for any number of sockets.
pub fn encode(msg: &ServerMsg) -> Option<Arc<str>> {
    match serde_json::to_string(msg) {
        Ok(s) => Some(Arc::from(s)),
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

/// Text held for one open item and delta kind.
#[derive(Debug, Default)]
struct HeldText {
    /// The text held: all of it, or for `tool_output` the last 32 KiB.
    text: String,
    /// Characters cut off before `text`.
    base: u64,
    /// A coalesced delta not yet forwarded: its offset and text.
    pending: Option<(u64, String)>,
}

impl HeldText {
    fn len(&self) -> u64 {
        self.base + char_len(&self.text) as u64
    }

    /// Apply a delta (events.md, guarantee 10). Returns false for a gap.
    fn apply(&mut self, kind: &DeltaKind, offset: u64, text: &str) -> bool {
        if offset > self.len() {
            return false;
        }
        if offset < self.base {
            self.text.clear();
            self.base = offset;
        } else {
            let keep = usize::try_from(offset - self.base).unwrap_or(usize::MAX);
            let cut = cut_to_chars(&self.text, keep).len();
            self.text.truncate(cut);
        }
        self.text.push_str(text);
        if *kind == DeltaKind::ToolOutput && self.text.len() > STREAM_WINDOW_BYTES {
            let (window, cut) = stream_window(&self.text);
            let window = window.to_owned();
            self.base += cut;
            self.text = window;
        }
        self.pending = Some(match self.pending.take() {
            None => (offset, text.to_owned()),
            Some((p_off, mut p_text)) => {
                let p_end = p_off + char_len(&p_text) as u64;
                if offset >= p_off && offset <= p_end {
                    let keep = usize::try_from(offset - p_off).unwrap_or(usize::MAX);
                    let cut = cut_to_chars(&p_text, keep).len();
                    p_text.truncate(cut);
                    p_text.push_str(text);
                    (p_off, p_text)
                } else {
                    // A rewind before what is pending (a repair delta), or a
                    // jump the held text already covers: the new delta alone
                    // brings any viewer up to date from its offset.
                    (offset, text.to_owned())
                }
            }
        });
        true
    }
}

/// One open item.
#[derive(Debug)]
struct OpenItemState {
    /// The delta kind its `kind` streams, for an empty snapshot entry.
    main_kind: Option<DeltaKind>,
    /// Held text per delta kind, in first-seen order.
    texts: Vec<(DeltaKind, HeldText)>,
}

impl OpenItemState {
    fn held(&mut self, kind: &DeltaKind) -> &mut HeldText {
        if let Some(i) = self.texts.iter().position(|(k, _)| k == kind) {
            return &mut self.texts[i].1;
        }
        self.texts.push((kind.clone(), HeldText::default()));
        let last = self.texts.len() - 1;
        &mut self.texts[last].1
    }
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
    terminals: Vec<TerminalInfo>,
    desktop: DesktopInfo,
    /// Some item has a pending delta.
    dirty: bool,
}

impl Default for ThreadHub {
    fn default() -> Self {
        Self {
            last_seq: None,
            subscribers: HashMap::new(),
            items: HashMap::new(),
            terminals: Vec::new(),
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
            if item.texts.is_empty()
                && let Some(kind) = &item.main_kind
            {
                open_items.push(OpenItem {
                    item_id: id.clone(),
                    kind: kind.clone(),
                    text: String::new(),
                    text_offset: 0,
                });
            }
            for (kind, held) in &item.texts {
                open_items.push(OpenItem {
                    item_id: id.clone(),
                    kind: kind.clone(),
                    text: held.text.clone(),
                    text_offset: held.base,
                });
            }
        }
        ServerMsg::CaughtUp(CaughtUp {
            thread_id,
            seq,
            open_items,
            terminals: self.terminals.clone(),
            desktop: self.desktop.clone(),
        })
    }

    /// Forward the pending deltas of one item (or of all items) to live
    /// subscribers.
    fn flush(&mut self, thread_id: Uuid, only: Option<&str>) {
        let mut out = Vec::new();
        for (id, item) in &mut self.items {
            if only.is_some_and(|o| o != id) {
                continue;
            }
            for (kind, held) in &mut item.texts {
                if let Some((offset, text)) = held.pending.take() {
                    out.push(ServerMsg::Delta(Delta {
                        thread_id,
                        item_id: id.clone(),
                        kind: kind.clone(),
                        offset,
                        text,
                    }));
                }
            }
        }
        if only.is_none() {
            self.dirty = false;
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
    /// Open client sockets per user.
    users: HashMap<Uuid, HashMap<SocketId, ClientSink>>,
    /// The socket of each `(user, device)`.
    devices: HashMap<(Uuid, Uuid), SocketId>,
    /// The daemon connection of each thread.
    daemons: HashMap<Uuid, DaemonLink>,
}

/// The hub. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct Hub {
    inner: Arc<Mutex<HubInner>>,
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

    /// Every open client socket.
    pub fn all_sockets(&self) -> Vec<ClientSink> {
        self.lock()
            .users
            .values()
            .flat_map(|m| m.values().cloned())
            .collect()
    }

    /// Number of open sockets of a user.
    pub fn user_socket_count(&self, user_id: Uuid) -> usize {
        self.lock().users.get(&user_id).map_or(0, HashMap::len)
    }

    /// Send the whole thread to every socket of its owner.
    pub fn thread_patch(&self, thread: &Thread, user_id: Uuid) {
        let msg = ServerMsg::ThreadPatch(ThreadPatch::Full {
            thread: Box::new(thread.clone()),
        });
        let Some(text) = encode(&msg) else { return };
        let inner = self.lock();
        if let Some(sockets) = inner.users.get(&user_id) {
            for sink in sockets.values() {
                sink.send_text(text.clone());
            }
        }
    }

    // ---- Subscriptions --------------------------------------------------

    /// Start (or restart) a subscription: register the live listener before
    /// the caller reads the log (guarantee 8). Returns a number that
    /// [`Hub::subscribe_finish`] must present.
    pub fn subscribe_begin(&self, thread_id: Uuid, sink: &ClientSink) -> u64 {
        let ticket = next_id();
        let mut inner = self.lock();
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
                            texts: Vec::new(),
                        });
                    }
                }
                "item.completed" => {
                    if let Some((id, _)) = item_of(event) {
                        // Pending deltas go out before the completion
                        // (guarantee 9); later ones find no item and drop.
                        thread.flush(thread_id, Some(&id));
                        thread.items.remove(&id);
                    }
                }
                "turn.completed" => {
                    // Items of a turn cannot outlive it.
                    thread.flush(thread_id, None);
                    thread.items.clear();
                }
                _ => {}
            }
            thread.last_seq = Some(thread.last_seq.map_or(event.seq, |s| s.max(event.seq)));
            let text = encode(&ServerMsg::Event(EventMsg { event: event.clone() }));
            let mut caught_up_for = Vec::new();
            for (id, sub) in &mut thread.subscribers {
                match &mut sub.state {
                    SubState::Opening { buffer, .. } => buffer.push(event.clone()),
                    SubState::Awaiting { last_sent } => {
                        if event.seq > *last_sent {
                            if let Some(text) = &text {
                                sub.sink.send_text(text.clone());
                            }
                            *last_sent = event.seq;
                        }
                        if event.seq >= *last_sent {
                            caught_up_for.push((*id, *last_sent));
                        }
                    }
                    SubState::Live { last_sent } => {
                        if event.seq > *last_sent {
                            if let Some(text) = &text {
                                sub.sink.send_text(text.clone());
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
    /// (guarantee 9), and when its offset leaves a gap.
    pub fn delta(&self, thread_id: Uuid, item_id: &str, kind: &DeltaKind, offset: u64, text: &str) {
        let mut inner = self.lock();
        let Some(thread) = inner.threads.get_mut(&thread_id) else {
            return;
        };
        let Some(item) = thread.items.get_mut(item_id) else {
            return;
        };
        if item.held(kind).apply(kind, offset, text) {
            thread.dirty = true;
        }
    }

    /// Mark items as open that were started before this process saw them
    /// (after a restart), so the daemon's repair deltas are taken.
    pub fn restore_open_items(&self, thread_id: Uuid, item_ids: &[String]) {
        let mut inner = self.lock();
        let thread = inner.threads.entry(thread_id).or_default();
        for id in item_ids {
            thread.items.entry(id.clone()).or_insert_with(|| OpenItemState {
                main_kind: None,
                texts: Vec::new(),
            });
        }
    }

    /// Forward coalesced deltas of every thread. Called about every 50 ms.
    pub fn flush_deltas(&self) {
        let mut inner = self.lock();
        for (id, thread) in &mut inner.threads {
            if thread.dirty {
                thread.flush(*id, None);
            }
        }
        // Forget threads nobody watches and nothing is open in. A forgotten
        // thread's state is rebuilt from the next status and events.
        let daemons: HashSet<Uuid> = inner.daemons.keys().copied().collect();
        inner
            .threads
            .retain(|id, t| !t.subscribers.is_empty() || !t.items.is_empty() || daemons.contains(id));
    }

    /// The terminals and desktop the daemon reported, for `caught_up`.
    pub fn set_machine(&self, thread_id: Uuid, terminals: Vec<TerminalInfo>, desktop: DesktopInfo) {
        let mut inner = self.lock();
        let thread = inner.threads.entry(thread_id).or_default();
        thread.terminals = terminals;
        thread.desktop = desktop;
    }

    // ---- Daemon connections ----------------------------------------------

    /// Make `link` the thread's daemon connection. Returns the one it
    /// replaces.
    pub fn register_daemon(&self, thread_id: Uuid, link: DaemonLink) -> Option<DaemonLink> {
        self.lock().daemons.insert(thread_id, link)
    }

    /// Forget the thread's daemon connection if it is still `conn`.
    pub fn unregister_daemon(&self, thread_id: Uuid, conn: ConnId) {
        let mut inner = self.lock();
        if inner.daemons.get(&thread_id).is_some_and(|l| l.conn == conn) {
            inner.daemons.remove(&thread_id);
        }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_text_follows_guarantee_ten() {
        let kind = DeltaKind::Text;
        let mut h = HeldText::default();
        assert!(h.apply(&kind, 0, "hello"));
        assert!(h.apply(&kind, 5, " world"));
        assert_eq!(h.text, "hello world");
        assert_eq!(h.pending, Some((0, "hello world".into())));
        // A gap is refused and changes nothing.
        assert!(!h.apply(&kind, 20, "x"));
        assert_eq!(h.text, "hello world");
        // A rewind truncates and appends.
        assert!(h.apply(&kind, 5, "!"));
        assert_eq!(h.text, "hello!");
        assert_eq!(h.pending, Some((0, "hello!".into())));
        h.pending = None;
        // A repair delta at offset 0 replaces everything.
        assert!(h.apply(&kind, 0, "héllo"));
        assert_eq!(h.text, "héllo");
        assert_eq!(h.len(), 5);
    }

    #[test]
    fn tool_output_keeps_a_window() {
        let kind = DeltaKind::ToolOutput;
        let mut h = HeldText::default();
        let big = "é".repeat(20_000);
        assert!(h.apply(&kind, 0, &big));
        assert!(h.text.len() <= STREAM_WINDOW_BYTES);
        assert_eq!(h.len(), 20_000);
        assert_eq!(h.base as usize + char_len(&h.text), 20_000);
        assert!(h.apply(&kind, 20_000, "x"));
        assert_eq!(h.len(), 20_001);
    }
}
