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
use super::{
    COUNT_TOKENS_PATH, COUNT_TOKENS_PER_MINUTE, Limits, ModelProxyState, OPENAI_PATH, PATH, router_with,
};
use crate::config::Config;
use crate::pricing::PriceTable;
use crate::seams::{InFlight, ModelCall, ModelCredential, PaidBy, UserCredential};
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
    harness_for(limits, reply, nanode_proto::Harness::Pi).await
}

async fn harness_for(limits: Limits, reply: Reply, runs: nanode_proto::Harness) -> Harness {
    let (upstream, seen) = fake_provider(reply).await;
    let mut config = Config::for_tests();
    config.anthropic.base_url = format!("http://{upstream}").parse().unwrap();
    config.anthropic.allowed_models = vec![MODEL.to_owned(), "claude-sonnet-5-5".to_owned()];
    let signer = config.token_signer().unwrap();
    let mut backend = MemBackend::new(MODEL, None);
    backend.grant.harness = runs;
    let backend = Arc::new(backend);
    let in_flight = InFlight::new();
    let state = ModelProxyState {
        config: Arc::new(config),
        signer: signer.clone(),
        backend: backend.clone(),
        in_flight: in_flight.clone(),
        prices: Arc::new(PriceTable::builtin()),
        http: client(),
        calls_per_thread: 4,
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
        calls_per_thread: 4,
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
    assert!(calls[0].estimated, "cut short before the final usage");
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
    assert!(calls[0].estimated);
    drop(tx);
}

/// A streamed provider fed by the test, and a client that has read up to a
/// given text and then goes away.
async fn cut_short(
    sent: Vec<String>,
    read_until: &str,
    max_tokens: u64,
) -> (Vec<ModelCall>, Arc<AtomicBool>) {
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&dropped);
    let (tx, rx) = mpsc::channel(64);
    let rx = Arc::new(Mutex::new(Some(rx)));
    let h = harness(move |_| sse(rx.lock().unwrap().take().unwrap(), Arc::clone(&flag))).await;
    for s in sent {
        tx.send(&*Box::leak(s.into_boxed_str())).await.unwrap();
    }
    let req = format!(
        r#"{{"model":"{MODEL}","max_tokens":{max_tokens},"stream":true,"messages":[{{"role":"user","content":"hi"}}]}}"#
    );
    let resp = h.post(&req).await;
    assert_eq!(resp.status(), 200);
    let mut stream = resp.bytes_stream();
    let mut seen = String::new();
    while !seen.contains(read_until) {
        let chunk = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("the provider's events arrive")
            .unwrap()
            .unwrap();
        seen.push_str(std::str::from_utf8(&chunk).unwrap());
    }
    drop(stream);
    let calls = h.recorded().await;
    // The provider is still holding its stream open; dropping `tx` only
    // after the row is written shows the row did not wait for it.
    drop(tx);
    (calls, dropped)
}

fn text_delta(text: &str) -> String {
    format!(
        "event: content_block_delta\ndata: {}\n\n",
        serde_json::json!({"type": "content_block_delta", "index": 0,
                           "delta": {"type": "text_delta", "text": text}})
    )
}

const BLOCK_START: &str = "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\
    \"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n";
const BLOCK_STOP: &str = "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n";

#[tokio::test]
async fn a_stream_cut_before_its_final_usage_is_charged_for_its_content() {
    // 300 bytes of text, read in full, and the client goes before the
    // provider's message_delta: one token per three bytes.
    let text = "x".repeat(150);
    let (calls, dropped) = cut_short(
        vec![
            SSE_START.to_owned(),
            BLOCK_START.to_owned(),
            text_delta(&text),
            text_delta(&text),
            BLOCK_STOP.to_owned(),
        ],
        "content_block_stop",
        4096,
    )
    .await;
    assert_eq!(calls.len(), 1);
    let c = &calls[0];
    assert!(c.estimated);
    assert_eq!((c.usage.input_tokens, c.usage.output_tokens), (25, 100));
    // Cache counts are the provider's, from message_start.
    assert_eq!(
        (c.usage.cache_read_tokens, c.usage.cache_write_tokens),
        (200, 100)
    );
    // 25 × 4 + 100 × 20 + 200 × 0.2 + 100 × 5.
    assert_eq!(c.cost_usd_micros, 100 + 2000 + 40 + 500);
    for _ in 0..50 {
        if dropped.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(dropped.load(Ordering::SeqCst), "the provider was left generating");
}

#[tokio::test]
async fn an_estimate_is_at_most_max_tokens_and_never_below_what_was_reported() {
    // 600 bytes would be 200 tokens; the request allowed 50.
    let text = "y".repeat(600);
    let (calls, _) = cut_short(
        vec![SSE_START.to_owned(), BLOCK_START.to_owned(), text_delta(&text)],
        "yyyy",
        50,
    )
    .await;
    assert_eq!(calls[0].usage.output_tokens, 50);
    assert!(calls[0].estimated);

    // A provider that already reported more than the content shows keeps
    // its count.
    let start = SSE_START.replace("\"output_tokens\":1", "\"output_tokens\":70");
    let (calls, _) = cut_short(
        vec![start, BLOCK_START.to_owned(), text_delta("abc")],
        "abc",
        4096,
    )
    .await;
    assert_eq!(calls[0].usage.output_tokens, 70);
}

#[tokio::test]
async fn a_stream_with_its_final_usage_is_not_estimated_even_if_cut_after() {
    let delta = "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\
                 \"usage\":{\"output_tokens\":9}}\n\n";
    let (calls, _) = cut_short(
        vec![
            SSE_START.to_owned(),
            BLOCK_START.to_owned(),
            text_delta(&"z".repeat(300)),
            BLOCK_STOP.to_owned(),
            delta.to_owned(),
        ],
        "message_delta",
        4096,
    )
    .await;
    assert!(!calls[0].estimated);
    assert_eq!(calls[0].usage.output_tokens, 9);
}

#[tokio::test]
async fn a_stream_the_provider_ends_with_an_error_is_charged_what_it_reported() {
    let error = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\
                 \"message\":\"Overloaded\"}}\n\n";
    let (calls, _) = cut_short(
        vec![
            SSE_START.to_owned(),
            BLOCK_START.to_owned(),
            text_delta(&"w".repeat(300)),
            error.to_owned(),
        ],
        "overloaded_error",
        4096,
    )
    .await;
    assert!(!calls[0].estimated);
    assert_eq!(calls[0].usage.output_tokens, 1);
}

#[tokio::test]
async fn a_stream_cut_before_message_start_is_charged_its_input_by_size() {
    // Headers only, then the client goes: the provider had the request.
    let (tx, rx) = mpsc::channel::<&'static str>(4);
    let rx = Arc::new(Mutex::new(Some(rx)));
    let h = harness(move |_| {
        sse(
            rx.lock().unwrap().take().unwrap(),
            Arc::new(AtomicBool::new(false)),
        )
    })
    .await;
    let req = body(true);
    let resp = h.post(&req).await;
    assert_eq!(resp.status(), 200);
    drop(resp);
    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert!(calls[0].estimated);
    assert_eq!(
        (calls[0].usage.input_tokens, calls[0].usage.output_tokens),
        (req.len().div_ceil(3) as i64, 0)
    );
    drop(tx);
}

/// A JSON answer whose body the test releases, in two parts.
fn held_json(parts: mpsc::Receiver<&'static str>) -> Response {
    let stream = futures_util::stream::unfold(parts, |mut rx| async move {
        rx.recv()
            .await
            .map(|c| (Ok::<_, std::io::Error>(Bytes::from_static(c.as_bytes())), rx))
    });
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from_stream(stream))
        .unwrap()
}

