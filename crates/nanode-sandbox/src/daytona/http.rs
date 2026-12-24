//! HTTP to Daytona: one place that adds auth, applies deadlines, and turns
//! answers into the contract's `ProviderError`.

use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

use reqwest::header::HeaderMap;
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;
use tokio::time::Instant;

use super::wire::ErrorBody;
use crate::ProviderError;

/// The most a main-API answer may be. Daytona's largest (a list page of 200
/// sandboxes) is far below it; anything bigger is refused unread.
pub const MAX_API_BODY: usize = 4 * 1024 * 1024;

/// The most of an error body that is read; only its message is used.
const MAX_ERROR_BODY: usize = 64 * 1024;

/// Room for the JSON around an `exec`'s output (its key, the exit code, the
/// escaping of a mostly printable output).
pub const EXEC_BODY_SLACK: usize = 64 * 1024;

/// How much of the end of a truncated body is kept, to find an exit code
/// written after the output.
const TAIL_KEPT: usize = 4 * 1024;

/// The longest `Retry-After` hint honoured. A larger one is cut to this.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);

/// A non-2xx answer or a failure to get one.
#[derive(Debug, Clone)]
pub struct Failure {
    /// The HTTP status, when an answer came.
    pub status: Option<StatusCode>,
    /// From `Retry-After` or Daytona's `Retry-After-{throttler}` headers.
    pub retry_after: Option<Duration>,
    /// Daytona's `message`, or what went wrong locally. Never a secret.
    pub message: String,
    /// The adapter decided, without an answer to classify, that retrying
    /// cannot help (an oversized answer, a URL it cannot build).
    pub fatal: bool,
    /// Daytona accepted the request (a 2xx), but its answer does not parse.
    /// Asking the same again gives the same; whoever posted an action must
    /// still count it as done.
    pub unreadable: bool,
}

impl Failure {
    fn local_transient(message: impl Into<String>) -> Self {
        Self {
            status: None,
            retry_after: None,
            message: message.into(),
            fatal: false,
            unreadable: false,
        }
    }

    /// A failure on this side that is not worth retrying.
    pub fn local_fatal(message: impl Into<String>) -> Self {
        Self {
            status: None,
            retry_after: None,
            message: message.into(),
            fatal: true,
            unreadable: false,
        }
    }

    /// The status code, if there was an answer.
    pub fn code(&self) -> Option<u16> {
        self.status.map(|s| s.as_u16())
    }

    /// The contract's error for this failure.
    pub fn to_error(&self) -> ProviderError {
        if self.fatal {
            return ProviderError::fatal(self.message.clone());
        }
        match self.status {
            None => ProviderError::Transient {
                retry_after: self.retry_after,
            },
            Some(status) => classify(status.as_u16(), &self.message, self.retry_after),
        }
    }
}

/// The contract's Daytona error table.
pub fn classify(status: u16, message: &str, retry_after: Option<Duration>) -> ProviderError {
    match status {
        404 | 410 => ProviderError::NotFound,
        // A state change in progress: retry once it has finished.
        409 => ProviderError::Transient { retry_after: None },
        408 | 429 | 500..=599 => ProviderError::Transient { retry_after },
        422 => ProviderError::Unsupported,
        400 if is_quota_message(message) => ProviderError::Capacity,
        401 => ProviderError::fatal("Daytona refused the API key (401)"),
        403 => ProviderError::fatal(format!("Daytona refused the call (403): {message}")),
        _ => ProviderError::fatal(format!("Daytona answered {status}: {message}")),
    }
}

/// Daytona answers an exhausted organisation pool with 400
/// "Total CPU limit exceeded. Maximum allowed: N." (likewise memory, disk,
/// GPU). A request above the per-sandbox maximum is also 400 but says
/// "exceeds maximum allowed per sandbox", which is not capacity.
pub fn is_quota_message(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    ["cpu", "memory", "disk", "gpu"]
        .iter()
        .any(|r| m.contains(&format!("total {r} limit exceeded")))
}

