//! The live connection (client-protocol.md, WebSocket): connect, follow
//! threads with the gap-free opening sequence, resubscribe on a gap,
//! reconnect with backoff and resubscribe from the last applied `seq`,
//! refresh the token with `auth`, and act on close codes.
//!
//! What arrives is handed to a [`Handler`]: every message as received (and
//! the client's own `gap`, `resubscribed`, `reconnected` records) for
//! printing, and every event once it is applied to the thread's
//! [`ThreadLog`].

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::time::Duration;

use anyhow::{Context as _, bail};
use futures_util::{SinkExt as _, StreamExt as _};
use nanode_proto::client::{
    Auth, ClientOp, EventsQuery, Presence, PresenceState, ServerMsg, Subscribe, ThreadPatch, close,
};
use nanode_proto::events::{Delta, Event};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

use crate::api::Api;
use crate::log::{DeltaOutcome, EventOutcome, ThreadLog};
use crate::session::REFRESH_MARGIN;

/// A client socket.
pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The first reconnect delay; it doubles up to [`BACKOFF_MAX`].
pub const BACKOFF_START: Duration = Duration::from_millis(500);
/// The longest reconnect delay.
pub const BACKOFF_MAX: Duration = Duration::from_secs(15);
/// With nothing at all from the server for this long (it pings every 20
/// seconds), the connection is taken as dead.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(45);
/// Connection attempts before giving up, while none has ever succeeded.
const FIRST_CONNECT_ATTEMPTS: u32 = 6;

/// What the connection reports to its user.
pub trait Handler {
    /// Every server message as received (`raw`), then the client's own
    /// records, in order.
    fn record(&mut self, _raw: &Value) {}

    /// An event was applied to `log` (its `seq` was the next one). Break to
    /// stop following.
    fn applied(&mut self, _log: &ThreadLog, _event: &Event) -> ControlFlow<()> {
        ControlFlow::Continue(())
    }

    /// A delta arrived and was handled as `outcome`.
    fn delta(&mut self, _log: &ThreadLog, _delta: &Delta, _outcome: &DeltaOutcome) {}
}

/// How a connection ended.
enum End {
    /// The handler asked to stop.
    Stop,
    /// The socket closed with this code (1006 when it just went away).
    Closed(u16),
}

