//! The App's own token and the installation tokens made with it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Inner, cache_key, check_name, parse, upstream};
use crate::config::GitHubAppConfig;
use crate::seams::{GitHubError, InstallationToken, RepoName};
use crate::sync::lock;

/// How long before expiry a cached installation token is replaced.
const TOKEN_MARGIN: chrono::Duration = chrono::Duration::minutes(5);
/// How long the App's JWT is good for: GitHub takes at most ten minutes.
const JWT_LIFE_SECS: i64 = 9 * 60;
/// How long it is used: signing one is about a millisecond of work.
const JWT_USE: Duration = Duration::from_secs(5 * 60);

/// The App's identity: what signs its JWT.
pub(super) struct AppKey {
    issuer: String,
    key: EncodingKey,
    /// The JWT in use, and until when it is.
    jwt: Mutex<Option<(String, Instant)>>,
}

#[derive(Serialize)]
struct AppClaims<'a> {
    iat: i64,
    exp: i64,
    iss: &'a str,
}

impl AppKey {
    /// The key of a configured App; `NotConfigured`, and logged, when it is
    /// not an RSA PEM key.
    pub(super) fn new(app: &GitHubAppConfig) -> Result<Self, GitHubError> {
        let key = EncodingKey::from_rsa_pem(app.private_key.expose().as_bytes()).map_err(|e| {
            tracing::error!(error = %e, "GITHUB_APP_PRIVATE_KEY is not an RSA private key in PEM");
            GitHubError::NotConfigured
        })?;
        Ok(Self {
            issuer: app.client_id.clone().unwrap_or_else(|| app.app_id.clone()),
            key,
            jwt: Mutex::new(None),
        })
    }

    /// The App's JWT, signed anew when the last one is [`JWT_USE`] old.
    pub(super) fn jwt(&self) -> Result<String, GitHubError> {
        let mut kept = lock(&self.jwt);
        if let Some((jwt, until)) = &*kept
            && Instant::now() < *until
        {
            return Ok(jwt.clone());
        }
        let now = Utc::now().timestamp();
        let claims = AppClaims {
            iat: now - 60,
            exp: now + JWT_LIFE_SECS,
            iss: &self.issuer,
        };
        let jwt = jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key).map_err(|e| {
            tracing::error!(error = %e, "github: cannot sign the App JWT");
            GitHubError::NotConfigured
        })?;
        *kept = Some((jwt.clone(), Instant::now() + JWT_USE));
        Ok(jwt)
    }
}

/// The git tokens in use, by repository. Each slot is locked while its
/// token is fetched.
pub(super) type Tokens = Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<CachedToken>>>>>;

pub(super) struct CachedToken {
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

/// What GitHub answers to a request for a token.
#[derive(Deserialize)]
struct Minted {
    token: String,
    expires_at: DateTime<Utc>,
}

impl Inner {
    /// The installation GitHub reports for the repository, if any.
    pub(super) async fn installation_id(&self, repo: &RepoName) -> Result<Option<u64>, GitHubError> {
        let a = self
            .send(
                Method::GET,
                &["repos", &repo.owner, &repo.name, "installation"],
                &[],
                &self.app.jwt()?,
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

    /// The repository's installation token, from the cache unless it is
    /// within five minutes of expiry or `fresh` is asked for.
    pub(super) async fn token(&self, repo: &RepoName, fresh: bool) -> Result<InstallationToken, GitHubError> {
        check_name(repo)?;
        let slot = {
            let mut map = lock(&self.tokens);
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
        let minted = self.mint_for_git(repo).await?;
        let token = minted.installation_token();
        *cached = Some(minted);
        Ok(token)
    }

    /// A token for git and pull requests in this one repository, through
    /// the installation GitHub reports for it.
    async fn mint_for_git(&self, repo: &RepoName) -> Result<CachedToken, GitHubError> {
        let installation_id = self
            .installation_id(repo)
            .await?
            .ok_or(GitHubError::NotAccessible)?;
        // Exactly these two; never `workflows` (module docs).
        let permissions = json!({ "contents": "write", "pull_requests": "write" });
        let minted = self.mint_for(installation_id, repo, permissions).await?;
        Ok(CachedToken {
            token: minted.token,
            installation_id,
            expires_at: minted.expires_at,
        })
    }

    /// A token for this one call: for the repository alone with
    /// `permissions`, through its installation.
    pub(super) async fn one_off_token(
        &self,
        installation_id: u64,
        repo: &RepoName,
        permissions: Value,
    ) -> Result<String, GitHubError> {
        check_name(repo)?;
        Ok(self.mint_for(installation_id, repo, permissions).await?.token)
    }

    /// A token for this one call that reads the repository's CI runs, through
    /// the installation GitHub reports for it.
    pub(super) async fn actions_token(&self, repo: &RepoName) -> Result<String, GitHubError> {
        check_name(repo)?;
        let installation_id = self
            .installation_id(repo)
            .await?
            .ok_or(GitHubError::NotAccessible)?;
        self.one_off_token(installation_id, repo, json!({ "actions": "read" }))
            .await
    }

    /// A token for this one call that lists the installation's
    /// repositories; `None` when the installation is gone.
    pub(super) async fn listing_token(&self, installation_id: u64) -> Result<Option<String>, GitHubError> {
        let body = json!({ "permissions": { "metadata": "read" } });
        Ok(self
            .mint(installation_id, &body)
            .await?
            .map(|minted| minted.token))
    }

    async fn mint_for(
        &self,
        installation_id: u64,
        repo: &RepoName,
        permissions: Value,
    ) -> Result<Minted, GitHubError> {
        let body = json!({ "repositories": [repo.name], "permissions": permissions });
        self.mint(installation_id, &body)
            .await?
            .ok_or(GitHubError::NotAccessible)
    }

    /// `POST /app/installations/{id}/access_tokens`; `None` when GitHub
    /// says the installation or a repository is not there.
    async fn mint(&self, installation_id: u64, body: &Value) -> Result<Option<Minted>, GitHubError> {
        let id = installation_id.to_string();
        let a = self
            .send(
                Method::POST,
                &["app", "installations", &id, "access_tokens"],
                &[],
                &self.app.jwt()?,
                Some(body),
            )
            .await?;
        match a.status {
            StatusCode::CREATED | StatusCode::OK => Ok(Some(parse(&a)?)),
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => Ok(None),
            s => Err(upstream(s)),
        }
    }
}

#[cfg(test)]
mod tests {
    use nanode_proto::Secret;

    use super::*;

    #[test]
    fn the_apps_jwt_is_used_for_five_minutes_and_then_signed_anew() {
        let app = AppKey::new(&GitHubAppConfig {
            app_id: "12345".to_owned(),
            client_id: None,
            slug: None,
            private_key: Secret::new(crate::github::tests::keys().pkcs8),
            webhook_secret: None,
        })
        .unwrap();
        let used_for = |left| *lock(&app.jwt) = Some(("kept".to_owned(), Instant::now() + left));
        used_for(JWT_USE);
        assert_eq!(app.jwt().unwrap(), "kept");
        used_for(Duration::ZERO);
        assert_ne!(app.jwt().unwrap(), "kept");
        let until = lock(&app.jwt).as_ref().unwrap().1;
        assert!(until > Instant::now() && until <= Instant::now() + JWT_USE);
    }
}
