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
use axum::body::{Body, BodyDataStream};
use axum::extract::{Path, RawQuery, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use chrono::Utc;
use futures_util::StreamExt as _;
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use nanode_proto::client::ErrorResponse;
use nanode_proto::codes;

use crate::config::Config;
use crate::github::{valid_owner, valid_repo_name};
use crate::model_proxy::stream::IdleTimeout;
use crate::seams::{
    GateError, GitHubApi, GitHubError, ProxyBackend, RefUpdate, RepoAccess, RepoName, ThreadGrant,
};
use crate::tokens::{TokenKind, TokenSigner};

mod head;
mod pktline;
mod report;

#[cfg(test)]
mod tests;

use head::{HeadError, HeadReader};
use pktline::{PktError, Refusal, rejection};

/// The username git presents with the git token.
pub const USERNAME: &str = "x-nanode";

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

fn challenge() -> Response {
    let mut r = error(
        StatusCode::UNAUTHORIZED,
        codes::UNAUTHORIZED,
        "Missing or invalid git token.",
    );
    r.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"nanode\""),
    );
    r
}

fn not_attached() -> Response {
    error(
        StatusCode::NOT_FOUND,
        codes::REPO_NOT_ATTACHED,
        "This repository is not the thread's repository.",
    )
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

/// The git token from `Authorization: Basic`, if the username is right.
fn basic_password(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, encoded) = value.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = STANDARD.decode(encoded.trim()).ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (user, password) = decoded.split_once(':')?;
    (user == USERNAME).then(|| password.to_owned())
}

/// What [`gate`] lets through: the thread's grant, its repository as
/// recorded, and the installation token for it.
struct Gated {
    grant: ThreadGrant,
    repo: RepoName,
    token: String,
}

/// Steps 1 and 2 of every request: the token, the thread, the repository,
/// and that the thread's user may use the repository now (the check at
/// use, `crate::github::access`), checked on every request so that a
/// removed link stops working at once. The installation token must be for
/// the installation the repository is linked through.
async fn gate(s: &GitProxyState, headers: &HeaderMap, owner: &str, repo: &str) -> Result<Gated, Response> {
    let (grant, repo) = gate_thread(s, headers, owner, repo).await?;
    let installation_id = match s.backend.repo_access(grant.user_id, &repo).await {
        Ok(RepoAccess::Allowed { installation_id }) => installation_id,
        Ok(RepoAccess::Refused) => {
            tracing::warn!(
                thread_id = %grant.thread_id,
                "git proxy: the thread's user may not use the repository"
            );
            return Err(not_accessible());
        }
        Ok(RepoAccess::GitHubFailed) => {
            return Err(github_failed(
                "access check",
                &GitHubError::Upstream { status: None },
            ));
        }
        Err(_) => return Err(unavailable()),
    };
    let token = match s.github.git_token(&repo).await {
        Ok(t) => t,
        Err(GitHubError::NotAccessible) => return Err(not_accessible()),
        Err(e) => return Err(github_failed("installation token", &e)),
    };
    if token.installation_id != installation_id {
        tracing::warn!(
            thread_id = %grant.thread_id,
            installation_id = token.installation_id,
            "git proxy: the repository's installation is not the one it is linked through"
        );
        return Err(not_accessible());
    }
    Ok(Gated {
        grant,
        repo,
        token: token.token,
    })
}

fn not_accessible() -> Response {
    error(
        StatusCode::FORBIDDEN,
        codes::REPO_NOT_ACCESSIBLE,
        "The repository is not one the user has linked, or their GitHub account can no longer push to it.",
    )
}

/// The token, the thread and the repository's name.
async fn gate_thread(
    s: &GitProxyState,
    headers: &HeaderMap,
    owner: &str,
    repo: &str,
) -> Result<(ThreadGrant, RepoName), Response> {
    let password = basic_password(headers).ok_or_else(challenge)?;
    let claims = s
        .signer
        .verify(&password, TokenKind::Git, Utc::now())
        .map_err(|e| {
            tracing::info!(reason = %e, "git proxy: token refused");
            challenge()
        })?;
    let grant = s.backend.authorize(&claims).await.map_err(|e| match e {
        GateError::Unauthorized => challenge(),
        GateError::BudgetExceeded => error(
            StatusCode::PAYMENT_REQUIRED,
            codes::BUDGET_EXCEEDED,
            "The thread or monthly budget is spent.",
        ),
        GateError::ThreadNotRunning => error(
            StatusCode::FORBIDDEN,
            codes::THREAD_NOT_RUNNING,
            "The thread is not waking, active or pausing.",
        ),
        GateError::Unavailable => unavailable(),
    })?;
    let name = repo.strip_suffix(".git").ok_or_else(not_attached)?;
    if !valid_owner(owner) || !valid_repo_name(name) {
        return Err(not_attached());
    }
    let attached = grant
        .repo
        .clone()
        .filter(|r| r.same_as(owner, name) && valid_owner(&r.owner) && valid_repo_name(&r.name))
        .ok_or_else(not_attached)?;
    Ok((grant, attached))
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

/// Whether the push body is gzip; `None` for an encoding git never sends.
fn gzip_body(headers: &HeaderMap) -> Option<bool> {
    let mut values = headers.get_all(header::CONTENT_ENCODING).iter();
    let Some(first) = values.next() else {
        return Some(false);
    };
    if values.next().is_some() {
        return None;
    }
    match first.to_str().ok()?.trim().to_ascii_lowercase().as_str() {
        "gzip" | "x-gzip" => Some(true),
        "identity" => Some(false),
        _ => None,
    }
}

fn head_refusal(e: &HeadError) -> Response {
    tracing::info!(reason = %e, "git proxy: push refused");
    match e {
        HeadError::TooLarge | HeadError::Pkt(PktError::TooLarge | PktError::TooMany) => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            codes::PAYLOAD_TOO_LARGE,
            e.to_string(),
        ),
        _ => error(StatusCode::BAD_REQUEST, codes::INVALID_REQUEST, e.to_string()),
    }
}

