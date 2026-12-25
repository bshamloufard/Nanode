//! The client socket, `GET /v1/ws?device_id=` (client-protocol.md,
//! WebSocket): the thread list, subscriptions with the gap-free opening
//! sequence, the ops a client sends, and terminal input frames (relayed by
//! [`crate::terminals`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use nanode_proto::client::{
    Ack, AuthOk, ClientOp, ErrorMsg, EventMsg, MAX_REPLAY_EVENTS, PresenceState, Ready, Resync, ServerMsg,
    Subscribe, TermFrame, close,
};
use nanode_proto::common::{MessageMode, ThreadState};
use nanode_proto::frame::FrameKind;
use nanode_proto::{ErrorCode, PROTOCOL_VERSION, Secret};
use uuid::Uuid;

use crate::core::Core;
use crate::error::ApiError;
use crate::hub::{ClientQueue, ClientSink, Outbound};

/// Sockets one user may hold open at once.
pub const MAX_SOCKETS_PER_USER: usize = 20;

/// The close code for a terminal input frame over 64 KiB.
pub const MESSAGE_TOO_BIG: u16 = 1009;

/// `GET /v1/ws`. The upgrade always completes; refusals are close codes.
pub async fn upgrade(
    State(core): State<Core>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Response {
    let token = crate::auth::bearer(&headers).map(Secret::new);
    let device = query.get("device_id").and_then(|d| Uuid::parse_str(d).ok());
    ws.max_message_size(1024 * 1024)
        .on_upgrade(move |socket| run(core, socket, token, device))
}

async fn close_now(mut socket: WebSocket, code: u16, reason: &'static str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: Utf8Bytes::from_static(reason),
        })))
        .await;
}

async fn run(core: Core, socket: WebSocket, token: Option<Secret>, device: Option<Uuid>) {
    let user = match token {
        Some(token) => core.verifier.verify(token.expose()).await,
        None => Err(crate::auth::AuthError::Missing),
    };
    let user = match user {
        Ok(user) => user,
        // Before `ensure_user`: nothing is stored for them.
        Err(crate::auth::AuthError::NotAllowed) => {
            tracing::info!("client socket refused: user not allowed");
            close_now(socket, close::NOT_ALLOWED, "not allowed").await;
            return;
        }
        Err(e) => {
            tracing::info!(error = %e, "client socket refused");
            close_now(socket, close::UNAUTHORIZED, "unauthorized").await;
            return;
        }
    };
    let Some(device_id) = device else {
        close_now(socket, close::BAD_REQUEST, "device_id missing or malformed").await;
        return;
    };
    // Before `ensure_user`, which would make a new settings row for a user
    // whose rows are being deleted.
    match core.store.account_deletion(user.user_id).await {
        Ok(d) if !d.refuses(user.issued_at) => {}
        Ok(_) => {
            close_now(socket, close::ACCOUNT_DELETING, "account deleting").await;
            return;
        }
        Err(_) => {
            close_now(socket, 1011, "unavailable").await;
            return;
        }
    }
    match core.ensure_user(user.user_id).await {
        Ok(true) => {}
        Ok(false) => {
            close_now(socket, close::UNAUTHORIZED, "unauthorized").await;
            return;
        }
        Err(_) => {
            close_now(socket, 1011, "unavailable").await;
            return;
        }
    }
    if core.hub.user_socket_count(user.user_id) >= MAX_SOCKETS_PER_USER {
        close_now(socket, close::TOO_MANY_CONNECTIONS, "too many connections").await;
        return;
    }
    let (sink, rx, closer) = ClientSink::new(user.user_id, core.tunables.client_queue);
    // Queued before the socket is registered: once registered it receives
    // the user's thread patches, and `ready` must come first.
    sink.send(&ServerMsg::Ready(Ready {
        protocol: PROTOCOL_VERSION,
        user_id: user.user_id,
        device_id,
        server_time: Utc::now(),
    }));
    if let Some(old) = core.hub.register_socket(device_id, &sink) {
        old.close(close::REPLACED);
    }
    // A deletion that began after the check above closed the sockets
    // registered then; this one is closed here.
    if !matches!(core.store.account_deletion(user.user_id).await, Ok(d) if !d.refuses(user.issued_at)) {
        sink.close(close::ACCOUNT_DELETING);
    }
    core.terminals.socket_opened(&sink);
    let (ws_tx, ws_rx) = socket.split();
    let last_pong = Arc::new(Mutex::new(Instant::now()));
    let writer = tokio::spawn(write_loop(
        ws_tx,
        rx,
        closer.clone(),
        last_pong.clone(),
        core.tunables.client_ping_interval,
    ));
    let mut conn = Conn {
        core: core.clone(),
        sink: sink.clone(),
        user_id: user.user_id,
        expires_at: user.expires_at,
    };
    conn.read_loop(ws_rx, &closer, &last_pong).await;
    if closer.code().is_none() {
        closer.close(close::NORMAL);
    }
    core.terminals.socket_closed(sink.id);
    core.hub.unregister_socket(device_id, &sink);
    let _ = writer.await;
}

