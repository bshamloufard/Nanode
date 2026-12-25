//! `nanoded desktop-bridge`: the desktop's web port. Run by the daemon as
//! the agent user, it serves, under one path made at random for each start
//! of the desktop (`web_path`: `/`, one segment, `/`),
//!
//! - noVNC's pages from the noVNC directory (`{web_path}vnc.html` and what
//!   it loads, by relative URLs),
//! - RFB over WebSocket at `{web_path}websockify`, relayed to the VNC
//!   server on loopback,
//!
//! and answers every other path, `/` included, with the same 404.
//!
//! # The URL is the credential
//!
//! The path is the bridge's own credential, as the provider's signed URL is
//! the provider's: a page that does not have the URL cannot reach the
//! desktop, whatever its origin and whatever name it used to reach the
//! port (DNS rebinding included). So the bridge does not look at `Origin`
//! or `Host`: a rule on them depends on which headers a provider's proxy
//! forwards, and could lock every viewer out. The path is compared without
//! an early exit, never logged, and stays the same while the desktop runs
//! (a restart of the bridge keeps it); a new start of the desktop makes a
//! new one. It reaches the bridge in its environment ([`WEB_PATH_VAR`]),
//! which only the agent user and root can read; the agent owns the desktop
//! anyway.
//!
//! The VNC server asks for a password that is new each time the desktop
//! starts; the bridge reads it from its environment ([`PASSWORD_VAR`]) and
//! answers the VNC server's challenge itself ([`super::rfb`]). Viewers are
//! offered no authentication, so the page never needs the password.
//!
//! The listening socket is the daemon's: it binds it on loopback once per
//! desktop and gives it to the bridge as standard input, so the port it
//! reports is the one it bound, and it outlives a restart of the bridge.
//! Once it serves, the bridge prints [`READY_LINE`] on standard output.

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::AsFd;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Request, State};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, Method, StatusCode, header};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The variable that carries the VNC password, to x11vnc and the bridge.
pub const PASSWORD_VAR: &str = "NANODE_VNC_PASSWORD";

/// The variable that carries `web_path` to the bridge.
pub const WEB_PATH_VAR: &str = "NANODE_WEB_PATH";

/// What the bridge prints once it serves.
pub const READY_LINE: &str = "READY";

/// The longest password taken.
const MAX_PASSWORD: usize = 64;

/// The shortest path segment taken: 22 URL-safe characters hold 128 bits.
const MIN_SEGMENT: usize = 22;

/// The largest file served. noVNC's biggest is well under this.
const MAX_FILE: u64 = 4 * 1024 * 1024;

/// The largest WebSocket message taken from a viewer. RFB client messages
/// are small; a clipboard paste is the largest.
const MAX_MESSAGE: usize = 1024 * 1024;

/// The body of every 404, whatever was asked.
const NOT_FOUND_BODY: &str = "not found\n";

struct Bridge {
    vnc: SocketAddr,
    web: PathBuf,
    password: Vec<u8>,
    /// The random segment of `web_path`, without its slashes.
    segment: Vec<u8>,
}

impl Bridge {
    /// What a request path names below `web_path`, or `None` when it is
    /// not below it. The segment is compared in full whatever it holds.
    fn below<'a>(&self, path: &'a str) -> Option<&'a str> {
        let rest = path.strip_prefix('/')?;
        let (segment, rest, slash) = match rest.split_once('/') {
            Some((segment, rest)) => (segment, rest, true),
            None => (rest, "", false),
        };
        let same = same_secret(segment.as_bytes(), &self.segment);
        (same && slash).then_some(rest)
    }
}

/// Whether `given` equals `secret`, in a time that depends only on the
/// secret's length.
fn same_secret(given: &[u8], secret: &[u8]) -> bool {
    let mut diff = u8::from(given.len() != secret.len());
    for (i, s) in secret.iter().enumerate() {
        diff |= given.get(i).copied().unwrap_or(0) ^ s;
    }
    std::hint::black_box(diff) == 0
}

/// The segment of a `web_path` (`/`, one segment of at least
/// [`MIN_SEGMENT`] URL-safe characters, `/`), or `None`.
fn segment_of(web_path: &str) -> Option<Vec<u8>> {
    let segment = web_path.strip_prefix('/')?.strip_suffix('/')?;
    let url_safe = segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    (segment.len() >= MIN_SEGMENT && url_safe).then(|| segment.as_bytes().to_vec())
}

