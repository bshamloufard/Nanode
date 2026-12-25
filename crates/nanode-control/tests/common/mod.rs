//! Test support: a database per test, a JWKS server with a key made at run
//! time, a scripted sandbox provider, an in-memory GitHub, and socket
//! clients that speak the wire types.
//!
//! Tests need Postgres at `NANODE_TEST_DATABASE_URL` and skip (with a
//! message) when it is not set.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use nanode_control::capsule::{
    CapsuleError, CapsuleThread, Capsules, CommitOutcome, RestorePlan, VerifyOutcome,
};
use nanode_control::config::Config;
use nanode_control::objects::ObjectStore;
use nanode_control::objects::memory::MemoryStore;
use nanode_control::seams::{
    Collaborator, GitHubApi, GitHubError, InstallationToken, Job, NewPullRequest, PullRequest, RepoMeta,
    RepoName,
};
use nanode_control::store::Store;
use nanode_control::store::{Committed, FoundInstallation, FoundLink, FoundRepo, StoreError};
use nanode_control::{Core, Deps, ProviderHandle, Tunables};
use nanode_proto::Secret;
use nanode_proto::capsule::Manifest;
use nanode_proto::client::{ClientOp, ServerMsg};
use nanode_proto::common::{ControlHolder, DesktopInfo};
use nanode_proto::daemon::{
    CapsuleBegin, CapsuleBeginResult, CapsuleCommit, ControlCall, DaemonCall, DaemonRequest, Response,
    Restore,
};
use nanode_proto::daemon::{
    ControlToDaemon, DaemonEvent, DaemonToControl, HarnessInfo, HarnessStatus, Hello, StartKind, Status,
    Welcome,
};
use nanode_sandbox::{
    BootFile, Capabilities, ExecOutput, ExecSpec, ExposedPort, Isolation, LiveViewKind, PauseKind,
    ProviderError, Rates, ResumeOutcome, SandboxInfo, SandboxProvider, SandboxRef, SandboxSpec, SandboxState,
    SizeClass,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use url::Url;
use uuid::Uuid;

/// How long a test waits for something that should happen at once.
pub const WAIT: Duration = Duration::from_secs(10);

/// Skip the test when no database is configured.
#[macro_export]
macro_rules! need_db {
    () => {
        match common::TestDb::new().await {
            Some(db) => db,
            None => {
                eprintln!("skipped: NANODE_TEST_DATABASE_URL is not set");
                return;
            }
        }
    };
}

/// The Anthropic key [`TestApp::user`] connects, a dummy. A test that calls
/// a fake Anthropic connects the fake's key instead
/// ([`TestApp::connect_key`]).
pub const USER_ANTHROPIC_KEY: &str = "sk-ant-fake-nanode-tests";

// ---- Database ---------------------------------------------------------------

/// A fresh database with the local auth schema and the migrations,
/// dropped when the value is dropped.
pub struct TestDb {
    pub pool: PgPool,
    admin_url: String,
    name: String,
}

impl TestDb {
    pub async fn new() -> Option<Self> {
        Self::new_after("").await
    }

    /// [`TestDb::new`], running `prelude` in the fresh database after the
    /// local auth schema (so its roles exist) and before the migrations.
    pub async fn new_after(prelude: &str) -> Option<Self> {
        let admin_url = std::env::var("NANODE_TEST_DATABASE_URL").ok()?;
        let name = format!("nanode_t_{}", Uuid::new_v4().simple());
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&admin_url)
            .await
            .expect("connect to NANODE_TEST_DATABASE_URL");
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await
            .expect("create test database");
        admin.close().await;
        let mut url = Url::parse(&admin_url).expect("database URL");
        url.set_path(&format!("/{name}"));
        let pool = PgPoolOptions::new()
            .max_connections(20)
            .connect(url.as_str())
            .await
            .expect("connect to test database");
        let store = Store::new(pool.clone());
        store.apply_local_auth().await.expect("local auth schema");
        if !prelude.is_empty() {
            sqlx::raw_sql(sqlx::AssertSqlSafe(prelude.to_owned()))
                .execute(&pool)
                .await
                .expect("prelude");
        }
        store.migrate().await.expect("migrations");
        Some(Self {
            pool,
            admin_url,
            name,
        })
    }

    /// The test database's URL, for a second pool.
    pub fn url(&self) -> String {
        let mut url = Url::parse(&self.admin_url).expect("database URL");
        url.set_path(&format!("/{}", self.name));
        url.to_string()
    }

    /// A pool on the test database that counts every connection handed
    /// out (new or reused) in `count`.
    pub async fn counting_pool(&self, count: Arc<AtomicU64>) -> PgPool {
        let (a, b) = (count.clone(), count);
        PgPoolOptions::new()
            .max_connections(5)
            .after_connect(move |_conn, _meta| {
                let a = a.clone();
                Box::pin(async move {
                    a.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            })
            .before_acquire(move |_conn, _meta| {
                let b = b.clone();
                Box::pin(async move {
                    b.fetch_add(1, Ordering::SeqCst);
                    Ok(true)
                })
            })
            .connect(&self.url())
            .await
            .expect("connect to test database")
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let (url, name) = (self.admin_url.clone(), self.name.clone());
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            rt.block_on(async {
                let admin = PgPoolOptions::new().max_connections(1).connect(&url).await.ok()?;
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
                )))
                .execute(&admin)
                .await
                .ok()?;
                admin.close().await;
                Some(())
            })
        })
        .join();
    }
}

// ---- Access tokens ----------------------------------------------------------

/// A JWKS endpoint serving one ES256 key generated at run time.
pub struct Jwks {
    pub url: Url,
    pub issuer: String,
    kid: String,
    key: EncodingKey,
}

impl Jwks {
    pub async fn start() -> Self {
        let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).expect("generate key");
        let pkcs8 = pair.to_pkcs8v1().expect("export key");
        let key = EncodingKey::from_ec_der(pkcs8.as_ref());
        let public = pair.public_key().as_ref().to_vec();
        assert_eq!(public.len(), 65, "uncompressed P-256 point");
        let kid = format!("kid-{}", Uuid::new_v4().simple());
        let body = json!({ "keys": [{
            "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": kid,
            "x": URL_SAFE_NO_PAD.encode(&public[1..33]),
            "y": URL_SAFE_NO_PAD.encode(&public[33..65]),
        }]});
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = axum::Router::new().route(
            "/auth/v1/.well-known/jwks.json",
            axum::routing::get(move || {
                let body = body.clone();
                async move { axum::Json(body) }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}/auth/v1/.well-known/jwks.json")
                .parse()
                .expect("url"),
            issuer: format!("http://{addr}/auth/v1"),
            kid,
            key,
        }
    }

    /// An access token for `user`, valid for `ttl_secs`.
    pub fn token_for(&self, user: Uuid, ttl_secs: i64) -> String {
        self.token_issued(user, Utc::now().timestamp(), ttl_secs)
    }

    /// An access token for `user` issued at `iat` (Unix seconds), valid
    /// for `ttl_secs` from now.
    pub fn token_issued(&self, user: Uuid, iat: i64, ttl_secs: i64) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        let now = Utc::now().timestamp();
        let claims = json!({
            "sub": user.to_string(), "exp": now + ttl_secs, "iat": iat,
            "iss": self.issuer, "aud": "authenticated", "role": "authenticated",
        });
        jsonwebtoken::encode(&header, &claims, &self.key).expect("sign")
    }

    pub fn token(&self, user: Uuid) -> String {
        self.token_for(user, 3600)
    }

    /// An access token for `user`, valid for an hour, with `extra` claims
    /// added (`email`, `is_anonymous`).
    pub fn token_with(&self, user: Uuid, extra: Value) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        let now = Utc::now().timestamp();
        let mut claims = json!({
            "sub": user.to_string(), "exp": now + 3600, "iat": now,
            "iss": self.issuer, "aud": "authenticated", "role": "authenticated",
        });
        if let (Some(c), Some(extra)) = (claims.as_object_mut(), extra.as_object()) {
            c.extend(extra.clone());
        }
        jsonwebtoken::encode(&header, &claims, &self.key).expect("sign")
    }
}

