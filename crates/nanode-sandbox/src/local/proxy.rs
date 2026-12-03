//! The local provider's `expose_port`: a small reverse proxy on a loopback
//! port of its own, forwarding HTTP and WebSocket to one port of the
//! machine for requests that carry a random token as the first segment of
//! their path (`http://127.0.0.1:<proxy port>/<token>/…`).
//!
//! What a request can reach: only `127.0.0.1:<port>`, the port given to
//! `expose_port`. The upstream address is fixed when the exposure is made;
//! a request's own host, absolute URI or headers never choose it. The
//! token is checked before anything is sent upstream, and a request
//! without it is answered 404 by the proxy itself. Each exposure listens on
//! its own port, so two live views are two browser origins. Cookies,
//! credentials and the referrer (which carries the token) are not passed
//! upstream, and the upstream cannot set cookies through the proxy.
//!
//! An exposure stops at its expiry or when revoked: the listener closes,
//! open connections and WebSocket bridges are cut, and any request still
//! arriving on a connection is answered 404. Exposures live in memory and
//! are shared by clones of one provider value only; a separate provider
//! value over the same root does not see them.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use http_body_util::{BodyExt, Empty, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode, Uri};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// How long the proxy waits for a request's headers, and for the machine's
/// port to accept a connection.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

type Body = BoxBody<Bytes, hyper::Error>;

/// The exposures of one provider value, by handle.
#[derive(Debug, Clone, Default)]
pub(super) struct Proxies {
    inner: Arc<Mutex<HashMap<String, Exposure>>>,
}

#[derive(Debug)]
struct Exposure {
    sandbox_id: String,
    stop: watch::Sender<bool>,
}

/// What `expose_port` hands back.
pub(super) struct Exposed {
    pub url: String,
    pub handle: String,
    pub expires_at: DateTime<Utc>,
}

/// One exposure's settings, shared by its connections.
struct Route {
    token: String,
    port: u16,
    expires_at: DateTime<Utc>,
    stop: watch::Receiver<bool>,
}

impl Route {
    fn open(&self) -> bool {
        !*self.stop.borrow() && Utc::now() < self.expires_at
    }
}

impl Proxies {
    /// Starts a proxy to `127.0.0.1:port` for `ttl`.
    pub(super) async fn expose(
        &self,
        sandbox_id: &str,
        port: u16,
        ttl: Duration,
    ) -> std::io::Result<Exposed> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let handle = uuid::Uuid::new_v4().simple().to_string();
        let expires_at = Utc::now()
            .checked_add_signed(chrono::Duration::from_std(ttl).unwrap_or(chrono::Duration::MAX))
            .unwrap_or(DateTime::<Utc>::MAX_UTC);
        let (stop, stop_rx) = watch::channel(false);
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).insert(
            handle.clone(),
            Exposure {
                sandbox_id: sandbox_id.to_owned(),
                stop,
            },
        );
        let route = Arc::new(Route {
            token: token.clone(),
            port,
            expires_at,
            stop: stop_rx,
        });
        let deadline = tokio::time::Instant::now() + ttl.min(Duration::from_secs(100 * 365 * 24 * 3600));
        tokio::spawn(accept_loop(
            listener,
            route,
            self.clone(),
            handle.clone(),
            deadline,
        ));
        tracing::info!(machine = %sandbox_id, port, proxy_port = addr.port(), "port exposed");
        Ok(Exposed {
            url: format!("http://{addr}/{token}/"),
            handle,
            expires_at,
        })
    }

    /// Stops one exposure. Unknown handles, or another machine's, are
    /// ignored, so it is idempotent.
    pub(super) fn revoke(&self, sandbox_id: &str, handle: &str) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(handle).is_some_and(|e| e.sandbox_id == sandbox_id)
            && let Some(exposure) = map.remove(handle)
        {
            let _ = exposure.stop.send(true);
            tracing::info!(machine = %sandbox_id, "port exposure revoked");
        }
    }

    /// Stops every exposure of a machine.
    pub(super) fn revoke_machine(&self, sandbox_id: &str) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, e| {
            if e.sandbox_id == sandbox_id {
                let _ = e.stop.send(true);
                false
            } else {
                true
            }
        });
    }

    /// How many exposures are open (for tests).
    #[cfg(test)]
    pub(super) fn open_count(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    fn forget(&self, handle: &str) {
        if let Some(e) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(handle)
        {
            let _ = e.stop.send(true);
        }
    }
}

