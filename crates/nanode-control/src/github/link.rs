//! The GitHub routes of the client API and the linking pages
//! (client-protocol.md, the three GitHub routes and Linking GitHub;
//! decision 0019, rules 1, 2 and 4).
//!
//! - `GET /v1/github/install-url` makes a `state` and answers the install
//!   and authorise URLs carrying it.
//! - `GET /v1/github/callback` (browser) uses up the `state`, reads as the
//!   GitHub user (`oauth`) and answers the link code page. Nothing is
//!   linked there, and nothing on the page can link.
//!   `installation_id` and `setup_action` are ignored.
//! - `POST /v1/github/link` (the signed-in client) uses up the link code
//!   and writes the link, only for the user the `state` was made for
//!   (decision 0019, rule 2).
//! - `DELETE /v1/github/link` and `GET /v1/github/repos`.
//!
//! Neither the `state` nor the link code is stored, only their SHA-256;
//! neither is logged.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use nanode_proto::ErrorCode;
use nanode_proto::Secret;
use nanode_proto::client::{GithubInstallation, GithubLink, GithubRepo, GithubRepos, InstallUrl};
use sha2::{Digest as _, Sha256};

use super::oauth::{OAuthApp, ReadError};
use super::pages;
use crate::api::{Body, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};

/// How long the URLs of `install-url`, and then the link code, are good
/// for.
pub const ATTEMPT_TTL: Duration = Duration::from_secs(10 * 60);
/// How long the callback may take: the reading's 30 seconds and a margin.
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(40);
/// Longest `state`, `code` or link code read.
const MAX_PARAM: usize = 256;
/// The one answer to a link code that does not link, whatever the reason.
const CODE_REFUSED: &str = "The link code is not valid. Start linking again from the app.";

/// The routes taking the user's bearer token, for `api::router`.
pub fn routes() -> Router<Core> {
    Router::new()
        .route("/v1/github/install-url", get(install_url))
        .route("/v1/github/link", axum::routing::post(link).delete(delete_link))
        .route("/v1/github/repos", get(repos))
}

/// The browser page, mounted by `app` with [`CALLBACK_TIMEOUT`].
pub fn pages() -> Router<Core> {
    Router::new().route("/v1/github/callback", get(callback))
}

/// 32 random bytes, base64url without padding.
fn random_value() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn hash(value: &str) -> Vec<u8> {
    Sha256::digest(value.as_bytes()).to_vec()
}

/// What linking needs from the settings, or `None` when it is not
/// configured.
struct LinkSettings<'a> {
    client_id: &'a str,
    slug: &'a str,
    client_secret: &'a str,
}

fn settings(core: &Core) -> Option<LinkSettings<'_>> {
    let app = core.config.github_app.as_ref()?;
    Some(LinkSettings {
        client_id: app.client_id.as_deref()?,
        slug: app.slug.as_deref()?,
        client_secret: core.config.github_client_secret.as_ref()?.expose(),
    })
}

fn callback_url(core: &Core) -> String {
    format!(
        "{}/v1/github/callback",
        core.config.public_base_url.as_str().trim_end_matches('/')
    )
}

async fn install_url(State(core): State<Core>, User(user): User) -> ApiResult<Response> {
    let Some(s) = settings(&core) else {
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            "Linking GitHub is not configured on this server.",
        ));
    };
    // Each call writes a row and starts a sign-in at GitHub.
    if let Err(wait) = core.github_state.install_urls.admit(
        user,
        core.tunables.install_urls_per_minute,
        std::time::Instant::now(),
    ) {
        return Ok(crate::rate::rate_limited(
            wait,
            "Too many install-url requests; retry after the time given.",
        ));
    }
    let state = random_value();
    let expires_at = Utc::now() + chrono::Duration::from_std(ATTEMPT_TTL).unwrap_or_default();
    core.store
        .start_link_attempt(&hash(&state), user, expires_at)
        .await?;
    let web = core.config.github_git_url.as_str().trim_end_matches('/');
    let mut url = url::Url::parse(&format!("{web}/apps/"))
        .map_err(|_| ApiError::internal())?
        .join(&format!("{}/installations/new", urlencode(s.slug)))
        .map_err(|_| ApiError::internal())?;
    url.query_pairs_mut().append_pair("state", &state);
    let mut authorize =
        url::Url::parse(&format!("{web}/login/oauth/authorize")).map_err(|_| ApiError::internal())?;
    authorize
        .query_pairs_mut()
        .append_pair("client_id", s.client_id)
        .append_pair("redirect_uri", &callback_url(&core))
        .append_pair("state", &state);
    Ok(Json(InstallUrl {
        url: Secret::new(url.to_string()),
        authorize_url: Secret::new(authorize.to_string()),
        expires_at,
    })
    .into_response())
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// One parameter of a query or form body, if present once and short.
fn param(raw: &str, name: &str) -> Option<String> {
    let mut found = None;
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        if k == name {
            if found.is_some() {
                return None;
            }
            found = Some(v.into_owned());
        }
    }
    found.filter(|v| !v.is_empty() && v.len() <= MAX_PARAM)
}

