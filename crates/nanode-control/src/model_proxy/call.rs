//! One model call, from the request to the answer: what is checked and in
//! which order, and the user's key taking over from a plan that cannot go
//! on.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::Request;
use axum::response::Response;
use bytes::Bytes;
use chrono::Utc;
use http::{StatusCode, header};
use nanode_proto::codes;
use uuid::Uuid;

use super::forward::{Call, Forwarded, OffPlan, OffPlanWhy, Outgoing, forward};
use super::gate::{call_credential, presented_token, read_body};
use super::meter::{CallInfo, Meter};
use super::refusals::{NoKey, account_missing, gate_refusal, plan_used_up, refuse, too_many_calls};
use super::wire::{Wire, anthropic_request};
use super::{Shared, request};
use crate::seams::{PaidBy, UserCredential};
use crate::tokens::TokenKind;

pub(super) async fn handle(shared: &Shared, req: Request, wire: Wire) -> Result<Response, Response> {
    let s = &shared.state;
    let started_at = Utc::now();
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
    // The cap on calls in flight comes before any database work, so calls
    // past it cost nothing but this answer (data-model.md, Usage).
    let guard = s
        .in_flight
        .try_start(claims.thread_id, s.calls_per_thread)
        .ok_or_else(too_many_calls)?;
    let grant = s.backend.authorize(&claims).await.map_err(|e| gate_refusal(&e))?;
    s.backend
        .check_budget(&grant)
        .await
        .map_err(|e| gate_refusal(&e))?;

    let declared = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > shared.limits.max_body as u64) {
        return Err(refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            codes::PAYLOAD_TOO_LARGE,
            format!("The request body is over {} MiB.", shared.limits.max_body >> 20),
        ));
    }
    let provider = wire.provider();
    let credential = call_credential(s, &grant, &provider).await?;
    let raw = read_body(body, shared.limits.max_body).await?;

    let rewrite_thinking = s.prices.rejects_disabled_thinking(&grant.model);
    let checked = request::check(
        raw.clone(),
        &request::Rules {
            thread_model: &grant.model,
            allowed_models: wire.allowed_models(&s.config),
            rewrite_thinking,
            effort: grant.effort.as_deref(),
            effort_key: wire.effort_key(),
            plan: credential.paid_by == PaidBy::Plan,
            responses: wire == Wire::OpenAi,
        },
    )
    .map_err(|r| refuse(StatusCode::BAD_REQUEST, r.code, r.message))?;
    // A plan's call may have to be made again on the user's key: the body
    // as a key call sends it, checked now, while the request is at hand.
    let on_key = if credential.paid_by == PaidBy::Plan {
        let key_body = request::check(
            raw.clone(),
            &request::Rules {
                thread_model: &grant.model,
                allowed_models: wire.allowed_models(&s.config),
                rewrite_thinking,
                effort: grant.effort.as_deref(),
                effort_key: wire.effort_key(),
                plan: false,
                responses: wire == Wire::OpenAi,
            },
        )
        .map_err(|r| refuse(StatusCode::BAD_REQUEST, r.code, r.message))?;
        Some(OnKey {
            body: key_body.body,
            rewritten: key_body.rewritten,
            max_tokens: key_body.max_tokens,
        })
    } else {
        None
    };
    if !s.prices.knows(&grant.model) {
        // Without a price the call could not be metered or held to a budget.
        tracing::error!(model = %grant.model, "model proxy: model has no price; add it to PRICING_TABLE_PATH");
        return Err(refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::INTERNAL,
            "The thread's model has no price in the price table.",
        ));
    }

    let turn_id = parts
        .headers
        .get("x-nanode-turn")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v.trim()).ok());

    let meter = Meter::new(CallInfo {
        backend: Arc::clone(&s.backend),
        prices: Arc::clone(&s.prices),
        guard,
        thread_id: grant.thread_id,
        user_id: grant.user_id,
        turn_id,
        model: grant.model.clone(),
        started_at,
        request_bytes: checked.body.len(),
        max_tokens: checked.max_tokens,
        dialect: wire.dialect(),
        paid_by: credential.paid_by,
        plan_stored: (credential.paid_by == PaidBy::Plan)
            .then(|| credential.stored.clone())
            .flatten(),
    });

    // The call runs in its own task, so a client that goes away before the
    // provider answers does not cancel it half sent: the answer is then
    // dropped as it arrives (a stream stops; a JSON answer is read for its
    // usage), and metered either way. It is not made again, on the user's
    // key or otherwise, once the client has gone.
    let client = Client::default();
    let _waiting = client.waiting();
    let outgoing = match wire {
        Wire::Anthropic => Outgoing::Built(anthropic_request(
            s,
            "/v1/messages",
            &parts.headers,
            &credential,
            checked.body,
        )),
        Wire::OpenAi => Outgoing::Responses(checked.body),
    };
    let call = Call {
        idle: shared.limits.idle,
        thread_id: grant.thread_id,
        user_id: grant.user_id,
        rewritten: checked.rewritten,
        wire,
        state: s.clone(),
        credential,
        client,
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let answer = match forward(outgoing, meter, call).await {
            Forwarded::Answer(answer) => answer,
            Forwarded::OffPlan(off) => on_the_key(*off, on_key).await,
        };
        // A client gone drops the answer here.
        let _ = tx.send(answer);
    });
    match rx.await {
        Ok(answer) => answer,
        Err(_) => Err(refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::INTERNAL,
            "The model call failed inside the proxy.",
        )),
    }
}

