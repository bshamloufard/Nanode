//! Metering a model call as its answer passes through.
//!
//! [`UsageReader`] reads `usage` from a copy of the bytes. Anthropic's: from
//! the SSE events `message_start` and `message_delta` (whose counts are
//! cumulative, so each overwrites what came before), or from a JSON body at
//! the end. OpenAI's Responses: from the `response` of the last event,
//! `response.completed`, `response.incomplete` or `response.failed`, or from
//! a JSON body; its `input_tokens` include the cached ones, which are taken
//! out. A call on a ChatGPT plan is metered the same and costs nothing in
//! Nanode's figures (decision 0031).
//! [`Meter`] owns one call's ledger row and writes it exactly once, when the
//! answer ends, fails, or is dropped because the client went away.
//!
//! A successful answer cut short before the provider's final usage (the
//! client went away, the idle deadline, a network error) is charged an
//! estimate, and its row is marked estimated: output is the larger of the
//! count already reported and one token per [`BYTES_PER_TOKEN`] bytes of
//! content seen (text, thinking, tool input; the whole body for a JSON
//! answer), at most the request's `max_tokens`; input, when the provider
//! reported none, is one token per [`BYTES_PER_TOKEN`] bytes of the request
//! body. The provider bills what it generated before the connection closed,
//! so the estimate leans high rather than low.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

use crate::pricing::{MeteredUsage, PriceTable};
use crate::seams::{InFlightGuard, ModelCall, PaidBy, ProxyBackend};

/// Which provider's answer is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    /// Anthropic's Messages.
    Anthropic,
    /// OpenAI's Responses.
    OpenAi,
}

impl Dialect {
    /// The longest SSE line kept to read its usage. A longer one passes
    /// through unread. Anthropic's long lines are large content blocks, never
    /// usage. OpenAI's last event repeats the instructions, the tools and the
    /// whole output beside the usage, so its lines may be as long as a JSON
    /// answer: a call holds at most that much, and only while the line comes.
    fn max_line(self) -> usize {
        match self {
            Self::Anthropic => MAX_CONTENT_LINE,
            Self::OpenAi => MAX_JSON_BODY,
        }
    }
}

/// OpenAI's `usage`.
#[derive(Debug, Default, Deserialize)]
struct OpenAiUsage {
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    input_tokens_details: Option<OpenAiInputDetails>,
}

#[derive(Debug, Default, Deserialize)]
struct OpenAiInputDetails {
    cached_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
}

impl OpenAiUsage {
    /// The same counts as Anthropic's fields: uncached input apart from
    /// cache reads and writes.
    fn into_usage(self) -> UsageJson {
        let details = self.input_tokens_details.unwrap_or_default();
        let read = details.cached_tokens.unwrap_or(0).max(0);
        let write = details.cache_write_tokens.unwrap_or(0).max(0);
        UsageJson {
            input_tokens: self
                .input_tokens
                .map(|t| t.saturating_sub(read).saturating_sub(write).max(0)),
            output_tokens: self.output_tokens,
            cache_read_input_tokens: details.cached_tokens,
            cache_creation_input_tokens: details.cache_write_tokens,
            ..UsageJson::default()
        }
    }
}

/// An OpenAI Responses stream event, as far as metering reads it.
#[derive(Deserialize)]
struct OpenAiEvent {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    response: Option<OpenAiBody>,
    /// A `*.delta` event's text.
    #[serde(default)]
    delta: Option<serde_json::Value>,
}

/// An OpenAI response object (a JSON answer, or an event's `response`).
#[derive(Deserialize)]
struct OpenAiBody {
    #[serde(default)]
    usage: Option<OpenAiUsage>,
    /// A failed response's error.
    #[serde(default)]
    error: Option<serde_json::Value>,
}

/// Longest SSE line kept where a longer one is a large content block.
const MAX_CONTENT_LINE: usize = 1 << 20;
/// Largest non-streamed body kept for reading its usage.
pub(super) const MAX_JSON_BODY: usize = 16 << 20;
/// Bytes of content per token in an estimate. Text averages nearer four
/// bytes a token; three charges a cut-short call a little more, not less.
pub(super) const BYTES_PER_TOKEN: u64 = 3;