const JSON_ANSWER: (&str, &str) = (
    r#"{"id":"msg","type":"message","content":[{"type":"text","text":"a long answer"}],"#,
    r#""usage":{"input_tokens":1000,"output_tokens":50,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}"#,
);

#[tokio::test]
async fn a_json_answer_the_client_leaves_is_read_to_its_end_and_charged_in_full() {
    let (tx, rx) = mpsc::channel(4);
    let rx = Arc::new(Mutex::new(Some(rx)));
    let h = harness(move |_| held_json(rx.lock().unwrap().take().unwrap())).await;
    tx.send(JSON_ANSWER.0).await.unwrap();
    let resp = h.post(&body(false)).await;
    let mut stream = resp.bytes_stream();
    stream.next().await.unwrap().unwrap();
    drop(stream);
    // The client is gone; the rest of the answer still comes.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.backend.calls().is_empty(), "metered before the usage came");
    tx.send(JSON_ANSWER.1).await.unwrap();
    drop(tx);
    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].estimated);
    assert_eq!(
        (calls[0].usage.input_tokens, calls[0].usage.output_tokens),
        (1000, 50)
    );
}

#[tokio::test]
async fn a_json_answer_whose_client_left_before_it_came_is_charged_in_full() {
    // A provider that takes its time before answering at all.
    let slow = Router::new().fallback(|| async {
        tokio::time::sleep(Duration::from_millis(600)).await;
        Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(format!("{}{}", JSON_ANSWER.0, JSON_ANSWER.1)))
            .unwrap()
    });
    let upstream = serve(slow).await;
    let h = harness(whole_sse).await;
    let mut config = Config::for_tests();
    config.anthropic.base_url = format!("http://{upstream}").parse().unwrap();
    config.anthropic.allowed_models = vec![MODEL.to_owned()];
    let in_flight = InFlight::new();
    let state = ModelProxyState {
        config: Arc::new(config),
        signer: h.signer.clone(),
        backend: h.backend.clone(),
        in_flight: in_flight.clone(),
        prices: Arc::new(PriceTable::builtin()),
        http: client(),
        calls_per_thread: 4,
    };
    let proxy = serve(router_with(state, Limits::default())).await;
    // The client gives up before the provider has answered.
    let sent = client()
        .post(format!("http://{proxy}{PATH}"))
        .bearer_auth(h.token())
        .header("content-type", "application/json")
        .timeout(Duration::from_millis(200))
        .body(body(false))
        .send()
        .await;
    assert!(sent.is_err(), "the client was meant to give up first");
    assert!(
        in_flight.count(h.backend.grant.thread_id) == 1,
        "the call goes on without its client"
    );
    assert!(
        in_flight
            .wait_idle(h.backend.grant.thread_id, Duration::from_secs(10))
            .await
    );
    let calls = h.backend.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        (calls[0].usage.input_tokens, calls[0].usage.output_tokens),
        (1000, 50)
    );
    assert!(!calls[0].estimated);
}

