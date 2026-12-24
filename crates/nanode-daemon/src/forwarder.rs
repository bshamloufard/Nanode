//! The model forwarder on `127.0.0.1` (daemon-protocol.md, Forwarder). Pi
//! calls it with the dummy key; it calls the control plane's model proxy
//! with the proxy token, streaming the answer back unchanged.
//!
//! - only `POST /v1/messages` (Anthropic, to the proxy's
//!   `/v1/proxy/anthropic/v1/messages`), `POST /v1/messages/count_tokens`
//!   (Claude Code counts tokens before some calls; to
//!   `/v1/proxy/anthropic/v1/messages/count_tokens`) and `POST
//!   /v1/responses` (OpenAI, to `/v1/proxy/openai/v1/responses`), each with
//!   its query string (`?beta=true`) passed on; every other path or method
//!   is 404;
//! - a request with an `Origin` header is refused with 403;
//! - the proxy token replaces whatever key the caller sent (`x-api-key`
//!   from Pi, `Authorization: Bearer` from Claude Code), and
//!   `x-nanode-turn` names the open turn;
//! - a call that arrives while a turn is about to open (the core handed Pi
//!   a prompt and has not yet read Pi's `agent_start`) waits up to two
//!   seconds for it, so the turn's first call is tagged too;
//! - on a 401 it waits up to 60 seconds for a fresh proxy token and retries
//!   once, passing the 401 on only if that fails too.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::serve::{ListenerExt, TapIo};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use nanode_proto::Secret;
use tokio::net::TcpStream;
use tokio::sync::watch;
use url::Url;
use uuid::Uuid;

/// What the forwarder needs to know, kept current by the daemon.
#[derive(Clone, Debug, Default)]
pub struct Target {
    pub control_url: Option<Url>,
    pub proxy_token: Option<Secret>,
    pub turn_id: Option<Uuid>,
    /// A turn is about to open: the core handed Pi a prompt (or Pi answered
    /// it `started`) and has not yet read the `agent_start` that opens the
    /// turn. Pi sends its first model call right after `agent_start`, so
    /// that call can arrive here before the core has read it.
    pub turn_expected: bool,
}

/// The header that names the open turn.
pub const TURN_HEADER: &str = "x-nanode-turn";

/// How long a 401 waits for a fresh proxy token.
const TOKEN_WAIT: Duration = Duration::from_secs(60);

/// How long a call that arrives while a turn is expected waits for it to
/// open. Pi has written `agent_start` before it sends the call, so the wait
/// is only the core's lag in reading Pi's output: milliseconds, unless the
/// core is busy (it does not read Pi while its outbox is full). The bound
/// caps the delay a turn that never opens adds to a call; a call still
/// waiting then goes out without a turn.
const TURN_WAIT: Duration = Duration::from_secs(2);

/// The largest request body accepted (a long conversation is resent whole).
const BODY_LIMIT: usize = 256 * 1024 * 1024;

#[derive(Clone)]
struct Shared {
    target: watch::Receiver<Target>,
    client: reqwest::Client,
    token_wait: Duration,
    turn_wait: Duration,
}

/// Starts the forwarder on `127.0.0.1` at a port the OS picks, other than
/// those in `avoid`: the ports the firewall closes to the agent, whose
/// harness must reach the forwarder.
pub async fn start(target: watch::Receiver<Target>, avoid: &[u16]) -> std::io::Result<SocketAddr> {
    start_with(target, TOKEN_WAIT, TURN_WAIT, avoid).await
}

async fn start_with(
    target: watch::Receiver<Target>,
    token_wait: Duration,
    turn_wait: Duration,
    avoid: &[u16],
) -> std::io::Result<SocketAddr> {
    let client = reqwest::Client::builder()
        // The control plane is dialled directly, like the WebSocket.
        .no_proxy()
        .connect_timeout(Duration::from_secs(20))
        .build()
        .map_err(std::io::Error::other)?;
    let shared = Shared {
        target,
        client,
        token_wait,
        turn_wait,
    };
    let app = Router::new()
        .route("/v1/messages", post(messages).fallback(not_found))
        .route(
            "/v1/messages/count_tokens",
            post(count_tokens).fallback(not_found),
        )
        .route("/v1/responses", post(responses).fallback(not_found))
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(shared);
    let listener = bind_loopback(avoid).await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        if let Err(e) = axum::serve(without_nagle(listener), app).await {
            tracing::error!(error = %e, "the forwarder stopped");
        }
    });
    tracing::info!(%addr, "forwarder listening");
    Ok(addr)
}

