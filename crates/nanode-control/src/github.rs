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
//! Tokens are opaque, of any length, and never logged. Failures carry
//! GitHub's status, never a token or a response body.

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
use crate::seams::{GitHubApi, GitHubError, InstallationToken, NewPullRequest, PullRequest, RepoName};

#[cfg(test)]
mod tests;

/// How long before expiry a cached installation token is replaced.
const TOKEN_MARGIN: chrono::Duration = chrono::Duration::minutes(5);
/// How long a default branch is cached.
const BRANCH_TTL: Duration = Duration::from_secs(300);
/// Longest GitHub message passed on in [`GitHubError::Rejected`].
const MAX_MESSAGE: usize = 500;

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

impl CachedToken {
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
        let bytes = resp.bytes().await.map_err(|_| GitHubError::Upstream {
            status: Some(status.as_u16()),
        })?;
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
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

    /// The repository's installation token, from the cache unless it is
    /// within five minutes of expiry or `fresh` is asked for.
    async fn token(&self, repo: &RepoName, fresh: bool) -> Result<InstallationToken, GitHubError> {
        check_name(repo)?;
        let slot = {
            let mut map = self
                .tokens
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(map.entry(cache_key(repo)).or_default())
        };
        // One fetch per repository at a time; others wait for its result.
        let mut cached = slot.lock().await;
        if !fresh
            && let Some(c) = cached
                .as_ref()
                .filter(|c| Utc::now() + TOKEN_MARGIN < c.expires_at)
        {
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
                inner
                    .branches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(key, (branch.clone(), Instant::now()));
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
}
