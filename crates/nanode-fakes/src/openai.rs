//! A fake of OpenAI for "bring your own model account" (decision 0031): the
//! Responses API and the open-source "Sign in with ChatGPT" flow, on one
//! local listener.
//!
//! - **API** at [`FakeOpenAi::api_url`] (what `OPENAI_BASE_URL` should be,
//!   `…/v1`): `GET /v1/models` (an API key only, as a key check calls it)
//!   and `POST /v1/responses`, streamed (`response.created`, text deltas,
//!   `response.completed` with usage) or not. A bearer is an API key a test
//!   added ([`FakeOpenAi::accept_key`]) or a live access token from a
//!   sign-in. 401 `invalid_api_key` otherwise.
//! - **Plan rules**: a call with an access token must be what OpenAI allows
//!   another app on a ChatGPT plan: `store: false`, `stream: true`, none of
//!   the refused fields, no `role: "system"` item, no top-level `tools`
//!   other than functions. Else 400 `invalid_request_error` naming the
//!   problem. [`FakeOpenAi::set_plan_limit`] makes plan calls hit the usage
//!   limit, before answering (429) or mid-stream (`response.failed`), with
//!   `subscription_sharing_usage_limit_exceeded`.
//! - **Sign-in** at [`FakeOpenAi::auth_url`] (what `OPENAI_AUTH_URL` should
//!   be): no browser. [`FakeOpenAi::approve`] plays the user signing in at
//!   an authorize URL and answers the callback's query. Each registration
//!   (`dynamic_agent_client`) issues a new client id, bound to the account
//!   that signed in (OpenAI binds it to the user and workspace); a sign-in
//!   naming that id as any other account is refused as OpenAI refuses it
//!   (`3p_login_workspace_scope_denied`). Then
//!   `POST /api/accounts/oauth/token` (authorization code with PKCE, and
//!   refresh), `GET /.well-known/openid-configuration` and
//!   `POST /oauth/revoke`. Refresh tokens rotate; using an old one again
//!   answers 400 `invalid_grant` and ends the sign-in, as OpenAI does.
//!   ID tokens are unsigned (`alg: none`): Nanode does not check the
//!   signature of a token it fetched itself.
//!
//! Usage is deterministic: `input_tokens = ceil(body bytes / 4)`, of which
//! [`FakeOpenAiConfig::cached_tokens`] are cached, and
//! `output_tokens = ceil(answer text bytes / 4)`. A test that passes against
//! this fake proves Nanode's side only. Where the fake guessed, the code
//! says "Guess:".

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::anthropic::FakeError;
use crate::keys::random_hex;
use crate::serve::{Served, serve_listener};

/// The text every answer says.
pub const ANSWER_TEXT: &str = "Hello from the fake OpenAI.";
/// The scope that lets an app use the plan.
pub const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// The resource the tokens are for.
pub const RESOURCE: &str = "https://api.openai.com/v1";

/// Fields a plan call may not carry.
const PLAN_REFUSED: &[&str] = &[
    "background",
    "conversation",
    "max_output_tokens",
    "max_tool_calls",
    "metadata",
    "moderation",
    "multi_agent",
    "previous_response_id",
    "prompt",
    "prompt_cache_retention",
    "safety_identifier",
    "temperature",
    "top_logprobs",
    "top_p",
    "truncation",
    "user",
];

/// How the fake behaves.
#[derive(Debug, Clone)]
pub struct FakeOpenAiConfig {
    /// Models `GET /v1/models` lists and `/v1/responses` takes.
    pub models: Vec<String>,
    /// Seconds an access token lives (`expires_in`).
    pub access_ttl_secs: i64,
    /// Input tokens reported as cached on every call.
    pub cached_tokens: u64,
    /// How long a refresh takes to answer, to let tests overlap two.
    pub refresh_delay: Duration,
    /// Where to listen; port 0 picks a free port.
    pub addr: SocketAddr,
}

