//! The provider check's own tiny control plane: the daemon side of the
//! WebSocket at `/v1/daemon/ws`, and nothing else. It records every `hello`,
//! answers it with a `welcome` carrying an opaque session token, and
//! accepts any bearer token unless told otherwise. Tests of the daemon use
//! it too, which is why it can refuse tokens and close connections with a
//! chosen code.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use axum::response::Response;
use axum::routing::get;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

/// Close code for a refused token (daemon-protocol.md, Handshake).
pub const CLOSE_UNAUTHORIZED: u16 = 4401;

/// One `hello` the control plane received.
#[derive(Debug, Clone)]
pub struct Hello {
    /// Which connection sent it; numbered from 1 in order of upgrade.
    pub conn: u64,
    /// The daemon process's `boot_id`.
    pub boot_id: String,
    /// `fresh`, `resumed` or `restarted`.
    pub start: String,
    /// The bearer token the connection presented. Dummy tokens only: this
    /// control plane issues `nanode-dummy-…` tokens.
    pub bearer: String,
    /// The session token sent back in `welcome`.
    pub session_token: String,
    /// When it arrived.
    pub at: Instant,
    /// The whole message.
    pub message: serde_json::Value,
}

/// A running control plane. Dropping it stops serving.
pub struct ControlPlane {
    shared: Arc<Shared>,
    addr: SocketAddr,
    server: JoinHandle<()>,
}

struct Shared {
    thread_id: Uuid,
    next_conn: AtomicU64,
    log: Mutex<Log>,
    /// Bumped on every change to `log`, so waiters can wake.
    changed: watch::Sender<u64>,
    /// Close commands to the open connections.
    open: Mutex<HashMap<u64, mpsc::UnboundedSender<u16>>>,
    /// `None`: accept any token.
    accepted: Mutex<Option<HashSet<String>>>,
}

#[derive(Default)]
struct Log {
    hellos: Vec<Hello>,
    /// Connections that sent at least one `status`, with the count.
    statuses: HashMap<u64, u32>,
    /// Connections refused for their token.
    refused: u32,
}

impl ControlPlane {
    /// Serves on `listener`. `welcome` names `thread_id`.
    pub fn serve(listener: TcpListener, thread_id: Uuid) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            thread_id,
            next_conn: AtomicU64::new(1),
            log: Mutex::new(Log::default()),
            changed: watch::channel(0).0,
            open: Mutex::new(HashMap::new()),
            accepted: Mutex::new(None),
        });
        let app = Router::new()
            .route("/v1/daemon/ws", get(upgrade))
            .with_state(shared.clone());
        let server = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!(error = %e, "control plane stopped");
            }
        });
        Ok(Self { shared, addr, server })
    }

    /// The address it listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Every `hello` so far, in order.
    pub fn hellos(&self) -> Vec<Hello> {
        lock(&self.shared.log).hellos.clone()
    }

    /// How many connections were refused for their token.
    pub fn refused(&self) -> u32 {
        lock(&self.shared.log).refused
    }

    /// How many `status` messages connection `conn` sent.
    pub fn statuses(&self, conn: u64) -> u32 {
        lock(&self.shared.log).statuses.get(&conn).copied().unwrap_or(0)
    }

    /// How many connections are open.
    pub fn open_connections(&self) -> usize {
        lock(&self.shared.open).len()
    }

    /// Accept only these tokens from now on (`None`: any). Refused
    /// connections are upgraded and then closed with 4401.
    pub fn set_accepted_tokens(&self, tokens: Option<HashSet<String>>) {
        *lock(&self.shared.accepted) = tokens;
    }

    /// Closes every open connection with `code`.
    pub fn close_all(&self, code: u16) {
        for tx in lock(&self.shared.open).values() {
            let _ = tx.send(code);
        }
    }

    /// Waits until the `index`-th `hello` (counting from 0) has arrived.
    pub async fn wait_for_hello(&self, index: usize, timeout: Duration) -> Option<Hello> {
        self.wait(timeout, |log| log.hellos.get(index).cloned()).await
    }

    /// Waits until connection `conn` has sent a `status`.
    pub async fn wait_for_status(&self, conn: u64, timeout: Duration) -> bool {
        self.wait(timeout, |log| log.statuses.get(&conn).map(|_| ()))
            .await
            .is_some()
    }

    /// Waits until `refused()` reaches `count`.
    pub async fn wait_for_refusals(&self, count: u32, timeout: Duration) -> bool {
        self.wait(timeout, |log| (log.refused >= count).then_some(()))
            .await
            .is_some()
    }

    async fn wait<T>(&self, timeout: Duration, mut probe: impl FnMut(&Log) -> Option<T>) -> Option<T> {
        let mut changed = self.shared.changed.subscribe();
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(found) = probe(&lock(&self.shared.log)) {
                return Some(found);
            }
            match tokio::time::timeout_at(deadline, changed.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => return probe(&lock(&self.shared.log)),
            }
        }
    }
}

