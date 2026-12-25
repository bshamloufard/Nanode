//! The path of a durable event and of a delta, measured from the daemon's
//! socket to the clients' sockets, through the whole service and a real
//! Postgres (design-language.md, Speed).
//!
//! Run it alone on the machine:
//!
//! ```text
//! NANODE_TEST_DATABASE_URL=postgres://… cargo bench -p nanode-control --bench hot_path
//! ```
//!
//! It makes a database of its own and drops it. It prints numbers and judges
//! none of them; compare two runs on one machine. What it prints:
//!
//! - **statements** and **round trips** per event: exact counts, read from
//!   the service's side of the Postgres protocol by a proxy. Round trips
//!   include pings, also those the pool sends after the event is done.
//! - **to client**: from the daemon's send to a client's receipt, over every
//!   subscriber. **to ack**: the same to the daemon's `event.ack`.
//! - **patches** and **bytes**: what one client's socket carries per event.
//! - **burst**: events sent without waiting for their acks, the time until
//!   every client has the last, per event.
//! - **message**: a user's message, from the call to its `seq`, which is what a
//!   client waits for before it shows the message as sent.
//! - **delta**: a delta alone, after a pause; and what a stream of them
//!   becomes.
//! - **replay**: `subscribe` to `caught_up` with [`REPLAYED`] events.
//!
//! "5 ms away" makes every answer of the database 5 ms late.

#[path = "../../tests/common/mod.rs"]
mod common;
mod database_proxy;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{ClientConn, DaemonConn, Frame, TestApp, TestDb, ev, item, turn_completed, turn_started};
use database_proxy::Traffic;
use nanode_control::config::Config;
use nanode_control::ops::send_message;
use nanode_control::store::pool_options;
use nanode_proto::client::ServerMsg;
use nanode_proto::common::{DeltaKind, MessageMode};
use nanode_proto::daemon::{ControlToDaemon, DaemonDelta, DaemonToControl};
use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

/// Events sent one after another for each line of the table.
const EVENTS: usize = 200;
/// Events in a burst.
const BURST: usize = 400;
/// Turns opened and closed.
const TURNS: usize = 20;
/// Messages sent.
const MESSAGES: usize = 50;
/// Lone deltas.
const DELTAS: usize = 40;
/// Events a client catches up on: the most a subscription replays.
const REPLAYED: i64 = nanode_proto::client::MAX_REPLAY_EVENTS;
/// Subscriptions timed.
const REPLAYS: usize = 20;
/// The text of an item: a paragraph.
const TEXT_BYTES: usize = 600;

fn main() {
    tokio::runtime::Runtime::new()
        .expect("a runtime")
        .block_on(async {
            let Some(db) = TestDb::new().await else {
                eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set");
                return;
            };
            run(db).await;
        });
}

async fn run(db: TestDb) {
    let traffic = Arc::new(Traffic::default());
    let database = db.url().parse().expect("database URL");
    let url = database_proxy::start(&database, traffic.clone()).await;
    // The service's own pool settings: they are part of what is measured.
    let pool = pool_options(&Config::for_tests())
        .connect(url.as_str())
        .await
        .expect("connect through the proxy");
    let app = TestApp::start_full(
        db,
        |t| {
            t.event_rate = 1_000_000;
            t.delta_byte_rate = u32::MAX;
        },
        |_| {},
        Some(pool),
    )
    .await;

    for (away, name) in [
        (Duration::ZERO, "beside"),
        (Duration::from_millis(5), "5 ms away"),
    ] {
        for clients in [1, 5] {
            println!("\nDatabase {name}, subscribed clients: {clients}");
            let mut thread = Thread::start(&app, clients).await;
            traffic.set_delay(away);
            thread.events_one_at_a_time(&traffic).await;
            thread.events_in_a_burst().await;
            if clients == 1 {
                thread.turns(&app, &traffic).await;
                thread.messages(&app, &traffic).await;
                thread.deltas().await;
            }
            traffic.set_delay(Duration::ZERO);
        }
    }
    println!("\nReplay, database beside");
    replay(&app).await;
}

