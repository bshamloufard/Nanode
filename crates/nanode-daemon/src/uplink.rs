//! The queue between the core and the daemon's connection.
//!
//! Streamed text that waits here is joined: a delta that goes on where the
//! one before it in the queue ended is sent with it, as one. Every other
//! message is a barrier, so nothing overtakes anything. A connection that
//! keeps up sends each delta as it comes; one that does not sends fewer,
//! longer ones, and never adds a wait.
//!
//! No message is ever dropped. The queue is bounded by its reader's pace
//! instead: past [`MAX_UNSENT`] of streamed text it has no room, and the
//! core stops reading the harness, as it does while the outbox is full.
//! What else the core sends (events, which the outbox bounds, answers, a
//! status) does not count here and is always taken.

use std::sync::Arc;

use futures_util::FutureExt;
use nanode_proto::daemon::{DaemonDelta, DaemonToControl};
use nanode_proto::text::char_len;
use tokio::sync::mpsc;

use crate::sync::Budget;

/// The most streamed text, in bytes, that waits for the connection: a
/// second's worth of what the control plane takes of deltas.
const MAX_UNSENT: usize = 1024 * 1024;

/// The longest text, in bytes, that deltas are joined to: some hundreds of
/// them, so that a frame costs next to nothing per delta, and small enough
/// to be on its way in one piece at once.
const MAX_JOINED: usize = 16 * 1024;

/// What a delta takes up in the queue beside its text, in bytes, about.
const DELTA_OVERHEAD: usize = 128;

/// The core's end: where messages for the control plane go.
#[derive(Clone)]
pub struct Uplink {
    queue: mpsc::UnboundedSender<DaemonToControl>,
    streamed: Arc<Budget>,
}

/// The connection's end.
pub struct Outgoing {
    queue: mpsc::UnboundedReceiver<DaemonToControl>,
    streamed: Arc<Budget>,
    /// Taken from the queue and not joined to what went before it.
    next: Option<DaemonToControl>,
}

/// The connection is gone; nothing more can be sent on it.
#[derive(Debug)]
pub struct Disconnected;

/// A new queue, for one connection.
pub fn uplink() -> (Uplink, Outgoing) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let streamed = Arc::new(Budget::new(MAX_UNSENT));
    (
        Uplink {
            queue: sender,
            streamed: streamed.clone(),
        },
        Outgoing {
            queue: receiver,
            streamed,
            next: None,
        },
    )
}

impl Uplink {
    /// Queues a message behind those before it.
    pub fn send(&self, message: DaemonToControl) -> Result<(), Disconnected> {
        self.streamed.add(streamed_bytes(&message));
        self.queue.send(message).map_err(|_| Disconnected)
    }

    /// Whether more streamed text should be made for this connection. One
    /// that has ended holds nobody up.
    pub fn has_room(&self) -> bool {
        self.streamed.has_room() || self.queue.is_closed()
    }

    /// Waits until there is room, or the connection has ended.
    pub async fn room(&self) {
        tokio::select! {
            () = self.streamed.reserve(0) => {}
            () = self.queue.closed() => {}
        }
    }
}

impl Outgoing {
    /// The next message to send, deltas joined; `None` once the core has
    /// let go of its end and nothing is left. Nothing is lost when the
    /// wait is given up.
    pub async fn recv(&mut self) -> Option<DaemonToControl> {
        let first = match self.next.take() {
            Some(first) => first,
            None => {
                let first = self.queue.recv().await?;
                self.take(first)
            }
        };
        Some(self.joined(first))
    }

    /// Takes no more messages: [`Outgoing::recv`] gives those that wait,
    /// and then `None`.
    pub fn close(&mut self) {
        self.queue.close();
    }

    /// As [`Outgoing::recv`], of what is there now.
    #[cfg(test)]
    pub fn try_recv(&mut self) -> Option<DaemonToControl> {
        self.recv().now_or_never().flatten()
    }

    /// `first` with every delta after it in the queue that goes on where
    /// it ends.
    fn joined(&mut self, first: DaemonToControl) -> DaemonToControl {
        let DaemonToControl::Delta(mut delta) = first else {
            return first;
        };
        let mut end = delta.offset + char_len(&delta.text) as u64;
        // Not `try_recv`: when it meets a message that is just being sent it
        // parks the thread for it. The connection runs on the main thread,
        // whose own wake-ups arrive at the same place: one of them would be
        // lost, and the connection sleep until its next ping.
        while let Some(next) = self.queue.recv().now_or_never().flatten() {
            match self.take(next) {
                DaemonToControl::Delta(more) if goes_on(&delta, end, &more) => {
                    end += char_len(&more.text) as u64;
                    delta.text.push_str(&more.text);
                }
                other => {
                    self.next = Some(other);
                    break;
                }
            }
        }
        DaemonToControl::Delta(delta)
    }

