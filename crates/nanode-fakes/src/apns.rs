//! A fake of Apple's push service (APNs) with token-based authentication,
//! over HTTP/2 without TLS (h2c, prior knowledge). Its ES256 key pair is
//! made at start; [`FakeApns::private_key_pem`] is what `APNS_PRIVATE_KEY`
//! should hold.
//!
//! Surface:
//!
//! | Request | Does |
//! |---|---|
//! | `POST /3/device/{token}` | A push to a production device |
//! | `POST /sandbox/3/device/{token}` | A push to a development device. Apple tells the two apart by host (`api.push.apple.com`, `api.sandbox.push.apple.com`); the fake by this path prefix, so one fake serves both base URLs. |
//!
//! A request is checked in this order, and the first failure is the answer
//! (`{"reason": …}`, with `timestamp` in milliseconds on 410):
//!
//! 1. HTTP/2. Apple serves nothing else; the fake answers an HTTP/1
//!    request 505 with no reason (its own choice: Apple's connection would
//!    fail at TLS negotiation).
//! 2. The path: 404 `BadPath`; `POST` only: 405 `MethodNotAllowed`; an
//!    empty token: 400 `MissingDeviceToken`; a token that is not hex: 400
//!    `BadDeviceToken`.
//! 3. No header repeated: 400 `DuplicateHeaders`.
//! 4. `authorization: bearer <jwt>`: missing, 403 `MissingProviderToken`.
//!    The JWT must be ES256, carry the configured `kid`, verify against the
//!    fake's public key, and carry the configured team as `iss` and an
//!    integer `iat`; otherwise 403 `InvalidProviderToken`. An `iat` more
//!    than a minute ahead is `InvalidProviderToken` too (a guess: Apple does
//!    not document it). An `iat` older than 60 minutes, or older than a
//!    moment set with [`FakeApns::expire_tokens_issued_before_now`], is 403
//!    `ExpiredProviderToken`.
//! 5. `apns-topic`: missing, 400 `MissingTopic`; not one of the configured
//!    topics (when any are), 400 `TopicDisallowed`. A `liveactivity` push
//!    goes to such a topic with `.push-type.liveactivity` after it, and no
//!    other push does.
//! 6. `apns-push-type`: missing or unknown, 400 `InvalidPushType` (Apple
//!    documents the header as required for watchOS and recommended for
//!    iOS; the fake requires it).
//! 7. `apns-priority`: not 10, 5 or 1, 400 `BadPriority`; a `background`
//!    push must be priority 5 (an absent priority is 10).
//! 8. `apns-id` not a lowercase canonical UUID: 400 `BadMessageId`;
//!    `apns-expiration` not an integer: 400 `BadExpirationDate`;
//!    `apns-collapse-id` over 64 bytes: 400 `BadCollapseId`.
//! 9. The payload: empty, 400 `PayloadEmpty`; over the limit (4096 bytes),
//!    413 `PayloadTooLarge`; not a JSON object, 400 `BadPayload` (a guess:
//!    Apple lists no reason for it).
//! 10. An answer programmed for the device token with [`FakeApns::answer`]:
//!     an error, no answer at all, or an error held back until
//!     [`FakeApns::release_held`].
//!
//! Then 200 with an empty body and `apns-id` (the request's, or a new
//! UUID). Every request is recorded, refused or not.
//!
//! Not emulated: `TooManyProviderTokenUpdates` (a token renewed within 20
//! minutes), the one-stream rule before the first accepted token, the
//! pairing of a device token with its topic and environment, and
//! `apns-unique-id` on development pushes.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Version, header};
use axum::response::{IntoResponse, Response};
use jsonwebtoken::{Algorithm, Validation};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::keys::EcKey;
use crate::serve::{Served, serve_listener};

