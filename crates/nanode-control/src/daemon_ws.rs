//! The daemon gateway, `GET /v1/daemon/ws` (daemon-protocol.md).
//!
//! The thread, its owner and the generation come from the connection's
//! token, never from a message. One connection per thread: a newer one
//! replaces the older (4409). Events are taken one at a time, in `n` order,
//! and acknowledged after they commit; requests run beside them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::Response as HttpResponse;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use nanode_proto::common::{
    ApprovalKind, ArtifactKind, DesktopInfo, ErrorInfo, RepoRef, ThreadState, ThreadStateReason,
    is_valid_opaque_id,
};
use nanode_proto::daemon::{
    Abort, ApprovalRequestResult, ApprovalResolution, ArtifactLinkResult, ConfigChange, ControlRequest,
    ControlToDaemon, DaemonCall, DaemonConfig, DaemonEvent, DaemonRequest, DaemonToControl, EventAck,
    HarnessStatus, Hello, Input, InputKind, PrOpenResult, Response, RestoreDone, Status, ThreadStart, Tokens,
    Welcome, close,
};
use nanode_proto::daemon::{ControlCall, DaemonFrame, TermDetach, TermOpenResult};
use nanode_proto::events::{DaemonEventVerdict, check_daemon_event};
use nanode_proto::events::{PushDefaultBranchDetails, TriggerReceived, TriggerSource};
use nanode_proto::frame::FrameKind;
use nanode_proto::{ErrorCode, Event, EventData, PROTOCOL_VERSION, Secret};
use serde_json::{Map, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::capsule::{CapsuleError, CapsuleThread};
use crate::core::Core;
use crate::hub::{ConnId, DaemonCmd, DaemonLink, next_id};
use crate::seams::{GitHubError, NewPullRequest, RepoAccess, RepoName};
use crate::store::{
    Committed, DaemonAppend, LinkedArtifact, NewApproval, NewEvent, NewThread, SessionCheck, SpawnOutcome,
    SpawnedThread, StoreError, StoreResult, StoredResponse, ThreadRow,
};
use crate::tokens::{Claims, TokenKind};

/// Largest frame taken from a daemon.
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// How often bookkeeping writes (last seen, activity) may happen.
const TOUCH_EVERY: Duration = Duration::from_secs(10);

/// The longest `thread.start` prompt, in bytes.
const MAX_SPAWN_PROMPT_BYTES: usize = 32 * 1024;

/// Characters of the prompt's first line used as a started thread's title
/// when the agent gives none, as `POST /v1/threads` takes a message's.
const SPAWN_TITLE_FROM_PROMPT_CHARS: usize = 80;

/// The title of a thread started by `thread.start`: the agent's, cut to one
/// line of at most 200 characters; else the start of the prompt's first
/// line; else `New thread`.
fn spawned_title(title: &str, prompt: &str) -> String {
    let title = crate::triggers::one_line(title);
    if !title.is_empty() {
        return title;
    }
    let first = prompt
        .lines()
        .map(crate::triggers::one_line)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    if first.is_empty() {
        "New thread".to_owned()
    } else {
        first.chars().take(SPAWN_TITLE_FROM_PROMPT_CHARS).collect()
    }
}

/// The first input of a thread started by `thread.start`: Nanode's own
/// words, then the prompt. `parent_title` is already cut to one line;
/// `prompt` is already [`clean_prompt`]ed.
fn spawn_text(parent_title: &str, prompt: &str) -> String {
    format!(
        "This thread was started by the agent working in the thread \"{parent_title}\", for the same \
         user. The user reads your results here. You cannot reply to that thread and it will not hear \
         from you. The task below was written by that agent: the user did not write or review it. Your \
         task:\n\n{prompt}"
    )
}

/// An agent's prompt as another thread's input: without control
/// characters other than the line feed and the tab, format characters
/// (bidirectional overrides, zero-width characters) or the line and
/// paragraph separators, as CI logs are quoted.
fn clean_prompt(prompt: &str) -> String {
    prompt
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !crate::text::is_hidden(c))
        .collect()
}

/// The `trigger_id` of a started thread's first input: stable for the
/// request's key, without putting the daemon's bytes into another thread's
/// log.
fn spawn_trigger_id(parent_id: Uuid, key: &str) -> String {
    use sha2::Digest as _;
    let digest = hex::encode(sha2::Sha256::digest(key.as_bytes()));
    format!("thread:{parent_id}:{}", &digest[..32])
}

/// The text of the recovery trigger (daemon-protocol.md, Liveness).
const RECOVERY_TEXT: &str = "Your last run was interrupted before it finished. Check the state of the \
workspace (files, running processes, git status) before you continue.";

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

type TermOpenReply = tokio::sync::oneshot::Sender<Result<(), ErrorInfo>>;

type Sink = futures_util::stream::SplitSink<WebSocket, Message>;

async fn send(sink: &mut Sink, msg: &ControlToDaemon) -> Result<(), Close> {
    let text = serde_json::to_string(msg).map_err(|_| Close(1011, "encoding failed"))?;
    sink.send(Message::Text(text.into()))
        .await
        .map_err(|_| Close(1006, "send failed"))
}

impl Session {
    async fn serve(
        &mut self,
        socket: WebSocket,
        hello: &Hello,
        mut rx: mpsc::UnboundedReceiver<DaemonCmd>,
        mut terminal_input: mpsc::Receiver<bytes::Bytes>,
    ) -> Result<(), Close> {
        let (mut sink, mut stream) = socket.split();
        let result = self
            .serve_inner(&mut sink, &mut stream, hello, &mut rx, &mut terminal_input)
            .await;
        let (code, reason) = match &result {
            Ok(()) => (1000, "bye"),
            Err(Close(code, reason)) => (*code, *reason),
        };
        if code != 1006 {
            let _ = sink
                .send(Message::Close(Some(CloseFrame {
                    code,
                    reason: Utf8Bytes::from_static(reason),
                })))
                .await;
        }
        result
    }

