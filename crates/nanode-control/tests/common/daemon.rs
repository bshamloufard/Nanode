//! A daemon's connection, driven by hand, and the messages one sends.

use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use nanode_proto::common::{ControlHolder, DesktopInfo, ErrorInfo};
use nanode_proto::daemon::{
    CapsuleCommit, ControlCall, ControlToDaemon, DaemonCall, DaemonEvent, DaemonRequest, DaemonToControl,
    HarnessInfo, HarnessStatus, Hello, Response, StartKind, Status, Welcome,
};
use nanode_sandbox::BootFile;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use super::sockets::{Ws, frame_within, read_frame, read_text, ws_connect};
use super::{Frame, Read, TestApp, WAIT, manifest};

/// A daemon's connection.
pub struct DaemonConn {
    ws: Ws,
}

pub fn hello(boot_id: Uuid, last_input_seq: i64, next_event_n: i64, turn_id: Option<Uuid>) -> Hello {
    Hello {
        protocol: 1,
        daemon_version: "0.1.0".to_owned(),
        boot_id,
        harness: HarnessInfo {
            name: "pi".to_owned(),
            version: "0".to_owned(),
        },
        start: StartKind::Fresh,
        last_input_seq,
        next_event_n,
        turn_id,
        open_approvals: Vec::new(),
        capabilities: Vec::new(),
    }
}

pub fn status(turn_id: Option<Uuid>, last_input_seq: i64) -> Status {
    Status {
        turn_id,
        last_input_seq,
        last_activity_at: Utc::now(),
        terminals: Vec::new(),
        tasks: Vec::new(),
        desktop: DesktopInfo {
            running: false,
            control: ControlHolder::Agent,
        },
        dirty: false,
        harness: HarnessStatus::Running,
    }
}

/// A daemon event with raw data.
pub fn ev(n: i64, event_type: &str, turn_id: Option<Uuid>, data: Value) -> DaemonToControl {
    DaemonToControl::Event(DaemonEvent {
        n,
        ts: Utc::now(),
        event_type: event_type.to_owned(),
        turn_id,
        data,
    })
}

pub fn turn_started(n: i64, turn: Uuid, input_seqs: &[i64]) -> DaemonToControl {
    ev(
        n,
        "turn.started",
        Some(turn),
        json!({ "trigger": "user", "input_seqs": input_seqs }),
    )
}

pub fn turn_completed(n: i64, turn: Uuid) -> DaemonToControl {
    ev(
        n,
        "turn.completed",
        Some(turn),
        json!({ "status": "completed", "duration_ms": 5 }),
    )
}

pub fn item(n: i64, event_type: &str, turn: Uuid, id: &str, text: &str) -> DaemonToControl {
    ev(
        n,
        event_type,
        Some(turn),
        json!({ "item": { "id": id, "title": "Message", "kind": "agent_message", "text": text } }),
    )
}

/// The code of a refused request; `None` when it was done.
pub fn error_code(res: &Response) -> Option<String> {
    res.error.as_ref().map(|e| e.code.as_str().to_owned())
}

impl DaemonConn {
    /// Open `/v1/daemon/ws`. `Err` is the close code when the server
    /// refuses before `hello`.
    pub async fn connect(app: &TestApp, token: Option<&str>) -> Result<Self, u16> {
        let mut ws = ws_connect(&app.ws_url("/v1/daemon/ws"), token).await;
        // A refusal closes at once. An accepted connection waits for hello
        // and answers a ping meanwhile, so whichever frame comes first tells.
        ws.send(Message::Ping(Bytes::new())).await.expect("ping");
        let first = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("accepted or refused in time");
        match first {
            Some(Ok(Message::Pong(_))) => Ok(Self { ws }),
            Some(Ok(Message::Close(frame))) => Err(frame.map_or(1005, |f| u16::from(f.code))),
            other => panic!("unexpected frame before hello: {other:?}"),
        }
    }

    pub async fn send(&mut self, msg: &DaemonToControl) {
        let text = serde_json::to_string(msg).expect("encode");
        self.ws.send(Message::text(text)).await.expect("send");
    }

    pub async fn send_raw(&mut self, text: &str) {
        self.ws.send(Message::text(text.to_owned())).await.expect("send");
    }

    pub async fn read(&mut self) -> Read<ControlToDaemon> {
        match read_text(&mut self.ws).await {
            Read::Msg(t) => Read::Msg(serde_json::from_str(&t).expect("control message")),
            Read::Closed(c) => Read::Closed(c),
        }
    }

    pub async fn recv(&mut self) -> ControlToDaemon {
        match self.read().await {
            Read::Msg(m) => m,
            Read::Closed(c) => panic!("daemon socket closed with {c}"),
        }
    }

    /// Wait for the close; messages before it are skipped.
    pub async fn closed(&mut self) -> u16 {
        loop {
            if let Read::Closed(c) = self.read().await {
                return c;
            }
        }
    }

    /// Every message that arrives within `dur` (stopping at a close).
    pub async fn drain(&mut self, dur: Duration) -> Vec<ControlToDaemon> {
        let mut out = Vec::new();
        let end = tokio::time::Instant::now() + dur;
        loop {
            match tokio::time::timeout_at(end, self.ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => {
                    out.push(serde_json::from_str(&t).expect("control message"));
                }
                Ok(Some(Ok(Message::Close(_))) | Some(Err(_)) | None) | Err(_) => return out,
                Ok(Some(Ok(_))) => {}
            }
        }
    }