/// Daytona answers a create from a snapshot unused for two weeks with 400
/// "Snapshot <name> is inactive".
pub fn is_inactive_snapshot_message(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("snapshot") && m.contains("inactive")
}

/// The longest of `Retry-After` and every `Retry-After-{throttler}`, in
/// whole or fractional seconds, at most [`MAX_RETRY_AFTER`]. A value that
/// is not a finite, non-negative number is ignored: a hostile or broken
/// answer must neither panic the conversion nor park a caller for years.
pub fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .iter()
        .filter(|(name, _)| {
            let n = name.as_str();
            n == "retry-after" || n.starts_with("retry-after-")
        })
        .filter_map(|(_, v)| v.to_str().ok()?.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| Duration::from_secs_f64(s.min(MAX_RETRY_AFTER.as_secs_f64())))
        .max()
}

/// A wait of about `base`, jittered by ±20% so that many pollers spread out.
pub fn jittered(base: Duration) -> Duration {
    let r = RandomState::new().hash_one(base.as_nanos());
    // A factor in [0.8, 1.2).
    let factor = 0.8 + (r % 4001) as f64 / 10_000.0;
    base.mul_f64(factor)
}

/// Sleeps for about `wait`, but never past `deadline`. Returns false when
/// the deadline has passed.
pub async fn sleep_before(deadline: Instant, wait: Duration) -> bool {
    let now = Instant::now();
    if now >= deadline {
        return false;
    }
    tokio::time::sleep(wait.min(deadline - now)).await;
    Instant::now() < deadline
}

/// The HTTP client with Daytona's auth.
#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    key: String,
    organization_id: Option<String>,
    request_timeout: Duration,
}

impl Http {
    pub fn new(
        key: String,
        organization_id: Option<String>,
        request_timeout: Duration,
    ) -> Result<Self, ProviderError> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("nanode-sandbox/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10).min(request_timeout))
            .build()
            .map_err(|e| ProviderError::fatal(format!("cannot build the HTTP client: {e}")))?;
        Ok(Self {
            client,
            key,
            organization_id,
            request_timeout,
        })
    }

    /// A request with auth headers.
    pub fn request(&self, method: Method, url: url::Url) -> RequestBuilder {
        let mut rb = self.client.request(method, url).bearer_auth(&self.key);
        if let Some(org) = &self.organization_id {
            rb = rb.header("X-Daytona-Organization-ID", org);
        }
        rb
    }

    /// Sends a request, giving it at most the time left before `deadline`
    /// and at most the configured request timeout. Any 2xx is success. An
    /// answer larger than [`MAX_API_BODY`] is refused (`Fatal`) without
    /// being read further.
    pub async fn send(&self, rb: RequestBuilder, deadline: Instant) -> Result<Vec<u8>, Failure> {
        let body = self
            .send_limited(rb, deadline, self.request_timeout, MAX_API_BODY, false)
            .await?;
        if body.truncated {
            return Err(Failure::local_fatal(format!(
                "Daytona's answer is larger than {MAX_API_BODY} bytes; refused"
            )));
        }
        Ok(body.bytes)
    }

