//! The git smart-HTTP proxy: `/v1/git/github/{owner}/{repo}.git/…`.
//! Placeholder holding the signatures the rest of the control plane calls;
//! `docs/specs/p1-proxies.md` fills it in.

use std::sync::Arc;

use axum::Router;

use crate::config::Config;
use crate::seams::{GitHubApi, ProxyBackend};
use crate::tokens::TokenSigner;

/// Everything the git proxy needs.
#[derive(Clone)]
pub struct GitProxyState {
    /// Settings (GitHub's git URL).
    pub config: Arc<Config>,
    /// Verifies git tokens.
    pub signer: TokenSigner,
    /// The database side: authorisation and push approvals.
    pub backend: Arc<dyn ProxyBackend>,
    /// Installation tokens and the default branch.
    pub github: Arc<dyn GitHubApi>,
    /// The client used for GitHub. Must not follow redirects.
    pub http: reqwest::Client,
}

/// The proxy's routes, to be merged into the service's router. Paths are
/// absolute (`/v1/git/github/…`).
pub fn router(_state: GitProxyState) -> Router {
    Router::new()
}
