//! The GitHub App client (`docs/research/platform.md`, GitHub App).
//!
//! - App JWT: RS256, `iat` a minute in the past, `exp` nine minutes ahead,
//!   `iss` the client id when configured, else the App id. Made per call.
//! - Installation tokens: one per repository, scoped to that repository with
//!   `contents: write` and `pull_requests: write`, cached until five minutes
//!   before they expire, dropped and fetched again on a 401.
//! - The token request never asks for the `workflows` permission, even when
//!   the App holds it. Without it GitHub refuses any push that adds or
//!   changes a file under `.github/workflows`, so an agent cannot make CI
//!   run code of its choosing with the repository's secrets.
//! - Default branches: cached for five minutes.
//! - Pull requests: opening one that already exists for the same head and
//!   base returns the existing one.
//!
//! - Permission checks, an installation's repositories and CI's jobs and
//!   logs use tokens made for that one call and not cached: one for the
//!   repository alone with `metadata: read` or `actions: read`, or one for
//!   the whole installation with `metadata: read` only.
//! - A job's log: GitHub answers 302 with a short-lived URL ("Download job
//!   logs for a workflow run"), followed over `https` only (plain `http`
//!   only when the API is configured so, as the fake is) and fetched
//!   without any credential. It is read to its end, up to
//!   [`MAX_LOG_READ`], within [`LOG_TIMEOUT`], and only its tail is kept.
//!
//! Tokens are opaque, of any length, and never logged. Failures carry
//! GitHub's status, never a token or a response body.
//!
//! Linking a user's account (`link`, `oauth`, `pages`) and the check at use
//! (`access`) are submodules.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::config::Config;
use crate::seams::{
    Collaborator, GitHubApi, GitHubError, InstallationToken, Job, NewPullRequest, PullRequest, RepoMeta,
    RepoName,
};

pub mod access;
pub mod link;
pub(crate) mod oauth;
mod pages;
#[cfg(test)]
mod tests;

/// How long before expiry a cached installation token is replaced.
const TOKEN_MARGIN: chrono::Duration = chrono::Duration::minutes(5);
/// How long a default branch is cached.
const BRANCH_TTL: Duration = Duration::from_secs(300);
/// Longest GitHub message passed on in [`GitHubError::Rejected`].
const MAX_MESSAGE: usize = 500;
/// How long one REST call may take, its answer read. A repository's token
/// is fetched under a lock, so a call without an end would hold up every
/// later one for the repository.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest answer to a REST call that is read: many times a full page of
/// repositories or jobs, the longest that GitHub sends.
const MAX_ANSWER: usize = 8 << 20;
/// How long fetching a job's log may take, redirect included.
pub const LOG_TIMEOUT: Duration = Duration::from_secs(20);
/// How much of a job's log is read at most (webhooks.md, CI runs).
pub const MAX_LOG_READ: usize = 20 * 1024 * 1024;
/// Most repositories read from one installation.
pub const MAX_INSTALLATION_REPOS: usize = 5000;
/// Most jobs read from one run attempt.
const MAX_JOBS: usize = 500;

