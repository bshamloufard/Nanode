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
//! The Anthropic route runs on the user's own API key; a Claude plan's
//! calls go from the machine to Anthropic and never come here.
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
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;

use crate::config::Config;
use crate::pricing::PriceTable;
use crate::seams::ProxyBackend;
use crate::tokens::TokenSigner;

mod call;
mod count;
mod forward;
mod gate;
mod in_flight;
mod meter;
mod plan_limit;
mod reasoning;
mod refusals;
mod request;
mod stream;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod usage;
mod wire;

pub use in_flight::{InFlight, InFlightGuard};
use wire::Wire;

/// The Anthropic route.
pub const PATH: &str = "/v1/proxy/anthropic/v1/messages";
/// Anthropic's token counting.
pub const COUNT_TOKENS_PATH: &str = "/v1/proxy/anthropic/v1/messages/count_tokens";

/// `count_tokens` calls a thread may make a minute.
pub const COUNT_TOKENS_PER_MINUTE: usize = 120;

/// The OpenAI route.
pub const OPENAI_PATH: &str = "/v1/proxy/openai/v1/responses";

/// Largest request body accepted.
pub const MAX_BODY_BYTES: usize = 32 << 20;

/// How long the provider may send nothing before the call is cut.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(600);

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

async fn messages(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    match call::handle(&shared, req, Wire::Anthropic).await {
        Ok(r) | Err(r) => r,
    }
}

async fn responses(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    match call::handle(&shared, req, Wire::OpenAi).await {
        Ok(r) | Err(r) => r,
    }
}

async fn count_tokens(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    match count::handle_count(&shared, req).await {
        Ok(r) | Err(r) => r,
    }
}