/// The most frames written before a flush, so that a socket that is behind
/// still sends pings and hears that it is to close.
const FRAMES_PER_FLUSH: usize = 64;

impl From<Outbound> for Message {
    fn from(frame: Outbound) -> Self {
        match frame {
            Outbound::Text(text) => Self::Text(text),
            Outbound::Binary(bytes) => Self::Binary(bytes),
        }
    }
}

/// Writes `first` and the frames queued behind it, then flushes them as one.
async fn write_queued(
    ws: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    first: Outbound,
    rx: &mut ClientQueue,
) -> Result<(), axum::Error> {
    ws.feed(first.into()).await?;
    for _ in 1..FRAMES_PER_FLUSH {
        let Some(frame) = rx.try_recv() else { break };
        ws.feed(frame.into()).await?;
    }
    ws.flush().await
}

/// Sends queued frames and pings; on close, sends the close frame.
async fn write_loop(
    mut ws: futures_util::stream::SplitSink<WebSocket, Message>,
    mut rx: ClientQueue,
    closer: Arc<crate::hub::Closer>,
    last_pong: Arc<Mutex<Instant>>,
    ping_every: Duration,
) {
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + ping_every, ping_every);
    loop {
        tokio::select! {
            biased;
            () = closer.closed() => break,
            frame = rx.recv() => {
                let Some(frame) = frame else { break };
                if write_queued(&mut ws, frame, &mut rx).await.is_err() {
                    closer.close(close::GOING_AWAY);
                    return;
                }
            }
            _ = ping.tick() => {
                let since = last_pong.lock().unwrap_or_else(std::sync::PoisonError::into_inner).elapsed();
                if since > ping_every * 2 + Duration::from_secs(1) {
                    closer.close(close::GOING_AWAY);
                    break;
                }
                if ws.send(Message::Ping(Default::default())).await.is_err() {
                    closer.close(close::GOING_AWAY);
                    return;
                }
            }
        }
    }
    let code = closer.code().unwrap_or(close::NORMAL);
    let reason = match code {
        close::UNAUTHORIZED => "unauthorized",
        close::TOO_SLOW => "too slow",
        close::REPLACED => "replaced",
        MESSAGE_TOO_BIG => "frame too large",
        close::SERVER_RESTART => "server restarting",
        close::ACCOUNT_DELETING => "account deleting",
        _ => "",
    };
    let _ = ws
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: Utf8Bytes::from_static(reason),
        })))
        .await;
}

struct Conn {
    core: Core,
    sink: ClientSink,
    user_id: Uuid,
    expires_at: DateTime<Utc>,
}

fn error_msg(e: &ApiError, reference: Option<String>) -> ServerMsg {
    ServerMsg::Error(ErrorMsg {
        code: e.code.clone(),
        message: e.message.clone(),
        reference,
    })
}

impl Conn {
    async fn read_loop(
        &mut self,
        mut ws: futures_util::stream::SplitStream<WebSocket>,
        closer: &crate::hub::Closer,
        last_pong: &Mutex<Instant>,
    ) {
        loop {
            let until_expiry = (self.expires_at - Utc::now()).to_std().unwrap_or(Duration::ZERO);
            tokio::select! {
                () = closer.closed() => return,
                () = self.core.shutdown.cancelled() => {
                    closer.close(close::SERVER_RESTART);
                    return;
                }
                () = tokio::time::sleep(until_expiry) => {
                    closer.close(close::UNAUTHORIZED);
                    return;
                }
                frame = ws.next() => {
                    let frame = match frame {
                        Some(Ok(frame)) => frame,
                        // Over the socket's 1 MiB cap, so over 64 KiB too.
                        // The library says so only in its error's text.
                        Some(Err(e)) if e.to_string().contains("Message too long") => {
                            closer.close(MESSAGE_TOO_BIG);
                            return;
                        }
                        _ => return,
                    };
                    match frame {
                        Message::Text(text) => {
                            if let Err(code) = self.on_text(text.as_str()).await {
                                closer.close(code);
                                return;
                            }
                        }
                        Message::Pong(_) => {
                            *last_pong.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
                        }
                        Message::Binary(frame) => {
                            if let Err(code) = self.on_binary(frame, closer).await {
                                closer.close(code);
                                return;
                            }
                        }
                        Message::Ping(_) => {}
                        Message::Close(_) => return,
                    }
                }
            }
        }
    }