/// Follows threads over the client socket.
pub struct Connection {
    api: Api,
    device_id: Uuid,
    logs: BTreeMap<Uuid, ThreadLog>,
    connected_once: bool,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("device_id", &self.device_id)
            .field("threads", &self.logs.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// The delay before reconnect attempt `n` (from 0): exponential from
/// [`BACKOFF_START`], capped at [`BACKOFF_MAX`], then cut by a random part
/// of up to a half so clients do not reconnect in step.
pub fn backoff(n: u32) -> Duration {
    let full = BACKOFF_START
        .saturating_mul(1u32.checked_shl(n.min(16)).unwrap_or(u32::MAX))
        .min(BACKOFF_MAX);
    let jitter = (Uuid::new_v4().as_u128() % 1000) as u32;
    full.mul_f64(1.0 - f64::from(jitter) / 2000.0)
}

impl Connection {
    /// A connection for `device_id` that will follow nothing yet.
    pub fn new(api: Api, device_id: Uuid) -> Self {
        Self {
            api,
            device_id,
            logs: BTreeMap::new(),
            connected_once: false,
        }
    }

    /// Follow `thread` from after `after_seq` (0: the whole history), or
    /// from the latest event with `None`.
    pub fn follow(&mut self, thread: Uuid, after_seq: Option<i64>) {
        self.logs.insert(thread, ThreadLog::new(thread, after_seq));
    }

    /// The log of a followed thread.
    pub fn log(&self, thread: Uuid) -> Option<&ThreadLog> {
        self.logs.get(&thread)
    }

    /// Runs until the handler breaks, or a close code says not to come
    /// back.
    pub async fn run(&mut self, handler: &mut dyn Handler) -> anyhow::Result<()> {
        let mut failures: u32 = 0;
        let mut unauthorized_in_a_row = 0;
        loop {
            let end = match connect(&self.api, self.device_id).await? {
                Some(ws) => self.session(ws, handler, &mut failures).await?,
                None => End::Closed(1006),
            };
            for log in self.logs.values_mut() {
                log.disconnected();
            }
            let code = match end {
                End::Stop => return Ok(()),
                End::Closed(code) => code,
            };
            if !self.connected_once && failures + 1 >= FIRST_CONNECT_ATTEMPTS {
                bail!("cannot connect to the control plane (last close code {code})");
            }
            match code {
                close::REPLACED => bail!("replaced by a newer connection from this device (4409)"),
                close::BAD_REQUEST => bail!("the control plane refused the connection request (4400)"),
                close::ACCOUNT_DELETING => {
                    let _ = self.api.sessions().lock().await.logout().await;
                    bail!(
                        "closed with 4403: the account is being deleted, or this account may not use \
                         this control plane (NANODE_ALLOWED_USERS); signed out"
                    )
                }
                close::UNAUTHORIZED => {
                    unauthorized_in_a_row += 1;
                    if unauthorized_in_a_row > 2 {
                        bail!("the control plane keeps refusing the session (4401): run `nanode login`");
                    }
                    // Refresh, then reconnect at once.
                    self.api.sessions().lock().await.refresh().await?;
                    continue;
                }
                close::TOO_MANY_CONNECTIONS => failures = failures.max(5),
                _ => {}
            }
            unauthorized_in_a_row = 0;
            let delay = backoff(failures);
            failures = failures.saturating_add(1);
            tracing::debug!(code, ?delay, "reconnecting");
            tokio::time::sleep(delay).await;
        }
    }

    /// One socket, from `ready` to its close.
    async fn session(
        &mut self,
        mut ws: Ws,
        handler: &mut dyn Handler,
        failures: &mut u32,
    ) -> anyhow::Result<End> {
        // `ready` first, or the close code that refuses us.
        let first = match self.next_frame(&mut ws).await {
            Frame::Text(raw) => raw,
            Frame::Closed(code) => return Ok(End::Closed(code)),
        };
        if first["op"] != "ready" {
            bail!("the control plane did not start with ready: {first}");
        }
        handler.record(&first);
        let attempts = *failures;
        *failures = 0;
        let reconnected = self.connected_once;
        self.connected_once = true;
        if reconnected {
            handler.record(&json!({ "client": "reconnected", "attempts": attempts + 1 }));
        }
        let on_screen = self.logs.keys().next().copied();
        send(
            &mut ws,
            &ClientOp::Presence(Presence {
                state: PresenceState::Foreground,
                thread_id: on_screen,
            }),
        )
        .await;
        let threads: Vec<Uuid> = self.logs.keys().copied().collect();
        for thread in threads {
            self.subscribe(&mut ws, thread, reconnected.then_some("reconnected"), handler)
                .await;
        }

        loop {
            let refresh_in = refresh_delay(&self.api).await;
            let frame = tokio::select! {
                frame = self.next_frame(&mut ws) => frame,
                () = tokio::time::sleep(refresh_in) => {
                    send_fresh_token(&self.api, &mut ws).await?;
                    continue;
                }
            };
            let raw = match frame {
                Frame::Text(raw) => raw,
                Frame::Closed(code) => return Ok(End::Closed(code)),
            };
            handler.record(&raw);
            if self.dispatch(&mut ws, raw, handler).await?.is_break() {
                let _ = ws.close(None).await;
                return Ok(End::Stop);
            }
        }
    }

    /// Sends `subscribe` for `thread` from its last applied `seq`; records
    /// `resubscribed` when `why` is given.
    async fn subscribe(&mut self, ws: &mut Ws, thread: Uuid, why: Option<&str>, handler: &mut dyn Handler) {
        let Some(log) = self.logs.get_mut(&thread) else {
            return;
        };
        let after_seq = log.subscribing();
        send(
            ws,
            &ClientOp::Subscribe(Subscribe {
                thread_id: thread,
                after_seq,
            }),
        )
        .await;
        if let Some(why) = why {
            handler.record(&json!({
                "client": "resubscribed", "thread_id": thread, "after_seq": after_seq, "why": why,
            }));
        }
    }

    async fn dispatch(
        &mut self,
        ws: &mut Ws,
        raw: Value,
        handler: &mut dyn Handler,
    ) -> anyhow::Result<ControlFlow<()>> {
        let msg: ServerMsg = match serde_json::from_value(raw) {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!(error = %e, "a server message that does not parse; ignored");
                return Ok(ControlFlow::Continue(()));
            }
        };
        match msg {
            ServerMsg::Baseline(b) => {
                if let Some(log) = self.logs.get_mut(&b.thread_id) {
                    log.on_baseline(b.thread);
                }
            }
            ServerMsg::Event(e) => {
                let thread = e.event.thread_id;
                let Some(log) = self.logs.get_mut(&thread) else {
                    return Ok(ControlFlow::Continue(()));
                };
                match log.on_event(e.event.clone()) {
                    EventOutcome::Applied => return Ok(handler.applied(log, &e.event)),
                    EventOutcome::Gap { expected, got } => {
                        handler.record(&json!({
                            "client": "gap", "thread_id": thread, "expected": expected, "got": got,
                        }));
                        self.subscribe(ws, thread, Some("gap"), handler).await;
                    }
                    EventOutcome::Duplicate | EventOutcome::Ignored => {}
                }
            }
            ServerMsg::CaughtUp(c) => {
                let thread = c.thread_id;
                if let Some(log) = self.logs.get_mut(&thread)
                    && let EventOutcome::Gap { expected, got } = log.on_caught_up(&c)
                {
                    handler.record(&json!({
                        "client": "gap", "thread_id": thread, "expected": expected, "got": got,
                    }));
                    self.subscribe(ws, thread, Some("gap"), handler).await;
                }
            }
            ServerMsg::Delta(d) => {
                if let Some(log) = self.logs.get_mut(&d.thread_id) {
                    let outcome = log.on_delta(&d);
                    handler.delta(log, &d, &outcome);
                }
            }
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread }) => {
                if let Some(log) = self.logs.get_mut(&thread.id) {
                    log.apply_thread(*thread);
                }
            }
            ServerMsg::ThreadPatch(ThreadPatch::Deleted { thread_id, .. }) => {
                // Nothing more will come for it; with nothing else followed,
                // following is over.
                if self.logs.remove(&thread_id).is_some() {
                    handler.record(&json!({ "client": "deleted", "thread_id": thread_id }));
                    if self.logs.is_empty() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
            }
            ServerMsg::Resync(r) => {
                if self
                    .catch_up_over_http(r.thread_id, r.last_seq, handler)
                    .await?
                    .is_break()
                {
                    return Ok(ControlFlow::Break(()));
                }
                self.subscribe(ws, r.thread_id, Some("resync"), handler).await;
            }
            ServerMsg::Error(e) => {
                let followed = e
                    .reference
                    .as_deref()
                    .and_then(|r| Uuid::parse_str(r).ok())
                    .is_some_and(|t| self.logs.contains_key(&t));
                if followed {
                    bail!("{} ({})", e.message, e.code.as_str());
                }
            }
            _ => {}
        }
        Ok(ControlFlow::Continue(()))
    }

