//! Pi's streamed content as Nanode items and deltas (harness-pi.md, Items;
//! events.md, Items and Ephemeral deltas).
//!
//! Text and thinking blocks become `agent_message` and `reasoning` items;
//! executed tools become `tool_call` items. Each open item keeps what it has
//! streamed, so the daemon can send the repair deltas after every `welcome`.

use std::collections::BTreeMap;
use std::time::Instant;

use nanode_proto::daemon::DaemonDelta;
use nanode_proto::events::{
    EventData, Item, ItemDetail, ItemEvent, TextItem, ToolCall, ToolOutput, ToolStatus,
};
use nanode_proto::text::{
    STREAM_WINDOW_BYTES, TOOL_OUTPUT_HEAD_BYTES, TOOL_OUTPUT_TAIL_BYTES, char_len, cut_to_bytes, tail_bytes,
};
use nanode_proto::{DeltaKind, HarnessUsage};
use serde_json::Value;
use uuid::Uuid;

use crate::redact::Redactor;
use titles::{channel_and_title, one_line};

mod titles;

/// Something the items produce for the control plane.
#[derive(Debug)]
pub enum Out {
    Event(EventData),
    Delta(DaemonDelta),
}

/// The longest string kept in a tool call's `input`; longer strings are cut
/// so that the event stays well under the 256 KiB event limit (a `write`
/// call carries a whole file).
const INPUT_STRING_BYTES: usize = 8 * 1024;

/// The most text an `agent_message` or `reasoning` item carries in an event.
const TEXT_ITEM_BYTES: usize = 192 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Message,
    Reasoning,
}

impl TextKind {
    fn delta(self) -> DeltaKind {
        match self {
            TextKind::Message => DeltaKind::Text,
            TextKind::Reasoning => DeltaKind::Reasoning,
        }
    }

    fn item(self, id: &str, text: String) -> Item {
        let (title, detail) = match self {
            TextKind::Message => ("Message", ItemDetail::AgentMessage(TextItem { text })),
            TextKind::Reasoning => ("Thinking", ItemDetail::Reasoning(TextItem { text })),
        };
        Item {
            id: id.to_owned(),
            title: title.to_owned(),
            detail,
        }
    }
}

/// A text or thinking block of the assistant message being streamed.
#[derive(Debug)]
struct OpenText {
    id: String,
    kind: TextKind,
    /// `item.started` was sent (an empty block never gets one).
    started: bool,
    /// What was streamed, redacted.
    text: String,
    /// Its length in characters.
    sent_chars: u64,
    /// The end of what Pi streamed, unredacted, held back: it could be the
    /// start of a secret's value.
    held: String,
}

/// A tool call being executed.
#[derive(Debug)]
struct OpenTool {
    call: ToolCall,
    title: String,
    started_at: Instant,
    /// `bash` sends cumulative partial results; other tools replace theirs.
    cumulative: bool,
    /// The partial result as Pi last sent it, unredacted, for the prefix check.
    raw: String,
    /// No more deltas for this item (a cumulative result that did not extend).
    stopped: bool,
    /// The end of `raw` not yet streamed: it could be the start of a
    /// secret's value.
    held: String,
    /// Characters streamed so far (redacted).
    sent_chars: u64,
    /// Bytes streamed so far (redacted).
    sent_bytes: u64,
    /// The first [`TOOL_OUTPUT_HEAD_BYTES`] of what was streamed.
    head: String,
    /// The last [`STREAM_WINDOW_BYTES`] of what was streamed.
    window: String,
}

impl OpenTool {
    /// What was streamed, as an event carries a tool's output: within the
    /// cap, the head and tail of the whole when it was longer.
    fn streamed_output(&self) -> ToolOutput {
        if self.sent_bytes == self.window.len() as u64 {
            // The window still holds all of it.
            return ToolOutput::from_full(&self.window);
        }
        let tail = tail_bytes(&self.window, TOOL_OUTPUT_TAIL_BYTES);
        ToolOutput {
            text: format!("{}{tail}", self.head),
            truncated: true,
            total_bytes: self.sent_bytes,
        }
    }
}

/// The items of the open turn.
#[derive(Debug, Default)]
pub struct Items {
    /// `responseId` of the assistant message being streamed.
    response_id: Option<String>,
    /// Its open blocks by `contentIndex`.
    texts: BTreeMap<u64, OpenText>,
    tools: BTreeMap<String, OpenTool>,
    /// Counter for item ids when Pi gives no usable `responseId`.
    fallback: u64,
    /// What those ids carry of the turn, so that they do not repeat in a
    /// later turn of the thread: a client keys an item by its id alone.
    turn_tag: String,
    /// The item id of the `run_subagent` call whose subagent's tool calls
    /// these are (`ToolCall.agent_id`); `None` for the main agent's.
    agent: Option<String>,
}

