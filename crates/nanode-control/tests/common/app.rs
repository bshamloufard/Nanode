//! The whole service on a loopback port, and what a test does with it.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use nanode_control::config::Config;
use nanode_control::objects::ObjectStore;
use nanode_control::objects::memory::MemoryStore;
use nanode_control::seams::GitHubApi;
use nanode_control::store::{FoundInstallation, FoundLink, FoundRepo};
use nanode_control::{Core, Deps, ProviderHandle, Tunables};
use nanode_proto::Secret;
use nanode_proto::daemon::{DaemonToControl, Welcome};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    DEFAULT_INSTALLATION, DaemonConn, Jwks, MemGitHub, ScriptedCapsules, StubProvider, TestDb, WAIT,
    github_id, hello, login_of, status,
};

/// The Anthropic key [`TestApp::user`] connects, a dummy. A test that calls
/// a fake Anthropic connects the fake's key instead
/// ([`TestApp::connect_key`]).
pub const USER_ANTHROPIC_KEY: &str = "sk-ant-fake-nanode-tests";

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