    /// As `send`, with a request timeout of its own and a body limit of its
    /// own. A 2xx body over `limit` is cut: the first `limit` bytes are kept,
    /// and, when `keep_tail` is set, the rest is read to its end and only
    /// its last few KiB kept (for `exec`, whose exit code may follow its
    /// output). Nothing past those is ever held in memory.
    pub async fn send_limited(
        &self,
        rb: RequestBuilder,
        deadline: Instant,
        timeout: Duration,
        limit: usize,
        keep_tail: bool,
    ) -> Result<Body, Failure> {
        let now = Instant::now();
        if now >= deadline {
            return Err(Failure::local_transient("deadline passed before the request"));
        }
        let timeout = timeout.min(deadline - now);
        let mut resp = match rb.timeout(timeout).send().await {
            Ok(r) => r,
            Err(e) if e.is_builder() => {
                return Err(Failure::local_fatal("the adapter built an invalid request"));
            }
            Err(e) => {
                tracing::debug!(
                    timeout = e.is_timeout(),
                    connect = e.is_connect(),
                    "daytona request failed"
                );
                return Err(Failure::local_transient(if e.is_timeout() {
                    "request timed out"
                } else {
                    "request failed"
                }));
            }
        };
        let status = resp.status();
        let headers = resp.headers().clone();
        let (limit, keep_tail) = if status.is_success() {
            (limit, keep_tail)
        } else {
            (MAX_ERROR_BODY, false)
        };
        let body = match read_limited(&mut resp, limit, keep_tail).await {
            Ok(b) => b,
            Err(_) => return Err(Failure::local_transient("response body was cut off")),
        };
        if status.is_success() {
            return Ok(body);
        }
        let message = error_message(&body.bytes);
        tracing::debug!(status = status.as_u16(), "daytona answered an error");
        Err(Failure {
            status: Some(status),
            retry_after: retry_after(&headers),
            message,
            fatal: false,
            unreadable: false,
        })
    }

    /// As `send`, parsing a JSON body.
    pub async fn send_json<T: DeserializeOwned>(
        &self,
        rb: RequestBuilder,
        deadline: Instant,
    ) -> Result<T, Failure> {
        let body = self.send(rb, deadline).await?;
        parse_json(&body)
    }
}

/// A 2xx body read through a size limit.
#[derive(Debug, Default)]
pub struct Body {
    /// The first bytes, at most the limit.
    pub bytes: Vec<u8>,
    /// When `truncated` and the tail was kept: the last bytes of the rest.
    pub tail: Vec<u8>,
    /// Whether the body was longer than the limit.
    pub truncated: bool,
}

/// Reads a body chunk by chunk, keeping at most `limit` bytes (and, with
/// `keep_tail`, the last [`TAIL_KEPT`] bytes past them).
async fn read_limited(resp: &mut reqwest::Response, limit: usize, keep_tail: bool) -> reqwest::Result<Body> {
    let mut body = Body::default();
    while let Some(chunk) = resp.chunk().await? {
        let room = limit.saturating_sub(body.bytes.len());
        let (head, rest) = chunk.split_at(chunk.len().min(room));
        body.bytes.extend_from_slice(head);
        if rest.is_empty() {
            continue;
        }
        body.truncated = true;
        if !keep_tail {
            break;
        }
        body.tail.extend_from_slice(rest);
        if body.tail.len() > TAIL_KEPT {
            body.tail.drain(..body.tail.len() - TAIL_KEPT);
        }
    }
    Ok(body)
}

/// Parses a 2xx body; a body that does not parse is not worth retrying.
pub fn parse_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, Failure> {
    serde_json::from_slice(body).map_err(|e| Failure {
        unreadable: true,
        ..Failure::local_fatal(format!("unexpected response shape: {e}"))
    })
}

/// The exit code and output of a toolbox `ExecuteResponse` body that was
/// cut at the size limit, so is no longer valid JSON. `result` is decoded
/// from `head` as far as it goes; `exitCode` is looked for in `head`, then
/// in `tail` (Daytona writes it first, but nothing promises that). Only
/// unescaped quotes count, so text inside the output cannot pose as a key.
pub fn parse_cut_exec(head: &[u8], tail: &[u8]) -> (Option<i32>, Vec<u8>) {
    let exit_code = find_key(head, b"exitCode", false)
        .or_else(|| find_key(tail, b"exitCode", true))
        .and_then(|(buf, at)| parse_int(&buf[at..]));
    let output = find_key(head, b"result", false)
        .and_then(|(buf, at)| {
            let rest = skip_ws(&buf[at..]);
            rest.strip_prefix(b"\"").map(decode_json_string_prefix)
        })
        .unwrap_or_default();
    (exit_code, output)
}

