//! Signing in with ChatGPT: OpenAI's open-source flow for using a ChatGPT
//! plan in another app (client-protocol.md, Signing in with ChatGPT;
//! decision 0031).
//!
//! - The user's Nanode control plane is the "host": each user has one
//!   stable `ext_agent_host_id` (`urn:uuid:…`), kept across disconnects.
//! - The client id OpenAI issues belongs to the ChatGPT account that
//!   registered it (its user and workspace), so it is kept with that
//!   account's sign-in and nowhere else. Signing in again while the account
//!   is connected names it; with no account connected, a sign-in registers
//!   anew with `dynamic_agent_client`, whichever ChatGPT account the user
//!   then picks. Naming another account's client id would have OpenAI
//!   refuse the sign-in (`3p_login_workspace_scope_denied`).
//! - `start` makes the PKCE verifier, `state` and `nonce`, keeps them for
//!   ten minutes (the state as SHA-256, the verifier sealed), and answers
//!   the authorize URL for the client's loopback `redirect_uri`.
//! - `finish` uses up the state, exchanges the code (no client secret),
//!   requires the `chatgpt.tokens.use.direct` scope, checks the ID token
//!   and stores the tokens sealed.
//! - [`usable_token`] refreshes under the account row's lock: refresh
//!   tokens rotate, and using one twice ends the sign-in, so only one
//!   refresh per account may run.
//!
//! Neither `state`, `code`, verifier nor any token is logged.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as Span, Utc};
use nanode_proto::client::{
    ChatgptSignInUrl, FinishChatgptSignIn, ModelAccountKind, PlanStatus, StartChatgptSignIn,
};
use nanode_proto::{ErrorCode, ModelProvider, Secret};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{CredentialError, PROVIDER_TIMEOUT, answer_account, open_credential, seal_credential};
use crate::api::{Body, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::seams::{ModelCredential, PaidBy, UserCredential};
use crate::secrets::KeyRing;
use crate::store::{AccountUpdate, ModelAccountRow, NewModelAccount};

/// The client id of a first sign-in; OpenAI answers with the one it issues.
pub const DYNAMIC_CLIENT: &str = "dynamic_agent_client";
/// The name OpenAI shows the user on a first sign-in.
const AGENT_NAME: &str = "Nanode";
/// What the sign-in asks for. `chatgpt.tokens.use.direct` is the plan's use.
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The scope without which the plan cannot be used.
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// The resource the tokens are for: OpenAI's API, whatever address the
/// server calls it at.
const RESOURCE: &str = "https://api.openai.com/v1";
/// How long a sign-in's state is good for.
const SIGN_IN_TTL: Span = Span::minutes(10);
/// A sign-in's access token is refreshed when less than this is left.
const REFRESH_AHEAD: Span = Span::minutes(5);
/// The associated data's prefix for a sealed PKCE verifier; with the user's
/// id and the state's SHA-256.
const VERIFIER_AAD: &[u8] = b"nanode/chatgpt_sign_ins/v1\0";
/// Longest `state`, `code` or `client_id` read.
const MAX_PARAM: usize = 2048;

/// 32 random bytes, base64url without padding (43 characters: a valid PKCE
/// verifier too).
fn random_value() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn hash(value: &str) -> Vec<u8> {
    Sha256::digest(value.as_bytes()).to_vec()
}

fn auth_base(core: &Core) -> String {
    core.config
        .openai
        .auth_url
        .as_str()
        .trim_end_matches('/')
        .to_owned()
}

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

    fn to_secret(&self) -> Secret {
        Secret::new(serde_json::to_string(self).unwrap_or_default())
    }
}

/// OpenAI's token answer.
#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    earliest_refresh_at: Option<serde_json::Value>,
}

impl TokenAnswer {
    fn expires_at(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        now + Span::seconds(self.expires_in.unwrap_or(3600).clamp(60, 86_400))
    }

