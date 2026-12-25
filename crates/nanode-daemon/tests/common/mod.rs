//! Support for the tests that run the real daemon with the real Pi: an
//! in-test control plane speaking the daemon protocol with `nanode-proto`'s
//! types, a canned Anthropic SSE responder behind its model proxy route,
//! and a real git server (`git http-backend`) behind its git proxy route.
//! All three share one listener, as they share the control plane's URL.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use nanode_proto::capsule::Manifest;
use nanode_proto::daemon::{
    ApprovalRequestResult, CapsuleBeginResult, CapsuleCommitResult, ControlRequest, ControlToDaemon,
    DaemonCall, DaemonConfig, DaemonDelta, DaemonEvent, DaemonRequest, DaemonToControl, EventAck, GitUser,
    Hello, Input, InputKind, MissingBlob, PrOpenResult, Response as Res, Restore, RestoreDone, SecretValue,
    SecretsListResult, Status, Welcome,
};
use nanode_proto::{ErrorInfo, MessageMode, RepoProvider, RepoRef, Secret};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde_json::{Value, json};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::time::Instant;
use uuid::Uuid;

/// Generous: the machine running the tests may be busy, and Pi starts slowly.
pub const DEADLINE: Duration = Duration::from_secs(60);

/// The model id the control plane configures.
pub const MODEL: &str = "nanode-test-model";
/// A second model the thread may change to.
pub const OTHER_MODEL: &str = "nanode-other-model";

/// Lets a daemon that runs as root with no agent user run Pi as root, as
/// the local development provider does. Tests that run Pi as the test
/// process's own user pass it; it means nothing to a daemon that is not
/// root.
pub const ROOT_AGENT: (&str, &str) = ("NANODE_ALLOW_ROOT_AGENT", "1");

/// The repository root.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Pi's binary, or `None` (with a message saying the test is skipped) when
/// `harness/node_modules` is absent.
pub fn pi(test: &str) -> Option<PathBuf> {
    let bin = repo_root().join("harness/node_modules/.bin/pi");
    if bin.exists() {
        Some(bin)
    } else {
        eprintln!(
            "SKIPPED {test}: harness/node_modules is absent; run `npm ci --ignore-scripts` in harness/ to run the tests that need Pi"
        );
        None
    }
}

// ---- The model -----------------------------------------------------------

/// One canned model answer.
#[derive(Clone, Debug)]
pub enum Reply {
    /// Text, streamed in these parts, each after `delay`.
    Text(Vec<String>, Duration),
    /// A short text, then a call of `name` with `input`.
    Tool { name: String, input: Value },
    /// A short text, then these calls, in one message (Pi runs them in
    /// parallel).
    Tools(Vec<(String, Value)>),
    /// An HTTP error with this status and body.
    Error(u16, String),
}

/// The default script: the last user message decides.
///
/// - after a tool result: "Done."
/// - `BASH:<command>`: a `bash` call
/// - `PR:<title>`: an `open_pull_request` call
/// - `APPROVE:<summary>`: a `request_approval` call of kind `other`
/// - `PUSH:<details json>`: a `request_approval` of kind `push_default_branch`
/// - `SLOW`: text in many parts, 300 ms apart
/// - anything else: "Hello there."
pub fn default_reply(body: &Value) -> Reply {
    if last_is_tool_result(body) {
        return Reply::Text(vec!["Done.".into()], Duration::from_millis(5));
    }
    let text = last_user_text(body);
    let text = text.trim();
    if let Some(command) = text.strip_prefix("BASH:") {
        return Reply::Tool {
            name: "bash".into(),
            input: json!({ "command": command }),
        };
    }
    if let Some(title) = text.strip_prefix("PR:") {
        return Reply::Tool {
            name: "open_pull_request".into(),
            input: json!({ "title": title, "body": "The body." }),
        };
    }
    if let Some(summary) = text.strip_prefix("APPROVE:") {
        return Reply::Tool {
            name: "request_approval".into(),
            input: json!({ "kind": "other", "summary": summary, "details": {"why": "a test"} }),
        };
    }
    if let Some(details) = text.strip_prefix("PUSH:") {
        let details: Value = serde_json::from_str(details).unwrap_or(json!({}));
        return Reply::Tool {
            name: "request_approval".into(),
            input: json!({ "kind": "push_default_branch", "summary": "Push to main", "details": details }),
        };
    }
    if text.starts_with("SLOW") {
        let parts = (0..12).map(|i| format!("part{i} ")).collect();
        return Reply::Text(parts, Duration::from_millis(300));
    }
    Reply::Text(
        vec!["Hello".into(), " there".into(), ".".into()],
        Duration::from_millis(5),
    )
}

pub fn last_user_text(body: &Value) -> String {
    let Some(last) = body["messages"].as_array().and_then(|m| m.last()) else {
        return String::new();
    };
    match &last["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn last_is_tool_result(body: &Value) -> bool {
    body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_array())
        .is_some_and(|parts| parts.iter().any(|p| p["type"] == "tool_result"))
}