/// Whether `owner` can be a GitHub account name: letters, digits and
/// hyphens (underscores for managed users), 1 to 39 characters, not
/// starting with a hyphen. Checked before a name goes into a URL.
pub fn valid_owner(owner: &str) -> bool {
    (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether `name` can be a GitHub repository name: letters, digits, `.`,
/// `-` and `_`, 1 to 100 characters, not `.` or `..`.
pub fn valid_repo_name(name: &str) -> bool {
    (1..=100).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Talks to GitHub as Nanode's App.
#[derive(Clone)]
pub struct GitHubClient {
    inner: Option<Arc<Inner>>,
}

impl fmt::Debug for GitHubClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubClient")
            .field("configured", &self.inner.is_some())
            .finish_non_exhaustive()
    }
}

struct Inner {
    http: reqwest::Client,
    api: Url,
    api_version: String,
    issuer: String,
    key: EncodingKey,
    tokens: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<CachedToken>>>>>,
    branches: Mutex<HashMap<String, (String, Instant)>>,
}

struct CachedToken {
    token: String,
    installation_id: u64,
    expires_at: DateTime<Utc>,
}

/// Whether a repository's slot is still of use: a call holds it, or its
/// token can be used again.
fn is_kept(slot: &Arc<tokio::sync::Mutex<Option<CachedToken>>>) -> bool {
    Arc::strong_count(slot) > 1
        || slot
            .try_lock()
            .is_ok_and(|cached| cached.as_ref().is_some_and(CachedToken::is_usable))
}

impl CachedToken {
    fn is_usable(&self) -> bool {
        Utc::now() + TOKEN_MARGIN < self.expires_at
    }

    fn installation_token(&self) -> InstallationToken {
        InstallationToken {
            token: self.token.clone(),
            installation_id: self.installation_id,
        }
    }
}

impl GitHubClient {
    /// A client from the `GITHUB_*` settings. With no App configured every
    /// call answers [`GitHubError::NotConfigured`]; a private key that is not
    /// an RSA PEM key is refused the same way, and logged.
    pub fn new(config: &Config, http: reqwest::Client) -> Result<Self, GitHubError> {
        let Some(app) = &config.github_app else {
            return Ok(Self { inner: None });
        };
        let key = EncodingKey::from_rsa_pem(app.private_key.expose().as_bytes()).map_err(|e| {
            tracing::error!(error = %e, "GITHUB_APP_PRIVATE_KEY is not an RSA private key in PEM");
            GitHubError::NotConfigured
        })?;
        Ok(Self {
            inner: Some(Arc::new(Inner {
                http,
                api: config.github_api_url.clone(),
                api_version: config.github_api_version.clone(),
                issuer: app.client_id.clone().unwrap_or_else(|| app.app_id.clone()),
                key,
                tokens: Mutex::new(HashMap::new()),
                branches: Mutex::new(HashMap::new()),
            })),
        })
    }

    fn inner(&self) -> Result<&Inner, GitHubError> {
        self.inner.as_deref().ok_or(GitHubError::NotConfigured)
    }
}

/// How a request authenticates.
enum Auth<'a> {
    App,
    Installation(&'a str),
}

/// A GitHub answer: status and parsed JSON (`Null` when not JSON).
struct Answer {
    status: StatusCode,
    json: Value,
}

#[derive(Serialize)]
struct AppClaims<'a> {
    iat: i64,
    exp: i64,
    iss: &'a str,
}

fn cache_key(repo: &RepoName) -> String {
    repo.full_name().to_ascii_lowercase()
}

fn check_name(repo: &RepoName) -> Result<(), GitHubError> {
    if valid_owner(&repo.owner) && valid_repo_name(&repo.name) {
        Ok(())
    } else {
        Err(GitHubError::NotAccessible)
    }
}

fn upstream(status: StatusCode) -> GitHubError {
    GitHubError::Upstream {
        status: Some(status.as_u16()),
    }
}

fn parse<T: for<'de> Deserialize<'de>>(answer: &Answer) -> Result<T, GitHubError> {
    T::deserialize(&answer.json).map_err(|_| {
        tracing::warn!(status = answer.status.as_u16(), "github: unexpected answer shape");
        upstream(answer.status)
    })
}

