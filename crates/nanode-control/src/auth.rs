//! Verifying the clients' Supabase access tokens (client-protocol.md,
//! Authentication): the signature against the project's JWKS (ES256 or
//! RS256), or the legacy shared secret (HS256) when one is configured;
//! `exp`, `iss`, and `aud`. The key set is cached and fetched again when a
//! token names an unknown `kid`, at most once a minute, and before any use
//! once it is ten minutes old, so a key the project removes stops being
//! trusted within ten minutes. Nothing is fetched while no token arrives.
//! If that fetch fails the old set stays in use and the fetch is retried
//! at most once a minute.
//!
//! A token that verifies is then held against the operator's list of who
//! may use the service ([`AllowedUsers`]): an anonymous sign-in
//! (`is_anonymous`) is never allowed, and anyone else only by their user id
//! (`sub`) or email (`email`), as Supabase Auth names those claims.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use jsonwebtoken::jwk::{AlgorithmParameters, Jwk, KeyAlgorithm};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;
use tokio::sync::{Mutex, RwLock};
use url::Url;
use uuid::Uuid;

use crate::config::AuthConfig;

/// The shortest time between two fetches of the key set.
pub const JWKS_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

/// The oldest key set used without fetching it again.
pub const JWKS_MAX_AGE: Duration = Duration::from_secs(600);

/// Leeway on `exp`, for clock skew.
const LEEWAY_SECS: u64 = 30;

/// A verified user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthUser {
    /// From `sub`.
    pub user_id: Uuid,
    /// From `exp`.
    pub expires_at: DateTime<Utc>,
    /// From `iat`, when the token has one.
    pub issued_at: Option<DateTime<Utc>>,
}

/// Why a token was refused. The caller answers 401 or closes with 4401 for
/// all of them; the variant is for the log.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// No token.
    #[error("missing token")]
    Missing,
    /// Not a JWT, or an algorithm this service does not accept.
    #[error("malformed or unsupported token")]
    Malformed,
    /// No key for the token's `kid`.
    #[error("unknown signing key")]
    UnknownKey,
    /// Signature, expiry, issuer or audience wrong.
    #[error("invalid token: {0}")]
    Invalid(String),
    /// The key set could not be fetched.
    #[error("key set unavailable")]
    KeysUnavailable,
    /// A valid token for a user the operator does not let in, or for an
    /// anonymous sign-in. Answered 403 `not_allowed`, or closed with 4403,
    /// unlike the others.
    #[error("user not allowed")]
    NotAllowed,
}

#[derive(Debug, Deserialize)]
struct Claims {
    sub: String,
    exp: i64,
    #[serde(default)]
    iat: Option<i64>,
    /// Empty for a user without one (a phone or anonymous sign-in).
    #[serde(default)]
    email: Option<String>,
    /// Absent counts as false.
    #[serde(default)]
    is_anonymous: Option<bool>,
}

/// Who may use the service (`NANODE_ALLOWED_USERS`): a comma-separated list
/// of emails, compared without regard to case with the token's `email`,
/// and user ids, compared with `sub`; or `*` alone, anyone who can sign in.
/// Anonymous sign-ins are refused either way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowedUsers {
    /// `*`.
    Anyone,
    /// Only these.
    Listed {
        /// Lower-cased.
        emails: BTreeSet<String>,
        /// User ids.
        ids: BTreeSet<Uuid>,
    },
}

impl AllowedUsers {
    /// Read the setting. `Err(None)`: it names no one; `Err(Some(why))`: an
    /// entry is neither an email nor a user id, or `*` is not alone.
    pub fn parse(value: &str) -> Result<Self, Option<String>> {
        let entries: Vec<&str> = value
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .collect();
        if entries.is_empty() {
            return Err(None);
        }
        if entries.contains(&"*") {
            return if entries.len() == 1 {
                Ok(Self::Anyone)
            } else {
                Err(Some("* lets in anyone and must be the only entry".to_owned()))
            };
        }
        let (mut emails, mut ids) = (BTreeSet::new(), BTreeSet::new());
        for (i, entry) in entries.iter().enumerate() {
            if let Ok(id) = Uuid::parse_str(entry) {
                ids.insert(id);
            } else if entry.contains('@') && !entry.contains(char::is_whitespace) {
                emails.insert(entry.to_lowercase());
            } else {
                // The position, not the value: the check never prints one.
                return Err(Some(format!("entry {} is neither an email nor a user id", i + 1)));
            }
        }
        Ok(Self::Listed { emails, ids })
    }

