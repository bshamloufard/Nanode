//! A client's socket, which speaks the wire types.

use std::time::Duration;

use futures_util::SinkExt;
use nanode_proto::client::{ClientOp, ServerMsg};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use super::sockets::{Ws, frame_within, read_frame, read_text, ws_connect};
use super::{Frame, Read, TestApp};

/// A client's socket.
pub struct ClientConn {
    ws: Ws,
}

impl ClientConn {
    pub async fn connect(app: &TestApp, token: Option<&str>, device: Option<Uuid>) -> Self {
        let path = match device {
            Some(d) => format!("/v1/ws?device_id={d}"),
            None => "/v1/ws".to_owned(),
        };
        Self {
            ws: ws_connect(&app.ws_url(&path), token).await,
        }
    }

    /// Connect and read `ready`.
    pub async fn open(app: &TestApp, token: &str) -> Self {
        let mut c = Self::connect(app, Some(token), Some(Uuid::new_v4())).await;
        match c.recv().await {
            ServerMsg::Ready(_) => c,
            other => panic!("expected ready, got {other:?}"),
        }
    }

    pub async fn send(&mut self, op: &ClientOp) {
        let text = serde_json::to_string(op).expect("encode");
        self.ws.send(Message::text(text)).await.expect("send");
    }

    pub async fn send_json(&mut self, v: Value) {
        self.ws.send(Message::text(v.to_string())).await.expect("send");
    }

    pub async fn read(&mut self) -> Read<ServerMsg> {
        match read_text(&mut self.ws).await {
            Read::Msg(t) => Read::Msg(serde_json::from_str(&t).expect("server message")),
            Read::Closed(c) => Read::Closed(c),
        }
    }

    pub async fn recv(&mut self) -> ServerMsg {
        match self.read().await {
            Read::Msg(m) => m,
            Read::Closed(c) => panic!("client socket closed with {c}"),
        }
    }

    /// Next message other than `thread.patch`.
    pub async fn recv_skip_patches(&mut self) -> ServerMsg {
        loop {
            match self.recv().await {
                ServerMsg::ThreadPatch(_) => {}
                m => return m,
            }
        }
    }

    pub async fn closed(&mut self) -> u16 {
        loop {
            if let Read::Closed(c) = self.read().await {
                return c;
            }
        }
    }

    pub async fn until<T>(&mut self, mut pick: impl FnMut(&ServerMsg) -> Option<T>) -> T {
        loop {
            let msg = self.recv().await;
            if let Some(t) = pick(&msg) {
                return t;
            }
        }
    }
}

impl ClientConn {
    pub async fn send_binary(&mut self, bytes: Vec<u8>) {
        self.ws.send(Message::binary(bytes)).await.expect("send");
    }

    /// Send without failing the test when the server has closed.
    pub async fn try_send_binary(&mut self, bytes: Vec<u8>) -> bool {
        self.ws.send(Message::binary(bytes)).await.is_ok()
    }

    /// The next frame, text or binary.
    pub async fn frame(&mut self) -> Frame {
        read_frame(&mut self.ws).await
    }

    /// The next frame within `dur`, or `None`.
    pub async fn frame_within(&mut self, dur: Duration) -> Option<Frame> {
        frame_within(&mut self.ws, dur).await
    }

    /// Close the socket from the client's side.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}