/// A request the model proxy route received.
#[derive(Clone, Debug)]
pub struct ModelRequest {
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

impl ModelRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn sse(event: &str, data: &Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

/// The answer as Anthropic's SSE stream: a list of (delay, chunk).
fn sse_chunks(n: u64, model: &str, reply: &Reply) -> Vec<(Duration, String)> {
    let mut out = Vec::new();
    let quick = Duration::from_millis(1);
    out.push((
        quick,
        sse(
            "message_start",
            &json!({"type": "message_start", "message": {
                "id": format!("msg_test_{n}"), "type": "message", "role": "assistant", "model": model,
                "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 100, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens": 1}
            }}),
        ),
    ));
    let text_block = |out: &mut Vec<(Duration, String)>, index: u32, parts: &[String], delay: Duration| {
        out.push((
            quick,
            sse(
                "content_block_start",
                &json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}),
            ),
        ));
        for part in parts {
            out.push((
                delay,
                sse(
                    "content_block_delta",
                    &json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": part}}),
                ),
            ));
        }
        out.push((
            quick,
            sse(
                "content_block_stop",
                &json!({"type": "content_block_stop", "index": index}),
            ),
        ));
    };
    let stop = match reply {
        Reply::Text(parts, delay) => {
            text_block(&mut out, 0, parts, *delay);
            "end_turn"
        }
        Reply::Tool { .. } | Reply::Tools(_) => {
            let calls: Vec<(String, String, Value)> = match reply {
                Reply::Tool { name, input } => vec![(format!("toolu_test_{n}"), name.clone(), input.clone())],
                Reply::Tools(calls) => calls
                    .iter()
                    .enumerate()
                    .map(|(i, (name, input))| (format!("toolu_test_{n}_{i}"), name.clone(), input.clone()))
                    .collect(),
                _ => Vec::new(),
            };
            text_block(&mut out, 0, &["Calling a tool.".to_owned()], quick);
            for (i, (id, name, input)) in calls.into_iter().enumerate() {
                let index = i + 1;
                out.push((
                    quick,
                    sse(
                        "content_block_start",
                        &json!({"type": "content_block_start", "index": index, "content_block": {
                            "type": "tool_use", "id": id, "name": name, "input": {}
                        }}),
                    ),
                ));
                out.push((
                    quick,
                    sse(
                        "content_block_delta",
                        &json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}),
                    ),
                ));
                out.push((
                    quick,
                    sse(
                        "content_block_stop",
                        &json!({"type": "content_block_stop", "index": index}),
                    ),
                ));
            }
            "tool_use"
        }
        Reply::Error(..) => unreachable!("errors are not streamed"),
    };
    out.push((
        quick,
        sse(
            "message_delta",
            &json!({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": null}, "usage": {"output_tokens": 7}}),
        ),
    ));
    out.push((quick, sse("message_stop", &json!({"type": "message_stop"}))));
    out
}

// ---- The control plane --------------------------------------------------

type Script = Arc<dyn Fn(&Value) -> Reply + Send + Sync>;

enum Out {
    Msg(Box<ControlToDaemon>),
    /// A binary frame (terminal input).
    Binary(Vec<u8>),
    Close(u16),
}

/// What the next `welcome` says beyond the defaults.
#[derive(Default)]
pub struct NextWelcome {
    pub closed_turn_id: Option<Uuid>,
    pub abort: Option<nanode_proto::daemon::Abort>,
    pub acked_event_n: Option<i64>,
    pub restore: Option<Restore>,
}

/// The capsule store: blobs by digest, behind signed-looking URLs on the
/// control plane's own listener, and the committed manifests.
#[derive(Default)]
struct Store {
    blobs: std::collections::HashMap<String, Vec<u8>>,
    /// Committed, each with its `n` (from 1).
    manifests: Vec<Manifest>,
    /// PUTs that stored a blob.
    puts: usize,
    /// Every PUT fails with 500.
    fail_puts: bool,
    /// Each PUT is answered this late.
    put_delay: Duration,
    /// GETs served.
    gets: usize,
    /// GETs that have arrived, answered or not.
    gets_asked: usize,
}

struct Inner {
    thread_id: Uuid,
    repo: Option<RepoRef>,
    git_root: PathBuf,
    connections: usize,
    link: Option<mpsc::UnboundedSender<Out>>,
    boot_id: Option<Uuid>,
    acked: i64,
    auto_ack: bool,
    /// Daemon connections are refused with 503 (the control plane is away).
    refuse: bool,
    /// Daemon connections refused that way.
    refused: usize,
    next_welcome: NextWelcome,
    token_n: u32,
    proxy_token: String,
    git_token: String,
    hellos: Vec<Hello>,
    bearers: Vec<String>,
    /// `(connection, event)`, every event received, resends included.
    events: Vec<(usize, DaemonEvent)>,
    /// The events acknowledged, each once: what a real control plane
    /// would have stored.
    taken: Vec<DaemonEvent>,
    deltas: Vec<(usize, DaemonDelta)>,
    statuses: Vec<(usize, Status)>,
    requests: Vec<DaemonRequest>,
    responses: Vec<Res>,
    unparsed: Vec<String>,
    model_requests: Vec<ModelRequest>,
    model_n: u64,
    script: Script,
    scripted: VecDeque<Reply>,
    git_auth: Vec<Option<String>>,
    next_control_req: u64,
    approval_ids: std::collections::HashMap<String, Uuid>,
    limits: serde_json::Map<String, Value>,
    store: Store,
    restore_dones: Vec<RestoreDone>,
    /// What `secrets.list` answers: the secrets, or a failure.
    secrets: Option<Vec<(String, String)>>,
    /// While set, answers to `secrets.list` are kept here, made with the
    /// secrets of the moment the request came, instead of sent.
    held_secrets: Option<Vec<Res>>,
    /// Terminal output frames: `(connection, number, bytes)`.
    frames: Vec<(usize, u32, Vec<u8>)>,
    /// What `thread.start` answers when set: a refusal.
    thread_refusal: Option<ErrorInfo>,
    /// The threads `thread.start` started, in order.
    started_threads: Vec<Uuid>,
    /// `thread.start` gets no answer.
    hold_threads: bool,
    /// The thread's harness (`welcome.config.harness`).
    harness: nanode_proto::Harness,
    /// What `claude_plan.get` answers.
    claude_plan: nanode_proto::daemon::ClaudePlanGetResult,
}

/// The in-test control plane.
#[derive(Clone)]
pub struct Cp {
    pub addr: SocketAddr,
    inner: Arc<Mutex<Inner>>,
    /// While false, the control plane reads nothing from the daemon (a
    /// slow reader).
    reading: Arc<tokio::sync::watch::Sender<bool>>,
    /// Whether blob downloads are answered.
    answering_gets: Arc<tokio::sync::watch::Sender<bool>>,
}

fn lock(m: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Cp {
    /// Serves on a fresh port. `git_root` holds bare repositories at
    /// `<owner>/<name>.git`.
    pub async fn start(git_root: &Path) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let cp = Cp {
            addr,
            inner: Arc::new(Mutex::new(Inner {
                thread_id: Uuid::new_v4(),
                repo: None,
                git_root: git_root.to_path_buf(),
                connections: 0,
                link: None,
                boot_id: None,
                acked: 0,
                auto_ack: true,
                refuse: false,
                refused: 0,
                next_welcome: NextWelcome::default(),
                token_n: 0,
                proxy_token: String::new(),
                git_token: String::new(),
                hellos: Vec::new(),
                bearers: Vec::new(),
                events: Vec::new(),
                taken: Vec::new(),
                deltas: Vec::new(),
                statuses: Vec::new(),
                requests: Vec::new(),
                responses: Vec::new(),
                unparsed: Vec::new(),
                model_requests: Vec::new(),
                model_n: 0,
                script: Arc::new(default_reply),
                scripted: VecDeque::new(),
                git_auth: Vec::new(),
                next_control_req: 1,
                approval_ids: std::collections::HashMap::new(),
                limits: serde_json::Map::new(),
                store: Store::default(),
                restore_dones: Vec::new(),
                secrets: Some(Vec::new()),
                held_secrets: None,
                frames: Vec::new(),
                thread_refusal: None,
                started_threads: Vec::new(),
                hold_threads: false,
                harness: nanode_proto::Harness::Pi,
                claude_plan: nanode_proto::daemon::ClaudePlanGetResult {
                    token: None,
                    resets_at: None,
                    user_key: false,
                    connected_at: None,
                },
            })),
            reading: Arc::new(tokio::sync::watch::channel(true).0),
            answering_gets: Arc::new(tokio::sync::watch::channel(true).0),
        };
        let app = Router::new()
            .route("/v1/daemon/ws", get(upgrade))
            .route("/v1/proxy/anthropic/v1/messages", post(model))
            .route("/v1/git/github/{*rest}", any(git))
            .route("/store/{key}", get(blob_get).put(blob_put))
            .with_state(cp.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        cp
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn thread_id(&self) -> Uuid {
        lock(&self.inner).thread_id
    }

    pub fn set_repo(&self, owner: &str, name: &str, base: &str) {
        lock(&self.inner).repo = Some(RepoRef {
            provider: RepoProvider::Github,
            owner: owner.into(),
            name: name.into(),
            base_branch: Some(base.into()),
        });
    }

    /// The thread runs Claude Code (from the next `welcome`).
    pub fn set_harness(&self, harness: nanode_proto::Harness) {
        lock(&self.inner).harness = harness;
    }

    /// What `claude_plan.get` answers from now on.
    pub fn set_claude_plan(&self, plan: nanode_proto::daemon::ClaudePlanGetResult) {
        lock(&self.inner).claude_plan = plan;
    }

    pub fn set_auto_ack(&self, on: bool) {
        lock(&self.inner).auto_ack = on;
    }

    /// Acknowledges every event of this boot received on the current
    /// connection so far, as taken.
    pub fn ack_all(&self) {
        let mut inner = lock(&self.inner);
        let conn = inner.connections;
        let fresh: Vec<DaemonEvent> = inner
            .events
            .iter()
            .filter(|(c, e)| *c == conn && e.n > inner.acked)
            .map(|(_, e)| e.clone())
            .collect();
        let Some(n) = fresh.iter().map(|e| e.n).max() else {
            return;
        };
        let mut by_n = std::collections::BTreeMap::new();
        for e in fresh {
            by_n.insert(e.n, e);
        }
        inner.taken.extend(by_n.into_values());
        inner.acked = n;
        if let Some(link) = &inner.link {
            let _ = link.send(Out::Msg(Box::new(ControlToDaemon::EventAck(EventAck {
                n,
                seq: Some(n),
            }))));
        }
    }

    /// While on, daemon connections are refused with 503.
    pub fn set_refuse(&self, on: bool) {
        lock(&self.inner).refuse = on;
    }

    /// Daemon connections refused so far.
    pub fn refused(&self) -> usize {
        lock(&self.inner).refused
    }

    pub fn set_next_welcome(&self, next: NextWelcome) {
        lock(&self.inner).next_welcome = next;
    }

    /// `welcome.config.limits` from the next connection on.
    pub fn set_limits(&self, limits: serde_json::Map<String, Value>) {
        lock(&self.inner).limits = limits;
    }

    /// While on, every blob upload fails with 500.
    pub fn set_fail_puts(&self, on: bool) {
        lock(&self.inner).store.fail_puts = on;
    }

    /// Each blob upload is answered this late.
    pub fn set_put_delay(&self, delay: Duration) {
        lock(&self.inner).store.put_delay = delay;
    }

    /// While on, blob downloads arrive but are not answered.
    pub fn hold_gets(&self, on: bool) {
        self.answering_gets.send_replace(!on);
    }

    /// Blob downloads that have arrived, answered or not.
    pub fn gets_asked(&self) -> usize {
        lock(&self.inner).store.gets_asked
    }

    /// Blob downloads served.
    pub fn gets(&self) -> usize {
        lock(&self.inner).store.gets
    }

    /// The committed manifests, each with its `n`.
    pub fn manifests(&self) -> Vec<Manifest> {
        lock(&self.inner).store.manifests.clone()
    }

    /// Uploads that stored a blob.
    pub fn puts(&self) -> usize {
        lock(&self.inner).store.puts
    }

    /// A stored blob.
    pub fn blob(&self, digest: &str) -> Option<Vec<u8>> {
        lock(&self.inner).store.blobs.get(digest).cloned()
    }

    /// Replaces a stored blob's bytes (to corrupt it).
    pub fn set_blob(&self, digest: &str, bytes: Vec<u8>) {
        lock(&self.inner).store.blobs.insert(digest.to_owned(), bytes);
    }

    /// `welcome.restore` for committed capsule `n`, with a GET URL per blob.
    pub fn restore_of(&self, n: i64) -> Restore {
        let inner = lock(&self.inner);
        let manifest = inner
            .store
            .manifests
            .iter()
            .find(|m| m.n == Some(n))
            .cloned()
            .expect("a committed capsule");
        let blobs = manifest
            .blob_refs()
            .into_iter()
            .map(|r| {
                (
                    r.clone(),
                    Secret::new(format!("http://{}/store/{}", self.addr, r.digest().as_str())),
                )
            })
            .collect();
        Restore { manifest, blobs }
    }

    /// The `restore.done` messages received.
    pub fn restore_dones(&self) -> Vec<RestoreDone> {
        lock(&self.inner).restore_dones.clone()
    }

    /// The `capsule.write` answers, by request id.
    pub fn response_to(&self, id: u64) -> Option<Res> {
        lock(&self.inner).responses.iter().find(|r| r.id == id).cloned()
    }

    /// Forgets a stored blob (as verification does with a bad one).
    pub fn remove_blob(&self, digest: &str) {
        lock(&self.inner).store.blobs.remove(digest);
    }

    /// Sends `capsule.write` and returns its request id.
    pub fn capsule_write(&self) -> u64 {
        self.capsule_write_for(nanode_proto::daemon::CapsuleWriteReason::Manual)
    }

    /// Sends `capsule.write` with `reason` and returns its request id.
    pub fn capsule_write_for(&self, reason: nanode_proto::daemon::CapsuleWriteReason) -> u64 {
        self.request(nanode_proto::daemon::ControlCall::CapsuleWrite(
            nanode_proto::daemon::CapsuleWrite { reason },
        ))
    }

    /// Waits for the answer to request `id`.
    pub async fn wait_response(&self, id: u64) -> Res {
        self.wait(&format!("the answer to request {id}"), |cp| cp.response_to(id))
            .await
    }

    /// Answers model calls with `f` from now on (after the replies pushed).
    pub fn set_script(&self, f: impl Fn(&Value) -> Reply + Send + Sync + 'static) {
        lock(&self.inner).script = Arc::new(f);
    }

    /// `thread.start` is refused with this from now on (`None`: it starts
    /// a thread).
    pub fn set_thread_refusal(&self, refusal: Option<ErrorInfo>) {
        lock(&self.inner).thread_refusal = refusal;
    }

    /// Leaves `thread.start` unanswered (`true`), or answers it.
    pub fn set_thread_hold(&self, hold: bool) {
        lock(&self.inner).hold_threads = hold;
    }

    /// The threads `thread.start` started, in order.
    pub fn started_threads(&self) -> Vec<Uuid> {
        lock(&self.inner).started_threads.clone()
    }

    /// Answers the next model calls with these replies, before the script.
    pub fn push_replies(&self, replies: impl IntoIterator<Item = Reply>) {
        lock(&self.inner).scripted.extend(replies);
    }

    pub fn proxy_token(&self) -> String {
        lock(&self.inner).proxy_token.clone()
    }

    pub fn git_token(&self) -> String {
        lock(&self.inner).git_token.clone()
    }

    /// Every token handed out so far: the strings that must never leak.
    pub fn all_token_prefixes() -> [&'static str; 3] {
        ["tok-session-", "tok-proxy-", "tok-git-"]
    }

    fn send(&self, msg: ControlToDaemon) {
        let link = lock(&self.inner).link.clone();
        link.expect("a daemon is connected")
            .send(Out::Msg(Box::new(msg)))
            .expect("the connection is open");
    }

    pub fn input(&self, seq: i64, mode: MessageMode, text: &str) {
        self.send(ControlToDaemon::Input(Input {
            seq,
            kind: InputKind::Message,
            mode,
            text: text.into(),
            source: None,
        }));
    }

    /// Sends `config`: the thread's model changed.
    pub fn config(&self, model: &str) {
        self.send(ControlToDaemon::Config(nanode_proto::daemon::ConfigChange {
            model: model.into(),
        }));
    }

    pub fn abort(&self, through: i64) {
        self.send(ControlToDaemon::Abort(nanode_proto::daemon::Abort {
            reason: nanode_proto::AbortReason::User,
            through_input_seq: through,
        }));
    }

    pub fn resolve(&self, approval_id: Uuid, decision: nanode_proto::ApprovalDecision) {
        self.send(ControlToDaemon::ApprovalResolved(
            nanode_proto::daemon::ApprovalResolution {
                approval_id,
                decision,
            },
        ));
    }

    /// Sends a control-plane request.
    pub fn request(&self, call: nanode_proto::daemon::ControlCall) -> u64 {
        let id = {
            let mut inner = lock(&self.inner);
            inner.next_control_req += 1;
            inner.next_control_req
        };
        self.send(ControlToDaemon::Req(ControlRequest { id, call }));
        id
    }

    /// What `secrets.list` answers from now on; `None` fails it.
    pub fn set_secrets(&self, secrets: Option<&[(&str, &str)]>) {
        lock(&self.inner).secrets = secrets.map(|s| {
            s.iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                .collect()
        });
    }

    /// Keeps the answers to `secrets.list` from now on, until
    /// [`Cp::release_secrets`].
    pub fn hold_secrets(&self) {
        lock(&self.inner).held_secrets.get_or_insert_with(Vec::new);
    }

    /// Sends the answers kept since [`Cp::hold_secrets`], and answers at
    /// once again.
    pub fn release_secrets(&self) {
        let held = lock(&self.inner).held_secrets.take().unwrap_or_default();
        for res in held {
            self.send(ControlToDaemon::Res(res));
        }
    }

    /// Sends `secrets.changed`.
    pub fn secrets_changed(&self) {
        self.send(ControlToDaemon::SecretsChanged(nanode_proto::Empty {}));
    }

    /// Sends a terminal input frame for `number`.
    pub fn send_input(&self, number: u32, data: &[u8]) {
        let frame = nanode_proto::daemon::DaemonFrame {
            kind: nanode_proto::frame::FrameKind::Input,
            number,
            data: data.to_vec(),
        };
        if let Some(link) = lock(&self.inner).link.clone() {
            let _ = link.send(Out::Binary(frame.encode()));
        }
    }

    /// Everything terminal number `number` got on connection `connection`.
    pub fn output_on(&self, connection: usize, number: u32) -> Vec<u8> {
        lock(&self.inner)
            .frames
            .iter()
            .filter(|(c, n, _)| *c == connection && *n == number)
            .flat_map(|(_, _, d)| d.iter().copied())
            .collect()
    }

    /// Everything terminal number `number` got on the newest connection.
    pub fn output(&self, number: u32) -> String {
        let connection = self.connections();
        String::from_utf8_lossy(&self.output_on(connection, number)).into_owned()
    }

    /// The bytes of every output frame received.
    pub fn output_bytes(&self) -> usize {
        lock(&self.inner).frames.iter().map(|(_, _, d)| d.len()).sum()
    }

    /// Waits until number `number`'s output holds `needle`; returns it.
    pub async fn wait_output(&self, number: u32, needle: &str) -> String {
        self.wait(&format!("{needle:?} on terminal number {number}"), |cp| {
            Some(cp.output(number)).filter(|o| o.contains(needle))
        })
        .await
    }

    /// Stops or starts reading what the daemon sends.
    pub fn set_reading(&self, on: bool) {
        self.reading.send_replace(on);
    }

    /// `term.open`, answered.
    pub async fn term_open(
        &self,
        terminal_id: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<nanode_proto::daemon::TermOpenResult, ErrorInfo> {
        let id = self.request(nanode_proto::daemon::ControlCall::TermOpen(
            nanode_proto::daemon::TermOpen {
                terminal_id: terminal_id.map(str::to_owned),
                cols,
                rows,
            },
        ));
        let res = self.wait_response(id).await;
        match res.error {
            Some(e) => Err(e),
            None => Ok(serde_json::from_value(res.result.expect("a result")).expect("term.open result")),
        }
    }

    /// A `term.*` request other than `term.open`, answered.
    pub async fn term_request(&self, call: nanode_proto::daemon::ControlCall) -> Res {
        let id = self.request(call);
        self.wait_response(id).await
    }

    /// Closes the current connection with `code`.
    pub fn close(&self, code: u16) {
        if let Some(link) = lock(&self.inner).link.take() {
            let _ = link.send(Out::Close(code));
        }
    }

    pub fn connections(&self) -> usize {
        lock(&self.inner).connections
    }

    pub fn hellos(&self) -> Vec<Hello> {
        lock(&self.inner).hellos.clone()
    }

    pub fn bearers(&self) -> Vec<String> {
        lock(&self.inner).bearers.clone()
    }

    pub fn events(&self) -> Vec<DaemonEvent> {
        lock(&self.inner).events.iter().map(|(_, e)| e.clone()).collect()
    }

    pub fn events_on(&self, connection: usize) -> Vec<DaemonEvent> {
        lock(&self.inner)
            .events
            .iter()
            .filter(|(c, _)| *c == connection)
            .map(|(_, e)| e.clone())
            .collect()
    }

    /// The events the control plane acknowledged, each once, in order.
    pub fn taken(&self) -> Vec<DaemonEvent> {
        lock(&self.inner).taken.clone()
    }

    pub fn deltas(&self) -> Vec<DaemonDelta> {
        lock(&self.inner).deltas.iter().map(|(_, d)| d.clone()).collect()
    }

    pub fn deltas_on(&self, connection: usize) -> Vec<DaemonDelta> {
        lock(&self.inner)
            .deltas
            .iter()
            .filter(|(c, _)| *c == connection)
            .map(|(_, d)| d.clone())
            .collect()
    }

    pub fn statuses(&self) -> Vec<Status> {
        lock(&self.inner)
            .statuses
            .iter()
            .map(|(_, s)| s.clone())
            .collect()
    }

    pub fn statuses_on(&self, connection: usize) -> Vec<Status> {
        lock(&self.inner)
            .statuses
            .iter()
            .filter(|(c, _)| *c == connection)
            .map(|(_, s)| s.clone())
            .collect()
    }

    pub fn requests(&self) -> Vec<DaemonRequest> {
        lock(&self.inner).requests.clone()
    }

    pub fn responses(&self) -> Vec<Res> {
        lock(&self.inner).responses.clone()
    }

    pub fn unparsed(&self) -> Vec<String> {
        lock(&self.inner).unparsed.clone()
    }

    pub fn model_requests(&self) -> Vec<ModelRequest> {
        lock(&self.inner).model_requests.clone()
    }

    /// The approval id the control plane gave a request's key.
    pub fn approval_id(&self, req: &DaemonRequest) -> Uuid {
        lock(&self.inner).approval_ids[&req.key]
    }

    pub fn git_auth(&self) -> Vec<Option<String>> {
        lock(&self.inner).git_auth.clone()
    }

    /// Waits until `f` gives `Some`.
    pub async fn wait<T>(&self, what: &str, mut f: impl FnMut(&Cp) -> Option<T>) -> T {
        let until = Instant::now() + DEADLINE;
        loop {
            if let Some(v) = f(self) {
                return v;
            }
            if Instant::now() > until {
                panic!("timed out waiting for {what}");
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// The first event of `event_type` (after `skip` of them) whose data
    /// matches `pred`.
    pub async fn wait_event(&self, event_type: &str, pred: impl Fn(&DaemonEvent) -> bool) -> DaemonEvent {
        self.wait(&format!("a {event_type} event"), |cp| {
            cp.events()
                .into_iter()
                .find(|e| e.event_type == event_type && pred(e))
        })
        .await
    }

    /// The `n`-th (from 0) `event_type` event, distinct by `n`.
    pub async fn wait_nth(&self, event_type: &str, nth: usize) -> DaemonEvent {
        self.wait(&format!("{event_type} #{nth}"), |cp| {
            unique(cp.events())
                .into_iter()
                .filter(|e| e.event_type == event_type)
                .nth(nth)
        })
        .await
    }

    pub async fn wait_status(&self, pred: impl Fn(&Status) -> bool) -> Status {
        self.wait("a status", |cp| cp.statuses().into_iter().rev().find(|s| pred(s)))
            .await
    }

    pub async fn wait_request(&self, method: &str, nth: usize) -> DaemonRequest {
        self.wait(&format!("{method} request #{nth}"), |cp| {
            cp.requests()
                .into_iter()
                .filter(|r| r.call.tag() == method)
                .nth(nth)
        })
        .await
    }
}

/// Events by `n`, each once (the last copy received), in `n` order. Only
/// right within one `boot_id`.
pub fn unique(events: Vec<DaemonEvent>) -> Vec<DaemonEvent> {
    let mut by_n = std::collections::BTreeMap::new();
    for e in events {
        by_n.insert(e.n, e);
    }
    by_n.into_values().collect()
}

async fn upgrade(State(cp): State<Cp>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    {
        let mut inner = lock(&cp.inner);
        if inner.refuse {
            inner.refused += 1;
            return (StatusCode::SERVICE_UNAVAILABLE, "away").into_response();
        }
    }
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_owned();
    ws.on_upgrade(move |socket| serve(cp, socket, bearer))
}

async fn serve(cp: Cp, socket: WebSocket, bearer: String) {
    let (mut sink, mut stream) = socket.split();
    // `hello` first.
    let hello = loop {
        match stream.next().await {
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<DaemonToControl>(&text) {
                Ok(DaemonToControl::Hello(h)) => break h,
                _ => {
                    lock(&cp.inner).unparsed.push(text.to_string());
                    return;
                }
            },
            Some(Ok(_)) => {}
            _ => return,
        }
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<Out>();
    let (welcome, conn) = {
        let mut inner = lock(&cp.inner);
        inner.connections += 1;
        let conn = inner.connections;
        inner.bearers.push(bearer);
        if inner.boot_id != Some(hello.boot_id) {
            inner.boot_id = Some(hello.boot_id);
            inner.acked = 0;
        }
        inner.token_n += 1;
        let n = inner.token_n;
        inner.proxy_token = format!("tok-proxy-{n}");
        inner.git_token = format!("tok-git-{n}");
        let next = std::mem::take(&mut inner.next_welcome);
        if let Some(acked) = next.acked_event_n {
            inner.acked = acked;
        }
        let welcome = Welcome {
            protocol: 1,
            thread_id: inner.thread_id,
            session_token: Secret::new(format!("tok-session-{n}")),
            proxy_token: Secret::new(inner.proxy_token.clone()),
            git_token: Secret::new(inner.git_token.clone()),
            acked_event_n: inner.acked,
            closed_turn_id: next.closed_turn_id,
            resolved_approvals: Vec::new(),
            abort: next.abort,
            config: DaemonConfig {
                model: MODEL.into(),
                models: vec![MODEL.into(), OTHER_MODEL.into()],
                model_providers: Default::default(),
                repo: inner.repo.clone(),
                limits: inner.limits.clone(),
                git_user: GitUser {
                    name: "Nanode Test".into(),
                    email: "agent@nanode.test".into(),
                },
                git_proxy_url: format!("http://{}/v1/git/github/", cp.addr),
                harness: inner.harness.clone(),
            },
            restore: next.restore,
        };
        inner.hellos.push(hello);
        inner.link = Some(tx.clone());
        (welcome, conn)
    };
    let text = serde_json::to_string(&ControlToDaemon::Welcome(welcome)).expect("welcome");
    if sink.send(Message::text(text)).await.is_err() {
        return;
    }
    let writer = tokio::spawn(async move {
        while let Some(out) = rx.recv().await {
            match out {
                Out::Msg(msg) => {
                    let text = serde_json::to_string(&msg).expect("json");
                    if sink.send(Message::text(text)).await.is_err() {
                        return;
                    }
                }
                Out::Binary(bytes) => {
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        return;
                    }
                }
                Out::Close(code) => {
                    let _ = sink
                        .send(Message::Close(Some(CloseFrame {
                            code,
                            reason: "test".into(),
                        })))
                        .await;
                    return;
                }
            }
        }
    });
    let mut reading = cp.reading.subscribe();
    loop {
        if reading.wait_for(|on| *on).await.is_err() {
            break;
        }
        let Some(Ok(msg)) = stream.next().await else {
            break;
        };
        let text = match msg {
            Message::Text(text) => text,
            Message::Binary(bytes) => {
                if let Ok(frame) = nanode_proto::daemon::DaemonFrame::decode(&bytes) {
                    lock(&cp.inner).frames.push((conn, frame.number, frame.data));
                }
                continue;
            }
            _ => continue,
        };
        let parsed = match serde_json::from_str::<DaemonToControl>(&text) {
            Ok(p) => p,
            Err(_) => {
                lock(&cp.inner).unparsed.push(text.to_string());
                continue;
            }
        };
        let mut inner = lock(&cp.inner);
        match parsed {
            DaemonToControl::Event(event) => {
                if event.parse().is_err() {
                    inner.unparsed.push(text.to_string());
                }
                let n = event.n;
                inner.events.push((conn, event.clone()));
                if inner.auto_ack {
                    if n > inner.acked {
                        inner.taken.push(event);
                    }
                    inner.acked = inner.acked.max(n);
                    let _ = tx.send(Out::Msg(Box::new(ControlToDaemon::EventAck(EventAck {
                        n,
                        seq: Some(n),
                    }))));
                }
            }
            DaemonToControl::Delta(d) => inner.deltas.push((conn, d)),
            DaemonToControl::Status(s) => inner.statuses.push((conn, s)),
            DaemonToControl::Res(r) => inner.responses.push(r),
            DaemonToControl::Req(req) => {
                let answer = match &req.call {
                    DaemonCall::PrOpen(_) => Res::success(
                        req.id,
                        &PrOpenResult {
                            url: "https://github.com/o/r/pull/7".into(),
                            number: 7,
                        },
                    )
                    .expect("json"),
                    DaemonCall::ApprovalRequest(_) => {
                        // The same key always gets the same approval.
                        let id = *inner
                            .approval_ids
                            .entry(req.key.clone())
                            .or_insert_with(Uuid::new_v4);
                        Res::success(req.id, &ApprovalRequestResult { approval_id: id }).expect("json")
                    }
                    DaemonCall::CapsuleBegin(begin) => {
                        let missing = begin
                            .blobs
                            .iter()
                            .filter(|b| !inner.store.blobs.contains_key(b.sha256.as_str()))
                            .map(|b| MissingBlob {
                                sha256: b.sha256.clone(),
                                put_url: Secret::new(format!(
                                    "http://{}/store/{}",
                                    cp.addr,
                                    b.sha256.as_str()
                                )),
                            })
                            .collect();
                        Res::success(req.id, &CapsuleBeginResult { missing }).expect("json")
                    }
                    DaemonCall::CapsuleCommit(commit) => {
                        let absent = commit
                            .manifest
                            .blob_refs()
                            .into_iter()
                            .find(|r| !inner.store.blobs.contains_key(r.digest().as_str()));
                        match absent {
                            Some(r) => Res::failure(
                                req.id,
                                ErrorInfo::new(
                                    "blob_missing",
                                    format!("{} was not uploaded", r.digest().as_str()),
                                ),
                            ),
                            None => {
                                let n = i64::try_from(inner.store.manifests.len()).expect("fits") + 1;
                                let mut manifest = commit.manifest.clone();
                                manifest.n = Some(n);
                                inner.store.manifests.push(manifest);
                                Res::success(req.id, &CapsuleCommitResult { capsule_n: n }).expect("json")
                            }
                        }
                    }
                    DaemonCall::SecretsList(_) => match &inner.secrets {
                        Some(secrets) => Res::success(
                            req.id,
                            &SecretsListResult {
                                secrets: secrets
                                    .iter()
                                    .map(|(name, value)| SecretValue {
                                        name: name.clone(),
                                        value: Secret::new(value.clone()),
                                    })
                                    .collect(),
                            },
                        )
                        .expect("json"),
                        None => Res::failure(req.id, ErrorInfo::new("internal", "the store is away")),
                    },
                    DaemonCall::ClaudePlanGet(_) => Res::success(req.id, &inner.claude_plan).expect("json"),
                    // Never sent (below).
                    DaemonCall::ThreadStart(_) if inner.hold_threads => Res::done(req.id),
                    DaemonCall::ThreadStart(_) => match inner.thread_refusal.clone() {
                        Some(e) => Res::failure(req.id, e),
                        None => {
                            let thread_id = Uuid::new_v4();
                            inner.started_threads.push(thread_id);
                            Res::success(req.id, &nanode_proto::daemon::ThreadStartResult { thread_id })
                                .expect("json")
                        }
                    },
                    _ => Res::done(req.id),
                };
                let held = matches!(req.call, DaemonCall::SecretsList(_)) && inner.held_secrets.is_some();
                let unanswered = matches!(req.call, DaemonCall::ThreadStart(_)) && inner.hold_threads;
                inner.requests.push(req);
                if unanswered {
                    continue;
                }
                match inner.held_secrets.as_mut().filter(|_| held) {
                    Some(kept) => kept.push(answer),
                    None => {
                        let _ = tx.send(Out::Msg(Box::new(ControlToDaemon::Res(answer))));
                    }
                }
            }
            DaemonToControl::RestoreDone(done) => inner.restore_dones.push(done),
            DaemonToControl::Hello(_) | DaemonToControl::Unknown { .. } => {
                inner.unparsed.push(text.to_string());
            }
        }
    }
    writer.abort();
    let mut inner = lock(&cp.inner);
    if inner.connections == conn {
        inner.link = None;
    }
}

async fn model(State(cp): State<Cp>, headers: HeaderMap, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (reply, n, model) = {
        let mut inner = lock(&cp.inner);
        inner.model_requests.push(ModelRequest {
            headers: headers
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                .collect(),
            body: body.clone(),
        });
        inner.model_n += 1;
        let reply = match inner.scripted.pop_front() {
            Some(reply) => reply,
            None => (inner.script)(&body),
        };
        (
            reply,
            inner.model_n,
            body["model"].as_str().unwrap_or(MODEL).to_owned(),
        )
    };
    if let Reply::Error(status, text) = &reply {
        return Response::builder()
            .status(*status)
            .header("content-type", "application/json")
            .body(Body::from(text.clone()))
            .expect("response");
    }
    let chunks = sse_chunks(n, &model, &reply);
    let stream = futures_util::stream::unfold(chunks.into_iter(), |mut it| async move {
        let (delay, chunk) = it.next()?;
        tokio::time::sleep(delay).await;
        Some((Ok::<_, std::io::Error>(Bytes::from(chunk)), it))
    });
    Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Body::from_stream(stream))
        .expect("response")
}

/// A signed PUT URL: stores the body under its digest when the body hashes
/// to it.
async fn blob_put(State(cp): State<Cp>, UrlPath(key): UrlPath<String>, body: Bytes) -> Response {
    let (fail, delay) = {
        let inner = lock(&cp.inner);
        (inner.store.fail_puts, inner.store.put_delay)
    };
    tokio::time::sleep(delay).await;
    if fail {
        return (StatusCode::INTERNAL_SERVER_ERROR, "the store is failing").into_response();
    }
    let digest = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&body));
    if digest != key {
        return (StatusCode::BAD_REQUEST, "the body does not hash to the key").into_response();
    }
    let mut inner = lock(&cp.inner);
    inner.store.blobs.insert(key, body.to_vec());
    inner.store.puts += 1;
    StatusCode::OK.into_response()
}

/// A signed GET URL.
async fn blob_get(State(cp): State<Cp>, UrlPath(key): UrlPath<String>) -> Response {
    lock(&cp.inner).store.gets_asked += 1;
    // The sender lives as long as `cp`, so this waits for the answer only.
    let _ = cp.answering_gets.subscribe().wait_for(|on| *on).await;
    let mut inner = lock(&cp.inner);
    inner.store.gets += 1;
    match inner.store.blobs.get(&key) {
        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
        None => (StatusCode::NOT_FOUND, "no such blob").into_response(),
    }
}

/// The git proxy route: HTTP Basic `x-nanode` and the current git token,
/// then `git http-backend`.
async fn git(
    State(cp): State<Cp>,
    UrlPath(rest): UrlPath<String>,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let (token, root) = {
        let mut inner = lock(&cp.inner);
        inner.git_auth.push(auth.clone());
        (inner.git_token.clone(), inner.git_root.clone())
    };
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("x-nanode:{token}"))
    );
    if auth.as_deref() != Some(expected.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            [("www-authenticate", "Basic realm=\"nanode\"")],
            "unauthorized",
        )
            .into_response();
    }
    let mut cmd = Command::new("git");
    cmd.arg("http-backend")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_PROJECT_ROOT", &root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("PATH_INFO", format!("/{rest}"))
        .env("REQUEST_METHOD", method.as_str())
        .env("QUERY_STRING", query.unwrap_or_default())
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("REMOTE_USER", "x-nanode")
        .env("REMOTE_ADDR", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(ct) = headers.get("content-type").and_then(|v| v.to_str().ok()) {
        cmd.env("CONTENT_TYPE", ct);
    }
    if let Some(p) = headers.get("git-protocol").and_then(|v| v.to_str().ok()) {
        cmd.env("GIT_PROTOCOL", p);
    }
    let mut child = cmd.spawn().expect("git http-backend");
    let mut stdin = child.stdin.take().expect("stdin");
    let feed = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let _ = stdin.write_all(&body).await;
    });
    let out = child.wait_with_output().await.expect("http-backend output");
    let _ = feed.await;
    let raw = out.stdout;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4))
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)));
    let Some((at, sep)) = split else {
        return (StatusCode::BAD_GATEWAY, "bad CGI output").into_response();
    };
    let head = String::from_utf8_lossy(&raw[..at]).into_owned();
    let mut builder = Response::builder().status(200);
    for line in head.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("status") {
            let code: u16 = value
                .split(' ')
                .next()
                .and_then(|c| c.parse().ok())
                .unwrap_or(500);
            builder = builder.status(code);
        } else {
            builder = builder.header(name, value);
        }
    }
    builder
        .body(Body::from(raw[at + sep..].to_vec()))
        .expect("response")
}

