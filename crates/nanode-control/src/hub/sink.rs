//! What one client socket is sent: a bounded queue the hub fills and the
//! socket's writer empties. A client that falls behind is closed, never waited
//! for.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use axum::extract::ws::Utf8Bytes;
use serde::Serialize;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{SocketId, next_id};

/// Closes a socket with a code; the first code wins.
#[derive(Debug, Default)]
pub struct Closer {
    token: CancellationToken,
    code: OnceLock<u16>,
}

impl Closer {
    /// Ask the socket to close with `code`.
    pub fn close(&self, code: u16) {
        let _ = self.code.set(code);
        self.token.cancel();
    }

    /// The code asked for, once closed.
    pub fn code(&self) -> Option<u16> {
        self.code.get().copied()
    }

    /// Resolves when a close is asked for.
    pub async fn closed(&self) {
        self.token.cancelled().await;
    }
}

/// The most terminal output bytes queued for one client socket. Past it
/// the socket is closed with 4408, as for a full queue.
pub const MAX_QUEUED_BINARY_BYTES: usize = 4 * 1024 * 1024;

/// A frame queued for a client socket.
#[derive(Debug)]
pub enum Outbound {
    /// A JSON message. Its bytes are shared by every socket it goes to.
    Text(Utf8Bytes),
    /// A terminal output frame, header included.
    Binary(bytes::Bytes),
}

/// The receiving end of a client socket's queue.
#[derive(Debug)]
pub struct ClientQueue {
    rx: mpsc::Receiver<Outbound>,
    binary_bytes: Arc<AtomicUsize>,
}

impl ClientQueue {
    /// The next frame to write; `None` once every sender is gone.
    pub async fn recv(&mut self) -> Option<Outbound> {
        let frame = self.rx.recv().await?;
        Some(self.taken(frame))
    }

    /// The next frame to write if one is queued already.
    pub fn try_recv(&mut self) -> Option<Outbound> {
        let frame = self.rx.try_recv().ok()?;
        Some(self.taken(frame))
    }

    fn taken(&self, frame: Outbound) -> Outbound {
        if let Outbound::Binary(bytes) = &frame {
            self.binary_bytes.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
        frame
    }
}

/// The sending half of a client socket: a bounded queue of frames. A
/// socket whose queue is full, or holds more than
/// [`MAX_QUEUED_BINARY_BYTES`] of terminal output, is closed with 4408
/// (client too slow).
#[derive(Debug, Clone)]
pub struct ClientSink {
    /// The socket.
    pub id: SocketId,
    /// Its user.
    pub user_id: Uuid,
    tx: mpsc::Sender<Outbound>,
    binary_bytes: Arc<AtomicUsize>,
    closer: Arc<Closer>,
}

impl ClientSink {
    /// A sink and the queue's receiving end.
    pub fn new(user_id: Uuid, capacity: usize) -> (Self, ClientQueue, Arc<Closer>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let closer = Arc::new(Closer::default());
        let binary_bytes = Arc::new(AtomicUsize::new(0));
        (
            Self {
                id: next_id(),
                user_id,
                tx,
                binary_bytes: binary_bytes.clone(),
                closer: closer.clone(),
            },
            ClientQueue { rx, binary_bytes },
            closer,
        )
    }

    /// Queue a frame; a full queue closes the socket with 4408.
    pub fn send_text(&self, text: Utf8Bytes) {
        if self.closer.code().is_some() {
            return;
        }
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(Outbound::Text(text)) {
            self.too_slow();
        }
    }

    /// Queue a terminal output frame; a full queue, or one past
    /// [`MAX_QUEUED_BINARY_BYTES`], closes the socket with 4408.
    pub fn send_binary(&self, frame: bytes::Bytes) {
        if self.closer.code().is_some() {
            return;
        }
        let len = frame.len();
        let queued = self.binary_bytes.fetch_add(len, Ordering::Relaxed) + len;
        if queued > MAX_QUEUED_BINARY_BYTES {
            self.binary_bytes.fetch_sub(len, Ordering::Relaxed);
            self.too_slow();
            return;
        }
        if let Err(e) = self.tx.try_send(Outbound::Binary(frame)) {
            self.binary_bytes.fetch_sub(len, Ordering::Relaxed);
            if matches!(e, mpsc::error::TrySendError::Full(_)) {
                self.too_slow();
            }
        }
    }

    fn too_slow(&self) {
        tracing::info!(socket = self.id, "client too slow, closing");
        self.closer.close(nanode_proto::client::close::TOO_SLOW);
    }

    /// Queue a server message.
    pub fn send(&self, msg: &impl Serialize) {
        if let Some(text) = encode(msg) {
            self.send_text(text);
        }
    }

    /// Ask the socket to close.
    pub fn close(&self, code: u16) {
        self.closer.close(code);
    }

    /// Resolves when the socket is asked to close.
    pub async fn closed(&self) {
        self.closer.closed().await;
    }

    /// Whether the socket has been asked to close.
    pub fn is_closed(&self) -> bool {
        self.closer.code().is_some()
    }
}

/// Serialise a server message once, for any number of sockets.
pub fn encode(msg: &impl Serialize) -> Option<Utf8Bytes> {
    match serde_json::to_string(msg) {
        Ok(s) => Some(Utf8Bytes::from(s)),
        Err(e) => {
            tracing::error!(error = %e, "could not serialise a server message");
            None
        }
    }
}
