//! Signed preview URLs, served by the fake itself as a reverse proxy to
//! `127.0.0.1:<port>` (sandboxes share this machine's network). Plain HTTP
//! only: WebSocket upgrades, which noVNC uses, are not proxied.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderName, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tokio::time::Instant;

use super::Shared;

type St = State<Arc<Shared>>;

const HOP_BY_HOP: [HeaderName; 6] = [
    header::CONNECTION,
    header::HOST,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
    header::TE,
    header::CONTENT_LENGTH,
];

pub async fn proxy_root(state: St, Path(key): Path<String>, req: Request) -> Response {
    forward(state, key, String::new(), req).await
}

pub async fn proxy(state: St, Path((key, rest)): Path<(String, String)>, req: Request) -> Response {
    forward(state, key, rest, req).await
}

async fn forward(State(s): St, key: String, rest: String, req: Request) -> Response {
    let Some((port, token)) = key.split_once('-') else {
        return (StatusCode::NOT_FOUND, "unknown preview").into_response();
    };
    let target = {
        let w = s.world();
        let Some(p) = w.previews.get(token) else {
            return (StatusCode::NOT_FOUND, "unknown preview").into_response();
        };
        if port.parse::<u16>().ok() != Some(p.port) {
            return (StatusCode::NOT_FOUND, "unknown preview").into_response();
        }
        // Guess: Daytona's answer to an expired or revoked signed URL.
        if p.revoked || Instant::now() >= p.expires {
            return (StatusCode::FORBIDDEN, "preview URL expired").into_response();
        }
        match w.sandboxes.get(&p.sandbox_id) {
            Some(sb) if sb.state == "started" => p.port,
            // Guess: a sandbox that is not running is a gateway error.
            _ => return (StatusCode::BAD_GATEWAY, "sandbox is not running").into_response(),
        }
    };
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let url = format!("http://127.0.0.1:{target}/{rest}{query}");
    let method = req.method().clone();
    let mut headers = req.headers().clone();
    for h in HOP_BY_HOP {
        headers.remove(h);
    }
    let body = match axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "body too large").into_response(),
    };
    let resp = match s
        .proxy
        .request(method, &url)
        .headers(headers)
        .body(body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return (StatusCode::BAD_GATEWAY, "nothing answers on that port").into_response(),
    };
    let status = resp.status();
    let mut out_headers = resp.headers().clone();
    for h in HOP_BY_HOP {
        out_headers.remove(h);
    }
    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(_) => return (StatusCode::BAD_GATEWAY, "upstream body cut off").into_response(),
    };
    let mut out = Response::new(Body::from(bytes));
    *out.status_mut() = status;
    *out.headers_mut() = out_headers;
    out
}
