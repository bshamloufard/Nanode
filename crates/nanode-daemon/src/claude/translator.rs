//! Claude Code's stream-json in the engine's vocabulary, both ways
//! (harness-claude-code.md, Mapping).

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, TimeZone, Utc};
use nanode_proto::HarnessUsage;
use serde_json::{Value, json};
use uuid::Uuid;

/// What Claude Code puts before the name of a tool of Nanode's MCP server.
const MCP_PREFIX: &str = "mcp__nanode__";

/// The name Nanode shows for a tool: Nanode's own without Claude Code's
/// MCP prefix, so that its items, its channel and the socket's checks are
/// the same as under Pi.
pub fn tool_name(raw: &str) -> &str {
    raw.strip_prefix(MCP_PREFIX).unwrap_or(raw)
}

/// Claude Code's answer allowing a tool call, unchanged.
pub fn allow(request_id: &str, input: &Value) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {"behavior": "allow", "updatedInput": input},
        }
    })
}

/// Claude Code's answer refusing a tool call, with the reason the model
/// reads.
pub fn deny(request_id: &str, message: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {"behavior": "deny", "message": message},
        }
    })
}

/// An interrupt of the run, as the daemon sends one before it stops a
/// process (closing stdin alone loses the run's end).
pub fn interrupt(request_id: &str) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "interrupt"}})
}

/// What the translator makes of a line of Claude Code's output.
#[derive(Debug, PartialEq)]
pub enum Heard {
    /// A record in Pi's vocabulary, for the core's engine.
    Record(Value),
    /// A tool record of a Claude Code subagent (its `Task` call
    /// `agent`), in Pi's vocabulary.
    Child { agent: String, record: Value },
    /// A model call a subagent made.
    ChildUsage(HarnessUsage),
    /// `can_use_tool`: the daemon answers with [`allow`] or [`deny`].
    Permission(Permission),
    /// A line to write back at once (a control request the daemon does
    /// not serve gets an error).
    Reply(Value),
    /// The plan's usage limit was reached (`rate_limit_event` with status
    /// `rejected`, or a call refused with `usage_limit_reached`).
    PlanLimited { resets_at: Option<DateTime<Utc>> },
    /// Anthropic refused the plan's token (`authentication_failed`).
    AuthFailed,
    /// Claude Code finished everything it was given: the run may end.
    /// `error` is the failure of its last call, Pi-style (`429 …`).
    Idle { aborted: bool, error: Option<String> },
    /// `system/init`: the session Claude Code runs.
    Init { session_id: String },
}

/// A `can_use_tool` request.
#[derive(Debug, PartialEq)]
pub struct Permission {
    pub request_id: String,
    /// As Nanode names it ([`tool_name`]).
    pub tool: String,
    pub input: Value,
    pub tool_use_id: String,
    /// Asked by a subagent (`agent_id`).
    pub child: bool,
}

/// A user message written to Claude Code and not yet seen in its session.
struct Sent {
    uuid: String,
    /// The input's text, given back in `message_end` when Claude Code
    /// replays it; `None` for the daemon's own messages.
    text: Option<String>,
}

enum Request {
    GetState(String),
    ClearQueue(String),
    Abort(String),
}

/// A model call being streamed.
#[derive(Default)]
struct Stream {
    /// Open text and thinking blocks, by index.
    open: BTreeMap<u64, &'static str>,
    usage: serde_json::Map<String, Value>,
    stop: Option<String>,
}

