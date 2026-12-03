//! A fake of Supabase Auth (the `/auth/v1` part of a project), with the
//! API-key gate in front of it.
//!
//! Surface, all under the fake's root URL (what `SUPABASE_URL` should be):
//!
//! | Route | Needs | Does |
//! |---|---|---|
//! | `GET /auth/v1/.well-known/jwks.json` | nothing (public, as the docs show it fetched without a key) | the public keys not revoked |
//! | `POST /auth/v1/token?grant_type=password` | `apikey` | `{email, password}` → a session |
//! | `POST /auth/v1/token?grant_type=refresh_token` | `apikey` | `{refresh_token}` → a new session; refresh tokens are single use |
//! | `GET /auth/v1/user` | `apikey`, `Authorization: Bearer <jwt>` | the user, for a token that verifies and whose session lives |
//! | `POST /auth/v1/logout?scope=global\|local\|others` | `apikey`, bearer | ends sessions; 204 |
//! | `POST /auth/v1/admin/users` | the secret key | creates a user |
//! | `DELETE /auth/v1/admin/users/{id}` | the secret key | deletes the user and ends their sessions; `{}`, or 404 `user_not_found` |
//!
//! Keys: one ES256 key is made at start and signs access tokens. Every
//! key, API key and the legacy HS256 secret is generated at start unless
//! the caller passes one. Rotation, standby keys, revocation and an
//! HS256-only project are test helpers ([`FakeSupabaseAuth::rotate_key`]
//! and the functions after it). [`TokenSpec`] mints tokens directly: valid,
//! expired, for another audience or issuer, under an unknown `kid`, or HS256.
//!
//! Errors use the Auth server's body, `{"code", "error_code", "msg"}`, and
//! the gateway's `{"message", "hint"}` for a missing or wrong `apikey`.
//! Where the fake guessed, the code says "Guess:". The `id_token` grant
//! (Sign in with Apple) is not here yet: phase 1 does not use it.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde_json::{Map, Value, json};
use url::Url;

use crate::keys::{EcKey, RsaKey, random_hex};
use crate::serve::{Served, serve_listener};

/// An asymmetric signing algorithm Supabase offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAlg {
    /// P-256, the recommended default.
    Es256,
    /// RSA-2048.
    Rs256,
}

/// How the fake behaves.
#[derive(Debug, Clone)]
pub struct FakeSupabaseAuthConfig {
    /// The publishable key (`sb_publishable_…`); generated when `None`.
    pub publishable_key: Option<String>,
    /// The secret key (`sb_secret_…`); generated when `None`.
    pub secret_key: Option<String>,
    /// The legacy shared JWT secret (HS256); generated when `None`.
    pub legacy_jwt_secret: Option<String>,
    /// Lifetime of access tokens (`expires_in`).
    pub access_token_ttl: Duration,
    /// How long after its first use a refresh token may be used again and
    /// get the same answer. The hosted default is 10 seconds; 0 makes every
    /// reuse a failure.
    pub refresh_reuse_interval: Duration,
    /// The algorithm of the key made at start.
    pub initial_key: KeyAlg,
    /// Where to listen; port 0 picks a free port.
    pub addr: SocketAddr,
}

impl Default for FakeSupabaseAuthConfig {
    fn default() -> Self {
        Self {
            publishable_key: None,
            secret_key: None,
            legacy_jwt_secret: None,
            access_token_ttl: Duration::from_secs(3600),
            refresh_reuse_interval: Duration::from_secs(10),
            initial_key: KeyAlg::Es256,
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        }
    }
}

/// Why the fake could not start.
#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    /// Binding the port.
    #[error("fake Supabase Auth could not start: {0}")]
    Io(#[from] std::io::Error),
    /// A URL that does not parse.
    #[error("fake Supabase Auth built a bad URL: {0}")]
    Url(#[from] url::ParseError),
}

/// A user the fake knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    /// `sub` in their tokens.
    pub id: String,
    /// Their email.
    pub email: String,
}

/// Which API key a request carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeyUsed {
    /// None.
    None,
    /// The publishable key.
    Publishable,
    /// The secret key.
    Secret,
    /// Something else.
    Invalid,
}

/// One request as the fake received it.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    /// Order of arrival, from 1.
    pub seq: u64,
    /// The method.
    pub method: String,
    /// Path and query.
    pub path: String,
    /// Every header, names lowercase.
    pub headers: Vec<(String, String)>,
    /// The body as JSON; `Null` when it is not JSON.
    pub body: Value,
    /// The API key it carried.
    pub api_key: ApiKeyUsed,
    /// The status answered.
    pub status: u16,
}

