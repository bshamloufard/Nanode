//! The in-test control plane: it speaks the daemon protocol with
//! `nanode-proto`'s types. The model proxy, the git proxy and the capsule
//! store share its listener, as they share the control plane's URL.

mod capsules;
mod git_proxy;
mod link;
mod model_proxy;
mod record;
mod terminals;
mod turns;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::{any, get, post};
use nanode_proto::daemon::{
    ControlRequest, ControlToDaemon, DaemonDelta, DaemonEvent, DaemonRequest, EventAck, Hello, Input,
    InputKind, Response as Res, Restore, RestoreDone, Status,
};
use nanode_proto::{ErrorInfo, MessageMode, RepoProvider, RepoRef};
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

use self::capsules::Store;
use self::link::Out;
use super::model::{ModelRequest, Reply, default_reply};

type Script = Arc<dyn Fn(&Value) -> Reply + Send + Sync>;

/// What the next `welcome` says beyond the defaults.
#[derive(Default)]
pub struct NextWelcome {
    pub closed_turn_id: Option<Uuid>,
    pub abort: Option<nanode_proto::daemon::Abort>,
    pub acked_event_n: Option<i64>,
    pub restore: Option<Restore>,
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
            .route("/v1/daemon/ws", get(link::upgrade))
            .route("/v1/proxy/anthropic/v1/messages", post(model_proxy::model))
            .route("/v1/git/github/{*rest}", any(git_proxy::git))
            .route("/store/{key}", get(capsules::blob_get).put(capsules::blob_put))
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

    /// Stops or starts reading what the daemon sends.
    pub fn set_reading(&self, on: bool) {
        self.reading.send_replace(on);
    }

    /// Closes the current connection with `code`.
    pub fn close(&self, code: u16) {
        if let Some(link) = lock(&self.inner).link.take() {
            let _ = link.send(Out::Close(code));
        }
    }
}