// ---- Sandbox provider -------------------------------------------------------

/// What the stub provider has done and will do.
#[derive(Default)]
pub struct StubState {
    /// `create` calls per key.
    pub create_calls: HashMap<String, u32>,
    /// Machines alive: id to labels.
    pub live: BTreeMap<String, BTreeMap<String, String>>,
    /// Machines destroyed.
    pub destroyed: Vec<String>,
    /// Boot files written, in order.
    pub boots: Vec<BootFile>,
    /// The next this many `create` calls fail with `Transient`.
    pub transient: u32,
    /// `create` fails with `Capacity` while set.
    pub capacity: bool,
    /// `create` fails with `Fatal` while set.
    pub fatal: bool,
    /// Machines paused, in order.
    pub paused: Vec<String>,
    /// Machines resumed, in order.
    pub resumed: Vec<String>,
    /// `pause` answers `Unsupported` while set.
    pub pause_unsupported: bool,
    /// `pause` fails with `Fatal` while set.
    pub pause_fails: bool,
    /// `resume` answers `NotFound` while set.
    pub resume_not_found: bool,
    /// `resume` fails with `Fatal` while set.
    pub resume_fails: bool,
    /// `resume` calls, whatever they answered.
    pub resume_calls: u32,
    /// What `list` reports as a machine's creation time; none when absent.
    pub created_at: HashMap<String, DateTime<Utc>>,
    next_id: u32,
    /// `create` fails with `Capacity` for a key that contains any of these.
    pub capacity_keys: Vec<String>,
    /// `resume` fails with `Capacity` while set.
    pub resume_capacity: bool,
    /// `create` fails with `Capacity` while this many machines exist,
    /// running or paused (a provider whose stopped machines keep their
    /// disk, as Daytona's do).
    pub max_live: Option<usize>,
    /// The `retry_after` of the scripted `Transient` failures.
    pub transient_retry_after: Option<Duration>,
    /// Machines running: made or resumed, and not paused or destroyed since.
    pub running: std::collections::BTreeSet<String>,
    /// `create` calls not yet answered.
    pub creating: usize,
    /// The most machines running plus creates unanswered at any moment
    /// since the start or [`StubState::reset_high_water`].
    pub high_water: usize,
    /// `destroy` fails with `Fatal` (the machine stays) while set.
    pub destroy_fails: bool,
    /// `destroy` calls, whatever they answered.
    pub destroy_calls: u32,
    /// Ports exposed: machine, port, handle, in order.
    pub exposed: Vec<(String, u16, String)>,
    /// `expose_port` calls begun (they wait for `expose_gate`).
    pub expose_calls: u32,
    /// Handles revoked, in order.
    pub revoked: Vec<String>,
    /// `expose_port` answers `Unsupported` while set.
    pub expose_unsupported: bool,
}

impl StubState {
    fn note_high_water(&mut self) {
        self.high_water = self.high_water.max(self.running.len() + self.creating);
    }

    /// Start the high-water mark again from what runs now.
    pub fn reset_high_water(&mut self) {
        self.high_water = self.running.len() + self.creating;
    }

    /// Put a machine there that no create made, as a leak would.
    pub fn plant(&mut self, id: &str, labels: BTreeMap<String, String>, created_at: Option<DateTime<Utc>>) {
        self.live.insert(id.to_owned(), labels);
        if let Some(at) = created_at {
            self.created_at.insert(id.to_owned(), at);
        }
    }
}

/// A provider that only records what is asked of it.
pub struct StubProvider {
    caps: Capabilities,
    pub state: Mutex<StubState>,
    booted: Notify,
    /// `create` waits for this after counting the call: a test holds it to
    /// keep creates in flight.
    pub create_gate: tokio::sync::Mutex<()>,
    /// `destroy` waits for this before acting: a test holds it to make a
    /// destroy slow.
    pub destroy_gate: tokio::sync::Mutex<()>,
    /// `expose_port` waits for this before acting: a test holds it to make
    /// an exposure slow.
    pub expose_gate: tokio::sync::Mutex<()>,
}

impl StubProvider {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            caps: Capabilities {
                pause: Some(PauseKind::Memory),
                isolation: Isolation::Process,
                live_view_kind: Some(LiveViewKind::NoVncPage),
                blocks_metadata: false,
                sizes: vec![SizeClass {
                    name: "medium".to_owned(),
                    vcpus: 1,
                    memory_mib: 1024,
                    disk_gib: 1,
                }],
                regions: Vec::new(),
                pool: None,
                rates: Rates::default(),
                max_run: None,
                reserved_ports: vec![2280],
            },
            state: Mutex::new(StubState::default()),
            booted: Notify::new(),
            create_gate: tokio::sync::Mutex::new(()),
            destroy_gate: tokio::sync::Mutex::new(()),
            expose_gate: tokio::sync::Mutex::new(()),
        })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut StubState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    /// Wait until at least `n` boot files were written; return the `n`th.
    pub async fn boot(&self, n: usize) -> BootFile {
        tokio::time::timeout(WAIT, async {
            loop {
                let notified = self.booted.notified();
                if let Some(b) = self.with(|s| s.boots.get(n - 1).cloned()) {
                    return b;
                }
                notified.await;
            }
        })
        .await
        .expect("boot file written in time")
    }

    pub fn total_creates(&self) -> u32 {
        self.with(|s| s.create_calls.values().sum())
    }
}

#[async_trait]
impl SandboxProvider for StubProvider {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, ProviderError> {
        self.with(|s| {
            *s.create_calls.entry(spec.key.clone()).or_default() += 1;
            s.creating += 1;
            s.note_high_water();
        });
        let _held = self.create_gate.lock().await;
        let mut s = self.state.lock().unwrap();
        s.creating -= 1;
        if s.transient > 0 {
            s.transient -= 1;
            return Err(ProviderError::Transient {
                retry_after: s.transient_retry_after,
            });
        }
        let full = s.max_live.is_some_and(|max| s.live.len() >= max);
        if full || s.capacity || s.capacity_keys.iter().any(|k| spec.key.contains(k.as_str())) {
            return Err(ProviderError::Capacity);
        }
        if s.fatal {
            return Err(ProviderError::fatal("scripted failure"));
        }
        let existing = s
            .live
            .iter()
            .find(|(_, labels)| labels.get(nanode_sandbox::LABEL_KEY) == Some(&spec.key))
            .map(|(id, _)| id.clone());
        let id = match existing {
            Some(id) => id,
            None => {
                s.next_id += 1;
                let id = format!("m-{}", s.next_id);
                s.live.insert(id.clone(), spec.labels.clone());
                id
            }
        };
        s.running.insert(id.clone());
        s.note_high_water();
        Ok(SandboxRef {
            provider: "stub".to_owned(),
            id,
        })
    }

    async fn start_daemon(&self, _sandbox: &SandboxRef, boot: &BootFile) -> Result<(), ProviderError> {
        self.with(|s| s.boots.push(boot.clone()));
        self.booted.notify_waiters();
        Ok(())
    }

    async fn get(&self, sandbox: &SandboxRef) -> Result<SandboxInfo, ProviderError> {
        let s = self.state.lock().unwrap();
        let labels = s.live.get(&sandbox.id).cloned().ok_or(ProviderError::NotFound)?;
        Ok(SandboxInfo {
            sandbox: sandbox.clone(),
            state: SandboxState::Running,
            labels,
            created_at: None,
        })
    }