#[tokio::test]
async fn calls_past_the_cap_are_refused_before_the_backend_and_retryable() {
    let (tx, rx) = mpsc::channel::<mpsc::Receiver<&'static str>>(8);
    let rx = Arc::new(Mutex::new(rx));
    // Every call gets a stream that stays open until the test closes it.
    let h = harness(move |_| {
        let chunks = rx.lock().unwrap().try_recv().expect("a stream ready");
        sse(chunks, Arc::new(AtomicBool::new(false)))
    })
    .await;
    let mut holders = Vec::new();
    let mut open = Vec::new();
    for _ in 0..4 {
        let (ctx, crx) = mpsc::channel(4);
        ctx.send(SSE_START).await.unwrap();
        tx.send(crx).await.unwrap();
        holders.push(ctx);
        let resp = h.post(&body(true)).await;
        assert_eq!(resp.status(), 200);
        open.push(resp);
    }
    assert_eq!(h.in_flight.count(h.backend.grant.thread_id), 4);
    // The fifth is refused without reaching the backend or the provider.
    h.backend.running.store(false, Ordering::SeqCst);
    let resp = h.post(&body(true)).await;
    assert_eq!(resp.headers()["retry-after"], "1");
    expect_refusal(resp, 429, "api_error", "rate_limited").await;
    h.backend.running.store(true, Ordering::SeqCst);
    assert_eq!(h.seen().len(), 4);
    assert_eq!(h.in_flight.count(h.backend.grant.thread_id), 4);

    // One ends; the next call goes through.
    drop(holders.remove(0));
    let first = open.remove(0);
    first.bytes().await.unwrap();
    for _ in 0..50 {
        if h.in_flight.count(h.backend.grant.thread_id) <= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (ctx, crx) = mpsc::channel(4);
    ctx.send(SSE_START).await.unwrap();
    tx.send(crx).await.unwrap();
    let resp = h.post(&body(true)).await;
    assert_eq!(resp.status(), 200);
    drop((resp, ctx, holders, open));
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
        calls_per_thread: 4,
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

// ---- Model accounts (decision 0031) -------------------------------------------

fn user_key(key: &str, paid_by: PaidBy) -> UserCredential {
    UserCredential::Usable(ModelCredential {
        secret: nanode_proto::Secret::new(key),
        paid_by,
        stored: Some(vec![7; 12]),
    })
}

#[tokio::test]
async fn a_users_own_key_is_charged_at_list_price() {
    let h = harness(whole_sse).await;
    h.backend
        .set_credential("anthropic", user_key("sk-ant-user-own-key", PaidBy::UserKey));
    let resp = h.post(&body(true)).await;
    assert_eq!(resp.status(), 200);
    resp.text().await.unwrap();
    assert_eq!(h.seen()[0].headers["x-api-key"], "sk-ant-user-own-key");
    let calls = h.recorded().await;
    assert_eq!(calls[0].paid_by, PaidBy::UserKey);
    assert!(calls[0].cost_usd_micros > 0);
}

#[tokio::test]
async fn no_plan_and_no_key_is_model_account_missing() {
    let h = harness(whole_sse).await;
    for credential in [UserCredential::None, UserCredential::Refused] {
        h.backend.set_credential("anthropic", credential);
        let resp = h.post(&body(true)).await;
        expect_refusal(resp, 403, "permission_error", "model_account_missing").await;
    }
    assert!(h.seen().is_empty(), "nothing reached the provider");
}

#[tokio::test]
async fn a_refused_user_key_marks_the_account() {
    let h = harness(|_| provider_error(401, None)).await;
    h.backend
        .set_credential("anthropic", user_key("sk-ant-revoked", PaidBy::UserKey));
    let resp = h.post(&body(true)).await;
    expect_refusal(resp, 403, "permission_error", "model_account_missing").await;
    assert_eq!(
        *h.backend.refused.lock().unwrap(),
        vec![("anthropic".to_owned(), vec![7; 12])]
    );
}

const OPENAI_MODEL: &str = "gpt-6.2-sol";

fn openai_sse(_: &Seen) -> Response {
    let text = "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"usage\":null}}\n\n\
        data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n\
        data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":1000,\
        \"input_tokens_details\":{\"cached_tokens\":400},\"output_tokens\":50}}}\n\n";
    Response::builder()
        .header("content-type", "text/event-stream")
        .header("x-request-id", "req_openai_1")
        .header("openai-organization", "org-should-not-leak")
        .header("openai-project", "proj-should-not-leak")
        .body(Body::from(text))
        .unwrap()
}

async fn openai_harness(
    reply: impl Fn(&Seen) -> Response + Send + Sync + 'static,
    effort: Option<&str>,
) -> Harness {
    let (upstream, seen) = fake_provider(Arc::new(reply)).await;
    let mut config = Config::for_tests();
    config.openai.base_url = format!("http://{upstream}/v1").parse().unwrap();
    let signer = config.token_signer().unwrap();
    let mut backend = MemBackend::new(OPENAI_MODEL, None);
    backend.grant.effort = effort.map(str::to_owned);
    let backend = Arc::new(backend);
    let in_flight = InFlight::new();
    let state = ModelProxyState {
        config: Arc::new(config),
        signer: signer.clone(),
        backend: backend.clone(),
        in_flight: in_flight.clone(),
        prices: Arc::new(PriceTable::builtin()),
        http: client(),
        calls_per_thread: 4,
    };
    let proxy = serve(router_with(state, Limits::default())).await;
    Harness {
        proxy,
        backend,
        seen,
        signer,
        in_flight,
    }
}

impl Harness {
    async fn post_openai(&self, body: &str) -> reqwest::Response {
        client()
            .post(format!("http://{}{OPENAI_PATH}", self.proxy))
            .bearer_auth(self.token())
            .header("content-type", "application/json")
            .header("openai-organization", "org-of-the-sandbox")
            .header("session-id", "s-1")
            .body(body.to_owned())
            .send()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn an_openai_call_needs_the_users_account() {
    let h = openai_harness(openai_sse, None).await;
    let body = format!(r#"{{"model":"{OPENAI_MODEL}","input":[],"stream":true,"store":false}}"#);
    let resp = h.post_openai(&body).await;
    expect_refusal(resp, 403, "permission_error", "model_account_missing").await;
    assert!(h.seen().is_empty());
}

#[tokio::test]
async fn an_openai_key_call_is_metered_less_its_cached_input() {
    let h = openai_harness(openai_sse, Some("high")).await;
    h.backend
        .set_credential("openai", user_key("sk-proj-user", PaidBy::UserKey));
    let body = format!(
        r#"{{"model":"{OPENAI_MODEL}","input":[],"stream":true,"store":false,"temperature":0.5,"reasoning":{{"effort":"low"}}}}"#
    );
    let resp = h.post_openai(&body).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-request-id"], "req_openai_1");
    assert!(resp.headers().get("openai-organization").is_none());
    assert!(resp.headers().get("openai-project").is_none());
    resp.text().await.unwrap();

    let s = &h.seen()[0];
    assert_eq!(s.path_and_query, "/v1/responses");
    assert_eq!(s.headers["authorization"], "Bearer sk-proj-user");
    for (name, _) in &s.headers {
        assert!(
            [
                "authorization",
                "content-type",
                "content-length",
                "host",
                "accept",
                "user-agent"
            ]
            .contains(&name.as_str()),
            "header {name} reached the provider"
        );
    }
    // A key call keeps its fields; the thread's effort is set.
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(sent["temperature"], 0.5);
    assert_eq!(sent["reasoning"]["effort"], "high");

    let calls = h.recorded().await;
    assert_eq!(calls[0].paid_by, PaidBy::UserKey);
    assert_eq!(calls[0].provider_request_id.as_deref(), Some("req_openai_1"));
    assert_eq!(
        (
            calls[0].usage.input_tokens,
            calls[0].usage.cache_read_tokens,
            calls[0].usage.output_tokens
        ),
        (600, 400, 50)
    );
    assert!(!calls[0].estimated);
    assert!(calls[0].cost_usd_micros > 0);
}

#[tokio::test]
async fn a_plan_call_is_made_plan_shaped_and_costs_nothing() {
    let h = openai_harness(openai_sse, None).await;
    h.backend
        .set_credential("openai", user_key("fake-access-token", PaidBy::Plan));
    let body = format!(
        r#"{{"model":"{OPENAI_MODEL}","input":[],"stream":false,"store":true,"temperature":0.5,"max_output_tokens":10,"previous_response_id":"r1","metadata":{{}}}}"#
    );
    let resp = h.post_openai(&body).await;
    assert_eq!(resp.status(), 200);
    resp.text().await.unwrap();
    let s = &h.seen()[0];
    assert_eq!(s.headers["authorization"], "Bearer fake-access-token");
    let sent: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({"model": OPENAI_MODEL, "input": [], "stream": true, "store": false})
    );
    let calls = h.recorded().await;
    assert_eq!(calls[0].paid_by, PaidBy::Plan);
    assert_eq!(calls[0].cost_usd_micros, 0);
    assert_eq!(calls[0].usage.output_tokens, 50);
}

#[tokio::test]
async fn a_plans_lapsed_token_is_refreshed_next_and_the_call_retried() {
    let h = openai_harness(|_| provider_error(401, None), None).await;
    h.backend
        .set_credential("openai", user_key("fake-access-token", PaidBy::Plan));
    let body = format!(r#"{{"model":"{OPENAI_MODEL}","input":[]}}"#);
    let resp = h.post_openai(&body).await;
    assert_eq!(resp.headers()["retry-after"], "1");
    expect_refusal(resp, 503, "api_error", "unavailable").await;
    // The token is marked for refreshing; the sign-in is kept.
    assert_eq!(
        *h.backend.expired.lock().unwrap(),
        vec![("openai".to_owned(), vec![7; 12])]
    );
    assert!(h.backend.refused.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_plan_that_is_not_eligible_marks_the_account_and_its_usage_limit_passes_through() {
    let not_eligible = |_: &Seen| {
        Response::builder()
            .status(403)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"error":{"code":"subscription_sharing_user_not_eligible","message":"no"}}"#,
            ))
            .unwrap()
    };
    let h = openai_harness(not_eligible, None).await;
    h.backend
        .set_credential("openai", user_key("fake-access-token", PaidBy::Plan));
    let body = format!(r#"{{"model":"{OPENAI_MODEL}","input":[]}}"#);
    let resp = h.post_openai(&body).await;
    expect_refusal(resp, 403, "permission_error", "model_account_missing").await;
    assert_eq!(h.backend.refused.lock().unwrap().len(), 1);

    // An admission refusal that names nothing of the account passes on.
    let admission = |_: &Seen| {
        Response::builder()
            .status(403)
            .header("content-type", "application/json")
            .body(Body::from(r#"{"detail":"not now"}"#))
            .unwrap()
    };
    let h = openai_harness(admission, None).await;
    h.backend
        .set_credential("openai", user_key("fake-access-token", PaidBy::Plan));
    let resp = h.post_openai(&body).await;
    assert_eq!(resp.status(), 403);
    assert_eq!(resp.text().await.unwrap(), r#"{"detail":"not now"}"#);
    assert!(h.backend.refused.lock().unwrap().is_empty());
}

#[tokio::test]
async fn each_route_takes_only_its_providers_models() {
    // An OpenAI thread on the Anthropic route.
    let h = openai_harness(openai_sse, None).await;
    let resp = h
        .post(&format!(
            r#"{{"model":"{OPENAI_MODEL}","max_tokens":5,"messages":[]}}"#
        ))
        .await;
    expect_refusal(resp, 400, "invalid_request_error", "unknown_model").await;
    // An Anthropic thread on the OpenAI route.
    let h = harness(whole_sse).await;
    h.backend
        .set_credential("openai", user_key("sk-proj-user", PaidBy::UserKey));
    let resp = h.post_openai(&body(true)).await;
    expect_refusal(resp, 400, "invalid_request_error", "unknown_model").await;
}

async fn claude_code_harness(reply: impl Fn(&Seen) -> Response + Send + Sync + 'static) -> Harness {
    harness_for(
        Limits::default(),
        Arc::new(reply),
        nanode_proto::Harness::ClaudeCode,
    )
    .await
}

fn counted(_: &Seen) -> Response {
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(r#"{"input_tokens":2095}"#))
        .unwrap()
}

impl Harness {
    async fn count(&self, body: &str, betas: Option<&str>) -> reqwest::Response {
        let mut req = client()
            .post(format!("http://{}{COUNT_TOKENS_PATH}?beta=true", self.proxy))
            .bearer_auth(self.token())
            .header("content-type", "application/json");
        if let Some(b) = betas {
            req = req.header("anthropic-beta", b);
        }
        req.body(body.to_owned()).send().await.unwrap()
    }
}

/// Decision 0032, rule 4: a Claude Code thread's calls here run on the
/// user's own key alone; anything else fails closed.
#[tokio::test]
async fn a_claude_code_thread_runs_only_on_the_users_key() {
    let h = claude_code_harness(whole_sse).await;
    // Whatever else a backend might answer is refused.
    h.backend
        .set_credential("anthropic", user_key("not-a-key", PaidBy::Plan));
    let resp = h.post(&body(true)).await;
    expect_refusal(resp, 403, "permission_error", "model_account_missing").await;
    let resp = h.count(&body(false), None).await;
    expect_refusal(resp, 403, "permission_error", "model_account_missing").await;
    for credential in [UserCredential::None, UserCredential::Refused] {
        h.backend.set_credential("anthropic", credential);
        let resp = h.post(&body(true)).await;
        expect_refusal(resp, 403, "permission_error", "model_account_missing").await;
    }
    assert!(h.seen().is_empty(), "nothing reached the provider");
    assert!(h.recorded().await.is_empty());
}

#[tokio::test]
async fn a_claude_code_thread_runs_on_the_users_key_with_only_its_betas() {
    let h = claude_code_harness(whole_sse).await;
    h.backend
        .set_credential("anthropic", user_key("sk-ant-user-own-key", PaidBy::UserKey));
    let resp = client()
        .post(format!("{}?beta=true", h.url()))
        .bearer_auth(h.token())
        .header("content-type", "application/json")
        .header(
            "anthropic-beta",
            "oauth-2025-04-20,interleaved-thinking-2025-05-14,dangerous-tool-use-2026-09-03",
        )
        .header("anthropic-beta", "context-1m-2025-08-07,advisor-tool-2026-03-01")
        .body(body(true))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let _ = resp.bytes().await.unwrap();
    let seen = h.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].path_and_query, "/v1/messages",
        "no query string goes upstream"
    );
    assert_eq!(seen[0].headers["x-api-key"], "sk-ant-user-own-key");
    assert_eq!(
        seen[0].headers["anthropic-beta"],
        "interleaved-thinking-2025-05-14,context-1m-2025-08-07"
    );
    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].paid_by, PaidBy::UserKey);

    // The thread's own model and no other.
    let other = body(true).replace(MODEL, "claude-sonnet-5-5");
    let resp = h.post(&other).await;
    expect_refusal(resp, 400, "invalid_request_error", "invalid_request").await;
}

#[tokio::test]
async fn count_tokens_is_forwarded_and_never_metered() {
    let h = claude_code_harness(counted).await;
    h.backend
        .set_credential("anthropic", user_key("sk-ant-user-own-key", PaidBy::UserKey));
    // Not held to a budget either: counting costs nothing.
    h.backend.over_budget.store(true, Ordering::SeqCst);
    let resp = h
        .count(
            &body(false),
            Some("token-counting-2024-11-01,fast-mode-2026-02-01"),
        )
        .await;
    assert_eq!(resp.status(), 200);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["input_tokens"], 2095);
    let seen = h.seen();
    assert_eq!(seen[0].path_and_query, "/v1/messages/count_tokens");
    assert_eq!(seen[0].headers["x-api-key"], "sk-ant-user-own-key");
    assert_eq!(seen[0].headers["anthropic-beta"], "token-counting-2024-11-01");
    assert!(h.recorded().await.is_empty(), "count_tokens is not a model call");

    // The thread's model rule holds.
    let other = body(false).replace(MODEL, "claude-sonnet-5-5");
    let resp = h.count(&other, None).await;
    expect_refusal(resp, 400, "invalid_request_error", "invalid_request").await;
}

#[tokio::test]
async fn count_tokens_on_a_pi_thread_uses_the_threads_credential() {
    let h = harness(counted).await;
    let resp = h.count(&body(false), None).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(h.seen()[0].headers["x-api-key"], KEY);
}

#[tokio::test]
async fn count_tokens_is_rate_limited_per_thread() {
    let h = harness(counted).await;
    for _ in 0..COUNT_TOKENS_PER_MINUTE {
        assert_eq!(h.count(&body(false), None).await.status(), 200);
    }
    let resp = h.count(&body(false), None).await;
    assert!(resp.headers().contains_key("retry-after"));
    expect_refusal(resp, 429, "api_error", "rate_limited").await;
}

#[tokio::test]
async fn a_refused_user_key_on_count_tokens_marks_the_account() {
    let h = claude_code_harness(|_| provider_error(401, None)).await;
    h.backend
        .set_credential("anthropic", user_key("sk-ant-revoked", PaidBy::UserKey));
    let resp = h.count(&body(false), None).await;
    expect_refusal(resp, 403, "permission_error", "model_account_missing").await;
    assert_eq!(h.backend.refused.lock().unwrap().len(), 1);
}

// ---- A used-up ChatGPT plan, then the user's key (decision 0033) -------------

const PLAN_TOKEN: &str = "fake-access-token";
const OPENAI_KEY: &str = "sk-proj-user";

/// The plan's answer when OpenAI finds it used up, before the answer.
fn plan_limit_429(body: &'static str) -> Response {
    Response::builder()
        .status(429)
        .header("content-type", "application/json")
        .header("x-request-id", "req_plan_limit")
        .body(Body::from(body))
        .unwrap()
}

const USED_UP: &str = r#"{"error":{"message":"You have reached your ChatGPT plan's usage limit.","type":"invalid_request_error","param":null,"code":"subscription_sharing_usage_limit_exceeded"}}"#;

/// The plan's stream when OpenAI finds it used up after the stream opened.
fn plan_limit_stream(output_first: bool) -> Response {
    let mut text = String::from(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"usage\":null}}\n\n\
         event: response.in_progress\ndata: {\"type\":\"response.in_progress\",\"response\":{\"usage\":null}}\n\n",
    );
    if output_first {
        text.push_str("data: {\"type\":\"response.output_text.delta\",\"delta\":\"Half\"}\n\n");
    }
    text.push_str(
        "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\
         \"usage\":null,\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"limit\"}}}\n\n",
    );
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(text))
        .unwrap()
}

fn bearer(s: &Seen) -> &str {
    s.headers["authorization"].to_str().unwrap()
}

/// OpenAI as it answers the plan (`on_plan`) and the user's key (always a
/// stream with usage).
async fn plan_then_key(on_plan: impl Fn() -> Response + Send + Sync + 'static, key: bool) -> Harness {
    let h = openai_harness(
        move |s| {
            if bearer(s) == format!("Bearer {PLAN_TOKEN}") {
                on_plan()
            } else {
                openai_sse(s)
            }
        },
        Some("high"),
    )
    .await;
    h.backend
        .set_credential("openai", user_key(PLAN_TOKEN, PaidBy::Plan));
    if key {
        h.backend.set_key("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    }
    h
}

fn openai_body() -> String {
    format!(r#"{{"model":"{OPENAI_MODEL}","input":[],"stream":true,"store":false,"temperature":0.5}}"#)
}

fn near(a: chrono::DateTime<Utc>, b: chrono::DateTime<Utc>) -> bool {
    (a - b).num_seconds().abs() < 60
}

/// The same call, made again on the key, and the plan marked used up for
/// five hours; the next call goes straight to the key.
async fn goes_on_on_the_key(h: Harness, plan_status: u16) {
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-request-id"], "req_openai_1");
    let text = resp.text().await.unwrap();
    assert!(text.contains("response.completed"), "{text}");
    assert!(
        !text.contains("subscription_sharing"),
        "nothing of the plan's answer reached the sandbox: {text}"
    );

    let seen = h.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(bearer(&seen[0]), format!("Bearer {PLAN_TOKEN}"));
    let plan_body: Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert!(
        plan_body.get("temperature").is_none(),
        "the plan's call is plan-shaped"
    );
    assert_eq!(bearer(&seen[1]), format!("Bearer {OPENAI_KEY}"));
    let key_body: Value = serde_json::from_slice(&seen[1].body).unwrap();
    assert_eq!(key_body["temperature"], 0.5, "the key's call is the key's shape");
    assert_eq!(key_body["reasoning"]["effort"], "high");

    let used_up = h.backend.used_up.lock().unwrap().clone();
    assert_eq!(used_up.len(), 1);
    assert_eq!(
        (used_up[0].0.as_str(), used_up[0].1.as_slice()),
        ("openai", &[7u8; 12][..])
    );
    assert!(near(used_up[0].2, Utc::now() + chrono::Duration::hours(5)));

    let calls = h.recorded().await;
    assert_eq!(calls.len(), 2, "one row per provider call");
    assert_eq!(
        (calls[0].paid_by, calls[0].status, calls[0].cost_usd_micros),
        (PaidBy::Plan, plan_status, 0)
    );
    assert_eq!(calls[1].paid_by, PaidBy::UserKey);
    assert_eq!(calls[1].status, 200);
    assert_eq!(calls[1].usage.output_tokens, 50);
    assert!(calls[1].cost_usd_micros > 0);

    // The next call runs on the key from the start.
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 200);
    resp.text().await.unwrap();
    let seen = h.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(bearer(&seen[2]), format!("Bearer {OPENAI_KEY}"));
}

#[tokio::test]
async fn a_plan_used_up_before_its_answer_goes_on_on_the_users_key() {
    let h = plan_then_key(|| plan_limit_429(USED_UP), true).await;
    goes_on_on_the_key(h, 429).await;
}

#[tokio::test]
async fn a_plan_used_up_as_its_stream_opens_goes_on_on_the_users_key() {
    let h = plan_then_key(|| plan_limit_stream(false), true).await;
    // The plan's row is a 200 whose stream failed.
    goes_on_on_the_key(h, 200).await;
}

#[tokio::test]
async fn codexs_usage_limit_reached_and_its_reset_time_are_read() {
    let at = (Utc::now() + chrono::Duration::hours(2)).timestamp();
    let body: &'static str = Box::leak(
        format!(r#"{{"error":{{"type":"usage_limit_reached","plan_type":"plus","resets_at":{at}}}}}"#)
            .into_boxed_str(),
    );
    let h = plan_then_key(move || plan_limit_429(body), true).await;
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 200);
    resp.text().await.unwrap();
    let used_up = h.backend.used_up.lock().unwrap().clone();
    assert_eq!(used_up[0].2.timestamp(), at);
}

#[tokio::test]
async fn a_plan_used_up_with_no_key_is_a_final_answer() {
    let h = plan_then_key(|| plan_limit_429(USED_UP), false).await;
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 429);
    assert_eq!(resp.headers()["x-should-retry"], "false");
    assert!(resp.headers().get("retry-after").is_none());
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "usage_limit");
    let message = v["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("subscription_sharing_usage_limit_exceeded"),
        "{message}"
    );
    let used_up = h.backend.used_up.lock().unwrap().clone();
    assert_eq!(used_up.len(), 1);
    let resets = used_up[0].2.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    assert!(message.contains(&resets), "{message}");
    assert_eq!(h.seen().len(), 1, "only the plan's call reached OpenAI");

    // Until it resets, calls get the same answer without reaching OpenAI.
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 429);
    assert_eq!(resp.headers()["x-should-retry"], "false");
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "usage_limit");
    assert_eq!(h.seen().len(), 1);
    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert_eq!((calls[0].paid_by, calls[0].status), (PaidBy::Plan, 429));
}