impl RecordedRequest {
    /// The first value of a header (name in any case).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// How a minted token's key is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
enum KeyChoice {
    Current,
    Kid(String),
    UnknownKid,
    Hs256,
}

/// A token to mint with [`FakeSupabaseAuth::mint`]. By default it is what
/// the password grant would issue for the user, minus the session (no
/// `session_id` unless set with [`TokenSpec::claim`]).
#[derive(Debug, Clone)]
pub struct TokenSpec {
    sub: String,
    email: String,
    lifetime: i64,
    audience: Option<Value>,
    issuer: Option<String>,
    key: KeyChoice,
    claims: Map<String, Value>,
    removed: Vec<String>,
}

impl TokenSpec {
    /// A token for `user`, valid for an hour.
    pub fn for_user(user: &User) -> Self {
        Self {
            sub: user.id.clone(),
            email: user.email.clone(),
            lifetime: 3600,
            audience: None,
            issuer: None,
            key: KeyChoice::Current,
            claims: Map::new(),
            removed: Vec::new(),
        }
    }

    /// Expired an hour ago (beyond any reasonable leeway); issued two
    /// hours ago.
    pub fn expired(mut self) -> Self {
        self.lifetime = -3600;
        self
    }

    /// Expires `secs` seconds after now (negative: in the past).
    pub fn expires_in(mut self, secs: i64) -> Self {
        self.lifetime = secs;
        self
    }

    /// `aud` set to this value (a string or an array).
    pub fn audience(mut self, aud: impl Into<Value>) -> Self {
        self.audience = Some(aud.into());
        self
    }

    /// `iss` set to this value.
    pub fn issuer(mut self, iss: impl Into<String>) -> Self {
        self.issuer = Some(iss.into());
        self
    }

    /// Signed by a fresh key the JWKS does not list, under a random `kid`.
    pub fn unknown_kid(mut self) -> Self {
        self.key = KeyChoice::UnknownKid;
        self
    }

    /// Signed by the listed key with this `kid` (in use, standby or
    /// previously used).
    pub fn signed_by(mut self, kid: impl Into<String>) -> Self {
        self.key = KeyChoice::Kid(kid.into());
        self
    }

    /// HS256 with the legacy shared secret, no `kid`: the legacy path.
    pub fn hs256(mut self) -> Self {
        self.key = KeyChoice::Hs256;
        self
    }

    /// Sets (or replaces) one claim.
    pub fn claim(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.claims.insert(name.to_owned(), value.into());
        self
    }

    /// Leaves one claim out.
    pub fn without_claim(mut self, name: &str) -> Self {
        self.removed.push(name.to_owned());
        self
    }
}

/// Where a signing key stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    /// Signs new tokens.
    InUse,
    /// Listed, not yet signing.
    Standby,
    /// Listed, signed earlier tokens.
    PreviouslyUsed,
}

#[derive(Clone)]
enum Material {
    Ec(EcKey),
    Rsa(RsaKey),
}

#[derive(Clone)]
struct SigningKey {
    kid: String,
    material: Material,
    state: KeyState,
}

impl SigningKey {
    fn generate(alg: KeyAlg, state: KeyState) -> Self {
        let material = match alg {
            KeyAlg::Es256 => Material::Ec(EcKey::generate()),
            KeyAlg::Rs256 => Material::Rsa(RsaKey::generate()),
        };
        let kid = match &material {
            Material::Ec(k) => k.kid.clone(),
            Material::Rsa(k) => k.kid.clone(),
        };
        Self { kid, material, state }
    }

    fn algorithm(&self) -> Algorithm {
        match self.material {
            Material::Ec(_) => Algorithm::ES256,
            Material::Rsa(_) => Algorithm::RS256,
        }
    }

    fn encoding_key(&self) -> EncodingKey {
        match &self.material {
            Material::Ec(k) => k.encoding_key(),
            Material::Rsa(k) => k.encoding_key(),
        }
    }

    fn decoding_key(&self) -> DecodingKey {
        match &self.material {
            Material::Ec(k) => k.decoding_key(),
            Material::Rsa(k) => k.decoding_key(),
        }
    }

    fn jwk(&self) -> Value {
        match &self.material {
            Material::Ec(k) => k.jwk(),
            Material::Rsa(k) => k.jwk(),
        }
    }
}