/// The parts of a provider `usage` object that are priced. Absent fields
/// leave the running value as it was.
#[derive(Debug, Default, Deserialize)]
struct UsageJson {
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cache_creation_input_tokens: Option<i64>,
    cache_read_input_tokens: Option<i64>,
    cache_creation: Option<CacheCreation>,
    server_tool_use: Option<ServerToolUse>,
    speed: Option<String>,
    inference_geo: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CacheCreation {
    ephemeral_5m_input_tokens: Option<i64>,
    ephemeral_1h_input_tokens: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct ServerToolUse {
    web_search_requests: Option<i64>,
}

#[derive(Deserialize)]
struct SseData {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    message: Option<MessageHead>,
    #[serde(default)]
    usage: Option<UsageJson>,
    /// `content_block_delta`'s delta.
    #[serde(default)]
    delta: Option<ContentJson>,
    /// `content_block_start`'s block.
    #[serde(default)]
    content_block: Option<ContentJson>,
}

/// The generated content a delta or a starting block carries.
#[derive(Deserialize)]
struct ContentJson {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    partial_json: Option<String>,
}

impl ContentJson {
    fn bytes(&self) -> u64 {
        [&self.text, &self.thinking, &self.partial_json]
            .into_iter()
            .flatten()
            .map(|s| s.len() as u64)
            .sum()
    }
}

#[derive(Deserialize)]
struct MessageHead {
    #[serde(default)]
    usage: Option<UsageJson>,
}

#[derive(Deserialize)]
struct JsonBody {
    #[serde(default)]
    usage: Option<UsageJson>,
}

/// The latest value of every usage field seen.
#[derive(Debug, Default, Clone)]
struct Running {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write_total: Option<i64>,
    cache_write_5m: Option<i64>,
    cache_write_1h: Option<i64>,
    web_search: i64,
    speed: Option<String>,
    inference_geo: Option<String>,
}

impl Running {
    fn merge(&mut self, u: UsageJson) {
        if let Some(v) = u.input_tokens {
            self.input = v;
        }
        if let Some(v) = u.output_tokens {
            self.output = v;
        }
        if let Some(v) = u.cache_read_input_tokens {
            self.cache_read = v;
        }
        if let Some(v) = u.cache_creation_input_tokens {
            self.cache_write_total = Some(v);
        }
        // `message_delta` carries no lifetime breakdown; the one from
        // `message_start` stays.
        if let Some(c) = u.cache_creation {
            if let Some(v) = c.ephemeral_5m_input_tokens {
                self.cache_write_5m = Some(v);
            }
            if let Some(v) = c.ephemeral_1h_input_tokens {
                self.cache_write_1h = Some(v);
            }
        }
        if let Some(v) = u.server_tool_use.and_then(|s| s.web_search_requests) {
            self.web_search = v;
        }
        if u.speed.is_some() {
            self.speed = u.speed;
        }
        if u.inference_geo.is_some() {
            self.inference_geo = u.inference_geo;
        }
    }

    fn metered(&self) -> MeteredUsage {
        let n = |v: i64| v.max(0);
        let breakdown =
            n(self.cache_write_5m.unwrap_or(0)).saturating_add(n(self.cache_write_1h.unwrap_or(0)));
        let total = n(self.cache_write_total.unwrap_or(breakdown));
        // Whatever is not known to be a 1-hour write is priced as a
        // 5-minute one, the cheaper of the two.
        let one_hour = n(self.cache_write_1h.unwrap_or(0)).min(total);
        MeteredUsage {
            input_tokens: n(self.input),
            output_tokens: n(self.output),
            cache_read_tokens: n(self.cache_read),
            cache_write_5m_tokens: total - one_hour,
            cache_write_1h_tokens: one_hour,
            web_search_requests: n(self.web_search),
            fast: self.speed.as_deref() == Some("fast"),
            us_only: self.inference_geo.as_deref() == Some("us"),
        }
    }
}

/// How the answer's body carries usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BodyKind {
    /// `text/event-stream`.
    Sse,
    /// A JSON message.
    Json,
    /// An error or anything else: no usage.
    None,
}

/// Reads usage from a copy of the answer's bytes, chunk by chunk.
#[derive(Debug)]
pub(super) struct UsageReader {
    kind: BodyKind,
    dialect: Dialect,
    running: Running,
    line: Vec<u8>,
    skipping_line: bool,
    json: Vec<u8>,
    json_too_large: bool,
    /// `message_start` with usage was seen (or a whole JSON message).
    saw_start: bool,
    /// The provider's final counts were seen: a `message_delta` with usage,
    /// or a whole JSON message.
    saw_final: bool,
    /// The provider ended the stream with an `error` event.
    saw_error: bool,
    /// The stream ended on a `response.failed` that says a ChatGPT plan is
    /// used up ([`super::plan_limit`]).
    saw_plan_used_up: bool,
    /// Bytes of generated content seen (SSE), or of the body (JSON). Lines
    /// too long to parse count whole, but for OpenAI's, whose long lines
    /// repeat what the deltas said.
    content_bytes: u64,
}

/// What a call is charged, and whether part of it is an estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Charged {
    pub usage: MeteredUsage,
    pub estimated: bool,
}