impl Drop for ControlPlane {
    fn drop(&mut self) {
        self.close_all(1001);
        self.server.abort();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    fn record(&self, change: impl FnOnce(&mut Log)) {
        change(&mut lock(&self.log));
        self.changed.send_modify(|n| *n += 1);
    }
}

async fn upgrade(State(shared): State<Arc<Shared>>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let bearer = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_owned();
    // The upgrade always completes; a bad token is a close, not a 401.
    ws.on_upgrade(move |socket| serve_daemon(shared, socket, bearer))
}

async fn serve_daemon(shared: Arc<Shared>, mut socket: WebSocket, bearer: String) {
    let conn = shared.next_conn.fetch_add(1, Ordering::Relaxed);
    let allowed = match &*lock(&shared.accepted) {
        None => !bearer.is_empty(),
        Some(tokens) => tokens.contains(&bearer),
    };
    if !allowed {
        tracing::info!(conn, "token refused; closing with 4401");
        shared.record(|log| log.refused += 1);
        let _ = socket.send(close(CLOSE_UNAUTHORIZED, "unauthorized")).await;
        return;
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    lock(&shared.open).insert(conn, tx);
    loop {
        tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(text))) => {
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                        tracing::warn!(conn, "a frame that is not JSON");
                        continue;
                    };
                    match value.get("t").and_then(|t| t.as_str()) {
                        Some("hello") => {
                            let session_token = format!("nanode-dummy-session-{}", Uuid::new_v4());
                            let welcome = json!({
                                "t": "welcome",
                                "protocol": 1,
                                "thread_id": shared.thread_id,
                                "session_token": session_token,
                                "proxy_token": format!("nanode-dummy-proxy-{}", Uuid::new_v4()),
                                "git_token": format!("nanode-dummy-git-{}", Uuid::new_v4()),
                                "acked_event_n": 0,
                                "resolved_approvals": [],
                                "config": {},
                            });
                            let hello = Hello {
                                conn,
                                boot_id: str_field(&value, "boot_id"),
                                start: str_field(&value, "start"),
                                bearer: bearer.clone(),
                                session_token,
                                at: Instant::now(),
                                message: value,
                            };
                            tracing::info!(conn, boot_id = %hello.boot_id, start = %hello.start, "hello");
                            shared.record(|log| log.hellos.push(hello));
                            if socket.send(Message::Text(welcome.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        Some("status") => shared.record(|log| *log.statuses.entry(conn).or_default() += 1),
                        other => tracing::debug!(conn, t = ?other, "message ignored"),
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
            Some(code) = rx.recv() => {
                tracing::info!(conn, code, "closing the connection");
                let _ = socket.send(close(code, "closed by the check")).await;
                break;
            }
        }
    }
    lock(&shared.open).remove(&conn);
    shared.record(|_| {});
}

fn close(code: u16, reason: &'static str) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }))
}

fn str_field(value: &serde_json::Value, name: &str) -> String {
    value
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned()
}