async fn accept_loop(
    listener: TcpListener,
    route: Arc<Route>,
    proxies: Proxies,
    handle: String,
    deadline: tokio::time::Instant,
) {
    let mut stop = route.stop.clone();
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            _ = stopped(&mut stop) => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    tokio::spawn(serve(stream, route.clone()));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "proxy accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
        }
    }
    drop(listener);
    // At expiry, also cut what is open.
    proxies.forget(&handle);
}

async fn serve(stream: TcpStream, route: Arc<Route>) {
    let mut stop = route.stop.clone();
    if *stop.borrow() {
        return;
    }
    let service_route = route.clone();
    let service = hyper::service::service_fn(move |req| {
        let route = service_route.clone();
        async move { Ok::<_, Infallible>(handle(route, req).await) }
    });
    let conn = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    tokio::select! {
        _ = conn => {}
        _ = stopped(&mut stop) => {}
    }
}

/// Resolves once the exposure is stopped (or its sender is gone).
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

fn not_found() -> Response<Body> {
    plain(StatusCode::NOT_FOUND, "not found")
}

fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut resp = Response::new(
        http_body_util::Full::new(Bytes::from_static(text.as_bytes()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// Equal without an early exit, so the comparison's time says nothing
/// about how much of a guess was right.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The upstream path for a request path, or `None` when the token is not
/// its first segment.
fn strip_token<'a>(path: &'a str, token: &str) -> Option<&'a str> {
    let rest = path.strip_prefix('/')?;
    let (first, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    same(first.as_bytes(), token.as_bytes()).then_some(tail)
}

const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Headers never passed upstream: credentials and the referrer, which
/// carries the token.
const REQUEST_DROP: [HeaderName; 5] = [
    header::COOKIE,
    header::AUTHORIZATION,
    header::PROXY_AUTHORIZATION,
    header::REFERER,
    header::FORWARDED,
];

fn wants_upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(header::UPGRADE)
        && headers
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
}

/// Removes hop-by-hop headers, and the ones the `Connection` header names.
/// With `keep_upgrade`, `Connection: upgrade` and `Upgrade` stay.
fn strip_hop_by_hop(headers: &mut HeaderMap, keep_upgrade: bool) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|t| HeaderName::from_bytes(t.trim().as_bytes()).ok())
        .collect();
    let upgrade = headers.get(header::UPGRADE).cloned();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
    if keep_upgrade && let Some(upgrade) = upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, upgrade);
    }
}