/// `bytes` as tokens for an estimate, rounded up.
fn tokens_of(bytes: u64) -> i64 {
    i64::try_from(bytes.div_ceil(BYTES_PER_TOKEN)).unwrap_or(i64::MAX)
}

impl UsageReader {
    #[cfg(test)]
    pub(super) fn new(kind: BodyKind) -> Self {
        Self::reading(kind, Dialect::Anthropic)
    }

    /// A reader of `dialect`'s answers.
    pub(super) fn reading(kind: BodyKind, dialect: Dialect) -> Self {
        Self {
            kind,
            dialect,
            running: Running::default(),
            line: Vec::new(),
            skipping_line: false,
            json: Vec::new(),
            json_too_large: false,
            saw_start: false,
            saw_final: false,
            saw_error: false,
            saw_plan_used_up: false,
            content_bytes: 0,
        }
    }

    /// The body kind it reads.
    pub(super) fn kind(&self) -> BodyKind {
        self.kind
    }

    /// Whether the answer ended on a used-up ChatGPT plan.
    pub(super) fn saw_plan_used_up(&self) -> bool {
        self.saw_plan_used_up
    }

    pub(super) fn observe(&mut self, chunk: &[u8]) {
        match self.kind {
            BodyKind::Sse => self.observe_sse(chunk),
            BodyKind::Json => {
                self.content_bytes = self.content_bytes.saturating_add(chunk.len() as u64);
                if self.json.len() + chunk.len() > MAX_JSON_BODY {
                    self.json_too_large = true;
                    self.json = Vec::new();
                } else if !self.json_too_large {
                    self.json.extend_from_slice(chunk);
                }
            }
            BodyKind::None => {}
        }
    }

    fn observe_sse(&mut self, mut chunk: &[u8]) {
        while !chunk.is_empty() {
            let (part, rest, ended) = match chunk.iter().position(|&b| b == b'\n') {
                Some(i) => (&chunk[..i], &chunk[i + 1..], true),
                None => (chunk, &[][..], false),
            };
            chunk = rest;
            if self.skipping_line {
                self.count_unread(part.len());
            } else if self.line.len() + part.len() > self.dialect.max_line() {
                self.skipping_line = true;
                self.count_unread(self.line.len() + part.len());
                self.line = Vec::new();
            } else {
                self.line.extend_from_slice(part);
            }
            if ended {
                if !self.skipping_line {
                    let line = std::mem::take(&mut self.line);
                    self.sse_line(&line);
                }
                self.skipping_line = false;
                self.line.clear();
            }
        }
    }

    /// Count `bytes` of a line too long to read toward an estimate: all of
    /// Anthropic's as if they were content, none of OpenAI's.
    fn count_unread(&mut self, bytes: usize) {
        if self.dialect == Dialect::Anthropic {
            self.content_bytes = self.content_bytes.saturating_add(bytes as u64);
        }
    }

