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
//! - [`refreshed_token`] refreshes the tokens, one call at a time.
//!
//! Neither `state`, `code`, verifier nor any token is logged.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as Span, Utc};
use nanode_proto::client::{ChatgptSignInUrl, FinishChatgptSignIn, ModelAccountKind, StartChatgptSignIn};
use nanode_proto::{ErrorCode, ModelProvider, Secret};
use sha2::{Digest as _, Sha256};

use super::{answer_account, open_credential, seal_credential};
use crate::api::{Body, User};
use crate::config::trimmed;
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::secrets::{KeyRing, random};
use crate::store::NewModelAccount;

mod tokens;

use tokens::{RESOURCE, TokenAnswer, Tokens, ask_for_tokens, revoke};
pub(super) use tokens::{refreshed_token, stored_token};

/// The client id of a first sign-in; OpenAI answers with the one it issues.
pub const DYNAMIC_CLIENT: &str = "dynamic_agent_client";
/// The name OpenAI shows the user on a first sign-in.
const AGENT_NAME: &str = "Nanode";
/// What the sign-in asks for. `chatgpt.tokens.use.direct` is the plan's use.
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// How long a sign-in's state is good for.
const SIGN_IN_TTL: Span = Span::minutes(10);
/// The associated data's prefix for a sealed PKCE verifier; with the user's
/// id and the state's SHA-256.
const VERIFIER_AAD: &[u8] = b"nanode/chatgpt_sign_ins/v1\0";
/// Longest `state`, `code` or `client_id` read.
const MAX_PARAM: usize = 2048;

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
    let state = random::value();
    let nonce = random::value();
    let verifier = random::value();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state_hash = random::hash(&state);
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
    let mut url = url::Url::parse(&format!(
        "{}/api/accounts/authorize",
        trimmed(&core.config.openai.auth_url)
    ))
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
    let state_hash = random::hash(body.state.expose());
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
    let grant = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id.as_str()),
        ("code", body.code.expose()),
        ("code_verifier", verifier.expose()),
        ("redirect_uri", pending.redirect_uri.as_str()),
        ("resource", RESOURCE),
    ];
    let response = ask_for_tokens(&core, &grant).await.map_err(|e| {
        tracing::warn!(%user_id, error = %e, "the ChatGPT code exchange failed");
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
        .and_then(|t| {
            checked_identity(
                t,
                trimmed(&core.config.openai.auth_url),
                &client_id,
                &pending.oidc_nonce,
                Utc::now(),
            )
        })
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