/// Read and discard what is left of a refused push, so that the client
/// reads the answer instead of failing to send.
async fn drain(mut body: BodyDataStream) {
    let mut total = 0u64;
    while let Ok(Some(Ok(chunk))) = tokio::time::timeout(CLIENT_IDLE_TIMEOUT, body.next()).await {
        total += chunk.len() as u64;
        if total > MAX_DRAIN_BYTES {
            return;
        }
    }
}

/// Refuse a whole push: nothing goes to GitHub, the rest of the body is
/// read and discarded, and every update is rejected in `report-status`
/// (403 for a client that did not ask for it).
async fn refuse_push(body: BodyDataStream, head: &head::Head, refusal: Refusal<'_>) -> Response {
    drain(body).await;
    if !head.report_status {
        return match refusal {
            Refusal::ApprovalRequired(branch) => error(
                StatusCode::FORBIDDEN,
                codes::APPROVAL_REQUIRED,
                format!("Pushing to {branch} needs approval (push_default_branch)."),
            ),
            Refusal::RefNotAllowed => error(
                StatusCode::FORBIDDEN,
                codes::REF_NOT_ALLOWED,
                "Only branches can be pushed.",
            ),
        };
    }
    let report = rejection(&head.commands, refusal, head.side_band);
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-git-receive-pack-result"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        report,
    )
        .into_response()
}

async fn receive_pack(
    State(s): State<Shared>,
    Path((owner, repo)): Path<(String, String)>,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let gated = match gate(&s, &parts.headers, &owner, &repo).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let (grant, repo) = (gated.grant.clone(), gated.repo.clone());
    let Some(gzip) = gzip_body(&parts.headers) else {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            codes::INVALID_REQUEST,
            "The push body must be plain or gzip.",
        );
    };

    // Step 3: the ref-update commands, read without reading the pack.
    let mut body = body.into_data_stream();
    let mut reader = HeadReader::new(gzip);
    loop {
        match tokio::time::timeout(CLIENT_IDLE_TIMEOUT, body.next()).await {
            Ok(Some(Ok(chunk))) => match reader.push(chunk) {
                Ok(true) => break,
                Ok(false) => {}
                Err(e) => return head_refusal(&e),
            },
            Ok(None) => break,
            Ok(Some(Err(_))) | Err(_) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    codes::INVALID_REQUEST,
                    "The push body could not be read.",
                );
            }
        }
    }
    let head = match reader.finish() {
        Ok(h) => h,
        Err(e) => return head_refusal(&e),
    };

    // The approval each default-branch update used, by ref.
    let mut approvals = Vec::new();
    if !head.commands.is_empty() {
        // Only branches: a tag, note or pull-request ref is never pushed,
        // so it cannot start a workflow that branch rules do not cover.
        if let Some(c) = head
            .commands
            .iter()
            .find(|c| !c.refname.starts_with("refs/heads/"))
        {
            tracing::info!(
                thread_id = %grant.thread_id,
                repo = %repo.full_name(),
                git_ref = %c.refname,
                "git proxy: push of a ref that is not a branch refused"
            );
            return refuse_push(body, &head, Refusal::RefNotAllowed).await;
        }
        let branch = match s.github.default_branch(&repo).await {
            Ok(b) => b,
            Err(e) => return github_failed("default branch", &e),
        };
        let default_ref = format!("refs/heads/{branch}");
        let full_name = repo.full_name();
        let mut refused = false;
        for c in head
            .commands
            .iter()
            .filter(|c| c.refname.eq_ignore_ascii_case(&default_ref))
        {
            let update = RefUpdate {
                repo: &full_name,
                git_ref: &c.refname,
                old_sha: &c.old,
                new_sha: &c.new,
            };
            // Using the approval marks it used before anything reaches
            // GitHub: a push that then fails there needs a new one.
            match s.backend.push_approved(grant.thread_id, &update).await {
                Ok(Some(id)) => approvals.push((c.refname.clone(), id)),
                Ok(None) => refused = true,
                Err(_) => return unavailable(),
            }
        }
        if refused {
            tracing::info!(
                thread_id = %grant.thread_id,
                repo = %repo.full_name(),
                "git proxy: push to the default branch without approval refused"
            );
            return refuse_push(body, &head, Refusal::ApprovalRequired(&branch)).await;
        }
    }

    // Step 4: what was read, then the rest, unchanged.
    let (commands, side_band, report_status) = (head.commands.clone(), head.side_band, head.report_status);
    let prefix = futures_util::stream::iter(head.prefix.into_iter().map(Ok::<Bytes, axum::Error>));
    let body = reqwest::Body::wrap_stream(prefix.chain(body));
    let answer = forward(
        &s,
        gated,
        Method::POST,
        &[Service::ReceivePack.name()],
        None,
        &parts.headers,
        Some(body),
    )
    .await;
    // Phase 6: the branches GitHub accepted become the thread's watches,
    // and each a `git.pushed` event. Without `report-status` the proxy
    // cannot tell what GitHub accepted, and records nothing.
    if !report_status {
        return answer;
    }
    report::watch_answer(
        answer,
        side_band,
        report::Pushed {
            commands,
            approvals,
            backend: s.backend.clone(),
            thread_id: grant.thread_id,
            repo,
        },
    )
}