    async fn pause(&self, sandbox: &SandboxRef) -> Result<PauseKind, ProviderError> {
        let mut s = self.state.lock().unwrap();
        if s.pause_unsupported {
            return Err(ProviderError::Unsupported);
        }
        if s.pause_fails {
            return Err(ProviderError::fatal("scripted pause failure"));
        }
        if !s.live.contains_key(&sandbox.id) {
            return Err(ProviderError::NotFound);
        }
        s.paused.push(sandbox.id.clone());
        s.running.remove(&sandbox.id);
        Ok(PauseKind::Memory)
    }

    /// The machine boots afresh and the daemon is started again with the
    /// boot file given.
    async fn resume(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<ResumeOutcome, ProviderError> {
        {
            let mut s = self.state.lock().unwrap();
            s.resume_calls += 1;
            if s.resume_not_found || !s.live.contains_key(&sandbox.id) {
                return Err(ProviderError::NotFound);
            }
            if s.resume_fails {
                return Err(ProviderError::fatal("scripted resume failure"));
            }
            if s.resume_capacity {
                return Err(ProviderError::Capacity);
            }
            s.resumed.push(sandbox.id.clone());
            s.boots.push(boot.clone());
            s.running.insert(sandbox.id.clone());
            s.note_high_water();
        }
        self.booted.notify_waiters();
        Ok(ResumeOutcome::Restarted)
    }

    async fn destroy(&self, sandbox: &SandboxRef) -> Result<(), ProviderError> {
        self.with(|s| s.destroy_calls += 1);
        let _held = self.destroy_gate.lock().await;
        let mut s = self.state.lock().unwrap();
        if s.destroy_fails && s.live.contains_key(&sandbox.id) {
            return Err(ProviderError::fatal("scripted destroy failure"));
        }
        if s.live.remove(&sandbox.id).is_some() {
            s.destroyed.push(sandbox.id.clone());
        }
        s.running.remove(&sandbox.id);
        Ok(())
    }

    async fn list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<SandboxInfo>, ProviderError> {
        let s = self.state.lock().unwrap();
        Ok(s.live
            .iter()
            .filter(|(_, l)| labels.iter().all(|(k, v)| l.get(k) == Some(v)))
            .map(|(id, l)| SandboxInfo {
                sandbox: SandboxRef {
                    provider: "stub".to_owned(),
                    id: id.clone(),
                },
                state: SandboxState::Running,
                labels: l.clone(),
                created_at: s.created_at.get(id).copied(),
            })
            .collect())
    }

    async fn exec(&self, _sandbox: &SandboxRef, _spec: &ExecSpec) -> Result<ExecOutput, ProviderError> {
        Err(ProviderError::Unsupported)
    }

    /// A URL that answers nothing, with a token per call (`tok-N`).
    async fn expose_port(
        &self,
        sandbox: &SandboxRef,
        port: u16,
        ttl: Duration,
    ) -> Result<ExposedPort, ProviderError> {
        let exposed = {
            let mut s = self.state.lock().unwrap();
            s.expose_calls += 1;
            if s.expose_unsupported {
                return Err(ProviderError::Unsupported);
            }
            let n = s.exposed.len() + 1;
            let handle = format!("h-{n}");
            s.exposed.push((sandbox.id.clone(), port, handle.clone()));
            ExposedPort {
                url: Url::parse(&format!("http://127.0.0.1:9/tok-{n}/")).expect("url"),
                expires_at: Utc::now() + chrono::Duration::from_std(ttl).expect("ttl"),
                handle,
            }
        };
        // The URL exists at the vendor's from here; the answer is slow.
        let _held = self.expose_gate.lock().await;
        Ok(exposed)
    }

    async fn revoke_port(&self, _sandbox: &SandboxRef, exposed: &ExposedPort) -> Result<(), ProviderError> {
        self.with(|s| s.revoked.push(exposed.handle.clone()));
        Ok(())
    }
}

// ---- Capsules ---------------------------------------------------------------

/// The fixture manifest for `thread`, as a daemon would commit it (`n`
/// absent) or as stored (`n` given).
pub fn manifest(thread: Uuid, n: Option<i64>, last_input_seq: i64) -> Manifest {
    let mut m: Manifest = serde_json::from_str(include_str!(
        "../../../nanode-proto/fixtures/capsule/manifest.json"
    ))
    .expect("fixture manifest");
    m.thread_id = thread;
    m.n = n;
    m.last_input_seq = last_input_seq;
    m.consumed_input_seqs = Vec::new();
    m
}

/// What the scripted capsule service will do, and what it was asked.
#[derive(Default)]
pub struct CapsuleScript {
    /// `verify_latest` answers this instead of what the rows say.
    pub verify: Option<VerifyOutcome>,
    /// `verify_latest` fails as storage would.
    pub verify_fails: bool,
    /// `delete_all` fails as storage would.
    pub delete_all_fails: bool,
    /// `restore_plan` fails as storage would.
    pub plan_fails: bool,
    /// `begin` answers that storage lacks every blob named.
    pub begin_missing: bool,
    /// Upload URLs signed so far.
    pub signed: u32,
    /// Calls per method.
    pub calls: BTreeMap<&'static str, u32>,
    /// Threads `delete_all` succeeded for.
    pub deleted: Vec<Uuid>,
    /// The `n` of each restore plan handed out.
    pub plans: Vec<i64>,
}

/// A capsule service over the `capsules` table and no storage: a commit
/// stores the manifest and moves the thread's `capsule_n`; every blob is
/// there and matches unless the script says otherwise.
pub struct ScriptedCapsules {
    pool: PgPool,
    pub script: Mutex<CapsuleScript>,
    /// `verify_latest` waits for this after counting the call: a test holds
    /// it to keep a verification in flight.
    pub verify_gate: tokio::sync::Mutex<()>,
    /// `begin` waits for this after counting the call.
    pub begin_gate: tokio::sync::Mutex<()>,
}

fn db_err(e: sqlx::Error) -> CapsuleError {
    CapsuleError::Store(StoreError::from(e))
}

impl ScriptedCapsules {
    pub fn new(pool: PgPool) -> Arc<Self> {
        Arc::new(Self {
            pool,
            script: Mutex::new(CapsuleScript::default()),
            verify_gate: tokio::sync::Mutex::new(()),
            begin_gate: tokio::sync::Mutex::new(()),
        })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut CapsuleScript) -> T) -> T {
        f(&mut self.script.lock().unwrap())
    }

    fn count(&self, method: &'static str) {
        self.with(|s| *s.calls.entry(method).or_default() += 1);
    }

    pub fn calls(&self, method: &str) -> u32 {
        self.with(|s| s.calls.get(method).copied().unwrap_or(0))
    }

    async fn latest(&self, thread: Uuid, at_or_below: Option<i64>) -> Result<Option<i64>, CapsuleError> {
        sqlx::query_scalar(
            "SELECT max(n) FROM capsules WHERE thread_id = $1 AND ($2::bigint IS NULL OR n <= $2)",
        )
        .bind(thread)
        .bind(at_or_below)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }
}

#[async_trait]
impl Capsules for ScriptedCapsules {
    async fn begin(
        &self,
        _thread: CapsuleThread,
        _request: CapsuleBegin,
    ) -> Result<CapsuleBeginResult, CapsuleError> {
        self.count("begin");
        drop(self.begin_gate.lock().await);
        if self.with(|s| s.begin_missing) {
            return Ok(CapsuleBeginResult {
                missing: self.sign_uploads(_thread, &_request.blobs)?,
            });
        }
        Ok(CapsuleBeginResult { missing: Vec::new() })
    }