    fn take(&self, message: DaemonToControl) -> DaemonToControl {
        self.streamed.release(streamed_bytes(&message));
        message
    }
}

/// Whether `more` continues `delta`, which ends at character `end`.
fn goes_on(delta: &DaemonDelta, end: u64, more: &DaemonDelta) -> bool {
    more.offset == end
        && more.item_id == delta.item_id
        && more.kind == delta.kind
        && delta.text.len() + more.text.len() <= MAX_JOINED
}

fn streamed_bytes(message: &DaemonToControl) -> usize {
    match message {
        DaemonToControl::Delta(delta) => delta.text.len() + DELTA_OVERHEAD,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nanode_proto::DeltaKind;
    use nanode_proto::daemon::Response;

    use super::*;

    fn delta(item: &str, offset: u64, text: &str) -> DaemonToControl {
        DaemonToControl::Delta(DaemonDelta {
            item_id: item.to_owned(),
            kind: DeltaKind::Text,
            offset,
            text: text.to_owned(),
        })
    }

    /// What is in the queue, as the connection would send it.
    fn sent(out: &mut Outgoing) -> Vec<String> {
        std::iter::from_fn(|| out.try_recv())
            .map(|message| match message {
                DaemonToControl::Delta(d) => format!("{} {} {}", d.item_id, d.offset, d.text),
                other => other.tag().to_owned(),
            })
            .collect()
    }

    #[tokio::test]
    async fn deltas_that_wait_are_joined_and_nothing_else_moves() {
        let (link, mut out) = uplink();
        for message in [
            delta("a", 0, "h\u{e9}"),
            delta("a", 2, "llo"),
            DaemonToControl::Res(Response::done(1)),
            delta("a", 5, " you"),
            delta("b", 0, "x"),
            delta("b", 1, "y"),
            // A repair: it does not go on where the last one ended.
            delta("b", 0, "xy"),
        ] {
            link.send(message).expect("connected");
        }
        let expected = ["a 0 h\u{e9}llo", "res", "a 5  you", "b 0 xy", "b 0 xy"];
        assert_eq!(sent(&mut out), expected);
    }

    #[tokio::test]
    async fn a_joined_delta_stays_within_its_bound() {
        let (link, mut out) = uplink();
        let piece = "x".repeat(MAX_JOINED / 2);
        for i in 0..5 {
            link.send(delta("a", i * piece.len() as u64, &piece))
                .expect("connected");
        }
        let lengths: Vec<usize> = sent(&mut out).iter().map(String::len).collect();
        assert_eq!(lengths.len(), 3);
        assert!(lengths.iter().all(|&n| n <= MAX_JOINED + "a 65536 ".len()));
    }

    #[tokio::test]
    async fn a_queue_past_its_bound_has_room_again_once_it_is_read() {
        let (link, mut out) = uplink();
        let mut offset = 0;
        while link.has_room() {
            link.send(delta("a", offset, &"x".repeat(1000)))
                .expect("connected");
            offset += 1000;
        }
        assert!(offset as usize <= MAX_UNSENT);
        let waits = tokio::time::timeout(Duration::from_millis(50), link.room()).await;
        assert!(waits.is_err(), "nothing was read yet");
        // Other messages are still taken.
        link.send(DaemonToControl::Res(Response::done(1)))
            .expect("connected");
        while out.try_recv().is_some() {}
        link.room().await;
        assert!(link.has_room());
        while link.has_room() {
            link.send(delta("a", 0, &"x".repeat(1000))).expect("connected");
        }
        drop(out);
        link.room().await;
        assert!(link.has_room(), "a connection that ended holds nobody up");
        assert!(link.send(delta("a", 0, "x")).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_wake_up_is_never_lost_on_the_main_thread() {
        const MESSAGES: u64 = 50_000;
        let (link, mut out) = uplink();
        let (ask, mut asked) = mpsc::channel(1);
        tokio::spawn(async move {
            while let Some(offset) = asked.recv().await {
                link.send(delta("a", offset, "x")).expect("connected");
            }
        });
        // Both on this thread, as the connection is beside the rest of
        // `main`: each asks the other thread to wake it.
        let asking = async {
            for offset in 0..MESSAGES {
                ask.send(offset).await.expect("the sender runs");
            }
            drop(ask);
        };
        let reading = async {
            let mut read = 0;
            while let Some(DaemonToControl::Delta(delta)) = out.recv().await {
                read += delta.text.len() as u64;
            }
            read
        };
        let both = async { tokio::join!(asking, reading).1 };
        let read = tokio::time::timeout(Duration::from_secs(60), both).await;
        assert_eq!(read.expect("nobody sleeps for good"), MESSAGES);
    }
}