/// A loopback listener on a port the OS picks, not one of `avoid`. The
/// refused listeners stay open until one is found, so the OS does not hand
/// the same port back.
pub(crate) async fn bind_loopback(avoid: &[u16]) -> std::io::Result<tokio::net::TcpListener> {
    let mut refused = Vec::new();
    loop {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        if !avoid.contains(&listener.local_addr()?.port()) {
            return Ok(listener);
        }
        if refused.len() >= avoid.len() {
            return Err(std::io::Error::other("no loopback port outside the closed ones"));
        }
        refused.push(listener);
    }
}

/// `listener` with Nagle's algorithm off on each connection it takes: a
/// streamed answer is many small writes, and Nagle holds each back until
/// the one before it is acknowledged.
pub(crate) fn without_nagle(
    listener: tokio::net::TcpListener,
) -> TapIo<tokio::net::TcpListener, impl FnMut(&mut TcpStream) + Send + 'static> {
    listener.tap_io(|stream| {
        if let Err(error) = stream.set_nodelay(true) {
            tracing::debug!(%error, "could not set TCP_NODELAY");
        }
    })
}

async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

/// The model proxy's Anthropic route.
const ANTHROPIC_PROXY_PATH: &str = "/v1/proxy/anthropic/v1/messages";
/// The model proxy's Anthropic token-counting route.
const ANTHROPIC_COUNT_PATH: &str = "/v1/proxy/anthropic/v1/messages/count_tokens";
/// The model proxy's OpenAI route.
const OPENAI_PROXY_PATH: &str = "/v1/proxy/openai/v1/responses";

async fn messages(
    State(s): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    debug_assert_eq!(method, Method::POST);
    relay(&s, ANTHROPIC_PROXY_PATH, &uri, &headers, body).await
}

async fn count_tokens(
    State(s): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    debug_assert_eq!(method, Method::POST);
    relay(&s, ANTHROPIC_COUNT_PATH, &uri, &headers, body).await
}

async fn responses(
    State(s): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    debug_assert_eq!(method, Method::POST);
    relay(&s, OPENAI_PROXY_PATH, &uri, &headers, body).await
}

/// One call to the model proxy at `proxy_path`, retried once after a 401
/// with a fresh proxy token.
async fn relay(s: &Shared, proxy_path: &str, uri: &Uri, headers: &HeaderMap, body: Bytes) -> Response {
    if headers.contains_key(header::ORIGIN) {
        return (
            StatusCode::FORBIDDEN,
            "requests with an Origin header are refused",
        )
            .into_response();
    }
    let token = s.target.borrow().proxy_token.clone();
    let first = match forward(s, proxy_path, uri, headers, body.clone()).await {
        Ok(response) => response,
        Err(response) => return response,
    };
    if first.status() != reqwest::StatusCode::UNAUTHORIZED {
        return pass_back(first);
    }
    tracing::info!("the model proxy answered 401; waiting for a fresh proxy token");
    let mut target = s.target.clone();
    let fresh = tokio::time::timeout(
        s.token_wait,
        target.wait_for(|t| t.proxy_token.is_some() && t.proxy_token != token),
    )
    .await
    .is_ok_and(|r| r.is_ok());
    if !fresh {
        return pass_back(first);
    }
    match forward(s, proxy_path, uri, headers, body).await {
        Ok(response) => pass_back(response),
        Err(response) => response,
    }
}

