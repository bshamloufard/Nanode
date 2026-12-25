//! Closing a web socket, the same way on the client's side and the daemon's.

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes};
use futures_util::{Sink, SinkExt as _};

/// Send the close frame. A peer that is gone already is closed all the same.
pub(crate) async fn send_close<S: Sink<Message> + Unpin>(socket: &mut S, code: u16, reason: &'static str) {
    let frame = CloseFrame {
        code,
        reason: Utf8Bytes::from_static(reason),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}
