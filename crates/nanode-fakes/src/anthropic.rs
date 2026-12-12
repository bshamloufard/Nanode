//! A fake of the Anthropic Messages API whose answers are scripted by the
//! conversation itself.
//!
//! Surface: `POST /v1/messages` (streaming and not),
//! `POST /v1/messages/count_tokens` and `GET /v1/models` (the models the
//! fake knows, `limit` honoured; what a key check calls). Shapes, event order and error bodies
//! follow the provider's current documentation (`docs/research/platform.md`
//! §8); where the fake had to guess, the code says "Guess:". A test that
//! passes against this fake proves Nanode's side only.
//!
//! # What it checks, as the provider does
//!
//! - `x-api-key` must equal the configured key, or one a test added with
//!   [`FakeAnthropic::accept_key`] (a user's own key): 401
//!   `authentication_error` otherwise. `anthropic-version` is required and must be a version the
//!   provider has published; every `anthropic-beta` value must be known.
//! - The body: `model` (unknown models are 404 `not_found_error`),
//!   `max_tokens` (1 up to the model's output cap), `messages` (non-empty,
//!   first one from the user; consecutive turns of one role are merged as the
//!   provider merges them), every `tool_use` answered by a `tool_result` in
//!   the next turn and every `tool_result` matching a `tool_use` in the
//!   turn before.
//! - Per model ([`ModelRules`]): `thinking: {type: "disabled"}` and
//!   `{type: "enabled", budget_tokens}` (400 on `claude-opus-5-5`, as
//!   decision 0010 says), sampling parameters, assistant prefill, and forced
//!   `tool_choice`. On `anthropic-version: 2026-10-21` sampling parameters
//!   are refused for every model.
//!
//! # The script language
//!
//! What the model says comes from a script inside the conversation, so a
//! test drives an agent with nothing but its prompt. The newest user
//! message whose text contains a script holds it. The fake answers model
//! call *k* of that conversation with step *k*, where *k* is one plus the
//! number of assistant messages after that user message. When the steps run
//! out it says [`CLOSING_TEXT`]; a conversation with no script gets
//! [`NO_SCRIPT_TEXT`].
//!
//! A script opens with a line holding only `[[nanode-fake-script` and
//! closes with a line holding only `]]`. In between:
//!
//! - `N:` alone on a line starts step N. Steps are numbered 1, 2, 3, … in
//!   order with no gaps.
//! - Every other line is a directive, `name: argument` or a bare `name`.
//!   Leading indentation is ignored.
//! - A line starting with `|` continues the text of the directive above it
//!   on a new line (one space after the `|` is dropped). Only `say`,
//!   `think`, `bash` and `tool` take continuation lines.
//! - Blank lines and lines starting with `#` are ignored.
//!
//! Directives that make content, one content block each, in order:
//!
//! | Directive | Block |
//! |---|---|
//! | `say: <text>` | text |
//! | `think: <text>` | thinking, with a dummy signature |
//! | `bash: <command>` | `tool_use` of `bash` with input `{"command": <command>}` |
//! | `tool: <name> <json object>` | `tool_use` of `<name>` with that input |
//! | `echo-result` | text: the text of the newest `tool_result` in the conversation |
//! | `recall: <needle>` | text: `recall "<needle>": yes` or `… no`, whether the needle occurs anywhere in the system prompt or messages, with every script removed first |
//!
//! A step with any `tool_use` block stops with `stop_reason` `tool_use`;
//! otherwise `end_turn`. Tool-use ids are generated (`toolu_…`). A tool
//! the request does not offer by its name gets Claude Code's name for it
//! when the request offers that: `Bash` for `bash`, `mcp__nanode__<name>`
//! for Nanode's tools.
//!
//! Directives that shape the answer:
//!
//! | Directive | Effect |
//! |---|---|
//! | `slow: <ms>` | pause before every delta of the step (non-streaming: the sum of those pauses before answering) |
//! | `chunk: <n>` | characters per text, thinking or tool-input delta (default 16) |
//! | `error: <status>` | answer the call with the provider's error body for that status (`retry-after` on 429 and 529); the step may hold nothing else |
//! | `error: spend-cap` | 429 with `error_code` `enforced_spend_limit_reached` and no `retry-after` |
//! | `error-once: <status>` | the first time this step is reached, answer like `error`; on the retry, the rest of the step |
//! | `stream-error: <status>` | after the blocks so far, an `event: error` of that status's type, then the stream ends (non-streaming: the HTTP error) |
//! | `hang` | after the blocks so far, stall with the stream open until the client goes away |
//!
//! `hang` and `stream-error` end a step: nothing may follow them. Statuses
//! are those the provider uses: 400, 401, 402, 403, 404, 409, 413, 429, 500,
//! 504, 529.
//!
//! Scripts are parsed strictly. An unknown directive, a missing argument,
//! a step out of order, a missing `]]`, or `echo-result` with no tool result
//! yet answers the call with 400 `invalid_request_error` whose message
//! starts `nanode fake script:` and names the line and the problem.
//!
//! ## Example
//!
//! A prompt that has the agent edit a file, commit, push, open a pull
//! request with an extension tool, and close:
//!
//! ```text
//! Change the greeting in README.md.
//!
//! [[nanode-fake-script
//! 1:
//!   say: I'll update the greeting.
//!   bash: sed -i 's/Hello/Hi/' README.md && git checkout -b nanode/greeting
//! 2:
//!   # The second call sees the bash result; this step commits and pushes.
//!   bash: git commit -am "Change the greeting"
//!   | git push origin nanode/greeting
//! 3:
//!   echo-result
//!   tool: open_pull_request {"title": "Change the greeting", "head": "nanode/greeting"}
//! 4:
//!   say: Opened the pull request.
//! ]]
//! ```
//!
//! Call 1 streams a text block and a `bash` tool use; Pi runs it and calls
//! again with the result, which gets step 2, and so on. A fifth call would
//! get [`CLOSING_TEXT`]. [`script`] builds such a block from step strings.
//!
//! # Usage
//!
//! Deterministic, so a test can predict the metered cost. With `B` the
//! request body's length in bytes and `T = ceil(B / 4)`:
//!
//! - no `cache_control` anywhere in the body: `input_tokens = T`, both
//!   cache fields 0;
//! - otherwise `cache_creation_input_tokens = floor(T / 4)`,
//!   `cache_read_input_tokens = floor(T / 4)`, `input_tokens` the rest; the
//!   creation tokens are reported under `ephemeral_1h_input_tokens` when any
//!   `cache_control` has `"ttl": "1h"`, else `ephemeral_5m_input_tokens`;
//! - `output_tokens = max(1, ceil(O / 4))`, `O` being the bytes of all text
//!   and thinking, plus each tool use's name and compact JSON input.
//!
//! `message_start` carries the input fields and `output_tokens: 1`; every
//! `message_delta` carries the whole usage, cumulative. `count_tokens`
//! answers `T`. [`usage_for`] computes the same numbers.

