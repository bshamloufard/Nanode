//! The model proxy: `POST /v1/proxy/anthropic/v1/messages` (with or
//! without a query string, which is not forwarded), `POST
//! /v1/proxy/anthropic/v1/messages/count_tokens` and `POST
//! /v1/proxy/openai/v1/responses`.
//!
//! The sandbox's forwarder calls these with a proxy token. The proxy checks
//! the token, the thread and the budget, checks the body's model, adds the
//! user's credential for the provider (their ChatGPT plan's access token
//! while the plan is usable, else their own key; decisions 0031 and 0033:
//! the operator holds no model key), forwards to the provider, streams the
//! answer back as it arrives and writes one usage-ledger row per call,
//! however the call ends (`docs/specs/p1-proxies.md`,
//! `docs/contracts/daemon-protocol.md`).
//!
//! When OpenAI answers a plan call that the plan is used up, before any of
//! the answer has gone to the sandbox (a 429, or a `response.failed` or
//! `error` event before any output, [`plan_limit`]), the plan is marked
//! `limited` and the same call is made again on the user's OpenAI key,
//! metered `user_key`; with no key the call is answered with the final
//! usage-limit refusal ([`plan_used_up`]), which the harness does not
//! retry. A plan OpenAI refuses (`subscription_sharing_user_not_eligible`)
//! is marked `needs_sign_in` and the call goes on on the key the same way.
//! Neither happens once the client has gone.
//!
//! When OpenAI refuses the encrypted reasoning a call sends back, made
//! under the other of the user's two OpenAI accounts, the call is sent once
//! more without it ([`reasoning`]), metered once.
//!
//! What crosses the boundary, and nothing else:
//!
//! - upstream, Anthropic: the body (changed only by decision 0010's thinking
//!   step and the thread's effort), `anthropic-version`, the
//!   `anthropic-beta` values on `ANTHROPIC_ALLOWED_BETAS`, the credential as
//!   `x-api-key`, `content-type`.
//! - upstream, OpenAI: the body (changed only by the thread's effort and,
//!   on a ChatGPT plan, the plan's rules), the credential as a bearer token,
//!   `content-type`.
//! - No other client header, and not the query string.
//! - back: the provider's status, body and headers, less hop-by-hop headers,
//!   cookies and the headers that name the account.
//!
//! A Claude Code thread (decision 0032) runs here only on the user's own
//! Anthropic API key: Anthropic's terms forbid the operator to pay for a
//! user's Claude Code usage, and there is no server key. Its `anthropic-beta`
//! values are held to [`CLAUDE_CODE_BETAS`] instead of
//! `ANTHROPIC_ALLOWED_BETAS`. Its plan's calls never come here.
//!
//! `count_tokens` is checked as a call is (token, thread, credential,
//! model) but costs nothing, so it is neither metered nor held to a budget
//! or the cap on calls in flight; a thread may make
//! [`COUNT_TOKENS_PER_MINUTE`] of them a minute.
//!
//! With no usable credential the call is refused with 403
//! `model_account_missing` (or, while a plan is used up and there is no key,
//! the usage-limit refusal). When the provider refuses a user's credential
//! (401, or a plan's `subscription_sharing_user_not_eligible`), the account
//! is marked `needs_sign_in` and the call answers the same 403 (a plan's
//! call goes on on the user's key first, when there is one).
//!
//! A thread may have `calls_per_thread` calls in flight; more are refused
//! with 429 `rate_limited` before any database work. A call the client
//! leaves is still metered (`model_proxy/stream.rs`).
//!
//! The route has no total deadline (an answer may stream for a long time),
//! only an idle-read deadline, so it must not sit under a request-timeout
//! layer, nor under a body-size layer (it has its own 32 MiB limit).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use bytes::{Bytes, BytesMut};
use chrono::Utc;
use futures_util::StreamExt as _;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use nanode_proto::daemon::ModelProxyError;
use nanode_proto::{Harness, ModelProvider, codes};
use uuid::Uuid;

