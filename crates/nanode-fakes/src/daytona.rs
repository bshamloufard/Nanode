//! A fake of Daytona v0's main API and toolbox API that really runs things.
//!
//! Surface: `docs/research/daytona-fake-surface.md`; shapes, status codes
//! and error bodies follow Daytona's live v0 OpenAPI documents. A sandbox
//! is a directory and a process group on this machine. Commands run through
//! `sh -c` in that directory and group, pause is `SIGSTOP` to the group,
//! resume `SIGCONT`, stop kills the group and keeps the directory, delete
//! removes both. Absolute paths the adapter uses (`/run/nanode/…`, the
//! daemon path) are mapped under the sandbox's directory, and the daemon
//! path runs the real daemon binary given in the configuration.
//!
//! Everything a test proves against this fake is proved against the fake
//! only. Where the fake had to guess Daytona's behaviour the code says so
//! ("Guess:").
//!
//! The toolbox's file API acts as the sandbox's OS user, as Daytona's does
//! (seen on a real container, 2026-12-04): it cannot write root's
//! directories, give a file to root or read root's files unless that user
//! is root. Ownership is logical, shared with commands through a `chown`
//! shim that only root may use (`daytona/perms.rs`). The layout follows
//! Nanode's image: `/run` exists, `/run/nanode` does not.
//!
//! It is not a security boundary: commands run as the test's own user,
//! share this machine's network, and can reach any file.

mod api;
mod model;
mod perms;
mod preview;
mod procs;
mod toolbox;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{any, delete, get, post, put};
use tokio::sync::watch;
use url::Url;

pub use model::Fault;
use model::{Snapshot, World, api_error, rate_limited, toolbox_error};

use crate::serve::{Served, serve_listener};

/// The daemon path the adapter uses unless configured otherwise.
pub const DEFAULT_DAEMON_PATH: &str = "/opt/nanode/bin/nanoded";

/// How the fake behaves.
#[derive(Debug, Clone)]
pub struct FakeDaytonaConfig {
    /// The bearer key it accepts. `None`: one is generated at start.
    pub api_key: Option<String>,
    /// The real binary that the daemon path runs. `None`: the daemon path
    /// is not mapped and running it fails.
    pub daemon_bin: Option<PathBuf>,
    /// The daemon path inside a sandbox.
    pub daemon_path: String,
    /// Absolute path prefixes in commands that are mapped under the
    /// sandbox's directory.
    pub mapped_prefixes: Vec<String>,
    /// Where sandbox directories go. `None`: a temporary directory the fake
    /// removes when it stops.
    pub root: Option<PathBuf>,
    /// How long each transitional state (`creating`, `pausing`, …) lasts.
    pub transition: Duration,
    /// How long a destroyed sandbox still answers with `destroyed` before
    /// it answers 404.
    pub destroyed_linger: Duration,
    /// What the toolbox answers while a sandbox is not `started`.
    /// Guess: Daytona's real answer is unconfirmed; 502 by default.
    pub toolbox_unavailable_status: u16,
    /// What setters (`autostop`, signed-preview `expire`, …) answer: the
    /// live spec says 200, the v0.190 source returns 201.
    pub setter_status: u16,
    /// Extra environment for every process the fake starts (for example
    /// `RUST_LOG`).
    pub extra_env: BTreeMap<String, String>,
    /// Where to listen; port 0 picks a free port.
    pub addr: SocketAddr,
}

impl Default for FakeDaytonaConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            daemon_bin: None,
            daemon_path: DEFAULT_DAEMON_PATH.into(),
            mapped_prefixes: [
                "/run/nanode",
                "/var/lib/nanode",
                "/home",
                "/workspace",
                "/dev/shm",
                "/tmp",
            ]
            .map(String::from)
            .to_vec(),
            root: None,
            transition: Duration::from_millis(150),
            destroyed_linger: Duration::from_millis(150),
            toolbox_unavailable_status: 502,
            setter_status: 200,
            extra_env: BTreeMap::new(),
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        }
    }
}