#[tokio::test]
async fn a_plain_rate_limit_on_a_plan_is_not_its_end() {
    let h = plan_then_key(
        || {
            Response::builder()
                .status(429)
                .header("content-type", "application/json")
                .header("retry-after", "2")
                .body(Body::from(
                    r#"{"error":{"type":"requests","code":"rate_limit_exceeded","message":"Rate limit reached"}}"#,
                ))
                .unwrap()
        },
        true,
    )
    .await;
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 429);
    assert_eq!(resp.headers()["retry-after"], "2");
    assert!(resp.text().await.unwrap().contains("rate_limit_exceeded"));
    assert!(h.backend.used_up.lock().unwrap().is_empty());
    assert_eq!(h.seen().len(), 1, "not made again on the key");
}

#[tokio::test]
async fn a_plan_used_up_after_output_began_passes_through_and_the_next_call_takes_the_key() {
    let h = plan_then_key(|| plan_limit_stream(true), true).await;
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 200);
    let text = resp.text().await.unwrap();
    assert!(
        text.contains("Half") && text.contains("subscription_sharing_usage_limit_exceeded"),
        "{text}"
    );
    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].paid_by, PaidBy::Plan);
    // Marked when the row was written.
    let used_up = h.backend.used_up.lock().unwrap().clone();
    assert_eq!(used_up.len(), 1);
    assert!(near(used_up[0].2, Utc::now() + chrono::Duration::hours(5)));

    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 200);
    resp.text().await.unwrap();
    assert_eq!(bearer(&h.seen()[1]), format!("Bearer {OPENAI_KEY}"));
}

