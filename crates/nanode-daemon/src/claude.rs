//! Claude Code as the agent's harness (decision 0032;
//! `docs/contracts/harness-claude-code.md`).
//!
//! The core drives one harness engine: inputs, turns, items, approvals and
//! liveness, in the vocabulary of Pi's RPC (`harness-pi.md`). This module
//! is the adapter that lets the unmodified `claude` binary sit behind that
//! engine:
//!
//! - [`Translator`] turns the engine's commands (`get_state`, `prompt`,
//!   `clear_queue`, `abort`) into Claude Code's stream-json input and
//!   control requests, and Claude Code's stream-json output into the
//!   engine's records (`agent_start`, `message_*`, `tool_execution_*`,
//!   `response`, ...), plus the few things only Claude Code says
//!   ([`Heard`]): a permission request, the plan's limit, a refused token,
//!   the end of what it was given.
//! - [`Plan`] decides which credential a `claude` process starts with and
//!   what the end of a run on the plan means (decision 0032, rule 4).
//! - [`launch`] builds the command line, the environment and what
//!   `claude` reads on its descriptors: the plan's token and the MCP
//!   configuration of Nanode's tools (`mcp.rs`).
//!
//! Nothing here does I/O but [`find_transcript`]; nothing here logs.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use nanode_proto::daemon::{ClaudePlanGetResult, ClaudePlanReportParams, ClaudePlanReportStatus};
use nanode_proto::{ErrorInfo, HarnessUsage, Secret, codes};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::harness::Launch;

/// The descriptor on which `claude` reads the plan's token
/// (`CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR`): a pipe, so that the token
/// is in no environment (`/proc/<pid>/environ` is readable by the agent's
/// own commands, which run as the same user), no argument and no file.
/// Claude Code reads it to the end at its start and gives its commands
/// neither the variable nor the token.
pub const TOKEN_FD: i32 = 3;

/// The descriptor on which `claude` reads its MCP configuration
/// (`--mcp-config /dev/fd/4`): it holds the bearer token of Nanode's MCP
/// server, which must reach no other process (`mcp.rs`).
pub const MCP_FD: i32 = 4;

/// What `claude` is given in place of its settings files: no hooks, no
/// way into `bypassPermissions` (harness-claude-code.md, Settings).
const SETTINGS: &str = r#"{"disableAllHooks":true,"permissions":{"disableBypassPermissionsMode":"disable"}}"#;

/// The credential `claude` sends to the forwarder in key mode. The
/// forwarder replaces it with the proxy token; it is not a key.
pub const DUMMY_KEY: &str = "nanode-dummy-claude-code-key";

/// The name of Nanode's MCP server in `--mcp-config`.
pub const MCP_SERVER: &str = "nanode";

/// What Claude Code puts before the name of a tool of Nanode's MCP server.
const MCP_PREFIX: &str = "mcp__nanode__";

/// Claude Code's tools that are taken away (`--disallowedTools`): they ask
/// someone at a terminal (questions, plan mode), outlive the run
/// (schedules, wake-ups) or move the agent out of the repository the
/// daemon captures (worktrees).
pub const DISALLOWED_TOOLS: &[&str] = &[
    "AskUserQuestion",
    "EnterPlanMode",
    "ExitPlanMode",
    "CronCreate",
    "CronDelete",
    "CronList",
    "ScheduleWakeup",
    "EnterWorktree",
    "ExitWorktree",
];

/// Taken away too on the user's key: WebSearch is a server-side tool the
/// API bills per search, which the model proxy's meter cannot see. (On the
/// plan it is the plan's. WebFetch stays: it fetches from the machine and
/// its summary is a model call on the thread's model, through the proxy.)
pub const DISALLOWED_ON_KEY: &[&str] = &["WebSearch"];

/// The message the daemon sends when a run goes on in a new `claude`
/// process after the plan ran out: the session is resumed, and this tells
/// the model to carry on (harness-claude-code.md, Plan used up).
pub const CONTINUE_ON_KEY: &str = "[Nanode: the user's Claude plan reached its usage limit, so this run goes on \
     on the user's own Anthropic API key. Nothing was lost. Carry on with the task from where you stopped.]";

/// The same, when Anthropic refused the plan's token.
pub const CONTINUE_ON_KEY_REFUSED: &str = "[Nanode: Anthropic refused the user's Claude plan sign-in, so this run \
     goes on on the user's own Anthropic API key. Nothing was lost. Carry on with the task from where you stopped.]";

// ---- Launch ---------------------------------------------------------------

/// Which credential a `claude` process runs on.
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    /// The user's Claude plan: its OAuth token, on [`TOKEN_FD`], straight
    /// to Anthropic.
    Plan(Secret),
    /// The user's own API key, through the forwarder and the model proxy:
    /// `ANTHROPIC_BASE_URL` at the forwarder, [`DUMMY_KEY`] as the bearer.
    Key { forwarder: SocketAddr },
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Plan(_) => f.write_str("Plan"),
            Self::Key { forwarder } => write!(f, "Key({forwarder})"),
        }
    }
}

/// Everything a `claude` process is started from.
pub struct Start<'a> {
    pub program: &'a Path,
    pub cwd: PathBuf,
    /// The machine's environment for the agent, the user's secrets
    /// included. Anything named `ANTHROPIC_*` or `CLAUDE_*` is dropped from
    /// it: the daemon alone says where `claude` sends its calls and on
    /// which credential.
    pub env: Vec<(String, String)>,
    /// `CLAUDE_CONFIG_DIR`, in the agent's home.
    pub config_dir: &'a Path,
    /// The MCP configuration (`mcp.rs`, [`crate::mcp::Server::config`]).
    pub mcp_config: &'a Secret,
    pub model: &'a str,
    /// The session: the thread's id.
    pub session: Uuid,
    /// The transcript to resume, when the session has one.
    pub resume: Option<PathBuf>,
    pub credential: &'a Credential,
}

