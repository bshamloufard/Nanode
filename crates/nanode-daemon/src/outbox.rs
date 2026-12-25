//! Durable events on their way to the control plane (events.md, guarantee
//! 11; daemon-protocol.md, Handshake and Liveness): numbered with `n` per
//! `boot_id`, kept until acknowledged, resent after every `welcome`.

use std::collections::VecDeque;

use nanode_proto::daemon::DaemonEvent;
use nanode_proto::json::encoded_len;
use uuid::Uuid;

/// The most events the daemon holds unacknowledged.
pub const MAX_EVENTS: usize = 10_000;
/// The most bytes of events the daemon holds unacknowledged.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

/// One held event: the event, its encoded size, and a tag that names it in
/// this process for good (its `n` changes on `rebase`).
#[derive(Debug)]
struct Entry {
    event: DaemonEvent,
    size: usize,
    tag: u64,
}

/// What `rebase` did with the events it did not keep as they were.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Rebased {
    /// Tags of the events the control plane acknowledged.
    pub acked: Vec<u64>,
    /// Tags of the events dropped unacknowledged (of the closed turn).
    pub dropped: Vec<u64>,
}

/// The unacknowledged events and the next `n`.
///
/// The limits are kept by the core, which stops reading the harness while
/// the outbox is full (so Pi stalls on its output) and aborts the run. A
/// few events from elsewhere (the fates of inputs, notices) may still go
/// past the limit; none is ever dropped.
#[derive(Debug)]
pub struct Outbox {
    events: VecDeque<Entry>,
    bytes: usize,
    next_n: i64,
    next_tag: u64,
    max_events: usize,
    max_bytes: usize,
}

impl Default for Outbox {
    fn default() -> Self {
        Self::with_limits(MAX_EVENTS, MAX_BYTES)
    }
}

/// Whether an event of a closed turn is kept: an input's fate is, without
/// the turn (events.md: every input gets exactly one fate).
fn is_fate(event: &DaemonEvent) -> bool {
    matches!(event.event_type.as_str(), "input.consumed" | "input.cancelled")
}

/// An event that is not the turn's work alone and stands without it: a
/// background task's start and end (events.md: `task.*` may carry no turn).
/// A closed turn's copy is kept, without the turn.
fn outlives_its_turn(event: &DaemonEvent) -> bool {
    is_fate(event) || matches!(event.event_type.as_str(), "task.started" | "task.ended")
}

impl Outbox {
    /// An empty outbox that is full at `max_events` events or `max_bytes`
    /// bytes.
    pub fn with_limits(max_events: usize, max_bytes: usize) -> Self {
        Self {
            events: VecDeque::new(),
            bytes: 0,
            next_n: 1,
            next_tag: 1,
            max_events,
            max_bytes,
        }
    }

    /// The `n` the next event gets (`hello.next_event_n`).
    pub fn next_n(&self) -> i64 {
        self.next_n
    }

    /// Takes the next `n` and keeps `event` (whose `n` is set here).
    /// Returns the event and its tag.
    pub fn push(&mut self, mut event: DaemonEvent) -> (DaemonEvent, u64) {
        event.n = self.next_n;
        self.next_n += 1;
        let tag = self.next_tag;
        self.next_tag += 1;
        let size = encoded_len(&event).unwrap_or(0);
        self.bytes += size;
        self.events.push_back(Entry {
            event: event.clone(),
            size,
            tag,
        });
        (event, tag)
    }

    /// Whether the buffer has reached either limit.
    pub fn is_full(&self) -> bool {
        self.events.len() >= self.max_events || self.bytes >= self.max_bytes
    }

    /// Whether the event tagged `tag` is still held.
    pub fn holds(&self, tag: u64) -> bool {
        self.events.iter().any(|e| e.tag == tag)
    }

    /// Forgets every event up to `n`. Returns their tags.
    pub fn ack(&mut self, n: i64) -> Vec<u64> {
        let mut tags = Vec::new();
        while self.events.front().is_some_and(|e| e.event.n <= n) {
            if let Some(entry) = self.events.pop_front() {
                self.bytes -= entry.size;
                tags.push(entry.tag);
            }
        }
        tags
    }

    /// What `welcome` asks for: forget everything up to `acked`, drop every
    /// event of `closed_turn` but the inputs' fates and the background
    /// tasks' starts and ends (kept without the turn), and number what is
    /// left from `acked + 1`.
    pub fn rebase(&mut self, acked: i64, closed_turn: Option<Uuid>) -> Rebased {
        let mut done = Rebased {
            acked: self.ack(acked),
            dropped: Vec::new(),
        };
        if let Some(turn) = closed_turn {
            self.events.retain_mut(|e| {
                if e.event.turn_id != Some(turn) {
                    return true;
                }
                if outlives_its_turn(&e.event) {
                    e.event.turn_id = None;
                    return true;
                }
                done.dropped.push(e.tag);
                false
            });
            self.bytes = self.events.iter().map(|e| e.size).sum();
        }
        let mut n = acked;
        for entry in &mut self.events {
            n += 1;
            entry.event.n = n;
        }
        self.next_n = n + 1;
        done
    }