/// Sends the request to the model proxy.
async fn forward(
    s: &Shared,
    proxy_path: &str,
    uri: &Uri,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<reqwest::Response, Response> {
    let target = settled_target(s).await;
    let (Some(base), Some(token)) = (target.control_url, target.proxy_token) else {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "the daemon is not connected yet").into_response());
    };
    let mut url = base;
    let path = format!("{}{proxy_path}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(uri.query());

    let mut out = reqwest::header::HeaderMap::new();
    for (name, value) in headers {
        if !drops_request_header(name) {
            out.append(name.clone(), value.clone());
        }
    }
    let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "bad proxy token").into_response())?;
    auth.set_sensitive(true);
    out.insert(header::AUTHORIZATION, auth);
    if let Some(turn) = target.turn_id
        && let Ok(value) = HeaderValue::from_str(&turn.to_string())
    {
        out.insert(HeaderName::from_static(TURN_HEADER), value);
    }
    s.client
        .post(url)
        .headers(out)
        .body(body)
        .send()
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "the model proxy could not be reached");
            (StatusCode::BAD_GATEWAY, "the model proxy could not be reached").into_response()
        })
}

/// The target to forward with. While a turn is expected and none is open,
/// waits (up to `turn_wait`) until one opens or none is expected any more.
/// A call that arrives with no turn expected, or with one open, never waits.
async fn settled_target(s: &Shared) -> Target {
    let opening = |t: &Target| t.turn_id.is_none() && t.turn_expected;
    let mut target = s.target.clone();
    let waits = opening(&target.borrow_and_update());
    if waits {
        let waited = tokio::time::timeout(s.turn_wait, target.wait_for(|t| !opening(t))).await;
        if waited.is_err() {
            tracing::warn!(
                wait_ms = s.turn_wait.as_millis() as u64,
                "a turn was expected but did not open; the model call goes out without one"
            );
        }
    }
    target.borrow().clone()
}

/// Headers never sent on: the caller's key (the dummy), hop-by-hop headers
/// and those the client sets itself.
fn drops_request_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "x-api-key"
            | "authorization"
            | "host"
            | "content-length"
            | "connection"
            | "keep-alive"
            | "transfer-encoding"
            | "te"
            | "upgrade"
            | "proxy-authorization"
            | TURN_HEADER
    )
}