/// A bare repository `<root>/<owner>/<name>.git` with one commit on `main`
/// holding `README.md`.
pub fn make_repo(root: &Path, owner: &str, name: &str) {
    let bare = root.join(owner).join(format!("{name}.git"));
    let work = root.join(format!("{owner}-{name}-work"));
    std::fs::create_dir_all(&work).expect("work dir");
    let run = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@nanode.test")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@nanode.test")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&work, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(work.join("README.md"), "hello from the test repository\n").expect("readme");
    run(&work, &["add", "README.md"]);
    run(&work, &["commit", "--quiet", "-m", "first"]);
    std::fs::create_dir_all(root.join(owner)).expect("owner dir");
    run(
        root,
        &[
            "clone",
            "--quiet",
            "--bare",
            work.to_str().expect("utf-8"),
            bare.to_str().expect("utf-8"),
        ],
    );
}

// ---- The daemon -----------------------------------------------------------

/// A temporary sandbox: `NANODE_HOME`, a workspace, a boot file path and a
/// `HOME`, with the daemon's logs printed when a test fails.
pub struct Sandbox {
    pub tmp: tempfile::TempDir,
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub boot: PathBuf,
    pub user_home: PathBuf,
    pub git_root: PathBuf,
    pub pi_bin: PathBuf,
    spawned: usize,
}

