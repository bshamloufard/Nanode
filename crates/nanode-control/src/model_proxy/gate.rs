//! What a call must show before it is made: a proxy token, a credential of
//! the user's to run on, and a body within the limit.

use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use chrono::Utc;
use http::{HeaderMap, StatusCode, header};
use nanode_proto::{ModelProvider, codes};

use super::ModelProxyState;
use super::refusals::{
    NoKey, account_missing, body_too_large, gate_refusal, plan_used_up, refuse, unauthorized,
};
use crate::http::body::{Unread, read_whole};
use crate::seams::{ModelCredential, ThreadGrant, UserCredential};
use crate::tokens::{Claims, TokenKind};

/// The proxy token: `Authorization: Bearer` when present, else `x-api-key`.
/// A present but unusable `Authorization` is not passed over for
/// `x-api-key`.
fn presented_token(headers: &HeaderMap) -> Option<&str> {
    if let Some(auth) = headers.get(header::AUTHORIZATION) {
        let auth = auth.to_str().ok()?;
        let (scheme, token) = auth.split_once(' ')?;
        return scheme.eq_ignore_ascii_case("bearer").then(|| token.trim());
    }
    headers.get("x-api-key")?.to_str().ok().map(str::trim)
}

/// What the presented proxy token claims, or the refusal to answer.
pub(super) fn claims(s: &ModelProxyState, headers: &HeaderMap) -> Result<Claims, Response> {
    let token = presented_token(headers).ok_or_else(unauthorized)?;
    s.signer.verify(token, TokenKind::Proxy, Utc::now()).map_err(|e| {
        tracing::info!(reason = %e, "model proxy: token refused");
        unauthorized()
    })
}

/// The credential a call of `grant`'s thread runs on, or the refusal to
/// answer: the user's plan or key (decision 0033).
pub(super) async fn call_credential(
    s: &ModelProxyState,
    grant: &ThreadGrant,
    provider: &ModelProvider,
) -> Result<ModelCredential, Response> {
    let credential = match s
        .backend
        .model_credential(grant.user_id, provider)
        .await
        .map_err(|e| gate_refusal(&e))?
    {
        UserCredential::Usable(c) => c,
        UserCredential::Limited { resets_at } => {
            // Rare, so the second look is cheap: say why the key is no help.
            let key = match s.backend.key_credential(grant.user_id, provider).await {
                Ok(UserCredential::Refused) => NoKey::Refused,
                _ => NoKey::None,
            };
            return Err(plan_used_up(resets_at, key));
        }
        UserCredential::None | UserCredential::Refused => return Err(account_missing(provider)),
    };
    Ok(credential)
}

/// The `Content-Length` of a request, if it has one.
pub(super) fn declared_length(headers: &HeaderMap) -> Option<u64> {
    headers.get(header::CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

/// The request's body, or the refusal to answer when it is over `limit`
/// bytes or breaks off.
pub(super) async fn read_body(body: Body, limit: usize) -> Result<Bytes, Response> {
    read_whole(body.into_data_stream(), limit)
        .await
        .map_err(|e| match e {
            Unread::TooLong => body_too_large(limit),
            Unread::BrokeOff => refuse(
                StatusCode::BAD_REQUEST,
                codes::INVALID_REQUEST,
                "The request body could not be read.",
            ),
        })
}
