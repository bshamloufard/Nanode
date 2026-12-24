//! The control plane's HTTP API (client-protocol.md, HTTP API), typed with
//! `nanode-proto`.

use std::sync::Arc;
use std::time::Duration;

use nanode_proto::Secret;
use nanode_proto::client::{
    CreateThread, DecideApproval, DesktopControl, DiffResult, EventsPage, EventsQuery, FilesResult,
    GithubLink, GithubRepos, InstallUrl, LiveView, MessageAccepted, NewMessage, PatchThread, PutSecret,
    SecretList, SignedUrl, TaskList, TaskOutput, TaskStopped, Thread, ThreadList,
};
use nanode_proto::common::{ApprovalDecision, ControlHolder, MessageMode};
use reqwest::{Method, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

use crate::session::Sessions;

/// One path segment, percent-encoded: an opaque id (a task's) may hold
/// any printable ASCII, `/` and `?` included.
fn path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// An error answered by the control plane, or a failure to reach it.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// The server answered with an error body.
    #[error("{message} ({code}, HTTP {status})")]
    Server {
        /// The HTTP status.
        status: u16,
        /// The stable code.
        code: String,
        /// For people.
        message: String,
    },
    /// The request did not get an answer.
    #[error("cannot reach the control plane: {0}")]
    Transport(String),
    /// Anything else (no session, a body that does not parse). Its text
    /// holds the whole chain of causes, so it has no source of its own: a
    /// source would print the chain a second time.
    #[error("{0:#}")]
    Other(anyhow::Error),
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

impl ApiError {
    /// The stable code, for a server error.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Server { code, .. } => Some(code),
            _ => None,
        }
    }
}

/// How many times a request is sent when it gets no answer at all.
const ATTEMPTS: u32 = 3;

/// Whether a request that got no answer may be sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Repeat {
    /// Taking it twice does no more than taking it once.
    Safe,
    /// It may have been taken, and a second one would then be refused: it is
    /// sent again only when no connection was made.
    Once,
}

impl Repeat {
    fn allows(self, error: &reqwest::Error) -> bool {
        self == Self::Safe || error.is_connect()
    }
}

/// A client of the HTTP API.
#[derive(Clone, Debug)]
pub struct Api {
    http: reqwest::Client,
    base: Url,
    sessions: Arc<Mutex<Sessions>>,
}

impl Api {
    /// A client of the control plane at `base`.
    pub fn new(http: reqwest::Client, base: Url, sessions: Arc<Mutex<Sessions>>) -> Self {
        Self { http, base, sessions }
    }

    /// The control plane's base URL.
    pub fn base(&self) -> &Url {
        &self.base
    }

    /// The shared session.
    pub fn sessions(&self) -> &Arc<Mutex<Sessions>> {
        &self.sessions
    }

    fn url(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(path);
        url
    }

