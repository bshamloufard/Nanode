//! The git smart-HTTP proxy: `/v1/git/github/{owner}/{repo}.git/…`.
//!
//! Sandboxes reach GitHub only through here, with a git token as the Basic
//! password. For every request the proxy checks the token, the thread, the
//! repository, and that the thread's user may use the repository now
//! (403 `repo_not_accessible`); for a push it reads the ref-update commands at the head
//! of the body and refuses the whole push when an update of the default
//! branch has no approval. Allowed requests go to `{GITHUB_GIT_URL}/{owner}/
//! {repo}.git/…` with an installation token, and the answer streams back
//! (`docs/contracts/daemon-protocol.md`, Git). On the way back, a push's
//! `report-status` is read (`report`) and the branches GitHub accepted
//! become the thread's watches (webhooks.md, Watches).
//!
//! What crosses the boundary, and nothing else:
//!
//! - upstream: the method, the body unchanged, `service` in the query of
//!   `info/refs`, and the headers `content-type`, `accept`,
//!   `content-encoding`, `git-protocol`. The path is built from the
//!   thread's repository, never from the request.
//! - back: GitHub's status when it succeeds, the body, and the headers
//!   `content-type`, `content-encoding`, `cache-control`, `expires`,
//!   `pragma`. Any other answer from GitHub becomes 502 `github_error`.
//!
//! Like the model proxy, the routes have no total deadline and no body-size
//! limit of their own (a pack can be large), so they must not sit under
//! layers that add them.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, RawQuery, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use http::{HeaderMap, Method, StatusCode, header};
use nanode_proto::client::ErrorResponse;
use nanode_proto::codes;

use crate::config::Config;
use crate::http::idle::IdleTimeout;
use crate::seams::{GitHubApi, GitHubError, ProxyBackend, RepoName};
use crate::tokens::TokenSigner;

mod gate;
mod head;
mod pktline;
mod push;
mod report;

#[cfg(test)]
mod tests;

use gate::{Gated, gate};
use push::receive_pack;

/// How long GitHub may send nothing before an answer is cut.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(600);

/// How long the client may send nothing while the head of a push is read,
/// or while a refused push is drained.
pub const CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// How long GitHub may take to start answering (it reads the whole pack
/// of a push first).
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(3600);

/// The most bytes read and discarded from a refused push.
pub const MAX_DRAIN_BYTES: u64 = 2 << 30;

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
pub fn router(state: GitProxyState) -> Router {
    Router::new()
        .route("/v1/git/github/{owner}/{repo}/info/refs", get(info_refs))
        .route("/v1/git/github/{owner}/{repo}/git-upload-pack", post(upload_pack))
        .route(
            "/v1/git/github/{owner}/{repo}/git-receive-pack",
            post(receive_pack),
        )
        .with_state(Arc::new(state))
}

type Shared = Arc<GitProxyState>;

/// The two git services.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Service {
    UploadPack,
    ReceivePack,
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Self::UploadPack => "git-upload-pack",
            Self::ReceivePack => "git-receive-pack",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "git-upload-pack" => Some(Self::UploadPack),
            "git-receive-pack" => Some(Self::ReceivePack),
            _ => None,
        }
    }
}

fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    let json = serde_json::to_vec(&ErrorResponse::new(code, message)).unwrap_or_default();
    (status, [(header::CONTENT_TYPE, "application/json")], json).into_response()
}

fn github_failed(what: &str, e: &GitHubError) -> Response {
    tracing::warn!(error = %e, "git proxy: {what} failed");
    error(
        StatusCode::BAD_GATEWAY,
        codes::GITHUB_ERROR,
        "GitHub could not serve this request.",
    )
}

fn unavailable() -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        codes::UNAVAILABLE,
        "The control plane cannot serve this now; retry with backoff.",
    )
}

/// `{GITHUB_GIT_URL}/{owner}/{name}.git/{tail…}`, from the recorded names.
fn upstream_url(
    base: &url::Url,
    repo: &RepoName,
    tail: &[&str],
    service: Option<Service>,
) -> Option<url::Url> {
    let mut url = base.clone();
    url.set_query(None);
    url.set_fragment(None);
    {
        let mut segments = url.path_segments_mut().ok()?;
        segments.pop_if_empty();
        segments.push(&repo.owner);
        segments.push(&format!("{}.git", repo.name));
        segments.extend(tail);
    }
    if let Some(service) = service {
        url.set_query(Some(&format!("service={}", service.name())));
    }
    Some(url)
}