    fn sse_line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(data) = line.strip_prefix(b"data:") else {
            return;
        };
        let data = data.strip_prefix(b" ").unwrap_or(data);
        if self.dialect == Dialect::OpenAi {
            self.openai_event(data);
            return;
        }
        let Ok(event) = serde_json::from_slice::<SseData>(data) else {
            return;
        };
        match event.kind.as_str() {
            "message_start" => {
                if let Some(u) = event.message.and_then(|m| m.usage) {
                    self.saw_start = true;
                    self.running.merge(u);
                }
            }
            "message_delta" => {
                if let Some(u) = event.usage {
                    self.saw_final = true;
                    self.running.merge(u);
                }
            }
            "content_block_start" => {
                if let Some(c) = event.content_block {
                    self.content_bytes = self.content_bytes.saturating_add(c.bytes());
                }
            }
            "content_block_delta" => {
                if let Some(c) = event.delta {
                    self.content_bytes = self.content_bytes.saturating_add(c.bytes());
                }
            }
            "error" => self.saw_error = true,
            _ => {}
        }
    }

    fn openai_event(&mut self, data: &[u8]) {
        let Ok(event) = serde_json::from_slice::<OpenAiEvent>(data) else {
            return;
        };
        match event.kind.as_str() {
            "response.completed" | "response.incomplete" | "response.failed" => {
                self.saw_final = true;
                if event.kind == "response.failed" {
                    self.saw_error = true;
                }
                let response = event.response;
                if response
                    .as_ref()
                    .and_then(|r| r.error.as_ref())
                    .is_some_and(super::plan_limit::used_up)
                {
                    self.saw_plan_used_up = true;
                }
                if let Some(u) = response.and_then(|r| r.usage) {
                    self.saw_start = true;
                    self.running.merge(u.into_usage());
                }
            }
            "error" => self.saw_error = true,
            kind if kind.ends_with(".delta") => {
                if let Some(serde_json::Value::String(s)) = event.delta {
                    self.content_bytes = self.content_bytes.saturating_add(s.len() as u64);
                }
            }
            _ => {}
        }
    }

    /// What the call is charged once its answer is over, however it ended:
    /// the usage the provider reported or, for a successful answer cut
    /// short, the estimate the module docs describe. `request_bytes` is the
    /// size of the body sent; `max_tokens` the request's.
    pub(super) fn charge(&mut self, request_bytes: usize, max_tokens: Option<i64>) -> Charged {
        let mut usage = self.finish();
        let cut_short = match self.kind {
            // A stream the provider ended with an error is a failed call,
            // charged only what it reported.
            BodyKind::Sse => !self.saw_final && !self.saw_error,
            BodyKind::Json => !self.saw_final,
            BodyKind::None => false,
        };
        if !cut_short {
            return Charged {
                usage,
                estimated: false,
            };
        }
        let mut output = tokens_of(self.content_bytes);
        if let Some(max) = max_tokens {
            output = output.min(max.max(0));
        }
        usage.output_tokens = usage.output_tokens.max(output);
        if !self.saw_start {
            usage.input_tokens = usage.input_tokens.max(tokens_of(request_bytes as u64));
        }
        Charged {
            usage,
            estimated: true,
        }
    }

    /// The usage seen so far, finishing a JSON body if there is one.
    pub(super) fn finish(&mut self) -> MeteredUsage {
        if self.kind == BodyKind::Json && !self.json_too_large && !self.json.is_empty() {
            let usage = match self.dialect {
                Dialect::Anthropic => serde_json::from_slice::<JsonBody>(&self.json)
                    .ok()
                    .and_then(|b| b.usage),
                Dialect::OpenAi => serde_json::from_slice::<OpenAiBody>(&self.json)
                    .ok()
                    .and_then(|b| b.usage)
                    .map(OpenAiUsage::into_usage),
            };
            if let Some(u) = usage {
                // A whole message: its usage is the provider's final count.
                self.saw_start = true;
                self.saw_final = true;
                self.running.merge(u);
            }
            self.json = Vec::new();
        }
        self.running.metered()
    }
}

/// One call's ledger row, written once.
pub(super) struct Meter {
    inner: Option<Pending>,
}

struct Pending {
    backend: Arc<dyn crate::seams::ProxyBackend>,
    prices: Arc<PriceTable>,
    guard: InFlightGuard,
    thread_id: Uuid,
    user_id: Uuid,
    turn_id: Option<Uuid>,
    model: String,
    started_at: DateTime<Utc>,
    request_bytes: usize,
    max_tokens: Option<i64>,
    status: u16,
    request_id: Option<String>,
    reader: UsageReader,
    dialect: Dialect,
    paid_by: PaidBy,
    plan_stored: Option<Vec<u8>>,
    /// The rows of earlier attempts at this call ([`Meter::retry`]),
    /// written first.
    earlier: Vec<ModelCall>,
}

