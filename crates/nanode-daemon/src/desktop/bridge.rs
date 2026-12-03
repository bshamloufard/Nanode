//! `nanoded desktop-bridge`: the desktop's web port. Run by the daemon as
//! the agent user, it listens on loopback only and serves
//!
//! - noVNC's pages from the noVNC directory (`/vnc.html` and what it loads),
//! - RFB over WebSocket at `/websockify`, relayed to the VNC server on
//!   loopback.
//!
//! The VNC server asks for a password that is new each time the desktop
//! starts; the bridge reads it from its standard input and answers the VNC
//! server's challenge itself ([`super::rfb`]). Viewers are offered no
//! authentication: they reach the bridge only through the provider's
//! signed URL, which is the credential, so the page never needs the
//! password and it never leaves the machine.
//!
//! A web page open in the sandbox's own browser can reach loopback too, so
//! `/websockify` refuses a browser whose page came from anywhere but the
//! bridge itself ([`viewer_allowed`]). A client that sends no `Origin` is
//! not a page and is let in: it runs on the machine, and anything that runs
//! there as the agent can drive the display directly anyway.
//!
//! Once listening it prints `PORT=<port>` on standard output.

use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The longest password line read from standard input.
const MAX_PASSWORD: usize = 64;

/// The largest file served. noVNC's biggest is well under this.
const MAX_FILE: u64 = 4 * 1024 * 1024;

/// The largest WebSocket message taken from a viewer. RFB client messages
/// are small; a clipboard paste is the largest.
const MAX_MESSAGE: usize = 1024 * 1024;

/// Where `/` sends a browser: the viewer, connecting at once and scaled
/// to the window.
const INDEX_REDIRECT: &str = "vnc.html?autoconnect=true&resize=scale";

struct Bridge {
    vnc: SocketAddr,
    web: PathBuf,
    password: Vec<u8>,
}

/// Runs the bridge until it is killed.
pub fn command(port: u16, vnc_port: u16, web: PathBuf) -> ExitCode {
    let mut line = String::new();
    if let Err(e) = std::io::stdin()
        .lock()
        .take(MAX_PASSWORD as u64)
        .read_line(&mut line)
    {
        eprintln!("nanoded desktop-bridge: reading the password: {e}");
        return ExitCode::FAILURE;
    }
    let password = line.trim_end_matches(['\r', '\n']).as_bytes().to_vec();
    if password.is_empty() {
        eprintln!("nanoded desktop-bridge: no password on standard input");
        return ExitCode::FAILURE;
    }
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
        password,
    };
    match runtime.block_on(serve(port, bridge)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nanoded desktop-bridge: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(port: u16, bridge: Bridge) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let port = listener.local_addr()?.port();
    let app = router(Arc::new(bridge));
    {
        let mut out = std::io::stdout().lock();
        writeln!(out, "PORT={port}")?;
        out.flush()?;
    }
    axum::serve(listener, app).await
}

fn router(bridge: Arc<Bridge>) -> Router {
    Router::new()
        .route("/websockify", get(websockify))
        .fallback(get(page))
        .with_state(bridge)
}

async fn websockify(State(bridge): State<Arc<Bridge>>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if !viewer_allowed(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.protocols(["binary"])
        .max_message_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            if let Err(e) = relay(socket, &bridge).await {
                eprintln!("nanoded desktop-bridge: a viewer's connection ended: {e}");
            }
        })
}

/// Whether a WebSocket request may become a viewer. Browsers always send
/// `Origin` on a WebSocket and a page cannot change it; noVNC served by
/// this bridge sends its own address, which is the `Host` it asked for, or
/// the `X-Forwarded-Host` a proxy in front (the provider's preview) passes
/// on. A page from any other origin (another loopback port, a site on the
/// internet, a sandboxed frame's `null`) is refused. With no `Origin` the
/// client is not a page.
pub fn viewer_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Some((scheme, authority)) = origin.to_str().ok().and_then(|o| o.split_once("://")) else {
        return false;
    };
    if authority.is_empty() || authority.contains(['/', '@']) {
        return false;
    }
    let origin = normal_authority(scheme, authority);
    let named = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(|v| normal_authority(scheme, v.trim()))
    };
    [
        named(header::HOST),
        named(HeaderName::from_static("x-forwarded-host")),
    ]
    .into_iter()
    .flatten()
    .any(|host| host == origin)
}

/// `host[:port]` in lower case, without the scheme's default port.
fn normal_authority(scheme: &str, authority: &str) -> String {
    let authority = authority.to_ascii_lowercase();
    let default = match scheme.to_ascii_lowercase().as_str() {
        "https" | "wss" => ":443",
        "http" | "ws" => ":80",
        _ => return authority,
    };
    authority
        .strip_suffix(default)
        .map_or_else(|| authority.clone(), str::to_owned)
}