impl Sandbox {
    pub fn new(pi_bin: PathBuf) -> Self {
        let tmp = tempfile::tempdir().expect("temporary directory");
        // Reachable by an unprivileged agent user.
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
        let user_home = tmp.path().join("user-home");
        let git_root = tmp.path().join("git");
        std::fs::create_dir_all(&user_home).expect("home");
        std::fs::create_dir_all(&git_root).expect("git root");
        std::fs::create_dir_all(tmp.path().join("boot")).expect("boot dir");
        Self {
            home: tmp.path().join("nanode-home"),
            workspace: tmp.path().join("workspace"),
            boot: tmp.path().join("boot/boot.json"),
            user_home,
            git_root,
            pi_bin,
            tmp,
            spawned: 0,
        }
    }

    pub fn write_boot(&self, cp: &Cp, token: &str) {
        let body = json!({
            "control_url": cp.url(),
            "boot_token": token,
            "thread_id": cp.thread_id(),
        });
        let tmp = self.boot.with_extension("tmp");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .expect("boot file");
        std::io::Write::write_all(&mut file, body.to_string().as_bytes()).expect("write");
        std::fs::rename(&tmp, &self.boot).expect("rename");
    }

    pub fn socket(&self) -> PathBuf {
        self.home.join("run/daemon.sock")
    }