    /// Whether a non-anonymous user with this id and email may use the
    /// service.
    pub fn allows(&self, user_id: Uuid, email: Option<&str>) -> bool {
        match self {
            Self::Anyone => true,
            Self::Listed { emails, ids } => {
                ids.contains(&user_id)
                    || email
                        .map(str::trim)
                        .filter(|e| !e.is_empty())
                        .is_some_and(|e| emails.contains(&e.to_lowercase()))
            }
        }
    }
}

struct KeySet {
    keys: HashMap<String, (DecodingKey, Algorithm)>,
    /// When the set was last fetched successfully.
    fetched_at: Option<Instant>,
}

/// Verifies access tokens. Cheap to share behind an `Arc`.
pub struct Verifier {
    config: AuthConfig,
    http: reqwest::Client,
    keys: RwLock<KeySet>,
    /// Held while fetching; holds when the last fetch started.
    fetching: Mutex<Option<Instant>>,
    /// `JWKS_REFRESH_INTERVAL`, shorter in tests.
    min_interval: Duration,
    /// `JWKS_MAX_AGE`, shorter in tests.
    max_age: Duration,
}

impl std::fmt::Debug for Verifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Verifier")
            .field("issuer", &self.config.issuer)
            .finish_non_exhaustive()
    }
}

/// The algorithm a key is for: its `alg`, or what its type implies.
fn key_algorithm(jwk: &Jwk) -> Option<Algorithm> {
    match jwk.common.key_algorithm {
        Some(KeyAlgorithm::ES256) => return Some(Algorithm::ES256),
        Some(KeyAlgorithm::RS256) => return Some(Algorithm::RS256),
        Some(_) => return None,
        None => {}
    }
    match &jwk.algorithm {
        AlgorithmParameters::EllipticCurve(_) => Some(Algorithm::ES256),
        AlgorithmParameters::RSA(_) => Some(Algorithm::RS256),
        _ => None,
    }
}

/// Read a key set, keeping the ES256 and RS256 keys that have a `kid` and
/// skipping any key that does not parse.
fn parse_key_set(body: &serde_json::Value) -> HashMap<String, (DecodingKey, Algorithm)> {
    let mut out = HashMap::new();
    let Some(keys) = body.get("keys").and_then(|k| k.as_array()) else {
        return out;
    };
    for raw in keys {
        let Ok(jwk) = serde_json::from_value::<Jwk>(raw.clone()) else {
            continue;
        };
        let (Some(kid), Some(alg)) = (jwk.common.key_id.clone(), key_algorithm(&jwk)) else {
            continue;
        };
        if !matches!(alg, Algorithm::ES256 | Algorithm::RS256) {
            continue;
        }
        if let Ok(key) = DecodingKey::from_jwk(&jwk) {
            out.insert(kid, (key, alg));
        }
    }
    out
}

impl Verifier {
    /// A verifier for these settings; `http` fetches the key set.
    pub fn new(config: AuthConfig, http: reqwest::Client) -> Self {
        Self {
            config,
            http,
            keys: RwLock::new(KeySet {
                keys: HashMap::new(),
                fetched_at: None,
            }),
            fetching: Mutex::new(None),
            min_interval: JWKS_REFRESH_INTERVAL,
            max_age: JWKS_MAX_AGE,
        }
    }

    /// The same with other intervals, for tests.
    #[cfg(test)]
    fn with_intervals(mut self, min_interval: Duration, max_age: Duration) -> Self {
        self.min_interval = min_interval;
        self.max_age = max_age;
        self
    }

    /// The key set's URL.
    pub fn jwks_url(&self) -> &Url {
        &self.config.jwks_url
    }

