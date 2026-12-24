//! One thread as a client holds it: how far its events are applied, the
//! text streamed into open items, and the newest `Thread`. Pure state, no
//! I/O, so every rule of the client protocol is tested here
//! (`docs/contracts/events.md`, guarantees 7 and 10; client-protocol.md,
//! Opening and `thread.patch`).

use std::collections::{HashMap, HashSet};

use nanode_proto::client::{CaughtUp, Thread};
use nanode_proto::common::DeltaKind;
use nanode_proto::events::{Delta, Event, ItemEvent};
use nanode_proto::text::char_len;
use serde::Deserialize as _;
use uuid::Uuid;

/// Where a subscription is in its opening sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Not subscribed.
    Idle,
    /// `subscribe` sent; `baseline` not yet received. Anything still
    /// arriving belongs to the previous subscription.
    Subscribing,
    /// `baseline` received; the replay is arriving.
    Replaying,
    /// `caught_up` received; events and deltas arrive live.
    Live,
}

/// What became of an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventOutcome {
    /// Its `seq` was the next one: it was applied.
    Applied,
    /// Its `seq` was already applied: dropped.
    Duplicate,
    /// Its `seq` is more than one past the last applied: a gap. The client
    /// resubscribes from `last_applied`.
    Gap {
        /// The `seq` that was due.
        expected: i64,
        /// The `seq` that came.
        got: i64,
    },
    /// Not for this subscription (it arrived while a resubscription was
    /// opening, or before the position was known): dropped without
    /// counting as a gap.
    Ignored,
}

/// What became of a delta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeltaOutcome {
    /// Applied at the end of the held text: `text` was appended.
    Appended,
    /// Applied at an earlier offset: the held text was cut back and the
    /// delta appended (a repair after a reconnect).
    Rewound,
    /// Its offset is past the held text: ignored until the next snapshot,
    /// repair delta or `item.completed`.
    Gap,
    /// Before `caught_up`, or for an item already completed: ignored.
    Ignored,
}

/// Text held for one open item and delta kind: `text` is everything from
/// character `base` on (`base` is a snapshot's `text_offset`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// Characters before `text` that the client does not hold.
    pub base: u64,
    /// The text from `base` on.
    pub text: String,
    /// Characters in `text`, kept so that adding to a long answer does not
    /// count it again each time.
    chars: u64,
}

impl Held {
    fn new(base: u64, text: String) -> Self {
        let chars = char_len(&text) as u64;
        Self { base, text, chars }
    }

    fn push(&mut self, text: &str) {
        self.text.push_str(text);
        self.chars += char_len(text) as u64;
    }

    /// Keeps the first `chars` characters of `text`.
    fn cut(&mut self, chars: u64) {
        let keep = usize::try_from(chars).unwrap_or(usize::MAX);
        if let Some((at, _)) = self.text.char_indices().nth(keep) {
            self.text.truncate(at);
            self.chars = chars;
        }
    }

    /// Characters of the item the client accounts for: `base` plus the
    /// length of `text`.
    pub fn len(&self) -> u64 {
        self.base + self.chars
    }

    /// Whether nothing is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The client's copy of one thread.
#[derive(Clone, Debug)]
pub struct ThreadLog {
    /// The thread.
    pub thread_id: Uuid,
    last_applied: Option<i64>,
    thread: Option<Thread>,
    /// By item id.
    open: HashMap<String, HashMap<DeltaKind, Held>>,
    completed: HashSet<String>,
    phase: Phase,
}

impl ThreadLog {
    /// A log that starts after `after_seq` (0 for the whole history), or,
    /// with `None`, at whatever is latest when the subscription opens.
    pub fn new(thread_id: Uuid, after_seq: Option<i64>) -> Self {
        Self {
            thread_id,
            last_applied: after_seq,
            thread: None,
            open: HashMap::new(),
            completed: HashSet::new(),
            phase: Phase::Idle,
        }
    }

    /// The last `seq` applied, when known.
    pub fn last_applied(&self) -> Option<i64> {
        self.last_applied
    }