impl Items {
    /// The items of the turn `turn`.
    pub fn for_turn(turn: Uuid) -> Self {
        // The end of a version 7 id is its random part.
        let hex = turn.simple().to_string();
        Self {
            turn_tag: hex[hex.len() - 12..].to_owned(),
            ..Self::default()
        }
    }

    /// The tool calls of the subagent that the main agent's `run_subagent`
    /// call `agent_id` (that call's item id) started (harness-pi.md,
    /// Subagents). Only its tool calls become items: its text and thinking
    /// do not, so only the `tool_*` methods are used. Their ids are made of
    /// the agent's id and the child's own call id, so they are unique in the
    /// thread whatever ids the child's Pi gives.
    pub fn for_agent(agent_id: &str) -> Self {
        Self {
            agent: Some(agent_id.to_owned()),
            ..Self::default()
        }
    }

    /// The item id of tool call `call_id`.
    fn tool_item_id(&self, call_id: &str) -> String {
        match &self.agent {
            Some(agent) => item_id(&format!("{agent}/{call_id}")),
            None => item_id(call_id),
        }
    }

    /// `message_start` of an assistant message.
    pub fn message_start(&mut self, message: &Value) {
        self.response_id = message
            .get("responseId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.texts.clear();
    }

    /// `message_update` of an assistant message.
    pub fn message_update(&mut self, event: &Value, redactor: &Redactor) -> Vec<Out> {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        let index = event.get("contentIndex").and_then(Value::as_u64).unwrap_or(0);
        let mut out = Vec::new();
        match kind {
            "text_start" | "thinking_start" => {
                let kind = if kind == "text_start" {
                    TextKind::Message
                } else {
                    TextKind::Reasoning
                };
                let id = self.text_id(index);
                self.texts.insert(
                    index,
                    OpenText {
                        id,
                        kind,
                        started: false,
                        text: String::new(),
                        sent_chars: 0,
                        held: String::new(),
                    },
                );
            }
            "text_delta" | "thinking_delta" => {
                let delta = event.get("delta").and_then(Value::as_str).unwrap_or("");
                if let Some(open) = self.texts.get_mut(&index)
                    && !delta.is_empty()
                {
                    if !open.started {
                        open.started = true;
                        out.push(Out::Event(EventData::ItemStarted(ItemEvent {
                            item: open.kind.item(&open.id, String::new()),
                        })));
                    }
                    let text = release(redactor, &mut open.held, delta);
                    open.send(text, &mut out);
                }
            }
            "text_end" | "thinking_end" => {
                if let Some(mut open) = self.texts.remove(&index) {
                    let rest = redactor.text(&std::mem::take(&mut open.held));
                    open.send(rest, &mut out);
                    let full = event
                        .get("content")
                        .and_then(Value::as_str)
                        .map(|c| redactor.text(c))
                        .unwrap_or_else(|| open.text.clone());
                    close_text(open, full, &mut out);
                }
            }
            // Tool calls become items when they execute.
            _ => {}
        }
        out
    }

    /// `message_end` of an assistant message: closes the blocks still open
    /// (an aborted stream sends no `*_end`).
    pub fn message_end(&mut self, redactor: &Redactor) -> Vec<Out> {
        let mut out = Vec::new();
        for (_, mut open) in std::mem::take(&mut self.texts) {
            let rest = redactor.text(&std::mem::take(&mut open.held));
            open.send(rest, &mut out);
            let text = open.text.clone();
            close_text(open, text, &mut out);
        }
        self.response_id = None;
        out
    }

    /// `tool_execution_start`.
    pub fn tool_start(&mut self, event: &Value, redactor: &Redactor) -> Vec<Out> {
        let Some(id) = event.get("toolCallId").and_then(Value::as_str) else {
            return Vec::new();
        };
        let id = self.tool_item_id(id);
        let tool = event
            .get("toolName")
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_owned();
        let args = event
            .get("args")
            .cloned()
            .unwrap_or(Value::Object(Default::default()));
        let (channel, title) = channel_and_title(&tool, &args);
        let call = ToolCall {
            tool: tool.clone(),
            channel,
            input: nanode_proto::text::cut_strings(&redactor.json(&args), INPUT_STRING_BYTES),
            status: ToolStatus::Running,
            output: None,
            exit_code: None,
            // Phase 6: Nanode's `bash` runs in the `agent` terminal; a
            // subagent's runs in a private shell of its own.
            terminal_id: (tool == "bash" && self.agent.is_none())
                .then(|| nanode_proto::AGENT_TERMINAL_ID.to_owned()),
            duration_ms: None,
            agent_id: self.agent.clone(),
        };
        let title = one_line(&redactor.text(&title));
        let open = OpenTool {
            call,
            title,
            started_at: Instant::now(),
            cumulative: tool == "bash",
            raw: String::new(),
            stopped: false,
            held: String::new(),
            sent_chars: 0,
            sent_bytes: 0,
            head: String::new(),
            window: String::new(),
        };
        let item = open.item(&id);
        self.tools.insert(id, open);
        vec![Out::Event(EventData::ItemStarted(ItemEvent { item }))]
    }

    /// `tool_execution_update`: only the new suffix of a cumulative result.
    pub fn tool_update(&mut self, event: &Value, redactor: &Redactor) -> Vec<Out> {
        let Some(id) = event.get("toolCallId").and_then(Value::as_str) else {
            return Vec::new();
        };
        let id = self.tool_item_id(id);
        let Some(open) = self.tools.get_mut(&id) else {
            return Vec::new();
        };
        if open.stopped {
            return Vec::new();
        }
        let partial = event.get("partialResult").map(result_text).unwrap_or_default();
        let Some(suffix) = partial.strip_prefix(open.raw.as_str()) else {
            if open.cumulative {
                // The output no longer extends what was sent.
                open.stopped = true;
            }
            return Vec::new();
        };
        if suffix.is_empty() {
            return Vec::new();
        }
        let text = release(redactor, &mut open.held, suffix);
        open.raw = partial;
        open.send(&id, text)
    }

    /// `tool_execution_end`.
    pub fn tool_end(&mut self, event: &Value, redactor: &Redactor) -> Vec<Out> {
        let Some(id) = event.get("toolCallId").and_then(Value::as_str) else {
            return Vec::new();
        };
        let id = self.tool_item_id(id);
        let Some(mut open) = self.tools.remove(&id) else {
            return Vec::new();
        };
        let mut out = open.release(&id, redactor);
        let result = event.get("result").cloned().unwrap_or(Value::Null);
        let is_error = event.get("isError").and_then(Value::as_bool).unwrap_or(false);
        open.call.status = if is_error {
            ToolStatus::Error
        } else {
            ToolStatus::Ok
        };
        open.call.output = Some(ToolOutput::from_full(&redactor.text(&result_text(&result))));
        open.call.exit_code = result
            .pointer("/structuredContent/exit_code")
            .and_then(Value::as_i64)
            .and_then(|c| i32::try_from(c).ok());
        open.call.duration_ms = Some(
            event
                .get("durationMs")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| open.started_at.elapsed().as_millis() as u64),
        );
        out.push(Out::Event(EventData::ItemCompleted(ItemEvent {
            item: open.item(&id),
        })));
        out
    }

