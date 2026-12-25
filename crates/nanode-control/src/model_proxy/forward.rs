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
use super::meter::CallMeter;
use super::refusals::{account_missing, reasoning_refused, redirected, refuse, token_lapsed, unreachable};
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
    pub(super) meter: CallMeter,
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

impl Sent {
    fn answer(answer: Result<Response, Response>) -> Self {
        Self::Forwarded(Forwarded::Answer(answer))
    }

    fn off_plan(meter: CallMeter, call: Call, why: OffPlanWhy) -> Self {
        Self::Forwarded(Forwarded::OffPlan(Box::new(OffPlan { meter, call, why })))
    }
}

struct Again {
    meter: CallMeter,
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

impl Call {
    fn on_plan(&self) -> bool {
        self.credential.paid_by == PaidBy::Plan
    }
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
pub(super) async fn forward(outgoing: Outgoing, meter: CallMeter, call: Call) -> Forwarded {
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
    mut meter: CallMeter,
    call: Call,
    resend: Option<&[u8]>,
) -> Sent {
    let resp = match reach(upstream, &call).await {
        Ok(resp) => resp,
        Err(refusal) => return Sent::answer(Err(refusal)),
    };
    let status = resp.status();
    let request_id = resp
        .headers()
        .get(call.wire.request_id_header())
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    tracing::info!(
        thread_id = %call.thread_id,
        status = status.as_u16(),
        request_id = request_id.as_deref().unwrap_or(""),
        rewritten = call.rewritten,
        paid_by = call.credential.paid_by.as_str(),
        "model proxy: provider answered"
    );
    if status.is_redirection() {
        meter.answered(status.as_u16(), request_id, BodyKind::None);
        return Sent::answer(Err(redirected()));
    }
    let kind = body_kind(&resp);
    meter.answered(status.as_u16(), request_id, kind);
    let may_be_ours = match status {
        // The plan's end, or a rate limit.
        StatusCode::TOO_MANY_REQUESTS => call.on_plan(),
        // Refused reasoning, or another error in the call.
        StatusCode::BAD_REQUEST => resend.is_some(),
        // A refused credential, or something else that is not allowed.
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => call.credential.stored.is_some(),
        _ => false,
    };
    if may_be_ours {
        read_error(resp, meter, call, resend).await
    } else {
        stream_answer(resp, kind, meter, call, resend).await
    }
}

/// The provider's answer as far as its headers, or the refusal to give when
/// none comes.
async fn reach(upstream: reqwest::RequestBuilder, call: &Call) -> Result<reqwest::Response, Response> {
    let thread_id = call.thread_id;
    match tokio::time::timeout(call.idle, upstream.send()).await {
        Ok(Ok(resp)) => Ok(resp),
        Ok(Err(e)) => {
            // The error names the provider's URL, which holds no credential.
            tracing::warn!(%thread_id, error = %e, "model proxy: provider unreachable");
            Err(unreachable())
        }
        Err(_) => {
            tracing::warn!(%thread_id, "model proxy: provider sent no answer in time");
            Err(refuse(
                StatusCode::GATEWAY_TIMEOUT,
                codes::MODEL_ERROR,
                "The model provider did not answer in time.",
            ))
        }
    }
}

/// How an answer carries usage, from its status and content type.
fn body_kind(resp: &reqwest::Response) -> BodyKind {
    if !resp.status().is_success() {
        return BodyKind::None;
    }
    let streams = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.trim_start()
                .to_ascii_lowercase()
                .starts_with("text/event-stream")
        });
    if streams { BodyKind::Sse } else { BodyKind::Json }
}

/// An error answer that may mean the plan's end, refused reasoning or a
/// refused credential: read, to tell those from one that is passed on.
async fn read_error(resp: reqwest::Response, meter: CallMeter, call: Call, resend: Option<&[u8]>) -> Sent {
    let thread_id = call.thread_id;
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = error_body(resp, call.idle).await;
    if status == StatusCode::TOO_MANY_REQUESTS {
        if let Some(resets_at) = plan_limit::from_answer(&headers, &body, Utc::now()) {
            tracing::info!(%thread_id, %resets_at, "model proxy: the plan is used up");
            return Sent::off_plan(meter, call, OffPlanWhy::UsedUp(resets_at));
        }
    } else if status == StatusCode::BAD_REQUEST {
        if reasoning::refused_answer(&body)
            && let Some(body) = resend.and_then(reasoning::without)
        {
            return Sent::Again(Box::new(Again { meter, call, body }));
        }
    } else if let Some(refusal) = credential_refused(status, &call.credential, &body)
        && let Some(stored) = &call.credential.stored
    {
        tracing::info!(%thread_id, status = status.as_u16(), ?refusal, "model proxy: the provider refused the user's credential");
        let backend = &call.state.backend;
        let provider = call.wire.provider();
        return match refusal {
            Refusal::Account => {
                backend.credential_refused(call.user_id, &provider, stored).await;
                if call.on_plan() {
                    // The plan is gone, the user's key may not be.
                    Sent::off_plan(meter, call, OffPlanWhy::Refused)
                } else {
                    Sent::answer(Err(account_missing(&provider)))
                }
            }
            Refusal::Token => {
                backend.credential_expired(call.user_id, &provider, stored).await;
                Sent::answer(Err(token_lapsed()))
            }
        };
    }
    Sent::answer(Ok(passed_on(status, response_headers(&headers), body)))
}

/// The answer passed on as it comes, metered.
async fn stream_answer(
    resp: reqwest::Response,
    kind: BodyKind,
    mut meter: CallMeter,
    call: Call,
    resend: Option<&[u8]>,
) -> Sent {
    let (idle, thread_id) = (call.idle, call.thread_id);
    let status = resp.status();
    let headers = resp.headers().clone();
    let mut stream = IdleTimeout::new(resp.bytes_stream(), idle);
    let (held, cut) = if kind == BodyKind::Sse && (call.on_plan() || resend.is_some()) {
        // Held back until the first event past the preamble, so a failure
        // before any output (the plan's end, or the replayed reasoning
        // refused) is caught while the call can still go on.
        let peeked = plan_limit::peek(&mut stream).await;
        if let Some(error) = &peeked.failed {
            if call.on_plan() && plan_limit::used_up(error) {
                let resets_at = plan_limit::reset_of(error, &headers, Utc::now());
                for chunk in &peeked.held {
                    meter.observe(chunk);
                }
                tracing::info!(%thread_id, %resets_at, "model proxy: the plan is used up");
                return Sent::off_plan(meter, call, OffPlanWhy::UsedUp(resets_at));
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
    *out.headers_mut() = response_headers(&headers);
    Sent::answer(Ok(out))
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
pub(super) fn passed_on(status: StatusCode, headers: HeaderMap, body: Bytes) -> Response {
    let mut out = Response::new(Body::from(body));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    out
}
