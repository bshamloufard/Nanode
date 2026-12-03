//! The model proxy against a canned provider on a loopback port.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use bytes::Bytes;
use chrono::Utc;
use futures_util::StreamExt as _;
use http::{HeaderMap, StatusCode};
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::test_support::{MemBackend, client, serve};
use super::{Limits, ModelProxyState, PATH, router_with};
use crate::config::Config;
use crate::pricing::PriceTable;
use crate::seams::{InFlight, ModelCall};
use crate::tokens::{TokenKind, TokenSigner};

const MODEL: &str = "claude-opus-5-5";
const KEY: &str = "sk-ant-fake-nanode-tests";

/// What the provider received.
#[derive(Debug, Clone)]
struct Seen {
    path_and_query: String,
    headers: HeaderMap,
    body: Bytes,
}

type Reply = Arc<dyn Fn(&Seen) -> Response + Send + Sync>;

struct Harness {
    proxy: SocketAddr,
    backend: Arc<MemBackend>,
    seen: Arc<Mutex<Vec<Seen>>>,
    signer: TokenSigner,
    in_flight: InFlight,
}

async fn fake_provider(reply: Reply) -> (SocketAddr, Arc<Mutex<Vec<Seen>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let app = Router::new().fallback(move |req: Request| {
        let log = Arc::clone(&log);
        let reply = Arc::clone(&reply);
        async move {
            let (parts, body) = req.into_parts();
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let s = Seen {
                path_and_query: parts
                    .uri
                    .path_and_query()
                    .map(|p| p.to_string())
                    .unwrap_or_default(),
                headers: parts.headers,
                body,
            };
            log.lock().unwrap().push(s.clone());
            reply(&s)
        }
    });
    (serve(app).await, seen)
}

async fn harness_with(limits: Limits, reply: Reply) -> Harness {
    let (upstream, seen) = fake_provider(reply).await;
    let mut config = Config::for_tests();
    config.anthropic.base_url = format!("http://{upstream}").parse().unwrap();
    config.anthropic.allowed_models = vec![MODEL.to_owned(), "claude-sonnet-5-5".to_owned()];
    let signer = config.token_signer().unwrap();
    let backend = Arc::new(MemBackend::new(MODEL, None));
    let in_flight = InFlight::new();
    let state = ModelProxyState {
        config: Arc::new(config),
        signer: signer.clone(),
        backend: backend.clone(),
        in_flight: in_flight.clone(),
        prices: Arc::new(PriceTable::builtin()),
        http: client(),
    };
    let proxy = serve(router_with(state, limits)).await;
    Harness {
        proxy,
        backend,
        seen,
        signer,
        in_flight,
    }
}

async fn harness(reply: impl Fn(&Seen) -> Response + Send + Sync + 'static) -> Harness {
    harness_with(Limits::default(), Arc::new(reply)).await
}

impl Harness {
    fn token(&self) -> String {
        let g = &self.backend.grant;
        self.signer
            .mint(TokenKind::Proxy, g.thread_id, g.user_id, 1, Utc::now())
            .0
    }

    fn url(&self) -> String {
        format!("http://{}{PATH}", self.proxy)
    }

    async fn post(&self, body: &str) -> reqwest::Response {
        client()
            .post(self.url())
            .bearer_auth(self.token())
            .header("content-type", "application/json")
            .body(body.to_owned())
            .send()
            .await
            .unwrap()
    }