    /// `earliest_refresh_at`, as Unix seconds or an RFC 3339 time.
    fn refresh_not_before(&self) -> Option<DateTime<Utc>> {
        match self.earliest_refresh_at.as_ref()? {
            serde_json::Value::Number(n) => DateTime::from_timestamp(n.as_i64()?, 0),
            serde_json::Value::String(s) => DateTime::parse_from_rfc3339(s).ok().map(|t| t.to_utc()),
            _ => None,
        }
    }

    fn has_plan_scope(&self) -> bool {
        self.scope
            .as_deref()
            .is_some_and(|s| s.split_whitespace().any(|x| x == PLAN_SCOPE))
    }
}

fn plan_not_eligible() -> ApiError {
    ApiError::new(
        ErrorCode::PlanNotEligible,
        "This ChatGPT account did not allow Nanode to use its plan. Plus and Pro plans may be used in other apps.",
    )
}

fn openai_unreachable() -> ApiError {
    ApiError::new(
        ErrorCode::ModelError,
        "OpenAI's sign-in could not be reached. Try again.",
    )
}

fn sign_in_refused() -> ApiError {
    ApiError::invalid("The sign-in is unknown, used, expired or was refused. Sign in with ChatGPT again.")
}

/// The sign-in routes' common checks: the server runs OpenAI and offers the
/// sign-in.
fn sign_in_ring(core: &Core) -> ApiResult<&KeyRing> {
    super::provider(core, ModelProvider::Openai.as_str())?;
    if !core.config.openai.chatgpt_sign_in {
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            "This server does not offer signing in with ChatGPT.",
        ));
    }
    Ok(&core.config.secrets_keys)
}

/// `redirect_uri` as the contract allows it: `http://127.0.0.1:<port>/auth/callback`.
fn checked_redirect(uri: &str) -> ApiResult<String> {
    let bad = || ApiError::invalid("`redirect_uri` must be http://127.0.0.1:<port>/auth/callback.");
    let url = url::Url::parse(uri).map_err(|_| bad())?;
    let port = url.port().filter(|p| *p != 0).ok_or_else(bad)?;
    let canonical = format!("http://127.0.0.1:{port}/auth/callback");
    if url.as_str() == canonical && uri == canonical {
        Ok(canonical)
    } else {
        Err(bad())
    }
}

pub(super) async fn start(
    State(core): State<Core>,
    User(user_id): User,
    Body(body): Body<StartChatgptSignIn>,
) -> ApiResult<Response> {
    let ring = sign_in_ring(&core)?;
    let redirect_uri = checked_redirect(&body.redirect_uri)?;
    if let Err(wait) = core.model_accounts.sign_ins.admit(
        user_id,
        core.tunables.chatgpt_sign_ins_per_minute,
        std::time::Instant::now(),
    ) {
        return Ok(crate::rate::rate_limited(
            wait,
            "Too many sign-ins started; wait a minute.",
        ));
    }
    let host_id = core.store.chatgpt_host(user_id).await?;
    let client_id = core
        .store
        .model_account(
            user_id,
            ModelProvider::Openai.as_str(),
            ModelAccountKind::Chatgpt.as_str(),
        )
        .await?
        .and_then(|row| row.client_id)
        .unwrap_or_else(|| DYNAMIC_CLIENT.to_owned());
    let state = random_value();
    let nonce = random_value();
    let verifier = random_value();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state_hash = hash(&state);
    let sealed = ring
        .seal_with(
            &crate::secrets::aad_for(VERIFIER_AAD, user_id, &state_hash),
            &verifier,
        )
        .map_err(|e| {
            tracing::error!(%user_id, error = %e, "sealing a sign-in verifier failed");
            ApiError::internal()
        })?;
    let expires_at = Utc::now() + SIGN_IN_TTL;
    core.store
        .start_chatgpt_sign_in(
            &state_hash,
            user_id,
            &sealed,
            &nonce,
            &redirect_uri,
            &client_id,
            expires_at,
        )
        .await?;
    let mut url = url::Url::parse(&format!("{}/api/accounts/authorize", auth_base(&core)))
        .map_err(|_| ApiError::internal())?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &client_id);
        // The name is only for registering; signing in again leaves it out.
        if client_id == DYNAMIC_CLIENT {
            q.append_pair("agent_name_hint", AGENT_NAME);
        }
        q.append_pair("ext_agent_host_id", &host_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", SCOPE)
            .append_pair("resource", RESOURCE)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge);
    }
    tracing::info!(%user_id, registering = client_id == DYNAMIC_CLIENT, "ChatGPT sign-in started");
    Ok(axum::Json(ChatgptSignInUrl {
        authorize_url: Secret::new(url.to_string()),
        expires_at,
    })
    .into_response())
}

