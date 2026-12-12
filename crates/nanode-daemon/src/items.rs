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
    EventData, Item, ItemDetail, ItemEvent, TextItem, ToolCall, ToolChannel, ToolOutput, ToolStatus,
};
use nanode_proto::text::{
    STREAM_WINDOW_BYTES, TOOL_OUTPUT_HEAD_BYTES, TOOL_OUTPUT_TAIL_BYTES, char_len, cut_to_bytes, tail_bytes,
};
use nanode_proto::{DeltaKind, HarnessUsage};
use serde_json::Value;
use uuid::Uuid;

use crate::redact::Redactor;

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
            input: cap_input(&redactor.json(&args)),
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
        out.push(Out::Delta(DaemonDelta {
            item_id: self.id.clone(),
            kind: self.kind.delta(),
            offset: char_len(&self.text) as u64,
            text: text.clone(),
        }));
        self.text.push_str(&text);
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

/// The channel and title for a tool, from the tables in harness-pi.md and
/// harness-claude-code.md.
fn channel_and_title(tool: &str, args: &Value) -> (ToolChannel, String) {
    let arg = |name: &str| args.get(name).and_then(Value::as_str).map(str::to_owned);
    match tool {
        "bash" => (
            ToolChannel::Shell,
            arg("command").unwrap_or_else(|| tool.to_owned()),
        ),
        // Background tasks (tasks.rs): the shell's work, beside it.
        "task_start" => (
            ToolChannel::Shell,
            arg("command").unwrap_or_else(|| "Start a background task".to_owned()),
        ),
        "task_output" => (
            ToolChannel::Shell,
            arg("task_id").map_or_else(
                || "Background tasks".to_owned(),
                |id| format!("Output of task {id}"),
            ),
        ),
        "task_stop" => (
            ToolChannel::Shell,
            arg("task_id").map_or_else(|| "Stop a task".to_owned(), |id| format!("Stop task {id}")),
        ),
        // Claude Code's own tools (harness-claude-code.md, Items).
        "Bash" => (
            ToolChannel::Shell,
            arg("command").unwrap_or_else(|| tool.to_owned()),
        ),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => (
            ToolChannel::Files,
            arg("file_path")
                .or_else(|| arg("notebook_path"))
                .unwrap_or_else(|| tool.to_owned()),
        ),
        "Glob" | "Grep" => (
            ToolChannel::Files,
            arg("pattern").unwrap_or_else(|| tool.to_owned()),
        ),
        "Task" | "Agent" => (
            ToolChannel::Agent,
            arg("description")
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Subagent".to_owned()),
        ),
        "WebFetch" => (
            ToolChannel::Other,
            arg("url").map_or_else(|| tool.to_owned(), |u| format!("Fetch {u}")),
        ),
        "read" | "edit" | "write" | "grep" | "find" | "ls" => (
            ToolChannel::Files,
            arg("path")
                .or_else(|| arg("file_path"))
                .unwrap_or_else(|| tool.to_owned()),
        ),
        "open_pull_request" => (
            ToolChannel::Nanode,
            arg("title").map_or_else(
                || "Open a pull request".to_owned(),
                |t| format!("Pull request: {t}"),
            ),
        ),
        // A subagent (harness-pi.md, Subagents): its title is the job's.
        "run_subagent" => (
            ToolChannel::Agent,
            arg("title")
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Subagent".to_owned()),
        ),
        "start_thread" => (
            ToolChannel::Nanode,
            arg("title").map_or_else(|| "Start a thread".to_owned(), |t| format!("Start thread: {t}")),
        ),
        "request_approval" => (
            ToolChannel::Nanode,
            arg("summary").map_or_else(|| "Ask for approval".to_owned(), |s| format!("Approval: {s}")),
        ),
        // The screen tools (p5-tools.md); the titles carry no page text.
        "browser_open" => (
            ToolChannel::Browser,
            arg("url").map_or_else(|| "Open a page".to_owned(), |u| format!("Open {u}")),
        ),
        "browser_click" | "browser_type" => {
            let verb = if tool == "browser_click" {
                "Click"
            } else {
                "Type into"
            };
            (
                ToolChannel::Browser,
                arg("ref").map_or_else(|| verb.to_owned(), |r| format!("{verb} {r}")),
            )
        }
        "browser_press" => (
            ToolChannel::Browser,
            arg("key").map_or_else(|| "Press a key".to_owned(), |k| format!("Press {k}")),
        ),
        "browser_snapshot" => (ToolChannel::Browser, "Read the page".to_owned()),
        "browser_eval" => (ToolChannel::Browser, "Run a script in the page".to_owned()),
        "browser_screenshot" | "screen_screenshot" => {
            let channel = if tool == "browser_screenshot" {
                ToolChannel::Browser
            } else {
                ToolChannel::Pixels
            };
            let shared = args.get("share").and_then(Value::as_bool) == Some(true);
            let title = match (shared, arg("title")) {
                (true, Some(title)) => format!("Share screenshot: {title}"),
                (true, None) => "Share screenshot".to_owned(),
                (false, _) if tool == "browser_screenshot" => "Screenshot of the page".to_owned(),
                (false, _) => "Screenshot".to_owned(),
            };
            (channel, title)
        }
        "browser_close" => (ToolChannel::Browser, "Close the browser".to_owned()),
        "screen_click" | "screen_move" | "screen_scroll" => {
            let verb = match tool {
                "screen_click" => "Click",
                "screen_move" => "Move",
                _ => "Scroll",
            };
            let n = |name: &str| args.get(name).and_then(Value::as_f64).map(|v| v.round() as i64);
            match (n("x"), n("y")) {
                (Some(x), Some(y)) => (ToolChannel::Pixels, format!("{verb} at ({x}, {y})")),
                _ => (ToolChannel::Pixels, verb.to_owned()),
            }
        }
        "screen_drag" => (ToolChannel::Pixels, "Drag".to_owned()),
        "screen_type" => (ToolChannel::Pixels, "Type text".to_owned()),
        "screen_key" => (
            ToolChannel::Pixels,
            arg("keys").map_or_else(|| "Press a key".to_owned(), |k| format!("Press {k}")),
        ),
        "record_screen" => (
            ToolChannel::Nanode,
            match (arg("action").as_deref(), arg("title")) {
                (Some("start"), _) => "Start recording the screen".to_owned(),
                (_, Some(title)) => format!("Publish recording: {title}"),
                _ => "Stop recording the screen".to_owned(),
            },
        ),
        _ => (ToolChannel::Other, tool.to_owned()),
    }
}