/// A frame a client's socket gave.
struct Seen {
    at: Instant,
    bytes: usize,
    message: ServerMsg,
}

/// A running thread with a turn open, its daemon and its subscribers.
struct Thread {
    id: Uuid,
    token: String,
    daemon: DaemonConn,
    /// The daemon's next `n`.
    n: i64,
    turn: Uuid,
    clients: Vec<mpsc::UnboundedReceiver<Seen>>,
}

impl Thread {
    async fn start(app: &TestApp, clients: usize) -> Self {
        let (_, token) = app.user().await;
        let id = app.thread(&token).await;
        let (daemon, _) = app.running_daemon(&token, id).await;
        let mut thread = Self {
            id,
            token,
            daemon,
            n: 1,
            turn: Uuid::new_v4(),
            clients: Vec::new(),
        };
        let input = stored(app, id).await.last_input_seq;
        thread.event(turn_started(1, thread.turn, &[input])).await;
        for _ in 0..clients {
            let client = ClientConn::open(app, &thread.token).await;
            thread.clients.push(listen(client, id).await);
        }
        thread
    }

    /// Send an event and wait for its ack.
    async fn event(&mut self, event: DaemonToControl) -> i64 {
        self.n += 1;
        self.daemon.event(event).await.expect("the event is appended")
    }

    /// The two halves of an item's life, by turns.
    fn next_item_event(&self) -> DaemonToControl {
        let id = format!("item-{}", self.n / 2);
        let text = "a".repeat(TEXT_BYTES);
        if self.n % 2 == 0 {
            item(self.n, "item.started", self.turn, &id, "")
        } else {
            item(self.n, "item.completed", self.turn, &id, &text)
        }
    }

    async fn events_one_at_a_time(&mut self, traffic: &Traffic) {
        let (mut to_client, mut to_ack) = (Vec::new(), Vec::new());
        let before = traffic.counts();
        self.forget_seen();
        for _ in 0..EVENTS {
            let event = self.next_item_event();
            let sent = Instant::now();
            let seq = self.event(event).await;
            to_ack.push(sent.elapsed());
            for client in &mut self.clients {
                to_client.push(event_seen(client, seq).await.at.duration_since(sent));
            }
        }
        // Pings after the last events, and the last patch.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let after = traffic.counts();
        let per_event = |count: u64| count as f64 / EVENTS as f64;
        println!(
            "  one at a time     statements {:.2}, round trips {:.2} per event",
            per_event(after.statements - before.statements),
            per_event(after.round_trips - before.round_trips),
        );
        println!(
            "                    to client {}, to ack {}",
            spread(to_client),
            spread(to_ack)
        );
        self.count_frames().await;
    }

