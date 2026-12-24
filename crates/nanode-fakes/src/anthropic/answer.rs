//! One answer's content, whole or as a stream of events.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::Usage;
use super::respond::failure_error;
use super::script::{Block, Ending, Plan};
use crate::keys::random_hex;

/// Counts one streamed answer as open while it lives.
pub(super) struct OpenStream(Arc<AtomicUsize>);

impl OpenStream {
    pub(super) fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Waits until the server stops or, when given, the stream's reader goes.
pub(super) async fn wait_forever(mut stopping: watch::Receiver<bool>, tx: Option<&mpsc::Sender<Bytes>>) {
    let reader_gone = async {
        match tx {
            Some(t) => t.closed().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = stopping.wait_for(|s| *s) => {}
        () = reader_gone => {}
    }
}

/// The content of one answer with ids assigned.
pub(super) struct Answer {
    id: String,
    model: String,
    blocks: Vec<(Block, Option<String>)>,
    stop_reason: &'static str,
    pub output_bytes: usize,
}

const DUMMY_SIGNATURE: &str = "bmFub2RlLWZha2Utc2lnbmF0dXJl";

impl Answer {
    pub(super) fn build(plan: &Plan, model: &str) -> Self {
        let mut output_bytes = 0;
        let mut tool = false;
        let blocks = plan
            .blocks
            .iter()
            .map(|b| {
                let id = match b {
                    Block::Text(t) | Block::Thinking(t) => {
                        output_bytes += t.len();
                        None
                    }
                    Block::ToolUse { name, input } => {
                        tool = true;
                        output_bytes += name.len() + input.to_string().len();
                        Some(format!("toolu_fake{}", random_hex(20)))
                    }
                };
                (b.clone(), id)
            })
            .collect();
        Self {
            id: format!("msg_fake{}", random_hex(20)),
            model: model.to_owned(),
            blocks,
            stop_reason: if tool { "tool_use" } else { "end_turn" },
            output_bytes,
        }
    }

    fn block_json(block: &Block, id: Option<&String>) -> Value {
        match block {
            Block::Text(t) => json!({"type": "text", "text": t}),
            Block::Thinking(t) => json!({"type": "thinking", "thinking": t, "signature": DUMMY_SIGNATURE}),
            Block::ToolUse { name, input } => {
                json!({"type": "tool_use", "id": id, "name": name, "input": input})
            }
        }
    }

    pub(super) fn message_json(&self, usage: &Usage) -> Value {
        json!({
            "id": self.id,
            "type": "message",
            "role": "assistant",
            "model": self.model,
            "content": self.blocks.iter().map(|(b, id)| Self::block_json(b, id.as_ref())).collect::<Vec<_>>(),
            "stop_reason": self.stop_reason,
            "stop_sequence": null,
            "usage": usage.to_json(),
        })
    }

    pub(super) fn delta_count(&self, chunk: usize) -> usize {
        self.blocks
            .iter()
            .map(|(b, _)| match b {
                Block::Text(t) | Block::Thinking(t) => t.chars().count().div_ceil(chunk).max(1),
                Block::ToolUse { input, .. } => input.to_string().chars().count().div_ceil(chunk) + 1,
            })
            .sum()
    }
}

fn sse(event: &str, data: &Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

fn chunks(s: &str, n: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    chars.chunks(n).map(|c| c.iter().collect()).collect()
}

/// Sends the events of one answer. Gives up quietly when the reader goes.
pub(super) async fn stream_answer(
    tx: mpsc::Sender<Bytes>,
    answer: Answer,
    plan: Plan,
    usage: Usage,
    stopping: watch::Receiver<bool>,
) {
    let send = |frame: Bytes| {
        let tx = tx.clone();
        async move { tx.send(frame).await.is_ok() }
    };
    let pause = || async {
        if plan.delay > Duration::ZERO {
            tokio::time::sleep(plan.delay).await;
        }
    };
    let start_usage = Usage {
        output_tokens: 1,
        ..usage
    };
    let start = json!({
        "type": "message_start",
        "message": {
            "id": answer.id, "type": "message", "role": "assistant", "model": answer.model,
            "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": start_usage.to_json(),
        }
    });
    if !send(sse("message_start", &start)).await {
        return;
    }
    for (index, (block, id)) in answer.blocks.iter().enumerate() {
        let opening = match block {
            Block::Text(_) => json!({"type": "text", "text": ""}),
            Block::Thinking(_) => json!({"type": "thinking", "thinking": "", "signature": ""}),
            Block::ToolUse { name, .. } => json!({"type": "tool_use", "id": id, "name": name, "input": {}}),
        };
        if !send(sse(
            "content_block_start",
            &json!({"type": "content_block_start", "index": index, "content_block": opening}),
        ))
        .await
        {
            return;
        }
        if index == 0 && !send(sse("ping", &json!({"type": "ping"}))).await {
            return;
        }
        let mut deltas: Vec<Value> = Vec::new();
        match block {
            Block::Text(t) => {
                for c in chunks(t, plan.chunk) {
                    deltas.push(json!({"type": "text_delta", "text": c}));
                }
            }
            Block::Thinking(t) => {
                for c in chunks(t, plan.chunk) {
                    deltas.push(json!({"type": "thinking_delta", "thinking": c}));
                }
                deltas.push(json!({"type": "signature_delta", "signature": DUMMY_SIGNATURE}));
            }
            Block::ToolUse { input, .. } => {
                deltas.push(json!({"type": "input_json_delta", "partial_json": ""}));
                for c in chunks(&input.to_string(), plan.chunk) {
                    deltas.push(json!({"type": "input_json_delta", "partial_json": c}));
                }
            }
        }
        for delta in deltas {
            pause().await;
            if !send(sse(
                "content_block_delta",
                &json!({"type": "content_block_delta", "index": index, "delta": delta}),
            ))
            .await
            {
                return;
            }
        }
        if !send(sse(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": index}),
        ))
        .await
        {
            return;
        }
    }
    match plan.ending {
        Ending::Hang => {
            wait_forever(stopping, Some(&tx)).await;
        }
        Ending::StreamError(f) => {
            let e = failure_error(f);
            let _ = send(sse(
                "error",
                &json!({"type": "error", "error": {"type": e.kind, "message": e.message}}),
            ))
            .await;
        }
        Ending::Complete => {
            let delta = json!({
                "type": "message_delta",
                "delta": {"stop_reason": answer.stop_reason, "stop_sequence": null},
                "usage": usage.to_json(),
            });
            if send(sse("message_delta", &delta)).await {
                let _ = send(sse("message_stop", &json!({"type": "message_stop"}))).await;
            }
        }
    }
}
