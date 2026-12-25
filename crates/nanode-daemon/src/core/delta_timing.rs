//! How fast streamed text gets from the harness to the control plane:
//! records go in where the harness's reader puts them, through the items,
//! the core and the daemon's connection, and out of a WebSocket on
//! loopback. The daemon is a binary, which a bench target cannot reach, so
//! this is an ignored test that prints its numbers:
//!
//! `cargo test --release -p nanode-daemon delta_timing -- --ignored --nocapture`

use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use nanode_proto::HarnessUsage;
use nanode_proto::daemon::DaemonToControl;
use nanode_proto::text::char_len;
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use super::start::{Servers, assemble};
use super::turn::Turn;
use super::{Items, Msg, Output};
use crate::conn;
use crate::forwarder::Target;
use crate::settings::Settings;
use crate::users::Resolution;

/// What a model sends at a time: a few words.
const WORDS: &str = "a few streamed words ";

/// Deltas sent without a pause: a long answer, or a fast command's output.
const BURST: usize = 20_000;

/// Deltas sent at a model's pace, for what one of them takes on its way.
const PACED: usize = 300;
const PACE: Duration = Duration::from_millis(8);

/// Nothing here takes this long unless something hangs.
const LIMIT: Duration = Duration::from_secs(120);

/// A text message that reached the control plane: when, its size, and up
/// to which character of the text it goes when it is a delta.
struct Arrival {
    at: Instant,
    bytes: usize,
    end: Option<u64>,
}

/// A control plane that welcomes one daemon and reports what arrives.
async fn control_plane() -> (std::net::SocketAddr, mpsc::UnboundedReceiver<Arrival>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let (arrived, arrivals) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("a connection");
        let mut ws = tokio_tungstenite::accept_async(stream).await.expect("handshake");
        ws.next().await.expect("hello").expect("hello");
        let welcome = json!({
            "t": "welcome",
            "protocol": 1,
            "thread_id": Uuid::new_v4(),
            "session_token": "nanode-dummy-session",
            "proxy_token": "nanode-dummy-proxy",
            "git_token": "nanode-dummy-git",
            "acked_event_n": 0,
            "resolved_approvals": [],
            "config": {
                "model": "nanode-test-model",
                "git_user": {"name": "Nanode Test", "email": "agent@nanode.test"},
                "git_proxy_url": "http://127.0.0.1:9/git",
            },
        });
        ws.send(Message::text(welcome.to_string()))
            .await
            .expect("welcome");
        while let Some(Ok(message)) = ws.next().await {
            let Message::Text(text) = message else { continue };
            let at = Instant::now();
            let end = match serde_json::from_str(&text) {
                Ok(DaemonToControl::Delta(delta)) => Some(delta.offset + char_len(&delta.text) as u64),
                _ => None,
            };
            let bytes = text.len();
            if arrived.send(Arrival { at, bytes, end }).is_err() {
                return;
            }
        }
    });
    (address, arrivals)
}

/// A core with an open turn whose first message has begun, connected.
struct Daemon {
    harness: mpsc::Sender<(u64, Output)>,
    arrivals: mpsc::UnboundedReceiver<Arrival>,
    /// The characters sent so far.
    sent: u64,
}

impl Daemon {
    async fn stream(&mut self, event: serde_json::Value) {
        let record = json!({"type": "message_update", "assistantMessageEvent": event});
        let output = Output::read(record.to_string().as_bytes()).expect("a record");
        self.harness.send((0, output)).await.expect("the core runs");
    }

    /// Sends one delta; returns when, and up to which character it goes.
    async fn say(&mut self) -> (Instant, u64) {
        self.sent += char_len(WORDS) as u64;
        let said = (Instant::now(), self.sent);
        self.stream(json!({"type": "text_delta", "contentIndex": 0, "delta": WORDS}))
            .await;
        said
    }

    /// Everything that arrives until the text has come up to `end`.
    async fn until(&mut self, end: u64) -> Vec<Arrival> {
        let mut seen = Vec::new();
        while seen
            .last()
            .is_none_or(|last: &Arrival| last.end.is_none_or(|e| e < end))
        {
            let next = tokio::time::timeout(LIMIT, self.arrivals.recv()).await;
            seen.push(next.expect("in time").expect("connected"));
        }
        seen
    }
}