    async fn commit(
        &self,
        thread: CapsuleThread,
        request: CapsuleCommit,
    ) -> Result<CommitOutcome, CapsuleError> {
        self.count("commit");
        let m = request.manifest;
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        sqlx::query("SELECT 1 FROM threads WHERE id = $1 FOR UPDATE")
            .bind(thread.thread_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        let n: i64 = sqlx::query_scalar("SELECT COALESCE(max(n), 0) + 1 FROM capsules WHERE thread_id = $1")
            .bind(thread.thread_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
        let mut stored = m.clone();
        stored.n = Some(n);
        sqlx::query(
            "INSERT INTO capsules (thread_id, n, manifest, at_seq, bytes) VALUES ($1, $2, $3, $4, 0)",
        )
        .bind(thread.thread_id)
        .bind(n)
        .bind(sqlx::types::Json(&stored))
        .bind(m.at_seq)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "UPDATE threads SET capsule_n = $2, capsule_stale = false, capsule_failures = 0,
               capsule_retry_at = NULL WHERE id = $1",
        )
        .bind(thread.thread_id)
        .bind(n)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(CommitOutcome {
            capsule_n: n,
            committed: Committed::none(),
        })
    }

    async fn verify_latest(&self, thread: CapsuleThread) -> Result<VerifyOutcome, CapsuleError> {
        self.count("verify_latest");
        drop(self.verify_gate.lock().await);
        let (fails, scripted) = self.with(|s| (s.verify_fails, s.verify.clone()));
        if fails {
            return Err(CapsuleError::Storage(
                nanode_control::objects::ObjectError::NotConfigured,
            ));
        }
        if let Some(v) = scripted {
            return Ok(v);
        }
        Ok(match self.latest(thread.thread_id, None).await? {
            Some(capsule_n) => VerifyOutcome::Verified { capsule_n },
            None => VerifyOutcome::NoCapsule,
        })
    }

    async fn restore_plan(&self, thread: CapsuleThread, n: Option<i64>) -> Result<RestorePlan, CapsuleError> {
        self.count("restore_plan");
        if self.with(|s| s.plan_fails) {
            return Err(CapsuleError::Storage(
                nanode_control::objects::ObjectError::NotConfigured,
            ));
        }
        let Some(found) = self.latest(thread.thread_id, n).await? else {
            return Err(CapsuleError::NoCapsule);
        };
        if n.is_some_and(|n| n != found) {
            return Err(CapsuleError::NoCapsule);
        }
        let fallback_n = self.latest(thread.thread_id, Some(found - 1)).await?;
        let stored: sqlx::types::Json<Manifest> =
            sqlx::query_scalar("SELECT manifest FROM capsules WHERE thread_id = $1 AND n = $2")
                .bind(thread.thread_id)
                .bind(found)
                .fetch_one(&self.pool)
                .await
                .map_err(db_err)?;
        self.with(|s| s.plans.push(found));
        Ok(RestorePlan {
            restore: Restore {
                manifest: stored.0,
                blobs: BTreeMap::new(),
            },
            fallback_n,
        })
    }

    fn sign_uploads(
        &self,
        _thread: CapsuleThread,
        blobs: &[nanode_proto::daemon::BlobSize],
    ) -> Result<Vec<nanode_proto::daemon::MissingBlob>, CapsuleError> {
        Ok(blobs
            .iter()
            .map(|b| {
                let n = self.with(|s| {
                    s.signed += 1;
                    s.signed
                });
                nanode_proto::daemon::MissingBlob {
                    sha256: b.sha256.clone(),
                    put_url: nanode_proto::Secret::new(format!(
                        "scripted://PUT/{}?bytes={}&n={n}",
                        b.sha256.as_str(),
                        b.bytes
                    )),
                }
            })
            .collect())
    }

    async fn sweep_blobs(&self) -> Result<u64, CapsuleError> {
        self.count("sweep_blobs");
        Ok(0)
    }

    async fn delete_all(&self, thread: CapsuleThread) -> Result<(), CapsuleError> {
        self.count("delete_all");
        if self.with(|s| s.delete_all_fails) {
            return Err(CapsuleError::Storage(
                nanode_control::objects::ObjectError::NotConfigured,
            ));
        }
        self.with(|s| s.deleted.push(thread.thread_id));
        Ok(())
    }
}

// ---- GitHub -----------------------------------------------------------------

/// The installation [`MemGitHub`] reports for a repository it was not told
/// about.
pub const DEFAULT_INSTALLATION: u64 = 1;

/// The repository every test thread uses by default, on
/// [`DEFAULT_INSTALLATION`].
pub const DEFAULT_REPO: &str = "acme/web";

/// A stable GitHub id for a name (a login or `owner/name`).
pub fn github_id(name: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.to_ascii_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    i64::try_from(h >> 12).unwrap_or(1).max(1)
}

/// The GitHub login [`TestApp::link`] gives a user.
pub fn login_of(user: Uuid) -> String {
    format!("gh-{}", &user.simple().to_string()[..12])
}

/// GitHub in memory: the App is installed on every repository (under
/// [`DEFAULT_INSTALLATION`] unless [`MemGitHub::install`] says otherwise),
/// `main` is the default branch, and every `open_pull_request` opens one.
/// Every login may push to every repository and is the GitHub user
/// [`github_id`] names, unless a test says otherwise. Whether a repository
/// is linked to a user is the database's business: a repository here is
/// "installed but not linked" until a test links it.
#[derive(Default)]
pub struct MemGitHub {
    pub opened: Mutex<Vec<(RepoName, NewPullRequest)>>,
    /// Installation per lower-case `owner/name`; `None` for "not installed".
    pub installs: Mutex<HashMap<String, Option<u64>>>,
    /// `(lower-case owner/name, login)` whose permission is only `read`.
    pub read_only: Mutex<Vec<(String, String)>>,
    /// Logins now held by another GitHub user.
    pub taken_over: Mutex<Vec<String>>,
    /// Permission checks fail as GitHub being down.
    pub permission_fails: std::sync::atomic::AtomicBool,
    /// Permission checks asked.
    pub permission_calls: AtomicU64,
    calls: AtomicU64,
}

impl MemGitHub {
    pub fn open_calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    /// Report `installation` (or none) for `owner/name`.
    pub fn install(&self, full_name: &str, installation: Option<u64>) {
        self.installs
            .lock()
            .unwrap()
            .insert(full_name.to_ascii_lowercase(), installation);
    }

    /// The repositories GitHub lists for `installation`: those
    /// [`MemGitHub::install`] put there, and [`DEFAULT_REPO`] on the default
    /// installation unless it was moved.
    pub fn repos_of(&self, installation: u64) -> Vec<String> {
        let installs = self.installs.lock().unwrap();
        let mut repos: Vec<String> = installs
            .iter()
            .filter(|(_, i)| **i == Some(installation))
            .map(|(r, _)| r.clone())
            .collect();
        if installation == DEFAULT_INSTALLATION && !installs.contains_key(DEFAULT_REPO) {
            repos.push(DEFAULT_REPO.to_owned());
        }
        repos.sort();
        repos
    }
}

#[async_trait]
impl GitHubApi for MemGitHub {
    async fn installation(&self, repo: &RepoName) -> Result<Option<u64>, GitHubError> {
        Ok(self
            .installs
            .lock()
            .unwrap()
            .get(&repo.full_name().to_ascii_lowercase())
            .copied()
            .unwrap_or(Some(DEFAULT_INSTALLATION)))
    }

    async fn collaborator_permission(
        &self,
        repo: &RepoName,
        _installation_id: u64,
        login: &str,
    ) -> Result<Option<Collaborator>, GitHubError> {
        self.permission_calls.fetch_add(1, Ordering::SeqCst);
        if self.permission_fails.load(Ordering::SeqCst) {
            return Err(GitHubError::Upstream { status: Some(502) });
        }
        let key = (repo.full_name().to_ascii_lowercase(), login.to_owned());
        let read_only = self.read_only.lock().unwrap().contains(&key);
        let taken = self.taken_over.lock().unwrap().iter().any(|l| l == login);
        Ok(Some(Collaborator {
            user_id: github_id(login) + i64::from(taken),
            permission: if read_only { "read" } else { "write" }.to_owned(),
        }))
    }