mod script;

use std::collections::{BTreeMap, HashSet};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use url::Url;

use script::{Block, Ending, Failure, Plan};
pub use script::{
    CLOSING_TEXT, DEFAULT_CHUNK, NO_SCRIPT_TEXT, SCRIPT_CLOSE, SCRIPT_OPEN, ScriptError, recall_text,
};

use crate::keys::random_hex;
use crate::serve::{Served, serve_listener};

/// `anthropic-version` values the provider has published.
pub const KNOWN_VERSIONS: &[&str] = &["2023-01-01", "2023-06-01", "2026-10-21"];

/// The largest body the fake accepts: the Messages limit of 128 MB
/// (`docs/research/platform.md` §8.4). Above it the answer is a plain 413,
/// as the provider's edge answers. Guess: MB read as MiB.
pub const MAX_BODY_BYTES: usize = 128 * 1024 * 1024;

/// Builds a script block from step strings, each holding that step's
/// directives one per line: `script(&["say: hi\nbash: ls", "say: done"])`.
pub fn script(steps: &[&str]) -> String {
    let mut s = format!("{SCRIPT_OPEN}\n");
    for (i, step) in steps.iter().enumerate() {
        s.push_str(&format!("{}:\n", i + 1));
        for line in step.lines() {
            s.push_str("  ");
            s.push_str(line);
            s.push('\n');
        }
    }
    s.push_str(SCRIPT_CLOSE);
    s.push('\n');
    s
}

/// What the provider refuses for one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRules {
    /// The largest `max_tokens`.
    pub max_output_tokens: u64,
    /// `thinking: {type: "disabled"}` is a 400.
    pub rejects_disabled_thinking: bool,
    /// `thinking: {type: "enabled", budget_tokens}` is a 400.
    pub rejects_budget_thinking: bool,
    /// `temperature`, `top_p`, `top_k` are a 400.
    pub rejects_sampling: bool,
    /// A conversation ending with an assistant message is a 400.
    pub rejects_prefill: bool,
    /// `tool_choice` of type `any` or `tool` is a 400.
    pub rejects_forced_tool_choice: bool,
}

impl ModelRules {
    /// The current models: every rule on.
    pub fn current() -> Self {
        Self {
            max_output_tokens: 128_000,
            rejects_disabled_thinking: true,
            rejects_budget_thinking: true,
            rejects_sampling: true,
            rejects_prefill: true,
            rejects_forced_tool_choice: true,
        }
    }

    /// An older model that accepts the legacy shapes.
    pub fn legacy() -> Self {
        Self {
            max_output_tokens: 64_000,
            rejects_disabled_thinking: false,
            rejects_budget_thinking: false,
            rejects_sampling: false,
            rejects_prefill: false,
            rejects_forced_tool_choice: false,
        }
    }
}

/// The models the fake knows by default and their rules.
pub fn default_models() -> BTreeMap<String, ModelRules> {
    let mut m = BTreeMap::new();
    for id in ["claude-opus-5-5", "claude-sonnet-5-5", "claude-fable-5-2"] {
        m.insert(id.to_owned(), ModelRules::current());
    }
    m.insert(
        "claude-haiku-5-5".to_owned(),
        ModelRules {
            // Accepted at effort `high` or below; the fake does not model effort.
            rejects_disabled_thinking: false,
            rejects_forced_tool_choice: false,
            ..ModelRules::current()
        },
    );
    m.insert("claude-haiku-4-5".to_owned(), ModelRules::legacy());
    m
}

