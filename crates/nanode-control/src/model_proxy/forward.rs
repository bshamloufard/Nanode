//! Sending a call to the provider and turning its answer into the client's:
//! metered as it passes, and read first where it may mean that the call has
//! to be made again.

use std::time::Duration;

use axum::body::Body;
use axum::response::Response;
use bytes::{Bytes, BytesMut};
use chrono::Utc;
use futures_util::StreamExt as _;
use http::{HeaderMap, StatusCode, header};
use nanode_proto::codes;
use uuid::Uuid;

use super::call::Client;
use super::meter::Meter;
use super::refusals::{account_missing, reasoning_refused, refuse, token_lapsed};
use super::stream::Metered;
use super::usage::BodyKind;
use super::wire::{Wire, openai_request, response_headers};
use super::{ModelProxyState, plan_limit, reasoning};
use crate::http::body::read_start;
use crate::http::idle::IdleTimeout;
use crate::seams::{ModelCredential, PaidBy};

/// The most of an error answer read to tell a refused credential from
/// other errors.
const MAX_ERROR_READ: usize = 64 << 10;

/// What is sent to the provider.
pub(super) enum Outgoing {
    /// A request built once (Anthropic's).
    Built(reqwest::RequestBuilder),
    /// A Responses body, sent on the call's credential, and once more
    /// without its encrypted reasoning if OpenAI refuses that
    /// ([`reasoning`]).
    Responses(Bytes),
}

/// What [`forward`] came to.
pub(super) enum Forwarded {
    /// The answer for the client.
    Answer(Result<Response, Response>),
    /// A plan's call cannot go on on the plan, found before any byte of the
    /// answer went to the client.
    OffPlan(Box<OffPlan>),
}

/// A plan's call that cannot go on on the plan: its meter and call, to go
/// on on the user's key, and why.
pub(super) struct OffPlan {
    pub(super) meter: Meter,
    pub(super) call: Call,
    pub(super) why: OffPlanWhy,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum OffPlanWhy {
    /// The plan is used up until then.
    UsedUp(chrono::DateTime<Utc>),
    /// OpenAI no longer takes the plan (`subscription_sharing_user_not_eligible`).
    Refused,
}

/// What [`send`] came to.
enum Sent {
    Forwarded(Forwarded),
    /// OpenAI refused the encrypted reasoning the call replays, before any
    /// byte of the answer went to the client: send `body` instead.
    Again(Box<Again>),
}

struct Again {
    meter: Meter,
    call: Call,
    /// The call's body without its encrypted reasoning.
    body: Bytes,
}

/// What [`forward`] needs to know about the call.
pub(super) struct Call {
    pub(super) idle: Duration,
    pub(super) thread_id: Uuid,
    pub(super) user_id: Uuid,
    pub(super) rewritten: bool,
    pub(super) wire: Wire,
    pub(super) state: ModelProxyState,
    pub(super) credential: ModelCredential,
    pub(super) client: Client,
}

/// What an error answer says about the user's credential.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// The provider no longer takes it: the account needs connecting again.
    Account,
    /// A plan's access token lapsed or was refused: refresh it at the next
    /// call, and have the harness retry.
    Token,
}

/// Send the call to the provider and turn its answer into the response for
/// the client, metered. An OpenAI call whose replayed reasoning OpenAI
/// refuses is sent once more without it, metered as one call. A plan's
/// call that cannot go on on the plan, found before anything of the answer
/// is sent, comes back as [`Forwarded::OffPlan`].
pub(super) async fn forward(outgoing: Outgoing, meter: Meter, call: Call) -> Forwarded {
    let (upstream, body) = match outgoing {
        Outgoing::Built(upstream) => (upstream, None),
        Outgoing::Responses(body) => (
            openai_request(&call.state, &call.credential, body.clone()),
            Some(body),
        ),
    };
    let again = match send(upstream, meter, call, body.as_deref()).await {
        Sent::Forwarded(forwarded) => return forwarded,
        Sent::Again(again) => again,
    };
    let Again {
        mut meter,
        call,
        body,
    } = *again;
    let thread_id = call.thread_id;
    if call.client.gone() {
        tracing::info!(%thread_id, "model proxy: the client has gone; the call is not sent again");
        return Forwarded::Answer(Err(reasoning_refused()));
    }
    tracing::info!(%thread_id, "model proxy: OpenAI refused the call's earlier reasoning; sending it again without");
    meter.again(body.len());
    let upstream = openai_request(&call.state, &call.credential, body);
    match send(upstream, meter, call, None).await {
        Sent::Forwarded(forwarded) => forwarded,
        // Sent with nothing to take out, so not reached; were it, the
        // refusal stands.
        Sent::Again(_) => Forwarded::Answer(Err(reasoning_refused())),
    }
}