    pub fn spawn(&mut self, extra_env: &[(&str, &str)]) -> Daemon {
        self.spawn_with(None, extra_env)
    }

    /// [`Sandbox::spawn`], with descriptor 9 open on `leak` (not
    /// close-on-exec) when the daemon starts.
    pub fn spawn_with(&mut self, leak: Option<&Path>, extra_env: &[(&str, &str)]) -> Daemon {
        self.spawned += 1;
        let log_path = self.tmp.path().join(format!("daemon-{}.log", self.spawned));
        let log = std::fs::File::create(&log_path).expect("log file");
        let log_err = log.try_clone().expect("log file");
        let mut cmd = match leak {
            None => Command::new(env!("CARGO_BIN_EXE_nanoded")),
            Some(path) => {
                let mut cmd = Command::new("/bin/sh");
                cmd.args(["-c", "exec 9<\"$1\"; shift; exec \"$@\"", "sh"])
                    .arg(path)
                    .arg(env!("CARGO_BIN_EXE_nanoded"));
                cmd
            }
        };
        let child = cmd
            .arg("--boot-file")
            .arg(&self.boot)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.user_home)
            .env("NANODE_HOME", &self.home)
            .env("NANODE_WORKSPACE", &self.workspace)
            .env("NANODE_PI_BIN", &self.pi_bin)
            .env("NANODE_EXTENSION_DIR", repo_root().join("extensions/nanode"))
            .env("RUST_LOG", "debug,hyper=info,reqwest=info,h2=info")
            .envs(extra_env.iter().copied())
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err)
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .expect("spawn nanoded");
        let pid = i32::try_from(child.id().expect("pid")).expect("pid fits");
        Daemon { child, pid }
    }

    pub fn log(&self, n: usize) -> String {
        std::fs::read_to_string(self.tmp.path().join(format!("daemon-{n}.log"))).unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if std::thread::panicking() {
            for n in 1..=self.spawned {
                eprintln!("---- daemon {n} log ----\n{}", self.log(n));
            }
        }
    }
}