#[tokio::test]
async fn a_plans_stream_that_is_fine_passes_through_whole() {
    let h = plan_then_key(openai_sse_owned, true).await;
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 200);
    let text = resp.text().await.unwrap();
    assert!(
        text.starts_with("event: response.created") && text.contains("response.completed"),
        "{text}"
    );
    assert!(h.backend.used_up.lock().unwrap().is_empty());
    let calls = h.recorded().await;
    assert_eq!(
        (calls.len(), calls[0].paid_by, calls[0].usage.output_tokens),
        (1, PaidBy::Plan, 50)
    );
}

fn openai_sse_owned() -> Response {
    openai_sse(&Seen {
        path_and_query: String::new(),
        headers: HeaderMap::new(),
        body: Bytes::new(),
    })
}

#[tokio::test]
async fn a_plan_used_up_with_a_refused_key_says_the_key_is_refused() {
    let h = plan_then_key(|| plan_limit_429(USED_UP), false).await;
    h.backend.set_key("openai", UserCredential::Refused);
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 429);
    let v: Value = resp.json().await.unwrap();
    let message = v["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("no longer accepts your OpenAI API key"),
        "{message}"
    );
    assert!(!message.contains("is connected"), "{message}");

    // The same once the plan is known to be used up.
    let resp = h.post_openai(&openai_body()).await;
    let v: Value = resp.json().await.unwrap();
    let message = v["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("no longer accepts your OpenAI API key"),
        "{message}"
    );
}

