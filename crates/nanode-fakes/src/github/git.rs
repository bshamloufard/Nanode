//! The git half of the fake GitHub: Basic authentication with an
//! installation token in front of the real `git http-backend` (CGI).

use std::process::Stdio;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use chrono::Utc;
use futures_util::{StreamExt, TryStreamExt};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio_util::io::{ReaderStream, StreamReader};

use super::{Credential, Level, RecordedRequest, Shared, Surface, grants};

pub(crate) fn router(s: Arc<Shared>) -> Router {
    Router::new().fallback(handle).with_state(s)
}

/// What git asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Service {
    UploadPack,
    ReceivePack,
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

fn text(status: u16, body: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [("content-type", "text/plain; charset=utf-8")],
        body.to_owned(),
    )
        .into_response()
}

fn challenge(body: &str) -> Response {
    let mut r = text(401, body);
    r.headers_mut().insert(
        "www-authenticate",
        HeaderValue::from_static("Basic realm=\"GitHub\""),
    );
    r
}

/// The token from `Authorization: Basic`, and the user name.
fn basic(headers: &HeaderMap) -> Result<Option<(String, String)>, String> {
    let Some(raw) = header_str(headers, "authorization") else {
        return Ok(None);
    };
    let Some(b64) = raw.strip_prefix("Basic ").or_else(|| raw.strip_prefix("basic ")) else {
        return Err("not Basic authentication".to_owned());
    };
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|_| "Basic credentials are not base64".to_owned())?;
    let decoded = String::from_utf8(decoded).map_err(|_| "Basic credentials are not UTF-8".to_owned())?;
    let (user, pass) = decoded
        .split_once(':')
        .ok_or_else(|| "Basic credentials without a colon".to_owned())?;
    Ok(Some((user.to_owned(), pass.to_owned())))
}

async fn handle(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if is_web(&method, uri.path()) {
        // The OAuth forms are small; GitHub's own limit is not documented.
        let bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap_or_default();
        let (credential, resp) = super::users::web(&s, &method, &uri, &headers, &bytes)
            .unwrap_or_else(|| (Credential::None, text(404, "Not Found\n")));
        s.world().record(RecordedRequest {
            seq: 0,
            surface: Surface::Web,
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
            credential,
            basic_user: None,
            status: resp.status().as_u16(),
            body: Value::Null,
        });
        return resp;
    }
    let mut record = RecordedRequest {
        seq: 0,
        surface: Surface::Git,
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
        credential: Credential::None,
        basic_user: None,
        status: 0,
        body: Value::Null,
    };
    let resp = serve(&s, &method, &uri, &headers, body, &mut record).await;
    record.status = resp.status().as_u16();
    s.world().record(record);
    resp
}

/// Whether the request is for one of the web pages (`users`) rather than
/// git.
fn is_web(method: &Method, path: &str) -> bool {
    let seg: Vec<&str> = path
        .trim_start_matches('/')
        .trim_end_matches('/')
        .split('/')
        .collect();
    matches!(
        (method.as_str(), seg.as_slice()),
        ("GET", ["apps", _, "installations", "new"])
            | ("GET", ["login", "oauth", "authorize"])
            | ("POST", ["login", "oauth", "access_token"])
            | ("GET", ["login"])
    )
}

/// Held by a push's answer; when the answer is done, the push's scripted
/// CI runs (`ci::after_push`).
struct PushDone {
    s: Arc<Shared>,
    repo_id: u64,
    before: Option<std::collections::BTreeMap<String, String>>,
}