use crate::config::Config;
use crate::pricing::PriceTable;
use crate::seams::{GateError, InFlight, ModelCredential, PaidBy, ProxyBackend, ThreadGrant, UserCredential};
use crate::tokens::{TokenKind, TokenSigner};

mod meter;
mod plan_limit;
mod reasoning;
mod request;
pub(crate) mod stream;

#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;

use meter::{BodyKind, CallInfo, Dialect, Meter};
use stream::{IdleTimeout, Metered};

/// The Anthropic route.
pub const PATH: &str = "/v1/proxy/anthropic/v1/messages";
/// Anthropic's token counting.
pub const COUNT_TOKENS_PATH: &str = "/v1/proxy/anthropic/v1/messages/count_tokens";

/// `count_tokens` calls a thread may make a minute.
pub const COUNT_TOKENS_PER_MINUTE: usize = 120;

/// The `anthropic-beta` values a Claude Code thread's calls may carry
/// (Claude Code 2.1.346, run with `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS=1`
/// and an API key). Each only changes how Anthropic handles the request,
/// and what it costs is in the answer's `usage`, which the meter reads:
///
/// - `interleaved-thinking-2025-05-14`: thinking between tool calls.
/// - `context-1m-2025-08-07`: the long context window; its higher prices
///   are in the price table's long-context tiers.
/// - `effort-2025-11-24`: `output_config.effort`.
/// - `extended-cache-ttl-2025-04-11`: one-hour cache writes, metered from
///   `cache_creation.ephemeral_1h_input_tokens`.
/// - `context-management-2025-06-27`: clearing old tool results.
/// - `redact-thinking-2026-02-12`: thinking sent back redacted.
/// - `output-300k-2026-03-24`: a higher `max_tokens` cap.
/// - `structured-outputs-2025-12-15`: `output_config.format`.
/// - `token-counting-2024-11-01`: `count_tokens`.
///
/// Dropped, among others: `oauth-2025-04-20` (a plan's sign-in; a plan's
/// calls never come here); the server-side classifier review
/// (`dangerous-tool-use-…`, `auto-mode-classifier-…`,
/// `evaluate-safeguards-…`), the advisor tool (`advisor-tool-…`),
/// `server-side-fallback-…` and `fallback-credit-…`, `web-search-…`,
/// `mcp-servers-…`, `files-api-…`, `tool-search-tool-…`, `fast-mode-…`
/// (priced apart) and `task-budgets-…`: each runs a model or a tool on
/// Anthropic's side, another model than the thread's, or a price the meter
/// does not know. Claude Code retries without a value the provider refuses
/// for want of its header.
pub const CLAUDE_CODE_BETAS: &[&str] = &[
    "interleaved-thinking-2025-05-14",
    "context-1m-2025-08-07",
    "effort-2025-11-24",
    "extended-cache-ttl-2025-04-11",
    "context-management-2025-06-27",
    "redact-thinking-2026-02-12",
    "output-300k-2026-03-24",
    "structured-outputs-2025-12-15",
    "token-counting-2024-11-01",
];
/// The OpenAI route.
pub const OPENAI_PATH: &str = "/v1/proxy/openai/v1/responses";

/// The most of an error answer read to tell a refused credential from
/// other errors.
const MAX_ERROR_READ: usize = 64 << 10;

/// Which provider's API a route speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    Anthropic,
    OpenAi,
}

impl Wire {
    fn provider(self) -> ModelProvider {
        match self {
            Wire::Anthropic => ModelProvider::Anthropic,
            Wire::OpenAi => ModelProvider::Openai,
        }
    }

    fn allowed_models(self, config: &Config) -> &[String] {
        match self {
            Wire::Anthropic => &config.anthropic.allowed_models,
            Wire::OpenAi => &config.openai.allowed_models,
        }
    }

    fn effort_key(self) -> &'static str {
        match self {
            Wire::Anthropic => "output_config",
            Wire::OpenAi => "reasoning",
        }
    }

    fn dialect(self) -> Dialect {
        match self {
            Wire::Anthropic => Dialect::Anthropic,
            Wire::OpenAi => Dialect::OpenAi,
        }
    }

    /// The header the provider names its request id in.
    fn request_id_header(self) -> &'static str {
        match self {
            Wire::Anthropic => "request-id",
            Wire::OpenAi => "x-request-id",
        }
    }
}