/// One attempt at the call. `resend` is the body of an OpenAI call that
/// may be sent again without its encrypted reasoning.
async fn send(
    upstream: reqwest::RequestBuilder,
    mut meter: Meter,
    call: Call,
    resend: Option<&[u8]>,
) -> Sent {
    let done = |answer| Sent::Forwarded(Forwarded::Answer(answer));
    let (idle, thread_id, rewritten) = (call.idle, call.thread_id, call.rewritten);
    let sent = tokio::time::timeout(idle, upstream.send()).await;
    let resp = match sent {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) => {
            // The error names the provider's URL, which holds no credential.
            tracing::warn!(%thread_id, error = %e, "model proxy: provider unreachable");
            drop(meter);
            return done(Err(refuse(
                StatusCode::BAD_GATEWAY,
                codes::MODEL_ERROR,
                "The model provider could not be reached.",
            )));
        }
        Err(_) => {
            tracing::warn!(%thread_id, "model proxy: provider sent no answer in time");
            drop(meter);
            return done(Err(refuse(
                StatusCode::GATEWAY_TIMEOUT,
                codes::MODEL_ERROR,
                "The model provider did not answer in time.",
            )));
        }
    };

    let status = resp.status();
    let request_id = resp
        .headers()
        .get(call.wire.request_id_header())
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    tracing::info!(
        %thread_id,
        status = status.as_u16(),
        request_id = request_id.as_deref().unwrap_or(""),
        rewritten,
        paid_by = call.credential.paid_by.as_str(),
        "model proxy: provider answered"
    );
    if status.is_redirection() {
        // Redirects are never followed or handed to the sandbox.
        meter.answered(status.as_u16(), request_id, BodyKind::None);
        drop(meter);
        return done(Err(refuse(
            StatusCode::BAD_GATEWAY,
            codes::MODEL_ERROR,
            "The model provider answered with a redirect.",
        )));
    }

    let kind = if !status.is_success() {
        BodyKind::None
    } else if resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.trim_start()
                .to_ascii_lowercase()
                .starts_with("text/event-stream")
        })
    {
        BodyKind::Sse
    } else {
        BodyKind::Json
    };
    meter.answered(status.as_u16(), request_id, kind);

    let headers = response_headers(resp.headers());
    let upstream_headers = resp.headers().clone();
    let plan = call.credential.paid_by == PaidBy::Plan;
    let off_plan =
        |meter, call, why| Sent::Forwarded(Forwarded::OffPlan(Box::new(OffPlan { meter, call, why })));
    if plan && status == StatusCode::TOO_MANY_REQUESTS {
        // Read, to tell the plan's end from a rate limit.
        let body = error_body(resp, idle).await;
        if let Some(resets_at) = plan_limit::from_answer(&upstream_headers, &body, Utc::now()) {
            tracing::info!(%thread_id, %resets_at, "model proxy: the plan is used up");
            return off_plan(meter, call, OffPlanWhy::UsedUp(resets_at));
        }
        drop(meter);
        return done(Ok(passed_on(status, headers, body)));
    }
    if status == StatusCode::BAD_REQUEST
        && let Some(resend) = resend
    {
        // Read, to tell refused reasoning from other errors.
        let body = error_body(resp, idle).await;
        if reasoning::refused_answer(&body)
            && let Some(body) = reasoning::without(resend)
        {
            return Sent::Again(Box::new(Again { meter, call, body }));
        }
        drop(meter);
        return done(Ok(passed_on(status, headers, body)));
    }
    if (status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN)
        && call.credential.stored.is_some()
    {
        // Read, to tell a refused credential from other errors.
        let body = error_body(resp, idle).await;
        let provider = call.wire.provider();
        if let Some(refusal) = credential_refused(status, &call.credential, &body)
            && let Some(stored) = &call.credential.stored
        {
            tracing::info!(%thread_id, status = status.as_u16(), ?refusal, "model proxy: the provider refused the user's credential");
            let backend = &call.state.backend;
            match refusal {
                Refusal::Account => {
                    backend.credential_refused(call.user_id, &provider, stored).await;
                    if plan {
                        // The plan is gone, the user's key may not be.
                        return off_plan(meter, call, OffPlanWhy::Refused);
                    }
                    drop(meter);
                    return done(Err(account_missing(&provider)));
                }
                Refusal::Token => {
                    backend.credential_expired(call.user_id, &provider, stored).await;
                    drop(meter);
                    return done(Err(token_lapsed()));
                }
            }
        }
        drop(meter);
        return done(Ok(passed_on(status, headers, body)));
    }
    let mut stream = IdleTimeout::new(resp.bytes_stream(), idle);
    let (held, cut) = if kind == BodyKind::Sse && (plan || resend.is_some()) {
        // Held back until the first event past the preamble, so a failure
        // before any output (the plan's end, or the replayed reasoning
        // refused) is caught while the call can still go on.
        let peeked = plan_limit::peek(&mut stream).await;
        if let Some(error) = &peeked.failed {
            if plan && plan_limit::used_up(error) {
                let resets_at = plan_limit::reset_of(error, &upstream_headers, Utc::now());
                for chunk in &peeked.held {
                    meter.observe(chunk);
                }
                tracing::info!(%thread_id, %resets_at, "model proxy: the plan is used up");
                return off_plan(meter, call, OffPlanWhy::UsedUp(resets_at));
            }
            if reasoning::refused(error)
                && let Some(body) = resend.and_then(reasoning::without)
            {
                return Sent::Again(Box::new(Again { meter, call, body }));
            }
        }
        (peeked.held, peeked.cut)
    } else {
        (Vec::new(), None)
    };
    let body = if held.is_empty() && cut.is_none() {
        Metered::new(stream, meter)
    } else {
        // What was held, then the read error that cut it if one did (so
        // the client sees the body cut short, not ended), then the rest.
        let chunks = futures_util::stream::iter(held.into_iter().map(Ok).chain(cut.map(Err))).chain(stream);
        Metered::new(IdleTimeout::new(chunks, idle), meter)
    };
    let mut out = Response::new(Body::from_stream(body));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    done(Ok(out))
}