    async fn installation_repositories(
        &self,
        installation_id: u64,
    ) -> Result<Option<Vec<RepoMeta>>, GitHubError> {
        Ok(Some(
            self.repos_of(installation_id)
                .into_iter()
                .map(|full_name| RepoMeta {
                    id: github_id(&full_name),
                    full_name,
                    default_branch: "main".to_owned(),
                })
                .collect(),
        ))
    }

    async fn failed_jobs(
        &self,
        _repo: &RepoName,
        _run_id: u64,
        _attempt: u64,
    ) -> Result<Vec<Job>, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn job_log(
        &self,
        _repo: &RepoName,
        _job_id: u64,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn default_branch(&self, _repo: &RepoName) -> Result<String, GitHubError> {
        Ok("main".to_owned())
    }

    async fn git_token(&self, _repo: &RepoName) -> Result<InstallationToken, GitHubError> {
        Err(GitHubError::NotConfigured)
    }

    async fn open_pull_request(
        &self,
        repo: &RepoName,
        pr: &NewPullRequest,
    ) -> Result<PullRequest, GitHubError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut opened = self.opened.lock().unwrap();
        opened.push((repo.clone(), pr.clone()));
        let number = opened.len() as u64;
        Ok(PullRequest {
            number,
            url: format!("https://github.example/{}/pull/{number}", repo.full_name()),
        })
    }
}

// ---- The service ------------------------------------------------------------

/// The whole service on a loopback port, with the stand-ins above.
pub struct TestApp {
    pub db: TestDb,
    pub jwks: Jwks,
    pub addr: SocketAddr,
    pub core: Core,
    pub provider: Arc<StubProvider>,
    pub github: Arc<MemGitHub>,
    pub capsules: Arc<ScriptedCapsules>,
    /// The bucket stored artifacts go to.
    pub objects: Arc<MemoryStore>,
    pub http: reqwest::Client,
}

/// What [`TestApp::start_wrapping_objects`] puts around the bucket.
type WrapObjects<'a> = Box<dyn FnOnce(Arc<MemoryStore>) -> Arc<dyn ObjectStore> + 'a>;

/// The cron endpoints' bearer in tests.
pub const CRON_SECRET: &str = "nanode-dummy-cron";

/// Timings short enough for tests. The tick never runs on its own; tests
/// call `core.tick()`.
pub fn fast_tunables() -> Tunables {
    Tunables {
        provider_backoff: Duration::from_millis(10),
        hello_timeout: Duration::from_secs(5),
        usage_wait: Duration::from_millis(500),
        create_auth_users: true,
        capacity_backoff: Duration::from_millis(50),
        capacity_backoff_max: Duration::from_millis(400),
        // Tests make requests far faster than a person; the limit's own
        // tests set it low.
        user_requests_per_sec: 100_000,
        user_request_burst: 100_000,
        address_requests_per_sec: 100_000,
        address_request_burst: 100_000,
        // Like the reaper's timer (`tick_interval`), the sweep's runs only
        // where a test sets it.
        sweep_first_after: Duration::from_secs(3600),
        ..Tunables::default()
    }
}

impl TestApp {
    pub async fn start(db: TestDb) -> Self {
        Self::start_with(db, |_| {}).await
    }

    pub async fn start_with(db: TestDb, tune: impl FnOnce(&mut Tunables)) -> Self {
        Self::start_full(db, tune, |_| {}, None).await
    }

    /// With the configuration changed by `configure`, and `pool` in place of
    /// the test database's own.
    pub async fn start_full(
        db: TestDb,
        tune: impl FnOnce(&mut Tunables),
        configure: impl FnOnce(&mut Config),
        pool: Option<PgPool>,
    ) -> Self {
        Self::start_inner(db, tune, configure, pool, true, None, None).await
    }

    /// Like [`TestApp::start_with`], with `push` as the push sender.
    pub async fn start_with_push(
        db: TestDb,
        tune: impl FnOnce(&mut Tunables),
        push: Arc<dyn nanode_control::push::Pusher>,
    ) -> Self {
        Self::start_inner(db, tune, |_| {}, None, true, None, Some(push)).await
    }

    /// Like [`TestApp::start_full`], with the control plane's bucket the one
    /// `wrap` makes around [`TestApp::objects`] (a store that hangs or
    /// misbehaves for some keys).
    pub async fn start_wrapping_objects(
        db: TestDb,
        tune: impl FnOnce(&mut Tunables),
        configure: impl FnOnce(&mut Config),
        wrap: impl FnOnce(Arc<MemoryStore>) -> Arc<dyn ObjectStore>,
    ) -> Self {
        Self::start_inner(db, tune, configure, None, true, Some(Box::new(wrap)), None).await
    }

    /// With the real GitHub client, which `configure` points at a fake
    /// GitHub (`github_api_url`, `github_git_url`, `github_app`).
    /// [`TestApp::github`] is then not used by the control plane.
    pub async fn start_real_github(
        db: TestDb,
        tune: impl FnOnce(&mut Tunables),
        configure: impl FnOnce(&mut Config),
    ) -> Self {
        Self::start_inner(db, tune, configure, None, false, None, None).await
    }

    async fn start_inner(
        db: TestDb,
        tune: impl FnOnce(&mut Tunables),
        configure: impl FnOnce(&mut Config),
        pool: Option<PgPool>,
        mem_github: bool,
        wrap: Option<WrapObjects<'_>>,
        push: Option<Arc<dyn nanode_control::push::Pusher>>,
    ) -> Self {
        let jwks = Jwks::start().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let mut config = Config::for_tests();
        config.public_base_url = format!("http://{addr}").parse().expect("url");
        config.auth.issuer = jwks.issuer.clone();
        config.auth.jwks_url = jwks.url.clone();
        config.tick_interval = Duration::from_secs(3600);
        config.cron_shared_secret = Some(Secret::new(CRON_SECRET.to_owned()));
        configure(&mut config);
        let provider = StubProvider::new();
        let github = Arc::new(MemGitHub::default());
        let capsules = ScriptedCapsules::new(db.pool.clone());
        let objects = Arc::new(MemoryStore::new());
        let mut tunables = fast_tunables();
        tune(&mut tunables);
        // Like the service's own client: no redirects, and a User-Agent
        // (GitHub, and the fake, refuse REST calls without one).
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("nanode-control-tests")
            .build()
            .expect("client");
        let service = nanode_control::build(
            config,
            Deps {
                pool: Some(pool.unwrap_or_else(|| db.pool.clone())),
                provider: Some(ProviderHandle {
                    name: "stub".to_owned(),
                    provider: provider.clone(),
                }),
                github: mem_github.then(|| github.clone() as Arc<dyn GitHubApi>),
                http: Some(http.clone()),
                tunables: Some(tunables),
                capsules: Some(capsules.clone()),
                objects: Some(match wrap {
                    Some(wrap) => wrap(objects.clone()),
                    None => objects.clone(),
                }),
                push,
                ..Deps::default()
            },
        )
        .await
        .expect("build");
        let core = service.core.clone();
        tokio::spawn(async move {
            let _ = service.serve(listener).await;
        });
        Self {
            db,
            jwks,
            addr,
            core,
            provider,
            github,
            capsules,
            objects,
            http,
        }
    }

