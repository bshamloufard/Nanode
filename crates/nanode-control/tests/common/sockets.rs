//! What a daemon's and a client's test connections share: the upgrade, and
//! reading frames with a limit.

use std::time::Duration;

use futures_util::StreamExt;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::WAIT;

/// The close code of a machine or a service that goes away.
pub const GOING_AWAY: u16 = 1001;

pub(super) type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(super) async fn ws_connect(url: &str, token: Option<&str>) -> Ws {
    let mut req = url.into_client_request().expect("request");
    if let Some(token) = token {
        req.headers_mut().insert(
            "authorization",
            format!("Bearer {token}").parse().expect("header"),
        );
    }
    let (ws, _) = tokio_tungstenite::connect_async(req).await.expect("upgrade");
    ws
}

/// What a socket read gave.
#[derive(Debug)]
pub enum Read<T> {
    Msg(T),
    Closed(u16),
}

pub(super) async fn read_text(ws: &mut Ws) -> Read<String> {
    loop {
        let frame = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("frame in time");
        match frame {
            Some(Ok(Message::Text(t))) => return Read::Msg(t.to_string()),
            Some(Ok(Message::Close(frame))) => {
                return Read::Closed(frame.map_or(1005, |f| u16::from(f.code)));
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Read::Closed(1006),
        }
    }
}

/// Any frame a socket gave, pings and pongs left out.
#[derive(Debug)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
    Closed(u16),
}

pub(super) async fn read_frame(ws: &mut Ws) -> Frame {
    loop {
        let frame = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("frame in time");
        match frame {
            Some(Ok(Message::Text(t))) => return Frame::Text(t.to_string()),
            Some(Ok(Message::Binary(b))) => return Frame::Binary(b.to_vec()),
            Some(Ok(Message::Close(frame))) => {
                return Frame::Closed(frame.map_or(1005, |f| u16::from(f.code)));
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Frame::Closed(1006),
        }
    }
}

/// The next frame within `dur`, or `None`.
pub(super) async fn frame_within(ws: &mut Ws, dur: Duration) -> Option<Frame> {
    tokio::time::timeout(dur, read_frame(ws)).await.ok()
}
