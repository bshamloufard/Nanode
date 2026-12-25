//! Reading what an answer cost out of the answer, as it passes through.
//!
//! [`UsageReader`] reads `usage` from a copy of the bytes. Anthropic's: from
//! the SSE events `message_start` and `message_delta` (whose counts are
//! cumulative, so each overwrites what came before), or from a JSON body at
//! the end. OpenAI's Responses: from the `response` of the last event,
//! `response.completed`, `response.incomplete` or `response.failed`, or from
//! a JSON body; its `input_tokens` include the cached ones, which are taken
//! out.
//!
//! A successful answer cut short before the provider's final usage (the
//! client went away, the idle deadline, a network error) is charged an
//! estimate: output is the larger of the
//! count already reported and one token per [`BYTES_PER_TOKEN`] bytes of
//! content seen (text, thinking, tool input; the whole body for a JSON
//! answer), at most the request's `max_tokens`; input, when the provider
//! reported none, is one token per [`BYTES_PER_TOKEN`] bytes of the request
//! body. The provider bills what it generated before the connection closed,
//! so the estimate leans high rather than low.

use std::borrow::Cow;
use std::fmt;

use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::sse::{self, Line, Lines};
use super::wire::Wire;
use crate::pricing::MeteredUsage;

/// The longest SSE line kept to read its usage. A longer one passes
/// through unread. Anthropic's long lines are large content blocks, never
/// usage. OpenAI's last event repeats the instructions, the tools and the
/// whole output beside the usage, so its lines may be as long as a JSON
/// answer: a call holds at most that much, and only while the line comes.
fn max_line(wire: Wire) -> usize {
    match wire {
        Wire::Anthropic => MAX_CONTENT_LINE,
        Wire::OpenAi => MAX_JSON_BODY,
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
struct OpenAiEvent<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(default)]
    response: Option<OpenAiBody>,
    /// A `*.delta` event's text.
    #[serde(default)]
    delta: TextBytes,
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

/// An Anthropic Messages stream event, as far as metering reads it.
#[derive(Deserialize)]
struct AnthropicEvent<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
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
    text: TextBytes,
    #[serde(default)]
    thinking: TextBytes,
    #[serde(default)]
    partial_json: TextBytes,
}

impl ContentJson {
    fn bytes(&self) -> u64 {
        self.text.0 + self.thinking.0 + self.partial_json.0
    }
}

/// How many bytes a JSON string holds, without keeping it; 0 for any other
/// value.
#[derive(Default)]
struct TextBytes(u64);

impl<'de> Deserialize<'de> for TextBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = TextBytes;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }

            fn visit_str<E>(self, text: &str) -> Result<TextBytes, E> {
                Ok(TextBytes(text.len() as u64))
            }

            fn visit_unit<E>(self) -> Result<TextBytes, E> {
                Ok(TextBytes(0))
            }

            fn visit_bool<E>(self, _: bool) -> Result<TextBytes, E> {
                Ok(TextBytes(0))
            }

            fn visit_i64<E>(self, _: i64) -> Result<TextBytes, E> {
                Ok(TextBytes(0))
            }

            fn visit_u64<E>(self, _: u64) -> Result<TextBytes, E> {
                Ok(TextBytes(0))
            }

            fn visit_f64<E>(self, _: f64) -> Result<TextBytes, E> {
                Ok(TextBytes(0))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<TextBytes, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(TextBytes(0))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<TextBytes, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(TextBytes(0))
            }
        }
        deserializer.deserialize_any(V)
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
    wire: Wire,
    lines: Lines,
    json: Vec<u8>,
    json_too_large: bool,
    seen: Seen,
}

/// What the answer has said so far.
#[derive(Debug, Default)]
struct Seen {
    running: Running,
    /// `message_start` with usage was seen (or a whole JSON message).
    start: bool,
    /// The provider's final counts were seen: a `message_delta` with usage,
    /// or a whole JSON message.
    last: bool,
    /// The provider ended the stream with an `error` event.
    error: bool,
    /// The stream ended on a `response.failed` that says a ChatGPT plan is
    /// used up ([`super::plan_limit`]).
    plan_used_up: bool,
    /// Bytes of generated content seen (SSE), or of the body (JSON). Lines
    /// too long to parse count whole, but for OpenAI's, whose long lines
    /// repeat what the deltas said.
    content_bytes: u64,
}

impl Seen {
    fn content(&mut self, bytes: u64) {
        self.content_bytes = self.content_bytes.saturating_add(bytes);
    }

    fn anthropic_event(&mut self, data: &[u8]) {
        let Ok(event) = serde_json::from_slice::<AnthropicEvent>(data) else {
            return;
        };
        match &*event.kind {
            "message_start" => {
                if let Some(u) = event.message.and_then(|m| m.usage) {
                    self.start = true;
                    self.running.merge(u);
                }
            }
            "message_delta" => {
                if let Some(u) = event.usage {
                    self.last = true;
                    self.running.merge(u);
                }
            }
            "content_block_start" => {
                if let Some(c) = event.content_block {
                    self.content(c.bytes());
                }
            }
            "content_block_delta" => {
                if let Some(c) = event.delta {
                    self.content(c.bytes());
                }
            }
            "error" => self.error = true,
            _ => {}
        }
    }