/// The command line and environment of `claude` (harness-claude-code.md,
/// Launch).
pub fn launch(s: &Start<'_>) -> Launch {
    let mut env: Vec<(String, String)> = s
        .env
        .iter()
        .filter(|(name, _)| !name.starts_with("ANTHROPIC_") && !name.starts_with("CLAUDE_"))
        .cloned()
        .collect();
    let mut set = |name: &str, value: &str| env.push((name.to_owned(), value.to_owned()));
    set("CLAUDE_CONFIG_DIR", &s.config_dir.to_string_lossy());
    set("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    set("DISABLE_UPDATES", "1");
    set("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1");
    // The model proxy allows the thread's model only: every alias and
    // every subagent uses it.
    for name in [
        "ANTHROPIC_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "CLAUDE_CODE_SUBAGENT_MODEL",
    ] {
        set(name, s.model);
    }
    match s.credential {
        Credential::Plan(_) => set("CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR", &TOKEN_FD.to_string()),
        Credential::Key { forwarder } => {
            set("ANTHROPIC_BASE_URL", &format!("http://{forwarder}"));
            set("ANTHROPIC_AUTH_TOKEN", DUMMY_KEY);
        }
    }
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--permission-prompt-tool",
        "stdio",
        "--strict-mcp-config",
        // No settings file is read: the repository's and the config
        // directory's are the agent's to write, and could allow tools
        // without asking, add hooks, or send the plan's token elsewhere
        // through an `env` block. The daemon's own take their place.
        "--setting-sources=",
        "--settings",
        SETTINGS,
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect();
    args.push("--mcp-config".into());
    args.push(format!("/dev/fd/{MCP_FD}"));
    args.push("--model".into());
    args.push(s.model.to_owned());
    let mut disallowed = DISALLOWED_TOOLS.to_vec();
    if matches!(s.credential, Credential::Key { .. }) {
        disallowed.extend_from_slice(DISALLOWED_ON_KEY);
    }
    args.push("--disallowedTools".into());
    args.push(disallowed.join(","));
    match &s.resume {
        Some(transcript) => {
            args.push("--resume".into());
            args.push(transcript.to_string_lossy().into_owned());
            // The session may have been started on the other credential.
            args.push("--allow-account-switch".into());
        }
        None => {
            args.push("--session-id".into());
            args.push(s.session.to_string());
        }
    }
    let mut fds = vec![(MCP_FD, s.mcp_config.clone())];
    if let Credential::Plan(token) = s.credential {
        fds.push((TOKEN_FD, token.clone()));
    }
    Launch {
        program: s.program.to_path_buf(),
        args,
        cwd: s.cwd.clone(),
        env,
        fds,
    }
}

/// The name of Claude Code's project directory for `cwd`, in
/// `<config>/projects`: the path with every character that is not an ASCII
/// letter or digit replaced by `-`. (Claude Code cuts and hashes names over
/// 200 characters; the daemon finds a transcript by its file name,
/// [`find_transcript`], so only a restore writes into this one.)
pub fn project_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The transcript of `session`, `<config>/projects/*/<session>.jsonl`, if
/// there is one.
pub fn find_transcript(config_dir: &Path, session: Uuid) -> Option<PathBuf> {
    let name = format!("{session}.jsonl");
    std::fs::read_dir(config_dir.join("projects"))
        .ok()?
        .flatten()
        .map(|e| e.path().join(&name))
        .find(|p| p.is_file())
}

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

// ---- The translator -------------------------------------------------------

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

// ---- The plan -------------------------------------------------------------

/// What a `claude` process was started on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Plan,
    Key,
}

/// What to do before a run starts.
#[derive(Debug, PartialEq, Eq)]
pub enum BeforeRun {
    /// Ask `claude_plan.get` first.
    Ask,
    /// Start `claude` again on another credential (or model), then run.
    Restart,
    /// Run on the process as it is.
    Go,
}

/// What the end of a run on Claude Code means.
#[derive(Debug, PartialEq)]
pub enum RunEnd {
    /// The turn ends; with this failure when set.
    Finish(Option<ErrorInfo>),
    /// The plan ran out, or its token was refused, and the user has a
    /// key: the same turn goes on in a new process on the key.
    SwitchToKey(Why),
}

/// Why a turn left the plan for the key.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Why {
    Limited,
    Refused,
}

/// How long a plan found used up is taken to stay used up when Claude Code
/// gives no reset in the future: five hours, the plan's shortest window
/// and the control plane's own default.
pub const ASSUMED_RESET: chrono::TimeDelta = chrono::TimeDelta::hours(5);

/// The plan's state machine (decision 0032, rule 4;
/// harness-claude-code.md, Credentials). The token is kept in memory only.
#[derive(Default)]
pub struct Plan {
    answer: Option<ClaudePlanGetResult>,
    /// Ask again before the next run: `claude_plan.changed` came, or the
    /// token was refused.
    stale: bool,
    /// `claude_plan.changed` came since the last answer: an answer to it
    /// without a reset clears the limit this daemon found (another thread
    /// found the plan working, or the user connected another).
    changed: bool,
    /// The credential the running process was started on.
    started: Option<Credential>,
    /// When the plan whose token the running process uses was connected:
    /// what its reports carry, so that the control plane can tell them
    /// from reports about a token the user has since replaced.
    connected_at: Option<DateTime<Utc>>,
    /// Until when this daemon found the plan used up (Claude Code's reset,
    /// or [`ASSUMED_RESET`] from when it found it): the plan is not used
    /// again before, whatever an answer says, unless a change clears it.
    used_up_until: Option<DateTime<Utc>>,
    /// When the plan Anthropic refused was connected: its token is not
    /// used again, whatever an answer says, until the user connects
    /// another (a new `connected_at`).
    refused: Option<DateTime<Utc>>,
    /// The reset Claude Code last gave, when it was ahead: the one a
    /// message names (an assumed one is not named).
    told_reset: Option<DateTime<Utc>>,
    /// The plan ran out in the open run.
    limited_in_run: bool,
    refused_in_run: bool,
    /// The open turn switched from the plan to the key already: it does
    /// not again.
    switched_in_turn: bool,
    /// `limited` or `refused` was reported (or the control plane knew of a
    /// limit) and no `ok` since.
    bad_known: bool,
}

impl Plan {
    /// `claude_plan.get` was answered; `None` when it failed (the last
    /// answer, if any, stands).
    pub fn on_answer(&mut self, answer: Option<ClaudePlanGetResult>) {
        if let Some(answer) = answer {
            if answer.resets_at.is_some() {
                self.bad_known = true;
            }
            let replaced = self
                .answer
                .as_ref()
                .is_some_and(|a| a.connected_at != answer.connected_at);
            if replaced || (std::mem::take(&mut self.changed) && answer.resets_at.is_none()) {
                self.used_up_until = None;
            }
            self.answer = Some(answer);
        }
        self.stale = false;
    }

    /// `claude_plan.changed`.
    pub fn changed(&mut self) {
        self.stale = true;
        self.changed = true;
    }

    /// A turn starts: it may switch to the key once.
    pub fn turn_started(&mut self) {
        self.switched_in_turn = false;
    }

