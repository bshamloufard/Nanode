//! The provider check's own tiny control plane: the daemon side of the
//! WebSocket at `/v1/daemon/ws`, and nothing else. It reads every frame with
//! `nanode-proto`'s types, as the real control plane will, and closes a
//! connection whose frame does not parse with 4400. It records every
//! `hello`, answers it with a `welcome` carrying an opaque session token,
//! mints the boot tokens the check hands out, and accepts any bearer token
//! unless told otherwise. Tests of the daemon use it too, which is why it
//! can refuse tokens and close connections with a chosen code.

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
use nanode_proto::Secret;
use nanode_proto::daemon::{
    ControlToDaemon, DaemonConfig, DaemonToControl, GitUser, Welcome, close as codes,
};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

/// Close code for a refused token (daemon-protocol.md, Handshake).
pub const CLOSE_UNAUTHORIZED: u16 = codes::UNAUTHORIZED;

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
    /// The session token of the last `welcome` sent before this `hello`
    /// arrived, on any connection; `None` before the first.
    pub previous_session_token: Option<String>,
    /// Whether `bearer` is a boot token this control plane minted.
    pub minted_boot_token: bool,
    /// When it arrived.
    pub at: Instant,
    /// The whole message, as read.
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
    /// `http://<listen address>`, the base of `welcome`'s git proxy URL.
    base: String,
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
    /// Boot tokens handed out by [`ControlPlane::mint_boot_token`].
    minted: HashSet<String>,
    /// The session token of the last `welcome` sent.
    last_session_token: Option<String>,
    /// Frames that broke the protocol; each connection was closed with 4400.
    violations: Vec<String>,
}

impl ControlPlane {
    /// Serves on `listener`. `welcome` names `thread_id`.
    pub fn serve(listener: TcpListener, thread_id: Uuid) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            thread_id,
            base: format!("http://{addr}"),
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

    /// Every frame that did not parse as the daemon protocol, in order.
    pub fn violations(&self) -> Vec<String> {
        lock(&self.shared.log).violations.clone()
    }

    /// How many connections are open.
    pub fn open_connections(&self) -> usize {
        lock(&self.shared.open).len()
    }

    /// A new boot token for a boot file. A `hello` whose connection presents
    /// it is marked [`Hello::minted_boot_token`].
    pub fn mint_boot_token(&self) -> String {
        let token = format!("nanode-dummy-boot-{}", Uuid::new_v4());
        let minted = token.clone();
        self.shared.record(move |log| {
            log.minted.insert(minted);
        });
        token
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
                    let (value, msg) = match parse(&text) {
                        Ok(parsed) => parsed,
                        Err(e) => {
                            // serde_json's message names a position, never content.
                            tracing::warn!(conn, error = %e, "a frame that breaks the protocol; closing with 4400");
                            shared.record(|log| log.violations.push(format!("connection {conn}: {e}")));
                            let _ = socket.send(close(codes::PROTOCOL_VIOLATION, "protocol violation")).await;
                            break;
                        }
                    };
                    match msg {
                        DaemonToControl::Hello(hello) => {
                            let session_token = format!("nanode-dummy-session-{}", Uuid::new_v4());
                            let text = match serde_json::to_string(&welcome(&shared, &session_token)) {
                                Ok(text) => text,
                                Err(e) => {
                                    tracing::error!(error = %e, "cannot encode welcome");
                                    break;
                                }
                            };
                            tracing::info!(conn, boot_id = %hello.boot_id, start = %hello.start, "hello");
                            shared.record(|log| {
                                let seen = Hello {
                                    conn,
                                    boot_id: hello.boot_id.to_string(),
                                    start: hello.start.to_string(),
                                    bearer: bearer.clone(),
                                    session_token: session_token.clone(),
                                    previous_session_token: log.last_session_token.replace(session_token),
                                    minted_boot_token: log.minted.contains(&bearer),
                                    at: Instant::now(),
                                    message: value,
                                };
                                log.hellos.push(seen);
                            });
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        DaemonToControl::Status(_) => {
                            shared.record(|log| *log.statuses.entry(conn).or_default() += 1);
                        }
                        other => tracing::debug!(conn, t = other.tag(), "message ignored"),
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

/// A text frame as JSON and as the daemon protocol.
fn parse(text: &str) -> Result<(serde_json::Value, DaemonToControl), serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    let msg = serde_json::from_value(value.clone())?;
    Ok((value, msg))
}

/// A `welcome` with the fields version 1 requires and nothing more.
fn welcome(shared: &Shared, session_token: &str) -> ControlToDaemon {
    ControlToDaemon::Welcome(Welcome {
        protocol: 1,
        thread_id: shared.thread_id,
        session_token: Secret::new(session_token),
        proxy_token: Secret::new(format!("nanode-dummy-proxy-{}", Uuid::new_v4())),
        git_token: Secret::new(format!("nanode-dummy-git-{}", Uuid::new_v4())),
        acked_event_n: 0,
        closed_turn_id: None,
        resolved_approvals: Vec::new(),
        abort: None,
        config: DaemonConfig {
            harness: Default::default(),
            model: "none".to_owned(),
            models: Vec::new(),
            model_providers: Default::default(),
            repo: None,
            limits: serde_json::Map::new(),
            git_user: GitUser {
                name: "Nanode provider check".to_owned(),
                email: "check@nanode.invalid".to_owned(),
            },
            git_proxy_url: format!("{}/v1/git/github/", shared.base),
        },
        restore: None,
    })
}

fn close(code: u16, reason: &'static str) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }))
}