    fn openai_event(&mut self, data: &[u8]) {
        let Ok(event) = serde_json::from_slice::<OpenAiEvent>(data) else {
            return;
        };
        match &*event.kind {
            "response.completed" | "response.incomplete" | "response.failed" => {
                self.last = true;
                if event.kind == "response.failed" {
                    self.error = true;
                }
                let response = event.response;
                if response
                    .as_ref()
                    .and_then(|r| r.error.as_ref())
                    .is_some_and(super::plan_limit::used_up)
                {
                    self.plan_used_up = true;
                }
                if let Some(u) = response.and_then(|r| r.usage) {
                    self.start = true;
                    self.running.merge(u.into_usage());
                }
            }
            "error" => self.error = true,
            kind if kind.ends_with(".delta") => self.content(event.delta.0),
            _ => {}
        }
    }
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
        Self::reading(kind, Wire::Anthropic)
    }

    /// A reader of `wire`'s answers.
    pub(super) fn reading(kind: BodyKind, wire: Wire) -> Self {
        Self {
            kind,
            wire,
            lines: Lines::up_to(max_line(wire)),
            json: Vec::new(),
            json_too_large: false,
            seen: Seen::default(),
        }
    }

    /// The body kind it reads.
    pub(super) fn kind(&self) -> BodyKind {
        self.kind
    }

    /// Whether the answer ended on a used-up ChatGPT plan.
    pub(super) fn saw_plan_used_up(&self) -> bool {
        self.seen.plan_used_up
    }

    pub(super) fn observe(&mut self, chunk: &[u8]) {
        match self.kind {
            BodyKind::Sse => self.observe_sse(chunk),
            BodyKind::Json => {
                self.seen.content(chunk.len() as u64);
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
        while let Some(line) = self.lines.next(&mut chunk) {
            match (self.wire, line) {
                (Wire::Anthropic, Line::Whole(line)) => {
                    if let Some(data) = sse::data(line) {
                        self.seen.anthropic_event(data);
                    }
                }
                (Wire::OpenAi, Line::Whole(line)) => {
                    if let Some(data) = sse::data(line) {
                        self.seen.openai_event(data);
                    }
                }
                // Toward an estimate, all of Anthropic's long lines count as
                // if they were content, none of OpenAI's.
                (Wire::Anthropic, Line::Unread(bytes)) => self.seen.content(bytes as u64),
                (Wire::OpenAi, Line::Unread(_)) => {}
            }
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
            BodyKind::Sse => !self.seen.last && !self.seen.error,
            BodyKind::Json => !self.seen.last,
            BodyKind::None => false,
        };
        if !cut_short {
            return Charged {
                usage,
                estimated: false,
            };
        }
        let mut output = tokens_of(self.seen.content_bytes);
        if let Some(max) = max_tokens {
            output = output.min(max.max(0));
        }
        usage.output_tokens = usage.output_tokens.max(output);
        if !self.seen.start {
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
            let usage = match self.wire {
                Wire::Anthropic => serde_json::from_slice::<JsonBody>(&self.json)
                    .ok()
                    .and_then(|b| b.usage),
                Wire::OpenAi => serde_json::from_slice::<OpenAiBody>(&self.json)
                    .ok()
                    .and_then(|b| b.usage)
                    .map(OpenAiUsage::into_usage),
            };
            if let Some(u) = usage {
                // A whole message: its usage is the provider's final count.
                self.seen.start = true;
                self.seen.last = true;
                self.seen.running.merge(u);
            }
            self.json = Vec::new();
        }
        self.seen.running.metered()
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
        assert!(r.lines.room() <= MAX_CONTENT_LINE + 64 * 1024);
        r.observe(b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n");
        assert_eq!(r.finish().output_tokens, 4);
    }

    #[test]
    fn openai_usage_comes_from_the_last_event_less_the_cached_input() {
        let mut r = UsageReader::reading(BodyKind::Sse, Wire::OpenAi);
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
        let mut r = UsageReader::reading(BodyKind::Sse, Wire::OpenAi);
        sse(
            &mut r,
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"abcdef\"}\n\n",
        );
        let c = r.charge(30, None);
        assert!(c.estimated);
        assert_eq!((c.usage.input_tokens, c.usage.output_tokens), (10, 2));

        // Failed mid-stream (a plan's usage limit): what it reported, no estimate.
        let mut r = UsageReader::reading(BodyKind::Sse, Wire::OpenAi);
        sse(
            &mut r,
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\"},\"usage\":null}}\n\n",
        );
        let c = r.charge(30, None);
        assert!(!c.estimated);
        assert_eq!(c.usage, MeteredUsage::default());

        // A whole JSON answer.
        let mut r = UsageReader::reading(BodyKind::Json, Wire::OpenAi);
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
        let mut r = UsageReader::reading(BodyKind::Sse, Wire::OpenAi);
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
        let mut r = UsageReader::reading(BodyKind::Sse, Wire::OpenAi);
        sse(
            &mut r,
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"abcdef\"}\n\n",
        );
        r.observe(b"data: {\"type\":\"response.completed\",\"response\":{\"output\":\"");
        for _ in 0..=MAX_JSON_BODY / (1 << 20) {
            r.observe(&vec![b'a'; 1 << 20]);
        }
        assert!(r.lines.room() <= MAX_JSON_BODY, "the line is let go");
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