struct UserRec {
    id: String,
    email: String,
    password: String,
    created_at: String,
    user_metadata: Value,
    app_metadata: Value,
}

struct RefreshRec {
    session_id: String,
    /// When it was first exchanged, and the token that replaced it.
    used: Option<(Instant, String)>,
}

struct World {
    keys: Vec<SigningKey>,
    /// No asymmetric key signs: tokens are HS256 with the legacy secret.
    legacy_only: bool,
    users: Vec<UserRec>,
    /// Session id → (user id, alive).
    sessions: BTreeMap<String, (String, bool)>,
    refresh: BTreeMap<String, RefreshRec>,
    requests: Vec<RecordedRequest>,
}

struct Shared {
    cfg: FakeSupabaseAuthConfig,
    publishable: String,
    secret: String,
    legacy_secret: String,
    issuer: String,
    world: Mutex<World>,
}

impl Shared {
    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A running fake Supabase Auth.
pub struct FakeSupabaseAuth {
    shared: Arc<Shared>,
    url: Url,
    served: Option<Served>,
}

impl std::fmt::Debug for FakeSupabaseAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeSupabaseAuth")
            .field("url", &self.url.as_str())
            .finish_non_exhaustive()
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn rfc3339_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

impl FakeSupabaseAuth {
    /// Starts the fake with one signing key of `cfg.initial_key`.
    pub async fn start(cfg: FakeSupabaseAuthConfig) -> Result<Self, FakeError> {
        let listener = tokio::net::TcpListener::bind(cfg.addr).await?;
        let url = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
        let issuer = format!("{url}auth/v1");
        let first = SigningKey::generate(cfg.initial_key, KeyState::InUse);
        let shared = Arc::new(Shared {
            publishable: cfg
                .publishable_key
                .clone()
                .unwrap_or_else(|| format!("sb_publishable_fake{}", random_hex(16))),
            secret: cfg
                .secret_key
                .clone()
                .unwrap_or_else(|| format!("sb_secret_fake{}", random_hex(16))),
            legacy_secret: cfg.legacy_jwt_secret.clone().unwrap_or_else(|| random_hex(40)),
            issuer,
            cfg,
            world: Mutex::new(World {
                keys: vec![first],
                legacy_only: false,
                users: Vec::new(),
                sessions: BTreeMap::new(),
                refresh: BTreeMap::new(),
                requests: Vec::new(),
            }),
        });
        let router = Router::new().fallback(handle).with_state(shared.clone());
        let served = serve_listener(router, listener)?;
        tracing::info!(url = %url, "fake supabase auth listening");
        Ok(Self {
            shared,
            url,
            served: Some(served),
        })
    }

    /// `http://127.0.0.1:<port>/`: what `SUPABASE_URL` should be.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// `<url>auth/v1`: the `iss` of its tokens (`SUPABASE_JWT_ISSUER`).
    pub fn issuer(&self) -> &str {
        &self.shared.issuer
    }

    /// `<issuer>/.well-known/jwks.json` (`SUPABASE_JWKS_URL`).
    pub fn jwks_url(&self) -> String {
        format!("{}/.well-known/jwks.json", self.shared.issuer)
    }

    /// The audience of user tokens.
    pub fn audience(&self) -> &'static str {
        "authenticated"
    }

    /// The publishable key (`SUPABASE_PUBLISHABLE_KEY`).
    pub fn publishable_key(&self) -> &str {
        &self.shared.publishable
    }

    /// The secret key (`SUPABASE_SECRET_KEY`).
    pub fn secret_key(&self) -> &str {
        &self.shared.secret
    }

    /// The legacy HS256 secret (`SUPABASE_JWT_SECRET`).
    pub fn legacy_jwt_secret(&self) -> &str {
        &self.shared.legacy_secret
    }

    /// Creates a user with a confirmed email.
    pub fn create_user(&self, email: &str, password: &str) -> User {
        let mut w = self.shared.world();
        insert_user(&mut w, email, password, json!({}), json!({}))
    }

    /// The user with this email.
    pub fn user(&self, email: &str) -> Option<User> {
        self.shared
            .world()
            .users
            .iter()
            .find(|u| u.email == email)
            .map(|u| User {
                id: u.id.clone(),
                email: u.email.clone(),
            })
    }

    /// The user with this id.
    pub fn user_by_id(&self, id: &str) -> Option<User> {
        self.shared
            .world()
            .users
            .iter()
            .find(|u| u.id == id)
            .map(|u| User {
                id: u.id.clone(),
                email: u.email.clone(),
            })
    }