/// Whether an error answer refuses the user's credential: a 401 to an API
/// key of theirs, or a plan's `subscription_sharing_user_not_eligible`
/// (403), ends the account; a 401 to a plan's access token only ends that
/// token, since a refresh may well fix it. Other 403s, such as an admission
/// refusal, are passed on.
fn credential_refused(status: StatusCode, credential: &ModelCredential, body: &[u8]) -> Option<Refusal> {
    credential.stored.as_ref()?;
    let plan = credential.paid_by == PaidBy::Plan;
    if status == StatusCode::UNAUTHORIZED {
        return Some(if plan { Refusal::Token } else { Refusal::Account });
    }
    (status == StatusCode::FORBIDDEN
        && plan
        && String::from_utf8_lossy(body).contains("subscription_sharing_user_not_eligible"))
    .then_some(Refusal::Account)
}

/// An error answer's body, up to [`MAX_ERROR_READ`] bytes.
pub(super) async fn error_body(resp: reqwest::Response, idle: Duration) -> Bytes {
    let mut read = BytesMut::new();
    let reading = read_start(resp.bytes_stream(), MAX_ERROR_READ, &mut read);
    let _ = tokio::time::timeout(idle, reading).await;
    read.freeze()
}

/// An answer read whole, passed on as the provider gave it.
fn passed_on(status: StatusCode, headers: HeaderMap, body: Bytes) -> Response {
    let mut out = Response::new(Body::from(body));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    out
}
