//! One connection's loop: commands from the hub, messages from the daemon, and
//! the clocks beside them.

use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket};
use futures_util::{SinkExt, StreamExt};
use nanode_proto::ErrorCode;
use nanode_proto::common::ErrorInfo;
use nanode_proto::daemon::{
    ControlCall, ControlRequest, ControlToDaemon, DaemonToControl, Hello, Response, close,
};
use serde_json::Value;
use tokio::sync::mpsc;

use super::{Close, DELTA_MIN_BYTES, Session, Sink, send};
use crate::hub::DaemonCmd;

impl Session {
    pub(super) async fn serve(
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

    /// Send a control-plane request whose answer nobody waits for.
    pub(super) async fn notify(&mut self, sink: &mut Sink, call: ControlCall) -> Result<(), Close> {
        self.next_request += 1;
        let id = self.next_request;
        send(sink, &ControlToDaemon::Req(ControlRequest { id, call })).await
    }
}