impl Default for FakeOpenAiConfig {
    fn default() -> Self {
        Self {
            models: [
                "gpt-6.3-astra",
                "gpt-6.2-astra",
                "gpt-6.2-sol",
                "gpt-6.1-terra",
                "gpt-6-luna",
            ]
            .map(String::from)
            .to_vec(),
            access_ttl_secs: 3600,
            cached_tokens: 0,
            refresh_delay: Duration::ZERO,
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        }
    }
}

/// Who signs in at [`FakeOpenAi::approve`], and what they allow.
#[derive(Debug, Clone)]
pub struct ChatgptUser {
    /// The account's email (the ID token's `email`).
    pub email: String,
    /// The plan (`chatgpt_plan_type`).
    pub plan: String,
    /// Whether the user allows the app to use the plan: without it the
    /// token answer lacks [`PLAN_SCOPE`].
    pub grant_plan: bool,
}

impl ChatgptUser {
    /// A Plus user who allows plan use.
    pub fn plus(email: &str) -> Self {
        Self {
            email: email.to_owned(),
            plan: "plus".to_owned(),
            grant_plan: true,
        }
    }
}

/// The query the browser would bring back to `redirect_uri`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Callback {
    /// `code`.
    pub code: String,
    /// `state`, as the authorize URL had it.
    pub state: String,
    /// `client_id`: the issued one. Present on a first registration;
    /// absent on a later sign-in.
    pub client_id: Option<String>,
}

/// When plan calls hit the usage limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanLimit {
    /// Never.
    None,
    /// At once: 429.
    Before,
    /// After some text: `response.failed`.
    MidStream,
}

/// A recorded `/v1/responses` call.
#[derive(Debug, Clone)]
pub struct ResponsesCall {
    /// The bearer sent.
    pub bearer: String,
    /// Whether the bearer was an access token (a plan call).
    pub plan: bool,
    /// The body.
    pub body: Value,
    /// Every header, lower-case names.
    pub headers: Vec<(String, String)>,
    /// The status answered.
    pub status: u16,
}

struct Code {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    nonce: String,
    user: ChatgptUser,
}

/// One sign-in's tokens: refresh tokens rotate within it.
struct Grant {
    client_id: String,
    user: ChatgptUser,
    access: String,
    access_expires: i64,
    refresh: String,
    /// Refresh tokens used before: using one again ends the grant.
    used: Vec<String>,
    ended: bool,
}

#[derive(Default)]
struct World {
    keys: Vec<String>,
    /// The account (email) each issued client id is bound to.
    clients: HashMap<String, String>,
    codes: HashMap<String, Code>,
    grants: Vec<Grant>,
    calls: Vec<ResponsesCall>,
    refreshes: usize,
    revoked: Vec<String>,
    plan_limit: Option<PlanLimit>,
    not_eligible: bool,
}

struct Shared {
    cfg: FakeOpenAiConfig,
    base: String,
    world: Mutex<World>,
}