/// How the fake behaves.
#[derive(Debug, Clone)]
pub struct FakeApnsConfig {
    /// Where to listen; port 0 picks a free port.
    pub addr: SocketAddr,
    /// The developer team the provider token must name (`iss`).
    pub team_id: String,
    /// The key id the provider token must carry (`kid`).
    pub key_id: String,
    /// The topics (bundle ids) accepted; empty accepts any.
    pub topics: Vec<String>,
    /// The largest payload (Apple: 4096 bytes for a regular push).
    pub max_payload_bytes: usize,
    /// How old a provider token may be (Apple: 60 minutes).
    pub max_token_age: Duration,
}

impl Default for FakeApnsConfig {
    fn default() -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            team_id: "NANODETEAM".to_owned(),
            key_id: "NANODEKEY1".to_owned(),
            topics: vec![DEFAULT_TOPIC.to_owned()],
            max_payload_bytes: 4096,
            max_token_age: Duration::from_secs(3600),
        }
    }
}

/// The topic the fake accepts unless configured otherwise.
pub const DEFAULT_TOPIC: &str = "dev.nanode.app";

/// Why the fake could not start.
#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    /// Binding the port.
    #[error("fake APNs could not start: {0}")]
    Io(#[from] std::io::Error),
    /// A URL that does not parse.
    #[error("fake APNs built a bad URL: {0}")]
    Url(#[from] url::ParseError),
}

/// What the fake answers a device token with, once its request is valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// This status and reason (a 410 also carries `timestamp`).
    Error {
        /// The HTTP status.
        status: u16,
        /// The `reason`.
        reason: String,
    },
    /// No answer until the client gives up or the fake stops (then 503
    /// `Shutdown`).
    Hang,
    /// This status and reason, but only once [`FakeApns::release_held`] is
    /// called (or 503 `Shutdown` if the fake stops first). Until then the
    /// request is recorded with status 0.
    Held {
        /// The HTTP status.
        status: u16,
        /// The `reason`.
        reason: String,
    },
}

impl Answer {
    /// An error answer.
    pub fn error(status: u16, reason: &str) -> Self {
        Self::Error {
            status,
            reason: reason.to_owned(),
        }
    }

    /// An error answer given only when released.
    pub fn held(status: u16, reason: &str) -> Self {
        Self::Held {
            status,
            reason: reason.to_owned(),
        }
    }
}

/// One request as the fake received it.
#[derive(Debug, Clone)]
pub struct ApnsPush {
    /// Order of arrival, from 1.
    pub seq: u64,
    /// `production` or `sandbox`, from the path.
    pub environment: &'static str,
    /// Whether it came over HTTP/2.
    pub http2: bool,
    /// The device token from the path.
    pub device_token: String,
    /// `apns-topic`.
    pub topic: Option<String>,
    /// `apns-push-type`.
    pub push_type: Option<String>,
    /// `apns-priority`.
    pub priority: Option<String>,
    /// `apns-expiration`.
    pub expiration: Option<String>,
    /// `apns-collapse-id`.
    pub collapse_id: Option<String>,
    /// `apns-id` as sent.
    pub apns_id: Option<String>,
    /// The provider token's `iat`, when it could be read.
    pub token_iat: Option<i64>,
    /// The payload, when it is JSON.
    pub payload: Option<Value>,
    /// The payload's size in bytes.
    pub payload_bytes: usize,
    /// The status answered; 0 while a [`Answer::Hang`] is pending.
    pub status: u16,
    /// The `reason`, when refused.
    pub reason: Option<String>,
}

impl ApnsPush {
    /// Answered 200.
    pub fn delivered(&self) -> bool {
        self.status == 200
    }
}

struct Programmed {
    answer: Answer,
    /// `None`: every time.
    times: Option<u32>,
}

struct World {
    pushes: Vec<ApnsPush>,
    answers: HashMap<String, Programmed>,
    /// Tokens issued before this (epoch seconds) are expired.
    min_iat: i64,
}

struct Shared {
    cfg: FakeApnsConfig,
    key: EcKey,
    world: Mutex<World>,
    abandoned: AtomicU64,
    stop: CancellationToken,
    /// Bumped by [`FakeApns::release_held`].
    release: tokio::sync::watch::Sender<u64>,
}