/// The proxy's answer as the forwarder's, body streamed.
fn pass_back(response: reqwest::Response) -> Response {
    let mut builder = Response::builder().status(response.status().as_u16());
    for (name, value) in response.headers() {
        if !matches!(
            name.as_str(),
            "connection" | "keep-alive" | "transfer-encoding" | "content-length"
        ) {
            builder = builder.header(name, value);
        }
    }
    builder
        .body(Body::from_stream(response.bytes_stream()))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use axum::routing::any;

    /// The forwarder never listens on a port closed to the agent (H2): the
    /// ports the OS offers first are all avoided, so it must take another.
    #[tokio::test]
    async fn the_forwarder_avoids_the_closed_ports() {
        let mut held = Vec::new();
        let mut avoid = Vec::new();
        for _ in 0..5 {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
            avoid.push(l.local_addr().expect("addr").port());
            held.push(l);
        }
        // Freed, so the OS may offer them again.
        drop(held);
        for _ in 0..20 {
            let l = bind_loopback(&avoid).await.expect("bind");
            assert!(!avoid.contains(&l.local_addr().expect("addr").port()));
        }
        assert!(bind_loopback(&[]).await.is_ok());
    }

    #[derive(Default)]
    struct Seen {
        requests: Vec<(String, HeaderMap)>,
    }

    /// A model proxy that answers 401 to `bad` tokens and an SSE body
    /// otherwise.
    async fn proxy(seen: Arc<Mutex<Seen>>) -> Url {
        let app = Router::new().route(
            "/{*path}",
            any(move |uri: Uri, headers: HeaderMap| {
                let seen = seen.clone();
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    seen.lock().unwrap().requests.push((uri.to_string(), headers));
                    if auth.ends_with("bad") {
                        return (StatusCode::UNAUTHORIZED, "no").into_response();
                    }
                    (
                        [("content-type", "text/event-stream")],
                        "event: ping\ndata: {}\n\n",
                    )
                        .into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        Url::parse(&format!("http://{addr}/base")).unwrap()
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn adds_the_proxy_token_and_turn_and_refuses_other_paths_and_origins() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let base = proxy(seen.clone()).await;
        let turn = Uuid::new_v4();
        let (_tx, rx) = watch::channel(Target {
            control_url: Some(base),
            proxy_token: Some(Secret::new("nanode-dummy-proxy-good")),
            turn_id: Some(turn),
            turn_expected: false,
        });
        let addr = start(rx, &[]).await.unwrap();
        let c = client();
        let res = c
            .post(format!("http://{addr}/v1/messages?beta=true"))
            .header("x-api-key", "nanode-dummy-key")
            .header("authorization", "Bearer nanode-dummy-key")
            .header("anthropic-version", "2023-06-01")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.text().await.unwrap(), "event: ping\ndata: {}\n\n");
        {
            let seen = seen.lock().unwrap();
            let (uri, headers) = &seen.requests[0];
            assert_eq!(uri, "/base/v1/proxy/anthropic/v1/messages?beta=true");
            assert_eq!(headers["authorization"], "Bearer nanode-dummy-proxy-good");
            assert!(
                headers.get("x-api-key").is_none(),
                "the dummy key is not forwarded"
            );
            assert_eq!(headers[TURN_HEADER], turn.to_string().as_str());
            assert_eq!(headers["anthropic-version"], "2023-06-01");
        }
        for (method, path) in [("GET", "/v1/messages"), ("POST", "/v1/complete"), ("POST", "/")] {
            let res = c
                .request(method.parse().unwrap(), format!("http://{addr}{path}"))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 404, "{method} {path}");
        }
        let res = c
            .post(format!("http://{addr}/v1/messages"))
            .header("origin", "http://evil.example")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403);
        assert_eq!(seen.lock().unwrap().requests.len(), 1);

        // Claude Code's token count, with its bearer dummy, to its own route.
        let res = c
            .post(format!("http://{addr}/v1/messages/count_tokens?beta=true"))
            .header("authorization", "Bearer nanode-dummy-key")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        {
            let mut seen = seen.lock().unwrap();
            let (uri, headers) = seen.requests.remove(1);
            assert_eq!(uri, "/base/v1/proxy/anthropic/v1/messages/count_tokens?beta=true");
            assert_eq!(headers["authorization"], "Bearer nanode-dummy-proxy-good");
            assert_eq!(headers[TURN_HEADER], turn.to_string().as_str());
        }
        let res = c
            .post(format!("http://{addr}/v1/messages/count_tokens"))
            .header("origin", "http://evil.example")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403);
        assert_eq!(
            c.get(format!("http://{addr}/v1/messages/count_tokens"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );

        // OpenAI's Responses go to the proxy's OpenAI route, the same way.
        let res = c
            .post(format!("http://{addr}/v1/responses"))
            .header("authorization", "Bearer nanode-dummy-key")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        {
            let seen = seen.lock().unwrap();
            let (uri, headers) = &seen.requests[1];
            assert_eq!(uri, "/base/v1/proxy/openai/v1/responses");
            assert_eq!(headers["authorization"], "Bearer nanode-dummy-proxy-good");
            assert_eq!(headers[TURN_HEADER], turn.to_string().as_str());
        }
        let res = c
            .post(format!("http://{addr}/v1/responses"))
            .header("origin", "http://evil.example")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 403);
        assert_eq!(
            c.get(format!("http://{addr}/v1/responses"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }

    #[tokio::test]
    async fn a_401_waits_for_a_fresh_token_and_retries_once() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let base = proxy(seen.clone()).await;
        let (tx, rx) = watch::channel(Target {
            control_url: Some(base),
            proxy_token: Some(Secret::new("nanode-dummy-proxy-bad")),
            turn_id: None,
            turn_expected: false,
        });
        let addr = start_with(rx, Duration::from_secs(5), TURN_WAIT, &[])
            .await
            .unwrap();
        let c = client();
        let call = tokio::spawn({
            let c = c.clone();
            async move {
                c.post(format!("http://{addr}/v1/messages"))
                    .body("{}")
                    .send()
                    .await
                    .unwrap()
                    .status()
            }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        tx.send_modify(|t| t.proxy_token = Some(Secret::new("nanode-dummy-proxy-good")));
        assert_eq!(call.await.unwrap(), 200);
        assert_eq!(seen.lock().unwrap().requests.len(), 2);
        assert!(seen.lock().unwrap().requests[1].1.get(TURN_HEADER).is_none());

        // No fresh token: the 401 is passed on after the wait.
        tx.send_modify(|t| t.proxy_token = Some(Secret::new("nanode-dummy-proxy-bad")));
        let addr = start_with(tx.subscribe(), Duration::from_millis(200), TURN_WAIT, &[])
            .await
            .unwrap();
        let res = c
            .post(format!("http://{addr}/v1/messages"))
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 401);
    }

    /// Sends one call through the forwarder at `addr`; returns its status
    /// and how long it took.
    async fn timed_call(c: &reqwest::Client, addr: SocketAddr) -> (u16, Duration) {
        let started = std::time::Instant::now();
        let status = c
            .post(format!("http://{addr}/v1/messages"))
            .body("{}")
            .send()
            .await
            .unwrap()
            .status()
            .as_u16();
        (status, started.elapsed())
    }

    fn turn_of(seen: &Mutex<Seen>, i: usize) -> Option<String> {
        let seen = seen.lock().unwrap();
        seen.requests[i]
            .1
            .get(TURN_HEADER)
            .map(|v| v.to_str().unwrap().to_owned())
    }

    #[tokio::test]
    async fn a_call_waits_for_an_expected_turn_and_no_other_call_waits() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let base = proxy(seen.clone()).await;
        let (tx, rx) = watch::channel(Target {
            control_url: Some(base),
            proxy_token: Some(Secret::new("nanode-dummy-proxy-good")),
            turn_id: None,
            turn_expected: true,
        });
        let addr = start_with(rx, TOKEN_WAIT, Duration::from_secs(10), &[])
            .await
            .unwrap();
        let c = client();

        // A prompt was handed over and `agent_start` not read yet: the call
        // is held until the turn opens, then carries it.
        let call = tokio::spawn({
            let c = c.clone();
            async move { timed_call(&c, addr).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            seen.lock().unwrap().requests.is_empty(),
            "held until the turn opens"
        );
        let turn = Uuid::new_v4();
        tx.send_modify(|t| {
            t.turn_id = Some(turn);
            t.turn_expected = false;
        });
        let (status, _) = call.await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(turn_of(&seen, 0), Some(turn.to_string()));

        // No turn open and none expected: out at once, without a turn.
        tx.send_modify(|t| t.turn_id = None);
        let (status, took) = timed_call(&c, addr).await;
        assert_eq!(status, 200);
        assert!(took < Duration::from_secs(2), "not delayed: {took:?}");
        assert_eq!(turn_of(&seen, 1), None);

        // A turn open and another expected (a follow-up handed over):
        // tagged with the open turn, at once.
        tx.send_modify(|t| {
            t.turn_id = Some(turn);
            t.turn_expected = true;
        });
        let (status, took) = timed_call(&c, addr).await;
        assert_eq!(status, 200);
        assert!(took < Duration::from_secs(2), "not delayed: {took:?}");
        assert_eq!(turn_of(&seen, 2), Some(turn.to_string()));

        // The prompt was handled without a turn: the held call goes out
        // as soon as the expectation is withdrawn, without a turn.
        tx.send_modify(|t| t.turn_id = None);
        let call = tokio::spawn({
            let c = c.clone();
            async move { timed_call(&c, addr).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(seen.lock().unwrap().requests.len(), 3, "held");
        tx.send_modify(|t| t.turn_expected = false);
        let (status, took) = call.await.unwrap();
        assert_eq!(status, 200);
        assert!(took < Duration::from_secs(5), "released when withdrawn: {took:?}");
        assert_eq!(turn_of(&seen, 3), None);
    }

    #[tokio::test]
    async fn an_expected_turn_that_never_opens_holds_a_call_only_for_the_bound() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let base = proxy(seen.clone()).await;
        let (_tx, rx) = watch::channel(Target {
            control_url: Some(base),
            proxy_token: Some(Secret::new("nanode-dummy-proxy-good")),
            turn_id: None,
            turn_expected: true,
        });
        let bound = Duration::from_millis(500);
        let addr = start_with(rx, TOKEN_WAIT, bound, &[]).await.unwrap();
        let (status, took) = timed_call(&client(), addr).await;
        assert_eq!(status, 200);
        assert!(took >= bound, "held for the bound: {took:?}");
        assert!(took < bound * 6, "released after the bound: {took:?}");
        assert_eq!(turn_of(&seen, 0), None);
    }
}