    /// Handle one op. `Err` closes the socket with that code.
    async fn on_text(&mut self, text: &str) -> Result<(), u16> {
        let op = match serde_json::from_str::<ClientOp>(text) {
            Ok(op) => op,
            Err(_) => {
                self.sink
                    .send(&error_msg(&ApiError::invalid("Malformed op."), None));
                return Ok(());
            }
        };
        let core = self.core.clone();
        // Each JSON message draws from the user's request limit; one over
        // it is answered and not done.
        let limit = crate::rate::user_limit(&core.tunables);
        if core
            .requests
            .users
            .admit(self.user_id, limit, std::time::Instant::now())
            .is_err()
        {
            let reference = match &op {
                ClientOp::SendMessage(m) => Some(m.client_msg_id.clone()),
                ClientOp::Abort(r) => Some(r.thread_id.to_string()),
                ClientOp::Approve(a) => Some(a.approval_id.to_string()),
                _ => None,
            };
            let e = ApiError::new(ErrorCode::RateLimited, "Too many requests; slow down.");
            self.sink.send(&error_msg(&e, reference));
            return Ok(());
        }
        match op {
            ClientOp::Presence(p) => {
                // Held in the hub, where the push sender reads it. A socket
                // that never sent one is `background`.
                let on_screen = match p.state {
                    PresenceState::Foreground => p.thread_id,
                    _ => None,
                };
                core.hub.set_presence(&self.sink, on_screen);
            }
            ClientOp::Subscribe(s) => self.subscribe(s).await,
            ClientOp::Unsubscribe(r) => core.hub.unsubscribe(r.thread_id, self.sink.id),
            ClientOp::SendMessage(m) => {
                let mode = m.mode.clone().unwrap_or(MessageMode::Queue);
                match crate::ops::send_message(
                    &core,
                    self.user_id,
                    m.thread_id,
                    &m.client_msg_id,
                    &m.text,
                    mode,
                )
                .await
                {
                    Ok(seq) => self.sink.send(&ServerMsg::Ack(Ack {
                        client_msg_id: m.client_msg_id,
                        thread_id: m.thread_id,
                        seq,
                    })),
                    Err(e) => self.sink.send(&error_msg(&e, Some(m.client_msg_id))),
                }
            }
            ClientOp::Abort(r) => {
                if let Err(e) = crate::ops::abort(&core, self.user_id, r.thread_id).await {
                    self.sink.send(&error_msg(&e, Some(r.thread_id.to_string())));
                }
            }
            ClientOp::Approve(a) => {
                if let Err(e) =
                    crate::ops::decide(&core, self.user_id, a.thread_id, a.approval_id, a.decision).await
                {
                    self.sink.send(&error_msg(&e, Some(a.approval_id.to_string())));
                }
            }
            ClientOp::TermOpen(t) => {
                // Beside the read loop: it may wait for the thread to wake.
                tokio::spawn(crate::terminals::open(core, self.sink.clone(), self.user_id, t));
            }
            ClientOp::TermResize(r) => match crate::terminals::check_size(r.cols, r.rows) {
                Ok(()) => {
                    core.terminals.resize(self.sink.id, r.channel, r.cols, r.rows);
                }
                Err(e) => self.sink.send(&error_msg(&e, None)),
            },
            ClientOp::TermDetach(d) => core.terminals.detach(self.sink.id, d.channel),
            ClientOp::Auth(a) => match core.verifier.verify(a.token.expose()).await {
                Ok(user) if user.user_id == self.user_id => {
                    // A socket the deletion's closing missed, or a token
                    // a finished deletion refuses.
                    match core.store.account_deletion(user.user_id).await {
                        Ok(d) if d.refuses(user.issued_at) => return Err(close::ACCOUNT_DELETING),
                        Ok(_) => {}
                        Err(_) => return Err(1011),
                    }
                    self.expires_at = user.expires_at;
                    self.sink.send(&ServerMsg::AuthOk(AuthOk {
                        user_id: user.user_id,
                        expires_at: user.expires_at,
                    }));
                }
                Err(crate::auth::AuthError::NotAllowed) => return Err(close::NOT_ALLOWED),
                _ => return Err(close::UNAUTHORIZED),
            },
            ClientOp::Ping(p) => self.sink.send(&ServerMsg::Pong(p)),
            ClientOp::Unknown { tag, .. } => {
                tracing::debug!(%tag, "unknown client op ignored");
            }
        }
        Ok(())
    }