/// The state that maps one `claude` process onto the engine
/// (harness-claude-code.md, Mapping). A new one for every process.
#[derive(Default)]
pub struct Translator {
    /// A run is open: something written is not finished.
    busy: bool,
    /// Claude Code is working on a message now (from its `init`, the
    /// `command_lifecycle` that starts it or its replay, to its `result`). A run that is open with
    /// nothing in work and nothing queued is over, though no `result`
    /// says so: an interrupt answered when nothing runs prints none.
    in_run: bool,
    /// A `rate_limit_event` said the plan's limit is reached, with this
    /// reset. The run ends on it only if Claude Code then says so.
    rejected: Option<Option<DateTime<Utc>>>,
    sent: Vec<Sent>,
    requests: HashMap<String, Request>,
    /// An interrupt was sent in this run.
    interrupted: bool,
    /// Tool calls started and not ended: their names, by id.
    tools: HashMap<String, String>,
    main: Option<Stream>,
    children: HashMap<String, Stream>,
}

/// What a command becomes.
#[derive(Debug, Default, PartialEq)]
pub struct Command {
    /// Lines for Claude Code's stdin.
    pub lines: Vec<Value>,
    /// Records the engine gets at once, as if the harness had answered.
    pub records: Vec<Value>,
}

impl Translator {
    /// A translator for a process that resumes a run the engine still has
    /// open (a switch of credential within a turn): it is busy from the
    /// start, so what is written next is queued in the run.
    pub fn resuming() -> Self {
        Self {
            busy: true,
            ..Self::default()
        }
    }

    /// Whether a run is open.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// One of the engine's commands.
    pub fn command(&mut self, cmd: &Value) -> Command {
        let id = cmd.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut out = Command::default();
        match cmd.get("type").and_then(Value::as_str).unwrap_or("") {
            "get_state" => {
                out.lines.push(json!({
                    "type": "control_request",
                    "request_id": id,
                    "request": {"subtype": "initialize"},
                }));
                self.requests.insert(id.clone(), Request::GetState(id));
            }
            "prompt" => {
                let text = cmd
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let notes = cmd.get("notes").and_then(Value::as_str).filter(|n| !n.is_empty());
                let priority = if cmd.get("streamingBehavior").and_then(Value::as_str) == Some("steer") {
                    "next"
                } else {
                    "later"
                };
                out.lines
                    .push(self.user_line(&text, notes, priority, Some(text.clone())));
                if self.busy {
                    out.records
                        .push(response(&id, "prompt", json!({"disposition": "queued"})));
                } else {
                    self.start_run();
                    out.records
                        .push(response(&id, "prompt", json!({"disposition": "started"})));
                    out.records.push(json!({"type": "agent_start"}));
                }
            }
            "continue" => {
                // The daemon's own message within an open run (a switch of
                // credential, a background task's notice): no input.
                let text = cmd.get("message").and_then(Value::as_str).unwrap_or("");
                out.lines.push(self.user_line(text, None, "next", None));
                self.busy = true;
            }
            "clear_queue" => {
                if self.busy {
                    out.lines.push(json!({
                        "type": "control_request",
                        "request_id": id,
                        "request": {"subtype": "interrupt", "cancel_queued": true},
                    }));
                    self.requests.insert(id.clone(), Request::ClearQueue(id));
                    self.interrupted = true;
                } else {
                    out.records.push(response(
                        &id,
                        "clear_queue",
                        json!({"steering": [], "followUp": []}),
                    ));
                }
            }
            "abort" => {
                if self.busy && !self.interrupted {
                    out.lines.push(interrupt(&id));
                    self.requests.insert(id.clone(), Request::Abort(id));
                    self.interrupted = true;
                } else {
                    out.records.push(response(&id, "abort", Value::Null));
                }
            }
            other => {
                // `set_model` is never sent for Claude Code (the daemon
                // restarts it on the new model); anything else neither.
                out.records.push(json!({
                    "type": "response",
                    "id": id,
                    "command": other,
                    "success": false,
                    "error": format!("{other} is not a Claude Code command"),
                }));
            }
        }
        out
    }

    fn start_run(&mut self) {
        self.busy = true;
        self.interrupted = false;
    }

