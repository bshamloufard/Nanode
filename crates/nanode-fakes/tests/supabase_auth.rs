//! The fake Supabase Auth over plain HTTP, its tokens checked with the
//! `jsonwebtoken` crate against the JWKS it serves. Fake-only.

use std::time::Duration;

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use nanode_fakes::supabase_auth::{
    ApiKeyUsed, FakeSupabaseAuth, FakeSupabaseAuthConfig, KeyAlg, KeyState, TokenSpec, User,
};
use serde_json::{Value, json};

const PASSWORD: &str = "pw-1";

struct Auth {
    fake: FakeSupabaseAuth,
    http: reqwest::Client,
    user: User,
}

impl Auth {
    async fn start_with(cfg: FakeSupabaseAuthConfig) -> Self {
        let fake = FakeSupabaseAuth::start(cfg).await.expect("fake starts");
        let user = fake.create_user("ada@example.test", PASSWORD);
        let http = reqwest::Client::builder().no_proxy().build().expect("client");
        Self { fake, http, user }
    }

    async fn start() -> Self {
        Self::start_with(FakeSupabaseAuthConfig::default()).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.fake.url())
    }

    async fn send(&self, rb: reqwest::RequestBuilder) -> (u16, reqwest::header::HeaderMap, Value) {
        let r = rb.send().await.expect("request");
        let status = r.status().as_u16();
        let headers = r.headers().clone();
        (status, headers, r.json().await.unwrap_or(Value::Null))
    }

    async fn grant(&self, grant: &str, body: Value) -> (u16, Value) {
        let (s, _, b) = self
            .send(
                self.http
                    .post(self.url(&format!("auth/v1/token?grant_type={grant}")))
                    .header("apikey", self.fake.publishable_key())
                    .json(&body),
            )
            .await;
        (s, b)
    }

    async fn sign_in(&self) -> Value {
        let (s, b) = self
            .grant(
                "password",
                json!({"email": self.user.email, "password": PASSWORD}),
            )
            .await;
        assert_eq!(s, 200, "{b}");
        b
    }

    async fn jwks(&self) -> JwkSet {
        let r = self.http.get(self.fake.jwks_url()).send().await.expect("jwks");
        assert_eq!(r.status(), 200);
        r.json().await.expect("jwks json")
    }

    /// Verifies as a resource server would: key by `kid` from the JWKS,
    /// algorithm from an allowlist, issuer and audience exact.
    async fn verify(&self, token: &str) -> Result<Value, String> {
        let header = jsonwebtoken::decode_header(token).map_err(|e| e.to_string())?;
        if !matches!(header.alg, Algorithm::ES256 | Algorithm::RS256) {
            return Err(format!("algorithm {:?} not allowed", header.alg));
        }
        let kid = header.kid.ok_or("no kid")?;
        let set = self.jwks().await;
        let jwk = set.find(&kid).ok_or("unknown kid")?;
        let key = DecodingKey::from_jwk(jwk).map_err(|e| e.to_string())?;
        let mut v = Validation::new(header.alg);
        v.set_issuer(&[self.fake.issuer()]);
        v.set_audience(&["authenticated"]);
        v.leeway = 30;
        jsonwebtoken::decode::<Value>(token, &key, &v)
            .map(|d| d.claims)
            .map_err(|e| e.to_string())
    }

    async fn get_user(&self, token: &str) -> (u16, Value) {
        let (s, _, b) = self
            .send(
                self.http
                    .get(self.url("auth/v1/user"))
                    .header("apikey", self.fake.publishable_key())
                    .bearer_auth(token),
            )
            .await;
        (s, b)
    }
}