    /// [`Self::send_request`] for a request that is safe to repeat, which
    /// all but one are.
    async fn call<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&B>,
    ) -> Result<(StatusCode, Value), ApiError> {
        self.send_request(Repeat::Safe, method, path, query, body).await
    }

    /// Sends a request with the access token; on 401, which refuses it
    /// before it is acted on, refreshes the session once and sends it again.
    /// With no answer at all it is sent again as `repeat` allows.
    async fn send_request<B: Serialize>(
        &self,
        repeat: Repeat,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&B>,
    ) -> Result<(StatusCode, Value), ApiError> {
        let mut refreshed = false;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let token = self.sessions.lock().await.access_token().await?;
            let mut req = self
                .http
                .request(method.clone(), self.url(path))
                .bearer_auth(token.expose())
                .query(query);
            if let Some(body) = body {
                req = req.json(body);
            }
            let response = match req.send().await {
                Ok(r) => r,
                Err(e) if attempt < ATTEMPTS && repeat.allows(&e) => {
                    tracing::debug!(error = %e, "no answer; sending again");
                    tokio::time::sleep(Duration::from_millis(300 * u64::from(attempt))).await;
                    continue;
                }
                Err(e) => return Err(ApiError::Transport(e.to_string())),
            };
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                self.sessions.lock().await.refresh().await?;
                continue;
            }
            let value: Value = if status == StatusCode::NO_CONTENT {
                Value::Null
            } else {
                response.json().await.unwrap_or(Value::Null)
            };
            if !status.is_success() {
                let code = value["error"]["code"].as_str().unwrap_or("unknown").to_owned();
                let message = value["error"]["message"]
                    .as_str()
                    .unwrap_or("The control plane refused the request.")
                    .to_owned();
                // The account is being deleted: signed out from now on.
                if code == nanode_proto::codes::ACCOUNT_DELETING {
                    let _ = self.sessions.lock().await.logout().await;
                }
                return Err(ApiError::Server {
                    status: status.as_u16(),
                    code,
                    message,
                });
            }
            return Ok((status, value));
        }
    }

    async fn typed<T: DeserializeOwned, B: Serialize>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&B>,
    ) -> Result<T, ApiError> {
        let (_, value) = self.call(method, path, query, body).await?;
        serde_json::from_value(value)
            .map_err(|e| ApiError::Other(anyhow::anyhow!("the control plane's answer does not parse: {e}")))
    }

    /// Any `GET`, untyped (for commands that print what they get).
    pub async fn get_value(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ApiError> {
        Ok(self.call::<Value>(Method::GET, path, query, None).await?.1)
    }

    /// `POST /v1/threads`. Repeating it with the same `id` is safe.
    pub async fn create_thread(&self, body: &CreateThread) -> Result<Thread, ApiError> {
        self.typed(Method::POST, "/v1/threads", &[], Some(body)).await
    }

    /// `GET /v1/threads`.
    pub async fn threads(&self, include_archived: bool) -> Result<ThreadList, ApiError> {
        let query = if include_archived {
            vec![("include_archived", "true".to_owned())]
        } else {
            Vec::new()
        };
        self.typed::<_, Value>(Method::GET, "/v1/threads", &query, None)
            .await
    }

    /// `GET /v1/threads/{id}`.
    pub async fn thread(&self, id: Uuid) -> Result<Thread, ApiError> {
        self.typed::<_, Value>(Method::GET, &format!("/v1/threads/{id}"), &[], None)
            .await
    }

    /// `PATCH /v1/threads/{id}`.
    pub async fn patch_thread(&self, id: Uuid, patch: &PatchThread) -> Result<Thread, ApiError> {
        self.typed(Method::PATCH, &format!("/v1/threads/{id}"), &[], Some(patch))
            .await
    }

    /// `POST /v1/threads/{id}/messages`. Repeating it with the same
    /// `client_msg_id` is safe.
    pub async fn send(
        &self,
        thread: Uuid,
        client_msg_id: &str,
        text: &str,
        mode: Option<MessageMode>,
    ) -> Result<MessageAccepted, ApiError> {
        let body = NewMessage {
            client_msg_id: client_msg_id.to_owned(),
            text: text.to_owned(),
            mode,
        };
        self.typed(
            Method::POST,
            &format!("/v1/threads/{thread}/messages"),
            &[],
            Some(&body),
        )
        .await
    }

    /// `DELETE /v1/threads/{id}`: the thread goes to `deleting` and is
    /// removed in the background. Repeating it is safe.
    pub async fn delete_thread(&self, thread: Uuid) -> Result<(), ApiError> {
        self.call::<Value>(Method::DELETE, &format!("/v1/threads/{thread}"), &[], None)
            .await
            .map(|_| ())
    }

    /// `POST /v1/threads/{id}/abort`.
    pub async fn abort(&self, thread: Uuid) -> Result<(), ApiError> {
        self.call::<Value>(Method::POST, &format!("/v1/threads/{thread}/abort"), &[], None)
            .await
            .map(|_| ())
    }

    /// `POST /v1/threads/{id}/approvals/{approval_id}`.
    pub async fn decide(
        &self,
        thread: Uuid,
        approval: Uuid,
        decision: ApprovalDecision,
    ) -> Result<(), ApiError> {
        self.call(
            Method::POST,
            &format!("/v1/threads/{thread}/approvals/{approval}"),
            &[],
            Some(&DecideApproval { decision }),
        )
        .await
        .map(|_| ())
    }

    /// `GET /v1/threads/{id}/events`.
    pub async fn events(&self, thread: Uuid, query: &EventsQuery) -> Result<EventsPage, ApiError> {
        let mut q = Vec::new();
        if let Some(a) = query.after_seq {
            q.push(("after_seq", a.to_string()));
        }
        if let Some(b) = query.before_seq {
            q.push(("before_seq", b.to_string()));
        }
        if let Some(l) = query.limit {
            q.push(("limit", l.to_string()));
        }
        self.typed::<_, Value>(Method::GET, &format!("/v1/threads/{thread}/events"), &q, None)
            .await
    }

    /// `PATCH /v1/me/settings`.
    pub async fn patch_settings(&self, patch: &Value) -> Result<Value, ApiError> {
        Ok(self
            .call(Method::PATCH, "/v1/me/settings", &[], Some(patch))
            .await?
            .1)
    }

    /// `GET /v1/threads/{id}/artifacts/{artifact_id}/url`: a signed URL for
    /// the artifact's bytes, made for this request.
    pub async fn artifact_url(&self, thread: Uuid, artifact: Uuid) -> Result<SignedUrl, ApiError> {
        self.typed::<_, Value>(
            Method::GET,
            &format!("/v1/threads/{thread}/artifacts/{artifact}/url"),
            &[],
            None,
        )
        .await
    }

    /// `POST /v1/threads/{id}/desktop/live-view`: starts the desktop if
    /// needed and answers a signed URL. Each call signs a new one.
    pub async fn live_view(&self, thread: Uuid) -> Result<LiveView, ApiError> {
        self.typed::<_, Value>(
            Method::POST,
            &format!("/v1/threads/{thread}/desktop/live-view"),
            &[],
            None,
        )
        .await
    }

    /// `POST /v1/threads/{id}/desktop/control`.
    pub async fn desktop_control(&self, thread: Uuid, holder: ControlHolder) -> Result<(), ApiError> {
        self.call(
            Method::POST,
            &format!("/v1/threads/{thread}/desktop/control"),
            &[],
            Some(&DesktopControl { holder }),
        )
        .await
        .map(|_| ())
    }

    /// `GET /v1/threads/{id}/files`: the workspace itself without `path`.
    pub async fn files(&self, thread: Uuid, path: Option<&str>) -> Result<FilesResult, ApiError> {
        let query: Vec<(&str, String)> = path.map(|p| ("path", p.to_owned())).into_iter().collect();
        self.typed::<_, Value>(Method::GET, &format!("/v1/threads/{thread}/files"), &query, None)
            .await
    }

    /// `GET /v1/threads/{id}/diff`.
    pub async fn diff(&self, thread: Uuid) -> Result<DiffResult, ApiError> {
        self.typed::<_, Value>(Method::GET, &format!("/v1/threads/{thread}/diff"), &[], None)
            .await
    }

    /// `GET /v1/threads/{id}/tasks`: the background tasks of the thread's
    /// machine.
    pub async fn tasks(&self, thread: Uuid) -> Result<TaskList, ApiError> {
        self.typed::<_, Value>(Method::GET, &format!("/v1/threads/{thread}/tasks"), &[], None)
            .await
    }

    /// `GET /v1/threads/{id}/tasks/{task_id}/output`: a slice of a task's
    /// log; the last `limit` bytes without `offset`.
    pub async fn task_output(
        &self,
        thread: Uuid,
        task: &str,
        offset: Option<u64>,
        limit: Option<u64>,
    ) -> Result<TaskOutput, ApiError> {
        let query: Vec<(&str, String)> = [("offset", offset), ("limit", limit)]
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k, v.to_string())))
            .collect();
        self.typed::<_, Value>(
            Method::GET,
            &format!("/v1/threads/{thread}/tasks/{}/output", path_segment(task)),
            &query,
            None,
        )
        .await
    }

    /// `POST /v1/threads/{id}/tasks/{task_id}/stop`. Stopping an ended task
    /// answers it as it is.
    pub async fn task_stop(&self, thread: Uuid, task: &str) -> Result<TaskStopped, ApiError> {
        self.typed::<_, Value>(
            Method::POST,
            &format!("/v1/threads/{thread}/tasks/{}/stop", path_segment(task)),
            &[],
            None,
        )
        .await
    }

    /// `GET /v1/secrets`: names and times; values are never returned.
    pub async fn secrets(&self) -> Result<SecretList, ApiError> {
        self.typed::<_, Value>(Method::GET, "/v1/secrets", &[], None)
            .await
    }

    /// `PUT /v1/secrets/{name}`. An upsert, so repeating it is safe.
    pub async fn put_secret(&self, name: &str, value: Secret) -> Result<(), ApiError> {
        self.call(
            Method::PUT,
            &format!("/v1/secrets/{name}"),
            &[],
            Some(&PutSecret { value }),
        )
        .await
        .map(|_| ())
    }

    /// `DELETE /v1/secrets/{name}`: 204 whether or not it existed.
    pub async fn delete_secret(&self, name: &str) -> Result<(), ApiError> {
        self.call::<Value>(Method::DELETE, &format!("/v1/secrets/{name}"), &[], None)
            .await
            .map(|_| ())
    }

    /// `GET /v1/github/install-url`: two new linking URLs, each a
    /// credential for ten minutes.
    pub async fn github_install_url(&self) -> Result<InstallUrl, ApiError> {
        self.typed::<_, Value>(Method::GET, "/v1/github/install-url", &[], None)
            .await
    }

    /// `GET /v1/github/repos`: the linked GitHub account and repositories.
    pub async fn github_repos(&self) -> Result<GithubRepos, ApiError> {
        self.typed::<_, Value>(Method::GET, "/v1/github/repos", &[], None)
            .await
    }

    /// `POST /v1/github/link`: finishes a linking with the code its page
    /// showed. 400 `invalid_request` for any code that does not work. A code
    /// works once, so after a lost answer a second request would be told the
    /// code is used although the account may be linked.
    pub async fn github_link(&self, code: Secret) -> Result<(), ApiError> {
        self.send_request(
            Repeat::Once,
            Method::POST,
            "/v1/github/link",
            &[],
            Some(&GithubLink { code }),
        )
        .await
        .map(|_| ())
    }

    /// `DELETE /v1/me`: 202 once the account's deletion has begun. The
    /// token must be fresh (403 `recent_sign_in_required` otherwise).
    pub async fn delete_me(&self) -> Result<StatusCode, ApiError> {
        self.call::<Value>(Method::DELETE, "/v1/me", &[], None)
            .await
            .map(|(status, _)| status)
    }

    /// `DELETE /v1/github/link`: 204 whether or not anything was linked.
    pub async fn github_unlink(&self) -> Result<(), ApiError> {
        self.call::<Value>(Method::DELETE, "/v1/github/link", &[], None)
            .await
            .map(|_| ())
    }

    /// The bytes behind a signed URL, and their `Content-Type`. The URL is
    /// its own credential: no token is sent with it.
    pub async fn download(&self, url: &SignedUrl) -> Result<(Vec<u8>, Option<String>), ApiError> {
        let response = self
            .http
            .get(url.url.expose())
            .send()
            .await
            .map_err(|e| ApiError::Transport(e.without_url().to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(ApiError::Server {
                status: status.as_u16(),
                code: "download_failed".to_owned(),
                message: "The storage refused the artifact's URL.".to_owned(),
            });
        }
        let mime = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = response
            .bytes()
            .await
            .map_err(|e| ApiError::Transport(e.without_url().to_string()))?;
        Ok((bytes.to_vec(), mime))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::AsyncReadExt as _;

    use super::*;

    /// A signed-in client of a control plane that takes every request and
    /// closes the connection without answering it, with the count of
    /// requests it took.
    async fn api_that_gets_no_answer(dir: &std::path::Path) -> (Api, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let url = Url::parse(&format!("http://{}", listener.local_addr().expect("address"))).expect("url");
        let taken = Arc::new(AtomicUsize::new(0));
        let counter = taken.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = [0u8; 4096];
                if stream.read(&mut request).await.is_ok_and(|n| n > 0) {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        let session = crate::session::Session {
            access_token: "nanode-dummy-access".to_owned(),
            refresh_token: "nanode-dummy-refresh".to_owned(),
            expires_at: chrono::Utc::now().timestamp() + 3600,
            user_id: Uuid::nil(),
            email: "someone@example.test".to_owned(),
        };
        let settings = crate::config::Settings::new(
            url.clone(),
            url.clone(),
            "nanode-dummy-publishable".to_owned(),
            dir.to_owned(),
        );
        std::fs::write(
            settings.session_path(),
            serde_json::to_vec(&session).expect("a session"),
        )
        .expect("session file");
        let http = reqwest::Client::new();
        let sessions = Sessions::load(&settings, http.clone()).expect("sessions");
        (Api::new(http, url, Arc::new(Mutex::new(sessions))), taken)
    }

    /// The server may have linked the account before its answer was lost:
    /// the code, spent, would then be refused.
    #[tokio::test]
    async fn a_link_code_is_sent_once_when_its_answer_is_lost() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let (api, taken) = api_that_gets_no_answer(dir.path()).await;
        let lost = api.github_link(Secret::new("nanode-dummy-code".to_owned())).await;
        assert!(matches!(lost, Err(ApiError::Transport(_))), "{lost:?}");
        assert_eq!(taken.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_repeatable_request_is_sent_again_when_its_answer_is_lost() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let (api, taken) = api_that_gets_no_answer(dir.path()).await;
        let lost = api.github_repos().await;
        assert!(matches!(lost, Err(ApiError::Transport(_))), "{lost:?}");
        assert_eq!(taken.load(Ordering::SeqCst), ATTEMPTS as usize);
    }

    /// Newcomer (11): an error from before the request, such as being
    /// signed out, is said once where `main` prints it with its causes.
    #[tokio::test]
    async fn signed_out_is_said_once() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let url = url::Url::parse("http://127.0.0.1:1").expect("url");
        let settings = crate::config::Settings::new(
            url.clone(),
            url,
            "nanode-dummy-publishable".to_owned(),
            dir.path().to_owned(),
        );
        let mut sessions =
            crate::session::Sessions::load(&settings, reqwest::Client::new()).expect("sessions");
        let error = sessions.access_token().await.unwrap_err();
        let printed = format!("{:#}", anyhow::Error::from(ApiError::from(error)));
        assert_eq!(printed, "not signed in: run `nanode login`");
        // Causes are kept, each once.
        let error = anyhow::anyhow!("the cause").context("what was being done");
        let printed = format!("{:#}", anyhow::Error::from(ApiError::from(error)));
        assert_eq!(printed, "what was being done: the cause");
    }

    /// A task id is one segment of the path, whatever it holds.
    #[test]
    fn a_task_id_is_one_path_segment() {
        assert_eq!(path_segment("t-abc_1.2~"), "t-abc_1.2~");
        assert_eq!(path_segment("a/b?c#d e%"), "a%2Fb%3Fc%23d%20e%25");
        let mut url = url::Url::parse("http://127.0.0.1:1").expect("url");
        url.set_path(&format!("/v1/threads/x/tasks/{}/output", path_segment("a/b%2F")));
        assert_eq!(url.path(), "/v1/threads/x/tasks/a%2Fb%252F/output");
    }
}