    fn user_line(&mut self, text: &str, notes: Option<&str>, priority: &str, kept: Option<String>) -> Value {
        let uuid = Uuid::new_v4().to_string();
        let content = match notes {
            Some(notes) => json!([{"type": "text", "text": notes}, {"type": "text", "text": text}]),
            None => Value::String(text.to_owned()),
        };
        self.sent.push(Sent {
            uuid: uuid.clone(),
            text: kept,
        });
        json!({
            "type": "user",
            "message": {"role": "user", "content": content},
            "parent_tool_use_id": null,
            "session_id": "",
            "uuid": uuid,
            "priority": priority,
        })
    }

    /// One line of Claude Code's output.
    pub fn output(&mut self, r: &Value) -> Vec<Heard> {
        let mut out = Vec::new();
        let parent = r
            .get("parent_tool_use_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match r.get("type").and_then(Value::as_str).unwrap_or("") {
            "stream_event" => match parent {
                Some(agent) => self.child_stream(&agent, &r["event"], &mut out),
                None => self.main_stream(&r["event"], &mut out),
            },
            "assistant" => self.assistant(r, parent, &mut out),
            "user" => self.user(r, parent, &mut out),
            "rate_limit_event" => {
                // Not yet the end of the plan: with usage credits, or on a
                // limit Claude Code waits out, the run goes on. Its reset
                // is kept for the error that ends the run, if one does.
                let info = &r["rate_limit_info"];
                if info["status"].as_str() == Some("rejected") {
                    self.rejected = Some(epoch(&info["resetsAt"]));
                }
            }
            "system" => match r["subtype"].as_str().unwrap_or("") {
                "init" => {
                    self.in_run = true;
                    out.push(Heard::Init {
                        session_id: r["session_id"].as_str().unwrap_or("").to_owned(),
                    });
                }
                "api_retry" => {
                    let status = r["error_status"]
                        .as_u64()
                        .map(|s| format!("{s} "))
                        .unwrap_or_default();
                    out.push(Heard::Record(json!({
                        "type": "auto_retry_start",
                        "errorMessage": format!("{status}{}", r["error"].as_str().unwrap_or("error")),
                        "attempt": r["attempt"],
                        "maxAttempts": r["max_retries"],
                        "delayMs": r["retry_delay_ms"],
                    })));
                }
                "compact_boundary" => {
                    let meta = &r["compact_metadata"];
                    out.push(Heard::Record(json!({
                        "type": "compaction_end",
                        "result": {
                            "tokensBefore": meta["pre_tokens"].as_u64().unwrap_or(0),
                            "estimatedTokensAfter": meta["post_tokens"].as_u64().unwrap_or(0),
                            "summary": "",
                        },
                    })));
                }
                _ => {}
            },
            "control_request" => {
                let request_id = r["request_id"].as_str().unwrap_or("").to_owned();
                let request = &r["request"];
                if request["subtype"].as_str() == Some("can_use_tool") {
                    out.push(Heard::Permission(Permission {
                        request_id,
                        tool: tool_name(request["tool_name"].as_str().unwrap_or("")).to_owned(),
                        input: request.get("input").cloned().unwrap_or_else(|| json!({})),
                        tool_use_id: request["tool_use_id"].as_str().unwrap_or("").to_owned(),
                        child: request.get("agent_id").is_some_and(|a| !a.is_null()),
                    }));
                } else {
                    out.push(Heard::Reply(json!({
                        "type": "control_response",
                        "response": {
                            "subtype": "error",
                            "request_id": request_id,
                            "error": "not served by Nanode",
                        }
                    })));
                }
            }
            "control_response" => self.control_response(&r["response"], &mut out),
            "command_lifecycle" => match r["state"].as_str() {
                // Its replay may come only after an interrupt's answer.
                Some("started") => self.in_run = true,
                // A queued message Claude Code dropped without running it
                // will never be replayed.
                Some("cancelled") => {
                    if let Some(uuid) = r["command_uuid"].as_str() {
                        self.sent.retain(|s| s.uuid != uuid);
                    }
                    self.idle_if_nothing_left(&mut out);
                }
                _ => {}
            },
            "result" => self.result(r, &mut out),
            _ => {}
        }
        out
    }