    /// Mints a token directly. Panics on a `signed_by` kid that is not listed.
    pub fn mint(&self, spec: &TokenSpec) -> String {
        let w = self.shared.world();
        mint(&self.shared, &w, spec)
    }

    /// The JWKS document as served.
    pub fn jwks(&self) -> Value {
        jwks(&self.shared.world())
    }

    /// The `kid` of the key signing new tokens; `None` when HS256 only.
    pub fn current_kid(&self) -> Option<String> {
        let w = self.shared.world();
        if w.legacy_only {
            return None;
        }
        w.keys
            .iter()
            .find(|k| k.state == KeyState::InUse)
            .map(|k| k.kid.clone())
    }

    /// Every listed key and its state.
    pub fn keys(&self) -> Vec<(String, KeyState)> {
        self.shared
            .world()
            .keys
            .iter()
            .map(|k| (k.kid.clone(), k.state))
            .collect()
    }

    /// Makes a new key of `alg` the one in use and returns its `kid`. The
    /// key in use before stays listed as previously used when `keep_old`,
    /// and is dropped from the JWKS otherwise.
    pub fn rotate_key(&self, alg: KeyAlg, keep_old: bool) -> String {
        let mut w = self.shared.world();
        let new = SigningKey::generate(alg, KeyState::InUse);
        let kid = new.kid.clone();
        retire_current(&mut w, keep_old);
        w.keys.push(new);
        w.legacy_only = false;
        kid
    }

    /// Adds a listed, not yet signing key; returns its `kid`.
    pub fn add_standby_key(&self, alg: KeyAlg) -> String {
        let new = SigningKey::generate(alg, KeyState::Standby);
        let kid = new.kid.clone();
        self.shared.world().keys.push(new);
        kid
    }

    /// Makes a standby key the one in use; the old one stays listed as
    /// previously used. False when `kid` is not a standby key.
    pub fn promote_key(&self, kid: &str) -> bool {
        let mut w = self.shared.world();
        if !w
            .keys
            .iter()
            .any(|k| k.kid == kid && k.state == KeyState::Standby)
        {
            return false;
        }
        retire_current(&mut w, true);
        for k in &mut w.keys {
            if k.kid == kid {
                k.state = KeyState::InUse;
            }
        }
        w.legacy_only = false;
        true
    }

    /// Revokes a key that is not in use: it leaves the JWKS and its tokens
    /// stop verifying at `/user`. False when unknown or in use (Supabase
    /// does not revoke the key in use).
    pub fn revoke_key(&self, kid: &str) -> bool {
        let mut w = self.shared.world();
        let before = w.keys.len();
        w.keys.retain(|k| !(k.kid == kid && k.state != KeyState::InUse));
        w.keys.len() != before
    }

    /// Turns the project into an HS256-only one: every asymmetric key is
    /// dropped, the JWKS is empty and tokens are signed with the legacy
    /// secret.
    pub fn use_legacy_hs256_only(&self) {
        let mut w = self.shared.world();
        w.keys.clear();
        w.legacy_only = true;
    }

    /// Every request so far, in order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.shared.world().requests.clone()
    }

    /// Stops serving.
    pub async fn shutdown(mut self) {
        if let Some(s) = self.served.take() {
            s.shutdown().await;
        }
    }
}

fn retire_current(w: &mut World, keep_old: bool) {
    if keep_old {
        for k in &mut w.keys {
            if k.state == KeyState::InUse {
                k.state = KeyState::PreviouslyUsed;
            }
        }
    } else {
        w.keys.retain(|k| k.state != KeyState::InUse);
    }
}

fn insert_user(
    w: &mut World,
    email: &str,
    password: &str,
    user_metadata: Value,
    app_metadata: Value,
) -> User {
    let id = uuid::Uuid::new_v4().to_string();
    let mut app = json!({"provider": "email", "providers": ["email"]});
    if let (Some(a), Some(extra)) = (app.as_object_mut(), app_metadata.as_object()) {
        for (k, v) in extra {
            a.insert(k.clone(), v.clone());
        }
    }
    w.users.push(UserRec {
        id: id.clone(),
        email: email.to_owned(),
        password: password.to_owned(),
        created_at: rfc3339_now(),
        user_metadata,
        app_metadata: app,
    });
    User {
        id,
        email: email.to_owned(),
    }
}