#[tokio::test]
async fn password_grant_token_verifies_against_the_jwks() {
    let a = Auth::start().await;
    let session = a.sign_in().await;
    assert_eq!(session["token_type"], "bearer");
    assert_eq!(session["expires_in"], 3600);
    assert!(session["expires_at"].as_i64().unwrap() > chrono::Utc::now().timestamp());
    assert!(session["refresh_token"].as_str().is_some_and(|t| !t.is_empty()));
    assert_eq!(session["weak_password"], Value::Null);
    assert_eq!(session["user"]["id"], a.user.id);
    assert_eq!(session["user"]["email"], "ada@example.test");
    assert_eq!(session["user"]["aud"], "authenticated");

    let token = session["access_token"].as_str().unwrap();
    let header = jsonwebtoken::decode_header(token).unwrap();
    assert_eq!(header.alg, Algorithm::ES256);
    assert_eq!(header.kid, a.fake.current_kid());
    let claims = a.verify(token).await.expect("verifies");
    assert_eq!(claims["iss"], a.fake.issuer());
    assert_eq!(claims["iss"], format!("{}auth/v1", a.fake.url()));
    assert_eq!(claims["sub"], a.user.id);
    assert_eq!(claims["aud"], "authenticated");
    assert_eq!(claims["role"], "authenticated");
    assert_eq!(claims["aal"], "aal1");
    assert_eq!(claims["email"], "ada@example.test");
    assert_eq!(claims["is_anonymous"], false);
    assert!(claims["session_id"].is_string());
    assert_eq!(
        claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
        3600
    );

    let jwks: Value = a
        .http
        .get(a.fake.jwks_url())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let k = &jwks["keys"][0];
    assert_eq!(k["kty"], "EC");
    assert_eq!(k["crv"], "P-256");
    assert_eq!(k["alg"], "ES256");
    assert_eq!(k["key_ops"], json!(["verify"]));
    assert!(k.get("d").is_none(), "no private part");

    let (s, u) = a.get_user(token).await;
    assert_eq!(s, 200);
    assert_eq!(u["id"], a.user.id);
}

#[tokio::test]
async fn wrong_password_and_unknown_user_fail_as_supabase_does() {
    let a = Auth::start().await;
    for body in [
        json!({"email": "ada@example.test", "password": "nope"}),
        json!({"email": "nobody@example.test", "password": PASSWORD}),
    ] {
        let (s, e) = a.grant("password", body).await;
        assert_eq!(s, 400);
        assert_eq!(
            e,
            json!({"code": 400, "error_code": "invalid_credentials", "msg": "Invalid login credentials"})
        );
    }
    let (s, e) = a.grant("password", json!({"password": PASSWORD})).await;
    assert_eq!(s, 400);
    assert_eq!(e["error_code"], "validation_failed");
    let (s, e) = a.grant("magic", json!({})).await;
    assert_eq!(s, 400);
    assert_eq!(e["msg"], "unsupported_grant_type");
}

#[tokio::test]
async fn the_api_key_gate() {
    let a = Auth::start().await;
    let body = json!({"email": "ada@example.test", "password": PASSWORD});
    let (s, h, e) = a
        .send(
            a.http
                .post(a.url("auth/v1/token?grant_type=password"))
                .json(&body),
        )
        .await;
    assert_eq!(s, 401);
    assert_eq!(e["message"], "No API key found in request");
    assert_eq!(h["sb-error-code"], "UNAUTHORIZED_MISSING_API_KEY");

    let (s, _, e) = a
        .send(
            a.http
                .post(a.url("auth/v1/token?grant_type=password"))
                .header("apikey", "sb_publishable_wrong")
                .json(&body),
        )
        .await;
    assert_eq!(s, 401);
    assert_eq!(e["message"], "Invalid API key");

    // The key may come as a query parameter.
    let (s, _, _) = a
        .send(
            a.http
                .post(a.url(&format!(
                    "auth/v1/token?grant_type=password&apikey={}",
                    a.fake.publishable_key()
                )))
                .json(&body),
        )
        .await;
    assert_eq!(s, 200);

    // The secret key from a browser is refused.
    let (s, _, _) = a
        .send(
            a.http
                .post(a.url("auth/v1/token?grant_type=password"))
                .header("apikey", a.fake.secret_key())
                .header("user-agent", "Mozilla/5.0 (X11; Linux x86_64)")
                .json(&body),
        )
        .await;
    assert_eq!(s, 401);

    // The JWKS is public.
    assert_eq!(a.http.get(a.fake.jwks_url()).send().await.unwrap().status(), 200);

    let kinds: Vec<ApiKeyUsed> = a.fake.requests().iter().map(|r| r.api_key).collect();
    assert_eq!(
        kinds,
        vec![
            ApiKeyUsed::None,
            ApiKeyUsed::Invalid,
            ApiKeyUsed::Publishable,
            ApiKeyUsed::Secret,
            ApiKeyUsed::None
        ]
    );
    assert_eq!(a.fake.requests()[0].status, 401);
}