    fn main_stream(&mut self, event: &Value, out: &mut Vec<Heard>) {
        let index = event["index"].as_u64().unwrap_or(0);
        match event["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.end_main(out, "aborted");
                let message = &event["message"];
                self.main = Some(Stream {
                    usage: message["usage"].as_object().cloned().unwrap_or_default(),
                    ..Stream::default()
                });
                out.push(Heard::Record(json!({
                    "type": "message_start",
                    "message": {"role": "assistant", "responseId": message["id"]},
                })));
            }
            "content_block_start" => {
                let Some(stream) = self.main.as_mut() else {
                    return;
                };
                let block = &event["content_block"];
                let (kind, initial) = match block["type"].as_str() {
                    Some("text") => ("text", block["text"].as_str()),
                    Some("thinking") => ("thinking", block["thinking"].as_str()),
                    _ => return,
                };
                stream.open.insert(index, kind);
                out.push(update(&format!("{kind}_start"), index, None));
                if let Some(text) = initial.filter(|t| !t.is_empty()) {
                    out.push(update(&format!("{kind}_delta"), index, Some(text)));
                }
            }
            "content_block_delta" => {
                let Some(stream) = self.main.as_ref() else {
                    return;
                };
                let delta = &event["delta"];
                let (kind, text) = match delta["type"].as_str() {
                    Some("text_delta") => ("text", delta["text"].as_str()),
                    Some("thinking_delta") => ("thinking", delta["thinking"].as_str()),
                    _ => return,
                };
                if stream.open.get(&index) == Some(&kind) {
                    out.push(update(&format!("{kind}_delta"), index, text));
                }
            }
            "content_block_stop" => {
                if let Some(kind) = self.main.as_mut().and_then(|s| s.open.remove(&index)) {
                    out.push(update(&format!("{kind}_end"), index, None));
                }
            }
            "message_delta" => {
                if let Some(stream) = self.main.as_mut() {
                    merge_usage(&mut stream.usage, &event["usage"]);
                    if let Some(stop) = event["delta"]["stop_reason"].as_str() {
                        stream.stop = Some(stop.to_owned());
                    }
                }
            }
            "message_stop" => self.end_main(out, "stop"),
            _ => {}
        }
    }

    /// Ends the main agent's model call being streamed, if one is.
    fn end_main(&mut self, out: &mut Vec<Heard>, default_stop: &str) {
        let Some(stream) = self.main.take() else {
            return;
        };
        let stop = match stream.stop.as_deref() {
            Some("tool_use") => "toolUse",
            Some("max_tokens") => "length",
            Some(_) => "stop",
            None => default_stop,
        };
        let u = usage(&stream.usage);
        out.push(Heard::Record(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "stopReason": stop,
                "usage": {
                    "input": u.input_tokens,
                    "output": u.output_tokens,
                    "cacheRead": u.cache_read_tokens,
                    "cacheWrite": u.cache_write_tokens,
                },
            },
        })));
    }

    fn child_stream(&mut self, agent: &str, event: &Value, out: &mut Vec<Heard>) {
        match event["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.children.insert(
                    agent.to_owned(),
                    Stream {
                        usage: event["message"]["usage"].as_object().cloned().unwrap_or_default(),
                        ..Stream::default()
                    },
                );
            }
            "message_delta" => {
                if let Some(stream) = self.children.get_mut(agent) {
                    merge_usage(&mut stream.usage, &event["usage"]);
                }
            }
            "message_stop" => {
                if let Some(stream) = self.children.remove(agent) {
                    let mut used = usage(&stream.usage);
                    used.model_calls = 1;
                    out.push(Heard::ChildUsage(used));
                }
            }
            _ => {}
        }
    }

    fn assistant(&mut self, r: &Value, parent: Option<String>, out: &mut Vec<Heard>) {
        if parent.is_none() {
            match r["error"].as_str() {
                // The run ends on the plan's limit (harness-claude-code.md,
                // The plan used up).
                Some("rate_limit") => {
                    let info = &r["api_error_params"]["rate_limit_info"];
                    if r["api_error"].as_str() == Some("usage_limit_reached")
                        || info["status"].as_str() == Some("rejected")
                    {
                        let resets_at = epoch(&info["resetsAt"]).or(self.rejected.take().flatten());
                        out.push(Heard::PlanLimited { resets_at });
                    }
                }
                Some("authentication_failed") => out.push(Heard::AuthFailed),
                _ => {}
            }
        }
        let Some(content) = r["message"]["content"].as_array() else {
            return;
        };
        for block in content.iter().filter(|b| b["type"] == "tool_use") {
            let id = block["id"].as_str().unwrap_or("").to_owned();
            let name = tool_name(block["name"].as_str().unwrap_or("tool")).to_owned();
            self.tools.insert(id.clone(), name.clone());
            let record = json!({
                "type": "tool_execution_start",
                "toolCallId": id,
                "toolName": name,
                "args": block.get("input").cloned().unwrap_or_else(|| json!({})),
            });
            out.push(match &parent {
                Some(agent) => Heard::Child {
                    agent: agent.clone(),
                    record,
                },
                None => Heard::Record(record),
            });
        }
    }

    fn user(&mut self, r: &Value, parent: Option<String>, out: &mut Vec<Heard>) {
        if r["isReplay"].as_bool() == Some(true) {
            let uuid = r["uuid"].as_str().unwrap_or("");
            // A replay of a message the daemon did not write (a local
            // command's output) is not an input.
            let Some(i) = self.sent.iter().position(|s| s.uuid == uuid) else {
                return;
            };
            let sent = self.sent.remove(i);
            self.in_run = true;
            if !self.busy {
                // Claude Code ran a message after its run had ended.
                self.start_run();
                out.push(Heard::Record(json!({"type": "agent_start"})));
            }
            if let Some(text) = sent.text {
                out.push(Heard::Record(json!({
                    "type": "message_end",
                    "message": {"role": "user", "content": text},
                })));
            }
            return;
        }
        let Some(content) = r["message"]["content"].as_array() else {
            return;
        };
        for block in content.iter().filter(|b| b["type"] == "tool_result") {
            let id = block["tool_use_id"].as_str().unwrap_or("").to_owned();
            let name = self.tools.remove(&id).unwrap_or_else(|| "tool".to_owned());
            let record = json!({
                "type": "tool_execution_end",
                "toolCallId": id,
                "toolName": name,
                "result": {"content": [{"type": "text", "text": result_text(&block["content"])}]},
                "isError": block["is_error"].as_bool().unwrap_or(false),
            });
            out.push(match &parent {
                Some(agent) => Heard::Child {
                    agent: agent.clone(),
                    record,
                },
                None => Heard::Record(record),
            });
        }
    }

    fn control_response(&mut self, answer: &Value, out: &mut Vec<Heard>) {
        let Some(request) = answer["request_id"]
            .as_str()
            .and_then(|id| self.requests.remove(id))
        else {
            return;
        };
        let success = answer["subtype"].as_str() == Some("success");
        let record = match request {
            Request::GetState(id) => {
                let mut record = response_record(&id, "get_state", success);
                if !success {
                    record["error"] = answer["error"].clone();
                }
                record
            }
            Request::ClearQueue(id) => {
                let cancelled = uuids(&answer["response"]["cancelled"]);
                let mut texts = Vec::new();
                self.sent.retain(|s| {
                    if cancelled.contains(&s.uuid.as_str()) {
                        texts.extend(s.text.clone());
                        false
                    } else {
                        true
                    }
                });
                response(&id, "clear_queue", json!({"steering": [], "followUp": texts}))
            }
            Request::Abort(id) => response(&id, "abort", Value::Null),
        };
        out.push(Heard::Record(record));
        self.idle_if_nothing_left(out);
    }

    /// An interrupted run with nothing in work and nothing queued is over:
    /// an interrupt answered while nothing ran, or a queued message
    /// cancelled before it started, prints no `result`
    /// (harness-claude-code.md, Aborts).
    fn idle_if_nothing_left(&mut self, out: &mut Vec<Heard>) {
        // Only after an interrupt: a run being resumed (`resuming`) has
        // nothing written yet and is not over.
        if !self.busy || !self.interrupted || self.in_run || !self.sent.is_empty() {
            return;
        }
        self.end_main(out, "aborted");
        self.busy = false;
        let aborted = std::mem::take(&mut self.interrupted);
        self.children.clear();
        out.push(Heard::Idle { aborted, error: None });
    }

    fn result(&mut self, r: &Value, out: &mut Vec<Heard>) {
        self.in_run = false;
        self.rejected = None;
        self.end_main(out, "aborted");
        if !self.busy || !self.sent.is_empty() {
            // Claude Code has more to do: what was queued runs next, in
            // the same run.
            return;
        }
        self.busy = false;
        let aborted = std::mem::take(&mut self.interrupted)
            || r["terminal_reason"]
                .as_str()
                .is_some_and(|t| t.starts_with("aborted"));
        let error = (r["is_error"].as_bool() == Some(true) && !aborted).then(|| result_error(r));
        // What a call left open is over.
        self.children.clear();
        out.push(Heard::Idle { aborted, error });
    }
}

