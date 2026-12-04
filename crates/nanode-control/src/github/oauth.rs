//! Reading, as the GitHub user, who they are and what they can push to
//! (client-protocol.md, Linking GitHub, step 2; decision 0019, rules 1
//! and 4).
//!
//! From GitHub's documentation:
//!
//! - "Generating a user access token for a GitHub App": the code is
//!   exchanged with `POST https://github.com/login/oauth/access_token`,
//!   parameters `client_id`, `client_secret`, `code`, `redirect_uri`. The
//!   answer is JSON when `Accept: application/json` is sent ("Authorizing
//!   OAuth apps"), and a refused code is still a 200, with an `error` field
//!   ("Troubleshooting OAuth app access token request errors").
//! - "REST API endpoints for GitHub App installations": `GET
//!   /user/installations` and `GET /user/installations/{id}/repositories`
//!   take the user's token, are paged with `per_page` (at most 100) and
//!   `page`, and give each repository's `permissions` for that user.
//! - "REST API endpoints for users": `GET /user` gives `login` and `id`.
//!
//! The token lives in this module's stack for the reading and is dropped:
//! never stored, logged or put in an error. The client follows no
//! redirect, so neither the client secret nor the token goes anywhere else.

use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;
use url::Url;

use crate::store::{FoundInstallation, FoundLink, FoundRepo};

/// Most installations read.
pub const MAX_INSTALLATIONS: usize = 100;
/// Most repositories read, over all installations.
pub const MAX_REPOS: usize = 5000;
/// How long the whole reading may take.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest answer read from GitHub; a longer one fails the reading. A
/// page of 100 repositories with their permissions is far smaller.
pub const MAX_ANSWER: usize = 1024 * 1024;
const PER_PAGE: usize = 100;

/// Why nothing was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// GitHub refused the code, or did not answer as expected.
    Failed,
    /// The user reaches more than [`MAX_INSTALLATIONS`] installations or
    /// [`MAX_REPOS`] repositories.
    TooMany,
}

/// What the reading needs.
pub struct OAuthApp<'a> {
    /// The client following no redirect.
    pub http: &'a reqwest::Client,
    /// `https://github.com` (`GITHUB_GIT_URL`).
    pub web: &'a Url,
    /// `https://api.github.com` (`GITHUB_API_URL`).
    pub api: &'a Url,
    /// `X-GitHub-Api-Version`.
    pub api_version: &'a str,
    /// The App's client id.
    pub client_id: &'a str,
    /// The App's client secret.
    pub client_secret: &'a str,
    /// The callback, exactly as given to the authorise URL.
    pub redirect_uri: &'a str,
}

/// A GitHub user token. Not `Debug`, not `Clone`, not `Display`.
struct UserToken(String);

/// Exchange `code` and read who the user is and the repositories they can
/// push to, within [`READ_TIMEOUT`].
pub async fn read_link(app: &OAuthApp<'_>, code: &str) -> Result<FoundLink, ReadError> {
    tokio::time::timeout(READ_TIMEOUT, async {
        let token = exchange(app, code).await?;
        read_as_user(app, &token).await
    })
    .await
    .unwrap_or(Err(ReadError::Failed))
}

fn join(base: &Url, path: &[&str]) -> Result<Url, ReadError> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| ReadError::Failed)?
        .pop_if_empty()
        .extend(path);
    Ok(url)
}

