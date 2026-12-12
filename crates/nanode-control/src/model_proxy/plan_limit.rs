//! Telling a used-up ChatGPT plan from other errors (decision 0033;
//! daemon-protocol.md, Model proxy).
//!
//! OpenAI answers a plan call whose plan is used up with 429 and an error
//! object whose `code` is `subscription_sharing_usage_limit_exceeded` (or,
//! on a Business plan, `subscription_sharing_workplace_individual_usage_limit_exceeded`),
//! before the answer or as a `response.failed` event once the stream has
//! begun (OpenAI's "Sign in with ChatGPT" docs, Errors and recovery, and
//! Models and inference). Codex's own sign-in answers `usage_limit_reached`
//! as the error's `type`, with `resets_at` (Unix seconds); older Codex
//! builds read `resets_in_seconds`, and Codex reads the window's reset from
//! the `x-codex-primary-reset-at` and `x-codex-secondary-reset-at` headers.
//! All of these are read. A 429 that names none of them is a rate limit,
//! not the plan's end, and passes through.
//!
//! OpenAI's docs say not to infer a reset time from the code alone, and
//! give none: then the plan is taken to reset [`DEFAULT_RESET`] later. Any
//! reset time is kept between [`MIN_RESET`] and [`MAX_RESET`] ahead.
//!
//! [`peek`] holds an OpenAI stream back until its first event past the
//! preamble, so a `response.failed` or `error` event that ends the plan
//! before any output is caught before a byte reaches the machine and the
//! call can be made again on the user's key. An `error` event is read as
//! an error answer is: one that names the plan's end is its end.

use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use futures_util::StreamExt as _;
use http::HeaderMap;
use serde_json::Value;

use super::stream::IdleTimeout;

/// The codes and types that say the plan is used up.
const USED_UP: &[&str] = &[
    "subscription_sharing_usage_limit_exceeded",
    "subscription_sharing_workplace_individual_usage_limit_exceeded",
    "usage_limit_reached",
];
/// When OpenAI gives no reset time.
pub(super) const DEFAULT_RESET: Duration = Duration::hours(5);
/// The nearest reset time kept: one just past is a plan used up again.
const MIN_RESET: Duration = Duration::minutes(1);
/// The farthest reset time kept: ChatGPT's windows are at most weekly, so
/// a later one is a misread one.
pub(super) const MAX_RESET: Duration = Duration::days(8);
/// The most of a stream past its preamble held back while looking for a
/// failure before its output.
const MAX_PEEK: usize = 64 << 10;
/// The most of a stream held back in all: the preamble echoes the
/// request's instructions and tools, which may run to hundreds of KiB.
const MAX_HELD: usize = 4 << 20;
/// The events that come before a response's output and echo the request.
const PREAMBLE: &[&str] = &["response.created", "response.in_progress", "response.queued"];

/// `resets_at` kept between a minute and eight days after `now`; five
/// hours after `now` when there is none.
pub(super) fn bounded(now: DateTime<Utc>, resets_at: Option<DateTime<Utc>>) -> DateTime<Utc> {
    resets_at
        .unwrap_or(now + DEFAULT_RESET)
        .clamp(now + MIN_RESET, now + MAX_RESET)
}

/// Whether an error object says the plan is used up.
pub(super) fn used_up(error: &Value) -> bool {
    ["code", "type"]
        .iter()
        .filter_map(|k| error.get(k).and_then(Value::as_str))
        .any(|v| USED_UP.contains(&v))
}

/// When an error object says the plan resets: `resets_at` (Unix seconds)
/// or `resets_in_seconds`.
fn error_reset(error: &Value, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Some(at) = error.get("resets_at").and_then(Value::as_i64) {
        return DateTime::from_timestamp(at, 0);
    }
    let secs = error.get("resets_in_seconds").and_then(Value::as_i64)?;
    Some(now + Duration::seconds(secs.clamp(0, MAX_RESET.num_seconds())))
}

/// When Codex's headers say a used-up window resets: the latest reset of
/// the windows at 100% or more.
fn header_reset(headers: &HeaderMap) -> Option<DateTime<Utc>> {
    let number = |name: String| -> Option<f64> { headers.get(name)?.to_str().ok()?.trim().parse().ok() };
    ["primary", "secondary"]
        .iter()
        .filter(|w| number(format!("x-codex-{w}-used-percent")).is_some_and(|p| p >= 100.0))
        .filter_map(|w| number(format!("x-codex-{w}-reset-at")))
        .filter_map(|at| DateTime::from_timestamp(at as i64, 0))
        .max()
}

/// A 429 answer's reading: `Some(reset time, bounded)` when it says the
/// plan is used up.
pub(super) fn from_answer(headers: &HeaderMap, body: &[u8], now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let json: Value = serde_json::from_slice(body).ok()?;
    let error = json.get("error")?;
    used_up(error).then(|| reset_of(error, headers, now))
}

/// When an error object that says the plan is used up says it resets,
/// bounded: its own `resets_at` or `resets_in_seconds`, else Codex's
/// headers, else [`DEFAULT_RESET`].
pub(super) fn reset_of(error: &Value, headers: &HeaderMap, now: DateTime<Utc>) -> DateTime<Utc> {
    bounded(now, error_reset(error, now).or_else(|| header_reset(headers)))
}