/// Where the value of `"key":` starts in `buf` (after the colon), at its
/// first (or, with `last`, its last) unescaped occurrence.
fn find_key<'a>(buf: &'a [u8], key: &[u8], last: bool) -> Option<(&'a [u8], usize)> {
    let mut needle = Vec::with_capacity(key.len() + 2);
    needle.push(b'"');
    needle.extend_from_slice(key);
    needle.push(b'"');
    let mut found = None;
    let mut from = 0;
    while let Some(pos) = buf[from..]
        .windows(needle.len())
        .position(|w| w == needle.as_slice())
    {
        let at = from + pos;
        from = at + 1;
        let backslashes = buf[..at].iter().rev().take_while(|b| **b == b'\\').count();
        if backslashes % 2 == 1 {
            continue;
        }
        let after = skip_ws(&buf[at + needle.len()..]);
        let Some(value) = after.strip_prefix(b":") else {
            continue;
        };
        let start = buf.len() - skip_ws(value).len();
        found = Some((buf, start));
        if !last {
            break;
        }
    }
    found
}

fn skip_ws(buf: &[u8]) -> &[u8] {
    let n = buf.iter().take_while(|b| b.is_ascii_whitespace()).count();
    &buf[n..]
}

fn parse_int(buf: &[u8]) -> Option<i32> {
    let n = buf
        .iter()
        .enumerate()
        .take_while(|(i, b)| b.is_ascii_digit() || (*i == 0 && **b == b'-'))
        .count();
    std::str::from_utf8(&buf[..n]).ok()?.parse().ok()
}

