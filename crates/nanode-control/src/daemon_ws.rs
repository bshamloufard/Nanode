//! The daemon gateway, `GET /v1/daemon/ws` (daemon-protocol.md).
//!
//! The thread, its owner and the generation come from the connection's
//! token, never from a message. One connection per thread: a newer one
//! replaces the older (4409). Events are taken one at a time, in `n` order,
//! and acknowledged after they commit; requests run beside them.

mod attach;
mod events;
mod requests;
mod serve;
mod welcome;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::Response as HttpResponse;
use chrono::Utc;
use futures_util::SinkExt;
use nanode_proto::common::ThreadState;
use nanode_proto::daemon::{ControlToDaemon, DaemonToControl, Hello, Response, close};
use nanode_proto::{PROTOCOL_VERSION, Secret};
use tokio::sync::mpsc;
use uuid::Uuid;

use self::attach::TermOpenReply;
use crate::core::Core;
use crate::hub::{ConnId, DaemonCmd, DaemonLink, next_id};
use crate::store::{SessionCheck, StoreError, ThreadRow};
use crate::tokens::{Claims, TokenKind};

/// Largest frame taken from a daemon.
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// How often bookkeeping writes (last seen, activity) may happen.
const TOUCH_EVERY: Duration = Duration::from_secs(10);

/// `GET /v1/daemon/ws`.
pub async fn upgrade(State(core): State<Core>, headers: HeaderMap, ws: WebSocketUpgrade) -> HttpResponse {
    let token = crate::auth::bearer(&headers).map(str::to_owned);
    ws.max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            let token = token.map(Secret::new);
            run(core, socket, token).await;
        })
}

/// A token bucket: `rate` per second on average over `window`.
#[derive(Debug)]
struct Bucket {
    capacity: f64,
    rate: f64,
    level: f64,
    at: Instant,
}

impl Bucket {
    fn new(rate: u32, window: Duration) -> Self {
        let rate = f64::from(rate.max(1));
        let capacity = rate * window.as_secs_f64().max(1.0);
        Self {
            capacity,
            rate,
            level: capacity,
            at: Instant::now(),
        }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        self.level = (self.level + now.duration_since(self.at).as_secs_f64() * self.rate).min(self.capacity);
        self.at = now;
    }

    fn take(&mut self) -> bool {
        self.refill();
        if self.level >= 1.0 {
            self.level -= 1.0;
            true
        } else {
            false
        }
    }

    /// Spend `amount` already used; false once the bucket is overdrawn.
    fn spend(&mut self, amount: f64) -> bool {
        self.refill();
        self.level -= amount;
        self.level >= 0.0
    }
}

/// The least a delta counts against the byte quota, so that tiny deltas
/// cannot come in unbounded numbers.
pub const DELTA_MIN_BYTES: usize = 256;

/// Why the connection ends: a close code and a reason for the log.
#[derive(Debug)]
struct Close(u16, &'static str);

impl From<StoreError> for Close {
    fn from(e: StoreError) -> Self {
        tracing::warn!(error = %e, "daemon connection: database failure");
        // 1011: an internal error; the daemon reconnects with backoff.
        Close(1011, "internal error")
    }
}

async fn close_with(mut socket: WebSocket, code: u16, reason: &'static str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: Utf8Bytes::from_static(reason),
        })))
        .await;
}