    /// The credential a process started now should use: the plan when
    /// there is a token and it is not used up (or there is no key to go on
    /// with), else the user's key.
    pub fn wanted(&self, now: DateTime<Utc>, forwarder: SocketAddr) -> Credential {
        let answer = self.answer.as_ref();
        let key = Credential::Key { forwarder };
        let refused = |a: &&ClaudePlanGetResult| a.connected_at.is_some() && a.connected_at == self.refused;
        let Some(token) = answer.filter(|a| !refused(a)).and_then(|a| a.token.clone()) else {
            return key;
        };
        let user_key = answer.is_some_and(|a| a.user_key);
        // A plan used up is still used when there is no key to go on with:
        // Claude Code then says when it resets.
        if self.resets_at().is_none_or(|r| r <= now) || !user_key {
            Credential::Plan(token)
        } else {
            key
        }
    }

    /// The process was started on `credential`.
    pub fn started(&mut self, credential: Credential) {
        self.connected_at = match credential {
            Credential::Plan(_) => self.answer.as_ref().and_then(|a| a.connected_at),
            Credential::Key { .. } => None,
        };
        self.started = Some(credential);
        self.limited_in_run = false;
        self.refused_in_run = false;
    }

    /// The mode the running process uses.
    pub fn mode(&self) -> Option<Mode> {
        self.started.as_ref().map(|c| match c {
            Credential::Plan(_) => Mode::Plan,
            Credential::Key { .. } => Mode::Key,
        })
    }

    /// Before a run starts on an idle process.
    pub fn before_run(&self, now: DateTime<Utc>, forwarder: SocketAddr, fresh: bool) -> BeforeRun {
        let differs = Some(self.wanted(now, forwarder)) != self.started;
        if !fresh && (self.stale || differs) {
            return BeforeRun::Ask;
        }
        if differs {
            BeforeRun::Restart
        } else {
            BeforeRun::Go
        }
    }

    /// A report about the running process's plan; none when the answer
    /// it started from had no `connected_at`.
    fn report(
        &self,
        status: ClaudePlanReportStatus,
        resets_at: Option<DateTime<Utc>>,
    ) -> Option<ClaudePlanReportParams> {
        Some(ClaudePlanReportParams {
            status,
            resets_at,
            connected_at: self.connected_at?,
        })
    }