/// A running `nanoded`. Dropping it kills it and everything it started.
pub struct Daemon {
    pub child: Child,
    pub pid: i32,
}

impl Daemon {
    /// Kills the daemon and its whole process tree (Pi runs in a group of
    /// its own).
    pub async fn kill(&mut self) {
        for group in agent_groups(self.pid) {
            let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
        }
        let pis = pi_pids(self.pid);
        let terminals = terminal_sessions(self.pid);
        let _ = killpg(Pid::from_raw(self.pid), Signal::SIGKILL);
        for pi in pis {
            let _ = killpg(Pid::from_raw(pi), Signal::SIGKILL);
        }
        kill_sessions(&terminals);
        let _ = tokio::time::timeout(DEADLINE, self.child.wait()).await;
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        for group in task_groups(self.pid).into_iter().chain(agent_groups(self.pid)) {
            let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
        }
        let terminals = terminal_sessions(self.pid);
        for pi in pi_pids(self.pid) {
            let _ = killpg(Pid::from_raw(pi), Signal::SIGKILL);
        }
        let _ = killpg(Pid::from_raw(self.pid), Signal::SIGKILL);
        kill_sessions(&terminals);
    }
}

/// `(pid, ppid, pgid, sid)` of every process.
pub fn processes() -> Vec<(i32, i32, i32, i32)> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<i32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let after = &stat[stat.rfind(')')? + 2..];
            let f: Vec<&str> = after.split(' ').collect();
            if f.first() == Some(&"Z") {
                return None;
            }
            Some((
                pid,
                f.get(1)?.parse().ok()?,
                f.get(2)?.parse().ok()?,
                f.get(3)?.parse().ok()?,
            ))
        })
        .collect()
}