    /// Completes every open item: tool calls with `status: error`, text as
    /// it stands. For a harness that died and a run that ended without
    /// closing them.
    pub fn close_all(&mut self, redactor: &Redactor) -> Vec<Out> {
        let mut out = self.message_end(redactor);
        for (id, mut open) in std::mem::take(&mut self.tools) {
            out.extend(open.release(&id, redactor));
            open.call.status = ToolStatus::Error;
            open.call.output = Some(open.streamed_output());
            open.call.duration_ms = Some(open.started_at.elapsed().as_millis() as u64);
            out.push(Out::Event(EventData::ItemCompleted(ItemEvent {
                item: open.item(&id),
            })));
        }
        out
    }

    /// Whether a tool call is executing.
    pub fn tool_running(&self) -> bool {
        !self.tools.is_empty()
    }

    /// One delta per open item with its whole text: at offset 0 for text,
    /// and for tool output the last 32 KiB at its true offset.
    pub fn repair(&self) -> Vec<DaemonDelta> {
        let mut out = Vec::new();
        for open in self.texts.values().filter(|t| t.started && !t.text.is_empty()) {
            out.push(DaemonDelta {
                item_id: open.id.clone(),
                kind: open.kind.delta(),
                offset: 0,
                text: open.text.clone(),
            });
        }
        for (id, open) in &self.tools {
            if open.sent_chars == 0 {
                continue;
            }
            let window = tail_bytes(&open.window, STREAM_WINDOW_BYTES);
            out.push(DaemonDelta {
                item_id: id.clone(),
                kind: DeltaKind::ToolOutput,
                offset: open.sent_chars - char_len(window) as u64,
                text: window.to_owned(),
            });
        }
        out
    }

    fn text_id(&mut self, index: u64) -> String {
        match &self.response_id {
            Some(rid) => item_id(&format!("{rid}:{index}")),
            None => {
                self.fallback += 1;
                if self.turn_tag.is_empty() {
                    format!("it_{}_{index}", self.fallback)
                } else {
                    format!("it_{}_{}_{index}", self.turn_tag, self.fallback)
                }
            }
        }
    }
}