/// Check the token against the thread (daemon-protocol.md, Tokens).
async fn admit(core: &Core, token: Option<Secret>) -> Result<(Claims, ThreadRow), Close> {
    let Some(token) = token else {
        return Err(Close(close::UNAUTHORIZED, "token missing"));
    };
    let now = Utc::now();
    let claims = core
        .signer
        .verify(token.expose(), TokenKind::Session, now)
        .or_else(|_| core.signer.verify(token.expose(), TokenKind::Boot, now))
        .map_err(|_| Close(close::UNAUTHORIZED, "token invalid"))?;
    let thread = core
        .store
        .thread(claims.thread_id)
        .await?
        .ok_or(Close(close::NOT_RUNNING, "no such thread"))?;
    if thread.user_id != claims.user_id {
        return Err(Close(close::UNAUTHORIZED, "token invalid"));
    }
    // The generation first: an old daemon must hear 4410 and stop, where
    // 4403 would have it retry.
    if claims.generation != thread.generation {
        return Err(Close(close::STALE_GENERATION, "stale generation"));
    }
    if !thread.state().admits_daemon() {
        return Err(Close(close::NOT_RUNNING, "thread not running"));
    }
    // Its thread is about to move to `deleting`.
    if core.store.account_deleting(thread.user_id).await? {
        return Err(Close(close::NOT_RUNNING, "account being deleted"));
    }
    match claims.kind {
        TokenKind::Boot => {
            // Spent by the welcome, once the restore plan is in hand.
            if !core
                .store
                .boot_token_unused(thread.id, claims.generation, claims.jti)
                .await?
            {
                return Err(Close(close::UNAUTHORIZED, "boot token used"));
            }
        }
        TokenKind::Session => match core
            .store
            .check_session(thread.id, claims.generation, claims.jti)
            .await?
        {
            SessionCheck::Valid => {}
            SessionCheck::Revoked => {
                // Two machines hold the thread's credentials.
                tracing::warn!(thread_id = %thread.id, "revoked session token presented");
                let bumped = core.store.bump_generation(thread.id, claims.generation).await?;
                core.hub.close_daemon(thread.id, close::STALE_GENERATION);
                if bumped {
                    let c = core.clone();
                    let (id, generation) = (thread.id, claims.generation + 1);
                    tokio::spawn(async move {
                        if let Err(e) = c.daemon_lost(id, generation).await {
                            tracing::warn!(thread_id = %id, error = %e, "re-drive after a revoked token failed");
                        }
                    });
                }
                return Err(Close(close::STALE_GENERATION, "token revoked"));
            }
        },
        TokenKind::Proxy | TokenKind::Git => return Err(Close(close::UNAUTHORIZED, "token invalid")),
    }
    Ok((claims, thread))
}