/// The sessions of the daemon's terminals: its children that lead one.
pub fn terminal_sessions(daemon: i32) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|(pid, ppid, _, sid)| *ppid == daemon && sid == pid)
        .map(|(pid, ..)| pid)
        .collect()
}

/// The live processes of these sessions.
pub fn session_members(sessions: &[i32]) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|(_, _, _, sid)| sessions.contains(sid))
        .map(|(pid, ..)| pid)
        .collect()
}

/// Kills every process of these sessions.
pub fn kill_sessions(sessions: &[i32]) {
    for (pid, _, pgid, sid) in processes() {
        if sessions.contains(&sid) {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            let _ = nix::sys::signal::kill(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }
}

/// The pid of Pi under the daemon (at most one, unless it is restarting).
pub fn pi_pids(daemon: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in dir.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // The fields after the command name: state, ppid, ...
        let Some(after) = stat.rfind(')').map(|i| &stat[i + 2..]) else {
            continue;
        };
        let fields: Vec<&str> = after.split(' ').collect();
        let ppid = fields.get(1).and_then(|p| p.parse::<i32>().ok());
        let pgid = fields.get(2).and_then(|p| p.parse::<i32>().ok());
        let sid = fields.get(3).and_then(|p| p.parse::<i32>().ok());
        // Pi renames itself (`pi`), so it is found as the daemon's child that
        // leads a process group of its own. A terminal's shell leads a
        // session too, and a background task's and a subagent's carry the
        // terminals' mark.
        if ppid == Some(daemon) && pgid == Some(pid) && sid != Some(pid) && !is_task(pid) && !is_agent(pid) {
            out.push(pid);
        }
    }
    out
}

/// Whether `pid` is one of a background task's processes (it carries the
/// mark of one).
pub fn is_task(pid: i32) -> bool {
    environ(pid)
        .iter()
        .any(|v| v.starts_with("NANODE_TERMINAL=") && v.contains("-task-"))
}

/// Whether `pid` is one of a subagent's processes (it carries the mark of
/// one).
pub fn is_agent(pid: i32) -> bool {
    environ(pid)
        .iter()
        .any(|v| v.starts_with("NANODE_TERMINAL=") && v.contains("-agent-"))
}

/// The process groups of the daemon's subagents.
pub fn agent_groups(daemon: i32) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|(pid, ppid, pgid, _)| *ppid == daemon && pgid == pid && is_agent(*pid))
        .map(|(pid, ..)| pid)
        .collect()
}

