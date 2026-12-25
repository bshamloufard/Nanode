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

mod daemons;
mod held_text;
mod sink;
mod tasks;
mod thread;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use nanode_proto::Event;
use nanode_proto::client::{Baseline, EventMsg, ServerMsg, Thread, ThreadPatch};
use nanode_proto::common::DeltaKind;
use nanode_proto::events::is_input_type;
use tokio::sync::Notify;
use uuid::Uuid;

use self::held_text::{HeldText, held_cap};
use self::tasks::apply_task_event;
use self::thread::{OpenItemState, SubState, Subscriber, ThreadHub, item_of, main_delta_kind};
use crate::store::ThreadRow;

pub use self::daemons::{DaemonCmd, DaemonLink};
pub use self::held_text::{HELD_ITEMS_PER_THREAD, HELD_TEXT_BYTES};
pub use self::sink::{ClientQueue, ClientSink, Closer, MAX_QUEUED_BINARY_BYTES, Outbound, encode};
pub use self::tasks::{MAX_ENDED_TASKS, MAX_RUNNING_TASKS, MAX_TASK_TEXT_BYTES};

/// Sockets one user may hold open at once.
pub const MAX_SOCKETS_PER_USER: usize = 20;

/// The user holds [`MAX_SOCKETS_PER_USER`] sockets already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManySockets;

/// Identifies one client socket for the life of the process.
pub type SocketId = u64;

/// Identifies one daemon connection for the life of the process.
pub type ConnId = u64;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A fresh process-unique id for a socket or connection.
pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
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
    /// replaces, which the caller closes with 4409. Refused when the user has
    /// [`MAX_SOCKETS_PER_USER`] open: counted under the same lock, so sockets
    /// that open at once cannot pass the limit together.
    pub fn register_socket(
        &self,
        device_id: Uuid,
        sink: &ClientSink,
    ) -> Result<Option<ClientSink>, TooManySockets> {
        let mut inner = self.lock();
        if inner.users.get(&sink.user_id).map_or(0, HashMap::len) >= MAX_SOCKETS_PER_USER {
            return Err(TooManySockets);
        }
        let old = inner
            .devices
            .insert((sink.user_id, device_id), sink.id)
            .and_then(|old| inner.users.get(&sink.user_id).and_then(|m| m.get(&old)).cloned());
        inner
            .users
            .entry(sink.user_id)
            .or_default()
            .insert(sink.id, sink.clone());
        Ok(old)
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

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;

    use super::*;

    fn started(seq: i64, id: &str, kind: &str) -> Event {
        serde_json::from_value(serde_json::json!({
            "thread_id": Uuid::nil(), "seq": seq, "type": "item.started",
            "ts": "2026-12-03T00:00:00Z", "turn_id": null,
            "data": { "item": { "id": id, "kind": kind } }
        }))
        .unwrap()
    }

    #[test]
    fn a_user_opens_a_bounded_number_of_sockets() {
        let hub = Hub::new();
        let user = Uuid::new_v4();
        let open = |user| {
            let (sink, ..) = ClientSink::new(user, 1);
            let device = Uuid::new_v4();
            hub.register_socket(device, &sink).map(|_| (device, sink))
        };
        let first = open(user).unwrap();
        for _ in 1..MAX_SOCKETS_PER_USER {
            open(user).unwrap();
        }
        assert_eq!(open(user).unwrap_err(), TooManySockets);
        assert_eq!(hub.user_socket_count(user), MAX_SOCKETS_PER_USER);
        open(Uuid::new_v4()).expect("another user has their own limit");
        hub.unregister_socket(first.0, &first.1);
        open(user).expect("one closed makes room for one");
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