/// `anthropic-beta` values the fake accepts by default. Guess: the
/// provider's full list is not published in one place; these are the ones
/// its documentation and Pi 1.7.0 name.
pub fn default_betas() -> Vec<String> {
    [
        "cache-diagnosis-2026-04-07",
        "code-execution-2025-08-25",
        "compact-2026-01-12",
        "context-1m-2025-08-07",
        "context-management-2025-06-27",
        "fast-mode-2026-02-01",
        "files-api-2025-04-14",
        "fine-grained-tool-streaming-2025-05-14",
        "inline-tools-2026-09-15",
        "interleaved-thinking-2025-05-14",
        "mcp-client-2025-11-20",
        "message-threads-2026-08-12",
        "mid-conversation-output-config-2026-07-01",
        "mid-conversation-system-clear-at-2026-08-21",
        "prompt-caching-2024-07-31",
        "server-side-fallback-2026-07-01",
        "skills-2025-10-02",
        "task-budgets-2026-03-13",
        "thinking-binding-controls-2026-08-01",
        "thinking-display-updates-2026-08-18",
        "token-efficient-tools-2025-02-19",
    ]
    .map(String::from)
    .to_vec()
}

/// How the fake behaves.
#[derive(Debug, Clone)]
pub struct FakeAnthropicConfig {
    /// The key it accepts in `x-api-key`. `None`: one is generated
    /// (`sk-ant-fake-…`).
    pub api_key: Option<String>,
    /// Known models and their rules.
    pub models: BTreeMap<String, ModelRules>,
    /// Accepted `anthropic-beta` values.
    pub betas: Vec<String>,
    /// `retry-after` on scripted 429 and 529 answers, in seconds.
    pub retry_after_secs: u64,
    /// Where to listen; port 0 picks a free port.
    pub addr: SocketAddr,
}

impl Default for FakeAnthropicConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            models: default_models(),
            betas: default_betas(),
            retry_after_secs: 1,
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        }
    }
}

/// Why a fake could not start.
#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    /// Binding the port.
    #[error("fake could not start: {0}")]
    Io(#[from] std::io::Error),
    /// A URL that does not parse.
    #[error("fake built a bad URL: {0}")]
    Url(#[from] url::ParseError),
}

/// Token counts as the fake reported them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// `input_tokens`.
    pub input_tokens: u64,
    /// `output_tokens`.
    pub output_tokens: u64,
    /// `cache_creation_input_tokens`.
    pub cache_creation_input_tokens: u64,
    /// `cache_read_input_tokens`.
    pub cache_read_input_tokens: u64,
    /// `cache_creation.ephemeral_5m_input_tokens`.
    pub cache_creation_5m: u64,
    /// `cache_creation.ephemeral_1h_input_tokens`.
    pub cache_creation_1h: u64,
}

impl Usage {
    fn to_json(self) -> Value {
        json!({
            "input_tokens": self.input_tokens,
            "cache_creation_input_tokens": self.cache_creation_input_tokens,
            "cache_read_input_tokens": self.cache_read_input_tokens,
            "cache_creation": {
                "ephemeral_5m_input_tokens": self.cache_creation_5m,
                "ephemeral_1h_input_tokens": self.cache_creation_1h,
            },
            "output_tokens": self.output_tokens,
            "service_tier": "standard",
        })
    }
}

/// The usage the fake reports for a request body and `output_bytes` of
/// generated content (see the module docs for the formula).
pub fn usage_for(body: &[u8], parsed: &Value, output_bytes: usize) -> Usage {
    let t = (body.len() as u64).div_ceil(4);
    let mut u = Usage {
        input_tokens: t,
        output_tokens: (output_bytes as u64).div_ceil(4).max(1),
        ..Usage::default()
    };
    let (cached, one_hour) = cache_controls(parsed);
    if cached {
        let quarter = t / 4;
        u.cache_creation_input_tokens = quarter;
        u.cache_read_input_tokens = quarter;
        u.input_tokens = t - 2 * quarter;
        if one_hour {
            u.cache_creation_1h = quarter;
        } else {
            u.cache_creation_5m = quarter;
        }
    }
    u
}

/// Whether the body has any `cache_control`, and whether any asks for 1h.
fn cache_controls(v: &Value) -> (bool, bool) {
    match v {
        Value::Object(o) => o.iter().fold((false, false), |(any, hour), (k, x)| {
            let (a, h) = if k == "cache_control" {
                (true, x.get("ttl").and_then(Value::as_str) == Some("1h"))
            } else {
                cache_controls(x)
            };
            (any || a, hour || h)
        }),
        Value::Array(a) => a.iter().fold((false, false), |(any, hour), x| {
            let (a, h) = cache_controls(x);
            (any || a, hour || h)
        }),
        _ => (false, false),
    }
}

/// Which endpoint a recorded call reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    /// `POST /v1/messages`.
    Messages,
    /// `POST /v1/messages/count_tokens`.
    CountTokens,
    /// `GET /v1/models`.
    Models,
    /// Anything else (answered 404).
    Other,
}

