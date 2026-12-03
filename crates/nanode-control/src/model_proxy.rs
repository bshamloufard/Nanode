//! The model proxy: `POST /v1/proxy/anthropic/v1/messages`. Placeholder
//! holding the signatures the rest of the control plane calls;
//! `docs/specs/p1-proxies.md` fills it in.

use std::sync::Arc;

use axum::Router;

use crate::config::Config;
use crate::pricing::PriceTable;
use crate::seams::{InFlight, ProxyBackend};
use crate::tokens::TokenSigner;

/// Everything the model proxy needs.
#[derive(Clone)]
pub struct ModelProxyState {
    /// Settings (the model key, the provider's URL, allowed models).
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
}

/// The proxy's routes, to be merged into the service's router. Paths are
/// absolute (`/v1/proxy/anthropic/v1/messages`).
pub fn router(_state: ModelProxyState) -> Router {
    Router::new()
}