/// What [`peek`] read.
pub(super) struct Peeked {
    /// Every chunk read, held back.
    pub held: Vec<Bytes>,
    /// The error object of the first event past the preamble when that
    /// event is a failure: an `error` event, or `response.failed`.
    pub failed: Option<Value>,
    /// The read error or idle timeout that ended the stream while it was
    /// held: the client must see the body cut short, not ended.
    pub cut: Option<std::io::Error>,
}

/// Read `stream` until its first event past the preamble, holding every
/// chunk back, so that a failure there (the plan used up, or the replayed
/// reasoning refused) is known before a byte reaches the sandbox.
///
/// The preamble is `response.created`, `response.in_progress` and
/// `response.queued`, which echo the whole request's instructions and
/// tools, so they do not count against [`MAX_PEEK`]. Events not named
/// `response.*` (none carries output) are read past too, and do count.
/// All held bytes count against [`MAX_HELD`]. Past either, at the stream's
/// end, at a read error, or at a line that is not JSON, the hold ends with
/// nothing found: a plan's end found later is still caught by the meter,
/// for the next call.
pub(super) async fn peek(stream: &mut IdleTimeout) -> Peeked {
    let mut held: Vec<Bytes> = Vec::new();
    let mut total = 0usize;
    let mut counted = 0usize;
    let mut line: Vec<u8> = Vec::new();
    let done = |held, failed, cut| Peeked { held, failed, cut };
    loop {
        let chunk = match stream.next().await {
            Some(Ok(chunk)) => chunk,
            Some(Err(e)) => return done(held, None, Some(e)),
            None => return done(held, None, None),
        };
        total += chunk.len();
        held.push(chunk.clone());
        for &b in chunk.iter() {
            if b != b'\n' {
                line.push(b);
                continue;
            }
            let text = std::mem::take(&mut line);
            let text = text.strip_suffix(b"\r").unwrap_or(&text);
            let Some(data) = text.strip_prefix(b"data:") else {
                counted += text.len() + 1;
                continue;
            };
            let Ok(event) = serde_json::from_slice::<Value>(data.trim_ascii_start()) else {
                return done(held, None, None);
            };
            let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
            if PREAMBLE.contains(&kind) {
                continue;
            }
            counted += text.len() + 1;
            let failed = match kind {
                // The Responses stream's `error` event carries its code and
                // message itself; some servers nest them under `error`.
                "error" => Some(
                    event
                        .get("error")
                        .filter(|e| e.is_object())
                        .unwrap_or(&event)
                        .clone(),
                ),
                "response.failed" => Some(event.pointer("/response/error").cloned().unwrap_or(Value::Null)),
                kind if !kind.starts_with("response.") => continue,
                _ => None,
            };
            return done(held, failed, None);
        }
        if counted > MAX_PEEK || total > MAX_HELD {
            return done(held, None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_time_is_bounded_and_defaults_to_five_hours() {
        let now = Utc::now();
        assert_eq!(bounded(now, None), now + Duration::hours(5));
        assert_eq!(bounded(now, Some(now - Duration::hours(1))), now + MIN_RESET);
        assert_eq!(bounded(now, Some(now + Duration::days(30))), now + MAX_RESET);
        let at = now + Duration::hours(2);
        assert_eq!(bounded(now, Some(at)), at);
    }

    #[test]
    fn only_the_plans_codes_are_its_end() {
        let now = Utc::now();
        let none = HeaderMap::new();
        for body in [
            r#"{"error":{"type":"invalid_request_error","code":"subscription_sharing_usage_limit_exceeded","message":"x"}}"#,
            r#"{"error":{"code":"subscription_sharing_workplace_individual_usage_limit_exceeded"}}"#,
            r#"{"error":{"type":"usage_limit_reached","plan_type":"plus"}}"#,
        ] {
            assert_eq!(
                from_answer(&none, body.as_bytes(), now),
                Some(now + DEFAULT_RESET),
                "{body}"
            );
        }
        for body in [
            r#"{"error":{"type":"requests","code":"rate_limit_exceeded","message":"Rate limit reached"}}"#,
            r#"{"error":{"code":"insufficient_quota"}}"#,
            r#"{"detail":"slow down"}"#,
            "not json",
        ] {
            assert_eq!(from_answer(&none, body.as_bytes(), now), None, "{body}");
        }
    }

    #[test]
    fn the_reset_comes_from_the_body_then_codexs_headers() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let none = HeaderMap::new();
        let at = r#"{"error":{"type":"usage_limit_reached","resets_at":1800003600}}"#;
        assert_eq!(
            from_answer(&none, at.as_bytes(), now),
            Some(now + Duration::hours(1))
        );
        let r#in = r#"{"error":{"type":"usage_limit_reached","resets_in_seconds":7200}}"#;
        assert_eq!(
            from_answer(&none, r#in.as_bytes(), now),
            Some(now + Duration::hours(2))
        );

        let mut h = HeaderMap::new();
        h.insert("x-codex-primary-used-percent", "100".parse().unwrap());
        h.insert("x-codex-primary-reset-at", "1800010800".parse().unwrap());
        h.insert("x-codex-secondary-used-percent", "40".parse().unwrap());
        h.insert("x-codex-secondary-reset-at", "1800500000".parse().unwrap());
        let bare = r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}"#;
        assert_eq!(
            from_answer(&h, bare.as_bytes(), now),
            Some(now + Duration::hours(3))
        );
    }
}