    /// Every event held, in order.
    pub fn held(&self) -> Vec<DaemonEvent> {
        self.events.iter().map(|e| e.event.clone()).collect()
    }

    /// The number of events held.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.events.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn ev(turn: Option<Uuid>) -> DaemonEvent {
        typed("notice", turn)
    }

    fn typed(event_type: &str, turn: Option<Uuid>) -> DaemonEvent {
        DaemonEvent {
            n: 0,
            ts: Utc::now(),
            event_type: event_type.into(),
            turn_id: turn,
            data: serde_json::json!({}),
        }
    }

    #[test]
    fn numbers_acks_and_rebases() {
        let mut o = Outbox::default();
        let t = Uuid::new_v4();
        let mut tags = Vec::new();
        for turn in [None, Some(t), None, Some(t), None] {
            tags.push(o.push(ev(turn)).1);
        }
        assert_eq!(o.next_n(), 6);
        assert_eq!(o.ack(1), vec![tags[0]]);
        assert_eq!(o.len(), 4);
        // Nothing closed: the same numbers come back.
        assert_eq!(o.rebase(1, None), Rebased::default());
        let again: Vec<i64> = o.held().iter().map(|e| e.n).collect();
        assert_eq!(again, vec![2, 3, 4, 5]);
        // The turn was closed: its events go and the rest close up.
        let done = o.rebase(1, Some(t));
        assert_eq!(done.dropped, vec![tags[1], tags[3]]);
        let left = o.held();
        assert_eq!(left.iter().map(|e| e.n).collect::<Vec<_>>(), vec![2, 3]);
        assert!(left.iter().all(|e| e.turn_id.is_none()));
        assert_eq!(o.next_n(), 4);
        assert!(o.holds(tags[2]) && !o.holds(tags[1]));
        // A new boot id starts again at 1.
        let mut fresh = Outbox::default();
        fresh.push(ev(None));
        fresh.rebase(0, None);
        assert_eq!(fresh.held()[0].n, 1);
    }

    #[test]
    fn full_at_either_limit_and_not_once_acknowledged() {
        let mut o = Outbox::with_limits(3, usize::MAX);
        o.push(ev(None));
        o.push(ev(None));
        assert!(!o.is_full());
        o.push(ev(None));
        assert!(o.is_full(), "at the event limit");
        o.ack(1);
        assert!(!o.is_full());

        let size = serde_json::to_vec(&o.held()[0]).unwrap().len();
        let mut o = Outbox::with_limits(usize::MAX, 2 * size);
        o.push(ev(None));
        assert!(!o.is_full());
        o.push(ev(None));
        assert!(o.is_full(), "at the byte limit");
        o.rebase(1, None);
        assert!(!o.is_full());

        let d = Outbox::default();
        assert_eq!((d.max_events, d.max_bytes), (10_000, 64 * 1024 * 1024));
    }

    #[test]
    fn a_closed_turn_keeps_the_fates_of_its_inputs_without_the_turn() {
        let mut o = Outbox::default();
        let t = Uuid::new_v4();
        let started = o.push(typed("turn.started", Some(t))).1;
        o.push(typed("input.consumed", Some(t)));
        o.push(typed("item.started", Some(t)));
        let done = o.rebase(0, Some(t));
        assert_eq!(done.dropped.len(), 2);
        assert!(done.dropped.contains(&started));
        let left = o.held();
        assert_eq!(left.len(), 1);
        assert_eq!(
            (left[0].event_type.as_str(), left[0].turn_id, left[0].n),
            ("input.consumed", None, 1)
        );
    }

    #[test]
    fn a_closed_turn_keeps_its_tasks_starts_and_ends_without_the_turn() {
        let mut o = Outbox::default();
        let t = Uuid::new_v4();
        o.push(typed("item.started", Some(t)));
        o.push(typed("task.started", Some(t)));
        o.push(typed("task.ended", Some(t)));
        o.push(typed("turn.completed", Some(t)));
        let done = o.rebase(0, Some(t));
        assert_eq!(done.dropped.len(), 2);
        let left: Vec<(String, Option<Uuid>, i64)> = o
            .held()
            .into_iter()
            .map(|e| (e.event_type, e.turn_id, e.n))
            .collect();
        assert_eq!(
            left,
            vec![
                ("task.started".to_owned(), None, 1),
                ("task.ended".to_owned(), None, 2)
            ]
        );
    }
}