    /// After `resync`: pages through the API up to `last_seq`, applying
    /// each event; each is recorded as an `event` with `"via": "api"`.
    async fn catch_up_over_http(
        &mut self,
        thread: Uuid,
        last_seq: i64,
        handler: &mut dyn Handler,
    ) -> anyhow::Result<ControlFlow<()>> {
        loop {
            let Some(after) = self.logs.get(&thread).map(|l| l.last_applied().unwrap_or(0)) else {
                return Ok(ControlFlow::Continue(()));
            };
            if after >= last_seq {
                return Ok(ControlFlow::Continue(()));
            }
            let page = self
                .api
                .events(
                    thread,
                    &EventsQuery {
                        after_seq: Some(after),
                        before_seq: None,
                        limit: Some(nanode_proto::client::EVENTS_PAGE_MAX),
                    },
                )
                .await?;
            if page.events.is_empty() {
                return Ok(ControlFlow::Continue(()));
            }
            let Some(log) = self.logs.get_mut(&thread) else {
                return Ok(ControlFlow::Continue(()));
            };
            for event in page.events {
                handler.record(&json!({ "op": "event", "event": event, "via": "api" }));
                if log.on_event(event.clone()) == EventOutcome::Applied
                    && handler.applied(log, &event).is_break()
                {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
    }

    async fn next_frame(&self, ws: &mut Ws) -> Frame {
        loop {
            let next = match tokio::time::timeout(SILENCE_LIMIT, ws.next()).await {
                Ok(next) => next,
                Err(_) => return Frame::Closed(1006),
            };
            match next {
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<Value>(text.as_str()) {
                    Ok(v) => return Frame::Text(v),
                    Err(e) => tracing::debug!(error = %e, "a text frame that is not JSON; ignored"),
                },
                Some(Ok(Message::Close(frame))) => {
                    return Frame::Closed(frame.map_or(1005, |f| u16::from(f.code)));
                }
                // Pings are answered by the socket library; binary frames
                // carry terminals, not followed here.
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Frame::Closed(1006),
            }
        }
    }
}

enum Frame {
    Text(Value),
    Closed(u16),
}

/// The socket's URL for `device_id`, from `NANODE_URL`.
fn ws_url(base: &url::Url, device_id: Uuid) -> anyhow::Result<String> {
    let mut url = base.clone();
    let scheme = match url.scheme() {
        "https" => "wss",
        "http" => "ws",
        other => bail!("NANODE_URL has an unknown scheme {other:?}"),
    };
    url.set_scheme(scheme)
        .map_err(|()| anyhow::anyhow!("cannot make a WebSocket URL from NANODE_URL"))?;
    url.set_path("/v1/ws");
    url.set_query(Some(&format!("device_id={device_id}")));
    Ok(url.to_string())
}

/// Opens the client socket as `device_id` with the current access token.
/// `None` when the connection could not be made (the caller backs off and
/// tries again); an error only when there is no session.
pub async fn connect(api: &Api, device_id: Uuid) -> anyhow::Result<Option<Ws>> {
    let token = api.sessions().lock().await.access_token().await?;
    let mut request = ws_url(api.base(), device_id)?.into_client_request()?;
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", token.expose())
            .parse()
            .context("the access token is not a valid header")?,
    );
    match tokio_tungstenite::connect_async(request).await {
        Ok((ws, _)) => Ok(Some(ws)),
        Err(e) => {
            tracing::debug!(error = %e, "could not connect");
            Ok(None)
        }
    }
}

/// How long until the socket's token should be replaced: a minute before
/// it expires, or halfway for a short-lived one.
pub async fn refresh_delay(api: &Api) -> Duration {
    let sessions = api.sessions().lock().await;
    let left =
        Duration::from_secs(u64::try_from(sessions.current().map_or(0, |s| s.expires_in())).unwrap_or(0));
    left.saturating_sub(REFRESH_MARGIN).max(left / 2)
}

/// Refreshes the session and gives the socket the new token (`auth`).
pub async fn send_fresh_token(api: &Api, ws: &mut Ws) -> anyhow::Result<()> {
    let token = {
        let mut sessions = api.sessions().lock().await;
        sessions.refresh().await?;
        sessions.access_token().await?
    };
    send(ws, &ClientOp::Auth(Auth { token })).await;
    Ok(())
}

/// Sends one op; a failed send shows up as the socket closing on the next
/// read.
pub async fn send(ws: &mut Ws, op: &ClientOp) {
    match serde_json::to_string(op) {
        Ok(text) => {
            // A failed send shows up as the socket closing on the next read.
            let _ = ws.send(Message::text(text)).await;
        }
        Err(e) => tracing::warn!(error = %e, "could not encode an op"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_starts_at_half_a_second_and_is_capped() {
        for _ in 0..50 {
            let first = backoff(0);
            assert!(
                first >= Duration::from_millis(250) && first <= BACKOFF_START,
                "{first:?}"
            );
            let late = backoff(30);
            assert!(late >= BACKOFF_MAX / 2 && late <= BACKOFF_MAX, "{late:?}");
        }
        assert!(backoff(3) <= Duration::from_secs(4));
    }
}
