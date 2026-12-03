//! Metering a model call as its answer passes through.
//!
//! [`UsageReader`] reads `usage` from a copy of the bytes: from the SSE
//! events `message_start` and `message_delta` (whose counts are cumulative,
//! so each overwrites what came before), or from a JSON body at the end.
//! [`Meter`] owns one call's ledger row and writes it exactly once, when the
//! answer ends, fails, or is dropped because the client went away.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

use crate::pricing::{MeteredUsage, PriceTable};
use crate::seams::{InFlightGuard, ModelCall, ProxyBackend};

/// Longest SSE line parsed for usage. Longer lines (large content blocks)
/// pass through unread: usage is never in them.
const MAX_LINE: usize = 1 << 20;
/// Largest non-streamed body kept for reading its usage.
const MAX_JSON_BODY: usize = 16 << 20;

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
    running: Running,
    line: Vec<u8>,
    skipping_line: bool,
    json: Vec<u8>,
    json_too_large: bool,
}

impl UsageReader {
    pub(super) fn new(kind: BodyKind) -> Self {
        Self {
            kind,
            running: Running::default(),
            line: Vec::new(),
            skipping_line: false,
            json: Vec::new(),
            json_too_large: false,
        }
    }

    pub(super) fn observe(&mut self, chunk: &[u8]) {
        match self.kind {
            BodyKind::Sse => self.observe_sse(chunk),
            BodyKind::Json => {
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
            if !self.skipping_line {
                if self.line.len() + part.len() > MAX_LINE {
                    self.skipping_line = true;
                    self.line.clear();
                } else {
                    self.line.extend_from_slice(part);
                }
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

    fn sse_line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(data) = line.strip_prefix(b"data:") else {
            return;
        };
        let data = data.strip_prefix(b" ").unwrap_or(data);
        let Ok(event) = serde_json::from_slice::<SseData>(data) else {
            return;
        };
        match event.kind.as_str() {
            "message_start" => {
                if let Some(u) = event.message.and_then(|m| m.usage) {
                    self.running.merge(u);
                }
            }
            "message_delta" => {
                if let Some(u) = event.usage {
                    self.running.merge(u);
                }
            }
            _ => {}
        }
    }

    /// The usage seen so far, finishing a JSON body if there is one.
    pub(super) fn finish(&mut self) -> MeteredUsage {
        if self.kind == BodyKind::Json && !self.json_too_large && !self.json.is_empty() {
            if let Ok(JsonBody { usage: Some(u) }) = serde_json::from_slice::<JsonBody>(&self.json) {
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
    status: u16,
    request_id: Option<String>,
    reader: UsageReader,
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
}

impl Meter {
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
                status: 0,
                request_id: None,
                reader: UsageReader::new(BodyKind::None),
            }),
        }
    }

    /// The provider answered.
    pub(super) fn answered(&mut self, status: u16, request_id: Option<String>, kind: BodyKind) {
        if let Some(p) = &mut self.inner {
            p.status = status;
            p.request_id = request_id;
            p.reader = UsageReader::new(kind);
        }
    }

    /// A chunk of the answer passed to the client.
    pub(super) fn observe(&mut self, chunk: &[u8]) {
        if let Some(p) = &mut self.inner {
            p.reader.observe(chunk);
        }
    }

    /// Write the row now (in the background). Later calls do nothing.
    pub(super) fn finish(&mut self) {
        let Some(mut p) = self.inner.take() else {
            return;
        };
        let usage = p.reader.finish();
        let call = ModelCall {
            thread_id: p.thread_id,
            user_id: p.user_id,
            turn_id: p.turn_id,
            cost_usd_micros: p.prices.cost_of(&p.model, &usage),
            model: p.model,
            usage: usage.model_usage(),
            status: p.status,
            provider_request_id: p.request_id,
            started_at: p.started_at,
            finished_at: Utc::now(),
        };
        let backend = p.backend;
        let guard = p.guard;
        let record = async move {
            let thread_id = call.thread_id;
            if let Err(e) = backend.record_model_call(call).await {
                tracing::warn!(%thread_id, error = %e, "model call not recorded");
            }
            // The call stops counting as in flight only once its row is written.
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
            "a".repeat(MAX_LINE + 10)
        );
        r.observe(big.as_bytes());
        assert!(r.line.capacity() <= MAX_LINE + 64 * 1024);
        r.observe(b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n");
        assert_eq!(r.finish().output_tokens, 4);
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