/// Whether an assistant message (`message_end`) was a model call, for the
/// usage's `model_calls`. Pi also ends a run that failed or was aborted
/// outside a model call (an abort while a tool runs) with an assistant
/// message of its own: stop reason `aborted` and no usage, which no call
/// made.
pub fn is_model_call(message: &Value, used: &HarnessUsage) -> bool {
    let empty = used.input_tokens == 0
        && used.output_tokens == 0
        && used.cache_read_tokens == 0
        && used.cache_write_tokens == 0;
    !(empty && message["stopReason"].as_str() == Some("aborted"))
}

/// `raw` when it is a valid item id (1 to 64 ASCII characters), else a
/// stable shortened form. The item id of the main agent's tool call `raw`.
pub fn item_id(raw: &str) -> String {
    if nanode_proto::is_valid_opaque_id(raw) {
        return raw.to_owned();
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut h);
    let ascii: String = raw.chars().filter(char::is_ascii_alphanumeric).take(40).collect();
    format!("{ascii}-{:016x}", h.finish())
}

impl OpenText {
    /// Streams `text`, redacted.
    fn send(&mut self, text: String, out: &mut Vec<Out>) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(&text);
        let offset = self.sent_chars;
        self.sent_chars += char_len(&text) as u64;
        out.push(Out::Delta(DaemonDelta {
            item_id: self.id.clone(),
            kind: self.kind.delta(),
            offset,
            text,
        }));
    }
}

impl OpenTool {
    /// Streams `text`, redacted.
    fn send(&mut self, id: &str, text: String) -> Vec<Out> {
        if text.is_empty() {
            return Vec::new();
        }
        let delta = DaemonDelta {
            item_id: id.to_owned(),
            kind: DeltaKind::ToolOutput,
            offset: self.sent_chars,
            text: text.clone(),
        };
        self.sent_chars += char_len(&text) as u64;
        // The head grows only while it is all that was streamed, so that it
        // stays one piece when a cut falls inside a character.
        if self.head.len() as u64 == self.sent_bytes {
            let room = TOOL_OUTPUT_HEAD_BYTES - self.head.len();
            self.head.push_str(cut_to_bytes(&text, room));
        }
        self.sent_bytes += text.len() as u64;
        self.window.push_str(&text);
        if self.window.len() > 2 * STREAM_WINDOW_BYTES {
            self.window = tail_bytes(&self.window, STREAM_WINDOW_BYTES).to_owned();
        }
        vec![Out::Delta(delta)]
    }

    /// The item ends: what was held back is streamed, unless the stream
    /// stopped.
    fn release(&mut self, id: &str, redactor: &Redactor) -> Vec<Out> {
        let held = std::mem::take(&mut self.held);
        if self.stopped {
            return Vec::new();
        }
        self.send(id, redactor.text(&held))
    }

    fn item(&self, id: &str) -> Item {
        Item {
            id: id.to_owned(),
            title: self.title.clone(),
            detail: ItemDetail::ToolCall(self.call.clone()),
        }
    }
}

/// `new` after what was `held` back, redacted, up to an end that could be
/// the start of a secret's value, which is held back in turn: a value
/// split across deltas is never sent in part (only the end of an open
/// stream waits, and only while it could be such a start).
fn release(redactor: &Redactor, held: &mut String, new: &str) -> String {
    held.push_str(new);
    let cut = redactor.hold_from(held);
    let rest = held.split_off(cut);
    let text = redactor.text(held);
    *held = rest;
    text
}

fn close_text(open: OpenText, full: String, out: &mut Vec<Out>) {
    if full.is_empty() && !open.started {
        return;
    }
    let full = nanode_proto::text::cut_to_bytes(&full, TEXT_ITEM_BYTES).to_owned();
    if !open.started {
        out.push(Out::Event(EventData::ItemStarted(ItemEvent {
            item: open.kind.item(&open.id, String::new()),
        })));
    }
    out.push(Out::Event(EventData::ItemCompleted(ItemEvent {
        item: open.kind.item(&open.id, full),
    })));
}

/// The text content of a tool result (`{content: [{type: "text", text}]}`).
fn result_text(result: &Value) -> String {
    let Some(content) = result.get("content").and_then(Value::as_array) else {
        return String::new();
    };
    content
        .iter()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether a call of `tool` runs a subagent whose tool calls are its
/// children: Pi's `run_subagent`, Claude Code's `Task` (`Agent` in newer
/// releases).
pub fn starts_subagent(tool: &str) -> bool {
    matches!(tool, "run_subagent" | "Task" | "Agent")
}

#[cfg(test)]
mod tests;