pub(super) async fn finish(
    State(core): State<Core>,
    User(user_id): User,
    Body(body): Body<FinishChatgptSignIn>,
) -> ApiResult<Response> {
    let ring = sign_in_ring(&core)?;
    let long = |s: &str| s.is_empty() || s.len() > MAX_PARAM;
    if long(body.state.expose()) || long(body.code.expose()) || body.client_id.as_deref().is_some_and(long) {
        return Err(sign_in_refused());
    }
    let state_hash = hash(body.state.expose());
    let Some(pending) = core.store.use_chatgpt_sign_in(&state_hash, user_id).await? else {
        tracing::info!(%user_id, "ChatGPT sign-in finished with an unknown state");
        return Err(sign_in_refused());
    };
    // The issued client id: a registration's callback carries it; signing
    // in again to the connected account reuses the id it started with, and
    // its callback may leave it out but not name another.
    let client_id = if pending.client_id == DYNAMIC_CLIENT {
        match body.client_id.as_deref() {
            Some(id) if id != DYNAMIC_CLIENT => id.to_owned(),
            _ => {
                tracing::info!(%user_id, "ChatGPT registration came back without an issued client id");
                return Err(sign_in_refused());
            }
        }
    } else {
        if body
            .client_id
            .as_deref()
            .is_some_and(|id| id != pending.client_id)
        {
            tracing::info!(%user_id, "ChatGPT sign-in came back with another client id");
            return Err(sign_in_refused());
        }
        pending.client_id.clone()
    };
    let verifier = ring
        .open_with(
            &crate::secrets::aad_for(VERIFIER_AAD, user_id, &state_hash),
            &pending.sealed,
        )
        .map_err(|e| {
            tracing::warn!(%user_id, error = %e, "a sign-in verifier does not open");
            sign_in_refused()
        })?;
    let response = core
        .model_accounts
        .http
        .post(format!("{}/api/accounts/oauth/token", auth_base(&core)))
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", client_id.as_str()),
            ("code", body.code.expose()),
            ("code_verifier", verifier.expose()),
            ("redirect_uri", pending.redirect_uri.as_str()),
            ("resource", RESOURCE),
        ])
        .timeout(PROVIDER_TIMEOUT)
        .send()
        .await
        .map_err(|e| {
            tracing::warn!(%user_id, error = %e.without_url(), "the ChatGPT code exchange failed");
            openai_unreachable()
        })?;
    let status = response.status();
    if status.is_client_error() {
        tracing::info!(%user_id, status = status.as_u16(), "OpenAI refused the ChatGPT code");
        return Err(sign_in_refused());
    }
    if !status.is_success() {
        tracing::warn!(%user_id, status = status.as_u16(), "the ChatGPT code exchange had no answer");
        return Err(openai_unreachable());
    }
    let answer: TokenAnswer = response.json().await.map_err(|_| openai_unreachable())?;
    if !answer.has_plan_scope() {
        tracing::info!(%user_id, "ChatGPT sign-in did not grant plan use");
        return Err(plan_not_eligible());
    }
    let Some(refresh_token) = answer.refresh_token.clone() else {
        tracing::warn!(%user_id, "OpenAI's token answer had no refresh token");
        return Err(openai_unreachable());
    };
    let identity = answer
        .id_token
        .as_deref()
        .and_then(|t| checked_identity(t, &auth_base(&core), &client_id, &pending.oidc_nonce, Utc::now()))
        .ok_or_else(|| {
            tracing::warn!(%user_id, "the ChatGPT ID token did not check");
            sign_in_refused()
        })?;
    let now = Utc::now();
    let tokens = Tokens {
        access_token: answer.access_token.clone(),
        refresh_token,
    };
    let provider = ModelProvider::Openai;
    let sealed = seal_credential(
        ring,
        user_id,
        &provider,
        &ModelAccountKind::Chatgpt,
        tokens.to_secret().expose(),
    )?;
    core.store
        .put_model_account(
            user_id,
            &NewModelAccount {
                provider: provider.as_str(),
                kind: ModelAccountKind::Chatgpt.as_str(),
                label: identity.email.as_deref().unwrap_or("ChatGPT"),
                plan: identity.plan.as_deref(),
                sealed,
                client_id: Some(&client_id),
                access_expires_at: Some(answer.expires_at(now)),
                refresh_not_before: answer.refresh_not_before(),
            },
        )
        .await?;
    tracing::info!(%user_id, "model account connected with ChatGPT");
    answer_account(&core, user_id, &provider).await
}

