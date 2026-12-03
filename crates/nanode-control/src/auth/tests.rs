//! The key set's lifetime: a removed key stops being trusted once the set
//! is older than the maximum age, a failed fetch keeps the old set, and
//! nothing is fetched while no token arrives.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{EncodingKey, Header};
use serde_json::{Value, json};

use super::*;

/// One signing key made at run time.
struct TestKey {
    kid: String,
    key: EncodingKey,
    jwk: Value,
}

impl TestKey {
    fn new(kid: &str) -> Self {
        let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let pkcs8 = pair.to_pkcs8v1().unwrap();
        let public = pair.public_key().as_ref().to_vec();
        Self {
            kid: kid.to_owned(),
            key: EncodingKey::from_ec_der(pkcs8.as_ref()),
            jwk: json!({
                "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": kid,
                "x": URL_SAFE_NO_PAD.encode(&public[1..33]),
                "y": URL_SAFE_NO_PAD.encode(&public[33..65]),
            }),
        }
    }

    fn token(&self, issuer: &str) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        let now = Utc::now().timestamp();
        let claims = json!({
            "sub": Uuid::new_v4().to_string(), "exp": now + 600, "iat": now,
            "iss": issuer, "aud": "authenticated",
        });
        jsonwebtoken::encode(&header, &claims, &self.key).unwrap()
    }
}

/// A JWKS endpoint whose answer the test changes; `None` answers 500.
#[derive(Clone, Default)]
struct Served {
    body: Arc<Mutex<Option<Value>>>,
    fetches: Arc<AtomicUsize>,
}

impl Served {
    fn set(&self, keys: &[&TestKey]) {
        let keys: Vec<Value> = keys.iter().map(|k| k.jwk.clone()).collect();
        *self.body.lock().unwrap() = Some(json!({ "keys": keys }));
    }

    fn fail(&self) {
        *self.body.lock().unwrap() = None;
    }

    fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }
}

async fn start(served: Served, max_age: Duration) -> (Verifier, String) {
    let app = axum::Router::new().route(
        "/jwks",
        axum::routing::get(move || {
            let served = served.clone();
            async move {
                served.fetches.fetch_add(1, Ordering::SeqCst);
                match served.body.lock().unwrap().clone() {
                    Some(body) => axum::Json(body).into_response(),
                    None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let issuer = format!("http://{addr}/auth/v1");
    let config = AuthConfig {
        issuer: issuer.clone(),
        jwks_url: format!("http://{addr}/jwks").parse().unwrap(),
        audience: "authenticated".to_owned(),
        legacy_hs256_secret: None,
        allowed_users: AllowedUsers::Anyone,
    };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let verifier = Verifier::new(config, http).with_intervals(Duration::ZERO, max_age);
    (verifier, issuer)
}

#[test]
fn production_limits() {
    assert_eq!(JWKS_MAX_AGE, Duration::from_secs(600));
    assert_eq!(JWKS_REFRESH_INTERVAL, Duration::from_secs(60));
}

#[tokio::test]
async fn a_removed_key_stops_being_trusted_once_the_set_is_old() {
    let max_age = Duration::from_millis(300);
    let served = Served::default();
    let (a, b) = (TestKey::new("kid-a"), TestKey::new("kid-b"));
    served.set(&[&a]);
    let (verifier, issuer) = start(served.clone(), max_age).await;
    let token_a = a.token(&issuer);

    assert!(verifier.verify(&token_a).await.is_ok());
    assert_eq!(served.fetches(), 1);

    // The project removes key a. Until the set is old, a cached key is used
    // without fetching.
    served.set(&[&b]);
    assert!(verifier.verify(&token_a).await.is_ok());
    assert_eq!(served.fetches(), 1);

    // Idle: nothing is fetched.
    tokio::time::sleep(max_age * 2).await;
    assert_eq!(served.fetches(), 1);

    // The next use fetches again, and a is gone.
    assert_eq!(verifier.verify(&token_a).await, Err(AuthError::UnknownKey));
    assert!(verifier.verify(&b.token(&issuer)).await.is_ok());

    // A failed fetch keeps the set it has.
    served.fail();
    tokio::time::sleep(max_age * 2).await;
    let before = served.fetches();
    assert!(verifier.verify(&b.token(&issuer)).await.is_ok());
    assert_eq!(served.fetches(), before + 1, "the old set was fetched again");
}

#[test]
fn the_allowed_users_are_read_and_matched() {
    let id = Uuid::new_v4();
    let list = AllowedUsers::parse(&format!(" Owner@Example.TEST ,{id}, ")).unwrap();
    assert!(list.allows(id, None));
    assert!(list.allows(Uuid::new_v4(), Some("owner@example.test")));
    assert!(list.allows(Uuid::new_v4(), Some(" OWNER@example.test")));
    assert!(!list.allows(Uuid::new_v4(), Some("other@example.test")));
    assert!(!list.allows(Uuid::new_v4(), Some("")));
    assert!(!list.allows(Uuid::new_v4(), None));
    assert_eq!(AllowedUsers::parse(" * "), Ok(AllowedUsers::Anyone));
    assert!(AllowedUsers::Anyone.allows(Uuid::new_v4(), None));
    assert_eq!(AllowedUsers::parse(""), Err(None));
    assert_eq!(AllowedUsers::parse(" , "), Err(None));
    assert!(matches!(
        AllowedUsers::parse("*,owner@example.test"),
        Err(Some(_))
    ));
    assert_eq!(
        AllowedUsers::parse("owner@example.test,someone"),
        Err(Some("entry 2 is neither an email nor a user id".to_owned()))
    );
}