fn uuids(list: &Value) -> Vec<&str> {
    list.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn response(id: &str, command: &str, data: Value) -> Value {
    let mut record = response_record(id, command, true);
    if !data.is_null() {
        record["data"] = data;
    }
    record
}

fn response_record(id: &str, command: &str, success: bool) -> Value {
    json!({"type": "response", "id": id, "command": command, "success": success})
}

fn update(kind: &str, index: u64, delta: Option<&str>) -> Heard {
    let mut event = json!({"type": kind, "contentIndex": index});
    if let Some(delta) = delta {
        event["delta"] = Value::String(delta.to_owned());
    }
    Heard::Record(json!({
        "type": "message_update",
        "message": {"role": "assistant"},
        "assistantMessageEvent": event,
    }))
}

fn merge_usage(usage: &mut serde_json::Map<String, Value>, delta: &Value) {
    if let Some(delta) = delta.as_object() {
        for (k, v) in delta {
            if v.is_u64() {
                usage.insert(k.clone(), v.clone());
            }
        }
    }
}

fn usage(u: &serde_json::Map<String, Value>) -> HarnessUsage {
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
    HarnessUsage {
        input_tokens: n("input_tokens"),
        output_tokens: n("output_tokens"),
        cache_read_tokens: n("cache_read_input_tokens"),
        cache_write_tokens: n("cache_creation_input_tokens"),
        model_calls: 0,
    }
}

/// A tool result's text: a string, or the text blocks of a list.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A failed `result` as the engine's error message: the HTTP status
/// first, as Pi writes it, so `model_error` maps it the same way.
fn result_error(r: &Value) -> String {
    let text = r["result"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            r["errors"]
                .as_array()
                .map(|e| e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; "))
                .filter(|t| !t.is_empty())
        })
        .unwrap_or_else(|| {
            format!(
                "the run ended: {}",
                r["terminal_reason"].as_str().unwrap_or("error")
            )
        });
    match r["api_error_status"].as_u64() {
        Some(status) => format!("{status} {text}"),
        None => text,
    }
}

fn epoch(v: &Value) -> Option<DateTime<Utc>> {
    Utc.timestamp_opt(v.as_i64()?, 0).single()
}

#[cfg(test)]
mod tests;