/// One viewer: the WebSocket's binary messages become a byte stream, which
/// [`super::rfb::relay`] joins to a fresh connection to the VNC server.
async fn relay(socket: WebSocket, bridge: &Bridge) -> Result<(), String> {
    let mut server = tokio::net::TcpStream::connect(bridge.vnc)
        .await
        .map_err(|e| format!("connecting to the VNC server: {e}"))?;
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

/// A file of noVNC's, `GET` and `HEAD` only.
async fn page(State(bridge): State<Arc<Bridge>>, uri: Uri) -> Response {
    if uri.path() == "/" {
        return redirect(INDEX_REDIRECT);
    }
    let Some(relative) = web_path(uri.path()) else {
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
    // The signed URL is the credential: it must not leak in a Referer.
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

fn redirect(to: &'static str) -> Response {
    let mut response = StatusCode::FOUND.into_response();
    response
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static(to));
    response
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// The path below the noVNC directory that a request path names, or `None`
/// for anything that could leave it: only plain names, none hidden, no
/// escapes. noVNC's own paths are all of that form.
pub fn web_path(path: &str) -> Option<PathBuf> {
    let rest = path.strip_prefix('/')?;
    if rest.is_empty() || rest.contains(['%', '\\', '\0']) {
        return None;
    }
    let mut out = PathBuf::new();
    for part in rest.split('/') {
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
mod tests {
    use super::*;

    #[test]
    fn only_plain_paths_below_the_directory_are_served() {
        assert_eq!(web_path("/vnc.html"), Some(PathBuf::from("vnc.html")));
        assert_eq!(web_path("/app/ui.js"), Some(PathBuf::from("app/ui.js")));
        for bad in [
            "/",
            "/../etc/passwd",
            "/app/../../etc/passwd",
            "/app//ui.js",
            "/./vnc.html",
            "/.hidden",
            "/app/%2e%2e/x",
            "/a\\b",
            "relative",
            "/app/",
        ] {
            assert_eq!(web_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_the_bridges_own_page_may_open_a_viewer() {
        let with = |pairs: &[(&'static str, &str)]| {
            let mut headers = HeaderMap::new();
            for (name, value) in pairs {
                headers.insert(*name, HeaderValue::from_str(value).expect("value"));
            }
            viewer_allowed(&headers)
        };
        // Not a page.
        assert!(with(&[("host", "127.0.0.1:6080")]));
        // noVNC from the bridge, directly or through the provider's proxy.
        assert!(with(&[
            ("host", "127.0.0.1:6080"),
            ("origin", "http://127.0.0.1:6080")
        ]));
        assert!(with(&[
            ("host", "6080-tok-1.preview.fake"),
            ("origin", "https://6080-tok-1.preview.fake")
        ]));
        assert!(with(&[
            ("host", "6080-tok-1.preview.fake:443"),
            ("origin", "https://6080-Tok-1.preview.fake")
        ]));
        assert!(with(&[
            ("host", "localhost:6080"),
            ("x-forwarded-host", "6080-tok-1.preview.fake"),
            ("origin", "https://6080-tok-1.preview.fake"),
        ]));
        // A page from anywhere else.
        for origin in [
            "http://127.0.0.1:3000",
            "http://localhost:6080",
            "https://example.com",
            "null",
            "file://",
            "http://127.0.0.1:6080/x",
        ] {
            assert!(
                !with(&[("host", "127.0.0.1:6080"), ("origin", origin)]),
                "{origin}"
            );
        }
    }

    /// A page of another origin is refused before the upgrade.
    #[tokio::test]
    async fn a_foreign_page_gets_no_websocket() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = router(Arc::new(Bridge {
            vnc: SocketAddr::from((Ipv4Addr::LOCALHOST, 1)),
            web: PathBuf::from("/nonexistent"),
            password: b"pw".to_vec(),
        }));
        tokio::spawn(async move { axum::serve(listener, app).await });
        let status = |origin: String| async move {
            let mut s = tokio::net::TcpStream::connect(addr).await.expect("connect");
            let request = format!(
                "GET /websockify HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\n\
                 Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: binary\r\n\r\n"
            );
            s.write_all(request.as_bytes()).await.expect("write");
            let mut buf = [0u8; 12];
            s.read_exact(&mut buf).await.expect("read");
            String::from_utf8_lossy(&buf[9..12]).into_owned()
        };
        assert_eq!(status("http://127.0.0.1:1".into()).await, "403");
        assert_eq!(status(format!("http://{addr}")).await, "101");
    }

    #[test]
    fn scripts_are_served_as_javascript() {
        assert!(content_type(Path::new("core/rfb.js")).starts_with("text/javascript"));
        assert!(content_type(Path::new("vnc.html")).starts_with("text/html"));
        assert_eq!(content_type(Path::new("x.bin")), "application/octet-stream");
    }

    /// Pages are served, `/` sends a browser to the viewer, and a path out
    /// of the directory is not found.
    #[tokio::test]
    async fn pages_are_served_from_the_directory_only() {
        let dir = tempfile::tempdir().expect("tmp");
        let web = dir.path().join("web");
        std::fs::create_dir_all(web.join("app")).expect("dir");
        std::fs::write(web.join("vnc.html"), "<html>viewer</html>").expect("write");
        std::fs::write(web.join("app/ui.js"), "export {};").expect("write");
        std::fs::write(dir.path().join("secret.txt"), "not served").expect("write");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = router(Arc::new(Bridge {
            vnc: SocketAddr::from((Ipv4Addr::LOCALHOST, 1)),
            web,
            password: b"pw".to_vec(),
        }));
        tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .expect("client");
        let get = |path: &str| client.get(format!("http://{addr}{path}")).send();

        let page = get("/vnc.html").await.expect("get");
        assert_eq!(page.status(), 200);
        assert_eq!(page.headers()["referrer-policy"], "no-referrer");
        assert_eq!(page.text().await.expect("body"), "<html>viewer</html>");
        let script = get("/app/ui.js").await.expect("get");
        assert!(
            script.headers()["content-type"]
                .to_str()
                .expect("ascii")
                .starts_with("text/javascript")
        );
        let index = get("/").await.expect("get");
        assert_eq!(index.status(), 302);
        assert_eq!(index.headers()["location"], INDEX_REDIRECT);
        for path in ["/../secret.txt", "/app/../../secret.txt", "/missing.html", "/app"] {
            assert_eq!(get(path).await.expect("get").status(), 404, "{path}");
        }
    }
}