/// Largest request body accepted.
pub const MAX_BODY_BYTES: usize = 32 << 20;

/// How long the provider may send nothing before the call is cut.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(600);

/// How long a connection to the provider may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Everything the model proxy needs.
#[derive(Clone)]
pub struct ModelProxyState {
    /// Settings (the providers' URLs, allowed models).
    pub config: Arc<Config>,
    /// Verifies proxy tokens.
    pub signer: TokenSigner,
    /// The database side: authorisation, budgets, the usage ledger.
    pub backend: Arc<dyn ProxyBackend>,
    /// Calls in flight per thread, shared with the daemon gateway.
    pub in_flight: InFlight,
    /// Prices and per-model flags.
    pub prices: Arc<PriceTable>,
    /// The client used for the provider. Must not follow redirects.
    pub http: reqwest::Client,
    /// Calls one thread may have in flight; more are refused with 429
    /// (`Tunables::model_calls_per_thread`).
    pub calls_per_thread: usize,
}

/// The HTTP client the proxies and the GitHub client should be given: no
/// redirects followed, a 10-second connect deadline, no total deadline.
pub fn upstream_http_client() -> reqwest::Result<reqwest::Client> {
    upstream_http_client_builder().build()
}

/// The builder behind [`upstream_http_client`], for callers that add to it
/// (tests turn off the system proxy).
pub fn upstream_http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent("nanode-control")
}

/// The proxy's routes, to be merged into the service's router. Paths are
/// absolute (`/v1/proxy/anthropic/v1/messages`).
pub fn router(state: ModelProxyState) -> Router {
    router_with(state, Limits::default())
}

/// Limits that tests shrink.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub max_body: usize,
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_body: MAX_BODY_BYTES,
            idle: IDLE_TIMEOUT,
        }
    }
}

struct Shared {
    state: ModelProxyState,
    limits: Limits,
    /// Each thread's `count_tokens` calls of the last minute.
    counts: crate::rate::PerMinute,
}

pub(crate) fn router_with(state: ModelProxyState, limits: Limits) -> Router {
    Router::new()
        .route(PATH, post(messages))
        .route(COUNT_TOKENS_PATH, post(count_tokens))
        .route(OPENAI_PATH, post(responses))
        .with_state(Arc::new(Shared {
            state,
            limits,
            counts: crate::rate::PerMinute::default(),
        }))
}

/// An error the proxy answers itself, in the provider's envelope.
fn refuse(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    let body = ModelProxyError::new(status.as_u16(), code, message);
    let json = serde_json::to_vec(&body).unwrap_or_default();
    (status, [(header::CONTENT_TYPE, "application/json")], json).into_response()
}

fn gate_refusal(e: &GateError) -> Response {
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

/// The proxy token: `Authorization: Bearer` when present, else `x-api-key`.
/// A present but unusable `Authorization` is not passed over for
/// `x-api-key`.
fn presented_token(headers: &HeaderMap) -> Option<&str> {
    if let Some(auth) = headers.get(header::AUTHORIZATION) {
        let auth = auth.to_str().ok()?;
        let (scheme, token) = auth.split_once(' ')?;
        return scheme.eq_ignore_ascii_case("bearer").then(|| token.trim());
    }
    headers.get("x-api-key")?.to_str().ok().map(str::trim)
}

async fn read_body(body: Body, limit: usize) -> Result<Bytes, Response> {
    let too_large = || {
        refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            codes::PAYLOAD_TOO_LARGE,
            format!("The request body is over {} MiB.", limit >> 20),
        )
    };
    let mut stream = body.into_data_stream();
    let mut buf = BytesMut::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| {
            refuse(
                StatusCode::BAD_REQUEST,
                codes::INVALID_REQUEST,
                "The request body could not be read.",
            )
        })?;
        if buf.len() + chunk.len() > limit {
            return Err(too_large());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf.freeze())
}