#[tokio::test]
async fn refresh_tokens_are_single_use() {
    let a = Auth::start_with(FakeSupabaseAuthConfig {
        refresh_reuse_interval: Duration::ZERO,
        ..FakeSupabaseAuthConfig::default()
    })
    .await;
    let first = a.sign_in().await;
    let r1 = first["refresh_token"].as_str().unwrap();
    let (s, second) = a.grant("refresh_token", json!({"refresh_token": r1})).await;
    assert_eq!(s, 200);
    let r2 = second["refresh_token"].as_str().unwrap();
    assert_ne!(r1, r2);
    let claims = a.verify(second["access_token"].as_str().unwrap()).await.unwrap();
    let first_claims = a.verify(first["access_token"].as_str().unwrap()).await.unwrap();
    assert_eq!(claims["session_id"], first_claims["session_id"]);

    let (s, e) = a.grant("refresh_token", json!({"refresh_token": r1})).await;
    assert_eq!(s, 400);
    assert_eq!(
        e,
        json!({"code": 400, "error_code": "refresh_token_already_used", "msg": "Invalid Refresh Token: Already Used"})
    );
    // Reuse ended the session: the newer token and the access token die too.
    let (s, e) = a.grant("refresh_token", json!({"refresh_token": r2})).await;
    assert_eq!(s, 400);
    assert_eq!(e["error_code"], "refresh_token_not_found");
    let (s, e) = a.get_user(second["access_token"].as_str().unwrap()).await;
    assert_eq!(s, 403);
    assert_eq!(e["error_code"], "session_not_found");

    let (s, e) = a.grant("refresh_token", json!({"refresh_token": "tok-1"})).await;
    assert_eq!(s, 400);
    assert_eq!(e["msg"], "Invalid Refresh Token: Refresh Token Not Found");
}

#[tokio::test]
async fn refresh_reuse_inside_the_interval_gets_the_same_answer() {
    let a = Auth::start().await;
    let first = a.sign_in().await;
    let r1 = first["refresh_token"].as_str().unwrap();
    let (_, x) = a.grant("refresh_token", json!({"refresh_token": r1})).await;
    let (s, y) = a.grant("refresh_token", json!({"refresh_token": r1})).await;
    assert_eq!(s, 200);
    assert_eq!(x["refresh_token"], y["refresh_token"]);
}

#[tokio::test]
async fn minted_bad_tokens_fail_as_named() {
    let a = Auth::start().await;
    let good = a.fake.mint(&TokenSpec::for_user(&a.user));
    assert!(a.verify(&good).await.is_ok());
    assert_eq!(a.get_user(&good).await.0, 200);

    let expired = a.fake.mint(&TokenSpec::for_user(&a.user).expired());
    assert!(a.verify(&expired).await.unwrap_err().contains("Expired"));
    let (s, e) = a.get_user(&expired).await;
    assert_eq!(s, 403);
    assert_eq!(e["error_code"], "bad_jwt");

    let wrong_aud = a
        .fake
        .mint(&TokenSpec::for_user(&a.user).audience("someone-else"));
    assert!(a.verify(&wrong_aud).await.unwrap_err().contains("Audience"));
    let aud_list = a
        .fake
        .mint(&TokenSpec::for_user(&a.user).audience(json!(["x", "authenticated"])));
    assert!(
        a.verify(&aud_list).await.is_ok(),
        "an array containing the audience passes"
    );

    let wrong_iss = a
        .fake
        .mint(&TokenSpec::for_user(&a.user).issuer("https://elsewhere.example/auth/v1"));
    assert!(a.verify(&wrong_iss).await.unwrap_err().contains("Issuer"));

    let stray = a.fake.mint(&TokenSpec::for_user(&a.user).unknown_kid());
    let kid = jsonwebtoken::decode_header(&stray).unwrap().kid.unwrap();
    assert!(a.fake.keys().iter().all(|(k, _)| *k != kid));
    assert_eq!(a.verify(&stray).await.unwrap_err(), "unknown kid");
    assert_eq!(a.get_user(&stray).await.0, 403);

    let legacy = a.fake.mint(&TokenSpec::for_user(&a.user).hs256());
    let header = jsonwebtoken::decode_header(&legacy).unwrap();
    assert_eq!(header.alg, Algorithm::HS256);
    assert!(header.kid.is_none());
    assert!(a.verify(&legacy).await.unwrap_err().contains("not allowed"));
    let mut v = Validation::new(Algorithm::HS256);
    v.set_audience(&["authenticated"]);
    v.set_issuer(&[a.fake.issuer()]);
    let key = DecodingKey::from_secret(a.fake.legacy_jwt_secret().as_bytes()).unwrap();
    jsonwebtoken::decode::<Value>(&legacy, &key, &v).expect("legacy secret verifies it");
    assert_eq!(
        a.get_user(&legacy).await.0,
        200,
        "the Auth server still takes legacy tokens"
    );

    let custom = a.fake.mint(
        &TokenSpec::for_user(&a.user)
            .claim("is_anonymous", true)
            .without_claim("email"),
    );
    let c = a.verify(&custom).await.unwrap();
    assert_eq!(c["is_anonymous"], true);
    assert!(c.get("email").is_none());
}