impl Drop for PushDone {
    fn drop(&mut self) {
        let Some(before) = self.before.take() else { return };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(super::ci::after_push(self.s.clone(), self.repo_id, before));
            }
            Err(_) => {
                self.s.pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
}

async fn serve(
    s: &Arc<Shared>,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: Body,
    record: &mut RecordedRequest,
) -> Response {
    // `/{owner}/{repo}.git/{rest}`; GitHub also takes the name without `.git`.
    let path = uri.path().trim_start_matches('/');
    let mut parts = path.splitn(3, '/');
    let (Some(owner), Some(repo_seg), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
        return text(404, "Not Found\n");
    };
    let name = repo_seg.strip_suffix(".git").unwrap_or(repo_seg);
    let query_service = uri.query().and_then(|q| {
        url::form_urlencoded::parse(q.as_bytes())
            .find(|(k, _)| k == "service")
            .map(|(_, v)| v.into_owned())
    });
    let service = match (method.as_str(), rest, query_service.as_deref()) {
        ("GET", "info/refs", Some("git-upload-pack")) | ("POST", "git-upload-pack", _) => Service::UploadPack,
        ("GET", "info/refs", Some("git-receive-pack")) | ("POST", "git-receive-pack", _) => {
            Service::ReceivePack
        }
        // The dumb protocol and anything else: GitHub serves neither.
        _ => return text(404, "Not Found\n"),
    };

    let creds = match basic(headers) {
        Ok(None) => return challenge(""),
        Ok(Some(c)) => c,
        Err(why) => {
            record.credential = Credential::Invalid(why);
            return challenge(
                "Invalid username or token. Password authentication is not supported for Git operations.\n",
            );
        }
    };
    let (user, token) = creds;
    record.basic_user = Some(user.clone());
    let bad = "Invalid username or token. Password authentication is not supported for Git operations.\n";
    let (canonical, contents_ok, repo_id, path, scripted) = {
        let w = s.world();
        let Some(t) = w.tokens.get(&token) else {
            record.credential = Credential::Invalid("unknown token".to_owned());
            return challenge(bad);
        };
        let expired = t.expires_at <= Utc::now();
        record.credential = Credential::InstallationToken {
            installation_id: t.installation_id,
            expired,
        };
        if expired {
            return challenge(bad);
        }
        // Guess: GitHub documents `x-access-token` as the user name; the
        // fake refuses any other.
        if user != "x-access-token" {
            return challenge(bad);
        }
        let Some(repo) = w.repo(owner, name).filter(|r| w.token_repos(t).contains(&r.id)) else {
            return text(404, "Repository not found.\n");
        };
        let need = match service {
            Service::UploadPack => Level::Read,
            Service::ReceivePack => Level::Write,
        };
        (
            (repo.owner.clone(), repo.name.clone()),
            grants(&t.permissions, "contents", need),
            repo.id,
            repo.path.clone(),
            super::ci::has_scripts(&w, repo.id),
        )
    };
    if !contents_ok {
        // Guess: the wording for a fetch without `contents: read`.
        return text(
            403,
            match service {
                Service::ReceivePack => "Write access to repository not granted.\n",
                Service::UploadPack => "Read access to repository not granted.\n",
            },
        );
    }
    // A push to a repository with a scripted CI run: note the heads now, so
    // the branches it moves can be told once it is done.
    let push = if service == Service::ReceivePack && method == Method::POST && scripted {
        let (s2, p) = (s.clone(), path.clone());
        let before = tokio::task::spawn_blocking(move || super::ci::heads(&s2, &p))
            .await
            .unwrap_or_default();
        super::ci::push_started(s);
        Some(PushDone {
            s: s.clone(),
            repo_id,
            before: Some(before),
        })
    } else {
        None
    };
    match cgi(s, method, uri, headers, body, &canonical.0, &canonical.1, rest).await {
        Ok(r) => match push {
            Some(done) => {
                let (parts, body) = r.into_parts();
                let stream = body.into_data_stream().map(move |chunk| {
                    let _held = &done;
                    chunk
                });
                Response::from_parts(parts, Body::from_stream(stream))
            }
            None => r,
        },
        Err(e) => {
            tracing::warn!(error = %e, "git http-backend failed");
            text(500, "Internal Server Error\n")
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn cgi(
    s: &Arc<Shared>,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: Body,
    owner: &str,
    name: &str,
    rest: &str,
) -> std::io::Result<Response> {
    let mut cmd = tokio::process::Command::new(&s.cfg.git_bin);
    cmd.arg("http-backend")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", s.root.join("home"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_PROJECT_ROOT", s.root.join("repos"))
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("PATH_INFO", format!("/{owner}/{name}.git/{rest}"))
        .env("REQUEST_METHOD", method.as_str())
        .env("QUERY_STRING", uri.query().unwrap_or(""))
        .env("REMOTE_USER", "x-access-token")
        .env("REMOTE_ADDR", "127.0.0.1")
        .env("SERVER_PROTOCOL", "HTTP/1.1")
        .env("GATEWAY_INTERFACE", "CGI/1.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (header, var) in [
        ("content-type", "CONTENT_TYPE"),
        ("content-length", "CONTENT_LENGTH"),
        ("content-encoding", "HTTP_CONTENT_ENCODING"),
        ("git-protocol", "GIT_PROTOCOL"),
        ("git-protocol", "HTTP_GIT_PROTOCOL"),
    ] {
        if let Some(v) = header_str(headers, header) {
            cmd.env(var, v);
        }
    }
    let mut child = cmd.spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("no stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("no stdout"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| std::io::Error::other("no stderr"))?;

    // Request body in, streamed; then EOF.
    tokio::spawn(async move {
        let mut reader = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
        if let Err(e) = tokio::io::copy(&mut reader, &mut stdin).await {
            tracing::debug!(error = %e, "git request body stopped early");
        }
    });
    // Keep the child alive until it ends, and drain stderr.
    tokio::spawn(async move {
        let mut err = String::new();
        let _ = stderr.read_to_string(&mut err).await;
        let status = child.wait().await;
        if !err.trim().is_empty() {
            tracing::debug!(stderr = %err.trim(), ?status, "git http-backend");
        }
    });

    // CGI headers, then the body.
    let mut out = BufReader::new(stdout);
    let mut status = StatusCode::OK;
    let mut resp_headers = HeaderMap::new();
    loop {
        let mut line = String::new();
        if out.read_line(&mut line).await? == 0 {
            break;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        if k.eq_ignore_ascii_case("status") {
            if let Some(code) = v.split_whitespace().next().and_then(|c| c.parse::<u16>().ok()) {
                status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            }
        } else if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(k.trim().as_bytes()),
            HeaderValue::from_str(v),
        ) {
            resp_headers.append(name, value);
        }
    }
    let mut resp = Response::new(Body::from_stream(ReaderStream::new(out)));
    *resp.status_mut() = status;
    *resp.headers_mut() = resp_headers;
    Ok(resp)
}
