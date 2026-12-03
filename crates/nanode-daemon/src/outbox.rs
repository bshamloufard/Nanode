//! Durable events on their way to the control plane (events.md, guarantee
//! 11; daemon-protocol.md, Handshake and Liveness): numbered with `n` per
//! `boot_id`, kept until acknowledged, resent after every `welcome`.

use std::collections::VecDeque;

use nanode_proto::daemon::DaemonEvent;
use uuid::Uuid;

/// The most events the daemon holds unacknowledged.
pub const MAX_EVENTS: usize = 10_000;
/// The most bytes of events the daemon holds unacknowledged.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

/// The unacknowledged events and the next `n`.
#[derive(Debug)]
pub struct Outbox {
    events: VecDeque<(DaemonEvent, usize)>,
    bytes: usize,
    next_n: i64,
}

impl Default for Outbox {
    fn default() -> Self {
        Self {
            events: VecDeque::new(),
            bytes: 0,
            next_n: 1,
        }
    }
}

impl Outbox {
    /// The `n` the next event gets (`hello.next_event_n`).
    pub fn next_n(&self) -> i64 {
        self.next_n
    }

    /// Takes the next `n` and keeps `event` (whose `n` is set here).
    pub fn push(&mut self, mut event: DaemonEvent) -> DaemonEvent {
        event.n = self.next_n;
        self.next_n += 1;
        let size = serde_json::to_vec(&event).map(|v| v.len()).unwrap_or(0);
        self.bytes += size;
        self.events.push_back((event.clone(), size));
        event
    }

    /// Whether the buffer has reached either limit.
    pub fn is_full(&self) -> bool {
        self.events.len() >= MAX_EVENTS || self.bytes >= MAX_BYTES
    }

    /// Forgets every event up to `n`.
    pub fn ack(&mut self, n: i64) {
        while self.events.front().is_some_and(|(e, _)| e.n <= n) {
            if let Some((_, size)) = self.events.pop_front() {
                self.bytes -= size;
            }
        }
    }

    /// What `welcome` asks for: forget everything up to `acked`, drop every
    /// event of `closed_turn`, and number what is left from `acked + 1`.
    /// Returns the events to resend, in order.
    pub fn rebase(&mut self, acked: i64, closed_turn: Option<Uuid>) -> Vec<DaemonEvent> {
        self.ack(acked);
        if let Some(turn) = closed_turn {
            self.events.retain(|(e, _)| e.turn_id != Some(turn));
            self.bytes = self.events.iter().map(|(_, size)| size).sum();
        }
        let mut n = acked;
        for (event, _) in &mut self.events {
            n += 1;
            event.n = n;
        }
        self.next_n = n + 1;
        self.events.iter().map(|(e, _)| e.clone()).collect()
    }

    /// Every event held, in order.
    pub fn held(&self) -> Vec<DaemonEvent> {
        self.events.iter().map(|(e, _)| e.clone()).collect()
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
        DaemonEvent {
            n: 0,
            ts: Utc::now(),
            event_type: "notice".into(),
            turn_id: turn,
            data: serde_json::json!({}),
        }
    }

    #[test]
    fn numbers_acks_and_rebases() {
        let mut o = Outbox::default();
        let t = Uuid::new_v4();
        for turn in [None, Some(t), None, Some(t), None] {
            o.push(ev(turn));
        }
        assert_eq!(o.next_n(), 6);
        o.ack(1);
        assert_eq!(o.len(), 4);
        // Nothing closed: the same numbers come back.
        let again: Vec<i64> = o.rebase(1, None).iter().map(|e| e.n).collect();
        assert_eq!(again, vec![2, 3, 4, 5]);
        // The turn was closed: its events go and the rest close up.
        let left = o.rebase(1, Some(t));
        assert_eq!(left.iter().map(|e| e.n).collect::<Vec<_>>(), vec![2, 3]);
        assert!(left.iter().all(|e| e.turn_id.is_none()));
        assert_eq!(o.next_n(), 4);
        // A new boot id starts again at 1.
        let mut fresh = Outbox::default();
        fresh.push(ev(None));
        assert_eq!(fresh.rebase(0, None)[0].n, 1);
    }
}