    /// A terminal input frame: relayed to the daemon with the header
    /// rewritten, its bytes unread. Waiting for room in the connection's
    /// queue stops this socket being read. `Err` closes the socket with
    /// that code (1009 for a frame over 64 KiB).
    async fn on_binary(&mut self, frame: bytes::Bytes, closer: &crate::hub::Closer) -> Result<(), u16> {
        let relay = &self.core.terminals;
        let Some((kind, channel)) = crate::terminals::client_header(&frame) else {
            relay.count_dropped();
            return Ok(());
        };
        let data = &frame[TermFrame::HEADER_LEN..];
        if data.len() > crate::terminals::MAX_INPUT_BYTES {
            return Err(MESSAGE_TOO_BIG);
        }
        if kind != FrameKind::Input as u8 {
            relay.count_dropped();
            return Ok(());
        }
        let Some(target) = relay.input_target(self.sink.id, channel) else {
            relay.count_dropped();
            return Ok(());
        };
        if let Some(user_id) = target.touch {
            let (core, thread_id) = (self.core.clone(), target.thread_id);
            tokio::spawn(async move {
                if let Err(e) = core.touch_used(user_id, thread_id).await {
                    tracing::debug!(%thread_id, error = %e, "recording terminal use failed");
                }
            });
        }
        let out = crate::terminals::daemon_input_frame(target.number, data);
        tokio::select! {
            // A connection that ended has ended the attach: the frame goes
            // nowhere, as the contract allows.
            _ = target.queue.send(out) => {}
            () = closer.closed() => {}
            () = self.core.shutdown.cancelled() => {}
        }
        Ok(())
    }

    /// The opening sequence (client-protocol.md, Opening; events.md,
    /// guarantee 8): register the live listener, read the thread, send
    /// `baseline`, replay from Postgres, then the buffered live events and
    /// `caught_up`.
    async fn subscribe(&mut self, s: Subscribe) {
        let core = self.core.clone();
        let thread_id = s.thread_id;
        let not_found = || error_msg(&ApiError::thread_not_found(), Some(thread_id.to_string()));
        match core.store.user_thread(self.user_id, thread_id).await {
            Ok(Some(t)) if t.state() != ThreadState::Deleting => {}
            Ok(_) => {
                self.sink.send(&not_found());
                return;
            }
            Err(e) => {
                self.sink
                    .send(&error_msg(&ApiError::from(e), Some(thread_id.to_string())));
                return;
            }
        }
        let ticket = core.hub.subscribe_begin(thread_id, &self.sink);
        let result = async {
            if !core.hub.knows_published(thread_id) {
                // Read the last seq under the thread's commit lock, where
                // every commit before it has been published.
                let hub = core.hub.clone();
                core.commit(thread_id, move |store| async move {
                    if let Some(t) = store.thread(thread_id).await? {
                        hub.seed_published(thread_id, t.last_seq);
                    }
                    Ok(((), crate::store::Committed::none()))
                })
                .await?;
            }
            let thread = core
                .store
                .user_thread(self.user_id, thread_id)
                .await?
                .ok_or_else(ApiError::thread_not_found)?;
            let Some(after) = s.after_seq else {
                core.hub.send_baseline(&self.sink, thread.to_api());
                core.hub
                    .subscribe_finish(thread_id, &self.sink, ticket, thread.last_seq);
                return Ok(());
            };
            if thread.last_seq - after > MAX_REPLAY_EVENTS {
                core.hub.unsubscribe(thread_id, self.sink.id);
                self.sink.send(&ServerMsg::Resync(Resync {
                    thread_id,
                    last_seq: thread.last_seq,
                }));
                return Ok(());
            }
            core.hub.send_baseline(&self.sink, thread.to_api());
            let mut last_sent = after.clamp(0, thread.last_seq);
            if thread.last_seq > after {
                for event in core
                    .store
                    .events_between(thread_id, after, thread.last_seq)
                    .await?
                {
                    last_sent = event.seq;
                    self.sink.send(&ServerMsg::Event(EventMsg { event }));
                }
            }
            core.hub
                .subscribe_finish(thread_id, &self.sink, ticket, last_sent);
            Ok::<(), ApiError>(())
        }
        .await;
        if let Err(e) = result {
            core.hub.unsubscribe(thread_id, self.sink.id);
            let code = e.code.clone();
            let reference = Some(thread_id.to_string());
            if code == ErrorCode::ThreadNotFound {
                self.sink.send(&not_found());
            } else {
                self.sink.send(&error_msg(&e, reference));
            }
        }
    }
}