/// One request as the fake received it, and how it answered.
#[derive(Debug, Clone)]
pub struct RecordedCall {
    /// Order of arrival, from 1.
    pub seq: u64,
    /// The endpoint.
    pub endpoint: Endpoint,
    /// The method.
    pub method: String,
    /// Path and query as sent (`/v1/messages?beta=true`).
    pub path: String,
    /// Every header, names lowercase, in arrival order.
    pub headers: Vec<(String, String)>,
    /// The body parsed as JSON; `Null` when it is not JSON.
    pub body: Value,
    /// The body's length in bytes.
    pub body_len: usize,
    /// Whether `x-api-key` equalled the configured key.
    pub key_matched: bool,
    /// The status answered.
    pub status: u16,
    /// Whether the answer was a stream.
    pub stream: bool,
    /// The script step used, when one was.
    pub step: Option<usize>,
    /// The usage reported (the final, cumulative numbers).
    pub usage: Option<Usage>,
    /// The `request-id` header answered.
    pub request_id: String,
    /// The error message answered, for a refused call.
    pub error: Option<String>,
}

impl RecordedCall {
    /// The first value of a header (name in any case).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Whether `needle` occurs in any header value or in the body.
    pub fn contains(&self, needle: &str) -> bool {
        self.headers.iter().any(|(_, v)| v.contains(needle)) || self.body.to_string().contains(needle)
    }
}

struct World {
    calls: Vec<RecordedCall>,
    /// `(script text, step)` pairs whose `error-once` has fired.
    once_fired: HashSet<(String, usize)>,
}

struct Shared {
    cfg: FakeAnthropicConfig,
    api_key: String,
    /// Keys accepted besides `api_key`.
    extra_keys: Mutex<Vec<String>>,
    world: Mutex<World>,
    stopping: watch::Receiver<bool>,
    /// Streamed answers still being generated.
    open_streams: Arc<AtomicUsize>,
}

/// Counts one streamed answer as open while it lives.
struct OpenStream(Arc<AtomicUsize>);

impl OpenStream {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Shared {
    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn accepts(&self, key: &str) -> bool {
        key == self.api_key
            || self
                .extra_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|k| k == key)
    }
}

/// A running fake Anthropic API.
pub struct FakeAnthropic {
    shared: Arc<Shared>,
    base: Url,
    served: Option<Served>,
}

impl std::fmt::Debug for FakeAnthropic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeAnthropic")
            .field("base", &self.base.as_str())
            .finish_non_exhaustive()
    }
}

impl FakeAnthropic {
    /// Starts the fake.
    pub async fn start(cfg: FakeAnthropicConfig) -> Result<Self, FakeError> {
        let api_key = cfg
            .api_key
            .clone()
            .unwrap_or_else(|| format!("sk-ant-fake-{}", random_hex(32)));
        let listener = tokio::net::TcpListener::bind(cfg.addr).await?;
        let base = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
        let (stop_tx, stopping) = watch::channel(false);
        let shared = Arc::new(Shared {
            cfg,
            api_key,
            extra_keys: Mutex::new(Vec::new()),
            world: Mutex::new(World {
                calls: Vec::new(),
                once_fired: HashSet::new(),
            }),
            stopping,
            open_streams: Arc::new(AtomicUsize::new(0)),
        });
        let router = Router::new()
            .route("/v1/messages", post(messages))
            .route("/v1/messages/count_tokens", post(count_tokens))
            .route("/v1/models", axum::routing::get(list_models))
            .fallback(other)
            .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
            .with_state(shared.clone());
        let served = serve_listener(router, listener)?;
        // Long streams (`hang`) end when the server is asked to stop.
        let mut served_stop = served.stopping();
        tokio::spawn(async move {
            let _ = served_stop.wait_for(|s| *s).await;
            let _ = stop_tx.send(true);
        });
        tracing::info!(url = %base, "fake anthropic listening");
        Ok(Self {
            shared,
            base,
            served: Some(served),
        })
    }

    /// `http://127.0.0.1:<port>/`: what `ANTHROPIC_BASE_URL` should be.
    pub fn base_url(&self) -> &Url {
        &self.base
    }

    /// The key it accepts.
    pub fn api_key(&self) -> &str {
        &self.shared.api_key
    }

    /// Accept `key` too from now on, as a user's own key.
    pub fn accept_key(&self, key: &str) {
        self.shared
            .extra_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(key.to_owned());
    }

    /// Stop accepting a key [`FakeAnthropic::accept_key`] added (the user
    /// revoked it).
    pub fn revoke_key(&self, key: &str) {
        self.shared
            .extra_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k| k != key);
    }

    /// Every request so far, in order of arrival.
    pub fn calls(&self) -> Vec<RecordedCall> {
        self.shared.world().calls.clone()
    }

    /// The `POST /v1/messages` requests so far.
    pub fn message_calls(&self) -> Vec<RecordedCall> {
        self.calls()
            .into_iter()
            .filter(|c| c.endpoint == Endpoint::Messages)
            .collect()
    }

    /// Streamed answers still being generated: a stream counts from its
    /// first event until its last is sent or its reader goes away, as the
    /// provider stops generating when the connection closes.
    pub fn open_streams(&self) -> usize {
        self.shared.open_streams.load(Ordering::SeqCst)
    }

    /// Forgets the recorded requests and fired `error-once` steps.
    pub fn clear(&self) {
        let mut w = self.shared.world();
        w.calls.clear();
        w.once_fired.clear();
    }

    /// Stops serving; streams that hang are ended.
    pub async fn shutdown(mut self) {
        if let Some(s) = self.served.take() {
            s.shutdown().await;
        }
    }
}