fn jwks(w: &World) -> Value {
    json!({ "keys": w.keys.iter().map(SigningKey::jwk).collect::<Vec<_>>() })
}

fn user_json(u: &UserRec) -> Value {
    json!({
        "id": u.id,
        "aud": "authenticated",
        "role": "authenticated",
        "email": u.email,
        "email_confirmed_at": u.created_at,
        "phone": "",
        "confirmed_at": u.created_at,
        "last_sign_in_at": rfc3339_now(),
        "app_metadata": u.app_metadata,
        "user_metadata": u.user_metadata,
        "identities": [],
        "created_at": u.created_at,
        "updated_at": u.created_at,
        "is_anonymous": false,
    })
}

fn mint(s: &Shared, w: &World, spec: &TokenSpec) -> String {
    let iat = if spec.lifetime < 0 {
        now() + spec.lifetime - 3600
    } else {
        now()
    };
    let exp = now() + spec.lifetime;
    let (app_metadata, user_metadata) = w.users.iter().find(|u| u.id == spec.sub).map_or(
        (json!({"provider": "email", "providers": ["email"]}), json!({})),
        |u| (u.app_metadata.clone(), u.user_metadata.clone()),
    );
    let mut claims = json!({
        "iss": spec.issuer.clone().unwrap_or_else(|| s.issuer.clone()),
        "sub": spec.sub,
        "aud": spec.audience.clone().unwrap_or_else(|| json!("authenticated")),
        "exp": exp,
        "iat": iat,
        "email": spec.email,
        "phone": "",
        "app_metadata": app_metadata,
        "user_metadata": user_metadata,
        "role": "authenticated",
        "aal": "aal1",
        "amr": [{"method": "password", "timestamp": iat}],
        "is_anonymous": false,
    });
    if let Some(c) = claims.as_object_mut() {
        for (k, v) in &spec.claims {
            c.insert(k.clone(), v.clone());
        }
        for k in &spec.removed {
            c.remove(k);
        }
    }
    let choice = if w.legacy_only && spec.key == KeyChoice::Current {
        &KeyChoice::Hs256
    } else {
        &spec.key
    };
    let (header, key) = match choice {
        KeyChoice::Hs256 => (
            Header::new(Algorithm::HS256),
            EncodingKey::from_secret(s.legacy_secret.as_bytes()).expect("HMAC key"),
        ),
        KeyChoice::UnknownKid => {
            let stray = SigningKey::generate(KeyAlg::Es256, KeyState::Standby);
            let mut h = Header::new(stray.algorithm());
            h.kid = Some(stray.kid.clone());
            (h, stray.encoding_key())
        }
        KeyChoice::Current | KeyChoice::Kid(_) => {
            let k = w
                .keys
                .iter()
                .find(|k| match choice {
                    KeyChoice::Kid(kid) => &k.kid == kid,
                    _ => k.state == KeyState::InUse,
                })
                .expect("the chosen signing key is listed");
            let mut h = Header::new(k.algorithm());
            h.kid = Some(k.kid.clone());
            (h, k.encoding_key())
        }
    };
    jsonwebtoken::encode(&header, &claims, &key).expect("token signs")
}

/// The fake's answer before recording.
struct Answer {
    status: u16,
    body: Option<Value>,
    headers: Vec<(&'static str, String)>,
}

impl Answer {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body: Some(body),
            headers: Vec::new(),
        }
    }

    /// The Auth server's error body.
    fn auth_error(status: u16, code: &str, msg: impl Into<String>) -> Self {
        Self {
            status,
            body: Some(json!({"code": status, "error_code": code, "msg": msg.into()})),
            headers: vec![("x-sb-error-code", code.to_owned())],
        }
    }
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