/// The first line of `s`, at most 200 characters.
fn one_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or("");
    nanode_proto::text::cut_to_chars(line, 200).to_owned()
}

/// `input` with every long string cut (see [`INPUT_STRING_BYTES`]).
fn cap_input(input: &Value) -> Value {
    match input {
        Value::String(s) if s.len() > INPUT_STRING_BYTES => Value::String(format!(
            "{}…[{} bytes cut]",
            nanode_proto::text::cut_to_bytes(s, INPUT_STRING_BYTES),
            s.len() - nanode_proto::text::cut_to_bytes(s, INPUT_STRING_BYTES).len()
        )),
        Value::Array(items) => Value::Array(items.iter().map(cap_input).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), cap_input(v))).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn deltas(out: &[Out]) -> Vec<(u64, String)> {
        out.iter()
            .filter_map(|o| match o {
                Out::Delta(d) => Some((d.offset, d.text.clone())),
                Out::Event(_) => None,
            })
            .collect()
    }

    fn types(out: &[Out]) -> Vec<String> {
        out.iter()
            .filter_map(|o| match o {
                Out::Event(e) => Some(e.tag().to_owned()),
                Out::Delta(_) => None,
            })
            .collect()
    }

    /// The id of the item a message with no `responseId` starts.
    fn first_fallback_id(items: &mut Items) -> String {
        let r = Redactor::default();
        items.message_start(&json!({"role": "assistant"}));
        items.message_update(&json!({"type": "text_start", "contentIndex": 0}), &r);
        let out = items.message_update(
            &json!({"type": "text_delta", "contentIndex": 0, "delta": "hello"}),
            &r,
        );
        out.iter()
            .find_map(|o| match o {
                Out::Event(EventData::ItemStarted(e)) => Some(e.item.id.clone()),
                _ => None,
            })
            .expect("an item started")
    }

    #[test]
    fn ids_made_without_a_response_id_do_not_repeat_in_the_next_turn() {
        // A client keys an item by its id alone (events.md, Items).
        let first = first_fallback_id(&mut Items::for_turn(Uuid::now_v7()));
        let second = first_fallback_id(&mut Items::for_turn(Uuid::now_v7()));
        assert_ne!(first, second);
        assert!(nanode_proto::is_valid_opaque_id(&first), "{first}");
    }

    #[test]
    fn text_blocks_become_items_with_adding_offsets_and_empty_ones_none() {
        let r = Redactor::default();
        let mut items = Items::default();
        items.message_start(&json!({"role": "assistant", "responseId": "msg_1"}));
        let mut out = Vec::new();
        out.extend(items.message_update(&json!({"type": "text_start", "contentIndex": 0}), &r));
        out.extend(items.message_update(&json!({"type": "text_end", "contentIndex": 0, "content": ""}), &r));
        assert!(out.is_empty(), "an empty block makes no item");
        out.extend(items.message_update(&json!({"type": "text_start", "contentIndex": 1}), &r));
        for d in ["Hé", "llo ", "日本"] {
            out.extend(
                items.message_update(&json!({"type": "text_delta", "contentIndex": 1, "delta": d}), &r),
            );
        }
        out.extend(items.message_update(
            &json!({"type": "text_end", "contentIndex": 1, "content": "Héllo 日本"}),
            &r,
        ));
        assert_eq!(types(&out), vec!["item.started", "item.completed"]);
        assert_eq!(
            deltas(&out),
            vec![(0, "Hé".into()), (2, "llo ".into()), (6, "日本".into())]
        );
        let Out::Event(EventData::ItemCompleted(done)) = &out[out.len() - 1] else {
            panic!()
        };
        assert_eq!(done.item.id, "msg_1:1");
        assert_eq!(
            serde_json::to_value(&done.item).unwrap(),
            json!({"id": "msg_1:1", "kind": "agent_message", "title": "Message", "text": "Héllo 日本"})
        );
    }

    #[test]
    fn an_aborted_stream_is_closed_by_message_end_and_repaired_until_then() {
        let r = Redactor::default();
        let mut items = Items::default();
        items.message_start(&json!({"responseId": "msg_2"}));
        items.message_update(&json!({"type": "thinking_start", "contentIndex": 0}), &r);
        items.message_update(
            &json!({"type": "thinking_delta", "contentIndex": 0, "delta": "hmm"}),
            &r,
        );
        let repair = items.repair();
        assert_eq!(repair.len(), 1);
        assert_eq!((repair[0].offset, repair[0].text.as_str()), (0, "hmm"));
        let out = items.message_end(&r);
        assert_eq!(types(&out), vec!["item.completed"]);
        assert!(items.repair().is_empty());
    }

    #[test]
    fn bash_output_is_sent_as_suffixes_and_stops_when_it_does_not_extend() {
        let r = Redactor::default();
        let mut items = Items::default();
        let start = json!({"toolCallId": "toolu_1", "toolName": "bash", "args": {"command": "make\nall"}});
        let out = items.tool_start(&start, &r);
        let Out::Event(EventData::ItemStarted(started)) = &out[0] else {
            panic!()
        };
        assert_eq!(started.item.title, "make");
        let up = |text: &str| json!({"toolCallId": "toolu_1", "partialResult": {"content": [{"type": "text", "text": text}]}});
        let mut out = Vec::new();
        out.extend(items.tool_update(
            &json!({"toolCallId": "toolu_1", "partialResult": {"content": []}}),
            &r,
        ));
        out.extend(items.tool_update(&up("a\n"), &r));
        out.extend(items.tool_update(&up("a\nb\n"), &r));
        assert_eq!(deltas(&out), vec![(0, "a\n".into()), (2, "b\n".into())]);
        assert_eq!(items.repair()[0].text, "a\nb\n");
        assert!(items.tool_update(&up("x"), &r).is_empty());
        assert!(
            items.tool_update(&up("a\nb\nc\n"), &r).is_empty(),
            "stopped for good"
        );
        let end = json!({"toolCallId": "toolu_1", "toolName": "bash", "isError": false, "durationMs": 7,
            "result": {"content": [{"type": "text", "text": "a\nb\nc\n"}], "structuredContent": {"exit_code": 2}}});
        let out = items.tool_end(&end, &r);
        let Out::Event(EventData::ItemCompleted(done)) = &out[0] else {
            panic!()
        };
        let v = serde_json::to_value(&done.item).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["exit_code"], 2);
        assert_eq!(v["duration_ms"], 7);
        assert_eq!(v["channel"], "shell");
        assert_eq!(
            v["output"],
            json!({"text": "a\nb\nc\n", "truncated": false, "total_bytes": 6})
        );
    }

    #[test]
    fn other_tools_send_an_update_only_when_it_extends_and_tokens_are_redacted() {
        let r = Redactor::default();
        r.add("git_token", "nanode-dummy-git-7");
        let mut items = Items::default();
        items.tool_start(
            &json!({"toolCallId": "t2", "toolName": "custom", "args": {"x": "nanode-dummy-git-7"}}),
            &r,
        );
        let up = |text: &str| json!({"toolCallId": "t2", "partialResult": {"content": [{"type": "text", "text": text}]}});
        assert_eq!(
            deltas(&items.tool_update(&up("step 1"), &r)),
            vec![(0, "step 1".into())]
        );
        assert!(items.tool_update(&up("other"), &r).is_empty());
        assert_eq!(
            deltas(&items.tool_update(&up("step 1 nanode-dummy-git-7"), &r)),
            vec![(6, " [redacted:git_token]".into())]
        );
        let out = items.close_all(&r);
        let Out::Event(EventData::ItemCompleted(done)) = &out[0] else {
            panic!()
        };
        let v = serde_json::to_value(&done.item).unwrap();
        assert_eq!(v["status"], "error");
        assert_eq!(v["input"], json!({"x": "[redacted:git_token]"}));
        assert_eq!(v["channel"], "other");
    }

    /// Everything `out` sends, deltas and events, as one text; and the
    /// deltas joined.
    fn sent(out: &[Out]) -> (String, String) {
        let mut all = String::new();
        let mut joined = String::new();
        for o in out {
            match o {
                Out::Delta(d) => {
                    all.push_str(&d.text);
                    joined.push_str(&d.text);
                }
                Out::Event(e) => all.push_str(&format!("{e:?}")),
            }
        }
        (all, joined)
    }

    #[test]
    fn a_value_split_across_deltas_is_never_sent_and_other_text_is_not_held() {
        let r = Redactor::default();
        let value = "tok-1-nanode-dummy";
        r.add_secrets([("APP_TOKEN", value)]);
        let text = format!("before {value} after");
        let want = "before [redacted:APP_TOKEN] after";
        for cut in 1..text.len() {
            let (a, b) = text.split_at(cut);
            // Message text.
            let mut items = Items::default();
            items.message_start(&json!({"responseId": "m"}));
            let mut out = items.message_update(&json!({"type": "text_start", "contentIndex": 0}), &r);
            for d in [a, b] {
                out.extend(
                    items.message_update(&json!({"type": "text_delta", "contentIndex": 0, "delta": d}), &r),
                );
            }
            out.extend(items.message_update(
                &json!({"type": "text_end", "contentIndex": 0, "content": text}),
                &r,
            ));
            let (all, joined) = sent(&out);
            assert!(!all.contains(value), "message, cut at {cut}: {all}");
            assert_eq!(joined, want, "message, cut at {cut}");
            // An aborted message, closed by its end.
            let mut items = Items::default();
            items.message_start(&json!({"responseId": "m"}));
            let mut out = items.message_update(&json!({"type": "text_start", "contentIndex": 0}), &r);
            for d in [a, b] {
                out.extend(
                    items.message_update(&json!({"type": "text_delta", "contentIndex": 0, "delta": d}), &r),
                );
            }
            out.extend(items.message_end(&r));
            let (all, joined) = sent(&out);
            assert!(!all.contains(value), "aborted message, cut at {cut}: {all}");
            assert_eq!(joined, want, "aborted message, cut at {cut}");
            // A command's output.
            let mut items = Items::default();
            let mut out = items.tool_start(
                &json!({"toolCallId": "t", "toolName": "bash", "args": {"command": "env"}}),
                &r,
            );
            for partial in [a, &text] {
                out.extend(items.tool_update(
                    &json!({"toolCallId": "t", "partialResult": {"content": [{"type": "text", "text": partial}]}}),
                    &r,
                ));
            }
            out.extend(items.tool_end(
                &json!({"toolCallId": "t", "toolName": "bash", "result": {"content": [{"type": "text", "text": text}]}}),
                &r,
            ));
            let (all, joined) = sent(&out);
            assert!(!all.contains(value), "tool output, cut at {cut}: {all}");
            assert_eq!(joined, want, "tool output, cut at {cut}");
        }
        // Text whose end could not start a value is sent at once.
        let mut items = Items::default();
        items.message_start(&json!({"responseId": "m"}));
        items.message_update(&json!({"type": "text_start", "contentIndex": 0}), &r);
        let out = items.message_update(
            &json!({"type": "text_delta", "contentIndex": 0, "delta": "all good"}),
            &r,
        );
        assert_eq!(deltas(&out), vec![(0, "all good".into())]);
        // Its end held only while it could, and released with what follows.
        let out = items.message_update(
            &json!({"type": "text_delta", "contentIndex": 0, "delta": " tok-1"}),
            &r,
        );
        assert_eq!(deltas(&out), vec![(8, " ".into())]);
        let out = items.message_update(
            &json!({"type": "text_delta", "contentIndex": 0, "delta": " ok"}),
            &r,
        );
        assert_eq!(deltas(&out), vec![(9, "tok-1 ok".into())]);
    }

    #[test]
    fn long_tool_output_is_repaired_from_its_last_32_kib() {
        let r = Redactor::default();
        let mut items = Items::default();
        items.tool_start(
            &json!({"toolCallId": "t3", "toolName": "bash", "args": {"command": "yes"}}),
            &r,
        );
        let mut acc = String::new();
        for _ in 0..50 {
            acc.push_str(&"y\n".repeat(1000));
            items.tool_update(
                &json!({"toolCallId": "t3", "partialResult": {"content": [{"type": "text", "text": acc}]}}),
                &r,
            );
        }
        let repair = &items.repair()[0];
        assert_eq!(repair.text.len(), STREAM_WINDOW_BYTES);
        assert_eq!(repair.offset as usize + repair.text.len(), acc.len());
    }

    /// The output `close_all` gives a tool that streamed `chunks`.
    fn closed_output(chunks: &[String]) -> Value {
        let r = Redactor::default();
        let mut items = Items::default();
        items.tool_start(
            &json!({"toolCallId": "t4", "toolName": "bash", "args": {"command": "x"}}),
            &r,
        );
        let mut acc = String::new();
        for chunk in chunks {
            acc.push_str(chunk);
            items.tool_update(
                &json!({"toolCallId": "t4", "partialResult": {"content": [{"type": "text", "text": acc}]}}),
                &r,
            );
        }
        let out = items.close_all(&r);
        let Out::Event(EventData::ItemCompleted(done)) = &out[0] else {
            panic!()
        };
        serde_json::to_value(&done.item).unwrap()["output"].clone()
    }

    #[test]
    fn close_all_keeps_the_output_cap_and_the_real_total() {
        // Short: all of it.
        let v = closed_output(&["ab".into(), "cd".into()]);
        assert_eq!(v, json!({"text": "abcd", "truncated": false, "total_bytes": 4}));

        // Within the window but over the cap: head and tail, as tool_end
        // would give them.
        let whole: String = (0..40_000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        let chunks: Vec<String> = whole
            .as_bytes()
            .chunks(1000)
            .map(|c| String::from_utf8(c.to_vec()).unwrap())
            .collect();
        let v = closed_output(&chunks);
        assert_eq!(v, serde_json::to_value(ToolOutput::from_full(&whole)).unwrap(),);

        // Far past the window, with characters of several bytes cut at the
        // head's end: the head is one piece and the total is real.
        let mut chunks = vec!["h".repeat(TOOL_OUTPUT_HEAD_BYTES - 1), "日本".into(), "x".into()];
        chunks.extend((0..100).map(|i| format!("{i:04}").repeat(500)));
        let whole: String = chunks.concat();
        let v = closed_output(&chunks);
        let text = v["text"].as_str().unwrap();
        assert_eq!(v["truncated"], true);
        assert_eq!(v["total_bytes"], whole.len() as u64);
        assert!(text.len() <= TOOL_OUTPUT_HEAD_BYTES + TOOL_OUTPUT_TAIL_BYTES);
        let head = "h".repeat(TOOL_OUTPUT_HEAD_BYTES - 1);
        assert!(text.starts_with(&head));
        assert!(
            !text[head.len()..].starts_with('x'),
            "the head skipped a character"
        );
        assert!(text.ends_with(tail_bytes(&whole, TOOL_OUTPUT_TAIL_BYTES)));
    }

    #[test]
    fn the_screen_tools_have_their_channels() {
        let cases = [
            (
                "browser_open",
                json!({"url": "http://localhost:3000/"}),
                "browser",
                "Open http://localhost:3000/",
            ),
            ("browser_click", json!({"ref": "e4"}), "browser", "Click e4"),
            (
                "screen_click",
                json!({"x": 10.4, "y": 20}),
                "pixels",
                "Click at (10, 20)",
            ),
            ("screen_screenshot", json!({}), "pixels", "Screenshot"),
            (
                "browser_screenshot",
                json!({"share": true, "title": "The board"}),
                "browser",
                "Share screenshot: The board",
            ),
            (
                "record_screen",
                json!({"action": "stop", "title": "Demo"}),
                "nanode",
                "Publish recording: Demo",
            ),
        ];
        for (tool, args, channel, title) in cases {
            let (c, t) = channel_and_title(tool, &args);
            assert_eq!((c.as_str(), t.as_str()), (channel, title), "{tool}");
        }
    }

    #[test]
    fn the_task_tools_are_on_the_shell_channel() {
        let cases = [
            ("task_start", json!({"command": "cargo test"}), "cargo test"),
            (
                "task_output",
                json!({"task_id": "t-abc234"}),
                "Output of task t-abc234",
            ),
            ("task_output", json!({}), "Background tasks"),
            ("task_stop", json!({"task_id": "t-abc234"}), "Stop task t-abc234"),
        ];
        for (tool, args, title) in cases {
            let (c, t) = channel_and_title(tool, &args);
            assert_eq!((c.as_str(), t.as_str()), ("shell", title), "{tool}");
        }
    }

    #[test]
    fn claude_codes_tools_have_their_channels() {
        let cases = [
            ("Bash", json!({"command": "make test"}), "shell", "make test"),
            ("Read", json!({"file_path": "/w/a.rs"}), "files", "/w/a.rs"),
            (
                "NotebookEdit",
                json!({"notebook_path": "/w/n.ipynb"}),
                "files",
                "/w/n.ipynb",
            ),
            ("Grep", json!({"pattern": "fn main"}), "files", "fn main"),
            (
                "Task",
                json!({"description": "Find the parser"}),
                "agent",
                "Find the parser",
            ),
            (
                "WebFetch",
                json!({"url": "https://example.com"}),
                "other",
                "Fetch https://example.com",
            ),
            ("TodoWrite", json!({}), "other", "TodoWrite"),
        ];
        for (tool, args, channel, title) in cases {
            let (c, t) = channel_and_title(tool, &args);
            assert_eq!((c.as_str(), t.as_str()), (channel, title), "{tool}");
        }
        assert!(starts_subagent("Task") && starts_subagent("run_subagent") && !starts_subagent("bash"));
    }

    #[test]
    fn a_subagent_and_a_new_thread_have_their_channels() {
        let (c, t) = channel_and_title(
            "run_subagent",
            &json!({"title": "Find the parser", "prompt": "…"}),
        );
        assert_eq!((c, t.as_str()), (ToolChannel::Agent, "Find the parser"));
        let (c, t) = channel_and_title("start_thread", &json!({"title": "Docs site"}));
        assert_eq!((c, t.as_str()), (ToolChannel::Nanode, "Start thread: Docs site"));
    }

    fn item_of(out: &[Out]) -> (String, ToolCall) {
        match out.last() {
            Some(Out::Event(EventData::ItemStarted(e) | EventData::ItemCompleted(e))) => match &e.item.detail
            {
                ItemDetail::ToolCall(call) => (e.item.id.clone(), call.clone()),
                other => panic!("not a tool call: {other:?}"),
            },
            other => panic!("not an item event: {other:?}"),
        }
    }

    #[test]
    fn a_subagents_tool_calls_carry_its_id_and_ids_of_their_own() {
        let r = Redactor::default();
        let start = |id: &str| json!({"toolCallId": id, "toolName": "bash", "args": {"command": "ls"}});
        let mut main = Items::for_turn(Uuid::now_v7());
        let (main_id, main_call) = item_of(&main.tool_start(&start("toolu_01AbC"), &r));
        assert_eq!(main_id, "toolu_01AbC");
        assert_eq!(main_call.agent_id, None);
        assert_eq!(
            main_call.terminal_id.as_deref(),
            Some(nanode_proto::AGENT_TERMINAL_ID)
        );

        let agent = item_id("toolu_01SubagentCallId");
        let mut child = Items::for_agent(&agent);
        // A child's Pi may give the same call ids as the main one does.
        let out = child.tool_start(&start("toolu_01AbC"), &r);
        let (id, call) = item_of(&out);
        assert_ne!(id, main_id);
        assert!(nanode_proto::is_valid_opaque_id(&id), "{id}");
        assert_eq!(id, item_id("toolu_01SubagentCallId/toolu_01AbC"));
        assert_eq!(call.agent_id.as_deref(), Some(agent.as_str()));
        assert_eq!(
            call.terminal_id, None,
            "a subagent's shell is not the agent terminal"
        );
        assert_eq!(call.channel, ToolChannel::Shell);
        // A long pair still makes a valid id, the same each time.
        let long = Items::for_agent(&"a".repeat(64)).tool_item_id(&"b".repeat(64));
        assert!(nanode_proto::is_valid_opaque_id(&long), "{long}");
        assert_eq!(
            long,
            Items::for_agent(&"a".repeat(64)).tool_item_id(&"b".repeat(64))
        );
        // Its end and close carry them too.
        let end = json!({"toolCallId": "toolu_01AbC", "toolName": "bash", "result": {"content": [{"type": "text", "text": "x"}]}});
        let (end_id, end_call) = item_of(&child.tool_end(&end, &r));
        assert_eq!(end_id, id);
        assert_eq!(end_call.agent_id.as_deref(), Some(agent.as_str()));
        child.tool_start(&start("toolu_02"), &r);
        let (_, closed) = item_of(&child.close_all(&r));
        assert_eq!(closed.status, ToolStatus::Error);
        assert_eq!(closed.agent_id.as_deref(), Some(agent.as_str()));
    }

    #[test]
    fn an_abort_pi_records_itself_is_not_a_model_call() {
        let none = HarnessUsage::default();
        let some = HarnessUsage {
            input_tokens: 12,
            ..HarnessUsage::default()
        };
        // Pi's own message for a run aborted while a tool ran.
        assert!(!is_model_call(&json!({"stopReason": "aborted"}), &none));
        // A call aborted while it streamed, a failed call, a normal one.
        assert!(is_model_call(&json!({"stopReason": "aborted"}), &some));
        assert!(is_model_call(&json!({"stopReason": "error"}), &none));
        assert!(is_model_call(&json!({"stopReason": "stop"}), &some));
    }
}