/// Who and what a call is for.
pub(super) struct CallInfo {
    pub backend: Arc<dyn ProxyBackend>,
    pub prices: Arc<PriceTable>,
    pub guard: InFlightGuard,
    pub thread_id: Uuid,
    pub user_id: Uuid,
    pub turn_id: Option<Uuid>,
    pub model: String,
    pub started_at: DateTime<Utc>,
    /// The size of the body sent to the provider.
    pub request_bytes: usize,
    /// The request's `max_tokens`.
    pub max_tokens: Option<i64>,
    /// Whose answer it reads.
    pub dialect: Dialect,
    /// Who pays: a plan's call costs nothing in Nanode's figures.
    pub paid_by: PaidBy,
    /// A plan's call: the nonce its credential was sealed with, to mark
    /// the plan `limited` when the answer ends on its usage limit.
    pub plan_stored: Option<Vec<u8>>,
}

impl Meter {
    /// A meter whose row is already written (or never will be).
    pub(super) fn done() -> Self {
        Self { inner: None }
    }

    /// A call that has not been answered yet (status 0 until it is).
    pub(super) fn new(info: CallInfo) -> Self {
        Self {
            inner: Some(Pending {
                backend: info.backend,
                prices: info.prices,
                guard: info.guard,
                thread_id: info.thread_id,
                user_id: info.user_id,
                turn_id: info.turn_id,
                model: info.model,
                started_at: info.started_at,
                request_bytes: info.request_bytes,
                max_tokens: info.max_tokens,
                status: 0,
                request_id: None,
                reader: UsageReader::reading(BodyKind::None, info.dialect),
                dialect: info.dialect,
                paid_by: info.paid_by,
                plan_stored: info.plan_stored,
                earlier: Vec::new(),
            }),
        }
    }

    /// The provider answered.
    pub(super) fn answered(&mut self, status: u16, request_id: Option<String>, kind: BodyKind) {
        if let Some(p) = &mut self.inner {
            p.status = status;
            p.request_id = request_id;
            p.reader = UsageReader::reading(kind, p.dialect);
        }
    }

    /// How the answer carries usage (`None` before it is answered).
    pub(super) fn kind(&self) -> BodyKind {
        self.inner.as_ref().map_or(BodyKind::None, |p| p.reader.kind())
    }

    /// A chunk of the answer passed to the client.
    pub(super) fn observe(&mut self, chunk: &[u8]) {
        if let Some(p) = &mut self.inner {
            p.reader.observe(chunk);
        }
    }

    /// The plan's end is being dealt with by the caller: do not mark it
    /// again when the row is written.
    pub(super) fn forget_plan(&mut self) {
        if let Some(p) = &mut self.inner {
            p.plan_stored = None;
        }
    }

    /// The same call is made again on another credential (a used-up plan's
    /// call on the user's key): keep this attempt's row, written before the
    /// next one's, and meter the next one from nothing. The call counts as
    /// in flight until both are written.
    pub(super) fn retry(&mut self, paid_by: PaidBy, request_bytes: usize, max_tokens: Option<i64>) {
        let Some(p) = &mut self.inner else {
            return;
        };
        let call = row(p);
        p.earlier.push(call);
        p.started_at = Utc::now();
        p.status = 0;
        p.request_id = None;
        p.reader = UsageReader::reading(BodyKind::None, p.dialect);
        p.paid_by = paid_by;
        p.request_bytes = request_bytes;
        p.max_tokens = max_tokens;
        p.plan_stored = None;
    }

    /// The same call is sent again on the same credential, changed only so
    /// the provider takes it (the reasoning it refused removed): the refused
    /// attempt cost nothing and leaves no row, so the call is metered once.
    pub(super) fn again(&mut self, request_bytes: usize) {
        let Some(p) = &mut self.inner else {
            return;
        };
        p.status = 0;
        p.request_id = None;
        p.reader = UsageReader::reading(BodyKind::None, p.dialect);
        p.request_bytes = request_bytes;
    }

    /// Write the row now (in the background). Later calls do nothing.
    pub(super) fn finish(&mut self) {
        let Some(mut p) = self.inner.take() else {
            return;
        };
        let call = row(&mut p);
        let used_up = (p.paid_by == PaidBy::Plan && p.reader.saw_plan_used_up())
            .then_some(p.plan_stored)
            .flatten();
        let backend = p.backend;
        let guard = p.guard;
        let user_id = p.user_id;
        let earlier = p.earlier;
        let record = async move {
            let thread_id = call.thread_id;
            if let Some(stored) = used_up {
                // Found once the answer had begun: too late to go on on the
                // user's key, but the next call does (decision 0033).
                let resets_at = super::plan_limit::bounded(Utc::now(), None);
                backend
                    .plan_used_up(user_id, &nanode_proto::ModelProvider::Openai, &stored, resets_at)
                    .await;
            }
            for call in earlier.into_iter().chain([call]) {
                if let Err(e) = backend.record_model_call(call).await {
                    tracing::warn!(%thread_id, error = %e, "model call not recorded");
                }
            }
            // The call stops counting as in flight only once its rows are written.
            drop(guard);
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(record);
            }
            Err(_) => tracing::warn!(thread_id = %p.thread_id, "model call not recorded: no runtime"),
        }
    }
}