    /// Send another round and count what one client's socket carries.
    async fn count_frames(&mut self) {
        self.forget_seen();
        for _ in 0..EVENTS {
            let event = self.next_item_event();
            self.event(event).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (mut patches, mut bytes) = (0, 0);
        while let Ok(seen) = self.clients[0].try_recv() {
            patches += usize::from(matches!(seen.message, ServerMsg::ThreadPatch(_)));
            bytes += seen.bytes;
        }
        println!(
            "                    patches {:.2}, bytes {:.0} per event and client",
            patches as f64 / EVENTS as f64,
            bytes as f64 / EVENTS as f64,
        );
    }

    async fn events_in_a_burst(&mut self) {
        let sent = Instant::now();
        for _ in 0..BURST {
            let event = self.next_item_event();
            self.daemon.send(&event).await;
            self.n += 1;
        }
        let last_n = self.n - 1;
        let last = self
            .daemon
            .until(|m| match m {
                ControlToDaemon::EventAck(ack) if ack.n == last_n => ack.seq,
                _ => None,
            })
            .await;
        let mut done = sent;
        for client in &mut self.clients {
            done = done.max(event_seen(client, last).await.at);
        }
        println!(
            "  burst of {BURST}      {:.2} ms per event",
            done.duration_since(sent).as_secs_f64() * 1000.0 / BURST as f64
        );
    }

    /// Close the open turn and open others, each for a message.
    async fn turns(&mut self, app: &TestApp, traffic: &Traffic) {
        let (mut statements, mut round_trips) = (0, 0);
        for _ in 0..TURNS {
            let completed = turn_completed(self.n, self.turn);
            self.event(completed).await;
            let input = app
                .message(&self.token, self.id, &Uuid::new_v4().to_string(), "go on")
                .await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            self.turn = Uuid::new_v4();
            let started = turn_started(self.n, self.turn, &[input]);
            let before = traffic.counts();
            self.event(started).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let after = traffic.counts();
            statements += after.statements - before.statements;
            round_trips += after.round_trips - before.round_trips;
        }
        println!(
            "  turn.started      statements {:.2}, round trips {:.2} per event",
            statements as f64 / TURNS as f64,
            round_trips as f64 / TURNS as f64,
        );
    }

    async fn messages(&self, app: &TestApp, traffic: &Traffic) {
        let user = stored(app, self.id).await.user_id;
        let before = traffic.counts();
        let mut waits = Vec::new();
        for i in 0..MESSAGES {
            let (id, sent) = (format!("message-{i}"), Instant::now());
            send_message(&app.core, user, self.id, &id, "Go on.", MessageMode::Queue)
                .await
                .expect("the message is stored");
            waits.push(sent.elapsed());
        }
        let after = traffic.counts();
        println!(
            "  message           statements {:.2}, round trips {:.2} each, stored after {}",
            (after.statements - before.statements) as f64 / MESSAGES as f64,
            (after.round_trips - before.round_trips) as f64 / MESSAGES as f64,
            spread(waits),
        );
    }

    async fn deltas(&mut self) {
        let started = ev(
            self.n,
            "item.started",
            Some(self.turn),
            json!({ "item": { "id": "streamed", "title": "Message", "kind": "agent_message", "text": "" } }),
        );
        self.event(started).await;
        let mut offset = 0;
        let mut waits = Vec::new();
        for pause in 0..DELTAS {
            // Apart by more than a flush, and not in step with one.
            tokio::time::sleep(Duration::from_millis(70 + (pause as u64 * 7) % 50)).await;
            self.forget_seen();
            let sent = Instant::now();
            self.send_delta(&mut offset).await;
            let seen = seen(&mut self.clients[0], |m| matches!(m, ServerMsg::Delta(_))).await;
            waits.push(seen.at.duration_since(sent));
        }
        println!("  delta alone       to client {}", spread(waits));

        self.forget_seen();
        let stream = Instant::now();
        for _ in 0..200 {
            self.send_delta(&mut offset).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let seconds = stream.elapsed().as_secs_f64();
        let mut frames = 0;
        while let Ok(seen) = self.clients[0].try_recv() {
            frames += usize::from(matches!(seen.message, ServerMsg::Delta(_)));
        }
        println!(
            "  deltas streamed   {:.0} in, {:.1} out per second",
            200.0 / seconds,
            f64::from(u32::try_from(frames).expect("few")) / seconds
        );
        self.n += 1;
        let completed = item(self.n - 1, "item.completed", self.turn, "streamed", "done");
        self.daemon.event(completed).await;
    }

    async fn send_delta(&mut self, offset: &mut u64) {
        let text = "word ".to_owned();
        let chars = text.len() as u64;
        self.daemon
            .send(&DaemonToControl::Delta(DaemonDelta {
                item_id: "streamed".to_owned(),
                kind: DeltaKind::Text,
                offset: *offset,
                text,
            }))
            .await;
        *offset += chars;
    }

    fn forget_seen(&mut self) {
        for client in &mut self.clients {
            while client.try_recv().is_ok() {}
        }
    }
}

async fn stored(app: &TestApp, thread: Uuid) -> nanode_control::store::ThreadRow {
    app.core
        .store
        .thread(thread)
        .await
        .expect("the database")
        .expect("the thread")
}

/// Subscribe to `thread` and read the socket in a task, noting when each
/// frame came.
async fn listen(mut client: ClientConn, thread: Uuid) -> mpsc::UnboundedReceiver<Seen> {
    client
        .send_json(json!({ "op": "subscribe", "thread_id": thread }))
        .await;
    client
        .until(|m| matches!(m, ServerMsg::CaughtUp(_)).then_some(()))
        .await;
    let (sender, frames) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while !sender.is_closed() {
            // Shorter than the wait after which the test socket gives up.
            let text = match client.frame_within(Duration::from_secs(1)).await {
                Some(Frame::Text(text)) => text,
                Some(Frame::Closed(_)) => return,
                Some(Frame::Binary(_)) | None => continue,
            };
            let seen = Seen {
                at: Instant::now(),
                bytes: text.len(),
                message: serde_json::from_str(&text).expect("a server message"),
            };
            let _ = sender.send(seen);
        }
    });
    frames
}

