//! The canned model: what it answers to a request, and its answer as
//! Anthropic's SSE stream.

use std::time::Duration;

use serde_json::{Value, json};

/// The model id the control plane configures.
pub const MODEL: &str = "nanode-test-model";
/// A second model the thread may change to.
pub const OTHER_MODEL: &str = "nanode-other-model";

/// One canned model answer.
#[derive(Clone, Debug)]
pub enum Reply {
    /// Text, streamed in these parts, each after `delay`.
    Text(Vec<String>, Duration),
    /// A short text, then a call of `name` with `input`.
    Tool { name: String, input: Value },
    /// A short text, then these calls, in one message (Pi runs them in
    /// parallel).
    Tools(Vec<(String, Value)>),
    /// An HTTP error with this status and body.
    Error(u16, String),
}

/// A call of `name` with `input`.
pub fn tool(name: &str, input: Value) -> Reply {
    Reply::Tool {
        name: name.to_owned(),
        input,
    }
}

/// `text`, in one part.
pub fn say(text: &str) -> Reply {
    Reply::Text(vec![text.to_owned()], Duration::from_millis(5))
}

/// The default script: the last user message decides.
///
/// - after a tool result: "Done."
/// - `BASH:<command>`: a `bash` call
/// - `PR:<title>`: an `open_pull_request` call
/// - `APPROVE:<summary>`: a `request_approval` call of kind `other`
/// - `PUSH:<details json>`: a `request_approval` of kind `push_default_branch`
/// - `SLOW`: text in many parts, 300 ms apart
/// - anything else: "Hello there."
pub fn default_reply(body: &Value) -> Reply {
    if last_is_tool_result(body) {
        return Reply::Text(vec!["Done.".into()], Duration::from_millis(5));
    }
    let text = last_user_text(body);
    let text = text.trim();
    if let Some(command) = text.strip_prefix("BASH:") {
        return Reply::Tool {
            name: "bash".into(),
            input: json!({ "command": command }),
        };
    }
    if let Some(title) = text.strip_prefix("PR:") {
        return Reply::Tool {
            name: "open_pull_request".into(),
            input: json!({ "title": title, "body": "The body." }),
        };
    }
    if let Some(summary) = text.strip_prefix("APPROVE:") {
        return Reply::Tool {
            name: "request_approval".into(),
            input: json!({ "kind": "other", "summary": summary, "details": {"why": "a test"} }),
        };
    }
    if let Some(details) = text.strip_prefix("PUSH:") {
        let details: Value = serde_json::from_str(details).unwrap_or(json!({}));
        return Reply::Tool {
            name: "request_approval".into(),
            input: json!({ "kind": "push_default_branch", "summary": "Push to main", "details": details }),
        };
    }
    if text.starts_with("SLOW") {
        let parts = (0..12).map(|i| format!("part{i} ")).collect();
        return Reply::Text(parts, Duration::from_millis(300));
    }
    Reply::Text(
        vec!["Hello".into(), " there".into(), ".".into()],
        Duration::from_millis(5),
    )
}

/// A message's text, its tool results' included.
pub fn flatten(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p["type"].as_str() {
                Some("text") => p["text"].as_str().unwrap_or_default().to_owned(),
                Some("tool_result") => flatten(&p["content"]),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The messages of a model request.
pub fn messages(body: &Value) -> Vec<Value> {
    body["messages"].as_array().cloned().unwrap_or_default()
}

/// The text of a request's last message, a tool result's included.
pub fn last_text(body: &Value) -> String {
    messages(body)
        .last()
        .map(|m| flatten(&m["content"]))
        .unwrap_or_default()
}

/// The text of a request's last message, a tool result's left out.
pub fn last_user_text(body: &Value) -> String {
    let Some(last) = body["messages"].as_array().and_then(|m| m.last()) else {
        return String::new();
    };
    match &last["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn last_is_tool_result(body: &Value) -> bool {
    body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_array())
        .is_some_and(|parts| parts.iter().any(|p| p["type"] == "tool_result"))
}

/// A request the model proxy route received.
#[derive(Clone, Debug)]
pub struct ModelRequest {
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

impl ModelRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn sse(event: &str, data: &Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

/// The answer as Anthropic's SSE stream: a list of (delay, chunk).
pub(super) fn sse_chunks(n: u64, model: &str, reply: &Reply) -> Vec<(Duration, String)> {
    let mut out = Vec::new();
    let quick = Duration::from_millis(1);
    out.push((
        quick,
        sse(
            "message_start",
            &json!({"type": "message_start", "message": {
                "id": format!("msg_test_{n}"), "type": "message", "role": "assistant", "model": model,
                "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 100, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens": 1}
            }}),
        ),
    ));
    let text_block = |out: &mut Vec<(Duration, String)>, index: u32, parts: &[String], delay: Duration| {
        out.push((
            quick,
            sse(
                "content_block_start",
                &json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}),
            ),
        ));
        for part in parts {
            out.push((
                delay,
                sse(
                    "content_block_delta",
                    &json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": part}}),
                ),
            ));
        }
        out.push((
            quick,
            sse(
                "content_block_stop",
                &json!({"type": "content_block_stop", "index": index}),
            ),
        ));
    };
    let stop = match reply {
        Reply::Text(parts, delay) => {
            text_block(&mut out, 0, parts, *delay);
            "end_turn"
        }
        Reply::Tool { .. } | Reply::Tools(_) => {
            let calls: Vec<(String, String, Value)> = match reply {
                Reply::Tool { name, input } => vec![(format!("toolu_test_{n}"), name.clone(), input.clone())],
                Reply::Tools(calls) => calls
                    .iter()
                    .enumerate()
                    .map(|(i, (name, input))| (format!("toolu_test_{n}_{i}"), name.clone(), input.clone()))
                    .collect(),
                _ => Vec::new(),
            };
            text_block(&mut out, 0, &["Calling a tool.".to_owned()], quick);
            for (i, (id, name, input)) in calls.into_iter().enumerate() {
                let index = i + 1;
                out.push((
                    quick,
                    sse(
                        "content_block_start",
                        &json!({"type": "content_block_start", "index": index, "content_block": {
                            "type": "tool_use", "id": id, "name": name, "input": {}
                        }}),
                    ),
                ));
                out.push((
                    quick,
                    sse(
                        "content_block_delta",
                        &json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}),
                    ),
                ));
                out.push((
                    quick,
                    sse(
                        "content_block_stop",
                        &json!({"type": "content_block_stop", "index": index}),
                    ),
                ));
            }
            "tool_use"
        }
        Reply::Error(..) => unreachable!("errors are not streamed"),
    };
    out.push((
        quick,
        sse(
            "message_delta",
            &json!({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": null}, "usage": {"output_tokens": 7}}),
        ),
    ));
    out.push((quick, sse("message_stop", &json!({"type": "message_stop"}))));
    out
}
