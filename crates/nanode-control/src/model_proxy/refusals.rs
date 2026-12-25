//! Every answer the proxy makes itself, in the provider's error envelope.

use axum::response::{IntoResponse as _, Response};
use chrono::Utc;
use http::{HeaderValue, StatusCode, header};
use nanode_proto::daemon::ModelProxyError;
use nanode_proto::{ModelProvider, codes};

use crate::seams::GateError;

/// An error the proxy answers itself, in the provider's envelope.
pub(super) fn refuse(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    let body = ModelProxyError::new(status.as_u16(), code, message);
    let json = serde_json::to_vec(&body).unwrap_or_default();
    (status, [(header::CONTENT_TYPE, "application/json")], json).into_response()
}

/// [`refuse`], with how many seconds to wait before another try.
fn refuse_for(secs: u32, status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    let mut r = refuse(status, code, message);
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(secs));
    r
}

/// 401 `proxy_unauthorized`: no token, or none that verifies.
pub(super) fn unauthorized() -> Response {
    refuse(
        StatusCode::UNAUTHORIZED,
        codes::PROXY_UNAUTHORIZED,
        "Missing, invalid or expired proxy token.",
    )
}

pub(super) fn gate_refusal(e: &GateError) -> Response {
    match e {
        GateError::Unauthorized => refuse(
            StatusCode::UNAUTHORIZED,
            codes::PROXY_UNAUTHORIZED,
            "The proxy token is no longer valid for this thread.",
        ),
        GateError::ThreadNotRunning => refuse(
            StatusCode::FORBIDDEN,
            codes::THREAD_NOT_RUNNING,
            "The thread is not waking, active or pausing.",
        ),
        GateError::BudgetExceeded => refuse(
            StatusCode::PAYMENT_REQUIRED,
            codes::BUDGET_EXCEEDED,
            "The thread or monthly budget is spent.",
        ),
        GateError::Unavailable => refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            codes::UNAVAILABLE,
            "The control plane cannot serve this now; retry with backoff.",
        ),
    }
}

/// Why a used-up plan's call has no key to go on with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NoKey {
    /// None is connected.
    None,
    /// The one connected is no longer accepted.
    Refused,
}

/// The final answer to a call whose plan is used up when the user has no
/// key of their own to go on with: 429 `usage_limit`, saying when the plan
/// resets. Neither the harness nor its SDK may retry it, since it will not
/// get better for hours: `x-should-retry: false` stops the OpenAI SDK's
/// retry of a 429, and the message names
/// `subscription_sharing_usage_limit_exceeded`, which Pi counts as a limit
/// that is not retried, and which the daemon reports as the turn's
/// `usage_limit` (harness-pi.md, Turns).
pub(super) fn plan_used_up(resets_at: chrono::DateTime<Utc>, key: NoKey) -> Response {
    let key = match key {
        NoKey::None => "no OpenAI API key of yours is connected to go on with: connect one in Settings",
        NoKey::Refused => {
            "OpenAI no longer accepts your OpenAI API key to go on with: connect it again in Settings"
        }
    };
    let mut r = refuse(
        StatusCode::TOO_MANY_REQUESTS,
        codes::USAGE_LIMIT,
        format!(
            "The ChatGPT plan's usage limit is reached (subscription_sharing_usage_limit_exceeded) until {}, \
             and {key}, or wait for the plan to reset (https://chatgpt.com/settings/usage).",
            resets_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        ),
    );
    r.headers_mut()
        .insert("x-should-retry", HeaderValue::from_static("false"));
    r
}

/// 403 `model_account_missing`: no credential to run the call with.
pub(super) fn account_missing(provider: &ModelProvider) -> Response {
    refuse(
        StatusCode::FORBIDDEN,
        codes::MODEL_ACCOUNT_MISSING,
        format!(
            "Neither a plan nor an API key of yours is connected for {}, or the provider stopped accepting it; connect one in Settings.",
            provider.as_str()
        ),
    )
}

/// 429 `rate_limited`: the thread is at its cap of calls in flight. The
/// provider answers its own rate limits with the same status, which the
/// harness retries after a pause.
pub(super) fn too_many_calls() -> Response {
    refuse_for(
        1,
        StatusCode::TOO_MANY_REQUESTS,
        codes::RATE_LIMITED,
        "This thread has too many model calls in flight; retry when one ends.",
    )
}

/// 429 `rate_limited`: the thread is at its `count_tokens` calls a minute.
pub(super) fn too_many_counts() -> Response {
    refuse_for(
        60,
        StatusCode::TOO_MANY_REQUESTS,
        codes::RATE_LIMITED,
        "This thread counts tokens too often; retry in a minute.",
    )
}

/// 413 `payload_too_large`: the body is over `limit` bytes.
pub(super) fn body_too_large(limit: usize) -> Response {
    refuse(
        StatusCode::PAYLOAD_TOO_LARGE,
        codes::PAYLOAD_TOO_LARGE,
        format!("The request body is over {} MiB.", limit >> 20),
    )
}

/// 502 `model_error`: no answer came from the provider.
pub(super) fn unreachable() -> Response {
    refuse(
        StatusCode::BAD_GATEWAY,
        codes::MODEL_ERROR,
        "The model provider could not be reached.",
    )
}

/// 502 `model_error`: the provider redirected the call. Redirects are never
/// followed or handed to the sandbox.
pub(super) fn redirected() -> Response {
    refuse(
        StatusCode::BAD_GATEWAY,
        codes::MODEL_ERROR,
        "The model provider answered with a redirect.",
    )
}

/// 503 `unavailable` with a second's `Retry-After`: the plan's access
/// token is refreshed at the retry.
pub(super) fn token_lapsed() -> Response {
    refuse_for(
        1,
        StatusCode::SERVICE_UNAVAILABLE,
        codes::UNAVAILABLE,
        "The ChatGPT sign-in's access token lapsed; retry and it is refreshed.",
    )
}

/// 502 `model_error`: OpenAI refused the call's replayed reasoning.
pub(super) fn reasoning_refused() -> Response {
    refuse(
        StatusCode::BAD_GATEWAY,
        codes::MODEL_ERROR,
        "OpenAI refused the earlier reasoning the call sent back.",
    )
}