impl Shared {
    fn world(&self) -> MutexGuard<'_, World> {
        self.world
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The running fake.
pub struct FakeApns {
    shared: Arc<Shared>,
    url: Url,
    sandbox_url: Url,
    served: Option<Served>,
}

impl std::fmt::Debug for FakeApns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeApns")
            .field("url", &self.url.as_str())
            .finish_non_exhaustive()
    }
}

impl FakeApns {
    /// Start serving, with a new key pair.
    pub async fn start(cfg: FakeApnsConfig) -> Result<Self, FakeError> {
        let listener = tokio::net::TcpListener::bind(cfg.addr).await?;
        let addr = listener.local_addr()?;
        let url = Url::parse(&format!("http://{addr}"))?;
        let sandbox_url = Url::parse(&format!("http://{addr}/sandbox"))?;
        let shared = Arc::new(Shared {
            cfg,
            key: EcKey::generate(),
            world: Mutex::new(World {
                pushes: Vec::new(),
                answers: HashMap::new(),
                min_iat: 0,
            }),
            abandoned: AtomicU64::new(0),
            stop: CancellationToken::new(),
            release: tokio::sync::watch::Sender::new(0),
        });
        let router = Router::new().fallback(handle).with_state(shared.clone());
        let served = serve_listener(router, listener)?;
        tracing::info!(url = %url, "fake apns listening");
        Ok(Self {
            shared,
            url,
            sandbox_url,
            served: Some(served),
        })
    }

    /// `http://127.0.0.1:<port>`: what `APNS_BASE_URL` should be.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// `http://127.0.0.1:<port>/sandbox`: what `APNS_SANDBOX_BASE_URL`
    /// should be.
    pub fn sandbox_url(&self) -> &Url {
        &self.sandbox_url
    }

    /// The team the provider token must name (`APNS_TEAM_ID`).
    pub fn team_id(&self) -> &str {
        &self.shared.cfg.team_id
    }

    /// The key id the provider token must carry (`APNS_KEY_ID`).
    pub fn key_id(&self) -> &str {
        &self.shared.cfg.key_id
    }

    /// The topics accepted.
    pub fn topics(&self) -> &[String] {
        &self.shared.cfg.topics
    }

    /// The signing key as a `.p8` file holds it: PKCS#8 PEM
    /// (`APNS_PRIVATE_KEY`). Made at start; never written anywhere.
    pub fn private_key_pem(&self) -> String {
        self.shared.key.private_pem()
    }

    /// Answer requests for `device_token` with `answer`, every time.
    pub fn answer(&self, device_token: &str, answer: Answer) {
        self.program(device_token, answer, None);
    }

    /// Answer the next `times` requests for `device_token` with `answer`,
    /// then deliver again.
    pub fn answer_times(&self, device_token: &str, answer: Answer, times: u32) {
        self.program(device_token, answer, Some(times));
    }

    fn program(&self, device_token: &str, answer: Answer, times: Option<u32>) {
        self.shared
            .world()
            .answers
            .insert(device_token.to_ascii_lowercase(), Programmed { answer, times });
    }

    /// Deliver to `device_token` again.
    pub fn clear_answer(&self, device_token: &str) {
        self.shared
            .world()
            .answers
            .remove(&device_token.to_ascii_lowercase());
    }

    /// Answer every request now waiting on an [`Answer::Held`].
    pub fn release_held(&self) {
        self.shared.release.send_modify(|n| *n += 1);
    }

    /// Treat every provider token issued before now (to the second) as
    /// expired, as if an hour had passed.
    pub fn expire_tokens_issued_before_now(&self) {
        self.shared.world().min_iat = chrono::Utc::now().timestamp();
    }

    /// Every request so far, in order of arrival.
    pub fn pushes(&self) -> Vec<ApnsPush> {
        self.shared.world().pushes.clone()
    }

    /// The requests answered 200.
    pub fn delivered(&self) -> Vec<ApnsPush> {
        self.pushes().into_iter().filter(ApnsPush::delivered).collect()
    }