async fn messages(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    match handle(&shared, req, Wire::Anthropic).await {
        Ok(r) | Err(r) => r,
    }
}

async fn responses(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    match handle(&shared, req, Wire::OpenAi).await {
        Ok(r) | Err(r) => r,
    }
}

async fn count_tokens(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    match handle_count(&shared, req).await {
        Ok(r) | Err(r) => r,
    }
}

/// The most of a `count_tokens` answer read.
const MAX_COUNT_ANSWER: usize = 64 << 10;

/// `count_tokens`: checked as a call is, forwarded on the same credential,
/// answered whole. Anthropic charges nothing for it, so it is not metered,
/// not held to a budget and not counted against the calls in flight.
async fn handle_count(shared: &Shared, req: Request) -> Result<Response, Response> {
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
        &grant.harness,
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

/// The credential a call of `grant`'s thread runs on, or the refusal to
/// answer: the user's plan or key (decision 0033); for a Claude Code
/// thread the user's own API key alone (decision 0032, rule 4).
async fn call_credential(
    s: &ModelProxyState,
    grant: &ThreadGrant,
    provider: &ModelProvider,
) -> Result<ModelCredential, Response> {
    let credential = match s
        .backend
        .model_credential(grant.user_id, provider)
        .await
        .map_err(|e| gate_refusal(&e))?
    {
        UserCredential::Usable(c) => c,
        UserCredential::Limited { resets_at } => {
            // Rare, so the second look is cheap: say why the key is no help.
            let key = match s.backend.key_credential(grant.user_id, provider).await {
                Ok(UserCredential::Refused) => NoKey::Refused,
                _ => NoKey::None,
            };
            return Err(plan_used_up(resets_at, key));
        }
        UserCredential::None | UserCredential::Refused => return Err(account_missing(provider)),
    };
    // Anything but Pi is held to the user's own key: a harness this build
    // does not know fails closed.
    if grant.harness != Harness::Pi && credential.paid_by != PaidBy::UserKey {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            codes::MODEL_ACCOUNT_MISSING,
            "Claude Code runs here only on your own Anthropic API key; connect one in Settings.",
        ));
    }
    Ok(credential)
}

