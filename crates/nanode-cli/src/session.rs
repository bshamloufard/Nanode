//! The Supabase session: signing in with a password, refreshing near
//! expiry, and keeping it in `session.json` (mode 0600).
//!
//! Refresh tokens are single use, so a refreshed session is written to
//! disk before it is used.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, bail};
use nanode_proto::Secret;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::config::{Settings, write_private};

/// A session is refreshed when it expires within this long.
pub const REFRESH_MARGIN: Duration = Duration::from_secs(60);

/// A signed-in session as stored.
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    /// The access token (a JWT) sent to the control plane.
    pub access_token: String,
    /// The refresh token; only ever sent to Supabase.
    pub refresh_token: String,
    /// When the access token expires, in Unix seconds.
    pub expires_at: i64,
    /// The user.
    pub user_id: Uuid,
    /// Their email.
    pub email: String,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("user_id", &self.user_id)
            .field("email", &self.email)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Seconds until the access token expires (negative once it has).
    pub fn expires_in(&self) -> i64 {
        self.expires_at - chrono::Utc::now().timestamp()
    }

    /// Whether it should be refreshed before use.
    pub fn near_expiry(&self) -> bool {
        self.expires_in() <= REFRESH_MARGIN.as_secs() as i64
    }
}

/// Talks to Supabase Auth and owns the stored session.
#[derive(Debug)]
pub struct Sessions {
    http: reqwest::Client,
    path: PathBuf,
    auth: Option<(Url, String)>,
    current: Option<Session>,
}

impl Sessions {
    /// Loads the stored session, if any.
    pub fn load(settings: &Settings, http: reqwest::Client) -> anyhow::Result<Self> {
        let path = settings.session_path();
        let current = match std::fs::read(&path) {
            Ok(bytes) => Some(
                serde_json::from_slice(&bytes)
                    .with_context(|| format!("{} is not a session; sign in again", path.display()))?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Self {
            http,
            path,
            auth: settings
                .supabase()
                .ok()
                .map(|(url, key)| (url.clone(), key.to_owned())),
            current,
        })
    }

    /// The stored session, without refreshing it.
    pub fn current(&self) -> Option<&Session> {
        self.current.as_ref()
    }

    fn auth(&self) -> anyhow::Result<(&Url, &str)> {
        self.auth
            .as_ref()
            .map(|(u, k)| (u, k.as_str()))
            .context("SUPABASE_URL and SUPABASE_PUBLISHABLE_KEY must be set")
    }

    /// Signs in with an email and password and stores the session.
    pub async fn login(&mut self, email: &str, password: &str) -> anyhow::Result<&Session> {
        let body = serde_json::json!({ "email": email, "password": password });
        let session = self.token_request("password", &body).await?;
        self.store(session)
    }

    /// An access token, refreshed first when it is near expiry.
    pub async fn access_token(&mut self) -> anyhow::Result<Secret> {
        let near = self
            .current
            .as_ref()
            .context("not signed in: run `nanode login`")?
            .near_expiry();
        if near {
            self.refresh().await?;
        }
        let session = self
            .current
            .as_ref()
            .context("not signed in: run `nanode login`")?;
        Ok(Secret::new(session.access_token.clone()))
    }

    /// Exchanges the refresh token for a new session and stores it.
    pub async fn refresh(&mut self) -> anyhow::Result<&Session> {
        let refresh_token = self
            .current
            .as_ref()
            .context("not signed in: run `nanode login`")?
            .refresh_token
            .clone();
        let body = serde_json::json!({ "refresh_token": refresh_token });
        let session = self
            .token_request("refresh_token", &body)
            .await
            .context("refreshing the session (sign in again with `nanode login`)")?;
        self.store(session)
    }

    /// Ends the session at Supabase (best effort) and forgets it.
    pub async fn logout(&mut self) -> anyhow::Result<()> {
        if let (Some(session), Ok((url, key))) = (&self.current, self.auth()) {
            let endpoint = url.join("auth/v1/logout?scope=local")?;
            let _ = self
                .http
                .post(endpoint)
                .header("apikey", key)
                .bearer_auth(&session.access_token)
                .send()
                .await;
        }
        self.current = None;
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("removing {}", self.path.display())),
        }
    }

    fn store(&mut self, session: Session) -> anyhow::Result<&Session> {
        let bytes = serde_json::to_vec_pretty(&session)?;
        write_private(&self.path, &bytes)?;
        Ok(self.current.insert(session))
    }

    async fn token_request(&self, grant: &str, body: &Value) -> anyhow::Result<Session> {
        let (url, key) = self.auth()?;
        let mut endpoint = url.join("auth/v1/token")?;
        endpoint.query_pairs_mut().append_pair("grant_type", grant);
        let response = self
            .http
            .post(endpoint)
            .header("apikey", key)
            .json(body)
            .send()
            .await
            .context("reaching Supabase Auth")?;
        let status = response.status();
        let value: Value = response.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            // Auth's own body has `msg`; the gateway's has `message`.
            let why = value["msg"]
                .as_str()
                .or_else(|| value["message"].as_str())
                .or_else(|| value["error_description"].as_str())
                .unwrap_or("no reason given");
            bail!("Supabase Auth answered {status}: {why}");
        }
        let access_token = value["access_token"]
            .as_str()
            .context("no access_token in the session")?
            .to_owned();
        let refresh_token = value["refresh_token"]
            .as_str()
            .context("no refresh_token in the session")?
            .to_owned();
        let expires_at = match value["expires_at"].as_i64() {
            Some(at) => at,
            None => {
                chrono::Utc::now().timestamp()
                    + value["expires_in"].as_i64().context("no expiry in the session")?
            }
        };
        let user_id = value["user"]["id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .context("no user id in the session")?;
        Ok(Session {
            access_token,
            refresh_token,
            expires_at,
            user_id,
            email: value["user"]["email"].as_str().unwrap_or_default().to_owned(),
        })
    }
}