    /// Requests whose client went away before they were answered.
    pub fn abandoned(&self) -> u64 {
        self.shared.abandoned.load(Ordering::SeqCst)
    }

    /// Stop: hanging requests are answered 503 `Shutdown`, then the server
    /// stops.
    pub async fn shutdown(mut self) {
        self.shared.stop.cancel();
        if let Some(served) = self.served.take() {
            served.shutdown().await;
        }
    }
}

impl Drop for FakeApns {
    fn drop(&mut self) {
        self.shared.stop.cancel();
    }
}

/// A refusal: status, and reason when there is one.
struct Refusal(StatusCode, Option<&'static str>);

fn refuse(status: StatusCode, reason: &'static str) -> Refusal {
    Refusal(status, Some(reason))
}

/// Counts a request as abandoned if it is dropped before it is answered.
struct Pending<'a> {
    shared: &'a Shared,
    answered: bool,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if !self.answered {
            self.shared.abandoned.fetch_add(1, Ordering::SeqCst);
        }
    }
}

const PUSH_TYPES: &[&str] = &[
    "alert",
    "background",
    "location",
    "voip",
    "complication",
    "fileprovider",
    "mdm",
    "liveactivity",
    "pushtotalk",
    "widgets",
    "controls",
];

/// Headers that may appear only once.
const SINGLE_HEADERS: &[&str] = &[
    "authorization",
    "apns-topic",
    "apns-push-type",
    "apns-priority",
    "apns-expiration",
    "apns-collapse-id",
    "apns-id",
];

/// The largest body read; anything above the payload limit is refused.
const MAX_BODY_READ: usize = 64 * 1024;

fn header_str(h: &HeaderMap, name: &str) -> Option<String> {
    h.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned)
}

async fn handle(State(s): State<Arc<Shared>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_owned();
    let (environment, rest) = match path.strip_prefix("/sandbox") {
        Some(rest) => ("sandbox", rest.to_owned()),
        None => ("production", path.clone()),
    };
    let h = &parts.headers;
    let mut push = ApnsPush {
        seq: 0,
        environment,
        http2: parts.version == Version::HTTP_2,
        device_token: rest.strip_prefix("/3/device/").unwrap_or_default().to_owned(),
        topic: header_str(h, "apns-topic"),
        push_type: header_str(h, "apns-push-type"),
        priority: header_str(h, "apns-priority"),
        expiration: header_str(h, "apns-expiration"),
        collapse_id: header_str(h, "apns-collapse-id"),
        apns_id: header_str(h, "apns-id"),
        token_iat: None,
        payload: None,
        payload_bytes: 0,
        status: 0,
        reason: None,
    };
    let body = axum::body::to_bytes(body, MAX_BODY_READ).await;
    let checked = match body {
        Ok(body) => check(&s, &parts.method, &rest, h, &body, &mut push),
        Err(_) => Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, "PayloadTooLarge")),
    };
    let apns_id = push
        .apns_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if let Err(Refusal(status, reason)) = checked {
        return answer(&s, push, status, reason.map(str::to_owned), &apns_id);
    }
    let programmed = {
        let mut world = s.world();
        let key = push.device_token.to_ascii_lowercase();
        let found = world.answers.get_mut(&key).map(|p| {
            if let Some(n) = p.times.as_mut() {
                *n = n.saturating_sub(1);
            }
            (p.answer.clone(), p.times == Some(0))
        });
        if let Some((_, true)) = found {
            world.answers.remove(&key);
        }
        found.map(|(a, _)| a)
    };
    match programmed {
        None => answer(&s, push, StatusCode::OK, None, &apns_id),
        Some(Answer::Error { status, reason }) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            answer(&s, push, status, Some(reason), &apns_id)
        }
        Some(Answer::Hang) => {
            let seq = record(&s, push.clone());
            let mut pending = Pending {
                shared: &s,
                answered: false,
            };
            s.stop.cancelled().await;
            pending.answered = true;
            let mut world = s.world();
            if let Some(p) = world.pushes.iter_mut().find(|p| p.seq == seq) {
                p.status = 503;
                p.reason = Some("Shutdown".to_owned());
            }
            drop(world);
            error_response(StatusCode::SERVICE_UNAVAILABLE, Some("Shutdown"), &apns_id)
        }
        Some(Answer::Held { status, reason }) => {
            // Subscribed before the request is recorded, so a release made
            // as soon as a test sees the record is not missed.
            let mut released = s.release.subscribe();
            let seq = record(&s, push.clone());
            let mut pending = Pending {
                shared: &s,
                answered: false,
            };
            let (status, reason) = tokio::select! {
                _ = released.changed() => (
                    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                    reason,
                ),
                () = s.stop.cancelled() => (StatusCode::SERVICE_UNAVAILABLE, "Shutdown".to_owned()),
            };
            pending.answered = true;
            let mut world = s.world();
            if let Some(p) = world.pushes.iter_mut().find(|p| p.seq == seq) {
                p.status = status.as_u16();
                p.reason = Some(reason.clone());
            }
            drop(world);
            error_response(status, Some(&reason), &apns_id)
        }
    }
}