    /// The newest `Thread` seen.
    pub fn thread(&self) -> Option<&Thread> {
        self.thread.as_ref()
    }

    /// The subscription's phase.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The text held for an open item, when any.
    pub fn held(&self, item_id: &str, kind: &DeltaKind) -> Option<&Held> {
        self.open.get(item_id)?.get(kind)
    }

    /// Call when a `subscribe` goes out; returns the `after_seq` it must
    /// carry.
    pub fn subscribing(&mut self) -> Option<i64> {
        self.phase = Phase::Subscribing;
        self.last_applied
    }

    /// The socket closed; nothing more arrives for this subscription.
    pub fn disconnected(&mut self) {
        self.phase = Phase::Idle;
    }

    /// `baseline`: the thread as the subscription opens.
    pub fn on_baseline(&mut self, thread: Thread) {
        if self.last_applied.is_none() {
            // Subscribed from the latest event: the log starts here.
            self.last_applied = Some(thread.last_seq);
        }
        self.apply_thread(thread);
        self.phase = Phase::Replaying;
    }

    /// `thread.patch` (or a `Thread` from the API): kept only when its
    /// `rev` is higher than the one held. Returns whether it was kept.
    pub fn apply_thread(&mut self, thread: Thread) -> bool {
        if self.thread.as_ref().is_some_and(|t| t.rev >= thread.rev) {
            return false;
        }
        self.thread = Some(thread);
        true
    }

    /// An `event`.
    pub fn on_event(&mut self, event: &Event) -> EventOutcome {
        let Some(last) = self.last_applied else {
            return EventOutcome::Ignored;
        };
        let outcome = if event.seq <= last {
            EventOutcome::Duplicate
        } else if event.seq == last + 1 {
            EventOutcome::Applied
        } else if self.phase == Phase::Subscribing || self.phase == Phase::Idle {
            // Left over from the subscription being replaced; the new one
            // replays from `last`.
            EventOutcome::Ignored
        } else {
            EventOutcome::Gap {
                expected: last + 1,
                got: event.seq,
            }
        };
        if outcome == EventOutcome::Applied {
            self.last_applied = Some(event.seq);
            self.apply_item_effects(event);
        }
        outcome
    }

    /// `caught_up`: the snapshot of open items. Returns a gap when the
    /// snapshot is ahead of the last applied event.
    pub fn on_caught_up(&mut self, caught_up: &CaughtUp) -> EventOutcome {
        let last = *self.last_applied.get_or_insert(caught_up.seq);
        if caught_up.seq > last {
            return EventOutcome::Gap {
                expected: last + 1,
                got: caught_up.seq,
            };
        }
        for item in &caught_up.open_items {
            if self.completed.contains(&item.item_id) {
                continue;
            }
            self.open
                .entry(item.item_id.clone())
                .or_default()
                .insert(item.kind.clone(), Held::new(item.text_offset, item.text.clone()));
        }
        self.phase = Phase::Live;
        EventOutcome::Applied
    }

    /// A `delta` (events.md, guarantee 10).
    pub fn on_delta(&mut self, delta: &Delta) -> DeltaOutcome {
        if self.phase != Phase::Live || self.completed.contains(&delta.item_id) {
            return DeltaOutcome::Ignored;
        }
        // An item's first delta makes its entry; the many after it only
        // look it up.
        let known = self
            .open
            .get_mut(&delta.item_id)
            .and_then(|kinds| kinds.get_mut(&delta.kind));
        let held = match known {
            Some(held) => held,
            None if delta.offset > 0 => return DeltaOutcome::Gap,
            None => self
                .open
                .entry(delta.item_id.clone())
                .or_default()
                .entry(delta.kind.clone())
                .or_default(),
        };
        let len = held.len();
        if delta.offset > len {
            return DeltaOutcome::Gap;
        }
        if delta.offset < held.base {
            // Starts before the window the client holds: everything held
            // is after it, so the delta replaces it.
            *held = Held::new(delta.offset, delta.text.clone());
            return DeltaOutcome::Rewound;
        }
        if delta.offset < len {
            held.cut(delta.offset - held.base);
            held.push(&delta.text);
            return DeltaOutcome::Rewound;
        }
        held.push(&delta.text);
        DeltaOutcome::Appended
    }