/// Why the fake could not start.
#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    /// Binding, temporary directories.
    #[error("fake Daytona could not start: {0}")]
    Io(#[from] std::io::Error),
    /// A URL that does not parse.
    #[error("fake Daytona built a bad URL: {0}")]
    Url(#[from] url::ParseError),
}

/// State shared by every handler.
pub(crate) struct Shared {
    pub cfg: FakeDaytonaConfig,
    pub api_key: String,
    /// `http://127.0.0.1:<port>/`.
    pub base: Url,
    pub root: PathBuf,
    world: Mutex<World>,
    pub stopping: watch::Receiver<bool>,
    pub proxy: reqwest::Client,
}

impl Shared {
    /// The world, with finished transitions applied.
    pub fn world(&self) -> MutexGuard<'_, World> {
        let mut w = self.world.lock().unwrap_or_else(|e| e.into_inner());
        w.advance(self.cfg.destroyed_linger);
        w
    }
}

/// What a test can see of a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxView {
    /// Daytona's id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its Daytona state.
    pub state: String,
    /// Its snapshot.
    pub snapshot: String,
    /// Its class, from the snapshot.
    pub class: String,
    /// Its OS user.
    pub user: String,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// `autoStopInterval`.
    pub auto_stop: i64,
    /// `autoPauseInterval`.
    pub auto_pause: i64,
    /// `autoArchiveInterval`.
    pub auto_archive: i64,
    /// `autoDeleteInterval`.
    pub auto_delete: i64,
    /// `target`.
    pub target: String,
    /// Its directory on this machine.
    pub dir: Option<PathBuf>,
    /// Its process group, while it has one.
    pub pgid: Option<i32>,
    /// Session id → (command, exit code) of each command.
    pub sessions: BTreeMap<String, Vec<(String, Option<i32>)>>,
    /// The top-level fields its create request carried.
    pub create_fields: std::collections::BTreeSet<String>,
}

/// A running fake Daytona.
pub struct FakeDaytona {
    shared: Arc<Shared>,
    served: Option<Served>,
    stop: watch::Sender<bool>,
    _tmp: Option<tempfile::TempDir>,
}

impl std::fmt::Debug for FakeDaytona {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeDaytona")
            .field("base", &self.shared.base.as_str())
            .finish_non_exhaustive()
    }
}

impl FakeDaytona {
    /// Starts the fake, seeded with the snapshots of
    /// `daytona-fake-surface.md` (`nanode-vm`, `nanode-ctr`, `nanode-old`)
    /// and Daytona's stock `daytona-vm-{small,medium,large}`.
    pub async fn start(cfg: FakeDaytonaConfig) -> Result<Self, FakeError> {
        let (tmp, root) = match &cfg.root {
            Some(r) => {
                tokio::fs::create_dir_all(r).await?;
                (None, r.clone())
            }
            None => {
                let t = tokio::task::spawn_blocking(|| {
                    tempfile::Builder::new().prefix("fake-daytona-").tempdir()
                })
                .await
                .map_err(std::io::Error::other)??;
                let p = t.path().to_path_buf();
                (Some(t), p)
            }
        };
        let api_key = cfg
            .api_key
            .clone()
            .unwrap_or_else(|| format!("nanode-dummy-{}", uuid::Uuid::new_v4().simple()));
        let listener = tokio::net::TcpListener::bind(cfg.addr).await?;
        let base = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
        let (stop, stopping) = watch::channel(false);
        let proxy = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(std::io::Error::other)?;
        let mut world = World {
            retry_after_secs: 1,
            ..World::default()
        };
        for s in [
            Snapshot::new("nanode-vm", "linux-vm", "active", (2, 4, 8)),
            Snapshot::new("nanode-ctr", "container", "active", (2, 4, 8)),
            Snapshot::new("nanode-old", "linux-vm", "inactive", (2, 4, 8)),
            Snapshot::new("daytona-vm-small", "linux-vm", "active", (1, 1, 3)),
            Snapshot::new("daytona-vm-medium", "linux-vm", "active", (2, 4, 8)),
            Snapshot::new("daytona-vm-large", "linux-vm", "active", (4, 8, 10)),
        ] {
            world.snapshots.insert(s.name.clone(), s);
        }
        let shared = Arc::new(Shared {
            cfg,
            api_key,
            base,
            root,
            world: Mutex::new(world),
            stopping,
            proxy,
        });
        let served = serve_listener(router(shared.clone()), listener)?;
        tracing::info!(url = %shared.base, "fake daytona listening");
        Ok(Self {
            shared,
            served: Some(served),
            stop,
            _tmp: tmp,
        })
    }