#[tokio::test]
async fn a_plan_openai_refuses_goes_on_on_the_users_key() {
    let h = plan_then_key(
        || {
            Response::builder()
                .status(403)
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"error":{"code":"subscription_sharing_user_not_eligible","message":"no"}}"#,
                ))
                .unwrap()
        },
        true,
    )
    .await;
    let resp = h.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("response.completed"));
    assert_eq!(
        *h.backend.refused.lock().unwrap(),
        vec![("openai".to_owned(), vec![7; 12])],
        "the plan is marked"
    );
    assert!(h.backend.used_up.lock().unwrap().is_empty(), "not used up");
    let seen = h.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(bearer(&seen[1]), format!("Bearer {OPENAI_KEY}"));
    let calls = h.recorded().await;
    assert_eq!(
        calls.iter().map(|c| (c.paid_by, c.status)).collect::<Vec<_>>(),
        vec![(PaidBy::Plan, 403), (PaidBy::UserKey, 200)]
    );
}

/// A plan's stream that opens with a preamble of `preamble` bytes of
/// instructions, then `event`.
fn plan_stream_with(preamble: usize, event: &str) -> Response {
    let instructions = "x".repeat(preamble);
    let text = format!(
        "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"instructions\":\"{instructions}\",\"usage\":null}}}}\n\n\
         event: response.in_progress\ndata: {{\"type\":\"response.in_progress\",\"response\":{{\"instructions\":\"{instructions}\",\"usage\":null}}}}\n\n\
         {event}"
    );
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(text))
        .unwrap()
}