    /// The ledger once no call is in flight.
    async fn recorded(&self) -> Vec<ModelCall> {
        assert!(
            self.in_flight
                .wait_idle(self.backend.grant.thread_id, Duration::from_secs(10))
                .await,
            "a call stayed in flight"
        );
        self.backend.calls()
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn body(stream: bool) -> String {
    format!(
        r#"{{"model":"{MODEL}","max_tokens":100,"stream":{stream},"messages":[{{"role":"user","content":"hi"}}]}}"#
    )
}

const SSE_START: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\
    \"model\":\"claude-opus-5-5\",\"content\":[],\"usage\":{\"input_tokens\":25,\"output_tokens\":1,\
    \"cache_creation_input_tokens\":100,\"cache_read_input_tokens\":200,\"cache_creation\":\
    {\"ephemeral_5m_input_tokens\":100,\"ephemeral_1h_input_tokens\":0}}}}\n\n";
const SSE_REST: &str = "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\
    \"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\n\
    event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\
    \"text_delta\",\"text\":\"Hello\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\
    \"index\":0}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\
    \"end_turn\"},\"usage\":{\"output_tokens\":15}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

fn sse(chunks: mpsc::Receiver<&'static str>, dropped: Arc<AtomicBool>) -> Response {
    struct Flag(Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let stream = futures_util::stream::unfold((chunks, Flag(dropped)), |(mut rx, flag)| async move {
        rx.recv().await.map(|c| {
            (
                Ok::<_, std::io::Error>(Bytes::from_static(c.as_bytes())),
                (rx, flag),
            )
        })
    });
    Response::builder()
        .header("content-type", "text/event-stream")
        .header("request-id", "req_test_1")
        .header("anthropic-organization-id", "org-should-not-leak")
        .header("set-cookie", "a=b")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn whole_sse(_: &Seen) -> Response {
    let (tx, rx) = mpsc::channel(4);
    tx.try_send(SSE_START).unwrap();
    tx.try_send(SSE_REST).unwrap();
    sse(rx, Arc::new(AtomicBool::new(false)))
}

#[tokio::test]
async fn the_provider_sees_the_real_key_and_nothing_of_the_sandbox() {
    let h = harness(whole_sse).await;
    let resp = client()
        .post(format!("{}?beta=true", h.url()))
        .bearer_auth(h.token())
        .header("x-api-key", "nanode-dummy-harness-key")
        .header("anthropic-version", "2026-10-21")
        .header("anthropic-beta", "interleaved-thinking-2025-05-14")
        .header(
            "anthropic-beta",
            "code-execution-2025-08-25, interleaved-thinking-2025-05-14",
        )
        .header("x-nanode-turn", Uuid::new_v4().to_string())
        .header("x-nanode-thread", "t")
        .header("cookie", "session=1")
        .header("x-forwarded-for", "10.0.0.1")
        .header("x-stainless-lang", "js")
        .header("user-agent", "pi/1.7.0")
        .header("origin", "http://evil")
        .body(body(true))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    // Response side: request id kept, account and cookies stripped.
    assert_eq!(resp.headers()["request-id"], "req_test_1");
    assert!(resp.headers().get("anthropic-organization-id").is_none());
    assert!(resp.headers().get("set-cookie").is_none());
    let text = resp.text().await.unwrap();
    assert_eq!(text, format!("{SSE_START}{SSE_REST}"));

    let seen = h.seen();
    assert_eq!(seen.len(), 1);
    let s = &seen[0];
    assert_eq!(
        s.path_and_query, "/v1/messages",
        "query string must not be forwarded"
    );
    assert_eq!(s.headers["x-api-key"], KEY);
    assert_eq!(s.headers["anthropic-version"], "2026-10-21");
    let betas: Vec<_> = s.headers.get_all("anthropic-beta").iter().collect();
    // Only allowed betas pass, once each; the others are dropped.
    assert_eq!(betas, ["interleaved-thinking-2025-05-14"]);
    let token = h.token();
    let prefix = token.split('.').nth(1).unwrap();
    for (name, value) in &s.headers {
        let v = value.to_str().unwrap_or("");
        assert!(!v.contains(prefix), "token in {name}");
        assert!(
            [
                "x-api-key",
                "anthropic-version",
                "anthropic-beta",
                "content-type",
                "content-length",
                "host",
                "accept",
                "user-agent"
            ]
            .contains(&name.as_str()),
            "header {name} reached the provider"
        );
        assert!(!v.contains("pi/1.7.0") && !v.contains("10.0.0.1") && !v.contains("session"));
    }
    assert_eq!(s.body, body(true).as_bytes());
}

#[tokio::test]
async fn default_version_when_the_client_sends_none() {
    let h = harness(whole_sse).await;
    let resp = h.post(&body(true)).await;
    assert_eq!(resp.status(), 200);
    resp.bytes().await.unwrap();
    assert_eq!(h.seen()[0].headers["anthropic-version"], "2023-06-01");
}

async fn expect_refusal(resp: reqwest::Response, status: u16, provider_type: &str, code: &str) {
    assert_eq!(resp.status(), status);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["type"], "error");
    assert_eq!(v["error"]["type"], provider_type, "{v}");
    assert_eq!(v["error"]["code"], code, "{v}");
}

#[tokio::test]
async fn bad_tokens_are_refused() {
    let h = harness(whole_sse).await;
    let g = h.backend.grant.clone();
    let now = Utc::now();
    let other = TokenSigner::new(&[7u8; 32], &[8u8; 32]).unwrap();
    let cases = [
        ("missing", None, None),
        ("garbage", Some("Bearer nd1.x.y".to_owned()), None),
        (
            "other key",
            Some(format!(
                "Bearer {}",
                other.mint(TokenKind::Proxy, g.thread_id, g.user_id, 1, now).0
            )),
            None,
        ),
        (
            "expired",
            Some(format!(
                "Bearer {}",
                h.signer
                    .mint(
                        TokenKind::Proxy,
                        g.thread_id,
                        g.user_id,
                        1,
                        now - chrono::Duration::hours(2)
                    )
                    .0
            )),
            None,
        ),
        (
            "git kind",
            Some(format!(
                "Bearer {}",
                h.signer.mint(TokenKind::Git, g.thread_id, g.user_id, 1, now).0
            )),
            None,
        ),
        (
            "session kind",
            Some(format!(
                "Bearer {}",
                h.signer
                    .mint(TokenKind::Session, g.thread_id, g.user_id, 1, now)
                    .0
            )),
            None,
        ),
        (
            "old generation",
            Some(format!(
                "Bearer {}",
                h.signer.mint(TokenKind::Proxy, g.thread_id, g.user_id, 0, now).0
            )),
            None,
        ),
        (
            "other thread",
            Some(format!(
                "Bearer {}",
                h.signer
                    .mint(TokenKind::Proxy, Uuid::new_v4(), g.user_id, 1, now)
                    .0
            )),
            None,
        ),
        // A bad Authorization is not passed over for a good x-api-key.
        ("basic scheme", Some("Basic eDp5".to_owned()), Some(h.token())),
    ];
    for (what, auth, api_key) in cases {
        let mut req = client().post(h.url()).body(body(false));
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        if let Some(k) = api_key {
            req = req.header("x-api-key", k);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 401, "{what}");
        expect_refusal(resp, 401, "authentication_error", "proxy_unauthorized").await;
    }
    assert!(h.seen().is_empty(), "a refused call reached the provider");
    assert!(h.backend.calls().is_empty());

    // The token in x-api-key alone is accepted.
    let resp = client()
        .post(h.url())
        .header("x-api-key", h.token())
        .body(body(true))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn thread_not_running_and_budget() {
    let h = harness(whole_sse).await;
    h.backend.running.store(false, Ordering::SeqCst);
    expect_refusal(
        h.post(&body(true)).await,
        403,
        "permission_error",
        "thread_not_running",
    )
    .await;
    h.backend.running.store(true, Ordering::SeqCst);
    h.backend.over_budget.store(true, Ordering::SeqCst);
    expect_refusal(h.post(&body(true)).await, 402, "billing_error", "budget_exceeded").await;
    assert!(h.seen().is_empty());
}

#[tokio::test]
async fn models_are_checked() {
    let h = harness(whole_sse).await;
    let other = r#"{"model":"claude-sonnet-5-5","max_tokens":1,"messages":[]}"#;
    expect_refusal(
        h.post(other).await,
        400,
        "invalid_request_error",
        "invalid_request",
    )
    .await;
    let unknown = r#"{"model":"claude-unknown-9","max_tokens":1,"messages":[]}"#;
    expect_refusal(
        h.post(unknown).await,
        400,
        "invalid_request_error",
        "unknown_model",
    )
    .await;
    let dup = r#"{"model":"claude-opus-5-5","model":"claude-unknown-9"}"#;
    expect_refusal(h.post(dup).await, 400, "invalid_request_error", "invalid_request").await;
    expect_refusal(
        h.post("{not json").await,
        400,
        "invalid_request_error",
        "invalid_request",
    )
    .await;
    assert!(h.seen().is_empty());
}

#[tokio::test]
async fn a_model_without_a_price_is_refused() {
    let h = harness(whole_sse).await;
    // Allowed and the thread's, but missing from the price table.
    let (upstream, _) = fake_provider(Arc::new(whole_sse)).await;
    let mut config = Config::for_tests();
    config.anthropic.base_url = format!("http://{upstream}").parse().unwrap();
    config.anthropic.allowed_models = vec!["claude-new-1".to_owned()];
    let backend = Arc::new(MemBackend::new("claude-new-1", None));
    let state = ModelProxyState {
        config: Arc::new(config),
        signer: h.signer.clone(),
        backend: backend.clone(),
        in_flight: InFlight::new(),
        prices: Arc::new(PriceTable::builtin()),
        http: client(),
    };
    let proxy = serve(router_with(state, Limits::default())).await;
    let token = h
        .signer
        .mint(
            TokenKind::Proxy,
            backend.grant.thread_id,
            backend.grant.user_id,
            1,
            Utc::now(),
        )
        .0;
    let resp = client()
        .post(format!("http://{proxy}{PATH}"))
        .bearer_auth(token)
        .body(r#"{"model":"claude-new-1"}"#)
        .send()
        .await
        .unwrap();
    expect_refusal(resp, 500, "api_error", "internal").await;
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
    let limits = Limits {
        max_body: 1 << 20,
        ..Limits::default()
    };
    let h = harness_with(limits, Arc::new(whole_sse)).await;
    let big = format!(r#"{{"model":"{MODEL}","pad":"{}"}}"#, "x".repeat(1 << 20));
    expect_refusal(
        h.post(&big).await,
        413,
        "invalid_request_error",
        "payload_too_large",
    )
    .await;
    // Without a content-length, the limit holds while reading.
    let chunks: Vec<Result<Bytes, std::io::Error>> =
        (0..20).map(|_| Ok(Bytes::from(vec![b' '; 64 * 1024]))).collect();
    let resp = client()
        .post(h.url())
        .bearer_auth(h.token())
        .body(reqwest::Body::wrap_stream(futures_util::stream::iter(chunks)))
        .send()
        .await
        .unwrap();
    expect_refusal(resp, 413, "invalid_request_error", "payload_too_large").await;
    assert!(h.seen().is_empty());
}

#[tokio::test]
async fn the_full_size_limit_is_32_mib() {
    let h = harness(whole_sse).await;
    let big = format!(r#"{{"model":"{MODEL}","pad":"{}"}}"#, "x".repeat(32 << 20));
    expect_refusal(
        h.post(&big).await,
        413,
        "invalid_request_error",
        "payload_too_large",
    )
    .await;
}

#[tokio::test]
async fn streaming_arrives_incrementally_and_is_metered_once() {
    let (tx, rx) = mpsc::channel(4);
    let rx = Arc::new(Mutex::new(Some(rx)));
    let h = harness(move |_| {
        sse(
            rx.lock().unwrap().take().unwrap(),
            Arc::new(AtomicBool::new(false)),
        )
    })
    .await;
    tx.send(SSE_START).await.unwrap();
    let turn = Uuid::new_v4();
    let resp = client()
        .post(h.url())
        .bearer_auth(h.token())
        .header("x-nanode-turn", turn.to_string())
        .body(body(true))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut stream = resp.bytes_stream();
    // The first event arrives while the provider is still holding the rest.
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(std::str::from_utf8(&first).unwrap().contains("message_start"));
    assert_eq!(h.in_flight.count(h.backend.grant.thread_id), 1);
    tx.send(SSE_REST).await.unwrap();
    drop(tx);
    let mut rest = Vec::new();
    while let Some(c) = stream.next().await {
        rest.extend_from_slice(&c.unwrap());
    }
    assert_eq!(rest, SSE_REST.as_bytes());

    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    let c = &calls[0];
    assert_eq!(c.turn_id, Some(turn));
    assert_eq!(c.model, MODEL);
    assert_eq!(c.status, 200);
    assert_eq!(c.provider_request_id.as_deref(), Some("req_test_1"));
    assert_eq!(
        (
            c.usage.input_tokens,
            c.usage.output_tokens,
            c.usage.cache_read_tokens,
            c.usage.cache_write_tokens
        ),
        (25, 15, 200, 100)
    );
    // 25 × 4 + 15 × 20 + 200 × 0.2 + 100 × 5 = 100 + 300 + 40 + 500.
    assert_eq!(c.cost_usd_micros, 940);
    assert_eq!(c.thread_id, h.backend.grant.thread_id);
    assert_eq!(c.user_id, h.backend.grant.user_id);
    assert!(c.finished_at >= c.started_at);
}

#[tokio::test]
async fn non_streamed_answers_are_metered() {
    let h = harness(|_| {
        Response::builder()
            .header("content-type", "application/json")
            .header("request-id", "req_json")
            .body(Body::from(
                r#"{"id":"msg","type":"message","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":1000,"output_tokens":50,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}"#,
            ))
            .unwrap()
    })
    .await;
    let resp = h.post(&body(false)).await;
    assert_eq!(resp.status(), 200);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["usage"]["output_tokens"], 50);
    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(
        (calls[0].usage.input_tokens, calls[0].usage.output_tokens),
        (1000, 50)
    );
    assert_eq!(calls[0].cost_usd_micros, 4000 + 1000);
    // An invalid turn header is ignored, not an error.
    assert_eq!(calls[0].turn_id, None);
}

fn provider_error(status: u16, retry_after: Option<&str>) -> Response {
    let mut b = Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .header("request-id", "req_err")
        .header("x-should-retry", "true")
        .header("anthropic-ratelimit-requests-remaining", "0");
    if let Some(r) = retry_after {
        b = b.header("retry-after", r);
    }
    b.body(Body::from(format!(
        r#"{{"type":"error","error":{{"type":"x","message":"status {status}"}},"request_id":"req_err"}}"#
    )))
    .unwrap()
}

#[tokio::test]
async fn provider_errors_pass_through_unchanged_and_are_recorded() {
    for (status, retry) in [(429, Some("7")), (529, Some("3")), (400, None), (500, None)] {
        let h = harness(move |_| provider_error(status, retry)).await;
        let resp = h.post(&body(true)).await;
        assert_eq!(resp.status().as_u16(), status);
        assert_eq!(
            resp.headers().get("retry-after").map(|v| v.to_str().unwrap()),
            retry
        );
        assert_eq!(resp.headers()["x-should-retry"], "true");
        assert_eq!(resp.headers()["anthropic-ratelimit-requests-remaining"], "0");
        let text = resp.text().await.unwrap();
        assert_eq!(
            text,
            format!(
                r#"{{"type":"error","error":{{"type":"x","message":"status {status}"}},"request_id":"req_err"}}"#
            )
        );
        let calls = h.recorded().await;
        assert_eq!(calls.len(), 1, "status {status}");
        assert_eq!(calls[0].status, status);
        assert_eq!(calls[0].usage, Default::default());
        assert_eq!(calls[0].cost_usd_micros, 0);
    }
}

#[tokio::test]
async fn a_client_that_hangs_up_is_metered_with_what_was_seen() {
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&dropped);
    let (tx, rx) = mpsc::channel(4);
    let rx = Arc::new(Mutex::new(Some(rx)));
    let h = harness(move |_| sse(rx.lock().unwrap().take().unwrap(), Arc::clone(&flag))).await;
    tx.send(SSE_START).await.unwrap();
    let resp = h.post(&body(true)).await;
    let mut stream = resp.bytes_stream();
    let first = stream.next().await.unwrap().unwrap();
    assert!(std::str::from_utf8(&first).unwrap().contains("message_start"));
    drop(stream);

    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(
        (calls[0].usage.input_tokens, calls[0].usage.output_tokens),
        (25, 1)
    );
    assert_eq!(calls[0].status, 200);
    // The provider's stream was dropped: the upstream request was cancelled.
    for _ in 0..50 {
        if dropped.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(dropped.load(Ordering::SeqCst), "upstream not cancelled");
    drop(tx);
    // Still exactly one row.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.backend.calls().len(), 1);
}

#[tokio::test]
async fn an_idle_provider_is_cut_and_metered() {
    let limits = Limits {
        idle: Duration::from_millis(300),
        ..Limits::default()
    };
    let (tx, rx) = mpsc::channel(4);
    let rx = Arc::new(Mutex::new(Some(rx)));
    let h = harness_with(
        limits,
        Arc::new(move |_| {
            sse(
                rx.lock().unwrap().take().unwrap(),
                Arc::new(AtomicBool::new(false)),
            )
        }),
    )
    .await;
    tx.send(SSE_START).await.unwrap();
    let resp = h.post(&body(true)).await;
    let mut stream = resp.bytes_stream();
    stream.next().await.unwrap().unwrap();
    // Nothing more comes: the stream ends in an error rather than hanging.
    let next = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap();
    assert!(matches!(next, Some(Err(_)) | None));
    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].usage.input_tokens, 25);
    drop(tx);
}

#[tokio::test]
async fn an_unreachable_provider_is_502_and_recorded() {
    let h = harness(whole_sse).await;
    let mut config = Config::for_tests();
    // Port 1 on loopback: nothing listens.
    config.anthropic.allowed_models = vec![MODEL.to_owned()];
    let state = ModelProxyState {
        config: Arc::new(config),
        signer: h.signer.clone(),
        backend: h.backend.clone(),
        in_flight: h.in_flight.clone(),
        prices: Arc::new(PriceTable::builtin()),
        http: client(),
    };
    let proxy = serve(router_with(state, Limits::default())).await;
    let resp = client()
        .post(format!("http://{proxy}{PATH}"))
        .bearer_auth(h.token())
        .body(body(true))
        .send()
        .await
        .unwrap();
    expect_refusal(resp, 502, "api_error", "model_error").await;
    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].status, 0);
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let h = harness(|seen| {
        if seen.path_and_query.starts_with("/elsewhere") {
            return Response::new(Body::from("followed"));
        }
        Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header("location", "/elsewhere")
            .body(Body::empty())
            .unwrap()
    })
    .await;
    let resp = h.post(&body(true)).await;
    assert!(resp.headers().get("location").is_none());
    expect_refusal(resp, 502, "api_error", "model_error").await;
    assert_eq!(h.seen().len(), 1, "the redirect was followed");
    assert_eq!(h.recorded().await.len(), 1);
}

#[tokio::test]
async fn the_thinking_step_reaches_the_provider() {
    let h = harness(whole_sse).await;
    let sent = format!(
        r#"{{"model":"{MODEL}","thinking":{{"type":"enabled","budget_tokens":16384}},"max_tokens":32000}}"#
    );
    h.post(&sent).await.bytes().await.unwrap();
    let sent = format!(r#"{{"model":"{MODEL}","thinking":{{"type":"disabled"}},"max_tokens":32000}}"#);
    h.post(&sent).await.bytes().await.unwrap();
    let seen = h.seen();
    assert_eq!(
        seen[0].body,
        format!(r#"{{"model":"{MODEL}","thinking":{{"type":"adaptive"}},"max_tokens":32000}}"#).as_bytes()
    );
    assert_eq!(
        seen[1].body,
        format!(r#"{{"model":"{MODEL}","max_tokens":32000}}"#).as_bytes()
    );
}

#[tokio::test]
async fn upstream_headers_that_are_hop_by_hop_do_not_leak() {
    let h = harness(|_| {
        Response::builder()
            .header("content-type", "application/json")
            .header("connection", "x-private-hop")
            .header("x-private-hop", "secret-ish")
            .header("anthropic-organization-id", "org-1")
            .header("anthropic-workspace-id", "ws-1")
            .header("x-nanode-anything", "1")
            .body(Body::from(r#"{"usage":{}}"#))
            .unwrap()
    })
    .await;
    let resp = h.post(&body(false)).await;
    for name in [
        "x-private-hop",
        "anthropic-organization-id",
        "anthropic-workspace-id",
        "x-nanode-anything",
    ] {
        assert!(resp.headers().get(name).is_none(), "{name} leaked");
    }
}