    /// `{base}api`: what `DAYTONA_API_URL` should be.
    pub fn api_url(&self) -> Url {
        Url::parse(&format!("{}api", self.shared.base)).unwrap_or_else(|_| self.shared.base.clone())
    }

    /// The key it accepts.
    pub fn api_key(&self) -> &str {
        &self.shared.api_key
    }

    /// `http://127.0.0.1:<port>/`.
    pub fn base_url(&self) -> &Url {
        &self.shared.base
    }

    /// Where sandbox directories are.
    pub fn root(&self) -> &Path {
        &self.shared.root
    }

    /// Kills every sandbox's processes and stops serving.
    pub async fn shutdown(mut self) {
        self.kill_all();
        let _ = self.stop.send(true);
        if let Some(s) = self.served.take() {
            s.shutdown().await;
        }
    }

    fn kill_all(&self) {
        let mut w = self.shared.world.lock().unwrap_or_else(|e| e.into_inner());
        for sb in w.sandboxes.values_mut() {
            sb.kill_processes();
        }
    }

    // ---- fault knobs ----

    /// Scripts a failure (see [`Fault`]).
    pub fn fail(&self, fault: Fault) {
        self.shared.world().faults.push(fault);
    }

    /// Drops every scripted failure not yet used up.
    pub fn clear_faults(&self) {
        self.shared.world().faults.clear();
    }

    /// Fails the next `times` requests with `status`.
    pub fn fail_next(&self, times: u32, status: u16) {
        self.fail(Fault::status(status, times));
    }

    /// The `Retry-After-*` value of scripted 429s, in seconds.
    pub fn set_retry_after(&self, secs: u64) {
        self.shared.world().retry_after_secs = secs;
    }

    /// Loses a sandbox: its processes die and it answers 404 from now on.
    pub fn lose(&self, id_or_name: &str) -> bool {
        let mut w = self.shared.world();
        let Some(id) = w.resolve(id_or_name) else {
            return false;
        };
        if let Some(mut sb) = w.sandboxes.remove(&id) {
            sb.kill_processes();
        }
        true
    }

    /// Makes creates fail as an exhausted organisation pool does.
    pub fn set_quota_exhausted(&self, on: bool) {
        self.shared.world().quota_exhausted = on;
    }

    /// Adds or replaces a snapshot.
    pub fn add_snapshot(&self, name: &str, class: &str, state: &str) {
        self.shared
            .world()
            .snapshots
            .insert(name.to_owned(), Snapshot::new(name, class, state, (2, 4, 8)));
    }

    /// The next pause goes `pausing` → `started`, as when the runner fails.
    pub fn rollback_next_pause(&self) {
        self.shared.world().rollback_next_pause = true;
    }

    /// The next create ends in `error` with this reason.
    pub fn error_next_create(&self, reason: &str) {
        self.shared.world().error_next_create = Some(reason.to_owned());
    }

    /// Sets a sandbox's state outright (for the state table), with no
    /// effect on its processes.
    pub fn force_state(&self, id_or_name: &str, state: &str, recoverable: bool) -> bool {
        let mut w = self.shared.world();
        let Some(id) = w.resolve(id_or_name) else {
            return false;
        };
        let Some(sb) = w.sandboxes.get_mut(&id) else {
            return false;
        };
        sb.transition = None;
        sb.state = state.to_owned();
        sb.recoverable = recoverable;
        sb.error_reason = matches!(state, "error" | "build_failed").then(|| "forced by test".to_owned());
        true
    }