impl Shared {
    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A running fake OpenAI.
pub struct FakeOpenAi {
    shared: Arc<Shared>,
    served: Option<Served>,
}

impl std::fmt::Debug for FakeOpenAi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeOpenAi")
            .field("base", &self.shared.base)
            .finish_non_exhaustive()
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl FakeOpenAi {
    /// Starts the fake.
    pub async fn start(cfg: FakeOpenAiConfig) -> Result<Self, FakeError> {
        let listener = tokio::net::TcpListener::bind(cfg.addr).await?;
        let base = format!("http://{}", listener.local_addr()?);
        let shared = Arc::new(Shared {
            cfg,
            base,
            world: Mutex::new(World::default()),
        });
        let router = Router::new()
            .route("/v1/models", get(models))
            .route("/v1/responses", post(responses))
            .route("/api/accounts/oauth/token", post(token))
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/oauth/revoke", post(revoke))
            .with_state(shared.clone());
        let served = serve_listener(router, listener)?;
        Ok(Self {
            shared,
            served: Some(served),
        })
    }

    /// `http://127.0.0.1:<port>/v1`: what `OPENAI_BASE_URL` should be.
    pub fn api_url(&self) -> String {
        format!("{}/v1", self.shared.base)
    }

    /// `http://127.0.0.1:<port>`: what `OPENAI_AUTH_URL` should be, and the
    /// ID tokens' issuer.
    pub fn auth_url(&self) -> String {
        self.shared.base.clone()
    }

    /// Accept `key` as an API key.
    pub fn accept_key(&self, key: &str) {
        self.shared.world().keys.push(key.to_owned());
    }

    /// Make plan calls hit the usage limit (or not).
    pub fn set_plan_limit(&self, limit: PlanLimit) {
        self.shared.world().plan_limit = Some(limit);
    }

    /// Make plan calls answer 403 `subscription_sharing_user_not_eligible`.
    pub fn set_not_eligible(&self, on: bool) {
        self.shared.world().not_eligible = on;
    }

    /// Play the user signing in at `authorize_url` as `user`: check the
    /// request as OpenAI does and answer the callback's query. `Err` with
    /// why when the authorize URL is wrong.
    pub fn approve(&self, authorize_url: &str, user: &ChatgptUser) -> Result<Callback, String> {
        let url = Url::parse(authorize_url).map_err(|e| e.to_string())?;
        if !url
            .as_str()
            .starts_with(&format!("{}/api/accounts/authorize?", self.shared.base))
        {
            return Err(format!("not this fake's authorize endpoint: {}", url.path()));
        }
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let get = |k: &str| q.get(k).cloned().ok_or_else(|| format!("{k} is missing"));
        let client_id = get("client_id")?;
        let host = get("ext_agent_host_id")?;
        if !host.starts_with("urn:uuid:") {
            return Err("ext_agent_host_id is not urn:uuid:…".to_owned());
        }
        let redirect_uri = get("redirect_uri")?;
        if !redirect_uri.starts_with("http://127.0.0.1:") || !redirect_uri.ends_with("/auth/callback") {
            return Err("redirect_uri is not a loopback callback".to_owned());
        }
        if get("response_type")? != "code" {
            return Err("response_type is not code".to_owned());
        }
        let scope = get("scope")?;
        for s in ["openid", "offline_access", PLAN_SCOPE] {
            if !scope.split(' ').any(|x| x == s) {
                return Err(format!("scope lacks {s}"));
            }
        }
        if get("resource")? != RESOURCE {
            return Err("resource is wrong".to_owned());
        }
        if get("code_challenge_method")? != "S256" {
            return Err("code_challenge_method is not S256".to_owned());
        }
        let challenge = get("code_challenge")?;
        let nonce = get("nonce")?;
        let state = get("state")?;
        let mut w = self.shared.world();
        let (issued, first) = if client_id == "dynamic_agent_client" {
            if q.get("agent_name_hint").is_none_or(String::is_empty) {
                return Err("a first registration needs agent_name_hint".to_owned());
            }
            let issued = format!("oaiapp_fake{}", random_hex(16));
            w.clients.insert(issued.clone(), user.email.clone());
            (issued, true)
        } else {
            if q.contains_key("agent_name_hint") {
                return Err("a later sign-in leaves out agent_name_hint".to_owned());
            }
            match w.clients.get(&client_id) {
                None => return Err("client_id was never issued".to_owned()),
                Some(owner) if *owner != user.email => {
                    return Err(
                        "3p_login_workspace_scope_denied: this app is only available to members of its workspace"
                            .to_owned(),
                    );
                }
                Some(_) => {}
            }
            (client_id, false)
        };
        let code = format!("fake-code-{}", random_hex(24));
        w.codes.insert(
            code.clone(),
            Code {
                client_id: issued.clone(),
                redirect_uri,
                challenge,
                nonce,
                user: user.clone(),
            },
        );
        Ok(Callback {
            code,
            state,
            client_id: first.then_some(issued),
        })
    }

    /// End every sign-in of `email`: their refresh tokens no longer work.
    pub fn end_sign_ins(&self, email: &str) {
        for g in &mut self.shared.world().grants {
            if g.user.email == email {
                g.ended = true;
            }
        }
    }

    /// Refreshes answered so far (successful or not).
    pub fn refreshes(&self) -> usize {
        self.shared.world().refreshes
    }

    /// Tokens revoked so far.
    pub fn revoked(&self) -> Vec<String> {
        self.shared.world().revoked.clone()
    }

    /// The `/v1/responses` calls so far.
    pub fn calls(&self) -> Vec<ResponsesCall> {
        self.shared.world().calls.clone()
    }

    /// The current access token of `email`'s live sign-in.
    pub fn access_token_of(&self, email: &str) -> Option<String> {
        self.shared
            .world()
            .grants
            .iter()
            .rev()
            .find(|g| g.user.email == email && !g.ended)
            .map(|g| g.access.clone())
    }

    /// Stops serving.
    pub async fn shutdown(mut self) {
        if let Some(s) = self.served.take() {
            s.shutdown().await;
        }
    }
}

fn error(status: StatusCode, kind: &str, code: &str, message: &str) -> Response {
    let body = json!({"error": {"message": message, "type": kind, "code": code, "param": null}});
    (status, [("content-type", "application/json")], body.to_string()).into_response()
}

fn oauth_error(error: &str, description: &str) -> Response {
    let body = json!({"error": error, "error_description": description});
    (
        StatusCode::BAD_REQUEST,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = headers.get("authorization")?.to_str().ok()?;
    v.strip_prefix("Bearer ").map(str::to_owned)
}

/// Whose bearer this is: an API key (`Some(false)`), a live access token
/// (`Some(true)`), or neither.
fn who(w: &World, token: &str) -> Option<bool> {
    if w.keys.iter().any(|k| k == token) {
        return Some(false);
    }
    w.grants
        .iter()
        .any(|g| !g.ended && g.access == token && g.access_expires > now())
        .then_some(true)
}

async fn models(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let ok = bearer(&headers).is_some_and(|b| s.world().keys.contains(&b));
    if !ok {
        return error(
            StatusCode::UNAUTHORIZED,
            "invalid_request_error",
            "invalid_api_key",
            "Incorrect API key provided.",
        );
    }
    let data: Vec<Value> = s
        .cfg
        .models
        .iter()
        .map(|m| json!({"id": m, "object": "model", "created": 1_790_000_000, "owned_by": "openai"}))
        .collect();
    (
        StatusCode::OK,
        [
            ("content-type", "application/json"),
            ("openai-organization", "org-fake"),
        ],
        json!({"object": "list", "data": data}).to_string(),
    )
        .into_response()
}

/// Why a plan call's body is refused.
fn plan_problem(body: &Value) -> Option<String> {
    if body.get("store") != Some(&Value::Bool(false)) {
        return Some("store must be false".to_owned());
    }
    if body.get("stream") != Some(&Value::Bool(true)) {
        return Some("stream must be true".to_owned());
    }
    if let Some(f) = PLAN_REFUSED.iter().find(|f| body.get(**f).is_some()) {
        return Some(format!("{f} is not supported"));
    }
    let items = body.get("input").and_then(Value::as_array);
    if items.is_some_and(|i| {
        i.iter()
            .any(|x| x.get("role").and_then(Value::as_str) == Some("system"))
    }) {
        return Some("system messages are not supported; use instructions".to_owned());
    }
    let tools = body.get("tools").and_then(Value::as_array);
    if tools.is_some_and(|t| {
        t.iter()
            .any(|x| x.get("type").and_then(Value::as_str) != Some("function"))
    }) {
        return Some("hosted tools are not supported".to_owned());
    }
    None
}

async fn responses(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    let token = bearer(&headers).unwrap_or_default();
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (plan, limit, not_eligible) = {
        let w = s.world();
        (who(&w, &token), w.plan_limit, w.not_eligible)
    };
    let record = |status: u16, plan: bool| {
        s.world().calls.push(ResponsesCall {
            bearer: token.clone(),
            plan,
            body: parsed.clone(),
            headers: headers
                .iter()
                .map(|(k, v)| {
                    (
                        k.as_str().to_owned(),
                        String::from_utf8_lossy(v.as_bytes()).into_owned(),
                    )
                })
                .collect(),
            status,
        });
    };
    let Some(plan) = plan else {
        record(401, false);
        return error(
            StatusCode::UNAUTHORIZED,
            "invalid_request_error",
            "invalid_api_key",
            "Incorrect API key provided.",
        );
    };
    let model = parsed.get("model").and_then(Value::as_str).unwrap_or_default();
    if !s.cfg.models.iter().any(|m| m == model) {
        record(404, plan);
        return error(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "model_not_found",
            "The model does not exist.",
        );
    }
    if plan {
        if not_eligible {
            record(403, plan);
            return error(
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                "subscription_sharing_user_not_eligible",
                "This ChatGPT account cannot use its plan in other apps.",
            );
        }
        if let Some(why) = plan_problem(&parsed) {
            record(400, plan);
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "invalid_value",
                &why,
            );
        }
        if limit == Some(PlanLimit::Before) {
            record(429, plan);
            return error(
                StatusCode::TOO_MANY_REQUESTS,
                "usage_limit_reached",
                "subscription_sharing_usage_limit_exceeded",
                "You have reached your ChatGPT plan's usage limit.",
            );
        }
    }
    record(200, plan);
    let input = (body.len() as u64).div_ceil(4);
    let cached = s.cfg.cached_tokens.min(input);
    let output = (ANSWER_TEXT.len() as u64).div_ceil(4);
    let usage = json!({
        "input_tokens": input,
        "input_tokens_details": {"cached_tokens": cached},
        "output_tokens": output,
        "output_tokens_details": {"reasoning_tokens": 0},
        "total_tokens": input + output,
    });
    let id = format!("resp_fake{}", random_hex(16));
    let request_id = format!("req_fake{}", random_hex(16));
    let stream = parsed.get("stream") == Some(&Value::Bool(true));
    let common = [
        ("x-request-id", request_id),
        ("openai-organization", "org-fake".to_owned()),
        ("openai-project", "proj_fake".to_owned()),
    ];
    if !stream {
        let body = json!({
            "id": id, "object": "response", "status": "completed", "model": model,
            "output": [{"type": "message", "role": "assistant",
                        "content": [{"type": "output_text", "text": ANSWER_TEXT}]}],
            "usage": usage,
        });
        let mut r = (
            StatusCode::OK,
            [("content-type", "application/json")],
            body.to_string(),
        )
            .into_response();
        for (k, v) in common {
            if let Ok(v) = v.parse() {
                r.headers_mut().insert(k, v);
            }
        }
        return r;
    }
    let event = |kind: &str, data: Value| format!("event: {kind}\ndata: {data}\n\n");
    let mut out = String::new();
    out.push_str(&event(
        "response.created",
        json!({"type": "response.created", "response": {"id": id, "status": "in_progress", "usage": null}}),
    ));
    let (first, rest) = ANSWER_TEXT.split_at(ANSWER_TEXT.len() / 2);
    out.push_str(&event(
        "response.output_text.delta",
        json!({"type": "response.output_text.delta", "delta": first}),
    ));
    if plan && limit == Some(PlanLimit::MidStream) {
        // Guess: the failed response carries the error and no usage.
        out.push_str(&event(
            "response.failed",
            json!({"type": "response.failed", "response": {"id": id, "status": "failed", "usage": null,
                "error": {"code": "subscription_sharing_usage_limit_exceeded",
                          "message": "You have reached your ChatGPT plan's usage limit."}}}),
        ));
    } else {
        out.push_str(&event(
            "response.output_text.delta",
            json!({"type": "response.output_text.delta", "delta": rest}),
        ));
        out.push_str(&event(
            "response.completed",
            json!({"type": "response.completed", "response": {"id": id, "status": "completed", "usage": usage}}),
        ));
    }
    let mut r = Response::new(Body::from(out));
    r.headers_mut().insert(
        "content-type",
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    for (k, v) in common {
        if let Ok(v) = v.parse() {
            r.headers_mut().insert(k, v);
        }
    }
    r
}

/// An unsigned JWT with these claims.
fn id_token(claims: &Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(json!({"alg": "none", "typ": "JWT"}).to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("{header}.{body}.")
}

#[derive(Deserialize)]
struct TokenForm {
    grant_type: String,
    client_id: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    code_verifier: Option<String>,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    resource: Option<String>,
}

fn token_answer(s: &Shared, g: &Grant, nonce: Option<&str>) -> Response {
    let scope = if g.user.grant_plan {
        format!("openid profile email offline_access resource.invoke {PLAN_SCOPE}")
    } else {
        "openid profile email offline_access resource.invoke".to_owned()
    };
    let mut claims = json!({
        "iss": s.base, "aud": g.client_id, "sub": format!("user-{}", g.user.email),
        "iat": now(), "exp": now() + 3600, "email": g.user.email, "email_verified": true,
        "https://api.openai.com/auth": {"chatgpt_plan_type": g.user.plan},
    });
    if let Some(n) = nonce {
        claims["nonce"] = json!(n);
    }
    let body = json!({
        "access_token": g.access, "refresh_token": g.refresh, "id_token": id_token(&claims),
        "token_type": "Bearer", "expires_in": s.cfg.access_ttl_secs, "scope": scope,
    });
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

async fn token(State(s): State<Arc<Shared>>, Form(f): Form<TokenForm>) -> Response {
    if f.resource.as_deref() != Some(RESOURCE) {
        return oauth_error("invalid_request", "resource is missing or wrong");
    }
    match f.grant_type.as_str() {
        "authorization_code" => {
            let mut w = s.world();
            let Some(code) = f.code.as_deref().and_then(|c| w.codes.remove(c)) else {
                return oauth_error("invalid_grant", "unknown or used code");
            };
            let verifier = f.code_verifier.unwrap_or_default();
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            if challenge != code.challenge {
                return oauth_error("invalid_grant", "code_verifier does not match");
            }
            if f.client_id != code.client_id || f.redirect_uri.as_deref() != Some(code.redirect_uri.as_str())
            {
                return oauth_error("invalid_grant", "client_id or redirect_uri does not match");
            }
            let grant = Grant {
                client_id: code.client_id,
                user: code.user,
                access: format!("fake-at-{}", random_hex(32)),
                access_expires: now() + s.cfg.access_ttl_secs,
                refresh: format!("fake-rt-{}", random_hex(32)),
                used: Vec::new(),
                ended: false,
            };
            let answer = token_answer(&s, &grant, Some(&code.nonce));
            w.grants.push(grant);
            answer
        }
        "refresh_token" => {
            let delay = s.cfg.refresh_delay;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let rt = f.refresh_token.unwrap_or_default();
            let mut w = s.world();
            w.refreshes += 1;
            let Some(g) = w
                .grants
                .iter_mut()
                .find(|g| g.refresh == rt || g.used.contains(&rt))
            else {
                return oauth_error("invalid_grant", "unknown refresh token");
            };
            if g.used.contains(&rt) {
                g.ended = true;
                return oauth_error("invalid_grant", "refresh_token_reused");
            }
            if g.ended || g.client_id != f.client_id {
                return oauth_error("invalid_grant", "refresh_token_invalidated");
            }
            g.used.push(rt);
            g.access = format!("fake-at-{}", random_hex(32));
            g.access_expires = now() + s.cfg.access_ttl_secs;
            g.refresh = format!("fake-rt-{}", random_hex(32));
            let g = &*g;
            token_answer(&s, g, None)
        }
        _ => oauth_error("unsupported_grant_type", "unsupported grant_type"),
    }
}

async fn discovery(State(s): State<Arc<Shared>>) -> Response {
    let body = json!({
        "issuer": s.base,
        "authorization_endpoint": format!("{}/api/accounts/authorize", s.base),
        "token_endpoint": format!("{}/api/accounts/oauth/token", s.base),
        "revocation_endpoint": format!("{}/oauth/revoke", s.base),
    });
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

#[derive(Deserialize)]
struct RevokeForm {
    token: String,
    #[serde(default)]
    client_id: Option<String>,
}

async fn revoke(State(s): State<Arc<Shared>>, Form(f): Form<RevokeForm>) -> Response {
    let mut w = s.world();
    for g in &mut w.grants {
        if g.refresh == f.token && f.client_id.as_deref().is_none_or(|c| c == g.client_id) {
            g.ended = true;
        }
    }
    w.revoked.push(f.token);
    StatusCode::OK.into_response()
}