/// An error the provider would answer.
struct ApiError {
    status: u16,
    kind: &'static str,
    message: String,
    error_code: Option<&'static str>,
}

impl ApiError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            kind: script::error_type_for(status).unwrap_or("api_error"),
            message: message.into(),
            error_code: None,
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new(400, message)
    }
}

/// The request id for one answer.
fn request_id() -> String {
    format!("req_fake{}", random_hex(24))
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// Starts a record and runs the common checks.
fn record(
    s: &Shared,
    endpoint: Endpoint,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &Bytes,
    request_id: &str,
) -> RecordedCall {
    let seq = s.world().calls.len() as u64 + 1;
    RecordedCall {
        seq,
        endpoint,
        method: method.to_string(),
        path: uri
            .path_and_query()
            .map_or_else(|| uri.path().to_owned(), |p| p.to_string()),
        headers: headers
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_owned(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: serde_json::from_slice(body).unwrap_or(Value::Null),
        body_len: body.len(),
        key_matched: header_str(headers, "x-api-key").is_some_and(|k| s.accepts(k)),
        status: 0,
        stream: false,
        step: None,
        usage: None,
        request_id: request_id.to_owned(),
        error: None,
    }
}

fn store(s: &Shared, call: RecordedCall) {
    let mut w = s.world();
    w.calls.push(call);
}

/// Headers, version and beta checks shared by both endpoints.
fn check_headers(s: &Shared, headers: &HeaderMap) -> Result<String, ApiError> {
    match header_str(headers, "x-api-key") {
        None => return Err(ApiError::new(401, "x-api-key header is required")),
        Some(k) if !s.accepts(k) => return Err(ApiError::new(401, "invalid x-api-key")),
        Some(_) => {}
    }
    // Guess: the exact wording of the two version messages.
    let version = header_str(headers, "anthropic-version")
        .ok_or_else(|| ApiError::invalid("anthropic-version: header is required"))?;
    if !KNOWN_VERSIONS.contains(&version) {
        return Err(ApiError::invalid(format!(
            "anthropic-version: {version:?} is not a valid version"
        )));
    }
    let unknown: Vec<&str> = headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|b| !b.is_empty() && !s.cfg.betas.iter().any(|k| k == b))
        .collect();
    if !unknown.is_empty() {
        return Err(ApiError::invalid(format!(
            "Unexpected value(s) `{}` for the `anthropic-beta` header.",
            unknown.join(", ")
        )));
    }
    Ok(version.to_owned())
}

/// The body as a JSON object.
fn parse_body(body: &Bytes) -> Result<serde_json::Map<String, Value>, ApiError> {
    // Guess: the wording of the provider's parse error.
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(ApiError::invalid("The request body must be a JSON object.")),
        Err(e) => Err(ApiError::invalid(format!(
            "There was an error parsing the body: {e}"
        ))),
    }
}

/// `model`, checked against the known models.
fn model_rules<'a>(
    s: &'a Shared,
    body: &serde_json::Map<String, Value>,
) -> Result<(String, &'a ModelRules), ApiError> {
    let model = match body.get("model") {
        None => return Err(ApiError::invalid("model: Field required")),
        Some(Value::String(m)) => m.clone(),
        Some(_) => return Err(ApiError::invalid("model: Input should be a valid string")),
    };
    let rules = s
        .cfg
        .models
        .get(&model)
        .ok_or_else(|| ApiError::new(404, format!("model: {model}")))?;
    Ok((model, rules))
}