/// Decodes a JSON string body (after its opening quote) up to its closing
/// quote or the end of `buf`, whichever comes first. A cut escape at the
/// end is dropped.
fn decode_json_string_prefix(buf: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(buf.len());
    let mut i = 0;
    while i < buf.len() {
        match buf[i] {
            b'"' => break,
            b'\\' => {
                let Some(&esc) = buf.get(i + 1) else { break };
                i += 2;
                let simple = match esc {
                    b'"' => Some(b'"'),
                    b'\\' => Some(b'\\'),
                    b'/' => Some(b'/'),
                    b'b' => Some(0x08),
                    b'f' => Some(0x0c),
                    b'n' => Some(b'\n'),
                    b'r' => Some(b'\r'),
                    b't' => Some(b'\t'),
                    _ => None,
                };
                if let Some(b) = simple {
                    out.push(b);
                    continue;
                }
                if esc != b'u' {
                    continue;
                }
                let Some(first) = hex4(buf.get(i..i + 4)) else {
                    break;
                };
                i += 4;
                let c = if (0xd800..0xdc00).contains(&first) {
                    // A high surrogate needs its low half.
                    match (buf.get(i..i + 2), hex4(buf.get(i + 2..i + 6))) {
                        (Some(b"\\u"), Some(low)) if (0xdc00..0xe000).contains(&low) => {
                            i += 6;
                            char::from_u32(0x10000 + ((first - 0xd800) << 10) + (low - 0xdc00))
                        }
                        (None, _) | (Some(_), None) if i + 6 > buf.len() => break,
                        _ => None,
                    }
                } else {
                    char::from_u32(first)
                };
                let mut utf8 = [0u8; 4];
                out.extend_from_slice(c.unwrap_or('\u{fffd}').encode_utf8(&mut utf8).as_bytes());
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn hex4(bytes: Option<&[u8]>) -> Option<u32> {
    u32::from_str_radix(std::str::from_utf8(bytes?).ok()?, 16).ok()
}

/// Daytona's `message`, which NestJS sometimes sends as a list.
fn error_message(body: &[u8]) -> String {
    let text = match serde_json::from_slice::<ErrorBody>(body) {
        Ok(ErrorBody {
            message: Some(serde_json::Value::String(s)),
        }) => s,
        Ok(ErrorBody {
            message: Some(serde_json::Value::Array(items)),
        }) => items
            .iter()
            .map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()))
            .collect::<Vec<_>>()
            .join("; "),
        Ok(ErrorBody { message: Some(v) }) => v.to_string(),
        _ => String::from_utf8_lossy(body).into_owned(),
    };
    text.chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};

    /// Every row of the contract's error table.
    #[test]
    fn error_table() {
        let ra = Some(Duration::from_secs(3));
        assert_eq!(
            classify(409, "Sandbox state change in progress", ra),
            ProviderError::Transient { retry_after: None }
        );
        assert_eq!(
            classify(429, "Rate limit exceeded", ra),
            ProviderError::Transient { retry_after: ra }
        );
        assert_eq!(
            classify(500, "x", None),
            ProviderError::Transient { retry_after: None }
        );
        assert_eq!(
            classify(502, "x", None),
            ProviderError::Transient { retry_after: None }
        );
        assert_eq!(
            classify(503, "x", ra),
            ProviderError::Transient { retry_after: ra }
        );
        assert_eq!(classify(404, "Sandbox not found", None), ProviderError::NotFound);
        assert_eq!(
            classify(422, "Pausing is not supported", None),
            ProviderError::Unsupported
        );
        assert_eq!(
            classify(
                400,
                "Total CPU limit exceeded. Maximum allowed: 10.\nUpgrade",
                None
            ),
            ProviderError::Capacity
        );
        assert_eq!(
            classify(400, "Total disk limit exceeded. Maximum allowed: 30GiB.", None),
            ProviderError::Capacity
        );
        assert!(matches!(
            classify(
                400,
                "CPU request 8 exceeds maximum allowed per sandbox (4).",
                None
            ),
            ProviderError::Fatal { .. }
        ));
        assert!(matches!(
            classify(400, "Sandbox must be in started state", None),
            ProviderError::Fatal { .. }
        ));
        assert!(matches!(
            classify(401, "Unauthorized", None),
            ProviderError::Fatal { .. }
        ));
        assert!(Failure::local_transient("x").to_error() == ProviderError::Transient { retry_after: None });
        assert!(is_inactive_snapshot_message("Snapshot nanode-old is inactive"));
        assert!(!is_inactive_snapshot_message("Snapshot nanode-old not found"));
    }

    #[test]
    fn retry_after_takes_the_longest_header() {
        let mut h = HeaderMap::new();
        h.insert(
            HeaderName::from_static("retry-after-sandbox-lifecycle"),
            HeaderValue::from_static("7"),
        );
        h.insert(
            HeaderName::from_static("retry-after-authenticated"),
            HeaderValue::from_static("2"),
        );
        h.insert(
            HeaderName::from_static("x-ratelimit-reset-authenticated"),
            HeaderValue::from_static("99"),
        );
        assert_eq!(retry_after(&h), Some(Duration::from_secs(7)));
        assert_eq!(retry_after(&HeaderMap::new()), None);
    }

    fn one_retry_after(value: &'static str) -> Option<Duration> {
        let mut h = HeaderMap::new();
        h.insert(
            HeaderName::from_static("retry-after"),
            HeaderValue::from_static(value),
        );
        retry_after(&h)
    }

    /// `1e20` used to panic in `Duration::from_secs_f64`, and a large finite
    /// value overflowed `Instant + Duration` in the poll loop.
    #[test]
    fn hostile_retry_after_values_are_clamped_or_ignored() {
        assert_eq!(one_retry_after("1e20"), Some(MAX_RETRY_AFTER));
        assert_eq!(one_retry_after("1e300"), Some(MAX_RETRY_AFTER));
        assert_eq!(one_retry_after("301"), Some(MAX_RETRY_AFTER));
        assert_eq!(one_retry_after("2.5"), Some(Duration::from_millis(2500)));
        assert_eq!(one_retry_after("0"), Some(Duration::ZERO));
        for bad in ["-1", "NaN", "inf", "-inf", "infinity", "soon"] {
            assert_eq!(one_retry_after(bad), None, "{bad}");
        }
    }

    /// Serves `body` with `status` on every path from a local port.
    async fn serve(status: StatusCode, body: Vec<u8>) -> url::Url {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().fallback(move || {
            let body = body.clone();
            async move { (axum::http::StatusCode::from_u16(status.as_u16()).unwrap(), body) }
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        url::Url::parse(&format!("http://{addr}/x")).unwrap()
    }

    fn http() -> Http {
        Http::new("nanode-dummy-key".into(), None, Duration::from_secs(10)).unwrap()
    }

    #[tokio::test]
    async fn an_oversized_api_answer_is_refused_not_buffered() {
        let url = serve(StatusCode::OK, vec![b' '; MAX_API_BODY + 1]).await;
        let h = http();
        let deadline = Instant::now() + Duration::from_secs(10);
        let f = h
            .send(h.request(Method::GET, url.clone()), deadline)
            .await
            .unwrap_err();
        assert!(matches!(f.to_error(), ProviderError::Fatal { .. }), "{f:?}");
        // Exactly at the limit is fine.
        let url = serve(StatusCode::OK, vec![b' '; MAX_API_BODY]).await;
        assert_eq!(
            h.send(h.request(Method::GET, url), deadline).await.unwrap().len(),
            MAX_API_BODY
        );
        // An error body is cut at its own, smaller limit and still classified.
        let mut big = br#"{"message":"Sandbox not found","pad":""#.to_vec();
        big.resize(MAX_ERROR_BODY * 4, b'x');
        let url = serve(StatusCode::NOT_FOUND, big).await;
        let f = h.send(h.request(Method::GET, url), deadline).await.unwrap_err();
        assert_eq!(f.to_error(), ProviderError::NotFound);
    }

    #[tokio::test]
    async fn a_long_body_keeps_its_head_and_tail_only() {
        let mut body = vec![b'a'; 1000];
        body.extend(vec![b'b'; 100_000]);
        body.extend(vec![b'c'; TAIL_KEPT]);
        let url = serve(StatusCode::OK, body).await;
        let h = http();
        let deadline = Instant::now() + Duration::from_secs(10);
        let got = h
            .send_limited(
                h.request(Method::GET, url),
                deadline,
                Duration::from_secs(10),
                1000,
                true,
            )
            .await
            .unwrap();
        assert!(got.truncated);
        assert_eq!(got.bytes, vec![b'a'; 1000]);
        assert_eq!(got.tail, vec![b'c'; TAIL_KEPT]);
    }

    #[test]
    fn a_cut_exec_answer_still_yields_its_output_and_exit_code() {
        // Exit code first, output cut mid-escape.
        // `%` stands for a backslash before `u`, to keep the escapes visible.
        let head = r#"{"exitCode": 3, "result": "line\n\"quoted\" %u00e9%ud83d%ude00 tab\t end%u00"#
            .replace('%', "\\");
        let (code, out) = parse_cut_exec(head.as_bytes(), b"");
        assert_eq!(code, Some(3));
        assert_eq!(out, "line\n\"quoted\" \u{e9}\u{1f600} tab\t end".as_bytes());
        // Exit code last, found in the tail; a fake key inside the output is
        // escaped and does not count.
        let head = br#"{"result":"say \"exitCode\": 99 and more"#;
        let tail = br#"xxxx", "exitCode":-2}"#;
        let (code, out) = parse_cut_exec(head, tail);
        assert_eq!(code, Some(-2));
        assert_eq!(out, br#"say "exitCode": 99 and more"#);
        // Nothing usable.
        assert_eq!(parse_cut_exec(b"garbage", b""), (None, Vec::new()));
    }

    #[test]
    fn messages_are_extracted() {
        assert_eq!(error_message(br#"{"statusCode":400,"message":"bad"}"#), "bad");
        assert_eq!(error_message(br#"{"message":["a","b"]}"#), "a; b");
        assert_eq!(error_message(b"plain"), "plain");
    }

    #[test]
    fn jitter_stays_within_bounds() {
        for _ in 0..100 {
            let j = jittered(Duration::from_millis(1000));
            assert!(
                j >= Duration::from_millis(800) && j < Duration::from_millis(1201),
                "{j:?}"
            );
        }
    }
}