/// `DELETE /v1/model-accounts/openai/chatgpt`: forget the sign-in and
/// revoke it with OpenAI, as far as OpenAI answers. 204 whether or not
/// there was one; the user's OpenAI key stays.
pub(super) async fn disconnect(State(core): State<Core>, User(user_id): User) -> ApiResult<Response> {
    let provider = ModelProvider::Openai;
    let Some(row) = core
        .store
        .delete_model_account(user_id, provider.as_str(), ModelAccountKind::Chatgpt.as_str())
        .await?
    else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    tracing::info!(%user_id, "ChatGPT sign-in disconnected");
    if let Some(tokens) = open_credential(
        &core.config.secrets_keys,
        user_id,
        &provider,
        ModelAccountKind::Chatgpt.as_str(),
        &row.sealed,
    )
    .and_then(|s| Tokens::parse(&s))
        && let Some(client_id) = row.client_id
    {
        // Best effort, after the answer: the account is already gone here.
        let core = core.clone();
        tokio::spawn(async move { revoke(&core, &client_id, &tokens.refresh_token).await });
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// What the ID token says about the account.
#[derive(Debug, PartialEq, Eq)]
struct Identity {
    email: Option<String>,
    plan: Option<String>,
}

/// The ID token's claims, when its issuer, audience, nonce and expiry are
/// right.
///
/// Its signature is not checked: the token came straight from OpenAI's
/// token endpoint over TLS, in answer to this server's own request, which
/// OpenID Connect Core 1.0, section 3.1.3.7, allows in place of checking
/// the signature. The plan's use is decided by the granted scope, not by
/// this token.
fn checked_identity(
    id_token: &str,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    now: DateTime<Utc>,
) -> Option<Identity> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let aud_ok = match claims.get("aud")? {
        serde_json::Value::String(a) => a == client_id,
        serde_json::Value::Array(list) => list.iter().any(|a| a.as_str() == Some(client_id)),
        _ => false,
    };
    let exp_ok = claims
        .get("exp")
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|exp| exp > now.timestamp());
    let iss_ok = claims
        .get("iss")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|iss| iss.trim_end_matches('/') == issuer);
    let nonce_ok = claims.get("nonce").and_then(serde_json::Value::as_str) == Some(nonce);
    if !(aud_ok && exp_ok && iss_ok && nonce_ok) {
        return None;
    }
    let text = |v: Option<&serde_json::Value>| v.and_then(serde_json::Value::as_str).map(str::to_owned);
    Some(Identity {
        email: text(claims.get("email")),
        plan: text(
            claims
                .get("https://api.openai.com/auth")
                .and_then(|a| a.get("chatgpt_plan_type")),
        ),
    })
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
    let response = core
        .model_accounts
        .http
        .post(format!("{}/api/accounts/oauth/token", auth_base(core)))
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
            ("resource", RESOURCE),
        ])
        .timeout(PROVIDER_TIMEOUT)
        .send()
        .await;
    let response = match response {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(%user_id, error = %e.without_url(), "refreshing a ChatGPT sign-in failed");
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

fn plan_credential(access_token: &str, row: &ModelAccountRow) -> UserCredential {
    UserCredential::Usable(ModelCredential {
        secret: Secret::new(access_token),
        paid_by: PaidBy::Plan,
        stored: Some(row.sealed.nonce.clone()),
    })
}

/// A ChatGPT account's access token for a call: the stored one while more
/// than five minutes are left (or OpenAI's earliest refresh has not come),
/// else a refreshed one. The refresh runs with the account's row locked and
/// reads the row again under the lock, so a second caller waits and then
/// uses what the first stored.
pub(super) async fn usable_token(
    core: &Core,
    ring: &KeyRing,
    user_id: Uuid,
    row: ModelAccountRow,
    secret: Secret,
) -> Result<UserCredential, CredentialError> {
    let fresh = |row: &ModelAccountRow, now: DateTime<Utc>| {
        let expires = row.access_expires_at.unwrap_or(now);
        expires - now > REFRESH_AHEAD || (row.refresh_not_before.is_some_and(|t| t > now) && expires > now)
    };
    if fresh(&row, Utc::now())
        && let Some(tokens) = Tokens::parse(&secret)
    {
        return Ok(plan_credential(&tokens.access_token, &row));
    }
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
            if fresh(&row, now) {
                // Refreshed by another call while this one waited.
                return (
                    AccountUpdate::Keep,
                    Ok(plan_credential(&tokens.access_token, &row)),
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
                            &super::account_aad(user_id, &provider, ModelAccountKind::Chatgpt.as_str()),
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
                        Ok(plan_credential(&tokens.access_token, &row)),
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
async fn revoke(core: &Core, client_id: &str, refresh_token: &str) {
    #[derive(Deserialize)]
    struct Discovery {
        revocation_endpoint: Option<String>,
    }
    let http = &core.model_accounts.http;
    let discovery = async {
        http.get(format!("{}/.well-known/openid-configuration", auth_base(core)))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn token(claims: serde_json::Value) -> String {
        format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims.to_string()))
    }

    #[test]
    fn the_id_token_must_name_the_issuer_client_and_nonce() {
        let now = Utc::now();
        let good = serde_json::json!({
            "iss": "https://auth.openai.com", "aud": "oaiapp_1", "nonce": "n",
            "exp": now.timestamp() + 60, "email": "a@example.com",
            "https://api.openai.com/auth": {"chatgpt_plan_type": "plus"},
        });
        let id = checked_identity(
            &token(good.clone()),
            "https://auth.openai.com",
            "oaiapp_1",
            "n",
            now,
        );
        assert_eq!(
            id,
            Some(Identity {
                email: Some("a@example.com".into()),
                plan: Some("plus".into())
            })
        );
        for (field, value) in [
            ("iss", serde_json::json!("https://evil.example")),
            ("aud", serde_json::json!("oaiapp_2")),
            ("nonce", serde_json::json!("m")),
            ("exp", serde_json::json!(now.timestamp() - 1)),
        ] {
            let mut bad = good.clone();
            bad[field] = value;
            assert_eq!(
                checked_identity(&token(bad), "https://auth.openai.com", "oaiapp_1", "n", now),
                None,
                "{field}"
            );
        }
    }

    #[test]
    fn redirect_uris_are_loopback_callbacks_only() {
        assert_eq!(
            checked_redirect("http://127.0.0.1:1455/auth/callback")
                .ok()
                .as_deref(),
            Some("http://127.0.0.1:1455/auth/callback")
        );
        for bad in [
            "http://localhost:1455/auth/callback",
            "https://127.0.0.1:1455/auth/callback",
            "http://127.0.0.1/auth/callback",
            "http://127.0.0.1:1455/auth/callback?x=1",
            "http://127.0.0.1:1455/other",
            "http://user@127.0.0.1:1455/auth/callback",
        ] {
            assert!(checked_redirect(bad).is_err(), "{bad}");
        }
    }
}