    fn apply_item_effects(&mut self, event: &Event) {
        if event.event_type != "item.completed" {
            // `item.started` never clears text already held.
            return;
        }
        let Ok(ItemEvent { item }) = ItemEvent::deserialize(&event.data) else {
            return;
        };
        // `item.completed` replaces whatever was accumulated.
        self.open.remove(&item.id);
        self.completed.insert(item.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanode_proto::client::CaughtUp;
    use nanode_proto::common::{ControlHolder, DesktopInfo};
    use nanode_proto::events::OpenItem;
    use serde_json::json;

    fn tid() -> Uuid {
        Uuid::from_u128(7)
    }

    fn event(seq: i64, ty: &str, data: serde_json::Value) -> Event {
        serde_json::from_value(json!({
            "thread_id": tid(), "seq": seq, "ts": "2026-12-03T01:02:03.123Z",
            "type": ty, "data": data,
        }))
        .unwrap()
    }

    fn note(seq: i64) -> Event {
        event(
            seq,
            "notice",
            json!({"level": "info", "code": "extension_notify", "message": "m"}),
        )
    }

    fn item(seq: i64, ty: &str, id: &str, text: &str) -> Event {
        event(
            seq,
            ty,
            json!({"item": {"id": id, "kind": "agent_message", "title": "Message", "text": text}}),
        )
    }

    fn delta(id: &str, offset: u64, text: &str) -> Delta {
        Delta {
            thread_id: tid(),
            item_id: id.to_owned(),
            kind: DeltaKind::Text,
            offset,
            text: text.to_owned(),
        }
    }

    fn caught_up(seq: i64, open: &[(&str, &str, u64)]) -> CaughtUp {
        CaughtUp {
            thread_id: tid(),
            seq,
            open_items: open
                .iter()
                .map(|(id, text, off)| OpenItem {
                    item_id: (*id).to_owned(),
                    kind: DeltaKind::Text,
                    text: (*text).to_owned(),
                    text_offset: *off,
                })
                .collect(),
            terminals: Vec::new(),
            tasks: Vec::new(),
            desktop: DesktopInfo {
                running: false,
                control: ControlHolder::Agent,
            },
        }
    }

    fn thread(rev: i64, last_seq: i64) -> Thread {
        serde_json::from_value(json!({
            "id": tid(), "title": "t", "model": "m", "state": "active", "rev": rev,
            "last_seq": last_seq, "last_read_seq": 0,
            "last_activity_at": "2026-12-03T01:02:03.123Z", "created_at": "2026-12-03T01:02:03.123Z",
            "archived": false, "waiting_for_slot": false,
            "usage": {"input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_write_tokens": 0,
                      "model_calls": 0, "model_cost_usd_micros": 0, "sandbox_secs": 0,
                      "sandbox_cost_usd_micros": 0, "stored_bytes": 0}
        }))
        .unwrap()
    }

    /// A log subscribed from the start and live.
    fn live() -> ThreadLog {
        let mut log = ThreadLog::new(tid(), Some(0));
        assert_eq!(log.subscribing(), Some(0));
        log.on_baseline(thread(1, 0));
        assert_eq!(log.on_caught_up(&caught_up(0, &[])), EventOutcome::Applied);
        log
    }

    #[test]
    fn events_apply_in_order_and_duplicates_are_dropped() {
        let mut log = live();
        assert_eq!(log.on_event(&note(1)), EventOutcome::Applied);
        assert_eq!(log.on_event(&note(2)), EventOutcome::Applied);
        assert_eq!(log.on_event(&note(2)), EventOutcome::Duplicate);
        assert_eq!(log.on_event(&note(1)), EventOutcome::Duplicate);
        assert_eq!(log.on_event(&note(3)), EventOutcome::Applied);
        assert_eq!(log.last_applied(), Some(3));
    }

    #[test]
    fn an_event_out_of_order_is_a_gap_and_is_not_applied() {
        let mut log = live();
        log.on_event(&note(1));
        assert_eq!(log.on_event(&note(3)), EventOutcome::Gap { expected: 2, got: 3 });
        assert_eq!(log.last_applied(), Some(1));
        // The resubscription replays from 1; 2 then 3 apply.
        assert_eq!(log.subscribing(), Some(1));
        // Leftovers of the old subscription are neither applied as gaps
        // nor make another resubscription.
        assert_eq!(log.on_event(&note(4)), EventOutcome::Ignored);
        log.on_baseline(thread(2, 3));
        assert_eq!(log.on_event(&note(2)), EventOutcome::Applied);
        assert_eq!(log.on_event(&note(3)), EventOutcome::Applied);
        assert_eq!(log.on_caught_up(&caught_up(3, &[])), EventOutcome::Applied);
        assert_eq!(log.last_applied(), Some(3));
    }

    #[test]
    fn a_next_event_from_the_old_subscription_still_applies() {
        let mut log = live();
        log.on_event(&note(1));
        log.subscribing();
        assert_eq!(log.on_event(&note(2)), EventOutcome::Applied);
        assert_eq!(log.on_event(&note(2)), EventOutcome::Duplicate);
    }

    #[test]
    fn a_snapshot_ahead_of_the_log_is_a_gap() {
        let mut log = ThreadLog::new(tid(), Some(0));
        log.subscribing();
        log.on_baseline(thread(1, 5));
        assert_eq!(
            log.on_caught_up(&caught_up(5, &[])),
            EventOutcome::Gap { expected: 1, got: 5 }
        );
    }

    #[test]
    fn subscribing_from_the_latest_starts_at_the_baseline() {
        let mut log = ThreadLog::new(tid(), None);
        assert_eq!(log.subscribing(), None);
        assert_eq!(log.on_event(&note(9)), EventOutcome::Ignored);
        log.on_baseline(thread(4, 9));
        assert_eq!(log.on_caught_up(&caught_up(9, &[])), EventOutcome::Applied);
        assert_eq!(log.on_event(&note(10)), EventOutcome::Applied);
        assert_eq!(log.last_applied(), Some(10));
    }

    #[test]
    fn deltas_append_and_a_delta_with_a_gap_is_ignored() {
        let mut log = live();
        log.on_event(&item(1, "item.started", "it", ""));
        assert_eq!(log.on_delta(&delta("it", 0, "Hello")), DeltaOutcome::Appended);
        assert_eq!(log.on_delta(&delta("it", 5, ", wo")), DeltaOutcome::Appended);
        // 9 held; a delta at 12 leaves a hole.
        assert_eq!(log.on_delta(&delta("it", 12, "!!")), DeltaOutcome::Gap);
        assert_eq!(log.held("it", &DeltaKind::Text).unwrap().text, "Hello, wo");
        assert_eq!(log.on_delta(&delta("it", 9, "rld")), DeltaOutcome::Appended);
        assert_eq!(log.held("it", &DeltaKind::Text).unwrap().text, "Hello, world");
    }

    #[test]
    fn a_delta_at_a_lower_offset_truncates_and_appends() {
        let mut log = live();
        log.on_event(&item(1, "item.started", "it", ""));
        log.on_delta(&delta("it", 0, "Hello, wxyz"));
        assert_eq!(log.on_delta(&delta("it", 8, "orld")), DeltaOutcome::Rewound);
        assert_eq!(log.held("it", &DeltaKind::Text).unwrap().text, "Hello, world");
        // The repair after a welcome: the whole text at offset 0.
        assert_eq!(
            log.on_delta(&delta("it", 0, "Hello, world")),
            DeltaOutcome::Rewound
        );
        assert_eq!(log.held("it", &DeltaKind::Text).unwrap().len(), 12);
    }

    #[test]
    fn offsets_count_characters_not_bytes() {
        let mut log = live();
        log.on_delta(&delta("it", 0, "héllo"));
        assert_eq!(log.on_delta(&delta("it", 5, "!")), DeltaOutcome::Appended);
        assert_eq!(log.on_delta(&delta("it", 2, "y")), DeltaOutcome::Rewound);
        assert_eq!(log.held("it", &DeltaKind::Text).unwrap().text, "héy");
    }

    #[test]
    fn a_delta_before_item_started_is_kept_and_item_started_does_not_clear_it() {
        let mut log = live();
        assert_eq!(log.on_delta(&delta("it", 0, "Hel")), DeltaOutcome::Appended);
        log.on_event(&item(1, "item.started", "it", ""));
        assert_eq!(log.held("it", &DeltaKind::Text).unwrap().text, "Hel");
        assert_eq!(log.on_delta(&delta("it", 3, "lo")), DeltaOutcome::Appended);
        // A first delta past offset 0 has nothing under it.
        assert_eq!(log.on_delta(&delta("other", 4, "x")), DeltaOutcome::Gap);
    }

    #[test]
    fn item_completed_replaces_and_later_deltas_are_ignored() {
        let mut log = live();
        log.on_event(&item(1, "item.started", "it", ""));
        log.on_delta(&delta("it", 0, "Hel"));
        log.on_event(&item(2, "item.completed", "it", "Hello."));
        assert!(log.held("it", &DeltaKind::Text).is_none());
        assert_eq!(log.on_delta(&delta("it", 3, "lo")), DeltaOutcome::Ignored);
    }

    #[test]
    fn a_snapshot_with_text_offset_sets_the_held_text() {
        let mut log = ThreadLog::new(tid(), Some(0));
        log.subscribing();
        log.on_baseline(thread(1, 1));
        log.on_event(&event(
            1,
            "item.started",
            json!({"item": {"id": "t1", "kind": "agent_message", "title": "Message", "text": ""}}),
        ));
        log.on_caught_up(&caught_up(1, &[("t1", "tail of it", 1000)]));
        let held = log.held("t1", &DeltaKind::Text).unwrap();
        assert_eq!((held.base, held.len()), (1000, 1010));
        // Continues from 1010.
        assert_eq!(log.on_delta(&delta("t1", 1010, "!")), DeltaOutcome::Appended);
        assert_eq!(log.on_delta(&delta("t1", 1020, "?")), DeltaOutcome::Gap);
        // Inside the window: cut back to it.
        assert_eq!(log.on_delta(&delta("t1", 1004, " end")), DeltaOutcome::Rewound);
        assert_eq!(log.held("t1", &DeltaKind::Text).unwrap().text, "tail end");
        // Before the window: the delta replaces what is held.
        assert_eq!(log.on_delta(&delta("t1", 990, "earlier")), DeltaOutcome::Rewound);
        let held = log.held("t1", &DeltaKind::Text).unwrap();
        assert_eq!((held.base, held.text.as_str()), (990, "earlier"));
    }

    #[test]
    fn deltas_before_caught_up_are_ignored() {
        let mut log = ThreadLog::new(tid(), Some(0));
        log.subscribing();
        assert_eq!(log.on_delta(&delta("it", 0, "x")), DeltaOutcome::Ignored);
        log.on_baseline(thread(1, 0));
        assert_eq!(log.on_delta(&delta("it", 0, "x")), DeltaOutcome::Ignored);
        log.on_caught_up(&caught_up(0, &[]));
        assert_eq!(log.on_delta(&delta("it", 0, "x")), DeltaOutcome::Appended);
    }

    #[test]
    fn a_stale_thread_patch_is_ignored() {
        let mut log = live();
        assert!(log.apply_thread(thread(5, 3)));
        assert!(!log.apply_thread(thread(4, 4)));
        assert!(!log.apply_thread(thread(5, 4)));
        assert_eq!(log.thread().unwrap().rev, 5);
        assert!(log.apply_thread(thread(6, 4)));
        assert_eq!(log.thread().unwrap().last_seq, 4);
    }
}