/// Runs the bridge until it is killed.
pub fn command(vnc_port: u16, web: PathBuf) -> ExitCode {
    let password = std::env::var(PASSWORD_VAR).unwrap_or_default();
    if password.is_empty() || password.len() > MAX_PASSWORD {
        eprintln!("nanoded desktop-bridge: no password in {PASSWORD_VAR}");
        return ExitCode::FAILURE;
    }
    let Some(segment) = std::env::var(WEB_PATH_VAR).ok().and_then(|p| segment_of(&p)) else {
        eprintln!("nanoded desktop-bridge: no valid path in {WEB_PATH_VAR}");
        return ExitCode::FAILURE;
    };
    let listener = match listener_from_stdin() {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("nanoded desktop-bridge: standard input is not the web port's socket: {e}");
            return ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("nanoded desktop-bridge: {e}");
            return ExitCode::FAILURE;
        }
    };
    let bridge = Bridge {
        vnc: SocketAddr::from((Ipv4Addr::LOCALHOST, vnc_port)),
        web,
        password: password.into_bytes(),
        segment,
    };
    match runtime.block_on(serve(listener, bridge)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nanoded desktop-bridge: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The listening loopback socket the daemon gave as standard input.
fn listener_from_stdin() -> std::io::Result<std::net::TcpListener> {
    let fd = std::io::stdin().as_fd().try_clone_to_owned()?;
    let listener = std::net::TcpListener::from(fd);
    let addr = listener.local_addr()?;
    if !addr.ip().is_loopback() {
        return Err(std::io::Error::other(format!(
            "it is bound to {addr}, not loopback"
        )));
    }
    listener.set_nonblocking(true)?;
    Ok(listener)
}

async fn serve(listener: std::net::TcpListener, bridge: Bridge) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::from_std(listener)?;
    let app = router(Arc::new(bridge));
    {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{READY_LINE}")?;
        out.flush()?;
    }
    axum::serve(crate::forwarder::without_nagle(listener), app).await
}

fn router(bridge: Arc<Bridge>) -> Router {
    Router::new().fallback(handle).with_state(bridge)
}

/// Every request: a page or the viewer's WebSocket below `web_path`, `GET`
/// and `HEAD` only; anything else is not found.
async fn handle(State(bridge): State<Arc<Bridge>>, request: Request) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return not_found();
    }
    let Some(rest) = bridge.below(request.uri().path()) else {
        return not_found();
    };
    if rest == "websockify" {
        let (mut parts, _) = request.into_parts();
        return match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(ws) => websockify(bridge, ws),
            Err(rejection) => rejection.into_response(),
        };
    }
    page(&bridge, rest).await
}

fn websockify(bridge: Arc<Bridge>, ws: WebSocketUpgrade) -> Response {
    ws.protocols(["binary"])
        .max_message_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            if let Err(e) = relay(socket, &bridge).await {
                eprintln!("nanoded desktop-bridge: a viewer's connection ended: {e}");
            }
        })
}

/// One viewer: the WebSocket's binary messages become a byte stream, which
/// [`super::rfb::relay`] joins to a fresh connection to the VNC server.
async fn relay(socket: WebSocket, bridge: &Bridge) -> Result<(), String> {
    let mut server = tokio::net::TcpStream::connect(bridge.vnc)
        .await
        .map_err(|e| format!("connecting to the VNC server: {e}"))?;
    // A viewer's pointer moves are small writes, and must not wait for one
    // another.
    let _ = server.set_nodelay(true);
    let (mut viewer, stream) = tokio::io::duplex(256 * 1024);
    let pump = pump(socket, stream);
    let rfb = super::rfb::relay(&mut viewer, &mut server, &bridge.password);
    tokio::select! {
        () = pump => Ok(()),
        result = rfb => result.map_err(|e| e.to_string()),
    }
}