fn record(s: &Shared, mut push: ApnsPush) -> u64 {
    let mut world = s.world();
    push.seq = world.pushes.len() as u64 + 1;
    let seq = push.seq;
    world.pushes.push(push);
    seq
}

fn answer(
    s: &Shared,
    mut push: ApnsPush,
    status: StatusCode,
    reason: Option<String>,
    apns_id: &str,
) -> Response {
    push.status = status.as_u16();
    push.reason.clone_from(&reason);
    record(s, push);
    if status == StatusCode::OK {
        let mut r = StatusCode::OK.into_response();
        if let Ok(v) = HeaderValue::from_str(apns_id) {
            r.headers_mut().insert("apns-id", v);
        }
        return r;
    }
    error_response(status, reason.as_deref(), apns_id)
}

fn error_response(status: StatusCode, reason: Option<&str>, apns_id: &str) -> Response {
    let Some(reason) = reason else {
        return status.into_response();
    };
    let mut body = json!({ "reason": reason });
    if status == StatusCode::GONE {
        body["timestamp"] = json!(chrono::Utc::now().timestamp_millis());
    }
    let mut r = Response::new(Body::from(body.to_string()));
    *r.status_mut() = status;
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(v) = HeaderValue::from_str(apns_id) {
        r.headers_mut().insert("apns-id", v);
    }
    r
}

