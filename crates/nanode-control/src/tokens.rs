//! Nanode's own short-lived tokens (`docs/contracts/daemon-protocol.md`,
//! Tokens): boot, session, proxy and git.
//!
//! A token is `nd1.<claims>.<mac>`: the claims as JSON and an HMAC-SHA-256
//! over the first two parts, both base64url without padding. Tokens are
//! opaque to the sandbox. Signature and expiry are checked here; whether the
//! thread is running, the generation is current and a boot token is unused
//! are checked by the caller against the database.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, KeyInit as _, Mac as _};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

const PREFIX: &str = "nd1";

/// Shortest signing key accepted, in bytes.
pub const MIN_KEY_BYTES: usize = 32;

/// What a token is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    /// Opens the daemon socket once, from the boot file.
    Boot,
    /// Reopens the daemon socket; rotated on every connect.
    Session,
    /// Authorises model calls for one thread.
    Proxy,
    /// Authorises the git proxy for one thread's repository.
    Git,
}

impl TokenKind {
    /// How long a token of this kind lives.
    pub fn lifetime(self) -> Duration {
        match self {
            Self::Boot => Duration::minutes(15),
            Self::Session => Duration::hours(24),
            Self::Proxy | Self::Git => Duration::minutes(15),
        }
    }

    fn uses_proxy_key(self) -> bool {
        matches!(self, Self::Proxy | Self::Git)
    }
}

/// What a token says. Everything here is fixed by the control plane at mint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// What the token is for.
    #[serde(rename = "k")]
    pub kind: TokenKind,
    /// The one thread it speaks for.
    #[serde(rename = "t")]
    pub thread_id: Uuid,
    /// That thread's owner.
    #[serde(rename = "u")]
    pub user_id: Uuid,
    /// The sandbox generation it was minted for.
    #[serde(rename = "g")]
    pub generation: i64,
    /// Unique id, for single use and revocation.
    #[serde(rename = "j")]
    pub jti: Uuid,
    /// Expiry, seconds since the Unix epoch.
    #[serde(rename = "e")]
    pub exp: i64,
}

impl Claims {
    /// When the token stops being valid.
    pub fn expires_at(&self) -> DateTime<Utc> {
        DateTime::from_timestamp(self.exp, 0).unwrap_or(DateTime::<Utc>::MIN_UTC)
    }
}

/// Why a token was refused. Deliberately coarse: the caller answers 401 or
/// closes with 4401 for all of them and logs the variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    /// Not a Nanode token, or cut or altered.
    #[error("malformed token")]
    Malformed,
    /// The signature does not match.
    #[error("bad token signature")]
    BadSignature,
    /// Valid, but past its expiry.
    #[error("token expired")]
    Expired,
    /// Valid, but of another kind than the caller accepts.
    #[error("wrong token kind")]
    WrongKind,
}

/// The signing key was too short.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("token signing keys must be at least {MIN_KEY_BYTES} bytes")]
pub struct KeyTooShort;

/// Mints and verifies tokens. Cheap to clone.
#[derive(Clone)]
pub struct TokenSigner {
    daemon_key: std::sync::Arc<[u8]>,
    proxy_key: std::sync::Arc<[u8]>,
}

impl std::fmt::Debug for TokenSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenSigner([redacted])")
    }
}

impl TokenSigner {
    /// `daemon_key` signs boot and session tokens, `proxy_key` proxy and git
    /// tokens (`DAEMON_TOKEN_SIGNING_KEY`, `PROXY_TOKEN_SIGNING_KEY`).
    pub fn new(daemon_key: &[u8], proxy_key: &[u8]) -> Result<Self, KeyTooShort> {
        if daemon_key.len() < MIN_KEY_BYTES || proxy_key.len() < MIN_KEY_BYTES {
            return Err(KeyTooShort);
        }
        Ok(Self {
            daemon_key: daemon_key.into(),
            proxy_key: proxy_key.into(),
        })
    }

    fn key(&self, kind: TokenKind) -> &[u8] {
        if kind.uses_proxy_key() {
            &self.proxy_key
        } else {
            &self.daemon_key
        }
    }

    fn mac(&self, kind: TokenKind, signed: &str) -> Hmac<Sha256> {
        // new_from_slice only fails for key lengths HMAC cannot take; it takes any.
        let mut mac = Hmac::<Sha256>::new_from_slice(self.key(kind)).unwrap_or_else(|_| unreachable!());
        mac.update(signed.as_bytes());
        mac
    }

    /// Mint a token of `kind` with that kind's lifetime, counted from `now`.
    pub fn mint(
        &self,
        kind: TokenKind,
        thread_id: Uuid,
        user_id: Uuid,
        generation: i64,
        now: DateTime<Utc>,
    ) -> (String, Claims) {
        let claims = Claims {
            kind,
            thread_id,
            user_id,
            generation,
            jti: Uuid::new_v4(),
            exp: (now + kind.lifetime()).timestamp(),
        };
        (self.sign(&claims), claims)
    }