/// Carries bytes between a WebSocket and one end of a duplex stream until
/// either side ends.
async fn pump(socket: WebSocket, stream: tokio::io::DuplexStream) {
    let (mut sink, mut source) = socket.split();
    let (mut from_rfb, mut to_rfb) = tokio::io::split(stream);
    let inbound = async {
        while let Some(Ok(message)) = source.next().await {
            match message {
                Message::Binary(bytes) => {
                    if to_rfb.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                // Text frames belong to the old base64 subprotocol, which
                // is not offered.
                Message::Text(_) => break,
                Message::Ping(_) | Message::Pong(_) => {}
            }
        }
    };
    let outbound = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match from_rfb.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if sink
                        .send(Message::Binary(Bytes::copy_from_slice(&buf[..n])))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = sink.close().await;
    };
    tokio::select! {
        () = inbound => {}
        () = outbound => {}
    }
}

/// A file of noVNC's, named by the path below `web_path`.
async fn page(bridge: &Bridge, relative: &str) -> Response {
    let Some(relative) = file_path(relative) else {
        return not_found();
    };
    let path = bridge.web.join(&relative);
    let Ok(meta) = tokio::fs::metadata(&path).await else {
        return not_found();
    };
    if !meta.is_file() || meta.len() > MAX_FILE {
        return not_found();
    }
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return not_found();
    };
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(&path)),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // The URL is the credential: it must not leak in a Referer.
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

fn not_found() -> Response {
    let mut response = (StatusCode::NOT_FOUND, NOT_FOUND_BODY).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

/// The path below the noVNC directory that a path below `web_path` names,
/// or `None` for anything that could leave it: only plain names, none
/// hidden, no escapes. noVNC's own paths are all of that form.
pub fn file_path(relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || relative.contains(['%', '\\', '\0']) {
        return None;
    }
    let mut out = PathBuf::new();
    for part in relative.split('/') {
        if part.is_empty() || part.starts_with('.') {
            return None;
        }
        let mut components = Path::new(part).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(name)), None) => out.push(name),
            _ => return None,
        }
    }
    Some(out)
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        // Module scripts are refused by browsers under any other type.
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "oga" | "ogg" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod timing;

#[cfg(test)]
mod tests {
    use super::*;

    /// A plainly fake segment of the right shape.
    pub const SEGMENT: &str = "fake-path-segment-0000000000000001";

    pub fn bridge(web: PathBuf) -> Arc<Bridge> {
        Arc::new(Bridge {
            vnc: SocketAddr::from((Ipv4Addr::LOCALHOST, 1)),
            web,
            password: b"pw".to_vec(),
            segment: SEGMENT.as_bytes().to_vec(),
        })
    }

