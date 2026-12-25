//! A ChatGPT sign-in's tokens: asked for, refreshed and revoked.
//!
//! A refresh runs under the account row's lock: refresh tokens rotate, and
//! using one twice ends the sign-in, so only one refresh per account may
//! run.

use chrono::{DateTime, Duration as Span, Utc};
use nanode_proto::client::{ModelAccountKind, PlanStatus};
use nanode_proto::{ModelProvider, Secret};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::trimmed;
use crate::core::Core;
use crate::model_accounts::{CredentialError, PROVIDER_TIMEOUT, account_aad, open_credential};
use crate::seams::{ModelCredential, PaidBy, UserCredential};
use crate::secrets::KeyRing;
use crate::store::{AccountUpdate, ModelAccountRow};

/// The scope without which the plan cannot be used.
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// The resource the tokens are for: OpenAI's API, whatever address the
/// server calls it at.
pub(super) const RESOURCE: &str = "https://api.openai.com/v1";
/// A sign-in's access token is refreshed when less than this is left.
const REFRESH_AHEAD: Span = Span::minutes(5);

/// The tokens of a sign-in, as sealed.
#[derive(Serialize, Deserialize)]
pub(crate) struct Tokens {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
}

impl Tokens {
    pub(crate) fn parse(sealed: &Secret) -> Option<Self> {
        serde_json::from_str(sealed.expose()).ok()
    }

    pub(super) fn to_secret(&self) -> Secret {
        Secret::new(serde_json::to_string(self).unwrap_or_default())
    }
}

/// OpenAI's token answer.
#[derive(Deserialize)]
pub(super) struct TokenAnswer {
    pub(super) access_token: String,
    #[serde(default)]
    pub(super) refresh_token: Option<String>,
    #[serde(default)]
    pub(super) id_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    earliest_refresh_at: Option<serde_json::Value>,
}

impl TokenAnswer {
    pub(super) fn expires_at(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        now + Span::seconds(self.expires_in.unwrap_or(3600).clamp(60, 86_400))
    }

    /// `earliest_refresh_at`, as Unix seconds or an RFC 3339 time.
    pub(super) fn refresh_not_before(&self) -> Option<DateTime<Utc>> {
        match self.earliest_refresh_at.as_ref()? {
            serde_json::Value::Number(n) => DateTime::from_timestamp(n.as_i64()?, 0),
            serde_json::Value::String(s) => DateTime::parse_from_rfc3339(s).ok().map(|t| t.to_utc()),
            _ => None,
        }
    }

    pub(super) fn has_plan_scope(&self) -> bool {
        self.scope
            .as_deref()
            .is_some_and(|s| s.split_whitespace().any(|x| x == PLAN_SCOPE))
    }
}

/// Ask OpenAI's token endpoint for `grant`. An error does not name the
/// address.
pub(super) async fn ask_for_tokens(
    core: &Core,
    grant: &[(&str, &str)],
) -> Result<reqwest::Response, reqwest::Error> {
    core.model_accounts
        .http
        .post(format!(
            "{}/api/accounts/oauth/token",
            trimmed(&core.config.openai.auth_url)
        ))
        .form(grant)
        .timeout(PROVIDER_TIMEOUT)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
}

/// What one refresh came to.
enum Refreshed {
    Tokens(TokenAnswer),
    /// OpenAI no longer takes the refresh token: sign in again.
    Ended,
    /// No answer; try again at the next call.
    Failed,
}

async fn refresh(core: &Core, user_id: Uuid, client_id: &str, refresh_token: &str) -> Refreshed {
    let grant = [
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("resource", RESOURCE),
    ];
    let response = match ask_for_tokens(core, &grant).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(%user_id, error = %e, "refreshing a ChatGPT sign-in failed");
            return Refreshed::Failed;
        }
    };
    let status = response.status();
    // 400 or 401 from the token endpoint: `invalid_grant`, a reused or
    // expired refresh token, a revoked client. None of them gets better by
    // trying again.
    if status.as_u16() == 400 || status.as_u16() == 401 {
        tracing::info!(%user_id, status = status.as_u16(), "OpenAI ended a ChatGPT sign-in");
        return Refreshed::Ended;
    }
    if !status.is_success() {
        tracing::warn!(%user_id, status = status.as_u16(), "refreshing a ChatGPT sign-in had no answer");
        return Refreshed::Failed;
    }
    match response.json::<TokenAnswer>().await {
        Ok(answer) => Refreshed::Tokens(answer),
        Err(_) => Refreshed::Failed,
    }
}

fn on_plan(access_token: &str, row: &ModelAccountRow) -> UserCredential {
    UserCredential::Usable(ModelCredential {
        secret: Secret::new(access_token),
        paid_by: PaidBy::Plan,
        stored: Some(row.sealed.nonce.clone()),
    })
}

/// Whether the access token is good for a call: more than five minutes are
/// left, or some are and OpenAI's earliest refresh has not come.
fn is_fresh(row: &ModelAccountRow, now: DateTime<Utc>) -> bool {
    let expires = row.access_expires_at.unwrap_or(now);
    expires - now > REFRESH_AHEAD || (row.refresh_not_before.is_some_and(|t| t > now) && expires > now)
}