    /// Connect with a boot file's token and say hello, as the daemon of a
    /// machine that starts afresh does.
    pub async fn booted(app: &TestApp, boot: &BootFile) -> (Self, Welcome) {
        let mut daemon = Self::connect(app, Some(&boot.boot_token))
            .await
            .expect("daemon accepted");
        let welcome = daemon.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
        (daemon, welcome)
    }

    pub async fn hello(&mut self, h: Hello) -> Welcome {
        self.send(&DaemonToControl::Hello(h)).await;
        match self.recv().await {
            ControlToDaemon::Welcome(w) => w,
            other => panic!("expected welcome, got {other:?}"),
        }
    }

    /// Read until a message `pick` accepts.
    pub async fn until<T>(&mut self, mut pick: impl FnMut(&ControlToDaemon) -> Option<T>) -> T {
        loop {
            let msg = self.recv().await;
            if let Some(t) = pick(&msg) {
                return t;
            }
        }
    }

    /// The next input delivered: its `seq`.
    pub async fn next_input(&mut self) -> i64 {
        self.until(|m| match m {
            ControlToDaemon::Input(i) => Some(i.seq),
            _ => None,
        })
        .await
    }

    /// Send the request `call` and wait for its answer.
    pub async fn request(&mut self, id: u64, key: &str, call: DaemonCall) -> Response {
        self.send(&DaemonToControl::Req(DaemonRequest {
            id,
            key: key.to_owned(),
            call,
        }))
        .await;
        self.response(id).await
    }

    /// [`DaemonConn::request`] with the params as JSON, which may say what
    /// the wire types cannot.
    pub async fn request_json(&mut self, id: u64, key: &str, method: &str, params: Value) -> Response {
        let request = json!({ "t": "req", "id": id, "key": key, "method": method, "params": params });
        self.send_raw(&request.to_string()).await;
        self.response(id).await
    }

    /// Wait for the answer to request `id`.
    pub async fn response(&mut self, id: u64) -> Response {
        self.until(|m| match m {
            ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
            _ => None,
        })
        .await
    }

    /// The next request made of the daemon: its id and what it asks.
    pub async fn next_call(&mut self) -> (u64, ControlCall) {
        self.until(|m| match m {
            ControlToDaemon::Req(r) => Some((r.id, r.call.clone())),
            _ => None,
        })
        .await
    }

    /// Nothing is asked of the daemon for a while.
    pub async fn no_call(&mut self) {
        let mut seen = self.drain(Duration::from_millis(200)).await;
        seen.retain(|m| matches!(m, ControlToDaemon::Req(_)));
        assert!(seen.is_empty(), "{seen:?}");
    }

    /// Answer request `id` with `result`.
    pub async fn answer(&mut self, id: u64, result: Value) {
        self.send(&DaemonToControl::Res(Response {
            id,
            ok: true,
            result: Some(result),
            error: None,
        }))
        .await;
    }

    /// Refuse request `id`.
    pub async fn refuse(&mut self, id: u64, code: &str, message: &str) {
        let error = ErrorInfo::new(code, message);
        self.send(&DaemonToControl::Res(Response::failure(id, error)))
            .await;
    }

    /// Wait for `capsule.write` and answer it. With `commit`, commit the
    /// fixture manifest (input mark `mark`) first, as a daemon writing a
    /// capsule does; without, answer that the capsule failed. Returns the
    /// `n` committed.
    pub async fn write_capsule(&mut self, thread: Uuid, commit: bool, mark: i64) -> Option<i64> {
        let id = self
            .until(|m| match m {
                ControlToDaemon::Req(r) if matches!(r.call, ControlCall::CapsuleWrite(_)) => Some(r.id),
                _ => None,
            })
            .await;
        if !commit {
            self.refuse(id, nanode_proto::codes::UNAVAILABLE, "scripted capsule failure")
                .await;
            return None;
        }
        let n = self.commit_capsule(thread, mark).await;
        self.answer(id, json!({ "capsule_n": n, "skipped": false })).await;
        Some(n)
    }

    /// `capsule.commit` of the fixture manifest; returns the `n` assigned.
    pub async fn commit_capsule(&mut self, thread: Uuid, mark: i64) -> i64 {
        let req_id = 9000 + u64::from(Uuid::new_v4().as_u128() as u16);
        let manifest = manifest(thread, None, mark);
        let commit = DaemonCall::CapsuleCommit(CapsuleCommit { manifest });
        let res = self
            .request(req_id, &format!("cap-{req_id}-commit"), commit)
            .await;
        assert!(res.ok, "capsule.commit refused: {:?}", res.error);
        res.result.as_ref().unwrap()["capsule_n"]
            .as_i64()
            .expect("capsule_n")
    }

    /// Send an event and return its ack's seq.
    pub async fn event(&mut self, msg: DaemonToControl) -> Option<i64> {
        let n = match &msg {
            DaemonToControl::Event(e) => e.n,
            _ => panic!("not an event"),
        };
        self.send(&msg).await;
        self.until(|m| match m {
            ControlToDaemon::EventAck(a) if a.n == n => Some(a.seq),
            _ => None,
        })
        .await
    }

    pub async fn send_binary(&mut self, bytes: Vec<u8>) {
        self.ws.send(Message::binary(bytes)).await.expect("send");
    }

    /// The next frame, text or binary.
    pub async fn frame(&mut self) -> Frame {
        read_frame(&mut self.ws).await
    }

    /// The next frame within `dur`, or `None`.
    pub async fn frame_within(&mut self, dur: Duration) -> Option<Frame> {
        frame_within(&mut self.ws, dur).await
    }

    /// Close the connection from the daemon's side.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}