/// Why a used-up plan's call has no key to go on with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoKey {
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
fn plan_used_up(resets_at: chrono::DateTime<Utc>, key: NoKey) -> Response {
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
fn account_missing(provider: &ModelProvider) -> Response {
    refuse(
        StatusCode::FORBIDDEN,
        codes::MODEL_ACCOUNT_MISSING,
        format!(
            "Neither a plan nor an API key of yours is connected for {}, or the provider stopped accepting it; connect one in Settings.",
            provider.as_str()
        ),
    )
}

async fn handle(shared: &Shared, req: Request, wire: Wire) -> Result<Response, Response> {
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
            &grant.harness,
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

/// 429 `rate_limited`: the thread is at its cap of calls in flight. The
/// provider answers its own rate limits with the same status, which the
/// harness retries after a pause.
fn too_many_calls() -> Response {
    let mut r = refuse(
        StatusCode::TOO_MANY_REQUESTS,
        codes::RATE_LIMITED,
        "This thread has too many model calls in flight; retry when one ends.",
    );
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    r
}

/// Whether the client still waits for a call's answer.
#[derive(Clone, Default)]
struct Client(Arc<AtomicBool>);

impl Client {
    fn gone(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Held by the request's own future, which is dropped when the client
    /// goes away; dropped, it marks the client gone.
    fn waiting(&self) -> Waiting {
        Waiting(Arc::clone(&self.0))
    }
}

/// See [`Client::waiting`].
struct Waiting(Arc<AtomicBool>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// What a plan's call is made again with, on the user's key.
struct OnKey {
    /// The body as a key call sends it.
    body: Bytes,
    rewritten: bool,
    max_tokens: Option<i64>,
}

/// A plan's call that cannot go on on the plan, found before anything of
/// the answer went to the sandbox: make the same call again on the user's
/// own key, metered `user_key` (decision 0033). The plan is marked
/// `limited` when it is used up; a plan OpenAI refused is already marked.
/// With no key, or once the client has gone, the call ends with the plan's
/// own answer: [`plan_used_up`], or 403 `model_account_missing`.
async fn on_the_key(off: OffPlan, on_key: Option<OnKey>) -> Result<Response, Response> {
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

/// What is sent to the provider.
enum Outgoing {
    /// A request built once (Anthropic's).
    Built(reqwest::RequestBuilder),
    /// A Responses body, sent on the call's credential, and once more
    /// without its encrypted reasoning if OpenAI refuses that
    /// ([`reasoning`]).
    Responses(Bytes),
}

/// What [`forward`] came to.
enum Forwarded {
    /// The answer for the client.
    Answer(Result<Response, Response>),
    /// A plan's call cannot go on on the plan, found before any byte of the
    /// answer went to the client.
    OffPlan(Box<OffPlan>),
}

/// A plan's call that cannot go on on the plan: its meter and call, to go
/// on on the user's key, and why.
struct OffPlan {
    meter: Meter,
    call: Call,
    why: OffPlanWhy,
}

#[derive(Debug, Clone, Copy)]
enum OffPlanWhy {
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
struct Call {
    idle: Duration,
    thread_id: Uuid,
    user_id: Uuid,
    rewritten: bool,
    wire: Wire,
    state: ModelProxyState,
    credential: ModelCredential,
    client: Client,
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

/// 503 `unavailable` with a second's `Retry-After`: the plan's access
/// token is refreshed at the retry.
fn token_lapsed() -> Response {
    let mut r = refuse(
        StatusCode::SERVICE_UNAVAILABLE,
        codes::UNAVAILABLE,
        "The ChatGPT sign-in's access token lapsed; retry and it is refreshed.",
    );
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    r
}

/// An error answer's body, up to [`MAX_ERROR_READ`] bytes.
async fn error_body(resp: reqwest::Response, idle: Duration) -> Bytes {
    let mut stream = resp.bytes_stream();
    let mut buf = BytesMut::new();
    let read = async {
        while let Some(Ok(chunk)) = stream.next().await {
            let room = MAX_ERROR_READ.saturating_sub(buf.len());
            buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
            if buf.len() >= MAX_ERROR_READ {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(idle, read).await;
    buf.freeze()
}

/// An answer read whole, passed on as the provider gave it.
fn passed_on(status: StatusCode, headers: HeaderMap, body: Bytes) -> Response {
    let mut out = Response::new(Body::from(body));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    out
}

/// Send the call to the provider and turn its answer into the response for
/// the client, metered. An OpenAI call whose replayed reasoning OpenAI
/// refuses is sent once more without it, metered as one call. A plan's
/// call that cannot go on on the plan, found before anything of the answer
/// is sent, comes back as [`Forwarded::OffPlan`].
async fn forward(outgoing: Outgoing, meter: Meter, call: Call) -> Forwarded {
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

/// 502 `model_error`: OpenAI refused the call's replayed reasoning.
fn reasoning_refused() -> Response {
    refuse(
        StatusCode::BAD_GATEWAY,
        codes::MODEL_ERROR,
        "OpenAI refused the earlier reasoning the call sent back.",
    )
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

fn anthropic_request(
    s: &ModelProxyState,
    path: &str,
    client: &HeaderMap,
    harness: &Harness,
    credential: &ModelCredential,
    body: Bytes,
) -> reqwest::RequestBuilder {
    let url = format!(
        "{}{path}",
        s.config.anthropic.base_url.as_str().trim_end_matches('/')
    );
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let version = client
        .get("anthropic-version")
        .cloned()
        .or_else(|| HeaderValue::from_str(&s.config.anthropic.version_default).ok());
    if let Some(v) = version {
        headers.insert(HeaderName::from_static("anthropic-version"), v);
    }
    let betas = match harness {
        Harness::ClaudeCode => allowed_betas(client, CLAUDE_CODE_BETAS),
        _ => allowed_betas(client, &s.config.anthropic.allowed_betas),
    };
    if let Some(betas) = betas {
        headers.insert(HeaderName::from_static("anthropic-beta"), betas);
    }
    if let Ok(mut key) = HeaderValue::from_str(credential.secret.expose()) {
        key.set_sensitive(true);
        headers.insert(HeaderName::from_static("x-api-key"), key);
    }
    s.http.post(url).headers(headers).body(body)
}

fn openai_request(s: &ModelProxyState, credential: &ModelCredential, body: Bytes) -> reqwest::RequestBuilder {
    let url = format!(
        "{}/responses",
        s.config.openai.base_url.as_str().trim_end_matches('/')
    );
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(mut auth) = HeaderValue::from_str(&format!("Bearer {}", credential.secret.expose())) {
        auth.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, auth);
    }
    s.http.post(url).headers(headers).body(body)
}

/// The client's `anthropic-beta` values that are on the allowlist, in the
/// order sent, as one comma-separated header. Others are dropped, not
/// refused: a beta can turn on server-side features whose cost the meter
/// does not see.
fn allowed_betas<S: AsRef<str>>(client: &HeaderMap, allowed: &[S]) -> Option<HeaderValue> {
    let mut kept: Vec<&str> = Vec::new();
    for value in client.get_all("anthropic-beta") {
        let Ok(value) = value.to_str() else { continue };
        for beta in value.split(',').map(str::trim) {
            if allowed.iter().any(|a| a.as_ref() == beta) && !kept.contains(&beta) {
                kept.push(beta);
            }
        }
    }
    if kept.is_empty() {
        return None;
    }
    HeaderValue::from_str(&kept.join(",")).ok()
}

/// The provider's headers, less what must not reach the sandbox or does not
/// survive re-framing.
fn response_headers(upstream: &HeaderMap) -> HeaderMap {
    // Headers the `connection` header names are hop-by-hop too.
    let named_by_connection: Vec<String> = upstream
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .collect();
    let mut out = HeaderMap::new();
    for (name, value) in upstream {
        let n = name.as_str();
        let dropped = matches!(
            n,
            "connection"
                | "keep-alive"
                | "proxy-connection"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "content-length"
                | "set-cookie"
        ) || n.starts_with("anthropic-organization")
            || n.starts_with("anthropic-workspace")
            || n.starts_with("openai-organization")
            || n.starts_with("openai-project")
            || n.starts_with("x-nanode-")
            || named_by_connection.iter().any(|c| c == n);
        if !dropped {
            out.append(name.clone(), value.clone());
        }
    }
    out
}

#[cfg(test)]
mod beta_tests {
    use super::*;

    #[test]
    fn only_allowed_betas_pass() {
        let allowed = ["a-1".to_owned(), "b-2".to_owned()];
        let mut h = HeaderMap::new();
        assert_eq!(allowed_betas(&h, &allowed), None);
        h.append("anthropic-beta", HeaderValue::from_static("x-9"));
        assert_eq!(allowed_betas(&h, &allowed), None);
        h.append("anthropic-beta", HeaderValue::from_static("b-2 , x-8,a-1"));
        h.append("anthropic-beta", HeaderValue::from_static("a-1"));
        assert_eq!(allowed_betas(&h, &allowed).unwrap(), "b-2,a-1");
        assert_eq!(allowed_betas::<&str>(&h, &[]), None);
    }

    #[test]
    fn a_claude_code_thread_keeps_only_betas_that_change_request_handling() {
        let mut h = HeaderMap::new();
        h.append(
            "anthropic-beta",
            HeaderValue::from_static(
                "oauth-2025-04-20,interleaved-thinking-2025-05-14,dangerous-tool-use-2026-09-03,\
                 context-1m-2025-08-07,advisor-tool-2026-03-01,fast-mode-2026-02-01,effort-2025-11-24,\
                 server-side-fallback-2026-07-01,web-search-2025-03-05",
            ),
        );
        assert_eq!(
            allowed_betas(&h, CLAUDE_CODE_BETAS).unwrap(),
            "interleaved-thinking-2025-05-14,context-1m-2025-08-07,effort-2025-11-24"
        );
    }
}
