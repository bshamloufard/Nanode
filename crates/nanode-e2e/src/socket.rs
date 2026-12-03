//! A client socket (`GET /v1/ws`) the way the app holds one: it states its
//! `presence`, and every message the server sends is kept for the test to
//! look at. The command-line client never sends `presence`, so a test that
//! needs a device in the foreground uses this.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::stream::SplitSink;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How long the server has to answer a `ping`.
const SYNC_LIMIT: Duration = Duration::from_secs(10);

/// An open client socket. Dropping it closes the connection.
pub struct Socket {
    device_id: Uuid,
    sink: tokio::sync::Mutex<SplitSink<Ws, Message>>,
    received: Arc<Mutex<Vec<Value>>>,
    count: watch::Receiver<usize>,
    reader: JoinHandle<()>,
}

impl std::fmt::Debug for Socket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Socket")
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

fn lock(v: &Mutex<Vec<Value>>) -> MutexGuard<'_, Vec<Value>> {
    v.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Socket {
    /// Opens `<base>/v1/ws?device_id=<device_id>` with `token` and waits
    /// for `ready`.
    pub async fn open(base: &str, token: &str, device_id: Uuid) -> anyhow::Result<Self> {
        let url = format!("{}/v1/ws?device_id={device_id}", base.replacen("http", "ws", 1));
        let mut request = url.into_client_request()?;
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse()?);
        let (ws, _) = tokio_tungstenite::connect_async(request).await?;
        let (sink, mut stream) = ws.split();
        let received = Arc::new(Mutex::new(Vec::new()));
        let (count_tx, count) = watch::channel(0);
        let kept = received.clone();
        let reader = tokio::spawn(async move {
            while let Some(Ok(frame)) = stream.next().await {
                if let Message::Text(text) = frame
                    && let Ok(value) = serde_json::from_str::<Value>(&text)
                {
                    let n = {
                        let mut kept = lock(&kept);
                        kept.push(value);
                        kept.len()
                    };
                    let _ = count_tx.send(n);
                }
            }
        });
        let socket = Self {
            device_id,
            sink: tokio::sync::Mutex::new(sink),
            received,
            count,
            reader,
        };
        socket
            .wait_for(SYNC_LIMIT, "ready", |m| m["op"] == "ready")
            .await?;
        Ok(socket)
    }

    /// The device this socket names.
    pub fn device_id(&self) -> Uuid {
        self.device_id
    }

    /// Sends one message.
    pub async fn send(&self, message: Value) -> anyhow::Result<()> {
        self.sink
            .lock()
            .await
            .send(Message::text(message.to_string()))
            .await?;
        Ok(())
    }

    /// Sends a `ping` and waits for its `pong`: everything sent before it
    /// has been applied by the server.
    pub async fn sync(&self) -> anyhow::Result<()> {
        let t = Uuid::new_v4().to_string();
        self.send(json!({ "op": "ping", "t": t })).await?;
        self.wait_for(SYNC_LIMIT, "pong", |m| m["op"] == "pong" && m["t"] == t.as_str())
            .await?;
        Ok(())
    }

    /// States `presence` (`foreground` on `thread`, or `background`) and
    /// waits until the server has applied it.
    pub async fn presence(&self, foreground_on: Option<Uuid>) -> anyhow::Result<()> {
        let presence = match foreground_on {
            Some(thread) => json!({ "op": "presence", "state": "foreground", "thread_id": thread }),
            None => json!({ "op": "presence", "state": "background" }),
        };
        self.send(presence).await?;
        self.sync().await
    }

    /// Every message received so far, in order.
    pub fn received(&self) -> Vec<Value> {
        lock(&self.received).clone()
    }

    /// The `thread` of every `thread.patch` received so far for
    /// `thread_id`, in order.
    pub fn patches(&self, thread_id: Uuid) -> Vec<Value> {
        let id = thread_id.to_string();
        lock(&self.received)
            .iter()
            .filter(|m| m["op"] == "thread.patch" && m["thread"]["id"] == id.as_str())
            .map(|m| m["thread"].clone())
            .collect()
    }

    /// Waits until a message `pick` accepts has arrived (already or later)
    /// and returns it; an error after `limit`.
    pub async fn wait_for(
        &self,
        limit: Duration,
        what: &str,
        pick: impl Fn(&Value) -> bool,
    ) -> anyhow::Result<Value> {
        let mut count = self.count.clone();
        let found = tokio::time::timeout(limit, async {
            loop {
                if let Some(m) = lock(&self.received).iter().find(|m| pick(m)) {
                    return Some(m.clone());
                }
                if count.changed().await.is_err() {
                    // The connection is gone; look once more.
                    return lock(&self.received).iter().find(|m| pick(m)).cloned();
                }
            }
        })
        .await;
        match found {
            Ok(Some(m)) => Ok(m),
            Ok(None) => anyhow::bail!("the socket closed before {what}"),
            Err(_) => anyhow::bail!("no {what} within {limit:?}"),
        }
    }

    /// Closes the connection.
    pub async fn close(self) {
        let _ = self.sink.lock().await.close().await;
        self.reader.abort();
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.reader.abort();
    }
}
