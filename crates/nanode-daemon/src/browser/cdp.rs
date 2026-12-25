//! A Chrome DevTools Protocol connection over the browser's debugging pipe
//! (`--remote-debugging-pipe`): JSON messages, each ended by a NUL byte,
//! written to the browser's fd 3 and read from its fd 4. No port is opened,
//! so nothing else on the machine, a web page included, can reach it.
//!
//! Commands to a page carry the `sessionId` of a flat session
//! (`Target.attachToTarget` with `flatten`). Events go to every subscriber;
//! one that falls behind loses the oldest.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::sync::lock;

/// The largest message read from the browser. A larger one (a page with an
/// enormous accessibility tree) is skipped and every call waiting fails.
pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;

/// How long a command waits for its answer unless told otherwise.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// An event from the browser.
#[derive(Clone, Debug)]
pub struct Event {
    /// The flat session it came from; `None` for the browser's own.
    pub session: Option<String>,
    pub method: String,
    pub params: Value,
}

type Waiters = Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>;

/// One connection to one browser. Cheap to clone.
#[derive(Clone)]
pub struct Cdp {
    writer: mpsc::UnboundedSender<Vec<u8>>,
    waiting: Arc<Waiters>,
    next_id: Arc<AtomicU64>,
    events: broadcast::Sender<Event>,
}

impl Cdp {
    /// Starts reading `from` (the browser's fd 4) and writing `to` (its
    /// fd 3).
    pub fn new<R, W>(from: R, to: W) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (writer, mut outgoing) = mpsc::unbounded_channel::<Vec<u8>>();
        let waiting: Arc<Waiters> = Arc::default();
        let (events, _) = broadcast::channel(256);
        tokio::spawn(async move {
            let mut to = to;
            while let Some(mut message) = outgoing.recv().await {
                message.push(0);
                if to.write_all(&message).await.is_err() || to.flush().await.is_err() {
                    return;
                }
            }
        });
        let reader_waiting = waiting.clone();
        let reader_events = events.clone();
        tokio::spawn(async move {
            read_loop(from, &reader_waiting, &reader_events).await;
            // The browser is gone: nothing more will be answered.
            fail_all(&reader_waiting, "the browser closed its debugging connection");
        });
        Self {
            writer,
            waiting,
            next_id: Arc::new(AtomicU64::new(1)),
            events,
        }
    }

    /// Sends a command and waits up to [`CALL_TIMEOUT`] for its result.
    pub async fn call(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value, String> {
        self.call_within(session, method, params, CALL_TIMEOUT).await
    }

    /// Sends a command and waits up to `timeout` for its result.
    pub async fn call_within(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = Value::String(session.to_owned());
        }
        let (tx, rx) = oneshot::channel();
        lock(&self.waiting).insert(id, tx);
        let bytes = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
        if self.writer.send(bytes).is_err() {
            lock(&self.waiting).remove(&id);
            return Err("the browser is not running".to_owned());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(answer)) => answer.map_err(|e| format!("{method}: {e}")),
            Ok(Err(_)) => Err("the browser is not running".to_owned()),
            Err(_) => {
                lock(&self.waiting).remove(&id);
                Err(format!("{method} got no answer in {} s", timeout.as_secs()))
            }
        }
    }

    /// Events from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

fn fail_all(waiting: &Waiters, why: &str) {
    for (_, tx) in lock(waiting).drain() {
        let _ = tx.send(Err(why.to_owned()));
    }
}