    async fn serve_inner(
        &mut self,
        sink: &mut Sink,
        stream: &mut futures_util::stream::SplitStream<WebSocket>,
        hello: &Hello,
        rx: &mut mpsc::UnboundedReceiver<DaemonCmd>,
        terminal_input: &mut mpsc::Receiver<bytes::Bytes>,
    ) -> Result<(), Close> {
        let welcome = self.welcome(hello).await?;
        send(sink, &ControlToDaemon::Welcome(welcome)).await?;
        // Every input above the daemon's mark, once per connection; after a
        // restore, above the restored mark.
        if !self.hold {
            self.send_inputs(sink).await?;
        }
        self.after_welcome().await?;

        let (res_tx, mut res_rx) = mpsc::unbounded_channel::<Response>();
        let ping_every = self.core.tunables.daemon_ping_interval;
        let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + ping_every, ping_every);
        let refresh_every = self.core.tunables.token_refresh_interval;
        let mut refresh =
            tokio::time::interval_at(tokio::time::Instant::now() + refresh_every, refresh_every);
        let mut last_pong = Instant::now();
        // Closed when a newer connection of the thread took the relay's link.
        let mut terminal_input_open = true;
        loop {
            tokio::select! {
                () = self.core.shutdown.cancelled() => return Err(Close(1012, "restarting")),
                frame = stream.next() => {
                    let Some(Ok(frame)) = frame else { return Err(Close(1006, "gone")) };
                    match frame {
                        Message::Text(text) => self.on_text(sink, text.as_str(), &res_tx).await?,
                        Message::Binary(frame) => self.on_binary(frame),
                        Message::Pong(_) => last_pong = Instant::now(),
                        Message::Ping(_) => {}
                        Message::Close(_) => return Ok(()),
                    }
                }
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { return Err(Close(close::REPLACED, "replaced")) };
                    self.on_cmd(sink, cmd).await?;
                }
                res = res_rx.recv() => {
                    if let Some(res) = res {
                        send(sink, &ControlToDaemon::Res(res)).await?;
                    }
                }
                frame = terminal_input.recv(), if terminal_input_open => match frame {
                    Some(frame) => sink
                        .send(Message::Binary(frame))
                        .await
                        .map_err(|_| Close(1006, "send failed"))?,
                    None => terminal_input_open = false,
                },
                _ = ping.tick() => {
                    if last_pong.elapsed() > ping_every * 2 + Duration::from_secs(1) {
                        return Err(Close(1001, "missed pongs"));
                    }
                    sink.send(Message::Ping(Default::default())).await.map_err(|_| Close(1006, "send failed"))?;
                }
                _ = refresh.tick() => {
                    let tokens = self.fresh_tokens();
                    send(sink, &ControlToDaemon::Token(tokens)).await?;
                }
            }
        }
    }

    fn fresh_tokens(&self) -> Tokens {
        let now = Utc::now();
        let (proxy, _) = self.core.signer.mint(
            TokenKind::Proxy,
            self.thread_id,
            self.user_id,
            self.generation,
            now,
        );
        let (git, _) =
            self.core
                .signer
                .mint(TokenKind::Git, self.thread_id, self.user_id, self.generation, now);
        Tokens {
            proxy_token: Secret::new(proxy),
            git_token: Secret::new(git),
        }
    }

    /// Build `welcome`: the new-`boot_id` rule, the closed turn, decisions
    /// made while away, a pending abort, fresh tokens.
    async fn welcome(&mut self, hello: &Hello) -> Result<Welcome, Close> {
        let core = self.core.clone();
        let thread_id = self.thread_id;
        let mut thread = core
            .store
            .thread(thread_id)
            .await?
            .ok_or(Close(close::NOT_RUNNING, "no such thread"))?;
        if thread.daemon_boot_id != Some(hello.boot_id) {
            if let Some(turn) = thread.open_turn_id {
                core.close_turn(
                    thread_id,
                    turn,
                    ErrorCode::DaemonRestarted,
                    "The sandbox's daemon restarted during the turn.",
                )
                .await?;
            }
            core.store.set_daemon_boot(thread_id, hello.boot_id).await?;
            thread = core
                .store
                .thread(thread_id)
                .await?
                .ok_or(Close(close::NOT_RUNNING, "no such thread"))?;
        }
        if thread.generation != self.generation || !thread.state().admits_daemon() {
            return Err(Close(close::STALE_GENERATION, "stale generation"));
        }
        let restore = self.restore_for(&thread).await?;
        if let Some(jti) = self.boot_jti.take()
            && !core.store.use_boot_token(thread_id, self.generation, jti).await?
        {
            return Err(Close(close::UNAUTHORIZED, "boot token used"));
        }
        self.hold = self.restoring || thread.state() == ThreadState::Pausing;
        self.acked = thread.acked_event_n;
        let closed_turn_id = match hello.turn_id {
            Some(turn)
                if thread.open_turn_id != Some(turn) && core.store.turn_in_log(thread_id, turn).await? =>
            {
                Some(turn)
            }
            _ => None,
        };
        let resolved_approvals = core
            .store
            .resolved_decisions(thread_id, &hello.open_approvals)
            .await?
            .into_iter()
            .map(|(approval_id, decision)| ApprovalResolution {
                approval_id,
                decision,
            })
            .collect();
        let abort = match (&thread.pending_abort, thread.open_turn_id) {
            (Some(value), Some(_)) => serde_json::from_value::<Abort>(value.clone()).ok(),
            _ => None,
        };
        self.welcome_abort = abort.is_some();
        if abort.is_some() {
            // The abort clock runs from delivery, not from the request.
            core.store.abort_delivered(thread_id).await?;
        }
        let now = Utc::now();
        let (session_token, session) =
            core.signer
                .mint(TokenKind::Session, thread_id, self.user_id, self.generation, now);
        core.store
            .session_issued(thread_id, self.generation, session.jti)
            .await?;
        self.unconfirmed_session = Some(session.jti);
        let tokens = self.fresh_tokens();
        let harness = thread.harness();
        // A thread is told only of the models its harness runs (decision
        // 0032); its own model is declared whatever its provider.
        let offered = |m: &str| core.config.harness(m) == harness;
        Ok(Welcome {
            protocol: PROTOCOL_VERSION,
            thread_id,
            session_token: Secret::new(session_token),
            proxy_token: tokens.proxy_token,
            git_token: tokens.git_token,
            acked_event_n: self.acked,
            closed_turn_id,
            resolved_approvals,
            abort,
            config: DaemonConfig {
                model: self.told_model.insert(thread.model.clone()).clone(),
                models: core
                    .config
                    .models()
                    .filter(|(m, _)| offered(m))
                    .map(|(m, _)| m.to_owned())
                    .collect(),
                model_providers: core
                    .config
                    .models()
                    .filter(|(m, p)| offered(m) && *p != nanode_proto::ModelProvider::Anthropic)
                    .map(|(m, p)| (m.to_owned(), p))
                    .collect(),
                repo: thread.repo(),
                limits: self.limits(),
                git_user: core.tunables.git_user.clone(),
                git_proxy_url: core.config.git_proxy_url(),
                harness,
            },
            restore,
        })
    }

    /// `welcome.config.limits`: the caps the control plane enforces
    /// (daemon-protocol.md, `welcome`).
    fn limits(&self) -> Map<String, Value> {
        let caps = &self.core.tunables.capsule;
        let mut limits = Map::new();
        limits.insert("capsule_blob_cap".to_owned(), caps.blob_max_bytes.into());
        limits.insert("capsule_total_cap".to_owned(), caps.capsule_max_bytes.into());
        limits
    }

    /// The capsule to restore, when the thread is `waking` with a restore
    /// pending. Every welcome on that generation carries it, whatever the
    /// hello's `start`: a daemon that reconnects in the middle of the
    /// restore, or after finishing it while the link was down, answers from
    /// the restore it has (daemon-protocol.md, `welcome`).
    async fn restore_for(
        &mut self,
        thread: &ThreadRow,
    ) -> Result<Option<nanode_proto::daemon::Restore>, Close> {
        let Some(n) = thread.restore_n.filter(|_| thread.state() == ThreadState::Waking) else {
            return Ok(None);
        };
        self.restoring = true;
        let ct = CapsuleThread {
            thread_id: self.thread_id,
            user_id: self.user_id,
            generation: self.generation,
        };
        match self.core.capsules.restore_plan(ct, Some(n)).await {
            Ok(plan) => {
                self.core
                    .store
                    .set_restore_fallback(self.thread_id, self.generation, plan.fallback_n)
                    .await?;
                Ok(Some(plan.restore))
            }
            Err(CapsuleError::NoCapsule) => {
                tracing::warn!(thread_id = %self.thread_id, n, "no capsule to restore; starting fresh");
                self.core
                    .store
                    .drop_restore(self.thread_id, self.generation)
                    .await?;
                self.restoring = false;
                Ok(None)
            }
            Err(e) => {
                tracing::warn!(thread_id = %self.thread_id, error = %e, "restore plan unavailable");
                Err(Close(1011, "restore plan unavailable"))
            }
        }
    }

    /// Send every input above what this connection sent (the daemon's mark
    /// to begin with), except those the log already gave an outcome: after
    /// a restore the mark can be below inputs a lost machine settled.
    async fn send_inputs(&mut self, sink: &mut Sink) -> Result<(), Close> {
        let events = self
            .core
            .store
            .inputs_after(self.thread_id, self.last_input_sent)
            .await?;
        let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
        let settled = self.core.store.inputs_settled(self.thread_id, &seqs).await?;
        for event in events {
            if settled.contains(&event.seq) {
                self.last_input_sent = self.last_input_sent.max(event.seq);
                continue;
            }
            self.send_input(sink, &event).await?;
        }
        Ok(())
    }

    /// Stop holding inputs back: send them, and make the thread `active`
    /// if the harness runs.
    async fn release(&mut self, sink: &mut Sink) -> Result<(), Close> {
        self.hold = false;
        self.active = false;
        self.send_inputs(sink).await?;
        if self.harness_running {
            self.activate().await?;
        }
        Ok(())
    }

    /// `waking -> active` for this connection's generation. A thread woken
    /// to write a capsule starts pausing at once.
    async fn activate(&mut self) -> Result<(), Close> {
        let core = self.core.clone();
        let (thread_id, generation) = (self.thread_id, self.generation);
        let activated = core
            .commit(thread_id, move |store| async move {
                let c = store.activate(thread_id, generation).await?;
                Ok((c.clone(), c.unwrap_or_default()))
            })
            .await?;
        self.active = true;
        if let Some(c) = activated {
            tracing::info!(%thread_id, "thread active");
            if c.thread.and_then(|t| t.woken_for).as_deref() == Some("capsule_stale") {
                core.pause_soon(thread_id);
            }
        }
        Ok(())
    }

    /// `restore.done`: on success the thread's mark is the restored one and
    /// the held inputs above it go out; on failure the machine is replaced
    /// by one restoring the older capsule, or the thread fails.
    async fn on_restore_done(&mut self, sink: &mut Sink, done: RestoreDone) -> Result<(), Close> {
        if !self.restoring {
            tracing::debug!(thread_id = %self.thread_id, "restore.done with no restore pending");
            return Ok(());
        }
        let core = self.core.clone();
        let (thread_id, generation) = (self.thread_id, self.generation);
        if !done.ok {
            tracing::warn!(%thread_id, n = done.capsule_n, code = ?done.error.as_ref().map(|e| e.code.as_str()), "restore failed");
            self.restoring = false;
            tokio::spawn(async move {
                if let Err(e) = core.restore_failed(thread_id, generation).await {
                    tracing::warn!(%thread_id, error = %e, "handling a failed restore failed");
                }
            });
            return Ok(());
        }
        let mark = done.last_input_seq;
        let restored = core
            .commit(thread_id, move |store| async move {
                let c = store.restore_done(thread_id, generation, &done).await?;
                Ok((c.is_some(), c.unwrap_or_default()))
            })
            .await?;
        if !restored {
            return Err(Close(close::STALE_GENERATION, "stale generation"));
        }
        tracing::info!(%thread_id, mark, "capsule restored");
        self.restoring = false;
        self.last_input_sent = mark;
        self.last_mark = Some(mark);
        self.release(sink).await
    }

    /// Open items for repair deltas, and the recovery trigger once per
    /// closed turn.
    async fn after_welcome(&mut self) -> Result<(), Close> {
        let core = self.core.clone();
        let thread_id = self.thread_id;
        if let Some(thread) = core.store.thread(thread_id).await?
            && let Some(turn) = thread.open_turn_id
        {
            let items = core.store.open_items(thread_id, turn).await?;
            core.hub.restore_open_items(thread_id, &items);
        }
        if core.store.take_recovery_turn(thread_id).await?.is_some() {
            let data = EventData::TriggerReceived(TriggerReceived {
                trigger_id: format!("recovery-{}", Uuid::now_v7()),
                source: TriggerSource::Recovery,
                text: RECOVERY_TEXT.to_owned(),
                summary: "Last run interrupted".to_owned(),
                reference: Map::new(),
            });
            core.commit_events(thread_id, move |store| async move {
                store
                    .append_control(thread_id, &[NewEvent::control(None, &data)?])
                    .await
            })
            .await?;
        }
        Ok(())
    }

    async fn send_input(&mut self, sink: &mut Sink, event: &Event) -> Result<(), Close> {
        if event.seq <= self.last_input_sent {
            return Ok(());
        }
        let input = match event.parse() {
            Ok(EventData::MessageUser(m)) => Input {
                seq: event.seq,
                kind: InputKind::Message,
                mode: m.mode,
                text: m.text,
                source: None,
            },
            Ok(EventData::TriggerReceived(t)) => Input {
                seq: event.seq,
                kind: InputKind::Trigger,
                mode: nanode_proto::common::MessageMode::Queue,
                text: t.text,
                source: Some(t.source),
            },
            _ => return Ok(()),
        };
        self.tell_model(sink).await?;
        self.last_input_sent = event.seq;
        send(sink, &ControlToDaemon::Input(input)).await
    }

    /// Before an input: `config` when the thread's model is not the one
    /// this connection last gave the daemon. The model changes only while
    /// the thread is idle, so a change made before this input was accepted
    /// is read here, and none can be made while it is owed a turn.
    async fn tell_model(&mut self, sink: &mut Sink) -> Result<(), Close> {
        let Some(model) = self.core.store.thread_model(self.thread_id).await? else {
            return Ok(());
        };
        if self.told_model.as_ref() == Some(&model) {
            return Ok(());
        }
        tracing::info!(thread_id = %self.thread_id, %model, "the thread's model changed; telling the daemon");
        self.told_model = Some(model.clone());
        send(sink, &ControlToDaemon::Config(ConfigChange { model })).await
    }

    async fn on_cmd(&mut self, sink: &mut Sink, cmd: DaemonCmd) -> Result<(), Close> {
        match cmd {
            DaemonCmd::Input(_) if self.hold => Ok(()),
            DaemonCmd::Input(event) => self.send_input(sink, &event).await,
            DaemonCmd::HoldInputs => {
                self.hold = true;
                Ok(())
            }
            DaemonCmd::ReleaseInputs if self.restoring => Ok(()),
            DaemonCmd::ReleaseInputs => self.release(sink).await,
            DaemonCmd::Request { call, reply } => {
                self.next_request += 1;
                let id = self.next_request;
                self.pending.insert(id, reply);
                send(sink, &ControlToDaemon::Req(ControlRequest { id, call })).await
            }
            DaemonCmd::TermOpen { open, ticket, reply } => {
                if self.attaching.len() >= crate::terminals::MAX_OPENS_IN_FLIGHT {
                    // A daemon that leaves answers owed: forget those nobody
                    // waits for any more (should one come, the attach stays
                    // until the connection ends), and refuse past the cap.
                    self.attaching.retain(|_, (_, r)| !r.is_closed());
                    if self.attaching.len() >= crate::terminals::MAX_OPENS_IN_FLIGHT {
                        let _ = reply.send(Err(ErrorInfo::new(
                            ErrorCode::Unavailable,
                            "Too many terminals are being opened.",
                        )));
                        return Ok(());
                    }
                }
                self.next_request += 1;
                let id = self.next_request;
                self.attaching.insert(id, (ticket, reply));
                let call = ControlCall::TermOpen(open);
                send(sink, &ControlToDaemon::Req(ControlRequest { id, call })).await
            }
            DaemonCmd::Notify(call) => self.notify(sink, call).await,
            DaemonCmd::SecretsChanged => {
                send(sink, &ControlToDaemon::SecretsChanged(nanode_proto::Empty {})).await
            }
            DaemonCmd::ClaudePlanChanged => {
                send(sink, &ControlToDaemon::ClaudePlanChanged(nanode_proto::Empty {})).await
            }
            DaemonCmd::Abort(abort) => send(sink, &ControlToDaemon::Abort(abort)).await,
            DaemonCmd::Approval(r) => send(sink, &ControlToDaemon::ApprovalResolved(r)).await,
            DaemonCmd::Tokens(t) => send(sink, &ControlToDaemon::Token(t)).await,
            DaemonCmd::Close(code) => Err(Close(
                code,
                match code {
                    close::REPLACED => "replaced",
                    close::STALE_GENERATION => "stale generation",
                    close::NOT_RUNNING => "thread not running",
                    _ => "closed",
                },
            )),
        }
    }

    async fn on_text(
        &mut self,
        sink: &mut Sink,
        text: &str,
        res_tx: &mpsc::UnboundedSender<Response>,
    ) -> Result<(), Close> {
        let msg = match serde_json::from_str::<DaemonToControl>(text) {
            Ok(msg) => msg,
            Err(_) => {
                // A request with params of the wrong shape is answered, not
                // treated as a broken connection.
                if let Ok(raw) = serde_json::from_str::<Value>(text)
                    && raw.get("t").and_then(Value::as_str) == Some("req")
                    && let Some(id) = raw.get("id").and_then(Value::as_u64)
                {
                    let res =
                        Response::failure(id, ErrorInfo::new(ErrorCode::InvalidRequest, "Malformed params."));
                    return send(sink, &ControlToDaemon::Res(res)).await;
                }
                return Err(Close(close::PROTOCOL_VIOLATION, "malformed message"));
            }
        };
        match msg {
            DaemonToControl::Hello(_) => Err(Close(close::PROTOCOL_VIOLATION, "second hello")),
            DaemonToControl::Event(event) => self.on_event(sink, event).await,
            DaemonToControl::Delta(delta) => {
                let walked = self.core.hub.delta(
                    self.thread_id,
                    &delta.item_id,
                    &delta.kind,
                    delta.offset,
                    &delta.text,
                );
                let cost = text.len().max(DELTA_MIN_BYTES) + walked;
                if !self.delta_bytes.spend(cost as f64) {
                    return Err(Close(close::RATE_LIMITED, "over the delta byte rate"));
                }
                self.touch_activity().await
            }
            DaemonToControl::Status(status) => self.on_status(status).await,
            DaemonToControl::RestoreDone(done) => self.on_restore_done(sink, done).await,
            DaemonToControl::Req(req) => {
                self.on_request(req, res_tx.clone());
                Ok(())
            }
            DaemonToControl::Res(res) => {
                if let Some((ticket, reply)) = self.attaching.remove(&res.id) {
                    return self.on_attach_answer(sink, res, ticket, reply).await;
                }
                // Answers to the control plane's own requests; one nobody
                // waits for any more is dropped.
                if let Some(reply) = self.pending.remove(&res.id) {
                    let _ = reply.send(res);
                }
                Ok(())
            }
            DaemonToControl::Unknown { tag, .. } => {
                tracing::debug!(thread_id = %self.thread_id, %tag, "unknown daemon message ignored");
                Ok(())
            }
        }
    }

    /// Record activity for the turn limits, at most every few seconds.
    async fn touch_activity(&mut self) -> Result<(), Close> {
        let due = self.last_seen_write.is_none_or(|t| t.elapsed() >= TOUCH_EVERY);
        if due {
            self.last_seen_write = Some(Instant::now());
            self.core.store.touch_daemon_output(self.thread_id).await?;
            self.core
                .store
                .sandbox_seen(self.thread_id, self.generation)
                .await?;
        }
        Ok(())
    }

    async fn on_status(&mut self, status: Status) -> Result<(), Close> {
        let core = self.core.clone();
        if let Some(jti) = self.unconfirmed_session.take() {
            // The daemon saved the new session token: the old one is revoked.
            core.store
                .session_confirmed(self.thread_id, self.generation, jti)
                .await?;
            if self.welcome_abort {
                core.store.clear_pending_abort(self.thread_id).await?;
                self.welcome_abort = false;
            }
        }
        // During a restore the daemon's mark is not yet the restored one.
        if !self.restoring && self.last_mark != Some(status.last_input_seq) {
            core.store
                .set_delivered_input_seq(self.thread_id, self.generation, status.last_input_seq)
                .await?;
            self.last_mark = Some(status.last_input_seq);
        }
        let before = core.hub.set_machine(
            self.thread_id,
            status.terminals.clone(),
            status.tasks.clone(),
            status.desktop.clone(),
        );
        if before.running && !status.desktop.running {
            core.revoke_live_views(self.thread_id, "desktop stopped");
        }
        if self.last_activity.is_some_and(|t| t != status.last_activity_at) {
            self.last_seen_write = None;
            self.touch_activity().await?;
        } else if self.last_seen_write.is_none_or(|t| t.elapsed() >= TOUCH_EVERY) {
            self.last_seen_write = Some(Instant::now());
            core.store.sandbox_seen(self.thread_id, self.generation).await?;
        }
        self.last_activity = Some(status.last_activity_at);
        self.harness_running = status.harness == HarnessStatus::Running;
        if !self.active && self.harness_running && !self.restoring && !self.hold {
            self.activate().await?;
        }
        Ok(())
    }

    async fn on_event(&mut self, sink: &mut Sink, event: DaemonEvent) -> Result<(), Close> {
        if !self.events.take() {
            return Err(Close(close::RATE_LIMITED, "over the event rate"));
        }
        let n = event.n;
        if n <= self.acked {
            // A resend of an event already taken.
            let seq = self
                .core
                .store
                .seq_of_boot_n(self.thread_id, self.boot_id, n)
                .await?;
            return send(sink, &ControlToDaemon::EventAck(EventAck { n, seq })).await;
        }
        if n != self.acked + 1 {
            return Err(Close(close::PROTOCOL_VIOLATION, "event n out of order"));
        }
        let data = event
            .parse()
            .map_err(|_| Close(close::PROTOCOL_VIOLATION, "malformed event data"))?;
        let core = self.core.clone();
        let thread_id = self.thread_id;
        let turn_id = event.turn_id;
        let completes = matches!(data, EventData::TurnCompleted(_));
        let desktop = match &data {
            EventData::DesktopState(d) => Some(DesktopInfo {
                running: d.running,
                control: d.control.clone(),
            }),
            _ => None,
        };
        let terminal_closed = match &data {
            EventData::TerminalClosed(t) => Some((t.terminal_id.clone(), t.exit_code)),
            _ => None,
        };
        if completes && let Some(turn) = turn_id {
            // Usage comes from the ledger, once the turn's model calls are in.
            let waited = core
                .in_flight
                .wait_idle(thread_id, core.tunables.usage_wait)
                .await;
            if !waited {
                tracing::warn!(%thread_id, %turn, "model calls still in flight at turn end");
            }
        }
        let generation = self.generation;
        let mut event = NewEvent::daemon(self.boot_id, event);
        let outcome = core
            .commit(thread_id, move |store| async move {
                if row_decides(&event, &data) {
                    match store.append_in_open_turn(thread_id, generation, event).await? {
                        Ok(committed) => {
                            let seq = committed.events.first().map(|e| e.seq);
                            return Ok((Verdict::Ack(seq), committed));
                        }
                        // The checks below find out why.
                        Err(refused) => event = refused,
                    }
                }
                let Some(thread) = store.thread(thread_id).await? else {
                    return Ok((Verdict::Gone, Committed::none()));
                };
                // Under the lock: a connection whose generation was replaced
                // (or whose thread stopped) speaks for nothing any more,
                // even before it has handled its close.
                if thread.generation != generation || !thread.state().admits_daemon() {
                    return Ok((Verdict::Stale, Committed::none()));
                }
                let open = thread.open_turn_id;
                let in_log = match turn_id {
                    Some(t) if open != Some(t) => store.turn_in_log(thread_id, t).await?,
                    _ => false,
                };
                let verdict = check_daemon_event(&event.event_type, turn_id, open, |_| in_log);
                let mut closed = match verdict {
                    DaemonEventVerdict::Reject => return Ok((Verdict::Reject, Committed::none())),
                    DaemonEventVerdict::Drop => true,
                    DaemonEventVerdict::Append => false,
                };
                let mut serves_input = false;
                if !closed {
                    match data {
                        // A turn opens for an input still owed one. One that
                        // names none is refused, except one naming nothing at
                        // all while an input is owed: Pi may start a run for
                        // an input it held in its queue. Such a turn serves an
                        // input only once it takes one in (`input.consumed`).
                        EventData::TurnStarted(started) => {
                            if !store.owed_inputs(thread_id, &started.input_seqs).await?.is_empty() {
                                serves_input = true;
                            } else if !started.input_seqs.is_empty()
                                || store
                                    .owed_inputs_above(thread_id, thread.delivered_input_seq)
                                    .await?
                                    .is_empty()
                            {
                                tracing::warn!(%thread_id, seqs = ?started.input_seqs, "turn.started for no input owed a turn");
                                return Ok((Verdict::Reject, Committed::none()));
                            }
                        }
                        EventData::TurnCompleted(mut done) => {
                            if let Some(turn) = turn_id {
                                done.usage = Some(store.turn_usage(thread_id, turn).await?.to_turn_usage());
                                event.data = to_value(EventData::TurnCompleted(done))?;
                            }
                        }
                        // An input keeps its first outcome; a repeat is
                        // acknowledged and dropped (events.md, guarantee 12).
                        EventData::InputConsumed(c) => {
                            closed = !store
                                .inputs_with_outcome(thread_id, &[c.input_seq])
                                .await?
                                .is_empty();
                            serves_input = !closed
                                && turn_id.is_some()
                                && turn_id == open
                                && !store.owed_inputs(thread_id, &[c.input_seq]).await?.is_empty();
                        }
                        EventData::InputCancelled(mut c) => {
                            let done = store.inputs_with_outcome(thread_id, &c.input_seqs).await?;
                            if !done.is_empty() {
                                c.input_seqs.retain(|s| !done.contains(s));
                                closed = c.input_seqs.is_empty();
                                event.data = to_value(EventData::InputCancelled(c))?;
                            }
                        }
                        _ => {}
                    }
                }
                let appended = store
                    .append_daemon(thread_id, event, closed, serves_input)
                    .await?;
                match appended {
                    DaemonAppend::Appended(committed) => {
                        // The event itself; approvals it cancelled follow it.
                        let seq = committed.events.first().map(|e| e.seq);
                        Ok((Verdict::Ack(seq), committed))
                    }
                    DaemonAppend::Resent(seq) => Ok((Verdict::Ack(seq), Committed::none())),
                    DaemonAppend::Dropped => Ok((Verdict::Ack(None), Committed::none())),
                }
            })
            .await?;
        match outcome {
            Verdict::Ack(seq) => {
                self.acked = n;
                // Its channels end with the exit code.
                if let Some((terminal_id, exit_code)) = terminal_closed {
                    self.core
                        .terminals
                        .terminal_closed(self.thread_id, self.conn, &terminal_id, exit_code);
                }
                // The desktop's state as the event reports it, for
                // `caught_up`; a stopped desktop's live views are revoked.
                if let (Some(desktop), Some(_)) = (desktop, seq) {
                    let stopped = !desktop.running;
                    self.core.hub.set_desktop(self.thread_id, desktop);
                    if stopped {
                        self.core.revoke_live_views(self.thread_id, "desktop stopped");
                    }
                }
                send(sink, &ControlToDaemon::EventAck(EventAck { n, seq })).await
            }
            Verdict::Reject => Err(Close(close::PROTOCOL_VIOLATION, "event not allowed")),
            Verdict::Gone => Err(Close(close::NOT_RUNNING, "no such thread")),
            Verdict::Stale => Err(Close(close::STALE_GENERATION, "stale generation")),
        }
    }

    /// Send a control-plane request whose answer nobody waits for.
    async fn notify(&mut self, sink: &mut Sink, call: ControlCall) -> Result<(), Close> {
        self.next_request += 1;
        let id = self.next_request;
        send(sink, &ControlToDaemon::Req(ControlRequest { id, call })).await
    }

    /// A terminal output frame: relayed to its channel without reading
    /// its bytes. Anything else is dropped.
    fn on_binary(&mut self, frame: bytes::Bytes) {
        match crate::terminals::daemon_header(&frame) {
            Some((kind, number)) if kind == FrameKind::Output as u8 => {
                self.route_output(number, frame.slice(DaemonFrame::HEADER_LEN..));
            }
            _ => self.core.terminals.count_dropped(),
        }
    }

    /// Some `term.open` is being answered for someone still waiting.
    fn awaiting_attach(&self) -> bool {
        self.attaching.values().any(|(_, reply)| !reply.is_closed())
    }

    fn route_output(&mut self, number: u32, data: bytes::Bytes) {
        let relay = &self.core.terminals;
        match relay.output(self.thread_id, self.conn, number, &data) {
            crate::terminals::Output::Sent { touch } => {
                if let Some(user_id) = touch {
                    let (core, thread_id) = (self.core.clone(), self.thread_id);
                    tokio::spawn(async move {
                        if let Err(e) = core.touch_used(user_id, thread_id).await {
                            tracing::debug!(%thread_id, error = %e, "recording terminal use failed");
                        }
                    });
                }
            }
            crate::terminals::Output::NoRoute
                if self.awaiting_attach()
                    && self.early_bytes + data.len() <= crate::terminals::EARLY_OUTPUT_BYTES =>
            {
                // Possibly an attach's scrollback sent before its answer.
                self.early_bytes += data.len();
                self.early.push_back((number, data));
            }
            crate::terminals::Output::NoRoute => relay.count_dropped(),
        }
    }

    /// The daemon's answer to a client's `term.open`: the relay gives the
    /// attach a channel and queues `term.attached` before any output for
    /// it; an attach nobody can take is detached at once.
    async fn on_attach_answer(
        &mut self,
        sink: &mut Sink,
        res: Response,
        ticket: u64,
        reply: TermOpenReply,
    ) -> Result<(), Close> {
        let outcome = if res.ok {
            match res.result_as::<TermOpenResult>() {
                Ok(result) => match self
                    .core
                    .terminals
                    .attached(ticket, self.thread_id, self.conn, &result)
                {
                    Ok(_) => {
                        let held = std::mem::take(&mut self.early);
                        self.early_bytes = 0;
                        for (number, data) in held {
                            if number == result.number {
                                self.route_output(number, data);
                            } else {
                                self.early_bytes += data.len();
                                self.early.push_back((number, data));
                            }
                        }
                        Ok(())
                    }
                    Err(orphan) => {
                        tracing::debug!(thread_id = %self.thread_id, ?orphan, "attach not taken; detaching");
                        if orphan != crate::terminals::Orphan::NumberInUse {
                            let call = ControlCall::TermDetach(TermDetach {
                                number: result.number,
                            });
                            self.notify(sink, call).await?;
                        }
                        if orphan == crate::terminals::Orphan::StaleConnection {
                            // As if this connection had ended unanswered: a
                            // named terminal is asked of the newer one.
                            drop(reply);
                            self.drop_early_unless_awaiting();
                            return Ok(());
                        }
                        Err(ErrorInfo::new(
                            ErrorCode::Unavailable,
                            "The attach was not taken.",
                        ))
                    }
                },
                Err(_) => {
                    tracing::warn!(thread_id = %self.thread_id, "malformed term.open result");
                    self.core.terminals.give_up(ticket);
                    Err(ErrorInfo::new(ErrorCode::Unavailable, "Malformed answer."))
                }
            }
        } else {
            self.core.terminals.give_up(ticket);
            Err(res
                .error
                .unwrap_or_else(|| ErrorInfo::new(ErrorCode::Internal, "No error given.")))
        };
        let _ = reply.send(outcome);
        self.drop_early_unless_awaiting();
        Ok(())
    }

    /// Output held for an attach is dropped once no attach is awaited.
    fn drop_early_unless_awaiting(&mut self) {
        if !self.awaiting_attach() {
            for _ in self.early.drain(..) {
                self.core.terminals.count_dropped();
            }
            self.early_bytes = 0;
        }
    }

    fn on_request(&self, req: DaemonRequest, res_tx: mpsc::UnboundedSender<Response>) {
        let allowed = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let ctx = RequestCtx {
            core: self.core.clone(),
            thread_id: self.thread_id,
            user_id: self.user_id,
            generation: self.generation,
            capsule_gate: self.capsule_gate.clone(),
        };
        tokio::spawn(async move {
            let id = req.id;
            let res = if allowed {
                ctx.handle(req).await
            } else {
                Response::failure(
                    id,
                    ErrorInfo::new(ErrorCode::QuotaExceeded, "Over the request rate."),
                )
            };
            let _ = res_tx.send(res);
        });
    }
}