fn query_param(uri: &Uri, name: &str) -> Option<String> {
    let q = uri.query()?;
    url::form_urlencoded::parse(q.as_bytes())
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

fn api_key_used(s: &Shared, headers: &HeaderMap, uri: &Uri) -> ApiKeyUsed {
    let key = header_str(headers, "apikey")
        .map(str::to_owned)
        .or_else(|| query_param(uri, "apikey"));
    match key.as_deref() {
        None => ApiKeyUsed::None,
        Some(k) if k == s.publishable => ApiKeyUsed::Publishable,
        Some(k) if k == s.secret => ApiKeyUsed::Secret,
        Some(_) => ApiKeyUsed::Invalid,
    }
}

async fn handle(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let api_key = api_key_used(&s, &headers, &uri);
    let answer = route(&s, &method, &uri, &headers, &body, api_key);
    {
        let mut w = s.world();
        let seq = w.requests.len() as u64 + 1;
        w.requests.push(RecordedRequest {
            seq,
            method: method.to_string(),
            path: uri
                .path_and_query()
                .map_or_else(|| uri.path().to_owned(), |p| p.to_string()),
            headers: headers
                .iter()
                .map(|(k, v)| {
                    (
                        k.as_str().to_owned(),
                        String::from_utf8_lossy(v.as_bytes()).into_owned(),
                    )
                })
                .collect(),
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            api_key,
            status: answer.status,
        });
    }
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut resp = match answer.body {
        Some(b) => (status, [("content-type", "application/json")], b.to_string()).into_response(),
        None => status.into_response(),
    };
    for (name, value) in answer.headers {
        if let Ok(v) = HeaderValue::from_str(&value) {
            resp.headers_mut().insert(name, v);
        }
    }
    resp
}

fn route(
    s: &Shared,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &Bytes,
    key: ApiKeyUsed,
) -> Answer {
    let path = uri.path();
    if path == "/auth/v1/.well-known/jwks.json" && method == Method::GET {
        let mut a = Answer::json(200, jwks(&s.world()));
        a.headers
            .push(("cache-control", "public, max-age=600".to_owned()));
        return a;
    }
    // The gateway, before anything else.
    match key {
        ApiKeyUsed::None => {
            return Answer {
                status: 401,
                body: Some(json!({
                    "message": "No API key found in request",
                    "hint": "No `apikey` request header or url param was found."
                })),
                headers: vec![("sb-error-code", "UNAUTHORIZED_MISSING_API_KEY".to_owned())],
            };
        }
        ApiKeyUsed::Invalid => {
            // Guess: the hint's wording.
            return Answer::json(
                401,
                json!({
                    "message": "Invalid API key",
                    "hint": "Double check your Supabase `anon` or `service_role` API key."
                }),
            );
        }
        ApiKeyUsed::Secret
            if header_str(headers, "user-agent").is_some_and(|ua| ua.starts_with("Mozilla/")) =>
        {
            // Guess: the wording; the 401 itself is documented.
            return Answer::json(
                401,
                json!({
                    "message": "Forbidden use of secret API key in browser",
                    "hint": "Secret API keys can only be used in a protected environment and should never be used in a browser."
                }),
            );
        }
        _ => {}
    }
    match (method.as_str(), path) {
        ("POST", "/auth/v1/token") => token(s, uri, body),
        ("GET", "/auth/v1/user") => get_user(s, headers),
        ("POST", "/auth/v1/logout") => logout(s, uri, headers),
        ("POST", "/auth/v1/admin/users") => admin_create_user(s, headers, body, key),
        ("DELETE", p) if p.starts_with("/auth/v1/admin/users/") => {
            admin_delete_user(s, headers, &p["/auth/v1/admin/users/".len()..], key)
        }
        _ => Answer::auth_error(404, "not_found", "Not Found"),
    }
}

fn parse_json(body: &Bytes) -> Result<Map<String, Value>, Answer> {
    if body.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(Answer::auth_error(
            400,
            "bad_json",
            "Could not parse request body as JSON: expected an object",
        )),
        Err(e) => Err(Answer::auth_error(
            400,
            "bad_json",
            format!("Could not parse request body as JSON: {e}"),
        )),
    }
}