async fn read_loop<R: AsyncRead + Unpin>(from: R, waiting: &Waiters, events: &broadcast::Sender<Event>) {
    let mut reader = BufReader::new(from);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        // One byte over the limit tells an oversized message from one that
        // fits exactly.
        let limit = (MAX_MESSAGE + 1) as u64;
        match (&mut reader).take(limit).read_until(0, &mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if buf.last() != Some(&0) {
            if buf.len() <= MAX_MESSAGE {
                return; // The end of the stream, mid-message.
            }
            // Too large: skip to its end. Its id is unknown, so every call
            // waiting is failed.
            tracing::warn!("the browser sent a message over {MAX_MESSAGE} bytes; skipped");
            fail_all(waiting, "the browser's answer was too large");
            let mut sink = Vec::new();
            loop {
                sink.clear();
                match (&mut reader).take(1024 * 1024).read_until(0, &mut sink).await {
                    Ok(0) | Err(_) => return,
                    Ok(_) if sink.last() == Some(&0) => break,
                    Ok(_) => {}
                }
            }
            continue;
        }
        buf.pop();
        let Ok(message) = serde_json::from_slice::<Value>(&buf) else {
            tracing::debug!("an unreadable message from the browser");
            continue;
        };
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let Some(tx) = lock(waiting).remove(&id) else {
                continue;
            };
            let answer = match message.get("error") {
                Some(error) => Err(error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("an error without a message")
                    .to_owned()),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(answer);
        } else if let Some(method) = message.get("method").and_then(Value::as_str) {
            let _ = events.send(Event {
                session: message
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                method: method.to_owned(),
                params: message.get("params").cloned().unwrap_or(Value::Null),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in browser on the other end of two in-memory pipes.
    fn pair() -> (Cdp, tokio::io::DuplexStream, tokio::io::DuplexStream) {
        let (to_browser, browser_reads) = tokio::io::duplex(1 << 16);
        let (browser_writes, from_browser) = tokio::io::duplex(1 << 16);
        (Cdp::new(from_browser, to_browser), browser_reads, browser_writes)
    }

    async fn read_message(from: &mut tokio::io::DuplexStream) -> Value {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            from.read_exact(&mut byte).await.expect("read");
            if byte[0] == 0 {
                break;
            }
            buf.push(byte[0]);
        }
        serde_json::from_slice(&buf).expect("json")
    }

    #[tokio::test]
    async fn a_call_is_answered_by_id_and_events_are_delivered() {
        let (cdp, mut reads, mut writes) = pair();
        let mut events = cdp.subscribe();
        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move {
                cdp.call(Some("s1"), "Page.navigate", json!({"url": "about:blank"}))
                    .await
            }
        });
        let sent = read_message(&mut reads).await;
        assert_eq!(sent["method"], "Page.navigate");
        assert_eq!(sent["sessionId"], "s1");
        let id = sent["id"].as_u64().unwrap();
        writes
            .write_all(b"{\"method\":\"Page.loadEventFired\",\"sessionId\":\"s1\",\"params\":{}}\0")
            .await
            .unwrap();
        writes
            .write_all(format!("{{\"id\":{id},\"result\":{{\"frameId\":\"f\"}}}}\0").as_bytes())
            .await
            .unwrap();
        assert_eq!(call.await.unwrap().unwrap()["frameId"], "f");
        let event = events.recv().await.unwrap();
        assert_eq!(event.method, "Page.loadEventFired");
        assert_eq!(event.session.as_deref(), Some("s1"));
    }

    /// How long an answer of 8 MB (a page's accessibility tree) takes from
    /// the pipe to the caller. Prints its number:
    /// `cargo test --release -p nanode-daemon cdp -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "prints timings; run it by name, in release"]
    async fn timing_a_large_answer() {
        let (cdp, mut reads, mut writes) = pair();
        let node = "{\"nodeId\":\"1\",\"role\":{\"type\":\"role\",\"value\":\"link\"},\"childIds\":[\"2\"]}";
        let nodes = vec![node; 8_000_000 / node.len()].join(",");
        tokio::spawn(async move {
            loop {
                let id = read_message(&mut reads).await["id"].clone();
                let answer = format!("{{\"id\":{id},\"result\":{{\"nodes\":[{nodes}]}}}}\0");
                writes.write_all(answer.as_bytes()).await.expect("write");
            }
        });
        let mut took = Vec::new();
        for _ in 0..15 {
            let started = std::time::Instant::now();
            let tree = cdp.call(None, "Accessibility.getFullAXTree", json!({})).await;
            took.push(started.elapsed());
            assert!(tree.expect("a tree")["nodes"].is_array());
        }
        took.sort_unstable();
        println!(
            "browser: an answer of 8 MB takes {:.0} ms",
            took[7].as_secs_f64() * 1e3
        );
    }

    #[tokio::test]
    async fn an_error_answer_and_a_closed_browser_fail_the_call() {
        let (cdp, mut reads, mut writes) = pair();
        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move { cdp.call(None, "DOM.focus", json!({})).await }
        });
        let id = read_message(&mut reads).await["id"].as_u64().unwrap();
        writes
            .write_all(
                format!("{{\"id\":{id},\"error\":{{\"code\":-32000,\"message\":\"not focusable\"}}}}\0")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let err = call.await.unwrap().unwrap_err();
        assert!(err.contains("not focusable"), "{err}");

        let call = tokio::spawn({
            let cdp = cdp.clone();
            async move { cdp.call(None, "Browser.close", json!({})).await }
        });
        let _ = read_message(&mut reads).await;
        drop(writes);
        assert!(call.await.unwrap().is_err());
    }
}