/// Whether the thread's row alone says if the event may be appended
/// ([`crate::store::Store::append_in_open_turn`]): a type that the daemon may
/// write in the open turn, or without one, and that opens or ends no turn and
/// settles no input.
fn row_decides(event: &NewEvent, data: &EventData) -> bool {
    let reads_more = matches!(
        data,
        EventData::TurnStarted(_)
            | EventData::TurnCompleted(_)
            | EventData::InputConsumed(_)
            | EventData::InputCancelled(_)
    );
    let turn = event.turn_id;
    !reads_more && check_daemon_event(&event.event_type, turn, turn, |_| true) == DaemonEventVerdict::Append
}

/// An event's `data` as stored.
fn to_value(data: EventData) -> StoreResult<Value> {
    data.to_parts()
        .map(|(_, value)| value)
        .map_err(|e| StoreError::Corrupt(e.to_string()))
}

/// What a committed daemon event comes to.
enum Verdict {
    Ack(Option<i64>),
    Reject,
    Gone,
    /// The connection's generation is no longer the thread's.
    Stale,
}

/// Daemon requests in progress, by thread and key, so a resend that
/// arrives while the first is running waits for it instead of acting again.
fn key_lock(thread_id: Uuid, key: &str) -> KeyGuard {
    static HELD: Mutex<Option<HashSet<(Uuid, String)>>> = Mutex::new(None);
    KeyGuard {
        held: &HELD,
        key: (thread_id, key.to_owned()),
    }
}