    /// Fetch the key set if the last fetch is older than a minute (or none
    /// was made). Concurrent callers wait for one fetch.
    async fn refresh(&self) -> Result<(), AuthError> {
        let mut last = self.fetching.lock().await;
        if last.is_some_and(|t| t.elapsed() < self.min_interval) {
            return Ok(());
        }
        *last = Some(Instant::now());
        let response = self
            .http
            .get(self.config.jwks_url.clone())
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(error = %e, "fetching the key set failed");
                AuthError::KeysUnavailable
            })?;
        if !response.status().is_success() {
            tracing::warn!(status = %response.status(), "fetching the key set failed");
            return Err(AuthError::KeysUnavailable);
        }
        let body: serde_json::Value = response.json().await.map_err(|_| AuthError::KeysUnavailable)?;
        let keys = parse_key_set(&body);
        tracing::debug!(keys = keys.len(), "key set fetched");
        *self.keys.write().await = KeySet {
            keys,
            fetched_at: Some(Instant::now()),
        };
        Ok(())
    }

    async fn key_for(&self, kid: &str) -> Result<(DecodingKey, Algorithm), AuthError> {
        let (found, fresh) = {
            let set = self.keys.read().await;
            let fresh = set.fetched_at.is_some_and(|t| t.elapsed() < self.max_age);
            (set.keys.get(kid).cloned(), fresh)
        };
        match found {
            Some(found) if fresh => return Ok(found),
            // Too old: fetch again, but keep using the old set if that
            // fails.
            Some(_) => {
                let _ = self.refresh().await;
            }
            None => self.refresh().await?,
        }
        self.keys
            .read()
            .await
            .keys
            .get(kid)
            .cloned()
            .ok_or(AuthError::UnknownKey)
    }

    /// Verify a token and name its user, if the user may use the service
    /// ([`AuthError::NotAllowed`] otherwise).
    pub async fn verify(&self, token: &str) -> Result<AuthUser, AuthError> {
        if token.is_empty() {
            return Err(AuthError::Missing);
        }
        let header = decode_header(token).map_err(|_| AuthError::Malformed)?;
        let (key, alg) = match header.alg {
            Algorithm::HS256 => {
                let secret = self
                    .config
                    .legacy_hs256_secret
                    .as_ref()
                    .ok_or(AuthError::Malformed)?;
                let key =
                    DecodingKey::from_secret(secret.expose().as_bytes()).map_err(|_| AuthError::Malformed)?;
                (key, Algorithm::HS256)
            }
            Algorithm::ES256 | Algorithm::RS256 => {
                let kid = header.kid.as_deref().ok_or(AuthError::UnknownKey)?;
                let (key, alg) = self.key_for(kid).await?;
                if alg != header.alg {
                    return Err(AuthError::Invalid("algorithm does not match the key".into()));
                }
                (key, alg)
            }
            _ => return Err(AuthError::Malformed),
        };
        let mut validation = Validation::new(alg);
        validation.set_audience(&[&self.config.audience]);
        validation.set_issuer(&[&self.config.issuer]);
        validation.leeway = LEEWAY_SECS;
        validation.validate_exp = true;
        validation.set_required_spec_claims(&["exp", "sub", "iss", "aud"]);
        let data =
            decode::<Claims>(token, &key, &validation).map_err(|e| AuthError::Invalid(e.to_string()))?;
        let user_id =
            Uuid::parse_str(&data.claims.sub).map_err(|_| AuthError::Invalid("sub is not a UUID".into()))?;
        let expires_at = DateTime::from_timestamp(data.claims.exp, 0).ok_or(AuthError::Malformed)?;
        let issued_at = data.claims.iat.and_then(|t| DateTime::from_timestamp(t, 0));
        if data.claims.is_anonymous == Some(true)
            || !self
                .config
                .allowed_users
                .allows(user_id, data.claims.email.as_deref())
        {
            return Err(AuthError::NotAllowed);
        }
        Ok(AuthUser {
            user_id,
            expires_at,
            issued_at,
        })
    }
}

/// The token of an `Authorization: Bearer` header.
pub fn bearer(headers: &axum::http::HeaderMap) -> Option<&str> {
    let value = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

#[cfg(test)]
mod tests;