async fn exchange(app: &OAuthApp<'_>, code: &str) -> Result<UserToken, ReadError> {
    let url = join(app.web, &["login", "oauth", "access_token"])?;
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", app.client_id)
        .append_pair("client_secret", app.client_secret)
        .append_pair("code", code)
        .append_pair("redirect_uri", app.redirect_uri)
        .finish();
    let resp = app
        .http
        .post(url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .map_err(|_| {
            tracing::warn!("github linking: the code exchange failed to connect");
            ReadError::Failed
        })?;
    if resp.status() != StatusCode::OK {
        tracing::warn!(
            status = resp.status().as_u16(),
            "github linking: the code exchange failed"
        );
        return Err(ReadError::Failed);
    }
    #[derive(Deserialize)]
    struct Answer {
        access_token: Option<String>,
        error: Option<String>,
    }
    let answer: Answer = read_json(resp).await?;
    match (answer.access_token, answer.error) {
        (Some(token), None) if !token.is_empty() => Ok(UserToken(token)),
        (_, error) => {
            // GitHub's error names are fixed words, safe to log.
            let error: String = error
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .take(60)
                .collect();
            tracing::info!(%error, "github linking: GitHub refused the code");
            Err(ReadError::Failed)
        }
    }
}

async fn get<T: for<'de> Deserialize<'de>>(
    app: &OAuthApp<'_>,
    token: &UserToken,
    path: &[&str],
    page: Option<usize>,
) -> Result<T, ReadError> {
    let mut url = join(app.api, path)?;
    if let Some(page) = page {
        url.query_pairs_mut()
            .append_pair("per_page", &PER_PAGE.to_string())
            .append_pair("page", &page.to_string());
    }
    let resp = app
        .http
        .get(url)
        .bearer_auth(&token.0)
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", app.api_version)
        .send()
        .await
        .map_err(|_| {
            tracing::warn!(path = %path.first().copied().unwrap_or(""), "github linking: request failed");
            ReadError::Failed
        })?;
    if resp.status() != StatusCode::OK {
        tracing::warn!(
            status = resp.status().as_u16(),
            "github linking: GitHub did not answer 200"
        );
        return Err(ReadError::Failed);
    }
    read_json(resp).await.inspect_err(|_| {
        tracing::warn!("github linking: unexpected answer shape or size");
    })
}

/// An answer's body as JSON, read up to [`MAX_ANSWER`] bytes: a longer
/// body, or one that is not `T`, fails.
async fn read_json<T: for<'de> Deserialize<'de>>(resp: reqwest::Response) -> Result<T, ReadError> {
    use futures_util::StreamExt as _;
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ReadError::Failed)?;
        if body.len() + chunk.len() > MAX_ANSWER {
            return Err(ReadError::Failed);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| ReadError::Failed)
}

async fn read_as_user(app: &OAuthApp<'_>, token: &UserToken) -> Result<FoundLink, ReadError> {
    #[derive(Deserialize)]
    struct User {
        login: String,
        id: i64,
    }
    let user: User = get(app, token, &["user"], None).await?;

    #[derive(Deserialize)]
    struct Account {
        login: String,
    }
    #[derive(Deserialize)]
    struct Installation {
        id: i64,
        account: Option<Account>,
    }
    #[derive(Deserialize)]
    struct Installations {
        installations: Vec<Installation>,
    }
    let mut installations = Vec::new();
    for page in 1.. {
        let list: Installations = get(app, token, &["user", "installations"], Some(page)).await?;
        let n = list.installations.len();
        installations.extend(list.installations);
        if installations.len() > MAX_INSTALLATIONS {
            return Err(ReadError::TooMany);
        }
        if n < PER_PAGE {
            break;
        }
    }

    #[derive(Deserialize, Default)]
    struct Permissions {
        #[serde(default)]
        push: bool,
    }
    #[derive(Deserialize)]
    struct Repo {
        id: i64,
        full_name: String,
        #[serde(default)]
        permissions: Option<Permissions>,
    }
    #[derive(Deserialize)]
    struct Repos {
        repositories: Vec<Repo>,
    }
    let mut read = 0;
    let mut found = Vec::new();
    for inst in installations {
        let id = inst.id.to_string();
        let mut repos = Vec::new();
        for page in 1.. {
            let list: Repos = get(
                app,
                token,
                &["user", "installations", &id, "repositories"],
                Some(page),
            )
            .await?;
            let n = list.repositories.len();
            read += n;
            if read > MAX_REPOS {
                return Err(ReadError::TooMany);
            }
            repos.extend(
                list.repositories
                    .into_iter()
                    .filter(|r| r.permissions.as_ref().is_some_and(|p| p.push))
                    .filter(|r| {
                        r.full_name
                            .split_once('/')
                            .is_some_and(|(o, n)| super::valid_owner(o) && super::valid_repo_name(n))
                    })
                    .map(|r| FoundRepo {
                        id: r.id,
                        full_name: r.full_name,
                    }),
            );
            if n < PER_PAGE {
                break;
            }
        }
        found.push(FoundInstallation {
            installation_id: inst.id,
            account: inst.account.map(|a| a.login).unwrap_or_default(),
            repos,
        });
    }
    Ok(FoundLink {
        github_user_id: user.id,
        github_login: user.login,
        installations: found,
    })
}