    /// Stop this control plane and start another on the same database, as a
    /// restart does. Session tokens stay valid (the signing keys are the
    /// test configuration's); access tokens must be made again.
    pub async fn restart(self) -> Self {
        let TestApp { db, core, .. } = self;
        core.shutdown.cancel();
        Self::start(db).await
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    pub fn ws_url(&self, path: &str) -> String {
        format!("ws://{}{path}", self.addr)
    }

    /// A new user who has connected an Anthropic API key of their own, as
    /// a user who runs a model must (the operator holds no model key;
    /// decision 0033), and an access token for them.
    pub async fn user(&self) -> (Uuid, String) {
        let (user, token) = self.bare_user();
        self.connect_key(user, &nanode_proto::ModelProvider::Anthropic, USER_ANTHROPIC_KEY)
            .await;
        (user, token)
    }

    /// A new user with no model plan or key, and an access token for them.
    pub fn bare_user(&self) -> (Uuid, String) {
        let user = Uuid::new_v4();
        (user, self.jwks.token(user))
    }

    /// Store `key` as `user`'s API key for `provider`, as connecting it in
    /// Settings does once the provider has taken it.
    pub async fn connect_key(&self, user: Uuid, provider: &nanode_proto::ModelProvider, key: &str) {
        assert!(self.core.ensure_user(user).await.unwrap(), "the user exists");
        let sealed = nanode_control::model_accounts::seal_credential(
            &self.core.config.secrets_keys,
            user,
            provider,
            &nanode_proto::client::ModelAccountKind::ApiKey,
            key,
        )
        .unwrap();
        self.core
            .store
            .put_model_account(
                user,
                &nanode_control::store::NewModelAccount {
                    provider: provider.as_str(),
                    kind: "api_key",
                    label: "…test",
                    plan: None,
                    sealed,
                    client_id: None,
                    access_expires_at: None,
                    refresh_not_before: None,
                },
            )
            .await
            .unwrap();
    }

    pub async fn post(&self, token: &str, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .post(self.url(path))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .expect("request");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    pub async fn patch(&self, token: &str, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .http
            .patch(self.url(path))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .expect("request");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    pub async fn delete(&self, token: &str, path: &str) -> (u16, Value) {
        let r = self
            .http
            .delete(self.url(path))
            .bearer_auth(token)
            .send()
            .await
            .expect("request");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// `POST /internal/cron/{what}` with `bearer` (none when `None`).
    pub async fn cron(&self, what: &str, bearer: Option<&str>) -> (u16, Value) {
        let mut req = self.http.post(self.url(&format!("/internal/cron/{what}")));
        if let Some(b) = bearer {
            req = req.bearer_auth(b);
        }
        let r = req.send().await.expect("request");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// Set the token's user's two sleep intervals.
    pub async fn intervals(&self, token: &str, idle_to_warm_secs: u64, warm_to_cold_secs: u64) {
        let (status, body) = self
            .patch(
                token,
                "/v1/me/settings",
                json!({ "idle_to_warm_secs": idle_to_warm_secs, "warm_to_cold_secs": warm_to_cold_secs }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }

    /// The states the thread's `thread.state` events moved it to, in order.
    pub async fn states(&self, thread: Uuid) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT data->>'state' FROM events WHERE thread_id = $1 AND type = 'thread.state' ORDER BY seq",
        )
        .bind(thread)
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }

    pub async fn get(&self, token: &str, path: &str) -> (u16, Value) {
        let r = self
            .http
            .get(self.url(path))
            .bearer_auth(token)
            .send()
            .await
            .expect("request");
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// Create a thread (no message), returning its id.
    pub async fn thread(&self, token: &str) -> Uuid {
        let id = Uuid::new_v4();
        let (status, body) = self.post(token, "/v1/threads", json!({ "id": id })).await;
        assert_eq!(status, 201, "{body}");
        id
    }

    /// The user an access token names.
    pub async fn user_of(&self, token: &str) -> Uuid {
        self.core
            .verifier
            .verify(token)
            .await
            .expect("valid token")
            .user_id
    }

    /// Link the token's user to the GitHub account [`login_of`] names, with
    /// every repository [`MemGitHub`] lists for `installation`, as a
    /// confirmed linking does. Replaces the user's link.
    pub async fn link(&self, token: &str, installation: u64) {
        let repos = self.github.repos_of(installation);
        let repos: Vec<&str> = repos.iter().map(String::as_str).collect();
        self.link_repos(token, &[(installation, &repos)]).await;
    }

    /// Link the token's user with exactly these repositories, by
    /// installation. Replaces the user's link.
    pub async fn link_repos(&self, token: &str, installations: &[(u64, &[&str])]) {
        let user = self.user_of(token).await;
        self.core.ensure_user(user).await.unwrap();
        let login = login_of(user);
        let found = FoundLink {
            github_user_id: github_id(&login),
            github_login: login,
            installations: installations
                .iter()
                .map(|(id, repos)| FoundInstallation {
                    installation_id: i64::try_from(*id).unwrap(),
                    account: repos
                        .first()
                        .and_then(|r| r.split_once('/'))
                        .map_or("acme", |(o, _)| o)
                        .to_owned(),
                    repos: repos
                        .iter()
                        .map(|r| FoundRepo {
                            id: github_id(r),
                            full_name: (*r).to_owned(),
                        })
                        .collect(),
                })
                .collect(),
        };
        self.core.store.replace_github_link(user, &found).await.unwrap();
        self.core.github_state.forget_user(user);
    }

    /// Create a thread with the repository `acme/web`, linked to the
    /// token's user, returning its id.
    pub async fn thread_with_repo(&self, token: &str) -> Uuid {
        self.link(token, DEFAULT_INSTALLATION).await;
        let id = Uuid::new_v4();
        let (status, body) = self
            .post(
                token,
                "/v1/threads",
                json!({ "id": id, "repo": { "provider": "github", "owner": "acme", "name": "web" } }),
            )
            .await;
        assert_eq!(status, 201, "{body}");
        id
    }

    /// Send a message over HTTP, returning its seq.
    pub async fn message(&self, token: &str, thread: Uuid, client_msg_id: &str, text: &str) -> i64 {
        let (status, body) = self
            .post(
                token,
                &format!("/v1/threads/{thread}/messages"),
                json!({ "client_msg_id": client_msg_id, "text": text }),
            )
            .await;
        assert_eq!(status, 202, "{body}");
        body["seq"].as_i64().expect("seq")
    }

    /// The thread's state as stored.
    pub async fn state(&self, thread: Uuid) -> String {
        self.core.store.thread(thread).await.unwrap().unwrap().state
    }

    /// Wait until the thread is in `state`.
    /// Until the service has seen the thread's daemon connection end: a
    /// test's side closing it is not enough for the service to know.
    pub async fn wait_daemon_gone(&self, thread: Uuid) {
        let gone = tokio::time::timeout(WAIT, async {
            while self.core.hub.daemon(thread).is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(gone.is_ok(), "the service still has {thread}'s daemon");
    }

    pub async fn wait_state(&self, thread: Uuid, state: &str) {
        let ok = tokio::time::timeout(WAIT, async {
            loop {
                if self.state(thread).await == state {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(
            ok.is_ok(),
            "thread never reached {state}; it is {}",
            self.state(thread).await
        );
    }

    /// Every event type of the thread, in seq order.
    pub async fn event_types(&self, thread: Uuid) -> Vec<(i64, String)> {
        sqlx::query_as("SELECT seq, type FROM events WHERE thread_id = $1 ORDER BY seq")
            .bind(thread)
            .fetch_all(&self.db.pool)
            .await
            .unwrap()
    }

    /// Wake the thread with a message and connect its daemon with the
    /// boot token; the thread is then `active`.
    pub async fn running_daemon(&self, token: &str, thread: Uuid) -> (DaemonConn, Welcome) {
        let boots = self.provider.with(|s| s.boots.len());
        self.message(token, thread, &format!("m-{}", Uuid::new_v4().simple()), "hello")
            .await;
        let boot = self.provider.boot(boots + 1).await;
        let mut d = DaemonConn::connect(self, Some(&boot.boot_token))
            .await
            .expect("daemon accepted");
        let welcome = d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
        d.send(&DaemonToControl::Status(status(None, 0))).await;
        self.wait_state(thread, "active").await;
        (d, welcome)
    }
}

/// A push sender that sends nothing and records, for each committed event
/// that calls for a push ([`nanode_control::push::kind_of`]), its thread,
/// type and push kind.
#[derive(Debug, Default)]
pub struct PushLog(Mutex<Vec<(Uuid, String, &'static str)>>);

impl PushLog {
    pub fn pushes(&self) -> Vec<(Uuid, String, &'static str)> {
        self.0.lock().unwrap().clone()
    }
}

impl nanode_control::push::Pusher for PushLog {
    fn committed(&self, _core: &Core, _user_id: Uuid, events: &[nanode_proto::Event]) {
        let mut log = self.0.lock().unwrap();
        for e in events {
            if let Some(kind) = nanode_control::push::kind_of(e) {
                log.push((e.thread_id, e.event_type.clone(), kind.as_str()));
            }
        }
    }
}

// ---- Sockets ----------------------------------------------------------------

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn ws_connect(url: &str, token: Option<&str>) -> Ws {
    let mut req = url.into_client_request().expect("request");
    if let Some(token) = token {
        req.headers_mut().insert(
            "authorization",
            format!("Bearer {token}").parse().expect("header"),
        );
    }
    let (ws, _) = tokio_tungstenite::connect_async(req).await.expect("upgrade");
    ws
}

/// What a socket read gave.
#[derive(Debug)]
pub enum Read<T> {
    Msg(T),
    Closed(u16),
}

async fn read_text(ws: &mut Ws) -> Read<String> {
    loop {
        let frame = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("frame in time");
        match frame {
            Some(Ok(Message::Text(t))) => return Read::Msg(t.to_string()),
            Some(Ok(Message::Close(frame))) => {
                return Read::Closed(frame.map_or(1005, |f| u16::from(f.code)));
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Read::Closed(1006),
        }
    }
}

/// A daemon's connection.
pub struct DaemonConn {
    ws: Ws,
}

pub fn hello(boot_id: Uuid, last_input_seq: i64, next_event_n: i64, turn_id: Option<Uuid>) -> Hello {
    Hello {
        protocol: 1,
        daemon_version: "0.1.0".to_owned(),
        boot_id,
        harness: HarnessInfo {
            name: "pi".to_owned(),
            version: "0".to_owned(),
        },
        start: StartKind::Fresh,
        last_input_seq,
        next_event_n,
        turn_id,
        open_approvals: Vec::new(),
        capabilities: Vec::new(),
    }
}

pub fn status(turn_id: Option<Uuid>, last_input_seq: i64) -> Status {
    Status {
        turn_id,
        last_input_seq,
        last_activity_at: Utc::now(),
        terminals: Vec::new(),
        tasks: Vec::new(),
        desktop: DesktopInfo {
            running: false,
            control: ControlHolder::Agent,
        },
        dirty: false,
        harness: HarnessStatus::Running,
    }
}

/// A daemon event with raw data.
pub fn ev(n: i64, event_type: &str, turn_id: Option<Uuid>, data: Value) -> DaemonToControl {
    DaemonToControl::Event(DaemonEvent {
        n,
        ts: Utc::now(),
        event_type: event_type.to_owned(),
        turn_id,
        data,
    })
}

pub fn turn_started(n: i64, turn: Uuid, input_seqs: &[i64]) -> DaemonToControl {
    ev(
        n,
        "turn.started",
        Some(turn),
        json!({ "trigger": "user", "input_seqs": input_seqs }),
    )
}

pub fn turn_completed(n: i64, turn: Uuid) -> DaemonToControl {
    ev(
        n,
        "turn.completed",
        Some(turn),
        json!({ "status": "completed", "duration_ms": 5 }),
    )
}

pub fn item(n: i64, event_type: &str, turn: Uuid, id: &str, text: &str) -> DaemonToControl {
    ev(
        n,
        event_type,
        Some(turn),
        json!({ "item": { "id": id, "title": "Message", "kind": "agent_message", "text": text } }),
    )
}

impl DaemonConn {
    /// Open `/v1/daemon/ws`. `Err` is the close code when the server
    /// refuses before `hello`.
    pub async fn connect(app: &TestApp, token: Option<&str>) -> Result<Self, u16> {
        let mut ws = ws_connect(&app.ws_url("/v1/daemon/ws"), token).await;
        // A refusal closes at once; an accepted connection waits for hello.
        match tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            Err(_) => Ok(Self { ws }),
            Ok(Some(Ok(Message::Close(frame)))) => Err(frame.map_or(1005, |f| u16::from(f.code))),
            Ok(other) => panic!("unexpected frame before hello: {other:?}"),
        }
    }

    pub async fn send(&mut self, msg: &DaemonToControl) {
        let text = serde_json::to_string(msg).expect("encode");
        self.ws.send(Message::text(text)).await.expect("send");
    }

    pub async fn send_raw(&mut self, text: &str) {
        self.ws.send(Message::text(text.to_owned())).await.expect("send");
    }

    pub async fn read(&mut self) -> Read<ControlToDaemon> {
        match read_text(&mut self.ws).await {
            Read::Msg(t) => Read::Msg(serde_json::from_str(&t).expect("control message")),
            Read::Closed(c) => Read::Closed(c),
        }
    }

    pub async fn recv(&mut self) -> ControlToDaemon {
        match self.read().await {
            Read::Msg(m) => m,
            Read::Closed(c) => panic!("daemon socket closed with {c}"),
        }
    }

    /// Wait for the close; messages before it are skipped.
    pub async fn closed(&mut self) -> u16 {
        loop {
            if let Read::Closed(c) = self.read().await {
                return c;
            }
        }
    }

    /// Every message that arrives within `dur` (stopping at a close).
    pub async fn drain(&mut self, dur: Duration) -> Vec<ControlToDaemon> {
        let mut out = Vec::new();
        let end = tokio::time::Instant::now() + dur;
        loop {
            match tokio::time::timeout_at(end, self.ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => {
                    out.push(serde_json::from_str(&t).expect("control message"));
                }
                Ok(Some(Ok(Message::Close(_))) | Some(Err(_)) | None) | Err(_) => return out,
                Ok(Some(Ok(_))) => {}
            }
        }
    }

    pub async fn hello(&mut self, h: Hello) -> Welcome {
        self.send(&DaemonToControl::Hello(h)).await;
        match self.recv().await {
            ControlToDaemon::Welcome(w) => w,
            other => panic!("expected welcome, got {other:?}"),
        }
    }

    /// Read until a message `pick` accepts.
    pub async fn until<T>(&mut self, mut pick: impl FnMut(&ControlToDaemon) -> Option<T>) -> T {
        loop {
            let msg = self.recv().await;
            if let Some(t) = pick(&msg) {
                return t;
            }
        }
    }

    /// Wait for `capsule.write` and answer it. With `commit`, commit the
    /// fixture manifest (input mark `mark`) first, as a daemon writing a
    /// capsule does; without, answer that the capsule failed. Returns the
    /// `n` committed.
    pub async fn write_capsule(&mut self, thread: Uuid, commit: bool, mark: i64) -> Option<i64> {
        let id = self
            .until(|m| match m {
                ControlToDaemon::Req(r) if matches!(r.call, ControlCall::CapsuleWrite(_)) => Some(r.id),
                _ => None,
            })
            .await;
        if !commit {
            self.send(&DaemonToControl::Res(Response {
                id,
                ok: false,
                result: None,
                error: Some(nanode_proto::common::ErrorInfo::new(
                    nanode_proto::codes::UNAVAILABLE,
                    "scripted capsule failure",
                )),
            }))
            .await;
            return None;
        }
        let n = self.commit_capsule(thread, mark).await;
        self.send(&DaemonToControl::Res(Response {
            id,
            ok: true,
            result: Some(json!({ "capsule_n": n, "skipped": false })),
            error: None,
        }))
        .await;
        Some(n)
    }

    /// `capsule.commit` of the fixture manifest; returns the `n` assigned.
    pub async fn commit_capsule(&mut self, thread: Uuid, mark: i64) -> i64 {
        let req_id = 9000 + u64::from(Uuid::new_v4().as_u128() as u16);
        self.send(&DaemonToControl::Req(DaemonRequest {
            id: req_id,
            key: format!("cap-{req_id}-commit"),
            call: DaemonCall::CapsuleCommit(CapsuleCommit {
                manifest: manifest(thread, None, mark),
            }),
        }))
        .await;
        let res = self
            .until(|m| match m {
                ControlToDaemon::Res(r) if r.id == req_id => Some(r.clone()),
                _ => None,
            })
            .await;
        assert!(res.ok, "capsule.commit refused: {:?}", res.error);
        res.result.as_ref().unwrap()["capsule_n"]
            .as_i64()
            .expect("capsule_n")
    }

    /// Send an event and return its ack's seq.
    pub async fn event(&mut self, msg: DaemonToControl) -> Option<i64> {
        let n = match &msg {
            DaemonToControl::Event(e) => e.n,
            _ => panic!("not an event"),
        };
        self.send(&msg).await;
        self.until(|m| match m {
            ControlToDaemon::EventAck(a) if a.n == n => Some(a.seq),
            _ => None,
        })
        .await
    }
}

/// A client's socket.
pub struct ClientConn {
    ws: Ws,
}

impl ClientConn {
    pub async fn connect(app: &TestApp, token: Option<&str>, device: Option<Uuid>) -> Self {
        let path = match device {
            Some(d) => format!("/v1/ws?device_id={d}"),
            None => "/v1/ws".to_owned(),
        };
        Self {
            ws: ws_connect(&app.ws_url(&path), token).await,
        }
    }

    /// Connect and read `ready`.
    pub async fn open(app: &TestApp, token: &str) -> Self {
        let mut c = Self::connect(app, Some(token), Some(Uuid::new_v4())).await;
        match c.recv().await {
            ServerMsg::Ready(_) => c,
            other => panic!("expected ready, got {other:?}"),
        }
    }

    pub async fn send(&mut self, op: &ClientOp) {
        let text = serde_json::to_string(op).expect("encode");
        self.ws.send(Message::text(text)).await.expect("send");
    }

    pub async fn send_json(&mut self, v: Value) {
        self.ws.send(Message::text(v.to_string())).await.expect("send");
    }

    pub async fn read(&mut self) -> Read<ServerMsg> {
        match read_text(&mut self.ws).await {
            Read::Msg(t) => Read::Msg(serde_json::from_str(&t).expect("server message")),
            Read::Closed(c) => Read::Closed(c),
        }
    }

    pub async fn recv(&mut self) -> ServerMsg {
        match self.read().await {
            Read::Msg(m) => m,
            Read::Closed(c) => panic!("client socket closed with {c}"),
        }
    }

    /// Next message other than `thread.patch`.
    pub async fn recv_skip_patches(&mut self) -> ServerMsg {
        loop {
            match self.recv().await {
                ServerMsg::ThreadPatch(_) => {}
                m => return m,
            }
        }
    }

    pub async fn closed(&mut self) -> u16 {
        loop {
            if let Read::Closed(c) = self.read().await {
                return c;
            }
        }
    }

    pub async fn until<T>(&mut self, mut pick: impl FnMut(&ServerMsg) -> Option<T>) -> T {
        loop {
            let msg = self.recv().await;
            if let Some(t) = pick(&msg) {
                return t;
            }
        }
    }
}

// ---- Binary frames and the captured log (phase 6) ---------------------------

/// Any frame a socket gave, pings and pongs left out.
#[derive(Debug)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
    Closed(u16),
}

async fn read_frame(ws: &mut Ws) -> Frame {
    loop {
        let frame = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("frame in time");
        match frame {
            Some(Ok(Message::Text(t))) => return Frame::Text(t.to_string()),
            Some(Ok(Message::Binary(b))) => return Frame::Binary(b.to_vec()),
            Some(Ok(Message::Close(frame))) => {
                return Frame::Closed(frame.map_or(1005, |f| u16::from(f.code)));
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Frame::Closed(1006),
        }
    }
}

/// The next frame within `dur`, or `None`.
async fn frame_within(ws: &mut Ws, dur: Duration) -> Option<Frame> {
    tokio::time::timeout(dur, read_frame(ws)).await.ok()
}

impl DaemonConn {
    pub async fn send_binary(&mut self, bytes: Vec<u8>) {
        self.ws.send(Message::binary(bytes)).await.expect("send");
    }

    /// The next frame, text or binary.
    pub async fn frame(&mut self) -> Frame {
        read_frame(&mut self.ws).await
    }

    /// The next frame within `dur`, or `None`.
    pub async fn frame_within(&mut self, dur: Duration) -> Option<Frame> {
        frame_within(&mut self.ws, dur).await
    }

    /// Close the connection from the daemon's side.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

impl ClientConn {
    pub async fn send_binary(&mut self, bytes: Vec<u8>) {
        self.ws.send(Message::binary(bytes)).await.expect("send");
    }

    /// Send without failing the test when the server has closed.
    pub async fn try_send_binary(&mut self, bytes: Vec<u8>) -> bool {
        self.ws.send(Message::binary(bytes)).await.is_ok()
    }

    /// The next frame, text or binary.
    pub async fn frame(&mut self) -> Frame {
        read_frame(&mut self.ws).await
    }

    /// The next frame within `dur`, or `None`.
    pub async fn frame_within(&mut self, dur: Duration) -> Option<Frame> {
        frame_within(&mut self.ws, dur).await
    }

    /// Close the socket from the client's side.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

/// Everything the service logged, at every level, in this test binary.
#[derive(Clone)]
pub struct CapturedLog(Arc<Mutex<Vec<u8>>>);

impl CapturedLog {
    /// Whether `needle` appears anywhere in what was logged.
    pub fn contains(&self, needle: &str) -> bool {
        let bytes = self.0.lock().unwrap();
        String::from_utf8_lossy(&bytes).contains(needle)
    }

    /// How many logged lines hold every one of `needles`.
    pub fn lines_with(&self, needles: &[&str]) -> usize {
        let bytes = self.0.lock().unwrap();
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|l| needles.iter().all(|n| l.contains(n)))
            .count()
    }
}

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Capture the log of this test binary from now on (installed once).
pub fn capture_log() -> CapturedLog {
    static LOG: std::sync::OnceLock<CapturedLog> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let writer = buf.clone();
        // Everything this crate logs; the WebSocket library's own frame
        // tracing is left out (it is off in any deployment).
        let filter = tracing_subscriber::EnvFilter::new(
            "debug,tungstenite=info,tokio_tungstenite=info,nanode_control=trace",
        );
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(move || LogWriter(writer.clone()))
            .try_init();
        CapturedLog(buf)
    })
    .clone()
}

/// Tables in `public` with a row whose text holds `needle`, with how many.
pub async fn rows_holding(pool: &PgPool, needle: &str) -> Vec<(String, i64)> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut out = Vec::new();
    for table in tables {
        // The table names come from the catalogue, not from input.
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM public.\"{table}\" t WHERE t::text LIKE '%' || $1 || '%'"
        )))
        .bind(needle)
        .fetch_one(pool)
        .await
        .unwrap();
        if count > 0 {
            out.push((table, count));
        }
    }
    out
}