async fn run(core: Core, mut socket: WebSocket, token: Option<Secret>) {
    let (claims, thread) = match admit(&core, token).await {
        Ok(ok) => ok,
        Err(Close(code, reason)) => {
            tracing::info!(code, reason, "daemon connection refused");
            close_with(socket, code, reason).await;
            return;
        }
    };
    let hello = match tokio::time::timeout(core.tunables.hello_timeout, read_hello(&mut socket)).await {
        Ok(Ok(hello)) => hello,
        _ => {
            close_with(socket, close::PROTOCOL_VIOLATION, "no valid hello").await;
            return;
        }
    };
    if hello.protocol != PROTOCOL_VERSION {
        close_with(socket, close::PROTOCOL_VIOLATION, "unsupported protocol").await;
        return;
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let conn = next_id();
    let terminal_cmd = tx.clone();
    let mut session = Session {
        core: core.clone(),
        thread_id: thread.id,
        user_id: thread.user_id,
        generation: claims.generation,
        boot_jti: (claims.kind == TokenKind::Boot).then_some(claims.jti),
        boot_id: hello.boot_id,
        acked: 0,
        last_input_sent: hello.last_input_seq,
        told_model: None,
        unconfirmed_session: None,
        welcome_abort: false,
        events: Bucket::new(core.tunables.event_rate, core.tunables.rate_window),
        requests: Arc::new(Mutex::new(Bucket::new(
            core.tunables.request_rate,
            core.tunables.rate_window,
        ))),
        capsule_gate: Arc::new(tokio::sync::Mutex::new(())),
        delta_bytes: Bucket::new(core.tunables.delta_byte_rate, core.tunables.rate_window),
        last_seen_write: None,
        last_activity: None,
        last_mark: None,
        active: thread.state() == ThreadState::Active,
        hold: false,
        restoring: false,
        harness_running: false,
        pending: HashMap::new(),
        next_request: 0,
        conn,
        attaching: HashMap::new(),
        early: VecDeque::new(),
        early_bytes: 0,
    };
    if let Some(old) = core.hub.register_daemon(
        thread.id,
        DaemonLink {
            conn,
            generation: claims.generation,
            tx,
        },
    ) {
        let _ = old.tx.send(DaemonCmd::Close(close::REPLACED));
    }
    let terminal_input =
        core.terminals
            .daemon_connected(thread.id, thread.user_id, conn, claims.generation, terminal_cmd);
    tracing::info!(thread_id = %thread.id, generation = claims.generation, "daemon connected");
    if let Err(Close(code, reason)) = session.serve(socket, &hello, rx, terminal_input).await {
        tracing::info!(thread_id = %thread.id, code, reason, "daemon connection closed");
    }
    core.hub.unregister_daemon(thread.id, conn);
    core.terminals.daemon_gone(thread.id, conn);
    // The 120 seconds of a lost daemon count from now.
    if let Err(e) = core.store.sandbox_seen(thread.id, claims.generation).await {
        tracing::debug!(error = %e, "recording last seen failed");
    }
}

async fn read_hello(socket: &mut WebSocket) -> Result<Hello, Close> {
    loop {
        match socket.recv().await {
            Some(Ok(Message::Text(text))) => {
                return match serde_json::from_str::<DaemonToControl>(text.as_str()) {
                    Ok(DaemonToControl::Hello(hello)) => Ok(hello),
                    _ => Err(Close(close::PROTOCOL_VIOLATION, "expected hello")),
                };
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            _ => return Err(Close(close::PROTOCOL_VIOLATION, "expected hello")),
        }
    }
}

/// One accepted daemon connection.
struct Session {
    core: Core,
    thread_id: Uuid,
    user_id: Uuid,
    generation: i64,
    /// The boot token this connection came with, spent by the welcome.
    boot_jti: Option<Uuid>,
    boot_id: Uuid,
    /// The highest `n` taken for `boot_id`.
    acked: i64,
    /// The highest input `seq` sent on this connection.
    last_input_sent: i64,
    /// The model this connection last gave the daemon, in `welcome` or
    /// `config` (daemon-protocol.md, Model changes).
    told_model: Option<String>,
    /// The session token issued in `welcome`, until a `status` confirms it.
    unconfirmed_session: Option<Uuid>,
    /// `welcome` carried the pending abort.
    welcome_abort: bool,
    events: Bucket,
    requests: Arc<Mutex<Bucket>>,
    /// One capsule request at a time on this connection.
    capsule_gate: Arc<tokio::sync::Mutex<()>>,
    delta_bytes: Bucket,
    last_seen_write: Option<Instant>,
    last_activity: Option<chrono::DateTime<Utc>>,
    last_mark: Option<i64>,
    active: bool,
    /// Inputs are held back: the thread is pausing, or a restore is under
    /// way.
    hold: bool,
    /// The `welcome` carried a restore (or one is pending), and
    /// `restore.done` has not come.
    restoring: bool,
    /// The last `status` said the harness runs.
    harness_running: bool,
    /// Control-plane requests waiting for their `res`.
    pending: HashMap<u64, tokio::sync::oneshot::Sender<Response>>,
    next_request: u64,
    /// This connection, for the terminal relay.
    conn: ConnId,
    /// `term.open` requests waiting for their `res`: the relay's opening
    /// and who waits.
    attaching: HashMap<u64, (u64, TermOpenReply)>,
    /// Output for numbers with no route yet, held while an attach is being
    /// answered (at most `terminals::EARLY_OUTPUT_BYTES`).
    early: VecDeque<(u32, bytes::Bytes)>,
    early_bytes: usize,
}

type Sink = futures_util::stream::SplitSink<WebSocket, Message>;

async fn send(sink: &mut Sink, msg: &ControlToDaemon) -> Result<(), Close> {
    let text = serde_json::to_string(msg).map_err(|_| Close(1011, "encoding failed"))?;
    sink.send(Message::Text(text.into()))
        .await
        .map_err(|_| Close(1006, "send failed"))
}
