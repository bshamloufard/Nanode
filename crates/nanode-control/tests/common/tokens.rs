//! Access tokens, signed with a key made at run time that a JWKS server
//! publishes.

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

/// A JWKS endpoint serving one ES256 key generated at run time.
pub struct Jwks {
    pub url: Url,
    pub issuer: String,
    kid: String,
    key: EncodingKey,
}

impl Jwks {
    pub async fn start() -> Self {
        let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).expect("generate key");
        let pkcs8 = pair.to_pkcs8v1().expect("export key");
        let key = EncodingKey::from_ec_der(pkcs8.as_ref());
        let public = pair.public_key().as_ref().to_vec();
        assert_eq!(public.len(), 65, "uncompressed P-256 point");
        let kid = format!("kid-{}", Uuid::new_v4().simple());
        let body = json!({ "keys": [{
            "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": kid,
            "x": URL_SAFE_NO_PAD.encode(&public[1..33]),
            "y": URL_SAFE_NO_PAD.encode(&public[33..65]),
        }]});
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = axum::Router::new().route(
            "/auth/v1/.well-known/jwks.json",
            axum::routing::get(move || {
                let body = body.clone();
                async move { axum::Json(body) }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}/auth/v1/.well-known/jwks.json")
                .parse()
                .expect("url"),
            issuer: format!("http://{addr}/auth/v1"),
            kid,
            key,
        }
    }

    /// An access token for `user`, valid for `ttl_secs`.
    pub fn token_for(&self, user: Uuid, ttl_secs: i64) -> String {
        self.token_issued(user, Utc::now().timestamp(), ttl_secs)
    }

    /// An access token for `user` issued at `iat` (Unix seconds), valid
    /// for `ttl_secs` from now.
    pub fn token_issued(&self, user: Uuid, iat: i64, ttl_secs: i64) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        let now = Utc::now().timestamp();
        let claims = json!({
            "sub": user.to_string(), "exp": now + ttl_secs, "iat": iat,
            "iss": self.issuer, "aud": "authenticated", "role": "authenticated",
        });
        jsonwebtoken::encode(&header, &claims, &self.key).expect("sign")
    }

    pub fn token(&self, user: Uuid) -> String {
        self.token_for(user, 3600)
    }

    /// An access token for `user`, valid for an hour, with `extra` claims
    /// added (`email`, `is_anonymous`).
    pub fn token_with(&self, user: Uuid, extra: Value) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        let now = Utc::now().timestamp();
        let mut claims = json!({
            "sub": user.to_string(), "exp": now + 3600, "iat": now,
            "iss": self.issuer, "aud": "authenticated", "role": "authenticated",
        });
        if let (Some(c), Some(extra)) = (claims.as_object_mut(), extra.as_object()) {
            c.extend(extra.clone());
        }
        jsonwebtoken::encode(&header, &claims, &self.key).expect("sign")
    }
}