#[tokio::test]
async fn a_plan_used_up_as_an_error_event_goes_on_on_the_users_key() {
    let h = plan_then_key(
        || {
            plan_stream_with(
                10,
                "event: error\ndata: {\"type\":\"error\",\"code\":\"usage_limit_reached\",\"message\":\"limit\",\"param\":null}\n\n",
            )
        },
        true,
    )
    .await;
    goes_on_on_the_key(h, 200).await;
}

#[tokio::test]
async fn a_long_preamble_does_not_hide_the_plans_end() {
    // Two echoes of 200 KiB of instructions, past the 64 KiB a hold may
    // read beyond the preamble.
    let h = plan_then_key(
        || {
            plan_stream_with(
                200 << 10,
                "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\
                 \"usage\":null,\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"limit\"}}}\n\n",
            )
        },
        true,
    )
    .await;
    goes_on_on_the_key(h, 200).await;
}

#[tokio::test]
async fn a_stream_cut_while_held_reaches_the_client_cut() {
    // The plan's stream sends its preamble, then nothing.
    let (upstream, seen) = fake_provider(Arc::new(|_: &Seen| {
        let preamble = futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(
            b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"usage\":null}}\n\n",
        ))]);
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(preamble.chain(futures_util::stream::pending())))
            .unwrap()
    }))
    .await;
    let mut config = Config::for_tests();
    config.openai.base_url = format!("http://{upstream}/v1").parse().unwrap();
    let signer = config.token_signer().unwrap();
    let backend = Arc::new(MemBackend::new(OPENAI_MODEL, None));
    backend.set_credential("openai", user_key(PLAN_TOKEN, PaidBy::Plan));
    backend.set_key("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    let in_flight = InFlight::new();
    let state = ModelProxyState {
        config: Arc::new(config),
        signer: signer.clone(),
        backend: backend.clone(),
        in_flight: in_flight.clone(),
        prices: Arc::new(PriceTable::builtin()),
        http: client(),
        calls_per_thread: 4,
    };
    let limits = Limits {
        idle: Duration::from_millis(300),
        ..Limits::default()
    };
    let h = Harness {
        proxy: serve(router_with(state, limits)).await,
        backend,
        seen,
        signer,
        in_flight,
    };
    // Cut before the answer's head went out or after: never a whole body.
    let sent = client()
        .post(format!("http://{}{OPENAI_PATH}", h.proxy))
        .bearer_auth(h.token())
        .header("content-type", "application/json")
        .body(openai_body())
        .send()
        .await;
    let cut = match sent {
        Err(_) => true,
        Ok(resp) => resp.text().await.is_err(),
    };
    assert!(cut, "the answer is cut short, not ended");
    assert_eq!(h.seen().len(), 1, "not made again");
    assert!(h.backend.used_up.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_used_up_plan_is_not_made_again_on_the_key_once_the_client_has_gone() {
    let (upstream, seen) = fake_provider(Arc::new(openai_sse)).await;
    let mut config = Config::for_tests();
    config.openai.base_url = format!("http://{upstream}/v1").parse().unwrap();
    let backend = Arc::new(MemBackend::new(OPENAI_MODEL, None));
    backend.set_key("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    let state = ModelProxyState {
        signer: config.token_signer().unwrap(),
        config: Arc::new(config),
        backend: backend.clone(),
        in_flight: InFlight::new(),
        prices: Arc::new(PriceTable::builtin()),
        http: client(),
        calls_per_thread: 4,
    };
    let client = super::Client::default();
    drop(client.waiting());
    let UserCredential::Usable(credential) = user_key(PLAN_TOKEN, PaidBy::Plan) else {
        unreachable!()
    };
    let resets_at = Utc::now() + chrono::Duration::hours(1);
    let off = super::OffPlan {
        meter: super::Meter::done(),
        call: super::Call {
            idle: Duration::from_secs(10),
            thread_id: backend.grant.thread_id,
            user_id: backend.grant.user_id,
            rewritten: false,
            wire: super::Wire::OpenAi,
            state,
            credential,
            client,
        },
        why: super::OffPlanWhy::UsedUp(resets_at),
    };
    let on_key = super::OnKey {
        body: Bytes::from(openai_body()),
        rewritten: false,
        max_tokens: None,
    };
    let answer = super::on_the_key(off, Some(on_key)).await;
    assert_eq!(answer.unwrap_err().status(), 429);
    assert!(seen.lock().unwrap().is_empty(), "the key's call was not made");
    assert_eq!(
        backend.used_up.lock().unwrap().len(),
        1,
        "the plan is still marked"
    );
}

/// OpenAI as it answers a call that replays reasoning from another account.
fn refuses_foreign_reasoning(s: &Seen, as_event: bool) -> Response {
    if !String::from_utf8_lossy(&s.body).contains("\"encrypted_content\":\"") {
        return openai_sse(s);
    }
    let error = r#"{"message":"The encrypted content gAAA...2A== could not be verified. Reason: Encrypted content organization_id did not match the target organization.","type":"invalid_request_error","param":null,"code":"invalid_encrypted_content"}"#;
    if as_event {
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(format!(
                "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"usage\":null}}}}\n\n\
                 event: error\ndata: {{\"type\":\"error\",\"error\":{error},\"status\":400}}\n\n"
            )))
            .unwrap();
    }
    Response::builder()
        .status(400)
        .header("content-type", "application/json")
        .body(Body::from(format!(r#"{{"error":{error}}}"#)))
        .unwrap()
}

fn body_with_reasoning() -> String {
    format!(
        r#"{{"model":"{OPENAI_MODEL}","stream":true,"store":false,"include":["reasoning.encrypted_content"],"input":[
        {{"role":"user","content":"hi"}},
        {{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"gAAA-dummy-made-on-the-plan"}},
        {{"type":"function_call","id":"fc_1","call_id":"call_1","name":"ls","arguments":"{{}}"}},
        {{"type":"function_call_output","call_id":"call_1","output":"a b"}},
        {{"role":"user","content":"and now?"}}]}}"#
    )
}

/// The call was sent twice, the second time without the reasoning, and is
/// metered once.
async fn sent_again_without_reasoning(h: Harness) {
    let resp = h.post_openai(&body_with_reasoning()).await;
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("response.completed"), "{text}");
    assert!(
        !text.contains("encrypted content"),
        "nothing of the refusal reached the sandbox: {text}"
    );

    let seen = h.seen();
    assert_eq!(seen.len(), 2);
    let again: Value = serde_json::from_slice(&seen[1].body).unwrap();
    let input = again["input"].as_array().unwrap();
    assert_eq!(input.len(), 4);
    assert!(input.iter().all(|i| i["type"] != "reasoning"));
    assert!(input[1].get("id").is_none());
    assert_eq!(bearer(&seen[0]), bearer(&seen[1]), "on the same credential");

    let calls = h.recorded().await;
    assert_eq!(calls.len(), 1, "metered once");
    assert_eq!((calls[0].paid_by, calls[0].status), (PaidBy::UserKey, 200));
    assert_eq!(calls[0].usage.output_tokens, 50);
}