/// GitHub's explanation of a 422, from `errors[].message` or `message`.
fn rejection_message(json: &Value) -> String {
    let detail: Vec<&str> = json
        .get("errors")
        .and_then(Value::as_array)
        .map(|errs| errs.iter().filter_map(|e| e.get("message")?.as_str()).collect())
        .unwrap_or_default();
    let text = if detail.is_empty() {
        json.get("message")
            .and_then(Value::as_str)
            .unwrap_or("GitHub refused the request")
            .to_owned()
    } else {
        detail.join("; ")
    };
    let mut end = text.len().min(MAX_MESSAGE);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

impl Inner {
    fn app_jwt(&self) -> Result<String, GitHubError> {
        let now = Utc::now().timestamp();
        let claims = AppClaims {
            iat: now - 60,
            exp: now + 540,
            iss: &self.issuer,
        };
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key).map_err(|e| {
            tracing::error!(error = %e, "github: cannot sign the App JWT");
            GitHubError::NotConfigured
        })
    }

    async fn send(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, &str)],
        auth: Auth<'_>,
        body: Option<&Value>,
    ) -> Result<Answer, GitHubError> {
        let mut url = self.api.clone();
        url.path_segments_mut()
            .map_err(|()| GitHubError::Upstream { status: None })?
            .pop_if_empty()
            .extend(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let bearer = match auth {
            Auth::App => self.app_jwt()?,
            Auth::Installation(token) => token.to_owned(),
        };
        let mut req = self
            .http
            .request(method.clone(), url)
            .timeout(CALL_TIMEOUT)
            .bearer_auth(bearer)
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", &self.api_version);
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.map_err(|e| {
            // The URL in the error holds names only; credentials travel in headers.
            tracing::warn!(error = %e, %method, "github: request failed");
            GitHubError::Upstream { status: None }
        })?;
        let status = resp.status();
        let body = read_up_to(resp, MAX_ANSWER).await.ok_or(GitHubError::Upstream {
            status: Some(status.as_u16()),
        })?;
        let json = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if !status.is_success() {
            tracing::info!(status = status.as_u16(), %method, path = %path.join("/"), "github: not successful");
        }
        Ok(Answer { status, json })
    }

    async fn installation_id(&self, repo: &RepoName) -> Result<Option<u64>, GitHubError> {
        let a = self
            .send(
                Method::GET,
                &["repos", &repo.owner, &repo.name, "installation"],
                &[],
                Auth::App,
                None,
            )
            .await?;
        match a.status {
            StatusCode::OK => {
                #[derive(Deserialize)]
                struct Installation {
                    id: u64,
                }
                Ok(Some(parse::<Installation>(&a)?.id))
            }
            StatusCode::NOT_FOUND => Ok(None),
            s => Err(upstream(s)),
        }
    }

    async fn mint_token(&self, repo: &RepoName) -> Result<CachedToken, GitHubError> {
        let installation_id = self
            .installation_id(repo)
            .await?
            .ok_or(GitHubError::NotAccessible)?;
        // Exactly these two; never `workflows` (module docs).
        let body = json!({
            "repositories": [repo.name],
            "permissions": { "contents": "write", "pull_requests": "write" },
        });
        let id = installation_id.to_string();
        let a = self
            .send(
                Method::POST,
                &["app", "installations", &id, "access_tokens"],
                &[],
                Auth::App,
                Some(&body),
            )
            .await?;
        match a.status {
            StatusCode::CREATED | StatusCode::OK => {
                #[derive(Deserialize)]
                struct Minted {
                    token: String,
                    expires_at: DateTime<Utc>,
                }
                let m: Minted = parse(&a)?;
                Ok(CachedToken {
                    token: m.token,
                    installation_id,
                    expires_at: m.expires_at,
                })
            }
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => Err(GitHubError::NotAccessible),
            s => Err(upstream(s)),
        }
    }

    /// A token for this one call: for the repository alone with
    /// `permissions`, through the installation GitHub reports for it.
    async fn one_off_token(&self, repo: &RepoName, permissions: Value) -> Result<String, GitHubError> {
        check_name(repo)?;
        let installation_id = self
            .installation_id(repo)
            .await?
            .ok_or(GitHubError::NotAccessible)?;
        let body = json!({ "repositories": [repo.name], "permissions": permissions });
        self.mint(installation_id, &body)
            .await?
            .ok_or(GitHubError::NotAccessible)
    }

    /// `POST /app/installations/{id}/access_tokens`; `None` when GitHub
    /// says the installation or a repository is not there.
    async fn mint(&self, installation_id: u64, body: &Value) -> Result<Option<String>, GitHubError> {
        let id = installation_id.to_string();
        let a = self
            .send(
                Method::POST,
                &["app", "installations", &id, "access_tokens"],
                &[],
                Auth::App,
                Some(body),
            )
            .await?;
        match a.status {
            StatusCode::CREATED | StatusCode::OK => {
                #[derive(Deserialize)]
                struct Minted {
                    token: String,
                }
                Ok(Some(parse::<Minted>(&a)?.token))
            }
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => Ok(None),
            s => Err(upstream(s)),
        }
    }

    /// The repository's installation token, from the cache unless it is
    /// within five minutes of expiry or `fresh` is asked for.
    async fn token(&self, repo: &RepoName, fresh: bool) -> Result<InstallationToken, GitHubError> {
        check_name(repo)?;
        let slot = {
            let mut map = self
                .tokens
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = cache_key(repo);
            if !map.contains_key(&key) {
                map.retain(|_, slot| is_kept(slot));
            }
            Arc::clone(map.entry(key).or_default())
        };
        // One fetch per repository at a time; others wait for its result.
        let mut cached = slot.lock().await;
        if !fresh && let Some(c) = cached.as_ref().filter(|c| c.is_usable()) {
            return Ok(c.installation_token());
        }
        *cached = None;
        let minted = self.mint_token(repo).await?;
        let token = minted.installation_token();
        *cached = Some(minted);
        Ok(token)
    }

    /// A call with the repository's installation token, retried once with a
    /// fresh token when GitHub answers 401.
    async fn repo_call(
        &self,
        repo: &RepoName,
        method: Method,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Answer, GitHubError> {
        let token = self.token(repo, false).await?.token;
        let a = self
            .send(method.clone(), path, query, Auth::Installation(&token), body)
            .await?;
        if a.status != StatusCode::UNAUTHORIZED {
            return Ok(a);
        }
        let token = self.token(repo, true).await?.token;
        self.send(method, path, query, Auth::Installation(&token), body)
            .await
    }

    async fn find_open_pull_request(
        &self,
        repo: &RepoName,
        head: &str,
        base: &str,
    ) -> Result<Option<PullRequest>, GitHubError> {
        let head = format!("{}:{head}", repo.owner);
        let a = self
            .repo_call(
                repo,
                Method::GET,
                &["repos", &repo.owner, &repo.name, "pulls"],
                &[("head", &head), ("base", base), ("state", "open")],
                None,
            )
            .await?;
        if a.status != StatusCode::OK {
            return Err(upstream(a.status));
        }
        let list: Vec<PullJson> = parse(&a)?;
        Ok(list.into_iter().next().map(PullJson::into_pull_request))
    }
}

#[derive(Deserialize)]
struct RepoJson {
    id: i64,
    full_name: String,
    default_branch: String,
}

#[derive(Deserialize)]
struct JobJson {
    id: u64,
    name: String,
    conclusion: Option<String>,
}

/// An answer's body; `None` when it is longer than `limit` bytes or broke off.
async fn read_up_to(resp: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    use futures_util::StreamExt as _;
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.ok()?;
        if body.len() + chunk.len() > limit {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

/// Read `resp`'s body to its end, or to `max_read` bytes, keeping only its
/// last `keep` bytes: the memory held is about `keep` and one chunk.
async fn read_tail(resp: reqwest::Response, max_read: usize, keep: usize) -> Result<Vec<u8>, reqwest::Error> {
    use futures_util::StreamExt as _;
    let mut out = Vec::new();
    let mut read = 0;
    let mut stream = resp.bytes_stream();
    while read < max_read
        && let Some(chunk) = stream.next().await
    {
        let chunk = chunk?;
        let chunk = &chunk[..chunk.len().min(max_read - read)];
        read += chunk.len();
        out.extend_from_slice(chunk);
        if out.len() > keep {
            out.drain(..out.len() - keep);
        }
    }
    Ok(out)
}

/// Whether the address GitHub redirects a log download to may be
/// followed: `https`, or plain `http` only when the API itself is
/// configured over `http` (the fake GitHub in tests).
fn log_location_allowed(location: &Url, api: &Url) -> bool {
    match location.scheme() {
        "https" => true,
        "http" => api.scheme() == "http",
        _ => false,
    }
}

#[derive(Deserialize)]
struct PullJson {
    number: u64,
    html_url: String,
}

impl PullJson {
    fn into_pull_request(self) -> PullRequest {
        PullRequest {
            number: self.number,
            url: self.html_url,
        }
    }
}

#[async_trait]
impl GitHubApi for GitHubClient {
    async fn installation(&self, repo: &RepoName) -> Result<Option<u64>, GitHubError> {
        let inner = self.inner()?;
        if check_name(repo).is_err() {
            return Ok(None);
        }
        inner.installation_id(repo).await
    }

    async fn default_branch(&self, repo: &RepoName) -> Result<String, GitHubError> {
        let inner = self.inner()?;
        check_name(repo)?;
        let key = cache_key(repo);
        {
            let map = inner
                .branches
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((branch, at)) = map.get(&key)
                && at.elapsed() < BRANCH_TTL
            {
                return Ok(branch.clone());
            }
        }
        let a = inner
            .repo_call(repo, Method::GET, &["repos", &repo.owner, &repo.name], &[], None)
            .await?;
        match a.status {
            StatusCode::OK => {
                #[derive(Deserialize)]
                struct Repo {
                    default_branch: String,
                }
                let branch = parse::<Repo>(&a)?.default_branch;
                let mut map = inner
                    .branches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                map.retain(|_, (_, at)| at.elapsed() < BRANCH_TTL);
                map.insert(key, (branch.clone(), Instant::now()));
                Ok(branch)
            }
            StatusCode::NOT_FOUND => Err(GitHubError::NotAccessible),
            s => Err(upstream(s)),
        }
    }

    async fn git_token(&self, repo: &RepoName) -> Result<InstallationToken, GitHubError> {
        self.inner()?.token(repo, false).await
    }

    async fn open_pull_request(
        &self,
        repo: &RepoName,
        pr: &NewPullRequest,
    ) -> Result<PullRequest, GitHubError> {
        let inner = self.inner()?;
        check_name(repo)?;
        let body = json!({
            "title": pr.title,
            "head": pr.head,
            "base": pr.base,
            "body": pr.body,
            "draft": pr.draft,
        });
        let a = inner
            .repo_call(
                repo,
                Method::POST,
                &["repos", &repo.owner, &repo.name, "pulls"],
                &[],
                Some(&body),
            )
            .await?;
        match a.status {
            StatusCode::CREATED | StatusCode::OK => Ok(parse::<PullJson>(&a)?.into_pull_request()),
            StatusCode::UNPROCESSABLE_ENTITY => {
                // Most often "a pull request already exists": return that one.
                if let Some(existing) = inner.find_open_pull_request(repo, &pr.head, &pr.base).await? {
                    return Ok(existing);
                }
                Err(GitHubError::Rejected {
                    message: rejection_message(&a.json),
                })
            }
            StatusCode::NOT_FOUND => Err(GitHubError::NotAccessible),
            s => Err(upstream(s)),
        }
    }

    async fn collaborator_permission(
        &self,
        repo: &RepoName,
        login: &str,
    ) -> Result<Option<Collaborator>, GitHubError> {
        let inner = self.inner()?;
        if !valid_owner(login) {
            return Ok(None);
        }
        // "Get repository permissions for a user": Metadata read is enough.
        let token = inner.one_off_token(repo, json!({ "metadata": "read" })).await?;
        let a = inner
            .send(
                Method::GET,
                &[
                    "repos",
                    &repo.owner,
                    &repo.name,
                    "collaborators",
                    login,
                    "permission",
                ],
                &[],
                Auth::Installation(&token),
                None,
            )
            .await?;
        match a.status {
            StatusCode::OK => {
                #[derive(Deserialize)]
                struct User {
                    id: i64,
                }
                #[derive(Deserialize)]
                struct Answer {
                    permission: String,
                    user: Option<User>,
                }
                let answer: Answer = parse(&a)?;
                Ok(answer.user.map(|u| Collaborator {
                    user_id: u.id,
                    permission: answer.permission,
                }))
            }
            StatusCode::NOT_FOUND => Ok(None),
            s => Err(upstream(s)),
        }
    }

    async fn installation_repositories(
        &self,
        installation_id: u64,
    ) -> Result<Option<Vec<RepoMeta>>, GitHubError> {
        let inner = self.inner()?;
        let Some(token) = inner
            .mint(installation_id, &json!({ "permissions": { "metadata": "read" } }))
            .await?
        else {
            return Ok(None);
        };
        let mut out = Vec::new();
        for page in 1.. {
            let page = page.to_string();
            // "List repositories accessible to the app installation".
            let a = inner
                .send(
                    Method::GET,
                    &["installation", "repositories"],
                    &[("per_page", "100"), ("page", &page)],
                    Auth::Installation(&token),
                    None,
                )
                .await?;
            if a.status != StatusCode::OK {
                return Err(upstream(a.status));
            }
            #[derive(Deserialize)]
            struct List {
                repositories: Vec<RepoJson>,
            }
            let list: List = parse(&a)?;
            let n = list.repositories.len();
            out.extend(list.repositories.into_iter().map(|r| RepoMeta {
                id: r.id,
                full_name: r.full_name,
                default_branch: r.default_branch,
            }));
            if n < 100 || out.len() >= MAX_INSTALLATION_REPOS {
                break;
            }
        }
        out.truncate(MAX_INSTALLATION_REPOS);
        Ok(Some(out))
    }

    async fn failed_jobs(&self, repo: &RepoName, run_id: u64, attempt: u64) -> Result<Vec<Job>, GitHubError> {
        let inner = self.inner()?;
        let token = inner.one_off_token(repo, json!({ "actions": "read" })).await?;
        let (run, attempt) = (run_id.to_string(), attempt.to_string());
        let mut out = Vec::new();
        let mut seen = 0;
        for page in 1.. {
            let page = page.to_string();
            // "List jobs for a workflow run attempt".
            let a = inner
                .send(
                    Method::GET,
                    &[
                        "repos",
                        &repo.owner,
                        &repo.name,
                        "actions",
                        "runs",
                        &run,
                        "attempts",
                        &attempt,
                        "jobs",
                    ],
                    &[("per_page", "100"), ("page", &page)],
                    Auth::Installation(&token),
                    None,
                )
                .await?;
            if a.status != StatusCode::OK {
                return Err(upstream(a.status));
            }
            #[derive(Deserialize)]
            struct List {
                jobs: Vec<JobJson>,
            }
            let list: List = parse(&a)?;
            let n = list.jobs.len();
            seen += n;
            out.extend(
                list.jobs
                    .into_iter()
                    .filter(|j| matches!(j.conclusion.as_deref(), Some("failure" | "timed_out")))
                    .map(|j| Job {
                        id: j.id,
                        name: j.name,
                    }),
            );
            if n < 100 || seen >= MAX_JOBS {
                break;
            }
        }
        Ok(out)
    }

    async fn job_log(&self, repo: &RepoName, job_id: u64, max_bytes: usize) -> Result<Vec<u8>, GitHubError> {
        let inner = self.inner()?;
        let fetch = async {
            let token = inner.one_off_token(repo, json!({ "actions": "read" })).await?;
            let job = job_id.to_string();
            let mut url = inner.api.clone();
            url.path_segments_mut()
                .map_err(|()| GitHubError::Upstream { status: None })?
                .pop_if_empty()
                .extend(["repos", &repo.owner, &repo.name, "actions", "jobs", &job, "logs"]);
            // The client follows no redirect, so the token never reaches the
            // URL GitHub sends us to.
            let resp = inner
                .http
                .get(url)
                .bearer_auth(&token)
                .header("accept", "application/vnd.github+json")
                .header("x-github-api-version", &inner.api_version)
                .send()
                .await
                .map_err(|_| GitHubError::Upstream { status: None })?;
            if resp.status() != StatusCode::FOUND {
                return Err(upstream(resp.status()));
            }
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| Url::parse(v).ok())
                .filter(|u| log_location_allowed(u, &inner.api))
                .ok_or(GitHubError::Upstream { status: Some(302) })?;
            // The address is a signed URL that reads the log: an error is
            // logged without it.
            let log = inner.http.get(location).send().await.map_err(|e| {
                tracing::info!(error = %e.without_url(), "github: the job log's download failed");
                GitHubError::Upstream { status: None }
            })?;
            if !log.status().is_success() {
                tracing::info!(
                    status = log.status().as_u16(),
                    "github: the job log's download failed"
                );
                return Err(upstream(log.status()));
            }
            read_tail(log, MAX_LOG_READ, max_bytes).await.map_err(|e| {
                tracing::info!(error = %e.without_url(), "github: the job log's download failed");
                GitHubError::Upstream { status: None }
            })
        };
        tokio::time::timeout(LOG_TIMEOUT, fetch)
            .await
            .unwrap_or(Err(GitHubError::Upstream { status: None }))
    }
}
