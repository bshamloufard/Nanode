//! A TCP proxy in front of the test Postgres that counts what the service
//! asks of it, and can stand for a database a network away.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::Instant;
use url::Url;

/// What has passed through, and how long an answer takes on the way back.
#[derive(Debug, Default)]
pub struct Traffic {
    statements: AtomicU64,
    round_trips: AtomicU64,
    delay_ms: AtomicU64,
}

/// The counts at one moment.
#[derive(Debug, Clone, Copy)]
pub struct Counts {
    /// Statements executed; a ping is none.
    pub statements: u64,
    /// Answers waited for: one per `Sync` or simple query, pings included.
    pub round_trips: u64,
}

impl Traffic {
    pub fn counts(&self) -> Counts {
        Counts {
            statements: self.statements.load(Ordering::Relaxed),
            round_trips: self.round_trips.load(Ordering::Relaxed),
        }
    }

    /// Make every answer arrive `delay` later, to the millisecond.
    pub fn set_delay(&self, delay: Duration) {
        let millis = u64::try_from(delay.as_millis()).expect("a short delay");
        self.delay_ms.store(millis, Ordering::Relaxed);
    }

    fn delay(&self) -> Duration {
        Duration::from_millis(self.delay_ms.load(Ordering::Relaxed))
    }

    /// Count one message of the client's, by its type byte (PostgreSQL
    /// manual, Message Formats).
    fn count(&self, message_type: u8) {
        let (statements, round_trips) = match message_type {
            b'E' => (1, 0),
            b'S' => (0, 1),
            b'Q' => (1, 1),
            _ => (0, 0),
        };
        self.statements.fetch_add(statements, Ordering::Relaxed);
        self.round_trips.fetch_add(round_trips, Ordering::Relaxed);
    }
}

/// Start a proxy to `database`; returns the URL to connect to instead.
pub async fn start(database: &Url, traffic: Arc<Traffic>) -> Url {
    let upstream = (
        database.host_str().expect("a database host").to_owned(),
        database.port().unwrap_or(5432),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let mut url = database.clone();
    url.set_host(Some("127.0.0.1")).expect("host");
    url.set_port(Some(listener.local_addr().expect("address").port()))
        .expect("port");
    // The messages are read, so they must be in the clear.
    url.set_query(Some("sslmode=disable"));
    tokio::spawn(async move {
        while let Ok((service, _)) = listener.accept().await {
            let postgres = TcpStream::connect(&upstream).await.expect("connect to Postgres");
            service.set_nodelay(true).expect("nodelay");
            postgres.set_nodelay(true).expect("nodelay");
            let (from_service, to_service) = service.into_split();
            let (from_postgres, to_postgres) = postgres.into_split();
            tokio::spawn(forward_and_count(from_service, to_postgres, traffic.clone()));
            tokio::spawn(forward_later(from_postgres, to_service, traffic.clone()));
        }
    });
    url
}

/// The service's side: passed on at once, its messages counted.
async fn forward_and_count(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, traffic: Arc<Traffic>) {
    let mut chunk = vec![0; 64 * 1024];
    let mut unread = Vec::new();
    // The first message has no type byte.
    let mut type_bytes = 0;
    while let Ok(read @ 1..) = from.read(&mut chunk).await {
        if to.write_all(&chunk[..read]).await.is_err() {
            return;
        }
        unread.extend_from_slice(&chunk[..read]);
        while let Some(length) = unread.get(type_bytes..type_bytes + 4) {
            let length = u32::from_be_bytes(length.try_into().expect("four bytes"));
            let end = type_bytes + length as usize;
            if unread.len() < end {
                break;
            }
            if type_bytes == 1 {
                traffic.count(unread[0]);
            }
            unread.drain(..end);
            type_bytes = 1;
        }
    }
}

/// Postgres's side: each chunk arrives the delay later, so chunks that came
/// together stay together.
async fn forward_later(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, traffic: Arc<Traffic>) {
    let (sender, mut chunks) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    tokio::spawn(async move {
        while let Some((due, chunk)) = chunks.recv().await {
            tokio::time::sleep_until(due).await;
            if to.write_all(&chunk).await.is_err() {
                return;
            }
        }
    });
    let mut chunk = vec![0; 64 * 1024];
    while let Ok(read @ 1..) = from.read(&mut chunk).await {
        let due = Instant::now() + traffic.delay();
        if sender.send((due, chunk[..read].to_vec())).is_err() {
            return;
        }
    }
}