#[tokio::test]
async fn reasoning_openai_refuses_is_left_out_and_the_call_sent_again() {
    let h = openai_harness(|s| refuses_foreign_reasoning(s, false), None).await;
    h.backend
        .set_credential("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    sent_again_without_reasoning(h).await;
}

#[tokio::test]
async fn reasoning_refused_in_the_stream_is_left_out_and_the_call_sent_again() {
    let h = openai_harness(|s| refuses_foreign_reasoning(s, true), None).await;
    h.backend
        .set_credential("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    sent_again_without_reasoning(h).await;
}

#[tokio::test]
async fn a_plans_reasoning_refused_on_the_key_is_left_out_there() {
    // The plan is used up; its reasoning does not open under the key.
    let h = openai_harness(
        |s| {
            if bearer(s) == format!("Bearer {PLAN_TOKEN}") {
                plan_limit_429(USED_UP)
            } else {
                refuses_foreign_reasoning(s, false)
            }
        },
        None,
    )
    .await;
    h.backend
        .set_credential("openai", user_key(PLAN_TOKEN, PaidBy::Plan));
    h.backend.set_key("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    let resp = h.post_openai(&body_with_reasoning()).await;
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("response.completed"));
    let seen = h.seen();
    assert_eq!(
        seen.iter().map(|s| bearer(s).to_owned()).collect::<Vec<_>>(),
        vec![
            format!("Bearer {PLAN_TOKEN}"),
            format!("Bearer {OPENAI_KEY}"),
            format!("Bearer {OPENAI_KEY}")
        ]
    );
    assert!(!String::from_utf8_lossy(&seen[2].body).contains("gAAA-dummy"));
    let calls = h.recorded().await;
    assert_eq!(
        calls.iter().map(|c| (c.paid_by, c.status)).collect::<Vec<_>>(),
        vec![(PaidBy::Plan, 429), (PaidBy::UserKey, 200)]
    );
}

#[tokio::test]
async fn other_bad_requests_and_calls_with_no_reasoning_are_not_sent_again() {
    let h = openai_harness(|s| refuses_foreign_reasoning(s, false), None).await;
    h.backend
        .set_credential("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    // OpenAI refuses it, but there is nothing to take out.
    let h2 = openai_harness(
        |_| {
            Response::builder()
                .status(400)
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"error":{"message":"The encrypted content gAAA could not be verified.","type":"invalid_request_error","code":"invalid_encrypted_content"}}"#,
                ))
                .unwrap()
        },
        None,
    )
    .await;
    h2.backend
        .set_credential("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    let resp = h2.post_openai(&openai_body()).await;
    assert_eq!(resp.status(), 400);
    assert!(resp.text().await.unwrap().contains("invalid_encrypted_content"));
    assert_eq!(h2.seen().len(), 1);

    // Another 400 passes through as it came, sent once.
    let h3 = openai_harness(
        |_| {
            Response::builder()
                .status(400)
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"error":{"message":"Invalid value.","code":"invalid_value"}}"#,
                ))
                .unwrap()
        },
        None,
    )
    .await;
    h3.backend
        .set_credential("openai", user_key(OPENAI_KEY, PaidBy::UserKey));
    let resp = h3.post_openai(&body_with_reasoning()).await;
    assert_eq!(resp.status(), 400);
    assert_eq!(
        resp.text().await.unwrap(),
        r#"{"error":{"message":"Invalid value.","code":"invalid_value"}}"#
    );
    assert_eq!(h3.seen().len(), 1);
    drop(h);
}