#[tokio::test]
async fn key_rotation() {
    let a = Auth::start().await;
    let old_kid = a.fake.current_kid().unwrap();
    let old_token = a.sign_in().await["access_token"].as_str().unwrap().to_owned();

    // Standby: listed, not signing.
    let standby = a.fake.add_standby_key(KeyAlg::Rs256);
    assert_eq!(a.jwks().await.keys.len(), 2);
    assert_eq!(a.fake.current_kid().unwrap(), old_kid);
    assert!(a.fake.promote_key(&standby));
    assert_eq!(a.fake.current_kid().unwrap(), standby);
    let rs = a.sign_in().await["access_token"].as_str().unwrap().to_owned();
    assert_eq!(jsonwebtoken::decode_header(&rs).unwrap().alg, Algorithm::RS256);
    assert!(a.verify(&rs).await.is_ok());
    assert!(
        a.verify(&old_token).await.is_ok(),
        "previously used key still listed"
    );
    assert!(
        a.fake
            .keys()
            .contains(&(old_kid.clone(), KeyState::PreviouslyUsed))
    );

    // Revoke the old key: its tokens stop verifying.
    assert!(!a.fake.revoke_key(&standby), "the key in use cannot be revoked");
    assert!(a.fake.revoke_key(&old_kid));
    assert_eq!(a.verify(&old_token).await.unwrap_err(), "unknown kid");
    assert_eq!(a.get_user(&old_token).await.0, 403);

    // Rotate without keeping the old key.
    let newest = a.fake.rotate_key(KeyAlg::Es256, false);
    let set = a.jwks().await;
    assert_eq!(set.keys.len(), 1);
    assert!(set.find(&newest).is_some());
    assert_eq!(a.verify(&rs).await.unwrap_err(), "unknown kid");

    // Rotate keeping it.
    let next = a.fake.rotate_key(KeyAlg::Es256, true);
    assert_eq!(a.jwks().await.keys.len(), 2);
    assert_eq!(a.fake.current_kid().unwrap(), next);
    let signed_by_old = a.fake.mint(&TokenSpec::for_user(&a.user).signed_by(&newest));
    assert!(a.verify(&signed_by_old).await.is_ok());

    // An HS256-only project: empty key set, HS256 sessions.
    a.fake.use_legacy_hs256_only();
    assert!(a.jwks().await.keys.is_empty());
    let hs = a.sign_in().await["access_token"].as_str().unwrap().to_owned();
    assert_eq!(jsonwebtoken::decode_header(&hs).unwrap().alg, Algorithm::HS256);
    assert_eq!(a.get_user(&hs).await.0, 200);
}

#[tokio::test]
async fn user_endpoint_and_logout() {
    let a = Auth::start().await;
    let (s, _, e) = a
        .send(
            a.http
                .get(a.url("auth/v1/user"))
                .header("apikey", a.fake.publishable_key()),
        )
        .await;
    assert_eq!(s, 401);
    assert_eq!(e["error_code"], "no_authorization");
    let (s, e) = a.get_user("not-a-jwt").await;
    assert_eq!(s, 403);
    assert_eq!(e["error_code"], "bad_jwt");

    let one = a.sign_in().await["access_token"].as_str().unwrap().to_owned();
    let two = a.sign_in().await["access_token"].as_str().unwrap().to_owned();
    let (s, _, _) = a
        .send(
            a.http
                .post(a.url("auth/v1/logout?scope=local"))
                .header("apikey", a.fake.publishable_key())
                .bearer_auth(&one),
        )
        .await;
    assert_eq!(s, 204);
    assert_eq!(a.get_user(&one).await.0, 403);
    assert_eq!(a.get_user(&two).await.0, 200);
    let (s, _, _) = a
        .send(
            a.http
                .post(a.url("auth/v1/logout"))
                .header("apikey", a.fake.publishable_key())
                .bearer_auth(&two),
        )
        .await;
    assert_eq!(s, 204);
    assert_eq!(a.get_user(&two).await.0, 403);
}