/// The checks of a Messages body. Returns the messages and whether to stream.
fn check_messages_body(
    body: &serde_json::Map<String, Value>,
    model: &str,
    rules: &ModelRules,
    version: &str,
    need_max_tokens: bool,
) -> Result<(Vec<Value>, bool), ApiError> {
    if need_max_tokens {
        let max = match body.get("max_tokens") {
            None => return Err(ApiError::invalid("max_tokens: Field required")),
            Some(v) => v
                .as_u64()
                .ok_or_else(|| ApiError::invalid("max_tokens: Input should be a valid integer"))?,
        };
        if max < 1 {
            return Err(ApiError::invalid(
                "max_tokens: must be greater than or equal to 1",
            ));
        }
        if max > rules.max_output_tokens {
            return Err(ApiError::invalid(format!(
                "max_tokens: {max} > {}, which is the maximum allowed number of output tokens for {model}",
                rules.max_output_tokens
            )));
        }
    }
    let stream = match body.get("stream") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ApiError::invalid("stream: Input should be a valid boolean")),
    };
    let messages = match body.get("messages") {
        None => return Err(ApiError::invalid("messages: Field required")),
        Some(Value::Array(m)) => m.clone(),
        Some(_) => return Err(ApiError::invalid("messages: Input should be a valid list")),
    };
    if messages.is_empty() {
        return Err(ApiError::invalid("messages: at least one message is required"));
    }
    for (i, m) in messages.iter().enumerate() {
        let role = m.get("role").and_then(Value::as_str);
        if !matches!(role, Some("user" | "assistant" | "system")) {
            return Err(ApiError::invalid(format!(
                "messages.{i}.role: Input should be 'user', 'assistant' or 'system'"
            )));
        }
        if !matches!(m.get("content"), Some(Value::String(_) | Value::Array(_))) {
            return Err(ApiError::invalid(format!(
                "messages.{i}.content: Input should be a valid string or list"
            )));
        }
    }
    if messages[0].get("role").and_then(Value::as_str) != Some("user") {
        return Err(ApiError::invalid(
            "messages: first message must use the \"user\" role",
        ));
    }
    check_tool_pairs(&messages)?;
    let last_role = messages
        .iter()
        .rev()
        .filter_map(|m| m.get("role").and_then(Value::as_str))
        .find(|r| *r != "system");
    if rules.rejects_prefill && last_role == Some("assistant") {
        return Err(ApiError::invalid(
            "This model does not support assistant message prefill. The conversation must end with a user message.",
        ));
    }
    if let Some(thinking) = body.get("thinking") {
        let kind = thinking.get("type").and_then(Value::as_str).unwrap_or_default();
        let refused = match kind {
            "disabled" => rules.rejects_disabled_thinking,
            "enabled" => rules.rejects_budget_thinking,
            "adaptive" => false,
            other => {
                return Err(ApiError::invalid(format!(
                    "thinking.type: Input tag '{other}' found using 'type' does not match any of the expected tags: 'adaptive', 'disabled', 'enabled'"
                )));
            }
        };
        if refused {
            return Err(ApiError::invalid(format!(
                "\"thinking.type.{kind}\" is not supported for this model. Use \"thinking.type.adaptive\" and \"output_config.effort\" to control thinking behavior."
            )));
        }
        if kind == "enabled" {
            let budget = thinking.get("budget_tokens").and_then(Value::as_u64).unwrap_or(0);
            let max = body.get("max_tokens").and_then(Value::as_u64).unwrap_or(u64::MAX);
            if budget < 1024 {
                return Err(ApiError::invalid(
                    "thinking.enabled.budget_tokens: Input should be greater than or equal to 1024",
                ));
            }
            if budget >= max {
                return Err(ApiError::invalid(
                    "`max_tokens` must be greater than `thinking.budget_tokens`.",
                ));
            }
        }
    }
    for p in ["temperature", "top_p", "top_k"] {
        if body.contains_key(p) && (rules.rejects_sampling || version == "2026-10-21") {
            // Guess: the provider's wording.
            return Err(ApiError::invalid(format!(
                "`{p}` is not supported for this model."
            )));
        }
    }
    let forced = body
        .get("tool_choice")
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|t| matches!(t, "any" | "tool"));
    if forced && rules.rejects_forced_tool_choice {
        return Err(ApiError::invalid(
            "tool_choice: type \"tool\" and \"any\" are not supported for this model.",
        ));
    }
    Ok((messages, stream))
}

/// Every `tool_use` must be answered in the next turn and every
/// `tool_result` must answer the turn before. Consecutive user or assistant
/// messages are one turn, as the provider merges them.
fn check_tool_pairs(messages: &[Value]) -> Result<(), ApiError> {
    struct Turn<'a> {
        role: &'a str,
        first: usize,
        blocks: Vec<(usize, usize, &'a Value)>,
    }
    let mut turns: Vec<Turn<'_>> = Vec::new();
    for (i, m) in messages.iter().enumerate() {
        let role = m.get("role").and_then(Value::as_str).unwrap_or_default();
        let blocks: Vec<(usize, usize, &Value)> = match m.get("content") {
            Some(Value::Array(b)) => b.iter().enumerate().map(|(j, b)| (i, j, b)).collect(),
            _ => Vec::new(),
        };
        match turns.last_mut() {
            Some(t) if t.role == role && role != "system" => t.blocks.extend(blocks),
            _ => turns.push(Turn {
                role,
                first: i,
                blocks,
            }),
        }
    }
    let ids = |t: &Turn<'_>, kind: &str, field: &str| -> Vec<String> {
        t.blocks
            .iter()
            .filter(|(_, _, b)| b.get("type").and_then(Value::as_str) == Some(kind))
            .filter_map(|(_, _, b)| b.get(field).and_then(Value::as_str).map(str::to_owned))
            .collect()
    };
    for (n, turn) in turns.iter().enumerate() {
        let next = turns.get(n + 1);
        let uses = ids(turn, "tool_use", "id");
        if !uses.is_empty() {
            let answered = next
                .map(|t| ids(t, "tool_result", "tool_use_id"))
                .unwrap_or_default();
            let missing: Vec<&str> = uses
                .iter()
                .filter(|u| !answered.contains(u))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                return Err(ApiError::invalid(format!(
                    "messages.{}: `tool_use` ids were found without `tool_result` blocks immediately after: {}. Each `tool_use` block must have a corresponding `tool_result` block in the next message.",
                    turn.first,
                    missing.join(", ")
                )));
            }
        }
        let previous_uses = n
            .checked_sub(1)
            .map(|p| ids(&turns[p], "tool_use", "id"))
            .unwrap_or_default();
        for (i, j, b) in &turn.blocks {
            if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
            if !previous_uses.iter().any(|u| u == id) {
                return Err(ApiError::invalid(format!(
                    "messages.{i}.content.{j}: unexpected `tool_use_id` found in `tool_result` blocks: {id}. Each `tool_result` block must have a corresponding `tool_use` block in the previous message."
                )));
            }
        }
    }
    Ok(())
}