/// The stored access token as a call's credential, when it is good for one.
/// `secret` is the row's, opened.
pub(in crate::model_accounts) fn stored_token(
    row: &ModelAccountRow,
    secret: &Secret,
) -> Option<UserCredential> {
    if !is_fresh(row, Utc::now()) {
        return None;
    }
    Some(on_plan(&Tokens::parse(secret)?.access_token, row))
}

/// A ChatGPT account's access token, refreshed. The refresh runs with the
/// account's row locked and reads the row again under the lock, so a second
/// caller waits and then uses what the first stored.
pub(in crate::model_accounts) async fn refreshed_token(
    core: &Core,
    ring: &KeyRing,
    user_id: Uuid,
) -> Result<UserCredential, CredentialError> {
    let outcome = core
        .store
        .with_model_account_locked(
            user_id,
            ModelProvider::Openai.as_str(),
            ModelAccountKind::Chatgpt.as_str(),
            |row| async move {
            let provider = ModelProvider::Openai;
            match row.standing(Utc::now()) {
                (PlanStatus::NeedsSignIn, _) => return (AccountUpdate::Keep, Ok(UserCredential::Refused)),
                // Found used up by another call while this one waited.
                (PlanStatus::Limited, Some(resets_at)) => {
                    return (AccountUpdate::Keep, Ok(UserCredential::Limited { resets_at }));
                }
                _ => {}
            }
            let Some(tokens) =
                open_credential(ring, user_id, &provider, ModelAccountKind::Chatgpt.as_str(), &row.sealed).and_then(|s| Tokens::parse(&s))
            else {
                return (AccountUpdate::NeedsSignIn, Ok(UserCredential::Refused));
            };
            let now = Utc::now();
            if is_fresh(&row, now) {
                // Refreshed by another call while this one waited.
                return (
                    AccountUpdate::Keep,
                    Ok(on_plan(&tokens.access_token, &row)),
                );
            }
            let Some(client_id) = row.client_id.as_deref() else {
                return (AccountUpdate::NeedsSignIn, Ok(UserCredential::Refused));
            };
            match refresh(core, user_id, client_id, &tokens.refresh_token).await {
                Refreshed::Tokens(answer) => {
                    let new = Tokens {
                        access_token: answer.access_token.clone(),
                        // Rotated: the old one no longer works.
                        refresh_token: answer.refresh_token.clone().unwrap_or(tokens.refresh_token),
                    };
                    let sealed = match ring
                        .seal_with(
                            &account_aad(user_id, &provider, ModelAccountKind::Chatgpt.as_str()),
                            new.to_secret().expose(),
                        )
                    {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::error!(%user_id, error = %e, "sealing refreshed ChatGPT tokens failed");
                            return (AccountUpdate::Keep, Err(CredentialError::Refresh));
                        }
                    };
                    let credential = UserCredential::Usable(ModelCredential {
                        secret: Secret::new(new.access_token),
                        paid_by: PaidBy::Plan,
                        stored: Some(sealed.nonce.clone()),
                    });
                    tracing::debug!(%user_id, "ChatGPT sign-in refreshed");
                    (
                        AccountUpdate::Tokens {
                            sealed,
                            access_expires_at: answer.expires_at(now),
                            refresh_not_before: answer.refresh_not_before(),
                        },
                        Ok(credential),
                    )
                }
                Refreshed::Ended => (AccountUpdate::NeedsSignIn, Ok(UserCredential::Refused)),
                Refreshed::Failed if row.access_expires_at.is_some_and(|t| t > now) => {
                    // Not expired yet: use it, and refresh at a later call.
                    (
                        AccountUpdate::Keep,
                        Ok(on_plan(&tokens.access_token, &row)),
                    )
                }
                Refreshed::Failed => (AccountUpdate::Keep, Err(CredentialError::Refresh)),
            }
        },
        )
        .await?;
    match outcome {
        Some(result) => result,
        // Disconnected meanwhile.
        None => Ok(UserCredential::None),
    }
}

/// Revoke a sign-in's refresh token with OpenAI, as far as OpenAI answers:
/// the revocation endpoint is read from OpenAI's OpenID configuration.
pub(super) async fn revoke(core: &Core, client_id: &str, refresh_token: &str) {
    #[derive(Deserialize)]
    struct Discovery {
        revocation_endpoint: Option<String>,
    }
    let http = &core.model_accounts.http;
    let discovery = async {
        http.get(format!(
            "{}/.well-known/openid-configuration",
            trimmed(&core.config.openai.auth_url)
        ))
        .timeout(PROVIDER_TIMEOUT)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json::<Discovery>()
        .await
        .ok()?
        .revocation_endpoint
    };
    let Some(endpoint) = discovery.await else {
        tracing::info!("revoking a ChatGPT sign-in: OpenAI names no revocation endpoint");
        return;
    };
    let sent = http
        .post(endpoint)
        .form(&[
            ("token", refresh_token),
            ("token_type_hint", "refresh_token"),
            ("client_id", client_id),
        ])
        .timeout(PROVIDER_TIMEOUT)
        .send()
        .await;
    match sent {
        Ok(r) if r.status().is_success() => tracing::info!("ChatGPT sign-in revoked"),
        Ok(r) => tracing::info!(
            status = r.status().as_u16(),
            "OpenAI did not revoke a ChatGPT sign-in"
        ),
        Err(e) => tracing::info!(error = %e.without_url(), "revoking a ChatGPT sign-in failed"),
    }
}
