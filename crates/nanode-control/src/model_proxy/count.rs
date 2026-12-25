//! `count_tokens`: Anthropic's free count of a request's tokens.

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use chrono::Utc;
use http::{HeaderValue, StatusCode, header};
use nanode_proto::{ModelProvider, codes};

use super::forward::error_body;
use super::gate::{call_credential, presented_token, read_body};
use super::refusals::{account_missing, gate_refusal, refuse};
use super::wire::{Wire, anthropic_request, response_headers};
use super::{COUNT_TOKENS_PER_MINUTE, Shared, request};
use crate::seams::PaidBy;
use crate::tokens::TokenKind;

/// The most of a `count_tokens` answer read.
const MAX_COUNT_ANSWER: usize = 64 << 10;

/// `count_tokens`: checked as a call is, forwarded on the same credential,
/// answered whole. Anthropic charges nothing for it, so it is not metered,
/// not held to a budget and not counted against the calls in flight.
pub(super) async fn handle_count(shared: &Shared, req: Request) -> Result<Response, Response> {
    let s = &shared.state;
    let (parts, body) = req.into_parts();
    let unauthorized = || {
        refuse(
            StatusCode::UNAUTHORIZED,
            codes::PROXY_UNAUTHORIZED,
            "Missing, invalid or expired proxy token.",
        )
    };
    let token = presented_token(&parts.headers).ok_or_else(unauthorized)?;
    let claims = s
        .signer
        .verify(token, TokenKind::Proxy, Utc::now())
        .map_err(|e| {
            tracing::info!(reason = %e, "model proxy: token refused");
            unauthorized()
        })?;
    if shared
        .counts
        .admit(
            claims.thread_id,
            COUNT_TOKENS_PER_MINUTE,
            std::time::Instant::now(),
        )
        .is_err()
    {
        let mut r = refuse(
            StatusCode::TOO_MANY_REQUESTS,
            codes::RATE_LIMITED,
            "This thread counts tokens too often; retry in a minute.",
        );
        r.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        return Err(r);
    }
    let grant = s.backend.authorize(&claims).await.map_err(|e| gate_refusal(&e))?;
    let provider = ModelProvider::Anthropic;
    let credential = call_credential(s, &grant, &provider).await?;
    let raw = read_body(body, shared.limits.max_body).await?;
    let checked = request::check(
        raw,
        &request::Rules {
            thread_model: &grant.model,
            allowed_models: &s.config.anthropic.allowed_models,
            rewrite_thinking: s.prices.rejects_disabled_thinking(&grant.model),
            effort: None,
            effort_key: Wire::Anthropic.effort_key(),
            plan: false,
            responses: false,
        },
    )
    .map_err(|r| refuse(StatusCode::BAD_REQUEST, r.code, r.message))?;
    let upstream = anthropic_request(
        s,
        "/v1/messages/count_tokens",
        &parts.headers,
        &credential,
        checked.body,
    );
    let thread_id = grant.thread_id;
    let unreachable = || {
        refuse(
            StatusCode::BAD_GATEWAY,
            codes::MODEL_ERROR,
            "The model provider could not be reached.",
        )
    };
    let resp = match tokio::time::timeout(shared.limits.idle, upstream.send()).await {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) => {
            tracing::warn!(%thread_id, error = %e, "model proxy: count_tokens: provider unreachable");
            return Err(unreachable());
        }
        Err(_) => {
            tracing::warn!(%thread_id, "model proxy: count_tokens: provider sent no answer in time");
            return Err(unreachable());
        }
    };
    let status = resp.status();
    if status.is_redirection() {
        return Err(refuse(
            StatusCode::BAD_GATEWAY,
            codes::MODEL_ERROR,
            "The model provider answered with a redirect.",
        ));
    }
    let headers = response_headers(resp.headers());
    let body = error_body(resp, shared.limits.idle).await;
    if body.len() >= MAX_COUNT_ANSWER {
        return Err(refuse(
            StatusCode::BAD_GATEWAY,
            codes::MODEL_ERROR,
            "The model provider's token count was too long.",
        ));
    }
    if status == StatusCode::UNAUTHORIZED
        && let Some(stored) = &credential.stored
        && credential.paid_by == PaidBy::UserKey
    {
        tracing::info!(%thread_id, "model proxy: count_tokens: the provider refused the user's key");
        s.backend
            .credential_refused(grant.user_id, &provider, stored)
            .await;
        return Err(account_missing(&provider));
    }
    let mut out = Response::new(Body::from(body));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    Ok(out)
}