/// The ledger row of the call `p` describes, as it stands.
fn row(p: &mut Pending) -> ModelCall {
    let Charged { usage, estimated } = p.reader.charge(p.request_bytes, p.max_tokens);
    if estimated {
        tracing::info!(
            thread_id = %p.thread_id,
            output_tokens = usage.output_tokens,
            "model call cut short; its usage is estimated"
        );
    }
    ModelCall {
        thread_id: p.thread_id,
        user_id: p.user_id,
        turn_id: p.turn_id,
        cost_usd_micros: match p.paid_by {
            PaidBy::Plan => 0,
            PaidBy::UserKey => p.prices.cost_of(&p.model, &usage),
        },
        model: p.model.clone(),
        usage: usage.model_usage(),
        status: p.status,
        provider_request_id: p.request_id.clone(),
        started_at: p.started_at,
        finished_at: Utc::now(),
        estimated,
        paid_by: p.paid_by,
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sse(reader: &mut UsageReader, text: &str) {
        reader.observe(text.as_bytes());
    }

    #[test]
    fn sse_usage_is_cumulative_and_keeps_the_cache_breakdown() {
        let mut r = UsageReader::new(BodyKind::Sse);
        sse(
            &mut r,
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"content\":[],\
             \"usage\":{\"input_tokens\":10,\"output_tokens\":1,\"cache_creation_input_tokens\":30,\
             \"cache_read_input_tokens\":5,\"cache_creation\":{\"ephemeral_5m_input_tokens\":10,\
             \"ephemeral_1h_input_tokens\":20}}}}\n\n",
        );
        sse(&mut r, "event: ping\ndata: {\"type\": \"ping\"}\n\n");
        sse(
            &mut r,
            "event: message_delta\r\ndata: {\"type\":\"message_delta\",\"delta\":{},\"usage\":{\"output_tokens\":7}}\r\n\r\n",
        );
        sse(
            &mut r,
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":42,\
             \"server_tool_use\":{\"web_search_requests\":2}}}\n\n",
        );
        let u = r.finish();
        assert_eq!(
            u,
            MeteredUsage {
                input_tokens: 10,
                output_tokens: 42,
                cache_read_tokens: 5,
                cache_write_5m_tokens: 10,
                cache_write_1h_tokens: 20,
                web_search_requests: 2,
                fast: false,
                us_only: false,
            }
        );
    }

    #[test]
    fn sse_split_at_every_byte_reads_the_same() {
        let text = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\
                    \"speed\":\"fast\",\"inference_geo\":\"us\"}}}\n\ndata: {\"type\":\"message_delta\",\
                    \"usage\":{\"output_tokens\":9}}\n\n";
        let mut r = UsageReader::new(BodyKind::Sse);
        for b in text.as_bytes() {
            r.observe(std::slice::from_ref(b));
        }
        let u = r.finish();
        assert_eq!(
            (u.input_tokens, u.output_tokens, u.fast, u.us_only),
            (3, 9, true, true)
        );
    }

    #[test]
    fn overlong_lines_are_skipped_not_kept() {
        let mut r = UsageReader::new(BodyKind::Sse);
        let big = format!(
            "data: {{\"type\":\"content_block_start\",\"x\":\"{}\"}}\n",
            "a".repeat(MAX_CONTENT_LINE + 10)
        );
        r.observe(big.as_bytes());
        assert!(r.line.capacity() <= MAX_CONTENT_LINE + 64 * 1024);
        r.observe(b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n");
        assert_eq!(r.finish().output_tokens, 4);
    }

    #[test]
    fn openai_usage_comes_from_the_last_event_less_the_cached_input() {
        let mut r = UsageReader::reading(BodyKind::Sse, Dialect::OpenAi);
        sse(
            &mut r,
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"usage\":null}}\n\n",
        );
        sse(
            &mut r,
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello there\"}\n\n",
        );
        sse(
            &mut r,
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":100,\
             \"input_tokens_details\":{\"cached_tokens\":60},\"output_tokens\":7,\
             \"output_tokens_details\":{\"reasoning_tokens\":3}}}}\n\n",
        );
        let c = r.charge(10_000, None);
        assert!(!c.estimated);
        assert_eq!(
            (
                c.usage.input_tokens,
                c.usage.cache_read_tokens,
                c.usage.output_tokens
            ),
            (40, 60, 7)
        );

        // Cut short before the last event: estimated from the bytes.
        let mut r = UsageReader::reading(BodyKind::Sse, Dialect::OpenAi);
        sse(
            &mut r,
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"abcdef\"}\n\n",
        );
        let c = r.charge(30, None);
        assert!(c.estimated);
        assert_eq!((c.usage.input_tokens, c.usage.output_tokens), (10, 2));

        // Failed mid-stream (a plan's usage limit): what it reported, no estimate.
        let mut r = UsageReader::reading(BodyKind::Sse, Dialect::OpenAi);
        sse(
            &mut r,
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\"},\"usage\":null}}\n\n",
        );
        let c = r.charge(30, None);
        assert!(!c.estimated);
        assert_eq!(c.usage, MeteredUsage::default());

        // A whole JSON answer.
        let mut r = UsageReader::reading(BodyKind::Json, Dialect::OpenAi);
        r.observe(br#"{"id":"r","usage":{"input_tokens":5,"output_tokens":2}}"#);
        assert_eq!(r.finish().input_tokens, 5);
    }

    /// `response.completed` repeats the instructions, the tools and the whole
    /// output on one line, and the usage with them.
    #[test]
    fn openai_usage_is_read_from_a_last_event_of_several_megabytes() {
        let output = "a".repeat(3 << 20);
        let last = format!(
            "data: {{\"type\":\"response.completed\",\"response\":{{\"output\":[{{\"text\":\"{output}\"}}],\
             \"usage\":{{\"input_tokens\":100,\"output_tokens\":7}}}}}}\n\n"
        );
        let mut r = UsageReader::reading(BodyKind::Sse, Dialect::OpenAi);
        for chunk in last.as_bytes().chunks(16 * 1024) {
            r.observe(chunk);
        }
        let c = r.charge(10_000, None);
        assert!(!c.estimated);
        assert_eq!((c.usage.input_tokens, c.usage.output_tokens), (100, 7));
    }

    /// OpenAI's long lines repeat what its deltas said, so one that is too
    /// long to keep adds nothing to an estimate.
    #[test]
    fn an_openai_line_too_long_to_keep_is_not_counted_as_content() {
        let mut r = UsageReader::reading(BodyKind::Sse, Dialect::OpenAi);
        sse(
            &mut r,
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"abcdef\"}\n\n",
        );
        r.observe(b"data: {\"type\":\"response.completed\",\"response\":{\"output\":\"");
        for _ in 0..=MAX_JSON_BODY / (1 << 20) {
            r.observe(&vec![b'a'; 1 << 20]);
        }
        assert!(r.line.capacity() <= MAX_JSON_BODY, "the line is let go");
        r.observe(b"\"}}\n\n");
        let c = r.charge(30, None);
        assert!(c.estimated);
        assert_eq!((c.usage.input_tokens, c.usage.output_tokens), (10, 2));
    }

    #[test]
    fn json_body_and_cache_total_without_breakdown() {
        let mut r = UsageReader::new(BodyKind::Json);
        r.observe(br#"{"id":"m","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":12,"#);
        r.observe(br#""output_tokens":3,"cache_creation_input_tokens":8,"cache_read_input_tokens":2}}"#);
        let u = r.finish();
        assert_eq!(
            (
                u.input_tokens,
                u.output_tokens,
                u.cache_write_5m_tokens,
                u.cache_write_1h_tokens,
                u.cache_read_tokens
            ),
            (12, 3, 8, 0, 2)
        );
        // Errors and garbage give zero.
        let mut r = UsageReader::new(BodyKind::None);
        r.observe(b"{\"usage\":{\"input_tokens\":5}}");
        assert_eq!(r.finish(), MeteredUsage::default());
        let mut r = UsageReader::new(BodyKind::Json);
        r.observe(b"not json");
        assert_eq!(r.finish(), MeteredUsage::default());
    }
}