/// Whether the client still waits for a call's answer.
#[derive(Clone, Default)]
pub(super) struct Client(Arc<AtomicBool>);

impl Client {
    pub(super) fn gone(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Held by the request's own future, which is dropped when the client
    /// goes away; dropped, it marks the client gone.
    pub(super) fn waiting(&self) -> Waiting {
        Waiting(Arc::clone(&self.0))
    }
}

/// See [`Client::waiting`].
pub(super) struct Waiting(Arc<AtomicBool>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// What a plan's call is made again with, on the user's key.
pub(super) struct OnKey {
    /// The body as a key call sends it.
    pub(super) body: Bytes,
    pub(super) rewritten: bool,
    pub(super) max_tokens: Option<i64>,
}

/// A plan's call that cannot go on on the plan, found before anything of
/// the answer went to the sandbox: make the same call again on the user's
/// own key, metered `user_key` (decision 0033). The plan is marked
/// `limited` when it is used up; a plan OpenAI refused is already marked.
/// With no key, or once the client has gone, the call ends with the plan's
/// own answer: [`plan_used_up`], or 403 `model_account_missing`.
pub(super) async fn on_the_key(off: OffPlan, on_key: Option<OnKey>) -> Result<Response, Response> {
    let OffPlan { mut meter, call, why } = off;
    let provider = call.wire.provider();
    let thread_id = call.thread_id;
    let backend = Arc::clone(&call.state.backend);
    meter.forget_plan();
    if let (OffPlanWhy::UsedUp(resets_at), Some(stored)) = (why, &call.credential.stored) {
        backend
            .plan_used_up(call.user_id, &provider, stored, resets_at)
            .await;
    }
    let ended = |key: NoKey| match why {
        OffPlanWhy::UsedUp(resets_at) => plan_used_up(resets_at, key),
        OffPlanWhy::Refused => account_missing(&provider),
    };
    let key = match backend.key_credential(call.user_id, &provider).await {
        Ok(UserCredential::Usable(key)) if key.paid_by == PaidBy::UserKey => key,
        Ok(UserCredential::Refused) => {
            tracing::info!(%thread_id, "model proxy: the plan cannot go on and the user's key is refused");
            return Err(ended(NoKey::Refused));
        }
        Ok(_) => {
            tracing::info!(%thread_id, "model proxy: the plan cannot go on and there is no key to go on with");
            return Err(ended(NoKey::None));
        }
        Err(e) => return Err(gate_refusal(&e)),
    };
    let Some(on_key) = on_key else {
        return Err(ended(NoKey::None));
    };
    if call.client.gone() {
        // Nobody would read the answer, and the key's calls cost the user.
        tracing::info!(%thread_id, "model proxy: the client has gone; the call is not made on the user's key");
        return Err(ended(NoKey::None));
    }
    tracing::info!(%thread_id, "model proxy: the call goes on on the user's key");
    meter.retry(PaidBy::UserKey, on_key.body.len(), on_key.max_tokens);
    let call = Call {
        rewritten: on_key.rewritten,
        credential: key,
        ..call
    };
    match forward(Outgoing::Responses(on_key.body), meter, call).await {
        Forwarded::Answer(answer) => answer,
        // A key's call is never a plan's: not reached.
        Forwarded::OffPlan(_) => Err(ended(NoKey::None)),
    }
}