/// Send to GitHub and stream its answer back.
async fn forward(
    s: &GitProxyState,
    gated: Gated,
    method: Method,
    tail: &[&str],
    service: Option<Service>,
    client: &HeaderMap,
    body: Option<reqwest::Body>,
) -> Response {
    let Gated { repo, token, .. } = gated;
    let repo = &repo;
    let Some(url) = upstream_url(&s.config.github_git_url, repo, tail, service) else {
        tracing::error!("git proxy: GITHUB_GIT_URL cannot hold a path");
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::INTERNAL,
            "Internal error.",
        );
    };
    let mut headers = HeaderMap::new();
    for name in [header::CONTENT_TYPE, header::ACCEPT, header::CONTENT_ENCODING] {
        for v in client.get_all(&name) {
            headers.append(name.clone(), v.clone());
        }
    }
    for v in client.get_all("git-protocol") {
        headers.append("git-protocol", v.clone());
    }
    let mut request = s
        .http
        .request(method, url)
        .headers(headers)
        .basic_auth("x-access-token", Some(token));
    if let Some(body) = body {
        request = request.body(body);
    }
    let resp = match tokio::time::timeout(ANSWER_TIMEOUT, request.send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            // The URL in the error holds no credential; the token is a header.
            tracing::warn!(repo = %repo.full_name(), error = %e, "git proxy: GitHub unreachable");
            return error(
                StatusCode::BAD_GATEWAY,
                codes::GITHUB_ERROR,
                "GitHub could not be reached.",
            );
        }
        Err(_) => {
            tracing::warn!(repo = %repo.full_name(), "git proxy: GitHub sent no answer in time");
            return error(
                StatusCode::BAD_GATEWAY,
                codes::GITHUB_ERROR,
                "GitHub did not answer in time.",
            );
        }
    };
    let status = resp.status();
    tracing::info!(repo = %repo.full_name(), status = status.as_u16(), "git proxy: GitHub answered");
    if !status.is_success() {
        return error(
            StatusCode::BAD_GATEWAY,
            codes::GITHUB_ERROR,
            format!("GitHub answered with status {}.", status.as_u16()),
        );
    }
    let mut out_headers = HeaderMap::new();
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_ENCODING,
        header::CACHE_CONTROL,
        header::EXPIRES,
        header::PRAGMA,
    ] {
        for v in resp.headers().get_all(&name) {
            out_headers.append(name.clone(), v.clone());
        }
    }
    let body = IdleTimeout::new(resp.bytes_stream(), IDLE_TIMEOUT);
    let mut out = Response::new(Body::from_stream(body));
    *out.status_mut() = status;
    *out.headers_mut() = out_headers;
    out
}

async fn info_refs(
    State(s): State<Shared>,
    Path((owner, repo)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let gated = match gate(&s, &headers, &owner, &repo).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let services: Vec<_> = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .filter(|(k, _)| k == "service")
        .map(|(_, v)| v.into_owned())
        .collect();
    let service = match services.as_slice() {
        [one] => Service::parse(one),
        _ => None,
    };
    let Some(service) = service else {
        return error(
            StatusCode::BAD_REQUEST,
            codes::INVALID_REQUEST,
            "Only git's smart HTTP protocol is served: `service` must be git-upload-pack or git-receive-pack.",
        );
    };
    forward(
        &s,
        gated,
        Method::GET,
        &["info", "refs"],
        Some(service),
        &headers,
        None,
    )
    .await
}

async fn upload_pack(
    State(s): State<Shared>,
    Path((owner, repo)): Path<(String, String)>,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let gated = match gate(&s, &parts.headers, &owner, &repo).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let body = reqwest::Body::wrap_stream(body.into_data_stream());
    forward(
        &s,
        gated,
        Method::POST,
        &[Service::UploadPack.name()],
        None,
        &parts.headers,
        Some(body),
    )
    .await
}
