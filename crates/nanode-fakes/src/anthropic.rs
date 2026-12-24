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

mod answer;
mod checks;
mod models;
mod respond;
mod routes;
mod script;
mod usage;

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use serde_json::Value;
use tokio::sync::watch;
use url::Url;

pub use models::{KNOWN_VERSIONS, ModelRules, default_betas, default_models};
pub use script::{
    CLOSING_TEXT, DEFAULT_CHUNK, NO_SCRIPT_TEXT, SCRIPT_CLOSE, SCRIPT_OPEN, ScriptError, recall_text,
};
pub use usage::{Usage, usage_for};

use crate::keys::random_hex;
use crate::serve::{Served, serve_listener};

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
            .route("/v1/messages", post(routes::messages))
            .route("/v1/messages/count_tokens", post(routes::count_tokens))
            .route("/v1/models", get(routes::list_models))
            .fallback(routes::other)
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

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}
