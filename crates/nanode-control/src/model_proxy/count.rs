//! `count_tokens`: Anthropic's free count of a request's tokens.

use axum::extract::Request;
use axum::response::Response;
use http::StatusCode;
use nanode_proto::{ModelProvider, codes};

use super::forward::{error_body, passed_on};
use super::gate::{self, call_credential, read_body};
use super::refusals::{account_missing, gate_refusal, redirected, refuse, too_many_counts, unreachable};
use super::wire::{Wire, anthropic_request, response_headers};
use super::{COUNT_TOKENS_PER_MINUTE, Shared, request};
use crate::seams::PaidBy;

/// The most of a `count_tokens` answer read.
const MAX_COUNT_ANSWER: usize = 64 << 10;

/// `count_tokens`: checked as a call is, forwarded on the same credential,
/// answered whole. Anthropic charges nothing for it, so it is not metered,
/// not held to a budget and not counted against the calls in flight.
pub(super) async fn handle_count(shared: &Shared, req: Request) -> Result<Response, Response> {
    let s = &shared.state;
    let (parts, body) = req.into_parts();
    let claims = gate::claims(s, &parts.headers)?;
    shared
        .counts
        .admit(
            claims.thread_id,
            COUNT_TOKENS_PER_MINUTE,
            std::time::Instant::now(),
        )
        .map_err(|_| too_many_counts())?;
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
        return Err(redirected());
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
    Ok(passed_on(status, headers, body))
}
