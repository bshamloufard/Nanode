//! The live connection (client-protocol.md, WebSocket): connect, follow
//! threads with the gap-free opening sequence, resubscribe on a gap,
//! reconnect with backoff and resubscribe from the last applied `seq`,
//! refresh the token with `auth`, and act on close codes.
//!
//! What arrives is handed to a [`Handler`]: every message as received, with
//! the client's own records of what it did about it, for printing, and every
//! event once it is applied to the thread's [`ThreadLog`].

use std::collections::BTreeMap;
use std::ops::ControlFlow;

use anyhow::bail;
use nanode_proto::client::{ClientOp, Presence, PresenceState, ServerMsg, Subscribe, ThreadPatch};
use nanode_proto::events::{Delta, Event};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Api;
use crate::log::{DeltaOutcome, EventOutcome, ThreadLog};
use crate::socket::{self, Reconnect, Ws, next_text, refresh_delay, send, send_fresh_token};

/// What the connection reports to its user.
pub trait Handler {
    /// A text frame from the server, as received.
    fn received(&mut self, _text: &str) {}

    /// A socket's `ready`, or a record of the client's own (`gap`,
    /// `resubscribed`, `reconnected`, `deleted`, an event read over HTTP).
    fn record(&mut self, _record: &Value) {}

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
    /// The socket closed with this code ([`socket::LOST`] when it just went
    /// away).
    Closed(u16),
}

/// Follows threads over the client socket.
pub struct Connection {
    api: Api,
    device_id: Uuid,
    logs: BTreeMap<Uuid, ThreadLog>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("device_id", &self.device_id)
            .field("threads", &self.logs.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Connection {
    /// A connection for `device_id` that will follow nothing yet.
    pub fn new(api: Api, device_id: Uuid) -> Self {
        Self {
            api,
            device_id,
            logs: BTreeMap::new(),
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
        let mut reconnect = Reconnect::new("a newer connection from this device");
        loop {
            let end = match socket::connect(&self.api, self.device_id).await? {
                Some(ws) => self.session(ws, handler, &mut reconnect).await?,
                None => End::Closed(socket::LOST),
            };
            for log in self.logs.values_mut() {
                log.disconnected();
            }
            match end {
                End::Stop => return Ok(()),
                End::Closed(code) => reconnect.closed(&self.api, code).await?,
            }
        }
    }

    /// One socket, from `ready` to its close.
    async fn session(
        &mut self,
        mut ws: Ws,
        handler: &mut dyn Handler,
        reconnect: &mut Reconnect,
    ) -> anyhow::Result<End> {
        let ready = match socket::ready(&mut ws).await? {
            Ok(ready) => ready,
            Err(code) => return Ok(End::Closed(code)),
        };
        handler.record(&ready);
        let attempts = reconnect.opened();
        if let Some(attempts) = attempts {
            handler.record(&json!({ "client": "reconnected", "attempts": attempts }));
        }
        let why = attempts.map(|_| "reconnected");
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
            self.subscribe(&mut ws, thread, why, handler).await;
        }

        loop {
            let refresh_in = refresh_delay(&self.api).await;
            let text = tokio::select! {
                text = next_text(&mut ws) => text,
                () = tokio::time::sleep(refresh_in) => {
                    send_fresh_token(&self.api, &mut ws).await?;
                    continue;
                }
            };
            let text = match text {
                Ok(text) => text,
                Err(code) => return Ok(End::Closed(code)),
            };
            handler.received(&text);
            if self.dispatch(&mut ws, &text, handler).await?.is_break() {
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
        text: &str,
        handler: &mut dyn Handler,
    ) -> anyhow::Result<ControlFlow<()>> {
        let msg: ServerMsg = match serde_json::from_str(text) {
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
                match log.on_event(&e.event) {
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
            let page = self.api.events_after(thread, after).await?;
            if page.events.is_empty() {
                return Ok(ControlFlow::Continue(()));
            }
            let Some(log) = self.logs.get_mut(&thread) else {
                return Ok(ControlFlow::Continue(()));
            };
            for event in page.events {
                handler.record(&json!({ "op": "event", "event": event, "via": "api" }));
                if log.on_event(&event) == EventOutcome::Applied && handler.applied(log, &event).is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
    }
}