/// The process groups of the daemon's background tasks.
pub fn task_groups(daemon: i32) -> Vec<i32> {
    processes()
        .into_iter()
        .filter(|(pid, ppid, pgid, _)| *ppid == daemon && pgid == pid && is_task(*pid))
        .map(|(pid, ..)| pid)
        .collect()
}

/// Waits for Pi under `daemon` and returns its pid.
pub async fn wait_pi(daemon: i32, not: &[i32]) -> i32 {
    let until = Instant::now() + DEADLINE;
    loop {
        if let Some(pid) = pi_pids(daemon).into_iter().find(|p| !not.contains(p)) {
            return pid;
        }
        if Instant::now() > until {
            let ps = std::process::Command::new("ps")
                .args(["-eo", "pid,ppid,pgid,user,args"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            panic!("Pi did not start under {daemon}:\n{ps}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// `/proc/<pid>/environ` as `NAME=value` strings.
pub fn environ(pid: i32) -> Vec<String> {
    std::fs::read(format!("/proc/{pid}/environ"))
        .unwrap_or_default()
        .split(|b| *b == 0)
        .filter(|v| !v.is_empty())
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .collect()
}

/// Everything needed for one test: control plane, sandbox, daemon, and the
/// harness up and running.
pub struct Setup {
    /// First, so that the daemon and its terminals are killed before the
    /// directory they write in is removed.
    pub daemon: Daemon,
    pub cp: Cp,
    pub sb: Sandbox,
}

impl Setup {
    /// Starts it all and waits until `status` says the harness runs.
    pub async fn start(pi_bin: PathBuf, repo: bool, extra_env: &[(&str, &str)]) -> Self {
        let mut sb = Sandbox::new(pi_bin);
        let cp = Cp::start(&sb.git_root).await;
        if repo {
            make_repo(&sb.git_root, "o", "r");
            cp.set_repo("o", "r", "main");
        }
        sb.write_boot(&cp, "tok-boot-1");
        let daemon = sb.spawn(extra_env);
        cp.wait_status(|s| s.harness == nanode_proto::daemon::HarnessStatus::Running)
            .await;
        Setup { cp, sb, daemon }
    }

    /// Data of an event as JSON.
    pub fn data(e: &DaemonEvent) -> &Value {
        &e.data
    }
}

/// One request on the daemon's local socket, as the extension sends it.
pub async fn local_call(socket: &Path, method: &str, params: Value) -> Value {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(socket).await.expect("connect");
    let request = json!({"method": method, "params": params});
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .expect("write");
    let mut line = String::new();
    tokio::io::BufReader::new(stream)
        .read_line(&mut line)
        .await
        .expect("read");
    serde_json::from_str(line.trim()).expect("a JSON answer")
}

/// The text items' streamed text, rebuilt from deltas by offset.
pub fn rebuild(deltas: &[DaemonDelta], item_id: &str) -> String {
    let mut text: Vec<char> = Vec::new();
    for d in deltas.iter().filter(|d| d.item_id == item_id) {
        let offset = usize::try_from(d.offset).expect("offset");
        let chars: Vec<char> = d.text.chars().collect();
        assert!(
            offset <= text.len(),
            "a delta leaves a gap: offset {offset} after {}",
            text.len()
        );
        text.truncate(offset);
        text.extend(chars);
    }
    text.into_iter().collect()
}