    /// Sign the given claims as they are.
    pub fn sign(&self, claims: &Claims) -> String {
        // Claims hold only ids and integers; serialising them cannot fail.
        let json = serde_json::to_vec(claims).unwrap_or_default();
        let signed = format!("{PREFIX}.{}", URL_SAFE_NO_PAD.encode(json));
        let tag = self.mac(claims.kind, &signed).finalize().into_bytes();
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(tag))
    }

    /// Check signature, kind and expiry. The kind decides the key, so a
    /// token of one family never verifies as the other.
    pub fn verify(&self, token: &str, expect: TokenKind, now: DateTime<Utc>) -> Result<Claims, TokenError> {
        let mut parts = token.split('.');
        let (Some(prefix), Some(body), Some(tag), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(TokenError::Malformed);
        };
        if prefix != PREFIX {
            return Err(TokenError::Malformed);
        }
        let tag = URL_SAFE_NO_PAD.decode(tag).map_err(|_| TokenError::Malformed)?;
        let signed = &token[..prefix.len() + 1 + body.len()];
        self.mac(expect, signed)
            .verify_slice(&tag)
            .map_err(|_| TokenError::BadSignature)?;
        let json = URL_SAFE_NO_PAD.decode(body).map_err(|_| TokenError::Malformed)?;
        let claims: Claims = serde_json::from_slice(&json).map_err(|_| TokenError::Malformed)?;
        if claims.kind != expect {
            return Err(TokenError::WrongKind);
        }
        if now.timestamp() >= claims.exp {
            return Err(TokenError::Expired);
        }
        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signer() -> TokenSigner {
        TokenSigner::new(&[1u8; 32], &[2u8; 32]).unwrap()
    }

    #[test]
    fn round_trip() {
        let s = signer();
        let now = Utc::now();
        let (thread, user) = (Uuid::new_v4(), Uuid::new_v4());
        for kind in [
            TokenKind::Boot,
            TokenKind::Session,
            TokenKind::Proxy,
            TokenKind::Git,
        ] {
            let (token, claims) = s.mint(kind, thread, user, 3, now);
            assert_eq!(s.verify(&token, kind, now).unwrap(), claims);
            assert_eq!(claims.generation, 3);
        }
    }

    #[test]
    fn wrong_kind_never_verifies() {
        let s = signer();
        let now = Utc::now();
        let (token, _) = s.mint(TokenKind::Proxy, Uuid::new_v4(), Uuid::new_v4(), 1, now);
        // Same key family: the signature holds and the kind is refused.
        assert_eq!(s.verify(&token, TokenKind::Git, now), Err(TokenError::WrongKind));
        // Other key family: the signature itself fails.
        assert_eq!(
            s.verify(&token, TokenKind::Session, now),
            Err(TokenError::BadSignature)
        );
    }

    #[test]
    fn expiry() {
        let s = signer();
        let now = Utc::now();
        let (token, claims) = s.mint(TokenKind::Boot, Uuid::new_v4(), Uuid::new_v4(), 1, now);
        assert!(
            s.verify(&token, TokenKind::Boot, now + Duration::minutes(14))
                .is_ok()
        );
        assert_eq!(
            s.verify(&token, TokenKind::Boot, claims.expires_at()),
            Err(TokenError::Expired)
        );
    }

    /// L2: proxy and git tokens live 15 minutes (daemon-protocol.md), and
    /// the daemon's connection renews the pair when a third of that is
    /// left.
    #[test]
    fn proxy_and_git_tokens_live_fifteen_minutes() {
        let s = signer();
        let now = Utc::now();
        for kind in [TokenKind::Proxy, TokenKind::Git] {
            let (token, claims) = s.mint(kind, Uuid::new_v4(), Uuid::new_v4(), 1, now);
            assert!(s.verify(&token, kind, now + Duration::minutes(14)).is_ok());
            assert_eq!(
                s.verify(&token, kind, now + Duration::minutes(15)),
                Err(TokenError::Expired)
            );
            assert_eq!(
                claims.expires_at().timestamp(),
                (now + Duration::minutes(15)).timestamp()
            );
        }
        let refresh = crate::Tunables::default().token_refresh_interval;
        assert_eq!(refresh, std::time::Duration::from_secs(10 * 60));
    }

    #[test]
    fn tampering_and_garbage() {
        let s = signer();
        let now = Utc::now();
        let (token, claims) = s.mint(TokenKind::Session, Uuid::new_v4(), Uuid::new_v4(), 1, now);
        let forged = Claims {
            generation: 2,
            ..claims
        };
        let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap());
        let tag = token.rsplit('.').next().unwrap();
        assert_eq!(
            s.verify(&format!("nd1.{body}.{tag}"), TokenKind::Session, now),
            Err(TokenError::BadSignature)
        );
        let other = TokenSigner::new(&[9u8; 32], &[9u8; 32]).unwrap();
        assert_eq!(
            other.verify(&token, TokenKind::Session, now),
            Err(TokenError::BadSignature)
        );
        for junk in ["", "nd1", "nd1..", "nd2.a.b", "a.b.c.d", "nd1.!!.!!"] {
            assert!(s.verify(junk, TokenKind::Session, now).is_err(), "{junk}");
        }
    }

    #[test]
    fn short_keys_are_refused() {
        assert!(TokenSigner::new(&[0u8; 31], &[0u8; 32]).is_err());
    }

    #[test]
    fn debug_does_not_print_keys() {
        assert_eq!(format!("{:?}", signer()), "TokenSigner([redacted])");
    }
}