#[tokio::test]
async fn admin_create_user_needs_the_secret_key() {
    let a = Auth::start().await;
    let body = json!({"email": "grace@example.test", "password": "pw-2", "email_confirm": true});
    let (s, _, e) = a
        .send(
            a.http
                .post(a.url("auth/v1/admin/users"))
                .header("apikey", a.fake.publishable_key())
                .json(&body),
        )
        .await;
    assert_eq!(s, 403);
    assert_eq!(e["error_code"], "not_admin");

    let (s, _, u) = a
        .send(
            a.http
                .post(a.url("auth/v1/admin/users"))
                .header("apikey", a.fake.secret_key())
                .bearer_auth(a.fake.secret_key())
                .json(&body),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!(u["email"], "grace@example.test");
    assert_eq!(
        a.fake.user("grace@example.test").unwrap().id,
        u["id"].as_str().unwrap()
    );

    let (s, _, e) = a
        .send(
            a.http
                .post(a.url("auth/v1/admin/users"))
                .header("apikey", a.fake.secret_key())
                .json(&body),
        )
        .await;
    assert_eq!(s, 422);
    assert_eq!(e["error_code"], "email_exists");

    let (s, _, _) = a
        .send(
            a.http
                .post(a.url("auth/v1/token?grant_type=password"))
                .header("apikey", a.fake.publishable_key())
                .json(&json!({"email": "grace@example.test", "password": "pw-2"})),
        )
        .await;
    assert_eq!(s, 200);
}

#[tokio::test]
async fn admin_delete_user_needs_the_secret_key_and_ends_the_sessions() {
    let a = Auth::start().await;
    let session = a.sign_in().await;
    let token = session["access_token"].as_str().unwrap().to_owned();
    let refresh = session["refresh_token"].as_str().unwrap().to_owned();
    let path = format!("auth/v1/admin/users/{}", a.user.id);

    // The publishable key, or a user's own token, is not an admin.
    let (s, _, e) = a
        .send(
            a.http
                .delete(a.url(&path))
                .header("apikey", a.fake.publishable_key()),
        )
        .await;
    assert_eq!(s, 403);
    assert_eq!(e["error_code"], "not_admin");
    let (s, _, _) = a
        .send(
            a.http
                .delete(a.url(&path))
                .header("apikey", a.fake.secret_key())
                .bearer_auth(&token),
        )
        .await;
    assert_eq!(s, 403);
    assert!(a.fake.user_by_id(&a.user.id).is_some());

    // The secret key in `apikey` alone.
    let (s, _, b) = a
        .send(a.http.delete(a.url(&path)).header("apikey", a.fake.secret_key()))
        .await;
    assert_eq!(s, 200);
    assert_eq!(b, json!({}));
    assert!(a.fake.user_by_id(&a.user.id).is_none());
    assert!(a.fake.user(&a.user.email).is_none());
    // Its sessions ended: the token and the refresh token no longer work.
    assert_eq!(a.get_user(&token).await.0, 403);
    let (s, _) = a
        .grant("refresh_token", json!({ "refresh_token": refresh }))
        .await;
    assert!((400..500).contains(&s), "{s}");

    // Again: gone.
    let (s, _, e) = a
        .send(a.http.delete(a.url(&path)).header("apikey", a.fake.secret_key()))
        .await;
    assert_eq!(s, 404);
    assert_eq!(e["error_code"], "user_not_found");
    let (s, _, e) = a
        .send(
            a.http
                .delete(a.url("auth/v1/admin/users/not-a-uuid"))
                .header("apikey", a.fake.secret_key()),
        )
        .await;
    assert_eq!(s, 404);
    assert_eq!(e["error_code"], "validation_failed");
}