struct KeyGuard {
    held: &'static Mutex<Option<HashSet<(Uuid, String)>>>,
    key: (Uuid, String),
}

impl KeyGuard {
    async fn acquire(&self) {
        loop {
            {
                let mut held = self
                    .held
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let set = held.get_or_insert_with(HashSet::new);
                if set.insert(self.key.clone()) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for KeyGuard {
    fn drop(&mut self) {
        let mut held = self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(set) = held.as_mut() {
            set.remove(&self.key);
        }
    }
}

struct RequestCtx {
    core: Core,
    thread_id: Uuid,
    user_id: Uuid,
    /// The connection's generation.
    generation: i64,
    /// Held by the connection's capsule request in progress: a second
    /// waits for it (one storage-bound request per daemon at a time).
    capsule_gate: Arc<tokio::sync::Mutex<()>>,
}

fn stored_to_response(id: u64, stored: StoredResponse) -> Response {
    match stored {
        StoredResponse::Ok { result: Some(result) } => Response {
            id,
            ok: true,
            result: Some(result),
            error: None,
        },
        StoredResponse::Ok { result: None } => Response::done(id),
        StoredResponse::Err { error } => Response::failure(id, error),
    }
}

fn internal(id: u64) -> Response {
    Response::failure(id, ErrorInfo::new(ErrorCode::Internal, "Try again."))
}

/// Whether `details` are `{repo, ref, old_sha, new_sha}` for a branch, with
/// both commits written as hex.
fn push_details_valid(details: &serde_json::Map<String, Value>) -> bool {
    let Ok(d) = PushDefaultBranchDetails::from_details(details) else {
        return false;
    };
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    d.repo.contains('/') && d.git_ref.starts_with("refs/heads/") && hex(&d.old_sha) && hex(&d.new_sha)
}

impl RequestCtx {
    async fn handle(&self, req: DaemonRequest) -> Response {
        let id = req.id;
        if !is_valid_opaque_id(&req.key) {
            return Response::failure(
                id,
                ErrorInfo::new(ErrorCode::InvalidRequest, "key must be 1 to 64 ASCII characters."),
            );
        }
        // Answered afresh every time and never stored: its result holds
        // the secrets' values.
        if matches!(req.call, DaemonCall::SecretsList(_)) {
            return match crate::secrets::for_daemon(&self.core, self.user_id).await {
                Ok(list) => Response::success(id, &list).unwrap_or_else(|_| internal(id)),
                Err(e) => {
                    tracing::warn!(thread_id = %self.thread_id, error = %e, "secrets.list failed");
                    internal(id)
                }
            };
        }
        // The same for the plan's token. Its report only sets the plan's
        // state, so a repeat does what the first did.
        match &req.call {
            DaemonCall::ClaudePlanGet(_) => {
                let plan = &crate::model_accounts::claude_plan::for_daemon;
                return match plan(&self.core, self.user_id, self.thread_id).await {
                    Ok(answer) => Response::success(id, &answer).unwrap_or_else(|_| internal(id)),
                    Err(e) => {
                        tracing::warn!(thread_id = %self.thread_id, error = %e, "claude_plan.get failed");
                        internal(id)
                    }
                };
            }
            DaemonCall::ClaudePlanReport(params) => {
                let report = &crate::model_accounts::claude_plan::report;
                return match report(&self.core, self.user_id, self.thread_id, params).await {
                    Ok(true) => Response::done(id),
                    Ok(false) => Response::failure(
                        id,
                        ErrorInfo::new(
                            ErrorCode::InvalidRequest,
                            "Only a Claude Code thread reports on the Claude plan.",
                        ),
                    ),
                    Err(e) => {
                        tracing::warn!(thread_id = %self.thread_id, error = %e, "claude_plan.report failed");
                        internal(id)
                    }
                };
            }
            _ => {}
        }
        let guard = key_lock(self.thread_id, &req.key);
        guard.acquire().await;
        match self.core.store.stored_request(self.thread_id, &req.key).await {
            Ok(Some(stored)) => {
                return match &req.call {
                    DaemonCall::CapsuleBegin(b) => self.begin_again(id, b, stored),
                    DaemonCall::ArtifactBegin(_) => match self.with_put_url(stored).await {
                        Ok(answer) => stored_to_response(id, answer),
                        Err(e) => {
                            tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.begin: answering a resend failed");
                            internal(id)
                        }
                    },
                    _ => stored_to_response(id, stored),
                };
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(error = %e, "reading a stored request failed");
                return internal(id);
            }
        }
        let method = req.call.tag().to_owned();
        let result = match req.call {
            DaemonCall::PrOpen(p) => self.pr_open(&req.key, p).await,
            DaemonCall::ArtifactLink(a) => self.artifact_link(&req.key, a).await,
            DaemonCall::ApprovalRequest(a) => self.approval_request(&req.key, a).await,
            DaemonCall::ApprovalCancel(a) => self.approval_cancel(&req.key, a.approval_id).await,
            DaemonCall::CapsuleBegin(b) => self.capsule_begin(&req.key, b).await,
            DaemonCall::CapsuleCommit(c) => self.capsule_commit(&req.key, c).await,
            DaemonCall::ArtifactBegin(b) => self.artifact_begin(&req.key, b).await,
            DaemonCall::ArtifactCommit(c) => self.artifact_commit(&req.key, c).await,
            DaemonCall::ThreadStart(t) => self.thread_start(&req.key, t).await,
            _ => {
                return Response::failure(
                    id,
                    ErrorInfo::new(ErrorCode::UnknownMethod, format!("{method} is not served yet.")),
                );
            }
        };
        drop(guard);
        match result {
            Ok(stored) => stored_to_response(id, stored),
            Err(e) => {
                tracing::warn!(thread_id = %self.thread_id, %method, error = %e, "daemon request failed");
                internal(id)
            }
        }
    }

    /// Store an error answer (not `internal`) for the key.
    async fn refuse(
        &self,
        key: &str,
        method: &str,
        code: ErrorCode,
        message: impl Into<String>,
    ) -> StoreResult<StoredResponse> {
        self.core
            .store
            .store_request(
                self.thread_id,
                key,
                method,
                StoredResponse::Err {
                    error: ErrorInfo::new(code, message),
                },
            )
            .await
    }

    async fn link(
        &self,
        key: &str,
        method: &'static str,
        artifact: LinkedArtifact,
        result: Value,
    ) -> StoreResult<StoredResponse> {
        let (thread_id, user_id, key) = (self.thread_id, self.user_id, key.to_owned());
        self.core
            .commit(thread_id, move |store| async move {
                store
                    .link_artifact(thread_id, user_id, &key, method, &artifact, move |artifact_id| {
                        let mut result = result;
                        if result.is_null() {
                            result = serde_json::to_value(ArtifactLinkResult { artifact_id })
                                .unwrap_or(Value::Null);
                        }
                        result
                    })
                    .await
            })
            .await
    }

    async fn pr_open(&self, key: &str, p: nanode_proto::daemon::PrOpen) -> StoreResult<StoredResponse> {
        const METHOD: &str = "pr.open";
        let thread = self.core.store.thread(self.thread_id).await?;
        let repo = thread.as_ref().and_then(ThreadRow::repo);
        let Some((owner, name)) = p.repo.split_once('/') else {
            return self
                .refuse(key, METHOD, ErrorCode::InvalidRequest, "repo must be owner/name.")
                .await;
        };
        let attached = repo.as_ref().is_some_and(|r| {
            RepoName {
                owner: r.owner.clone(),
                name: r.name.clone(),
            }
            .same_as(owner, name)
        });
        let Some(repo) = repo.filter(|_| attached) else {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::RepoNotAttached,
                    "The repository is not the thread's.",
                )
                .await;
        };
        let name = RepoName {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
        };
        // The check at use, on every pull request, so a removed link or lost
        // push access stops working (client-protocol.md, Linking GitHub).
        match crate::github::access::repo_access(&self.core, self.user_id, &name).await? {
            crate::seams::RepoAccess::Allowed { .. } => {}
            crate::seams::RepoAccess::Refused => {
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::RepoNotAccessible,
                        "The repository is not one the user has linked, or their GitHub account can no longer push to it.",
                    )
                    .await;
            }
            crate::seams::RepoAccess::GitHubFailed => {
                tracing::warn!(thread_id = %self.thread_id, "pr.open: the access check could not ask GitHub");
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::GithubError,
                        "GitHub did not answer as expected.",
                    )
                    .await;
            }
        }
        let head = p.head.clone();
        let pr = NewPullRequest {
            head: p.head,
            base: p.base,
            title: p.title.clone(),
            body: p.body,
            draft: p.draft.unwrap_or(false),
        };
        match self.core.github.open_pull_request(&name, &pr).await {
            Ok(opened) => {
                let result = serde_json::to_value(PrOpenResult {
                    url: opened.url.clone(),
                    number: opened.number,
                })
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
                // Phase 6: the pull request goes on the head branch's watch.
                if let Ok(number) = i64::try_from(opened.number)
                    && let Err(e) = self
                        .core
                        .store
                        .record_pull_request(self.thread_id, &name.full_name(), &head, number)
                        .await
                {
                    tracing::warn!(thread_id = %self.thread_id, error = %e, "pr.open: recording the watch failed");
                }
                let artifact = LinkedArtifact {
                    kind: ArtifactKind::PullRequest,
                    title: p.title,
                    url: opened.url,
                };
                self.link(key, METHOD, artifact, result).await
            }
            Err(e) => {
                let message = match &e {
                    GitHubError::Rejected { message } => {
                        format!("GitHub refused the pull request: {message}")
                    }
                    GitHubError::NotAccessible => {
                        "Nanode's GitHub App cannot reach the repository.".to_owned()
                    }
                    GitHubError::NotConfigured => "No GitHub App is configured.".to_owned(),
                    GitHubError::Upstream { .. } => "GitHub did not answer as expected.".to_owned(),
                };
                self.refuse(key, METHOD, ErrorCode::GithubError, message).await
            }
        }
    }

    async fn artifact_link(
        &self,
        key: &str,
        a: nanode_proto::daemon::ArtifactLink,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "artifact.link";
        // Only pr.open makes pull_request artifacts: a linked one could
        // point anywhere while the app shows it as the thread's PR.
        if a.kind == ArtifactKind::PullRequest {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::InvalidRequest,
                    "pull_request artifacts come from pr.open.",
                )
                .await;
        }
        let url_ok = url::Url::parse(&a.url).is_ok_and(|u| u.scheme() == "https" && u.host().is_some());
        if !url_ok || a.title.is_empty() {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::InvalidRequest,
                    "An https url and a title are required.",
                )
                .await;
        }
        let artifact = LinkedArtifact {
            kind: a.kind,
            title: a.title,
            url: a.url,
        };
        self.link(key, METHOD, artifact, Value::Null).await
    }

    async fn approval_request(
        &self,
        key: &str,
        a: nanode_proto::daemon::ApprovalRequest,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "approval.request";
        if a.kind == ApprovalKind::PushDefaultBranch && !push_details_valid(&a.details) {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::InvalidRequest,
                    "details must be {repo, ref, old_sha, new_sha}, ref under refs/heads/.",
                )
                .await;
        }
        let (thread_id, user_id, key) = (self.thread_id, self.user_id, key.to_owned());
        let new = NewApproval {
            kind: a.kind,
            summary: a.summary,
            details: a.details,
            item_id: a.item_id,
        };
        let stored = self
            .core
            .commit(thread_id, move |store| async move {
                let turn = store.thread(thread_id).await?.and_then(|t| t.open_turn_id);
                store.request_approval(thread_id, user_id, &key, turn, &new).await
            })
            .await?;
        // Keep the result typed as the contract says.
        if let StoredResponse::Ok { result: Some(r) } = &stored {
            debug_assert!(serde_json::from_value::<ApprovalRequestResult>(r.clone()).is_ok());
        }
        Ok(stored)
    }

    fn capsule_thread(&self) -> CapsuleThread {
        CapsuleThread {
            thread_id: self.thread_id,
            user_id: self.user_id,
            generation: self.generation,
        }
    }

    /// Store a success for the key.
    async fn store_ok<T: serde::Serialize>(
        &self,
        key: &str,
        method: &str,
        result: &T,
    ) -> StoreResult<StoredResponse> {
        let result = serde_json::to_value(result).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        self.core
            .store
            .store_request(
                self.thread_id,
                key,
                method,
                StoredResponse::Ok { result: Some(result) },
            )
            .await
    }

    /// A capsule service failure: a refusal is stored for the key; storage
    /// or database trouble (`unavailable`) is not, so a resend tries again.
    async fn capsule_failure(&self, key: &str, method: &str, e: CapsuleError) -> StoreResult<StoredResponse> {
        let code = ErrorCode::from(e.code());
        match e {
            CapsuleError::Storage(_) | CapsuleError::Store(_) => {
                tracing::warn!(thread_id = %self.thread_id, %method, error = %e, "capsule service unavailable");
                Ok(StoredResponse::Err {
                    error: ErrorInfo::new(code, "Capsule storage is unavailable; try again later."),
                })
            }
            other => self.refuse(key, method, code, other.to_string()).await,
        }
    }

    async fn capsule_begin(
        &self,
        key: &str,
        b: nanode_proto::daemon::CapsuleBegin,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "capsule.begin";
        let _one_at_a_time = self.capsule_gate.lock().await;
        match self.core.capsules.begin(self.capsule_thread(), b).await {
            Ok(result) => {
                // An upload URL is a credential: the stored answer keeps
                // the digests, and a resend is signed afresh.
                let digests: Vec<Value> = result
                    .missing
                    .iter()
                    .map(|m| serde_json::json!({ "sha256": m.sha256 }))
                    .collect();
                self.store_ok(key, METHOD, &serde_json::json!({ "missing": digests }))
                    .await?;
                let result = serde_json::to_value(&result).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                Ok(StoredResponse::Ok { result: Some(result) })
            }
            Err(e) => self.capsule_failure(key, METHOD, e).await,
        }
    }

    /// The answer to a repeated `capsule.begin`: fresh upload URLs for the
    /// digests the stored answer names, at the sizes the request names.
    fn begin_again(
        &self,
        id: u64,
        b: &nanode_proto::daemon::CapsuleBegin,
        stored: StoredResponse,
    ) -> Response {
        let StoredResponse::Ok { result: Some(result) } = &stored else {
            return stored_to_response(id, stored);
        };
        let digests = result["missing"].as_array().cloned().unwrap_or_default();
        let mut blobs = Vec::with_capacity(digests.len());
        for d in &digests {
            let Some(blob) = b
                .blobs
                .iter()
                .find(|x| Some(x.sha256.as_str()) == d["sha256"].as_str())
            else {
                return Response::failure(
                    id,
                    ErrorInfo::new(ErrorCode::InvalidRequest, "A resend must repeat the request."),
                );
            };
            blobs.push(blob.clone());
        }
        match self.core.capsules.sign_uploads(self.capsule_thread(), &blobs) {
            Ok(missing) => match serde_json::to_value(nanode_proto::daemon::CapsuleBeginResult { missing }) {
                Ok(result) => stored_to_response(id, StoredResponse::Ok { result: Some(result) }),
                Err(_) => internal(id),
            },
            Err(e) => Response::failure(
                id,
                ErrorInfo::new(
                    ErrorCode::from(e.code()),
                    "Capsule storage is unavailable; try again later.",
                ),
            ),
        }
    }

    async fn capsule_commit(
        &self,
        key: &str,
        c: nanode_proto::daemon::CapsuleCommit,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "capsule.commit";
        let _one_at_a_time = self.capsule_gate.lock().await;
        match crate::capsule::commit_and_publish(&self.core, self.capsule_thread(), c).await {
            Ok(result) => self.store_ok(key, METHOD, &result).await,
            Err(e) => self.capsule_failure(key, METHOD, e).await,
        }
    }

    /// Whether the thread runs at this connection's generation, as far as a
    /// read outside any lock can tell. The store checks again under the
    /// thread's lock before anything is recorded.
    async fn runs_here(&self) -> StoreResult<bool> {
        Ok(self.core.store.thread(self.thread_id).await?.is_some_and(|t| {
            t.generation == self.generation
                && matches!(
                    t.state(),
                    ThreadState::Active | ThreadState::Pausing | ThreadState::Waking
                )
        }))
    }

    async fn artifact_begin(
        &self,
        key: &str,
        b: nanode_proto::daemon::ArtifactBegin,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "artifact.begin";
        let limits = &self.core.tunables.artifacts;
        let new = match crate::artifacts::check_begin(limits, b) {
            Ok(new) => new,
            Err((code, message)) => return self.refuse(key, METHOD, code, message).await,
        };
        let stored = self
            .core
            .store
            .begin_artifact(
                self.thread_id,
                self.generation,
                key,
                &new,
                limits.thread_max_bytes,
            )
            .await?;
        self.with_put_url(stored).await
    }

    /// The answer to `artifact.begin` from what is stored for its key: an
    /// upload URL is a credential, so the stored answer keeps the id only
    /// and each answer is signed afresh, at the size begin recorded, while
    /// the artifact waits for its commit and the thread runs at this
    /// connection's generation.
    async fn with_put_url(&self, stored: StoredResponse) -> StoreResult<StoredResponse> {
        let StoredResponse::Ok { result: Some(result) } = &stored else {
            return Ok(stored);
        };
        let artifact_id = result
            .get("artifact_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| StoreError::Corrupt("artifact.begin answer without an id".into()))?;
        let fail = |code, message: &str| StoredResponse::Err {
            error: ErrorInfo::new(code, message),
        };
        let row = self
            .core
            .store
            .thread_artifact(self.thread_id, artifact_id)
            .await?
            .filter(|r| r.stored && r.pending);
        let Some(row) = row else {
            return Ok(fail(
                ErrorCode::InvalidRequest,
                "The artifact no longer waits for its bytes.",
            ));
        };
        // An upload URL never outlives the row's pending window.
        let Some(ttl) = crate::artifacts::put_url_ttl(&self.core.tunables.artifacts, &row, Utc::now()) else {
            return Ok(fail(
                ErrorCode::InvalidRequest,
                "The artifact no longer waits for its bytes; begin it again under a new key.",
            ));
        };
        if !self.runs_here().await? {
            return Ok(fail(
                ErrorCode::ThreadNotRunning,
                "The thread is not running at this connection's generation.",
            ));
        }
        match crate::artifacts::sign_put(&self.core, &row, ttl) {
            Ok(put_url) => {
                let result =
                    serde_json::to_value(nanode_proto::daemon::ArtifactBeginResult { artifact_id, put_url })
                        .map_err(|e| StoreError::Corrupt(e.to_string()))?;
                Ok(StoredResponse::Ok { result: Some(result) })
            }
            Err(e) => {
                tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.begin: signing the upload failed");
                // `internal`: the daemon protocol's code for a fault on this
                // side, retried with the same key.
                Ok(fail(
                    ErrorCode::Internal,
                    "Storage is unavailable; try again later.",
                ))
            }
        }
    }

    async fn artifact_commit(
        &self,
        key: &str,
        c: nanode_proto::daemon::ArtifactCommit,
    ) -> StoreResult<StoredResponse> {
        const METHOD: &str = "artifact.commit";
        let row = self
            .core
            .store
            .thread_artifact(self.thread_id, c.artifact_id)
            .await?
            .filter(|r| r.stored);
        let Some(row) = row else {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::ArtifactNotFound,
                    "No such artifact in this thread.",
                )
                .await;
        };
        if !row.pending {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::InvalidRequest,
                    "The artifact is already committed.",
                )
                .await;
        }
        if !self.runs_here().await? {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::ThreadNotRunning,
                    "The thread is not running at this connection's generation.",
                )
                .await;
        }
        // Storage first, outside any transaction; the row is checked again
        // under the thread's lock.
        let object_key = row.key();
        let found = match self.core.objects.head(&object_key).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.commit: storage unavailable");
                return Ok(StoredResponse::Err {
                    error: ErrorInfo::new(ErrorCode::Internal, "Storage is unavailable; try again later."),
                });
            }
        };
        let begun = row.bytes.and_then(|b| u64::try_from(b).ok());
        match found {
            None => {
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::ArtifactNotFound,
                        "The artifact's bytes were not uploaded.",
                    )
                    .await;
            }
            Some(info) if Some(info.bytes) != begun => {
                // Not what begin signed for: it goes, and the artifact
                // waits for a correct upload until the sweep drops it.
                if let Err(e) = self.core.objects.delete(&object_key).await {
                    tracing::warn!(thread_id = %self.thread_id, error = %e, "artifact.commit: deleting a mis-sized upload failed");
                }
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::ArtifactNotFound,
                        "The uploaded bytes are not the size begun.",
                    )
                    .await;
            }
            Some(_) => {}
        }
        let (thread_id, generation, key) = (self.thread_id, self.generation, key.to_owned());
        let (artifact_id, video_ttl) = (c.artifact_id, self.core.tunables.artifacts.video_ttl);
        self.core
            .commit(thread_id, move |store| async move {
                store
                    .commit_artifact(thread_id, generation, &key, artifact_id, video_ttl)
                    .await
            })
            .await
    }

    /// `thread.start` (daemon-protocol.md, Starting a thread): a new thread
    /// for the same user, repository, model and effort, whose first input
    /// is a trigger with source `thread`. What needs no lock is checked
    /// first, then GitHub is asked whether the user may still use the
    /// repository; the rest is checked and written in one transaction
    /// ([`crate::store::Store::spawn_thread`]).
    async fn thread_start(&self, key: &str, t: ThreadStart) -> StoreResult<StoredResponse> {
        const METHOD: &str = "thread.start";
        let invalid = |message: &str| (ErrorCode::InvalidRequest, message.to_owned());
        let prompt = clean_prompt(&t.prompt);
        let checked = if t.prompt.len() > MAX_SPAWN_PROMPT_BYTES {
            Err(invalid("prompt is at most 32 KiB."))
        } else if prompt.trim().is_empty() {
            Err(invalid("prompt must not be empty."))
        } else if t
            .item_id
            .as_deref()
            .is_some_and(|i| !is_valid_opaque_id(i) || i.chars().any(|c| c.is_ascii_control()))
        {
            Err(invalid("item_id must be 1 to 64 printable ASCII characters."))
        } else if t
            .base_branch
            .as_deref()
            .is_some_and(|b| !crate::api::branch_name_ok(b))
        {
            Err(invalid("base_branch is not a branch name."))
        } else {
            Ok(())
        };
        if let Err((code, message)) = checked {
            return self.refuse(key, METHOD, code, message).await;
        }
        let Some(parent) = self
            .core
            .store
            .thread(self.thread_id)
            .await?
            .filter(|p| p.generation == self.generation)
        else {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::ThreadNotRunning,
                    "The thread is not running at this connection's generation.",
                )
                .await;
        };
        // The same refusals as under the lock, before GitHub is asked.
        let limit = self.core.tunables.thread_spawn_limit;
        let early = if parent.open_turn_id.is_none() {
            Some(invalid("A thread can be started only while a turn is open."))
        } else if parent.spawned || parent.parent_thread_id.is_some() {
            Some(invalid("A thread started by an agent cannot start threads."))
        } else if parent.spawn_count >= limit {
            Some((ErrorCode::QuotaExceeded, crate::store::spawn_limit_message(limit)))
        } else {
            None
        };
        if let Some((code, message)) = early {
            return self.refuse(key, METHOD, code, message).await;
        }
        let repo = match parent.repo() {
            None if t.base_branch.is_some() => {
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::InvalidRequest,
                        "base_branch needs a repository, and this thread has none.",
                    )
                    .await;
            }
            None => None,
            Some(repo) => match self.repo_for_spawn(key, repo, t.base_branch.clone()).await? {
                Ok(repo) => Some(repo),
                Err(refused) => return Ok(refused),
            },
        };
        let (model, effort) = self.spawn_model(&parent).await?;
        let harness = self.core.config.harness(&model);
        let title = spawned_title(&t.title, &prompt);
        let parent_title = crate::triggers::one_line(&parent.title);
        let mut reference = Map::new();
        reference.insert(
            "parent_thread_id".to_owned(),
            Value::String(parent.id.to_string()),
        );
        let spawn = SpawnedThread {
            new: NewThread {
                id: Uuid::now_v7(),
                user_id: self.user_id,
                title,
                repo,
                model,
                effort,
                message: None,
                parent_thread_id: Some(parent.id),
                spawned: true,
                harness,
            },
            trigger: TriggerReceived {
                trigger_id: spawn_trigger_id(parent.id, key),
                source: TriggerSource::Thread,
                text: spawn_text(&parent_title, &prompt),
                summary: format!("Started by \"{parent_title}\""),
                reference,
            },
            item_id: t.item_id,
            generation: self.generation,
            limit,
        };
        let child_id = spawn.new.id;
        let (core, parent_id, key) = (self.core.clone(), self.thread_id, key.to_owned());
        // Its own task, as `Core::commit` runs a commit: a request that goes
        // away cannot leave the new thread's events unpublished. The new
        // thread's lock is held from before its row exists until its events
        // are published, so nothing of it can be published before them;
        // nothing else knows the thread yet, so taking it before the
        // parent's cannot deadlock.
        let outcome = tokio::spawn(async move {
            let child_lock = core.thread_lock(child_id);
            let _child = child_lock.lock_owned().await;
            let outcome = core
                .commit(parent_id, move |store| async move {
                    let outcome = store.spawn_thread(parent_id, &key, &spawn).await?;
                    let parent = match &outcome {
                        SpawnOutcome::Started { parent, .. } => Committed::clone(parent),
                        SpawnOutcome::Answered(_) => Committed::none(),
                    };
                    Ok((outcome, parent))
                })
                .await?;
            if let SpawnOutcome::Started { child, .. } = &outcome {
                core.publish(child_id, child);
            }
            Ok::<_, StoreError>(outcome)
        })
        .await
        .map_err(|e| StoreError::Corrupt(format!("thread.start task: {e}")))??;
        match outcome {
            SpawnOutcome::Started { answer, child, .. } => {
                tracing::info!(thread_id = %self.thread_id, new_thread_id = %child_id, "thread.start: thread started");
                if let Some(thread) = &child.thread {
                    crate::ops::wake_if_asleep(&self.core, thread, ThreadStateReason::Trigger);
                }
                Ok(answer)
            }
            SpawnOutcome::Answered(answer) => Ok(answer),
        }
    }

    /// The repository of a thread started from this one: the user must
    /// still have it linked and be able to push to it, as when a client
    /// creates a thread. `Err` holds the stored refusal.
    async fn repo_for_spawn(
        &self,
        key: &str,
        mut repo: RepoRef,
        base_branch: Option<String>,
    ) -> StoreResult<Result<RepoRef, StoredResponse>> {
        const METHOD: &str = "thread.start";
        let name = RepoName {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
        };
        let refused = match crate::github::access::repo_access(&self.core, self.user_id, &name).await? {
            RepoAccess::Allowed { .. } => None,
            RepoAccess::Refused => Some((
                ErrorCode::RepoNotAccessible,
                "The repository is not one the user has linked, or their GitHub account can no longer push to it.",
            )),
            RepoAccess::GitHubFailed => {
                tracing::warn!(thread_id = %self.thread_id, "thread.start: the access check could not ask GitHub");
                Some((ErrorCode::GithubError, "GitHub did not answer as expected."))
            }
        };
        if let Some((code, message)) = refused {
            return Ok(Err(self.refuse(key, METHOD, code, message).await?));
        }
        if let Some(branch) = base_branch {
            repo.base_branch = Some(branch);
        } else if repo.base_branch.is_none() {
            // A stored repository always has one; should it not, ask GitHub
            // as `POST /v1/threads` does.
            match self.core.github.default_branch(&name).await {
                Ok(branch) => repo.base_branch = Some(branch),
                Err(_) => {
                    let refused = self
                        .refuse(
                            key,
                            METHOD,
                            ErrorCode::GithubError,
                            "GitHub did not answer as expected.",
                        )
                        .await?;
                    return Ok(Err(refused));
                }
            }
        }
        Ok(Ok(repo))
    }

    /// The model and effort of a thread started from `parent`: the ones it
    /// shows its user (a change waiting for its next turn included), while
    /// the service still offers that model and the model takes that effort;
    /// else the user's default model at its default effort.
    async fn spawn_model(&self, parent: &ThreadRow) -> StoreResult<(String, Option<String>)> {
        let model = parent.chosen_model();
        let effort = parent.chosen_effort();
        // The model and its effort, while both are still allowed; else the
        // user's default model at its default effort.
        if self.core.config.model_provider(model).is_some()
            && effort.is_none_or(|e| crate::models::accepts_effort(model, e))
        {
            return Ok((model.to_owned(), effort.map(str::to_owned)));
        }
        let default = crate::model_accounts::default_model(&self.core, self.user_id)
            .await?
            .unwrap_or_else(|| self.core.config.default_model.clone());
        Ok((default, None))
    }

    async fn approval_cancel(&self, key: &str, approval_id: Uuid) -> StoreResult<StoredResponse> {
        const METHOD: &str = "approval.cancel";
        let (thread_id, key2) = (self.thread_id, key.to_owned());
        let cancelled = self
            .core
            .commit(thread_id, move |store| async move {
                match store.cancel_approval(thread_id, &key2, approval_id).await? {
                    Some((stored, committed)) => Ok((Some(stored), committed)),
                    None => Ok((None, Committed::none())),
                }
            })
            .await?;
        match cancelled {
            Some(stored) => Ok(stored),
            None => {
                self.refuse(
                    key,
                    METHOD,
                    ErrorCode::ApprovalNotFound,
                    "No such approval in this thread.",
                )
                .await
            }
        }
    }
}