async fn handle(route: Arc<Route>, mut req: Request<Incoming>) -> Response<Body> {
    // Nothing goes upstream before these checks pass.
    if !route.open() || req.method() == Method::CONNECT {
        return not_found();
    }
    let Some(tail) = strip_token(req.uri().path(), &route.token) else {
        return not_found();
    };
    let path_and_query = match req.uri().query() {
        Some(q) => format!("{tail}?{q}"),
        None => tail.to_owned(),
    };
    let Ok(uri) = path_and_query.parse::<Uri>() else {
        return not_found();
    };
    let upgrade = wants_upgrade(req.headers());
    let inbound_upgrade = upgrade.then(|| hyper::upgrade::on(&mut req));

    let (mut parts, body) = req.into_parts();
    strip_hop_by_hop(&mut parts.headers, upgrade);
    for name in REQUEST_DROP {
        parts.headers.remove(name);
    }
    parts.headers.remove("x-forwarded-for");
    // The host the client used, for a server that compares it with a
    // WebSocket's `Origin`. Never the client's own claim of it.
    let asked = parts.headers.get(header::HOST).cloned();
    parts.headers.remove("x-forwarded-host");
    if let Some(asked) = asked {
        parts.headers.insert("x-forwarded-host", asked);
    }
    let host = format!("127.0.0.1:{}", route.port);
    if let Ok(v) = HeaderValue::from_str(&host) {
        parts.headers.insert(header::HOST, v);
    }
    parts.uri = uri;
    parts.version = hyper::Version::HTTP_11;
    let upstream_req = Request::from_parts(parts, body);

    let upstream = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, route.port))),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return plain(StatusCode::BAD_GATEWAY, "the machine's port does not answer"),
    };
    let (mut sender, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(upstream)).await {
        Ok(pair) => pair,
        Err(_) => return plain(StatusCode::BAD_GATEWAY, "the machine's port does not answer"),
    };
    let mut stop = route.stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = conn.with_upgrades() => {}
            _ = stopped(&mut stop) => {}
        }
    });
    let mut resp = match sender.send_request(upstream_req).await {
        Ok(resp) => resp,
        Err(_) => return plain(StatusCode::BAD_GATEWAY, "the machine's port did not answer"),
    };

    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        let Some(inbound) = inbound_upgrade else {
            return plain(StatusCode::BAD_GATEWAY, "unexpected protocol switch");
        };
        let outbound = hyper::upgrade::on(&mut resp);
        let mut stop = route.stop.clone();
        tokio::spawn(async move {
            let (Ok(inbound), Ok(outbound)) = tokio::join!(inbound, outbound) else {
                return;
            };
            let mut a = TokioIo::new(inbound);
            let mut b = TokioIo::new(outbound);
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut a, &mut b) => {}
                _ = stopped(&mut stop) => {}
            }
        });
        let (mut parts, _) = resp.into_parts();
        parts.headers.remove(header::SET_COOKIE);
        return Response::from_parts(parts, Empty::new().map_err(|never| match never {}).boxed());
    }

    let (mut parts, body) = resp.into_parts();
    strip_hop_by_hop(&mut parts.headers, false);
    parts.headers.remove(header::SET_COOKIE);
    if let Some(location) = parts.headers.get(header::LOCATION).and_then(|v| v.to_str().ok())
        && location.starts_with('/')
        && !location.starts_with("//")
        && let Ok(v) = HeaderValue::from_str(&format!("/{}{location}", route.token))
    {
        parts.headers.insert(header::LOCATION, v);
    }
    parts
        .headers
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    parts
        .headers
        .insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    Response::from_parts(parts, body.boxed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_must_be_the_whole_first_segment() {
        let t = "abc";
        assert_eq!(strip_token("/abc/vnc.html", t), Some("/vnc.html"));
        assert_eq!(strip_token("/abc/", t), Some("/"));
        assert_eq!(strip_token("/abc", t), Some("/"));
        assert_eq!(strip_token("/abcd/x", t), None);
        assert_eq!(strip_token("/ab/x", t), None);
        assert_eq!(strip_token("/x/abc/", t), None);
        assert_eq!(strip_token("/", t), None);
        assert_eq!(strip_token("abc/", t), None);
    }

    #[test]
    fn hop_by_hop_headers_go() {
        let mut h = HeaderMap::new();
        h.insert(header::CONNECTION, HeaderValue::from_static("Upgrade, x-secret"));
        h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        h.insert("x-secret", HeaderValue::from_static("1"));
        h.insert(header::TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
        h.insert(header::ACCEPT, HeaderValue::from_static("*/*"));
        assert!(wants_upgrade(&h));
        let mut kept = h.clone();
        strip_hop_by_hop(&mut kept, true);
        assert_eq!(kept.get(header::UPGRADE).unwrap(), "websocket");
        assert_eq!(kept.get(header::CONNECTION).unwrap(), "upgrade");
        assert!(kept.get("x-secret").is_none());
        assert!(kept.get(header::TRANSFER_ENCODING).is_none());
        strip_hop_by_hop(&mut h, false);
        assert!(h.get(header::UPGRADE).is_none() && h.get(header::CONNECTION).is_none());
        assert_eq!(h.get(header::ACCEPT).unwrap(), "*/*");
    }
}