/// The next frame with a message that `is` accepts.
async fn seen(client: &mut mpsc::UnboundedReceiver<Seen>, is: impl Fn(&ServerMsg) -> bool) -> Seen {
    loop {
        let seen = client.recv().await.expect("the client's socket is open");
        if is(&seen.message) {
            return seen;
        }
    }
}

async fn event_seen(client: &mut mpsc::UnboundedReceiver<Seen>, seq: i64) -> Seen {
    seen(client, |m| matches!(m, ServerMsg::Event(e) if e.event.seq == seq)).await
}

/// Subscribe [`REPLAYS`] times to a thread with [`REPLAYED`] events to send.
async fn replay(app: &TestApp) {
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    sqlx::query(
        "WITH t AS (UPDATE threads SET last_seq = last_seq + $2, rev = rev + 1 WHERE id = $1
                    RETURNING user_id, last_seq)
         INSERT INTO events (thread_id, seq, user_id, ts, type, turn_id, data)
         SELECT $1, last_seq - $2 + n, user_id, now(), 'item.completed', $3,
                jsonb_build_object('item', jsonb_build_object(
                  'id', 'item-' || n, 'title', 'Message', 'kind', 'agent_message', 'text', repeat('a', $4)))
         FROM t, generate_series(1, $2) AS n",
    )
    .bind(thread)
    .bind(REPLAYED)
    .bind(Uuid::new_v4())
    .bind(i32::try_from(TEXT_BYTES).expect("small"))
    .execute(&app.db.pool)
    .await
    .expect("fill the thread");
    let after = stored(app, thread).await.last_seq - REPLAYED;
    let mut client = ClientConn::open(app, &token).await;
    let mut waits = Vec::new();
    for _ in 0..REPLAYS {
        let asked = Instant::now();
        client
            .send_json(json!({ "op": "subscribe", "thread_id": thread, "after_seq": after }))
            .await;
        let mut events = 0;
        while !matches!(client.recv().await, ServerMsg::CaughtUp(_)) {
            events += 1;
        }
        waits.push(asked.elapsed());
        // The baseline, then every event.
        assert_eq!(events, REPLAYED + 1);
        client
            .send_json(json!({ "op": "unsubscribe", "thread_id": thread }))
            .await;
    }
    println!("  {REPLAYED} events       to caught_up {}", spread(waits));
}

/// The median and the 95th percentile, in milliseconds.
fn spread(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100].as_secs_f64() * 1000.0;
    format!("p50 {:.2} ms, p95 {:.2} ms", at(50), at(95))
}
