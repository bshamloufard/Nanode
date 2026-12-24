//! Errors, and the headers every answer carries.

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::Shared;
use super::script::{self, Failure};

/// An error the provider would answer.
pub(super) struct ApiError {
    pub status: u16,
    pub kind: &'static str,
    pub message: String,
    pub error_code: Option<&'static str>,
}

impl ApiError {
    pub(super) fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            kind: script::error_type_for(status).unwrap_or("api_error"),
            message: message.into(),
            error_code: None,
        }
    }

    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::new(400, message)
    }
}

pub(super) fn error_response(s: &Shared, e: &ApiError, request_id: &str) -> Response {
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

pub(super) fn failure_error(f: Failure) -> ApiError {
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

pub(super) fn success_headers(h: &mut HeaderMap, rid: &str) {
    if let Ok(v) = HeaderValue::from_str(rid) {
        h.insert("request-id", v);
    }
    rate_limit_headers(h, 1);
}