    /// Adds a bare `started` record with these labels and no directory or
    /// processes (for list paging).
    pub fn seed_record(&self, name: &str, labels: BTreeMap<String, String>) -> String {
        let mut w = self.shared.world();
        api::insert_record(&mut w, name, labels)
    }

    // ---- inspection ----

    /// A sandbox as the fake holds it.
    pub fn sandbox(&self, id_or_name: &str) -> Option<SandboxView> {
        let w = self.shared.world();
        let id = w.resolve(id_or_name)?;
        let sb = w.sandboxes.get(&id)?;
        Some(SandboxView {
            id: sb.id.clone(),
            name: sb.name.clone(),
            state: sb.state.clone(),
            snapshot: sb.snapshot.clone(),
            class: sb.class.clone(),
            user: sb.user.clone(),
            labels: sb.labels.clone(),
            auto_stop: sb.auto_stop,
            auto_pause: sb.auto_pause,
            auto_archive: sb.auto_archive,
            auto_delete: sb.auto_delete,
            target: sb.target.clone(),
            dir: sb.dir.clone(),
            pgid: sb.pgid,
            sessions: sb
                .sessions
                .iter()
                .map(|(k, s)| {
                    (
                        k.clone(),
                        s.commands
                            .iter()
                            .map(|c| (c.command.clone(), c.exit_code))
                            .collect(),
                    )
                })
                .collect(),
            create_fields: sb.create_fields.clone(),
        })
    }

    /// How many sandboxes the fake holds, in any state.
    pub fn sandbox_count(&self) -> usize {
        self.shared.world().sandboxes.len()
    }

    /// How often something happened: `create`, `start`, `pause`, `stop`,
    /// `delete`, `list`, `execute`, `session_exec`, `activate:<snapshot>`.
    pub fn count(&self, what: &str) -> u64 {
        self.shared.world().counters.get(what).copied().unwrap_or(0)
    }

    /// Where an absolute sandbox path is on this machine.
    pub fn host_path(&self, id_or_name: &str, path: &str) -> Option<PathBuf> {
        let w = self.shared.world();
        let sb = w.sandboxes.get(&w.resolve(id_or_name)?)?;
        procs::map_file_path(sb.dir.as_ref()?, &sb.user, path)
    }

    /// The owner of a sandbox path as the fake models it (`perms.rs`): the
    /// one recorded by `/files/permissions`, by the file API for what it
    /// made, or by `chown` run as root in a command; else the image's owner
    /// of that place. `None` when the path does not exist.
    pub fn file_owner(&self, id_or_name: &str, path: &str) -> Option<String> {
        let host = self.host_path(id_or_name, path)?;
        let w = self.shared.world();
        let sb = w.sandboxes.get(&w.resolve(id_or_name)?)?;
        let dir = sb.dir.as_ref()?;
        host.symlink_metadata().ok()?;
        Some(perms::owner_of(dir, &sb.user, &host))
    }
}

impl Drop for FakeDaytona {
    fn drop(&mut self) {
        // Even when a test panics: no process outlives the fake.
        self.kill_all();
        let _ = self.stop.send(true);
    }
}