    /// The run ended on the plan's limit, with Claude Code's reset if it
    /// gave one. The plan is taken as used up until that reset, or for
    /// [`ASSUMED_RESET`] when it is absent or past; the report to send, the
    /// first time in a run, says so.
    pub fn on_limited(
        &mut self,
        resets_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Option<ClaudePlanReportParams> {
        if self.mode() != Some(Mode::Plan) || self.limited_in_run {
            return None;
        }
        self.limited_in_run = true;
        self.bad_known = true;
        self.told_reset = resets_at.filter(|r| *r > now);
        let until = self.told_reset.unwrap_or(now + ASSUMED_RESET);
        self.used_up_until = Some(until.max(self.used_up_until.unwrap_or(until)));
        self.report(ClaudePlanReportStatus::Limited, Some(until))
    }

    /// Anthropic refused the plan's token. The report to send, once.
    pub fn on_auth_failed(&mut self) -> Option<ClaudePlanReportParams> {
        if self.mode() != Some(Mode::Plan) || self.refused_in_run {
            return None;
        }
        self.refused_in_run = true;
        self.refused = self.connected_at;
        self.bad_known = true;
        self.stale = true;
        self.report(ClaudePlanReportStatus::Refused, None)
    }

    /// The run ended (Claude Code is idle). What the turn does, and an
    /// `ok` to report when a run on the plan worked after a bad report.
    pub fn on_run_end(&mut self, aborted: bool, failed: bool) -> (RunEnd, Option<ClaudePlanReportParams>) {
        let limited = std::mem::take(&mut self.limited_in_run);
        let refused = std::mem::take(&mut self.refused_in_run);
        if refused {
            if !aborted && self.may_switch() {
                return (RunEnd::SwitchToKey(Why::Refused), None);
            }
            let error = ErrorInfo::new(
                codes::MODEL_ACCOUNT_MISSING,
                "Anthropic refused the Claude plan's token; connect the plan again in Settings, under Claude",
            );
            return (RunEnd::Finish(Some(error)), None);
        }
        if limited {
            if aborted {
                return (RunEnd::Finish(None), None);
            }
            if self.may_switch() {
                return (RunEnd::SwitchToKey(Why::Limited), None);
            }
            let told = self
                .answer
                .as_ref()
                .and_then(|a| a.resets_at)
                .max(self.told_reset);
            return (RunEnd::Finish(Some(usage_limit(told))), None);
        }
        if self.mode() == Some(Mode::Plan) && !failed && !aborted && self.bad_known {
            self.bad_known = false;
            self.used_up_until = None;
            self.told_reset = None;
            if let Some(answer) = self.answer.as_mut() {
                answer.resets_at = None;
            }
            return (
                RunEnd::Finish(None),
                self.report(ClaudePlanReportStatus::Ok, None),
            );
        }
        (RunEnd::Finish(None), None)
    }

    /// Whether the turn may leave the plan for the key, which it then
    /// does: once a turn, so that a key that cannot go on either ends it.
    fn may_switch(&mut self) -> bool {
        let may = self.answer.as_ref().is_some_and(|a| a.user_key) && !self.switched_in_turn;
        self.switched_in_turn |= may;
        may
    }

    /// When the plan resets, as last known: the control plane's or this
    /// daemon's, whichever is later.
    pub fn resets_at(&self) -> Option<DateTime<Utc>> {
        self.answer
            .as_ref()
            .and_then(|a| a.resets_at)
            .max(self.used_up_until)
    }
}

/// `usage_limit`, naming when the plan resets.
pub fn usage_limit(resets_at: Option<DateTime<Utc>>) -> ErrorInfo {
    let when = resets_at
        .map(|r| format!(" until {}", r.format("%Y-%m-%d %H:%M UTC")))
        .unwrap_or_default();
    ErrorInfo::new(
        codes::USAGE_LIMIT,
        format!(
            "The Claude plan's usage limit is reached{when}. Connect an Anthropic API key of your own in \
             Settings, under Claude, to go on before then."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines as Claude Code 2.1.346 wrote them (trimmed), in a run with a
    /// shell command, recorded against a scripted model API.
    const RUN: &str = r#"
{"type":"system","subtype":"init","cwd":"/w","session_id":"s-1","tools":["Bash"],"model":"m"}
{"type":"user","message":{"role":"user","content":"BASH please"},"session_id":"s-1","parent_tool_use_id":null,"uuid":"U1","isReplay":true}
{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1","usage":{"input_tokens":11,"output_tokens":1,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"run"}},"parent_tool_use_id":null}
{"type":"assistant","message":{"id":"msg_1","role":"assistant","content":[{"type":"text","text":"run"}]},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":1},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"Bash","input":{}}},"parent_tool_use_id":null}
{"type":"assistant","message":{"id":"msg_1","role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"echo hi","description":"say hi"}}]},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":2},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_stop"},"parent_tool_use_id":null}
{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"echo hi"},"tool_use_id":"toolu_1"}}
{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"hi","is_error":false}]},"parent_tool_use_id":null,"uuid":"x"}
{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_2","usage":{"input_tokens":20}}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_stop"},"parent_tool_use_id":null}
{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","result":"done"}
"#;

    fn lines(text: &str) -> Vec<Value> {
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).expect("json"))
            .collect()
    }

    /// Writes a prompt and gives its message the uuid the recording has.
    fn prompt(t: &mut Translator, id: &str, text: &str, uuid: &str) -> Command {
        let cmd =
            t.command(&json!({"type": "prompt", "id": id, "message": text, "streamingBehavior": "followUp"}));
        if let Some(sent) = t.sent.last_mut() {
            sent.uuid = uuid.to_owned();
        }
        cmd
    }

    fn records(outs: &[Heard]) -> Vec<String> {
        outs.iter()
            .map(|o| match o {
                Heard::Record(r) => {
                    let kind = r["type"].as_str().unwrap_or("").to_owned();
                    match r["assistantMessageEvent"]["type"].as_str() {
                        Some(e) => format!("{kind}:{e}"),
                        None => kind,
                    }
                }
                Heard::Child { .. } => "child".into(),
                Heard::ChildUsage(_) => "child_usage".into(),
                Heard::Permission(_) => "permission".into(),
                Heard::Reply(_) => "reply".into(),
                Heard::PlanLimited { .. } => "plan_limited".into(),
                Heard::AuthFailed => "auth_failed".into(),
                Heard::Idle { .. } => "idle".into(),
                Heard::Init { .. } => "init".into(),
            })
            .collect()
    }

    #[test]
    fn a_prompt_while_idle_starts_a_run_and_one_while_busy_is_queued() {
        let mut t = Translator::default();
        let cmd = prompt(&mut t, "c1", " /help", "U1");
        assert_eq!(cmd.lines.len(), 1);
        assert_eq!(cmd.lines[0]["type"], "user");
        assert_eq!(cmd.lines[0]["message"]["content"], " /help");
        assert_eq!(cmd.records[0]["data"]["disposition"], "started");
        assert_eq!(cmd.records[0]["id"], "c1");
        assert_eq!(cmd.records[1]["type"], "agent_start");
        let cmd = t
            .command(&json!({"type": "prompt", "id": "c2", "message": "more", "streamingBehavior": "steer"}));
        assert_eq!(cmd.lines[0]["priority"], "next");
        assert_eq!(
            cmd.records,
            vec![
                json!({"type": "response", "id": "c2", "command": "prompt", "success": true, "data": {"disposition": "queued"}})
            ]
        );
    }

    #[test]
    fn notes_go_before_the_text_in_the_same_message() {
        let mut t = Translator::default();
        let cmd =
            t.command(&json!({"type": "prompt", "id": "c1", "message": "go", "notes": "[Nanode notice] x"}));
        assert_eq!(
            cmd.lines[0]["message"]["content"],
            json!([{"type": "text", "text": "[Nanode notice] x"}, {"type": "text", "text": "go"}])
        );
    }

    #[test]
    fn a_recorded_run_becomes_the_engines_records() {
        let mut t = Translator::default();
        prompt(&mut t, "c1", "BASH please", "U1");
        let outs: Vec<Heard> = lines(RUN).iter().flat_map(|l| t.output(l)).collect();
        assert_eq!(
            records(&outs),
            vec![
                "init",
                "message_end",
                "message_start",
                "message_update:thinking_start",
                "message_update:thinking_delta",
                "message_update:thinking_end",
                "message_update:text_start",
                "message_update:text_delta",
                "message_update:text_end",
                "tool_execution_start",
                "message_end",
                "permission",
                "tool_execution_end",
                "message_start",
                "message_update:text_start",
                "message_update:text_delta",
                "message_update:text_end",
                "message_end",
                "idle",
            ]
        );
        let Heard::Record(user) = &outs[1] else { panic!() };
        assert_eq!(user["message"], json!({"role": "user", "content": "BASH please"}));
        let Heard::Record(start) = &outs[2] else { panic!() };
        assert_eq!(start["message"]["responseId"], "msg_1");
        let Heard::Record(end) = &outs[10] else { panic!() };
        assert_eq!(end["message"]["stopReason"], "toolUse");
        assert_eq!(
            end["message"]["usage"],
            json!({"input": 11, "output": 7, "cacheRead": 3, "cacheWrite": 2})
        );
        let Heard::Record(tool) = &outs[9] else { panic!() };
        assert_eq!(tool["toolName"], "Bash");
        assert_eq!(tool["args"]["command"], "echo hi");
        let Heard::Permission(p) = &outs[11] else { panic!() };
        assert_eq!(
            (
                p.request_id.as_str(),
                p.tool.as_str(),
                p.tool_use_id.as_str(),
                p.child
            ),
            ("perm-1", "Bash", "toolu_1", false)
        );
        let Heard::Record(done) = &outs[12] else { panic!() };
        assert_eq!(done["toolName"], "Bash");
        assert_eq!(done["result"]["content"][0]["text"], "hi");
        assert_eq!(
            outs.last(),
            Some(&Heard::Idle {
                aborted: false,
                error: None
            })
        );
        assert!(!t.busy());
    }

    #[test]
    fn a_queued_message_keeps_the_run_open_until_its_own_result() {
        let mut t = Translator::default();
        prompt(&mut t, "c1", "one", "U1");
        prompt(&mut t, "c2", "two", "U2");
        let result = json!({"type": "result", "is_error": false, "terminal_reason": "completed"});
        let replay = |uuid: &str, text: &str| json!({"type": "user", "message": {"role": "user", "content": text}, "uuid": uuid, "isReplay": true, "parent_tool_use_id": null});
        assert_eq!(records(&t.output(&replay("U1", "one"))), vec!["message_end"]);
        // U2 is still queued in Claude Code: no end yet.
        assert!(t.output(&result).is_empty());
        assert_eq!(records(&t.output(&replay("U2", "two"))), vec!["message_end"]);
        assert_eq!(
            t.output(&result),
            vec![Heard::Idle {
                aborted: false,
                error: None
            }]
        );
        // A local command's replay is nobody's input.
        assert!(t.output(&replay("other", "<local-command-stdout>")).is_empty());
    }

    #[test]
    fn mcp_tools_lose_their_prefix_and_a_subagents_calls_are_its_own() {
        let mut t = Translator::default();
        let a = json!({"type": "assistant", "parent_tool_use_id": "toolu_task", "message": {"content": [
            {"type": "tool_use", "id": "toolu_c", "name": "Read", "input": {"file_path": "/a"}}]}});
        let outs = t.output(&a);
        assert_eq!(
            outs,
            vec![Heard::Child {
                agent: "toolu_task".into(),
                record: json!({
            "type": "tool_execution_start", "toolCallId": "toolu_c", "toolName": "Read", "args": {"file_path": "/a"}})
            }]
        );
        let m = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_use", "id": "toolu_m", "name": "mcp__nanode__task_start", "input": {"command": "make"}}]}});
        let Heard::Record(r) = &t.output(&m)[0] else {
            panic!()
        };
        assert_eq!(r["toolName"], "task_start");
        let u = json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_m", "content": [{"type": "text", "text": "Started"}], "is_error": true}]}});
        let Heard::Record(r) = &t.output(&u)[0] else {
            panic!()
        };
        assert_eq!(
            (r["toolName"].as_str(), r["isError"].as_bool()),
            (Some("task_start"), Some(true))
        );
        // A subagent's model call counts.
        let s = |e: Value| json!({"type": "stream_event", "parent_tool_use_id": "toolu_task", "event": e});
        t.output(&s(
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 5}}}),
        ));
        t.output(&s(
            json!({"type": "message_delta", "usage": {"output_tokens": 2}}),
        ));
        let used = t.output(&s(json!({"type": "message_stop"})));
        assert_eq!(
            used,
            vec![Heard::ChildUsage(HarnessUsage {
                input_tokens: 5,
                output_tokens: 2,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                model_calls: 1
            })]
        );
        // Permission asked by a subagent.
        let p = json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool",
            "tool_name": "mcp__nanode__browser_open", "input": {}, "tool_use_id": "t", "agent_id": "a1"}});
        let Heard::Permission(p) = &t.output(&p)[0] else {
            panic!()
        };
        assert!(p.child);
        assert_eq!(p.tool, "browser_open");
    }

    #[test]
    fn an_abort_interrupts_once_and_the_run_ends_aborted() {
        let mut t = Translator::default();
        prompt(&mut t, "c1", "SLOW", "U1");
        prompt(&mut t, "c2", "queued", "U2");
        t.output(&json!({"type": "user", "message": {"content": "SLOW"}, "uuid": "U1", "isReplay": true}));
        let clear = t.command(&json!({"type": "clear_queue", "id": "c3"}));
        assert_eq!(
            clear.lines[0]["request"],
            json!({"subtype": "interrupt", "cancel_queued": true})
        );
        assert!(clear.records.is_empty());
        let abort = t.command(&json!({"type": "abort", "id": "c4"}));
        assert!(abort.lines.is_empty(), "one interrupt is enough");
        assert_eq!(abort.records[0]["command"], "abort");
        let outs = t.output(
            &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "c3",
            "response": {"still_queued": [], "cancelled": ["U2"]}}}),
        );
        let Heard::Record(r) = &outs[0] else { panic!() };
        assert_eq!(r["data"]["followUp"], json!(["queued"]));
        let end = t.output(
            &json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
            "terminal_reason": "aborted_streaming"}),
        );
        assert_eq!(
            end,
            vec![Heard::Idle {
                aborted: true,
                error: None
            }]
        );
        // Idle, an abort is answered at once.
        let abort = t.command(&json!({"type": "abort", "id": "c5"}));
        assert!(abort.lines.is_empty());
        assert_eq!(abort.records[0]["success"], true);
    }

    #[test]
    fn get_state_is_claude_codes_initialize() {
        let mut t = Translator::default();
        let cmd = t.command(&json!({"type": "get_state", "id": "c1"}));
        assert_eq!(
            cmd.lines[0],
            json!({"type": "control_request", "request_id": "c1", "request": {"subtype": "initialize"}})
        );
        let outs = t.output(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": "c1", "response": {}}}));
        assert_eq!(
            outs,
            vec![Heard::Record(
                json!({"type": "response", "id": "c1", "command": "get_state", "success": true})
            )]
        );
        // Another control request is refused.
        let outs = t.output(
            &json!({"type": "control_request", "request_id": "q", "request": {"subtype": "elicitation"}}),
        );
        let Heard::Reply(r) = &outs[0] else { panic!() };
        assert_eq!(r["response"]["subtype"], "error");
    }

    /// The plan running out, as Claude Code 2.1.346 reported it against a
    /// scripted API answering 429 with `anthropic-ratelimit-unified-status:
    /// rejected` (the real service's lines are not verified).
    const LIMIT: &str = r#"
{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1797048059,"rateLimitType":"five_hour","isUsingOverage":false}}
{"type":"user","message":{"role":"user","content":"LIMIT now"},"parent_tool_use_id":null,"uuid":"U1","isReplay":true}
{"type":"assistant","message":{"id":"a3","model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"You've hit your 5-hour limit · resets 4am (UTC)"}]},"parent_tool_use_id":null,"error":"rate_limit","is_api_error_message":true,"api_error_status":429,"api_error":"usage_limit_reached","api_error_params":{"rate_limit_info":{"status":"rejected","resetsAt":1797048059,"rateLimitType":"five_hour"}}}
{"type":"result","subtype":"success","is_error":true,"terminal_reason":"api_error","api_error_status":429,"api_error":"usage_limit_reached","result":"You've hit your 5-hour limit · resets 4am (UTC)"}
"#;

    #[test]
    fn the_plans_limit_is_said_with_its_reset_and_the_run_fails() {
        let mut t = Translator::default();
        prompt(&mut t, "c1", "LIMIT now", "U1");
        let outs: Vec<Heard> = lines(LIMIT).iter().flat_map(|l| t.output(l)).collect();
        let reset = Utc.timestamp_opt(1_797_048_059, 0).single();
        // Said once, by the error that ends the run, not by the event.
        let limited: Vec<&Heard> = outs
            .iter()
            .filter(|h| matches!(h, Heard::PlanLimited { .. }))
            .collect();
        assert_eq!(limited, vec![&Heard::PlanLimited { resets_at: reset }]);
        assert_eq!(
            outs.last(),
            Some(&Heard::Idle {
                aborted: false,
                error: Some("429 You've hit your 5-hour limit · resets 4am (UTC)".into())
            })
        );
        // A transient 429 is a retry notice, not the plan.
        let retry = t.output(
            &json!({"type": "system", "subtype": "api_retry", "attempt": 1, "max_retries": 10,
            "retry_delay_ms": 500, "error_status": 429, "error": "rate_limit"}),
        );
        let Heard::Record(r) = &retry[0] else { panic!() };
        assert_eq!(r["type"], "auto_retry_start");
        assert_eq!(r["errorMessage"], "429 rate_limit");
        assert_eq!(retry.len(), 1);
        let allowed =
            t.output(&json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed_warning"}}));
        assert!(allowed.is_empty());
        let auth = t.output(
            &json!({"type": "assistant", "parent_tool_use_id": null, "error": "authentication_failed",
            "message": {"content": [{"type": "text", "text": "Invalid API key"}]}}),
        );
        assert_eq!(auth, vec![Heard::AuthFailed]);
    }

    #[test]
    fn a_rejected_event_alone_is_not_the_end_of_the_plan() {
        let mut t = Translator::default();
        prompt(&mut t, "c1", "OVERAGE", "U1");
        let mut outs = t.output(
            &json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": 1_797_048_059,
            "isUsingOverage": true}}),
        );
        for line in [
            json!({"type": "user", "message": {"content": "OVERAGE"}, "uuid": "U1", "isReplay": true}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "a", "content": [{"type": "text", "text": "ok"}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "terminal_reason": "completed"}),
        ] {
            outs.extend(t.output(&line));
        }
        assert!(!records(&outs).contains(&"plan_limited".to_owned()), "{outs:?}");
        // The error that ends a run takes the event's reset when it has none.
        prompt(&mut t, "c2", "LIMIT", "U2");
        t.output(&json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": 1_797_048_059}}));
        let outs = t.output(
            &json!({"type": "assistant", "parent_tool_use_id": null, "error": "rate_limit", "api_error": "usage_limit_reached",
            "message": {"content": [{"type": "text", "text": "You've hit your limit"}]}}),
        );
        assert_eq!(
            outs,
            vec![Heard::PlanLimited {
                resets_at: Utc.timestamp_opt(1_797_048_059, 0).single()
            }]
        );
    }

    #[test]
    fn an_interrupt_with_nothing_running_ends_the_run() {
        // A queued message cancelled before it started: no `result` comes.
        let mut t = Translator::default();
        prompt(&mut t, "c1", "later", "U1");
        assert!(t.busy());
        t.command(&json!({"type": "abort", "id": "c2"}));
        let mut outs =
            t.output(&json!({"type": "command_lifecycle", "command_uuid": "U1", "state": "cancelled"}));
        outs.extend(t.output(
            &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "c2",
            "response": {"still_queued": []}}}),
        ));
        assert_eq!(
            outs.iter()
                .filter(|h| matches!(h, Heard::Idle { .. }))
                .collect::<Vec<_>>(),
            vec![&Heard::Idle {
                aborted: true,
                error: None
            }]
        );
        assert!(!t.busy());

        // As Claude Code 2.1.346 does it: the running message's replay comes
        // after the interrupt's answer, and its `result` ends the run.
        let mut t = Translator::default();
        prompt(&mut t, "c1", "SLOW one", "U1");
        prompt(&mut t, "c2", "later", "U2");
        t.output(&json!({"type": "command_lifecycle", "command_uuid": "U1", "state": "started"}));
        t.command(&json!({"type": "clear_queue", "id": "c3"}));
        let mut outs =
            t.output(&json!({"type": "command_lifecycle", "command_uuid": "U2", "state": "cancelled"}));
        outs.extend(t.output(
            &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "c3",
            "response": {"still_queued": [], "cancelled": ["U2"]}}}),
        ));
        assert!(!records(&outs).contains(&"idle".to_owned()), "{outs:?}");
        let replay = t.output(
            &json!({"type": "user", "message": {"content": "SLOW one"}, "uuid": "U1", "isReplay": true}),
        );
        assert!(records(&replay).contains(&"message_end".to_owned()), "{replay:?}");
        let end = t.output(
            &json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
            "terminal_reason": "aborted_streaming"}),
        );
        assert_eq!(
            end,
            vec![Heard::Idle {
                aborted: true,
                error: None
            }]
        );
    }

    #[test]
    fn a_resumed_run_queues_what_comes_next() {
        let mut t = Translator::resuming();
        let cont = t.command(&json!({"type": "continue", "message": CONTINUE_ON_KEY}));
        assert_eq!(cont.lines[0]["message"]["content"], CONTINUE_ON_KEY);
        assert!(cont.records.is_empty());
        let next = t.command(&json!({"type": "prompt", "id": "c9", "message": "and this"}));
        assert_eq!(next.records[0]["data"]["disposition"], "queued");
    }

    fn fwd() -> SocketAddr {
        "127.0.0.1:4100".parse().expect("addr")
    }

    fn connected() -> DateTime<Utc> {
        Utc.timestamp_opt(1_790_000_000, 0).single().expect("a time")
    }

    fn answer(token: bool, resets_at: Option<DateTime<Utc>>, user_key: bool) -> ClaudePlanGetResult {
        ClaudePlanGetResult {
            token: token.then(|| Secret::new("sk-ant-oat01-fake-dummy")),
            resets_at,
            user_key,
            connected_at: token.then(connected),
        }
    }

    #[test]
    fn the_plan_is_used_first_and_the_key_while_it_is_used_up() {
        let now = Utc::now();
        let mut plan = Plan::default();
        assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Ask);
        plan.on_answer(Some(answer(true, None, true)));
        let plan_cred = Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy"));
        assert_eq!(plan.wanted(now, fwd()), plan_cred.clone());
        plan.started(plan_cred.clone());
        assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Go);

        // The plan runs out mid-run: reported once, and the run goes on on
        // the key.
        let reset = now + chrono::TimeDelta::hours(2);
        assert_eq!(
            plan.on_limited(Some(reset), now),
            Some(ClaudePlanReportParams {
                status: ClaudePlanReportStatus::Limited,
                resets_at: Some(reset),
                connected_at: connected(),
            })
        );
        assert_eq!(plan.on_limited(Some(reset), now), None);
        assert_eq!(
            plan.on_run_end(false, true),
            (RunEnd::SwitchToKey(Why::Limited), None)
        );
        assert_eq!(plan.wanted(now, fwd()), Credential::Key { forwarder: fwd() });
        // Asked again before the start, even if the control plane has not
        // taken the report yet: the reset Claude Code gave stands.
        plan.on_answer(Some(answer(true, None, true)));
        assert_eq!(plan.wanted(now, fwd()), Credential::Key { forwarder: fwd() });
        plan.started(Credential::Key { forwarder: fwd() });
        assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Go);
        // A limit while on the key is nothing to report.
        assert_eq!(plan.on_limited(None, now), None);

        // After the reset, the next run asks and goes back to the plan.
        let later = reset + chrono::TimeDelta::minutes(1);
        assert_eq!(plan.before_run(later, fwd(), false), BeforeRun::Ask);
        plan.on_answer(Some(answer(true, Some(reset), true)));
        assert_eq!(plan.before_run(later, fwd(), true), BeforeRun::Restart);
        plan.started(plan.wanted(later, fwd()));
        assert_eq!(plan.mode(), Some(Mode::Plan));
        // A run that worked says so.
        let (end, report) = plan.on_run_end(false, false);
        assert_eq!(end, RunEnd::Finish(None));
        assert_eq!(
            report.map(|r| (r.status, r.connected_at)),
            Some((ClaudePlanReportStatus::Ok, connected()))
        );
        assert_eq!(plan.on_run_end(false, false), (RunEnd::Finish(None), None));
    }

    #[test]
    fn without_a_key_the_turn_ends_naming_the_reset() {
        let now = Utc::now();
        let mut plan = Plan::default();
        plan.on_answer(Some(answer(true, None, false)));
        plan.started(plan.wanted(now, fwd()));
        let reset = now + chrono::TimeDelta::hours(2);
        assert!(plan.on_limited(Some(reset), now).is_some());
        let (end, report) = plan.on_run_end(false, true);
        assert_eq!(report, None);
        let RunEnd::Finish(Some(error)) = end else {
            panic!("{end:?}")
        };
        assert_eq!(error.code, codes::USAGE_LIMIT.into());
        let named = reset.format("%Y-%m-%d %H:%M UTC").to_string();
        assert!(error.message.contains(&named), "{}", error.message);
        // Still on the plan (it says when it resets): no restart.
        assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Go);
        // A reset already past is no reset: none is named.
        plan.started(plan.wanted(now, fwd()));
        assert!(
            plan.on_limited(Some(now - chrono::TimeDelta::hours(1)), now)
                .is_some()
        );
        let (end, _) = plan.on_run_end(false, true);
        let RunEnd::Finish(Some(error)) = end else {
            panic!("{end:?}")
        };
        assert!(!error.message.contains(" UTC"), "{}", error.message);
    }

    #[test]
    fn a_plan_used_up_with_no_reset_ahead_stays_on_the_key() {
        let now = Utc::now();
        let mut plan = Plan::default();
        plan.on_answer(Some(answer(true, None, true)));
        plan.turn_started();
        plan.started(plan.wanted(now, fwd()));
        // No reset, or one already past: five hours are assumed, and said.
        for given in [None, Some(now - chrono::TimeDelta::minutes(5))] {
            plan.started(Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy")));
            let report = plan.on_limited(given, now).expect("a report");
            assert_eq!(report.status, ClaudePlanReportStatus::Limited);
            assert_eq!(report.resets_at, Some(now + ASSUMED_RESET));
            plan.limited_in_run = false;
        }
        plan.on_limited(None, now);
        assert_eq!(
            plan.on_run_end(false, true),
            (RunEnd::SwitchToKey(Why::Limited), None)
        );
        let key = Credential::Key { forwarder: fwd() };
        assert_eq!(plan.wanted(now, fwd()), key);
        // An answer that knows of no limit does not bring the plan back...
        plan.on_answer(Some(answer(true, None, true)));
        assert_eq!(plan.wanted(now, fwd()), key);
        // ...nor one whose reset is past.
        plan.on_answer(Some(answer(true, Some(now - chrono::TimeDelta::hours(1)), true)));
        assert_eq!(plan.wanted(now, fwd()), key);
        plan.started(key.clone());
        assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Go);

        // Once a turn: the plan met again in the same turn ends it.
        plan.on_answer(Some(answer(true, None, true)));
        plan.used_up_until = None;
        plan.started(Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy")));
        plan.on_limited(None, now);
        let (end, _) = plan.on_run_end(false, true);
        let RunEnd::Finish(Some(error)) = end else {
            panic!("{end:?}")
        };
        assert_eq!(error.code, codes::USAGE_LIMIT.into());
        // The next turn may switch again.
        plan.turn_started();
        plan.started(Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy")));
        plan.on_limited(None, now);
        assert_eq!(
            plan.on_run_end(false, true),
            (RunEnd::SwitchToKey(Why::Limited), None)
        );

        // After the assumed reset, the plan again.
        let later = now + ASSUMED_RESET + chrono::TimeDelta::minutes(1);
        assert_eq!(
            plan.wanted(later, fwd()),
            Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy"))
        );
        // A change the control plane says clears the limit: the plan works
        // elsewhere, or another one is connected.
        plan.changed();
        plan.on_answer(Some(answer(true, None, true)));
        assert_eq!(
            plan.wanted(now, fwd()),
            Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy"))
        );
        // A change that says the plan is still used up keeps the key.
        plan.started(Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy")));
        plan.turn_started();
        plan.on_limited(None, now);
        plan.changed();
        plan.on_answer(Some(answer(true, Some(now + chrono::TimeDelta::hours(1)), true)));
        assert_eq!(plan.wanted(now, fwd()), key);
    }

    #[test]
    fn a_refused_token_goes_on_on_the_key_in_the_same_turn() {
        let now = Utc::now();
        let mut plan = Plan::default();
        plan.on_answer(Some(answer(true, None, true)));
        plan.started(plan.wanted(now, fwd()));
        assert!(plan.on_auth_failed().is_some());
        assert_eq!(
            plan.on_run_end(false, true),
            (RunEnd::SwitchToKey(Why::Refused), None)
        );
        // The new process starts on the key, without asking first.
        assert_eq!(plan.wanted(now, fwd()), Credential::Key { forwarder: fwd() });
        plan.started(plan.wanted(now, fwd()));
        assert_eq!(plan.mode(), Some(Mode::Key));
    }

    #[test]
    fn a_refused_token_with_no_key_ends_the_turn_and_asks_again() {
        let now = Utc::now();
        let mut plan = Plan::default();
        plan.on_answer(Some(answer(true, None, false)));
        plan.started(plan.wanted(now, fwd()));
        assert_eq!(
            plan.on_auth_failed().map(|r| r.status),
            Some(ClaudePlanReportStatus::Refused)
        );
        let (end, _) = plan.on_run_end(false, true);
        let RunEnd::Finish(Some(error)) = end else {
            panic!()
        };
        assert_eq!(error.code, codes::MODEL_ACCOUNT_MISSING.into());
        assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Ask);
        // The control plane no longer gives a token: the key.
        plan.on_answer(Some(answer(false, None, true)));
        assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Restart);
    }

    #[test]
    fn a_changed_plan_is_asked_again_and_a_new_token_restarts() {
        let now = Utc::now();
        let mut plan = Plan::default();
        plan.on_answer(Some(answer(true, None, false)));
        plan.started(plan.wanted(now, fwd()));
        plan.changed();
        assert_eq!(plan.before_run(now, fwd(), false), BeforeRun::Ask);
        plan.on_answer(Some(answer(true, None, false)));
        assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Go);
        plan.on_answer(Some(ClaudePlanGetResult {
            token: Some(Secret::new("sk-ant-oat01-fake-other")),
            resets_at: None,
            user_key: false,
            connected_at: Some(connected() + chrono::TimeDelta::days(1)),
        }));
        assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Restart);
        // A failed ask keeps the last answer.
        plan.on_answer(None);
        assert_eq!(plan.before_run(now, fwd(), true), BeforeRun::Restart);
    }

    #[test]
    fn launch_sets_the_credential_and_nothing_else_can() {
        let dir = Path::new("/home/agent/.claude");
        let env = vec![
            ("PATH".to_owned(), "/bin".to_owned()),
            (
                "ANTHROPIC_API_KEY".to_owned(),
                "sk-ant-fake-users-secret".to_owned(),
            ),
            ("CLAUDE_CODE_USE_BEDROCK".to_owned(), "1".to_owned()),
        ];
        let plan = Credential::Plan(Secret::new("sk-ant-oat01-fake-dummy"));
        let mcp = Secret::new(
            r#"{"mcpServers":{"nanode":{"headers":{"Authorization":"Bearer nanode-mcp-dummy"}}}}"#,
        );
        let start = Start {
            program: Path::new("/opt/nanode/claude/claude"),
            cwd: PathBuf::from("/workspace/repo"),
            env: env.clone(),
            config_dir: dir,
            mcp_config: &mcp,
            model: "claude-x",
            session: Uuid::nil(),
            resume: None,
            credential: &plan,
        };
        let l = launch(&start);
        let get = |n: &str| l.env.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        // The token and the MCP configuration are on descriptors only.
        let fd = |n: i32| l.fds.iter().find(|(f, _)| *f == n).map(|(_, c)| c.expose());
        assert_eq!(fd(TOKEN_FD), Some("sk-ant-oat01-fake-dummy"));
        assert!(fd(MCP_FD).is_some_and(|c| c.contains("nanode-mcp-dummy")));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--mcp-config" && w[1] == "/dev/fd/4")
        );
        // No settings file is read; the daemon's settings stand.
        assert!(l.args.iter().any(|a| a == "--setting-sources="));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--settings" && w[1].contains("disableBypassPermissionsMode"))
        );
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN"), None);
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR"), Some("3"));
        assert!(!format!("{l:?}").contains("sk-ant"));
        assert!(!format!("{l:?}").contains("nanode-mcp-dummy"));
        assert!(
            !l.args
                .iter()
                .chain(l.env.iter().map(|(_, v)| v))
                .any(|a| a.contains("sk-ant") || a.contains("nanode-mcp-dummy"))
        );
        assert_eq!(l.program, PathBuf::from("/opt/nanode/claude/claude"));
        assert_eq!(get("ANTHROPIC_API_KEY"), None);
        assert_eq!(get("CLAUDE_CODE_USE_BEDROCK"), None);
        assert_eq!(get("ANTHROPIC_BASE_URL"), None);
        assert_eq!(get("CLAUDE_CODE_SUBAGENT_MODEL"), Some("claude-x"));
        assert_eq!(get("CLAUDE_CONFIG_DIR"), Some("/home/agent/.claude"));
        assert_eq!(get("PATH"), Some("/bin"));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--session-id" && w[1] == Uuid::nil().to_string())
        );
        assert!(!l.args.iter().any(|a| a == "--bare"));
        assert!(
            !l.args.iter().any(|a| a.contains("WebSearch")),
            "on the plan WebSearch is the plan's"
        );
        assert!(!format!("{plan:?}").contains("sk-ant"));

        let key = Credential::Key { forwarder: fwd() };
        let resumed = Start {
            resume: Some(PathBuf::from("/home/agent/.claude/projects/-w/x.jsonl")),
            credential: &key,
            env,
            ..start
        };
        let l = launch(&resumed);
        let get = |n: &str| l.env.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        assert_eq!(l.fds.iter().map(|(fd, _)| *fd).collect::<Vec<_>>(), [MCP_FD]);
        assert_eq!(l.program, PathBuf::from("/opt/nanode/claude/claude"));
        assert_eq!(get("ANTHROPIC_BASE_URL"), Some("http://127.0.0.1:4100"));
        assert_eq!(get("ANTHROPIC_AUTH_TOKEN"), Some(DUMMY_KEY));
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN"), None);
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--resume" && w[1].ends_with("x.jsonl"))
        );
        assert!(l.args.iter().any(|a| a == "--allow-account-switch"));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--disallowedTools" && w[1].ends_with(",WebSearch"))
        );
    }

    #[test]
    fn the_project_directory_is_the_path_with_dashes() {
        assert_eq!(project_name(Path::new("/tmp/work/repo-x")), "-tmp-work-repo-x");
        let dir = tempfile::tempdir().expect("tmp");
        let id = Uuid::new_v4();
        assert_eq!(find_transcript(dir.path(), id), None);
        let p = dir.path().join("projects").join(project_name(Path::new("/w/r")));
        std::fs::create_dir_all(&p).expect("mkdir");
        std::fs::write(p.join(format!("{id}.jsonl")), "{}\n").expect("write");
        assert_eq!(
            find_transcript(dir.path(), id),
            Some(p.join(format!("{id}.jsonl")))
        );
    }
}