async fn callback(State(core): State<Core>, RawQuery(query): RawQuery) -> Response {
    let query = query.unwrap_or_default();
    // `installation_id` and `setup_action` are ignored: anyone can type one.
    let (Some(code), Some(state)) = (param(&query, "code"), param(&query, "state")) else {
        return pages::failed();
    };
    let Some(s) = settings(&core) else {
        return pages::failed();
    };
    let state_hash = hash(&state);
    match core.store.use_link_state(&state_hash).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::info!("github linking: a callback with an unknown, used or expired state");
            return pages::failed();
        }
        Err(e) => {
            tracing::error!(error = %e, "github linking: database");
            return pages::failed();
        }
    }
    let redirect_uri = callback_url(&core);
    let app = OAuthApp {
        http: &core.github_state.http,
        web: &core.config.github_git_url,
        api: &core.config.github_api_url,
        api_version: &core.config.github_api_version,
        client_id: s.client_id,
        client_secret: s.client_secret,
        redirect_uri: &redirect_uri,
    };
    let found = match super::oauth::read_link(&app, &code).await {
        Ok(found) => found,
        Err(ReadError::TooMany) => return pages::too_many(),
        Err(ReadError::Failed) => return pages::failed(),
    };
    let code = random_value();
    let expires_at = Utc::now() + chrono::Duration::from_std(ATTEMPT_TTL).unwrap_or_default();
    match core
        .store
        .record_link_found(&state_hash, &hash(&code), &found, expires_at)
        .await
    {
        Ok(true) => {}
        Ok(false) => return pages::failed(),
        Err(e) => {
            tracing::error!(error = %e, "github linking: database");
            return pages::failed();
        }
    }
    pages::link_code(
        &found.github_login,
        &found.installations,
        &code,
        core.config.app_link_url.as_ref(),
    )
}

/// `POST /v1/github/link`: the signed-in client sends the page's link
/// code. Every refusal is the same 400, and a code sent by another user
/// stays usable.
async fn link(
    State(core): State<Core>,
    User(user): User,
    Body(body): Body<GithubLink>,
) -> ApiResult<StatusCode> {
    let code = body.code.expose();
    if code.is_empty() || code.len() > MAX_PARAM {
        return Err(ApiError::invalid(CODE_REFUSED));
    }
    if !core.store.finish_github_link(user, &hash(code)).await? {
        tracing::info!(%user, "github linking: a link code that is unknown, used, expired or another user's");
        return Err(ApiError::invalid(CODE_REFUSED));
    }
    core.github_state.forget_user(user);
    tracing::info!(%user, "github linking: linked");
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_link(State(core): State<Core>, User(user): User) -> ApiResult<StatusCode> {
    core.store.delete_github_link(user).await?;
    core.github_state.forget_user(user);
    Ok(StatusCode::NO_CONTENT)
}

async fn repos(State(core): State<Core>, User(user): User) -> ApiResult<Response> {
    if let Some(cached) = core
        .github_state
        .cached_repos(user, core.tunables.github_repos_ttl)
    {
        return Ok(Json(cached).into_response());
    }
    let Some(link) = core.store.github_link(user).await? else {
        return Ok(Json(GithubRepos {
            github_login: None,
            installations: Vec::new(),
        })
        .into_response());
    };
    let mut installations = Vec::new();
    for inst in core.store.linked_installations(user).await? {
        let Ok(id) = u64::try_from(inst.installation_id) else {
            continue;
        };
        let listed = core
            .github
            .installation_repositories(id)
            .await
            .map_err(|e| crate::api::github_failure(&e))?
            .unwrap_or_default();
        let repos = listed
            .into_iter()
            .filter(|r| inst.repo_ids.binary_search(&r.id).is_ok())
            .filter_map(|r| {
                let (owner, name) = r.full_name.split_once('/')?;
                Some(GithubRepo {
                    owner: owner.to_owned(),
                    name: name.to_owned(),
                    default_branch: r.default_branch,
                })
            })
            .collect();
        installations.push(GithubInstallation {
            installation_id: inst.installation_id,
            account: inst.account_login,
            repos,
        });
    }
    let answer = GithubRepos {
        github_login: Some(link.github_login),
        installations,
    };
    core.github_state.keep_repos(user, answer.clone());
    Ok(Json(answer).into_response())
}