fn router(shared: Arc<Shared>) -> Router {
    let api = Router::new()
        .route("/api/sandbox", get(api::list).post(api::create))
        .route("/api/sandbox/{id}", get(api::get_one).delete(api::delete))
        .route("/api/sandbox/{id}/start", post(api::start))
        .route("/api/sandbox/{id}/stop", post(api::stop))
        .route("/api/sandbox/{id}/pause", post(api::pause))
        .route("/api/sandbox/{id}/labels", put(api::labels))
        .route("/api/sandbox/{id}/autostop/{minutes}", post(api::autostop))
        .route("/api/sandbox/{id}/autopause/{minutes}", post(api::autopause))
        .route("/api/sandbox/{id}/autoarchive/{minutes}", post(api::autoarchive))
        .route("/api/sandbox/{id}/autodelete/{minutes}", post(api::autodelete))
        .route("/api/sandbox/{id}/last-activity", post(api::last_activity))
        .route("/api/sandbox/{id}/toolbox-proxy-url", get(api::toolbox_proxy_url))
        .route(
            "/api/sandbox/{id}/ports/{port}/preview-url",
            get(api::preview_url),
        )
        .route(
            "/api/sandbox/{id}/ports/{port}/signed-preview-url",
            get(api::signed_preview_url),
        )
        .route(
            "/api/sandbox/{id}/ports/{port}/signed-preview-url/{token}/expire",
            post(api::expire_signed_preview_url),
        )
        .route("/api/snapshots/{id}", get(api::snapshot))
        .route("/api/snapshots/{id}/activate", post(api::activate_snapshot))
        .route("/toolbox/{sid}/process/execute", post(toolbox::execute))
        .route(
            "/toolbox/{sid}/process/session",
            get(toolbox::list_sessions).post(toolbox::create_session),
        )
        .route(
            "/toolbox/{sid}/process/session/{session}",
            get(toolbox::get_session).delete(toolbox::delete_session),
        )
        .route(
            "/toolbox/{sid}/process/session/{session}/exec",
            post(toolbox::session_exec),
        )
        .route(
            "/toolbox/{sid}/process/session/{session}/command/{cmd}",
            get(toolbox::get_command),
        )
        .route(
            "/toolbox/{sid}/process/session/{session}/command/{cmd}/logs",
            get(toolbox::command_logs),
        )
        .route("/toolbox/{sid}/files", delete(toolbox::delete_file))
        .route("/toolbox/{sid}/files/move", post(toolbox::move_file))
        .route("/toolbox/{sid}/files/upload-v2", post(toolbox::upload))
        .route("/toolbox/{sid}/files/download", get(toolbox::download))
        .route("/toolbox/{sid}/files/info", get(toolbox::info))
        .route("/toolbox/{sid}/files/folder", post(toolbox::folder))
        .route("/toolbox/{sid}/files/permissions", post(toolbox::permissions))
        .layer(middleware::from_fn_with_state(shared.clone(), faults))
        .layer(middleware::from_fn_with_state(shared.clone(), auth));
    // Signed preview URLs carry their own credential: no bearer, no faults.
    let preview = Router::new()
        .route("/preview/{key}", any(preview::proxy_root))
        .route("/preview/{key}/", any(preview::proxy_root))
        .route("/preview/{key}/{*rest}", any(preview::proxy));
    api.merge(preview)
        .fallback(|req: Request| async move { api_error(404, req.uri().path(), "Cannot find route") })
        .with_state(shared)
}

/// A missing or wrong bearer is 401 on both APIs.
async fn auth(State(s): State<Arc<Shared>>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|k| k == s.api_key);
    if !ok {
        return api_error(401, req.uri().path(), "Unauthorized");
    }
    next.run(req).await
}

/// Scripted failures, before any handler runs.
async fn faults(State(s): State<Arc<Shared>>, req: Request, next: Next) -> Response {
    let method = req.method().as_str().to_owned();
    let path = req.uri().path().to_owned();
    let hit = {
        let mut w = s.world();
        let retry = w.retry_after_secs;
        w.faults.iter_mut().find(|f| f.matches(&method, &path)).map(|f| {
            f.times -= 1;
            (f.clone(), retry)
        })
    };
    let Some((fault, retry)) = hit else {
        return next.run(req).await;
    };
    if fault.hang {
        // Held until the fake stops; the caller's deadline must fire first.
        let mut stopping = s.stopping.clone();
        let _ = tokio::time::timeout(Duration::from_secs(600), stopping.wait_for(|x| *x)).await;
        return api_error(503, &path, "fake stopped while the request hung");
    }
    if fault.status == 429 {
        return rate_limited(retry);
    }
    let message = fault.message.clone().unwrap_or_else(|| {
        axum::http::StatusCode::from_u16(fault.status)
            .ok()
            .and_then(|c| c.canonical_reason())
            .unwrap_or("Scripted failure")
            .to_owned()
    });
    if path.starts_with("/toolbox/") {
        toolbox_error(fault.status, &path, &method, &message)
    } else {
        api_error(fault.status, &path, &message)
    }
}