/// Steps 1 to 9 of the module doc. Fills in what it reads.
fn check(
    s: &Shared,
    method: &Method,
    rest: &str,
    h: &HeaderMap,
    body: &[u8],
    push: &mut ApnsPush,
) -> Result<(), Refusal> {
    if !push.http2 {
        return Err(Refusal(StatusCode::HTTP_VERSION_NOT_SUPPORTED, None));
    }
    let Some(token) = rest.strip_prefix("/3/device/") else {
        return Err(refuse(StatusCode::NOT_FOUND, "BadPath"));
    };
    if method != Method::POST {
        return Err(refuse(StatusCode::METHOD_NOT_ALLOWED, "MethodNotAllowed"));
    }
    if token.is_empty() {
        return Err(refuse(StatusCode::BAD_REQUEST, "MissingDeviceToken"));
    }
    if token.contains('/') || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(refuse(StatusCode::BAD_REQUEST, "BadDeviceToken"));
    }
    if SINGLE_HEADERS.iter().any(|n| h.get_all(*n).iter().count() > 1) {
        return Err(refuse(StatusCode::BAD_REQUEST, "DuplicateHeaders"));
    }
    check_provider_token(s, h, &mut push.token_iat)?;

    let topic = push
        .topic
        .as_deref()
        .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "MissingTopic"))?;
    let app = if push.push_type.as_deref() == Some("liveactivity") {
        topic.strip_suffix(".push-type.liveactivity")
    } else {
        Some(topic)
    };
    if !s.cfg.topics.is_empty() && !s.cfg.topics.iter().any(|t| Some(t.as_str()) == app) {
        return Err(refuse(StatusCode::BAD_REQUEST, "TopicDisallowed"));
    }
    let push_type = push
        .push_type
        .as_deref()
        .filter(|t| PUSH_TYPES.contains(t))
        .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "InvalidPushType"))?;
    let priority = match push.priority.as_deref() {
        None => 10,
        Some(p) => match p.parse::<u8>() {
            Ok(p @ (1 | 5 | 10)) => p,
            _ => return Err(refuse(StatusCode::BAD_REQUEST, "BadPriority")),
        },
    };
    if push_type == "background" && priority != 5 {
        return Err(refuse(StatusCode::BAD_REQUEST, "BadPriority"));
    }
    if let Some(id) = push.apns_id.as_deref() {
        let canonical = uuid::Uuid::parse_str(id)
            .map(|u| u.hyphenated().to_string() == id)
            .unwrap_or(false);
        if !canonical {
            return Err(refuse(StatusCode::BAD_REQUEST, "BadMessageId"));
        }
    }
    if let Some(e) = push.expiration.as_deref()
        && e.parse::<u64>().is_err()
    {
        return Err(refuse(StatusCode::BAD_REQUEST, "BadExpirationDate"));
    }
    if push.collapse_id.as_deref().is_some_and(|c| c.len() > 64) {
        return Err(refuse(StatusCode::BAD_REQUEST, "BadCollapseId"));
    }

    push.payload_bytes = body.len();
    if body.is_empty() {
        return Err(refuse(StatusCode::BAD_REQUEST, "PayloadEmpty"));
    }
    if body.len() > s.cfg.max_payload_bytes {
        return Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, "PayloadTooLarge"));
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(v @ Value::Object(_)) => push.payload = Some(v),
        _ => return Err(refuse(StatusCode::BAD_REQUEST, "BadPayload")),
    }
    Ok(())
}

/// Step 4: the provider token. Sets `iat` once the token verifies, even if
/// it is then refused for its age.
fn check_provider_token(s: &Shared, h: &HeaderMap, iat_out: &mut Option<i64>) -> Result<(), Refusal> {
    let invalid = || refuse(StatusCode::FORBIDDEN, "InvalidProviderToken");
    let value = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| refuse(StatusCode::FORBIDDEN, "MissingProviderToken"))?;
    let jwt = match value.split_once(' ') {
        Some((scheme, jwt)) if scheme.eq_ignore_ascii_case("bearer") && !jwt.trim().is_empty() => jwt.trim(),
        _ => return Err(refuse(StatusCode::FORBIDDEN, "MissingProviderToken")),
    };
    let head = jsonwebtoken::decode_header(jwt).map_err(|_| invalid())?;
    if head.alg != Algorithm::ES256 || head.kid.as_deref() != Some(s.cfg.key_id.as_str()) {
        return Err(invalid());
    }
    let mut v = Validation::new(Algorithm::ES256);
    v.required_spec_claims.clear();
    v.validate_exp = false;
    v.validate_aud = false;
    let claims = jsonwebtoken::decode::<Value>(jwt, &s.key.decoding_key(), &v)
        .map_err(|_| invalid())?
        .claims;
    if claims.get("iss").and_then(Value::as_str) != Some(s.cfg.team_id.as_str()) {
        return Err(invalid());
    }
    let iat = claims.get("iat").and_then(Value::as_i64).ok_or_else(invalid)?;
    *iat_out = Some(iat);
    let now = chrono::Utc::now().timestamp();
    if iat > now + 60 {
        return Err(invalid());
    }
    let max_age = i64::try_from(s.cfg.max_token_age.as_secs()).unwrap_or(i64::MAX);
    if now - iat > max_age || iat < s.world().min_iat {
        return Err(refuse(StatusCode::FORBIDDEN, "ExpiredProviderToken"));
    }
    Ok(())
}