/// Runs `measure` beside a connected daemon.
async fn with_daemon<T>(measure: impl AsyncFnOnce(&mut Daemon) -> T) -> T {
    let dir = tempfile::tempdir().expect("tmp");
    std::fs::create_dir_all(dir.path().join("home/run")).expect("home");
    std::fs::create_dir_all(dir.path().join("workspace")).expect("workspace");
    let (address, arrivals) = control_plane().await;
    let boot_file = dir.path().join("boot.json");
    let boot = json!({
        "control_url": format!("http://{address}"),
        "boot_token": "nanode-dummy-boot",
        "thread_id": Uuid::new_v4(),
    });
    std::fs::write(&boot_file, boot.to_string()).expect("boot file");

    let servers = Servers {
        forwarder: "127.0.0.1:9".parse().expect("address"),
        mcp: crate::mcp::Server::start(dir.path().join("no-socket"), &[])
            .await
            .expect("mcp"),
    };
    let settings = Settings::nothing_installed(dir.path());
    let home = settings.home.clone();
    let boot_id = Uuid::new_v4();
    let (mut core, inbox, to_core) = assemble(
        settings,
        Resolution::Same,
        crate::firewall::Report::default(),
        boot_id,
        watch::channel(false).0,
        watch::channel(Target::default()).0,
        servers,
    );
    let turn = Uuid::now_v7();
    core.turn = Some(Turn {
        id: turn,
        started: Instant::now(),
        usage: HarnessUsage::default(),
        last_error: None,
        failure: None,
        closed_by_control: false,
        started_tag: None,
        started_dropped: false,
    });
    core.items = Items::for_turn(turn);
    let harness = core.harness.output();
    let terms = core.terms.clone();
    let core = tokio::spawn(core.run(inbox));
    let (_stop, shutdown) = watch::channel(false);
    let connection = conn::Daemon::start(
        boot_file,
        home,
        boot_id,
        conn::Timing::default(),
        shutdown,
        to_core.clone(),
        terms,
    )
    .await;
    let measured = async {
        let mut daemon = Daemon {
            harness,
            arrivals,
            sent: 0,
        };
        // The first message of a welcomed daemon: the core is connected.
        daemon.arrivals.recv().await.expect("a status");
        daemon
            .stream(json!({"type": "text_start", "contentIndex": 0}))
            .await;
        measure(&mut daemon).await
    };
    let result = tokio::select! {
        result = measured => result,
        exit = connection.run() => panic!("the daemon's connection ended: {exit:?}"),
    };
    let (done, stopped) = tokio::sync::oneshot::channel();
    to_core.send(Msg::Stop(done)).expect("core");
    stopped.await.expect("stopped");
    core.await.expect("core");
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "prints timings; run it by name, in release"]
async fn a_burst_of_deltas() {
    for _ in 0..3 {
        with_daemon(async |daemon| {
            let started = Instant::now();
            for _ in 0..BURST {
                daemon.say().await;
            }
            let arrivals = daemon.until(daemon.sent).await;
            let took = arrivals.last().expect("arrivals").at - started;
            let bytes: usize = arrivals.iter().map(|a| a.bytes).sum();
            println!(
                "burst: {BURST} deltas in {:.0} ms ({:.1} us each), {} messages, {} KiB",
                took.as_secs_f64() * 1e3,
                took.as_secs_f64() * 1e6 / BURST as f64,
                arrivals.len(),
                bytes / 1024
            );
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "prints timings; run it by name, in release"]
async fn one_delta_at_a_time() {
    with_daemon(async |daemon| {
        let mut waits = Vec::new();
        let mut said = Vec::new();
        for _ in 0..PACED {
            said.push(daemon.say().await);
            tokio::time::sleep(PACE).await;
        }
        let arrivals = daemon.until(daemon.sent).await;
        for (at, end) in said {
            let arrived = arrivals.iter().find(|a| a.end.is_some_and(|e| e >= end));
            waits.push(arrived.expect("it arrived").at - at);
        }
        waits.sort_unstable();
        let at = |percent: usize| waits[(waits.len() - 1) * percent / 100].as_secs_f64() * 1e3;
        println!(
            "paced: one delta takes {:.2} ms (median), {:.2} ms (95 %), {:.2} ms (most)",
            at(50),
            at(95),
            at(100)
        );
    })
    .await;
}