fn token(s: &Shared, uri: &Uri, body: &Bytes) -> Answer {
    let params = match parse_json(body) {
        Ok(p) => p,
        Err(a) => return a,
    };
    let field = |name: &str| {
        params
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    match query_param(uri, "grant_type").as_deref() {
        Some("password") => {
            let (email, password) = (field("email"), field("password"));
            if email.is_empty() && field("phone").is_empty() {
                return Answer::auth_error(400, "validation_failed", "missing email or phone");
            }
            let mut w = s.world();
            let Some(user_id) = w
                .users
                .iter()
                .find(|u| {
                    u.email.eq_ignore_ascii_case(&email) && u.password == password && !password.is_empty()
                })
                .map(|u| u.id.clone())
            else {
                return Answer::auth_error(400, "invalid_credentials", "Invalid login credentials");
            };
            let session_id = uuid::Uuid::new_v4().to_string();
            w.sessions.insert(session_id.clone(), (user_id.clone(), true));
            let refresh = new_refresh(&mut w, &session_id);
            Answer::json(200, session_json(s, &w, &user_id, &session_id, &refresh))
        }
        Some("refresh_token") => {
            let presented = field("refresh_token");
            let mut w = s.world();
            let not_found = || {
                Answer::auth_error(
                    400,
                    "refresh_token_not_found",
                    "Invalid Refresh Token: Refresh Token Not Found",
                )
            };
            let Some(rec) = w.refresh.get(&presented) else {
                return not_found();
            };
            let session_id = rec.session_id.clone();
            let Some((user_id, true)) = w.sessions.get(&session_id).cloned() else {
                return not_found();
            };
            let next = match &rec.used {
                None => {
                    let next = new_refresh(&mut w, &session_id);
                    if let Some(r) = w.refresh.get_mut(&presented) {
                        r.used = Some((Instant::now(), next.clone()));
                    }
                    next
                }
                Some((at, next)) if at.elapsed() < s.cfg.refresh_reuse_interval => next.clone(),
                Some(_) => {
                    // Reuse outside the interval ends the session.
                    if let Some(sess) = w.sessions.get_mut(&session_id) {
                        sess.1 = false;
                    }
                    return Answer::auth_error(
                        400,
                        "refresh_token_already_used",
                        "Invalid Refresh Token: Already Used",
                    );
                }
            };
            Answer::json(200, session_json(s, &w, &user_id, &session_id, &next))
        }
        // GoTrue answers an unknown grant this way.
        _ => Answer::auth_error(400, "invalid_credentials", "unsupported_grant_type"),
    }
}

fn new_refresh(w: &mut World, session_id: &str) -> String {
    let token = random_hex(12);
    w.refresh.insert(
        token.clone(),
        RefreshRec {
            session_id: session_id.to_owned(),
            used: None,
        },
    );
    token
}

fn session_json(s: &Shared, w: &World, user_id: &str, session_id: &str, refresh: &str) -> Value {
    let u = w
        .users
        .iter()
        .find(|u| u.id == user_id)
        .expect("session user exists");
    let ttl = s.cfg.access_token_ttl.as_secs() as i64;
    let spec = TokenSpec::for_user(&User {
        id: u.id.clone(),
        email: u.email.clone(),
    })
    .expires_in(ttl)
    .claim("session_id", session_id);
    let access = mint(s, w, &spec);
    json!({
        "access_token": access,
        "token_type": "bearer",
        "expires_in": ttl,
        "expires_at": now() + ttl,
        "refresh_token": refresh,
        "user": user_json(u),
        "weak_password": null,
    })
}

/// Verifies a bearer token as the Auth server does: signature by a listed
/// key (or the legacy secret), expiry, live session.
fn verify_bearer(s: &Shared, headers: &HeaderMap) -> Result<(String, Option<String>), Answer> {
    let Some(token) = header_str(headers, "authorization")
        .and_then(|h| h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")))
        .filter(|t| !t.is_empty())
    else {
        return Err(Answer::auth_error(
            401,
            "no_authorization",
            "This endpoint requires a valid Bearer token",
        ));
    };
    let bad = |detail: &str| {
        Answer::auth_error(
            403,
            "bad_jwt",
            format!("invalid JWT: unable to parse or verify signature, {detail}"),
        )
    };
    let header = jsonwebtoken::decode_header(token).map_err(|e| bad(&e.to_string()))?;
    let w = s.world();
    let key = match header.alg {
        Algorithm::HS256 => {
            DecodingKey::from_secret(s.legacy_secret.as_bytes()).map_err(|e| bad(&e.to_string()))?
        }
        Algorithm::ES256 | Algorithm::RS256 => {
            let k = w
                .keys
                .iter()
                .find(|k| Some(&k.kid) == header.kid.as_ref() && k.algorithm() == header.alg)
                .ok_or_else(|| bad("token is unverifiable: error while executing keyfunc: invalid kid"))?;
            k.decoding_key()
        }
        _ => return Err(bad("token signature is invalid: signing method is invalid")),
    };
    let mut v = Validation::new(header.alg);
    v.validate_aud = false;
    v.leeway = 0;
    v.required_spec_claims = ["exp", "sub"].iter().map(|c| (*c).to_owned()).collect();
    let data = jsonwebtoken::decode::<Value>(token, &key, &v).map_err(|e| match e.kind() {
        jsonwebtoken::errors::ErrorKind::ExpiredSignature => {
            bad("token has invalid claims: token is expired")
        }
        _ => bad(&e.to_string()),
    })?;
    let sub = data.claims["sub"].as_str().unwrap_or_default().to_owned();
    let session = data.claims["session_id"].as_str().map(str::to_owned);
    if let Some(sid) = &session
        && !matches!(w.sessions.get(sid), Some((_, true)))
    {
        return Err(Answer::auth_error(
            403,
            "session_not_found",
            "Session from session_id claim in JWT does not exist",
        ));
    }
    if !w.users.iter().any(|u| u.id == sub) {
        return Err(Answer::auth_error(
            403,
            "user_not_found",
            "User from sub claim in JWT does not exist",
        ));
    }
    Ok((sub, session))
}

fn get_user(s: &Shared, headers: &HeaderMap) -> Answer {
    match verify_bearer(s, headers) {
        Ok((sub, _)) => {
            let w = s.world();
            let u = w
                .users
                .iter()
                .find(|u| u.id == sub)
                .expect("verified user exists");
            Answer::json(200, user_json(u))
        }
        Err(a) => a,
    }
}

fn logout(s: &Shared, uri: &Uri, headers: &HeaderMap) -> Answer {
    let (sub, session) = match verify_bearer(s, headers) {
        Ok(x) => x,
        Err(a) => return a,
    };
    let scope = query_param(uri, "scope").unwrap_or_else(|| "global".to_owned());
    let mut w = s.world();
    for (sid, (uid, alive)) in w.sessions.iter_mut() {
        let this = session.as_deref() == Some(sid.as_str());
        let end = *uid == sub
            && match scope.as_str() {
                "local" => this,
                "others" => !this,
                _ => true,
            };
        if end {
            *alive = false;
        }
    }
    Answer {
        status: 204,
        body: None,
        headers: Vec::new(),
    }
}

/// The secret key, and no bearer token but the secret key itself. A user's
/// own bearer token, or the publishable key alone, is not an admin.
fn is_admin(s: &Shared, headers: &HeaderMap, key: ApiKeyUsed) -> bool {
    let bearer = header_str(headers, "authorization").and_then(|h| h.strip_prefix("Bearer "));
    key == ApiKeyUsed::Secret && bearer.is_none_or(|b| b == s.secret)
}

/// `DELETE /auth/v1/admin/users/{id}`: the user goes, and their sessions
/// end. A hard delete (the fake has no soft one); a body is ignored.
fn admin_delete_user(s: &Shared, headers: &HeaderMap, id: &str, key: ApiKeyUsed) -> Answer {
    if !is_admin(s, headers, key) {
        return Answer::auth_error(403, "not_admin", "User not allowed");
    }
    let Ok(id) = uuid::Uuid::parse_str(id) else {
        return Answer::auth_error(404, "validation_failed", "user_id must be an UUID");
    };
    let id = id.to_string();
    let mut w = s.world();
    let before = w.users.len();
    w.users.retain(|u| u.id != id);
    if w.users.len() == before {
        return Answer::auth_error(404, "user_not_found", "User not found");
    }
    for (uid, alive) in w.sessions.values_mut() {
        if *uid == id {
            *alive = false;
        }
    }
    Answer::json(200, json!({}))
}

fn admin_create_user(s: &Shared, headers: &HeaderMap, body: &Bytes, key: ApiKeyUsed) -> Answer {
    if !is_admin(s, headers, key) {
        return Answer::auth_error(403, "not_admin", "User not allowed");
    }
    let params = match parse_json(body) {
        Ok(p) => p,
        Err(a) => return a,
    };
    let email = params.get("email").and_then(Value::as_str).unwrap_or_default();
    let password = params.get("password").and_then(Value::as_str).unwrap_or_default();
    if email.is_empty() || !email.contains('@') {
        return Answer::auth_error(
            400,
            "validation_failed",
            "Unable to validate email address: invalid format",
        );
    }
    let mut w = s.world();
    if w.users.iter().any(|u| u.email.eq_ignore_ascii_case(email)) {
        return Answer::auth_error(
            422,
            "email_exists",
            "A user with this email address has already been registered",
        );
    }
    let user = insert_user(
        &mut w,
        email,
        password,
        params.get("user_metadata").cloned().unwrap_or_else(|| json!({})),
        params.get("app_metadata").cloned().unwrap_or_else(|| json!({})),
    );
    let rec = w.users.iter().find(|u| u.id == user.id).expect("just inserted");
    Answer::json(200, user_json(rec))
}