fn error_response(s: &Shared, e: &ApiError, request_id: &str) -> Response {
    let mut error = json!({ "type": e.kind, "message": e.message });
    if let Some(code) = e.error_code {
        error["details"] = json!({ "error_code": code });
    }
    let body = json!({ "type": "error", "error": error, "request_id": request_id });
    let mut resp = (
        StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response();
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(request_id) {
        h.insert("request-id", v);
    }
    if (e.status == 429 && e.error_code.is_none()) || e.status == 529 {
        h.insert("retry-after", HeaderValue::from(s.cfg.retry_after_secs));
    }
    if e.status == 429 {
        rate_limit_headers(h, 0);
    }
    resp
}

/// `anthropic-ratelimit-*` headers with `remaining` requests left.
fn rate_limit_headers(h: &mut HeaderMap, remaining: u64) {
    let reset = (chrono::Utc::now() + chrono::Duration::seconds(60))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for kind in ["requests", "tokens", "input-tokens", "output-tokens"] {
        let limit: u64 = if kind == "requests" { 4000 } else { 2_000_000 };
        let left = if remaining == 0 { 0 } else { limit - 1 };
        for (suffix, value) in [
            ("limit", limit.to_string()),
            ("remaining", left.to_string()),
            ("reset", reset.clone()),
        ] {
            if let (Ok(name), Ok(v)) = (
                axum::http::HeaderName::from_bytes(format!("anthropic-ratelimit-{kind}-{suffix}").as_bytes()),
                HeaderValue::from_str(&value),
            ) {
                h.insert(name, v);
            }
        }
    }
}

/// The tool of the request's `tools` a script's `name` means: that name,
/// else Claude Code's for it, else `name` as it is.
fn offered_tool(tools: Option<&Value>, name: &str) -> String {
    let offered = |n: &str| {
        tools
            .and_then(Value::as_array)
            .is_some_and(|t| t.iter().any(|t| t["name"] == n))
    };
    let claude_code = if name == "bash" {
        "Bash".to_owned()
    } else {
        format!("mcp__nanode__{name}")
    };
    if !offered(name) && offered(&claude_code) {
        claude_code
    } else {
        name.to_owned()
    }
}

fn failure_error(f: Failure) -> ApiError {
    let message = match f.status {
        429 if f.spend_cap => "You have reached your usage tier's monthly spend cap.",
        429 => "This request would exceed your organization's rate limit.",
        529 => "Overloaded",
        500 => "Internal server error",
        504 => "Request timed out",
        _ => "Scripted failure from the fake model.",
    };
    ApiError {
        status: f.status,
        kind: f.error_type(),
        message: message.to_owned(),
        error_code: f.spend_cap.then_some("enforced_spend_limit_reached"),
    }
}

async fn messages(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let rid = request_id();
    let mut call = record(&s, Endpoint::Messages, &method, &uri, &headers, &body, &rid);
    let fail = |call: &mut RecordedCall, e: ApiError| {
        call.status = e.status;
        call.error = Some(e.message.clone());
        let resp = error_response(&s, &e, &rid);
        store(&s, call.clone());
        resp
    };
    let version = match check_headers(&s, &headers) {
        Ok(v) => v,
        Err(e) => return fail(&mut call, e),
    };
    let parsed = match parse_body(&body) {
        Ok(p) => p,
        Err(e) => return fail(&mut call, e),
    };
    let (model, rules) = match model_rules(&s, &parsed) {
        Ok(m) => m,
        Err(e) => return fail(&mut call, e),
    };
    let (msgs, stream) = match check_messages_body(&parsed, &model, rules, &version, true) {
        Ok(x) => x,
        Err(e) => return fail(&mut call, e),
    };
    call.stream = stream;
    let mut plan = match script::plan_for(&msgs, parsed.get("system")) {
        Ok(p) => p,
        Err(e) => return fail(&mut call, ApiError::invalid(e.to_string())),
    };
    for b in &mut plan.blocks {
        if let Block::ToolUse { name, .. } = b {
            *name = offered_tool(parsed.get("tools"), name);
        }
    }
    call.step = plan.step;
    if let Some(f) = plan.failure {
        return fail(&mut call, failure_error(f));
    }
    if let (Some(f), Some(step)) = (plan.failure_once, plan.step) {
        let script_text = msgs
            .iter()
            .rev()
            .map(script::message_text)
            .find(|t| t.contains(SCRIPT_OPEN))
            .unwrap_or_default();
        let first = s.world().once_fired.insert((script_text, step));
        if first {
            return fail(&mut call, failure_error(f));
        }
        plan.failure_once = None;
    }

    let answer = Answer::build(&plan, &model);
    let usage = usage_for(&body, &Value::Object(parsed), answer.output_bytes);
    call.status = 200;
    // A stream that ends in an error or a hang reports no final usage.
    call.usage = (plan.ending == Ending::Complete || !stream).then_some(usage);
    if !stream {
        if let Ending::StreamError(f) = plan.ending {
            return fail(&mut call, failure_error(f));
        }
        store(&s, call);
        let total = plan.delay * answer.delta_count(plan.chunk) as u32;
        if plan.ending == Ending::Hang {
            wait_forever(s.stopping.clone(), None).await;
            return error_response(
                &s,
                &ApiError::new(500, "fake stopped while the request hung"),
                &rid,
            );
        }
        tokio::time::sleep(total).await;
        let mut resp = (
            StatusCode::OK,
            [("content-type", "application/json")],
            answer.message_json(&usage).to_string(),
        )
            .into_response();
        success_headers(resp.headers_mut(), &rid);
        return resp;
    }
    store(&s, call);
    let (tx, mut rx) = mpsc::channel::<Bytes>(32);
    let open = OpenStream::new(&s.open_streams);
    tokio::spawn(async move {
        stream_answer(tx, answer, plan, usage, s.stopping.clone()).await;
        drop(open);
    });
    let body = Body::from_stream(futures_util::stream::poll_fn(move |cx| {
        rx.poll_recv(cx).map(|o| o.map(Ok::<_, Infallible>))
    }));
    let mut resp = Response::new(body);
    let h = resp.headers_mut();
    h.insert(
        "content-type",
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    h.insert("cache-control", HeaderValue::from_static("no-cache"));
    success_headers(h, &rid);
    resp
}

fn success_headers(h: &mut HeaderMap, rid: &str) {
    if let Ok(v) = HeaderValue::from_str(rid) {
        h.insert("request-id", v);
    }
    rate_limit_headers(h, 1);
}

/// Waits until the server stops or, when given, the stream's reader goes.
async fn wait_forever(mut stopping: watch::Receiver<bool>, tx: Option<&mpsc::Sender<Bytes>>) {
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
struct Answer {
    id: String,
    model: String,
    blocks: Vec<(Block, Option<String>)>,
    stop_reason: &'static str,
    output_bytes: usize,
}

const DUMMY_SIGNATURE: &str = "bmFub2RlLWZha2Utc2lnbmF0dXJl";

impl Answer {
    fn build(plan: &Plan, model: &str) -> Self {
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

    fn message_json(&self, usage: &Usage) -> Value {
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

    fn delta_count(&self, chunk: usize) -> usize {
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
async fn stream_answer(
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

async fn count_tokens(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let rid = request_id();
    let mut call = record(&s, Endpoint::CountTokens, &method, &uri, &headers, &body, &rid);
    let result = (|| {
        let version = check_headers(&s, &headers)?;
        let parsed = parse_body(&body)?;
        let (model, rules) = model_rules(&s, &parsed)?;
        check_messages_body(&parsed, &model, rules, &version, false)?;
        Ok::<_, ApiError>((body.len() as u64).div_ceil(4))
    })();
    match result {
        Ok(tokens) => {
            call.status = 200;
            store(&s, call);
            let mut resp = (
                StatusCode::OK,
                [("content-type", "application/json")],
                json!({ "input_tokens": tokens }).to_string(),
            )
                .into_response();
            success_headers(resp.headers_mut(), &rid);
            resp
        }
        Err(e) => {
            call.status = e.status;
            call.error = Some(e.message.clone());
            store(&s, call);
            error_response(&s, &e, &rid)
        }
    }
}

/// `GET /v1/models`: the models the fake knows, as the provider lists
/// them.
async fn list_models(State(s): State<Arc<Shared>>, method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let rid = request_id();
    let mut call = record(&s, Endpoint::Models, &method, &uri, &headers, &Bytes::new(), &rid);
    if let Err(e) = check_headers(&s, &headers) {
        call.status = e.status;
        call.error = Some(e.message.clone());
        store(&s, call);
        return error_response(&s, &e, &rid);
    }
    let limit = uri
        .query()
        .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("limit=")))
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(20);
    let data: Vec<Value> = s
        .cfg
        .models
        .keys()
        .take(limit)
        .map(
            |id| json!({"type": "model", "id": id, "display_name": id, "created_at": "2026-01-01T00:00:00Z"}),
        )
        .collect();
    call.status = 200;
    store(&s, call);
    let body = json!({
        "data": data,
        "has_more": data.len() < s.cfg.models.len(),
        "first_id": data.first().and_then(|m| m.get("id")),
        "last_id": data.last().and_then(|m| m.get("id")),
    });
    let mut resp = (
        StatusCode::OK,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&rid) {
        resp.headers_mut().insert("request-id", v);
    }
    resp
}

async fn other(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let rid = request_id();
    let mut call = record(&s, Endpoint::Other, &method, &uri, &headers, &body, &rid);
    let e = ApiError::new(404, "Not Found");
    call.status = 404;
    call.error = Some(e.message.clone());
    store(&s, call);
    error_response(&s, &e, &rid)
}