    async fn serve_test(web: PathBuf) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = router(bridge(web));
        tokio::spawn(async move { axum::serve(listener, app).await });
        addr
    }

    #[test]
    fn only_plain_paths_below_the_directory_are_served() {
        assert_eq!(file_path("vnc.html"), Some(PathBuf::from("vnc.html")));
        assert_eq!(file_path("app/ui.js"), Some(PathBuf::from("app/ui.js")));
        for bad in [
            "",
            "../etc/passwd",
            "app/../../etc/passwd",
            "app//ui.js",
            "./vnc.html",
            ".hidden",
            "app/%2e%2e/x",
            "a\\b",
            "/vnc.html",
            "app/",
        ] {
            assert_eq!(file_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_long_url_safe_segment_is_a_web_path() {
        assert_eq!(
            segment_of(&format!("/{SEGMENT}/")),
            Some(SEGMENT.as_bytes().to_vec())
        );
        for bad in [
            "",
            "/",
            "//",
            "/short/",
            &format!("{SEGMENT}/"),
            &format!("/{SEGMENT}"),
            &format!("/{SEGMENT}/x/"),
            "/fake-path-segment-00000000000000%2/",
        ] {
            assert_eq!(segment_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_segment_must_match_in_full() {
        let b = bridge(PathBuf::from("/nonexistent"));
        assert_eq!(b.below(&format!("/{SEGMENT}/vnc.html")), Some("vnc.html"));
        assert_eq!(b.below(&format!("/{SEGMENT}/")), Some(""));
        assert_eq!(b.below(&format!("/{SEGMENT}")), None);
        assert_eq!(b.below("/vnc.html"), None);
        assert_eq!(b.below("/"), None);
        let mut wrong = SEGMENT.to_owned();
        wrong.pop();
        assert_eq!(b.below(&format!("/{wrong}2/vnc.html")), None);
        assert_eq!(b.below(&format!("/{wrong}/vnc.html")), None);
        assert_eq!(b.below(&format!("/{SEGMENT}1/vnc.html")), None);
        assert!(same_secret(b"abc", b"abc"));
        assert!(!same_secret(b"abd", b"abc"));
        assert!(!same_secret(b"ab", b"abc"));
        assert!(!same_secret(b"abcd", b"abc"));
        assert!(!same_secret(b"", b"abc"));
    }

    #[test]
    fn scripts_are_served_as_javascript() {
        assert!(content_type(Path::new("core/rfb.js")).starts_with("text/javascript"));
        assert!(content_type(Path::new("vnc.html")).starts_with("text/html"));
        assert_eq!(content_type(Path::new("x.bin")), "application/octet-stream");
    }

    /// Pages are served under the path only; everything else, `/` and the
    /// old paths included, gets the same 404.
    #[tokio::test]
    async fn pages_are_served_under_the_path_only() {
        let dir = tempfile::tempdir().expect("tmp");
        let web = dir.path().join("web");
        std::fs::create_dir_all(web.join("app")).expect("dir");
        std::fs::write(web.join("vnc.html"), "<html>viewer</html>").expect("write");
        std::fs::write(web.join("app/ui.js"), "export {};").expect("write");
        std::fs::write(dir.path().join("secret.txt"), "not served").expect("write");
        let addr = serve_test(web).await;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .expect("client");
        let get = |path: &str| client.get(format!("http://{addr}{path}")).send();

        let page = get(&format!("/{SEGMENT}/vnc.html")).await.expect("get");
        assert_eq!(page.status(), 200);
        assert_eq!(page.headers()["referrer-policy"], "no-referrer");
        assert_eq!(page.text().await.expect("body"), "<html>viewer</html>");
        let script = get(&format!("/{SEGMENT}/app/ui.js")).await.expect("get");
        assert_eq!(script.status(), 200);
        assert!(
            script.headers()["content-type"]
                .to_str()
                .expect("ascii")
                .starts_with("text/javascript")
        );
        let mut wrong = SEGMENT.to_owned();
        wrong.pop();
        wrong.push('2');
        for path in [
            "/".to_owned(),
            "/vnc.html".to_owned(),
            "/app/ui.js".to_owned(),
            "/websockify".to_owned(),
            format!("/{wrong}/vnc.html"),
            format!("/{SEGMENT}"),
            format!("/{SEGMENT}/"),
            format!("/{SEGMENT}/../secret.txt"),
            format!("/{SEGMENT}/app/../../secret.txt"),
            format!("/{SEGMENT}/missing.html"),
            format!("/{SEGMENT}/app"),
        ] {
            let res = get(&path).await.expect("get");
            assert_eq!(res.status(), 404, "{path}");
            assert_eq!(res.text().await.expect("body"), NOT_FOUND_BODY, "{path}");
        }
        let post = client
            .post(format!("http://{addr}/{SEGMENT}/vnc.html"))
            .send()
            .await
            .expect("post");
        assert_eq!(post.status(), 404);
    }

    /// The viewer's WebSocket opens under the path whatever the page's
    /// origin (the URL is the credential), and nowhere else.
    #[tokio::test]
    async fn the_websocket_opens_under_the_path_only() {
        let addr = serve_test(PathBuf::from("/nonexistent")).await;
        let status = |path: String, origin: &'static str| async move {
            let mut s = tokio::net::TcpStream::connect(addr).await.expect("connect");
            let request = format!(
                "GET {path} HTTP/1.1\r\nHost: evil.example:{port}\r\nOrigin: {origin}\r\n\
                 Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: binary\r\n\r\n",
                port = addr.port()
            );
            s.write_all(request.as_bytes()).await.expect("write");
            let mut buf = [0u8; 12];
            s.read_exact(&mut buf).await.expect("read");
            String::from_utf8_lossy(&buf[9..12]).into_owned()
        };
        let evil = "http://evil.example";
        assert_eq!(status("/websockify".into(), evil).await, "404");
        assert_eq!(status(format!("/x{SEGMENT}/websockify"), evil).await, "404");
        assert_eq!(status(format!("/{SEGMENT}/websockify"), evil).await, "101");
        assert_eq!(
            status(
                format!("/{SEGMENT}/websockify"),
                "https://6080-tok-1.preview.fake"
            )
            .await,
            "101"
        );
    }
}
