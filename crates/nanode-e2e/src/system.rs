//! [`System`]: everything a phase's exit test runs against, started inside
//! the test and torn down when the value goes, even when the test panics.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once};
use std::time::Duration;

use anyhow::Context as _;
use nanode_control::config::{
    ApnsConfig, Config, GitHubAppConfig, LocalSandboxConfig, S3Config, SandboxProviderConfig,
    SignInAdminConfig,
};
use nanode_control::{Core, Deps, Tunables};
use nanode_fakes::anthropic::{FakeAnthropic, FakeAnthropicConfig};
use nanode_fakes::apns::{FakeApns, FakeApnsConfig};
use nanode_fakes::github::{AppInfo, FakeGitHub, FakeGitHubConfig, UserInfo};
use nanode_fakes::s3::{FakeS3, FakeS3Config};
use nanode_fakes::supabase_auth::{FakeSupabaseAuth, FakeSupabaseAuthConfig, TokenSpec};
use nanode_proto::Secret;
use nanode_sandbox::local::{LocalConfig, LocalProvider, RunChange};
use nanode_sandbox::{LABEL_THREAD, ProviderCheckHooks as _, SandboxInfo, SandboxProvider as _};
use sha2::{Digest as _, Sha256};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::bins::{Bins, bins};
use crate::db::TestDb;
use crate::nanode::Device;
use crate::relay::Relay;

/// The owner of the seeded repository.
pub const REPO_OWNER: &str = "acme";
/// The seeded repository.
pub const REPO_NAME: &str = "web";
/// Its default branch.
pub const DEFAULT_BRANCH: &str = "main";
/// The one file it holds.
pub const SEED_FILE: &str = "README.md";
/// That file's contents.
pub const SEED_TEXT: &str = "Hello, world\n";

/// What a local machine costs per second in the rate table the harness
/// gives the control plane (`NANODE_RATES_FILE`), running or paused alike,
/// so a thread's sandbox cost is its sandbox seconds times this. The
/// provider is free by default; a price makes sandbox cost visible.
pub const LOCAL_MACHINE_MICROS_PER_SEC: i64 = 100;

/// That rate table: $0.36 an hour is 100 micro-dollars a second.
const RATES_FILE: &str = r#"{
  "providers": {
    "local": {
      "running": { "vcpu_hour": 0.36 },
      "paused": { "disk_gib_hour": 0.36 },
      "sizes": { "local": { "vcpus": 1, "memory_gib": 1, "disk_gib": 1 } }
    }
  }
}
"#;

/// The bundle id devices register with: the topic the fake APNs accepts.
pub const BUNDLE_ID: &str = nanode_fakes::apns::DEFAULT_TOPIC;

/// The longest Unix socket path, in bytes, without its final NUL.
const MAX_SOCKET_PATH: usize = 107;
/// What a machine adds to the provider's root before the daemon's socket:
/// `/nanode-<thread uuid>-<generation>/var/lib/nanode/run/daemon.sock`,
/// with a two-digit generation.
const MACHINE_SOCKET_SUFFIX_LEN: usize =
    "/nanode-".len() + 36 + "-10".len() + "/var/lib/nanode/run/daemon.sock".len();

/// What to change from the defaults when starting a system.
#[derive(Debug, Clone)]
pub struct Options {
    /// Timings and limits of the control plane. The default lets a user set
    /// `idle_to_warm_secs` and `warm_to_cold_secs` as low as one second
    /// (the product's lower bounds are a minute and an hour).
    pub tunables: Tunables,
    /// How often the control plane's reaper ticks (`config.tick_interval`);
    /// `None` keeps the configuration's default.
    pub tick_interval: Option<Duration>,
    /// Sign the user in on [`System::device`] with `nanode login`.
    pub sign_in: bool,
    /// The user the daemons run the agent as. Needs the tests to run as
    /// root, and the user to exist; the system is skipped otherwise.
    pub agent_user: Option<String>,
    /// Give the control plane the fake Supabase Auth's secret key, so
    /// deleting an account deletes the sign-in user too.
    pub delete_sign_in: bool,
    /// Start this instead of the real `nanoded`: a path that does not
    /// exist gives machines whose daemon never connects.
    pub daemon_bin: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tunables: Tunables {
                create_auth_users: true,
                min_idle_to_warm_secs: 1,
                min_warm_to_cold_secs: 1,
                // The sweep's own timer would run in the middle of a
                // test's checks that nothing touches the provider or
                // storage; a test sweeps with the cron route.
                sweep_first_after: Duration::from_secs(3600),
                ..Tunables::default()
            },
            tick_interval: None,
            sign_in: true,
            agent_user: None,
            delete_sign_in: false,
            daemon_bin: None,
        }
    }
}

impl Options {
    /// Options for the sleep tests: the reaper ticks every 200 ms, so a
    /// thread moves within a fraction of a second of its interval.
    pub fn sleepy() -> Self {
        Self {
            tick_interval: Some(Duration::from_millis(200)),
            ..Self::default()
        }
    }
}

/// An event as the database holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    /// Its `seq`.
    pub seq: i64,
    /// Its type.
    pub event_type: String,
    /// Its turn.
    pub turn_id: Option<Uuid>,
    /// Its data.
    pub data: serde_json::Value,
}

/// The lifecycle columns of a thread's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRow {
    /// `threads.state`.
    pub state: String,
    /// `threads.generation`.
    pub generation: i64,
    /// The latest capsule's number.
    pub capsule_n: Option<i64>,
    /// Whether the latest capsule is behind.
    pub capsule_stale: bool,
}

/// A user known to the fake Supabase Auth.
#[derive(Debug, Clone)]
pub struct TestUser {
    /// Their id (`sub`).
    pub id: Uuid,
    /// Their email.
    pub email: String,
    /// Their password.
    pub password: String,
}

/// A whole running system. Every vendor is a fake; Postgres, the control
/// plane, `nanoded`, Pi and git are real.
pub struct System {
    /// The database (the harness may read it to assert; clients never do).
    pub db: TestDb,
    /// The fake model API.
    pub anthropic: FakeAnthropic,
    /// The fake Supabase Auth.
    pub auth: FakeSupabaseAuth,
    /// The fake GitHub.
    pub github: FakeGitHub,
    /// The fake S3 bucket capsules are kept in.
    pub s3: FakeS3,
    /// The fake of Apple's push service, which the control plane pushes to.
    pub apns: FakeApns,
    /// Nanode's App in the fake GitHub.
    pub app: AppInfo,
    /// The control plane's shared state.
    pub core: Core,
    /// The user signed in on [`System::device`].
    pub user: TestUser,
    /// A device of [`System::user`], already signed in.
    pub device: Device,
    /// The binaries in use.
    pub bins: &'static Bins,
    /// The App's installation on `acme`, linked to [`System::user`]
    /// through the linking flow.
    pub installation_id: u64,
    /// The GitHub user [`System::user`] linked: `acme` itself, so admin of
    /// `acme/web`.
    pub github_user: UserInfo,
    control_addr: SocketAddr,
    relay: Relay,
    sandbox_root: PathBuf,
    cron_secret: String,
    agent_user: Option<AgentUser>,
    dir: Option<tempfile::TempDir>,
    serve: Option<JoinHandle<()>>,
    torn_down: bool,
}

impl std::fmt::Debug for System {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("System")
            .field("control_addr", &self.control_addr)
            .field("relay", &self.relay.addr())
            .finish_non_exhaustive()
    }
}

/// Every log record of this test process (the control plane's, the
/// harness's) at `info` and above, and `debug` for Nanode's own crates,
/// whatever `RUST_LOG` prints: a test reads it with [`captured_log`].
static CAPTURED_LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// What the log capture keeps.
const CAPTURE_FILTER: &str = "info,nanode_control=debug,nanode_sandbox=debug,nanode_e2e=debug";

/// The log this test process wrote so far, of every system it started
/// (see [`CAPTURED_LOG`]).
pub fn captured_log() -> Vec<u8> {
    CAPTURED_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Appends what it is given to [`CAPTURED_LOG`].
struct CaptureWriter;

impl std::io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        CAPTURED_LOG
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn init_tracing() {
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;

    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
        let printed = tracing_subscriber::fmt::layer()
            .with_test_writer()
            .with_filter(filter);
        let captured = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(|| CaptureWriter)
            .with_filter(tracing_subscriber::EnvFilter::new(CAPTURE_FILTER));
        let _ = tracing_subscriber::registry()
            .with(printed)
            .with(captured)
            .try_init();
    });
}

/// Why a system did not start: either nothing to run against (skip), or a
/// real failure.
#[derive(Debug)]
pub enum StartError {
    /// `NANODE_TEST_DATABASE_URL` is unset or Pi is not installed.
    Skip(String),
    /// Anything else.
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for StartError {
    fn from(e: anyhow::Error) -> Self {
        Self::Failed(e)
    }
}

/// Starts a system or skips the test, printing why.
#[macro_export]
macro_rules! system_or_skip {
    ($name:expr) => {
        $crate::system_or_skip!($name, $crate::Options::default())
    };
    ($name:expr, $options:expr) => {
        match $crate::System::start_with($options).await {
            Ok(system) => {
                eprintln!(
                    "{}: fake-only (every vendor is a fake; Postgres, the control plane, nanoded, Pi and git are real){}",
                    $name,
                    system.root_note()
                );
                system
            }
            Err($crate::StartError::Skip(why)) => {
                eprintln!("SKIPPED {}: {why}", $name);
                return;
            }
            Err($crate::StartError::Failed(e)) => panic!("starting the system: {e:#}"),
        }
    };
}

/// Whether the tests run as root (effective user id 0).
pub fn running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .map(|l| l.split_whitespace().nth(2) == Some("0"))
        })
        .unwrap_or(false)
}

/// A user the agent runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentUser {
    /// The login name.
    pub name: String,
    /// The user id.
    pub uid: u32,
    /// The primary group id.
    pub gid: u32,
}

impl AgentUser {
    /// The user named `name` in `/etc/passwd`, if there is one.
    pub fn lookup(name: &str) -> Option<Self> {
        let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
        passwd.lines().find_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() < 4 || fields[0] != name {
                return None;
            }
            Some(Self {
                name: name.to_owned(),
                uid: fields[2].parse().ok()?,
                gid: fields[3].parse().ok()?,
            })
        })
    }
}

/// Makes `dir` passable by every user (0711), and checks that each of its
/// parents already is, so an agent user can reach the machines under it.
fn make_passable(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o711))
        .with_context(|| format!("making {} passable", dir.display()))?;
    for parent in dir.ancestors().skip(1) {
        let mode = std::fs::metadata(parent)
            .with_context(|| format!("reading {}", parent.display()))?
            .permissions()
            .mode();
        anyhow::ensure!(
            mode & 0o001 != 0,
            "{} is not passable by other users (mode {:o}), so the agent user cannot reach its machines; \
             set TMPDIR to a directory whose every parent is",
            parent.display(),
            mode & 0o7777
        );
    }
    Ok(())
}

impl System {
    /// A note for test output on who the agent runs as, when the tests run
    /// as root: without an agent user the daemon runs Pi as root, which the
    /// local provider allows.
    pub fn root_note(&self) -> String {
        match &self.agent_user {
            Some(user) => format!("; the daemon runs as root and the agent as {}", user.name),
            None if running_as_root() => {
                "; running as root, so the daemon runs Pi as root (no agent user)".to_owned()
            }
            None => String::new(),
        }
    }

    /// The user the agent runs as, when one was asked for.
    pub fn agent_user(&self) -> Option<&AgentUser> {
        self.agent_user.as_ref()
    }

    /// Starts a system with the default options.
    pub async fn start() -> Result<Self, StartError> {
        Self::start_with(Options::default()).await
    }

    /// Starts the fakes, a fresh database, the control plane on port 0 with
    /// the local provider, seeds `acme/web`, creates a user, links their
    /// GitHub account through the whole linking flow and signs them in on
    /// one device.
    pub async fn start_with(options: Options) -> Result<Self, StartError> {
        init_tracing();
        if !crate::bins::pi_installed() {
            return Err(StartError::Skip(
                "harness/node_modules is absent; run `npm ci --ignore-scripts` in harness/".to_owned(),
            ));
        }
        let Some(db) = TestDb::create().await? else {
            return Err(StartError::Skip(format!(
                "{} is not set",
                crate::db::DATABASE_URL_VAR
            )));
        };
        let agent_user = match options.agent_user.as_deref() {
            None => None,
            Some(_) if !running_as_root() => {
                return Err(StartError::Skip(
                    "running the agent as another user needs the tests to run as root".to_owned(),
                ));
            }
            Some(name) => match AgentUser::lookup(name) {
                Some(user) => Some(user),
                None => return Err(StartError::Skip(format!("there is no user {name}"))),
            },
        };
        let bins = bins()?;
        // Short names: the daemon's socket lives deep inside a machine's
        // directory, and a Unix socket path must fit in 107 bytes.
        let dir = tempfile::Builder::new()
            .prefix("ne-")
            .tempdir()
            .context("making the system's directory")?;
        let sandbox_root = dir.path().join("sb");
        let socket_len = sandbox_root.as_os_str().len() + MACHINE_SOCKET_SUFFIX_LEN;
        if socket_len > MAX_SOCKET_PATH {
            return Err(StartError::Failed(anyhow::anyhow!(
                "the temporary directory {} is too deep: a daemon socket path would be {socket_len} bytes; \
                 set TMPDIR to a shorter directory",
                dir.path().display()
            )));
        }
        std::fs::create_dir_all(&sandbox_root).context("making the sandbox root")?;
        if agent_user.is_some() {
            make_passable(&sandbox_root)?;
            make_passable(dir.path())?;
        }

        let anthropic = FakeAnthropic::start(FakeAnthropicConfig::default())
            .await
            .context("starting the fake Anthropic API")?;
        let auth = FakeSupabaseAuth::start(FakeSupabaseAuthConfig::default())
            .await
            .context("starting the fake Supabase Auth")?;
        let github = FakeGitHub::start(FakeGitHubConfig {
            root: Some(dir.path().join("github")),
            ..FakeGitHubConfig::default()
        })
        .await
        .context("starting the fake GitHub")?;
        let s3 = FakeS3::start(FakeS3Config::default())
            .await
            .context("starting the fake S3")?;
        let apns = FakeApns::start(FakeApnsConfig::default())
            .await
            .context("starting the fake APNs")?;
        let rates = dir.path().join("rates.json");
        std::fs::write(&rates, RATES_FILE).context("writing the rate table")?;
        github
            .create_repo(REPO_OWNER, REPO_NAME, DEFAULT_BRANCH, &[(SEED_FILE, SEED_TEXT)])
            .context("seeding the repository")?;
        let app = github.create_app("nanode");
        let installation_id = github
            .create_installation(
                app.id,
                REPO_OWNER,
                None,
                &[
                    ("contents", "write"),
                    ("pull_requests", "write"),
                    // CI triggers read a failed run's jobs and logs.
                    ("actions", "read"),
                    ("metadata", "read"),
                ],
            )
            .context("installing the App")?;
        // Made at run time, as every key here is.
        let webhook_secret = format!("nanode-dummy-webhook-{}", Uuid::new_v4().simple());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .context("binding the control plane's port")?;
        let control_addr = listener.local_addr().context("control plane address")?;
        let mut config = Config::for_tests();
        config.public_base_url = format!("http://{control_addr}").parse().context("public URL")?;
        config.database_url = Secret::new(db.url.to_string());
        config.auth.issuer = auth.issuer().to_owned();
        config.auth.jwks_url = auth.jwks_url().parse().context("JWKS URL")?;
        // Users are made during a test (`System::create_user`), after the
        // service starts, so the list is `*`: anyone the fake sign-in
        // knows. The list itself is tested in nanode-control's client tests.
        config.auth.allowed_users = nanode_control::auth::AllowedUsers::Anyone;
        config.anthropic.base_url = anthropic.base_url().clone();
        // The real Pi runs Anthropic's models here, against the scripted
        // fake Anthropic.
        config.anthropic.harness = nanode_proto::Harness::Pi;
        config.github_api_url = github.api_url().clone();
        config.github_git_url = github.git_url().clone();
        config.github_app = Some(GitHubAppConfig {
            app_id: app.id.to_string(),
            client_id: Some(app.client_id.clone()),
            slug: Some(app.slug.clone()),
            private_key: Secret::new(app.private_key_pem.clone()),
            webhook_secret: Some(Secret::new(webhook_secret.clone())),
        });
        config.github_client_secret = Some(Secret::new(app.client_secret.clone()));
        config.secrets_keys = secrets_key_ring()?;
        config.sandbox = SandboxProviderConfig::Local(LocalSandboxConfig {
            root: sandbox_root.clone(),
            daemon_bin: options.daemon_bin.clone().unwrap_or_else(|| bins.nanoded.clone()),
            pi_bin: Some(bins.pi.clone()),
            claude_bin: None,
            extension_dir: Some(bins.extension_dir.clone()),
            agent_user: agent_user.as_ref().map(|u| u.name.clone()),
            chromium_bin: crate::screen::chromium(),
        });
        config.s3 = Some(S3Config {
            endpoint: s3.endpoint().clone(),
            region: s3.region().to_owned(),
            bucket: s3.bucket().to_owned(),
            access_key_id: s3.access_key_id().to_owned(),
            secret_access_key: Secret::new(s3.secret_access_key().to_owned()),
        });
        config.apns = Some(ApnsConfig {
            team_id: apns.team_id().to_owned(),
            key_id: apns.key_id().to_owned(),
            private_key: Secret::new(apns.private_key_pem()),
            base_url: apns.url().clone(),
            sandbox_base_url: apns.sandbox_url().clone(),
            topics: apns.topics().to_vec(),
        });
        config.rates_path = Some(rates);
        let cron_secret = format!("nanode-dummy-cron-{}", Uuid::new_v4().simple());
        config.cron_shared_secret = Some(Secret::new(cron_secret.clone()));
        if let Some(tick) = options.tick_interval {
            config.tick_interval = tick;
        }
        if options.delete_sign_in {
            config.sign_in_admin = Some(SignInAdminConfig {
                auth_url: auth.issuer().parse().context("auth URL")?,
                secret_key: Secret::new(auth.secret_key().to_owned()),
            });
        }
        // The local provider has one size class; the default names another.
        config.sandbox_size = nanode_sandbox::local::SIZE.to_owned();
        // Every vendor is on loopback: no proxy, whatever the environment says.
        let http = nanode_control::model_proxy::upstream_http_client_builder()
            .no_proxy()
            .build()
            .context("building the HTTP client")?;
        let service = nanode_control::build(
            config,
            Deps {
                pool: Some(db.pool.clone()),
                migrate: true,
                local_auth_schema: true,
                http: Some(http),
                tunables: Some(options.tunables),
                ..Deps::default()
            },
        )
        .await
        .context("building the control plane")?;
        let core = service.core.clone();
        let serve = tokio::spawn(async move {
            if let Err(e) = service.serve(listener).await {
                tracing::error!(error = %e, "control plane stopped");
            }
        });
        let relay = Relay::start(control_addr).await.context("starting the relay")?;
        // The App sends browsers back to the control plane and posts its
        // webhooks there.
        github.set_callback_url(app.id, &format!("http://{control_addr}/v1/github/callback"));
        github.set_webhook(
            app.id,
            &format!("http://{control_addr}/v1/webhooks/github"),
            &webhook_secret,
        );
        // A GitHub user named like the account is admin of its
        // repositories.
        let github_user = github.create_user(REPO_OWNER);

        let password = format!("pw-{}", Uuid::new_v4().simple());
        let email = format!("user-{}@example.test", &Uuid::new_v4().simple().to_string()[..8]);
        let created = auth.create_user(&email, &password);
        let user = TestUser {
            id: created.id.parse().context("user id")?,
            email,
            password,
        };
        let devices = dir.path().join("devices");
        let system = Self {
            db,
            anthropic,
            auth,
            github,
            s3,
            apns,
            app,
            core,
            user: user.clone(),
            device: Device::new(devices.join("phone")),
            bins,
            installation_id,
            github_user: github_user.clone(),
            control_addr,
            relay,
            sandbox_root,
            cron_secret,
            agent_user,
            dir: Some(dir),
            serve: Some(serve),
            torn_down: false,
        };
        system
            .link_github(&user, &github_user)
            .await
            .context("linking the user's GitHub account")?;
        system
            .connect_model_key(&user)
            .await
            .context("connecting the user's Anthropic key")?;
        if !options.sign_in {
            return Ok(system);
        }
        let device = system.device.clone();
        let login = system.login(&device, &user).await;
        if !login.status.success() {
            return Err(StartError::Failed(anyhow::anyhow!(
                "nanode login failed: {}",
                login.stderr
            )));
        }
        Ok(system)
    }

    /// The control plane's address, as clients reach it (through the relay).
    pub fn url(&self) -> String {
        format!("http://{}", self.relay.addr())
    }

    /// The control plane's own address, bypassing the relay.
    pub fn direct_url(&self) -> String {
        format!("http://{}", self.control_addr)
    }

    /// Cuts every client connection now (the relay drops them); clients
    /// reconnect on their own.
    pub fn cut_client_connections(&self) {
        self.relay.cut_all();
    }

    /// Cuts every client connection and refuses new ones until
    /// [`System::restore_client_network`]: the clients are offline.
    pub fn take_clients_offline(&self) {
        self.relay.hold();
        self.relay.cut_all();
    }

    /// Lets clients connect again.
    pub fn restore_client_network(&self) {
        self.relay.release();
    }

    /// The thread's stored events, in `seq` order (read from the database).
    pub async fn stored_events(&self, thread: Uuid) -> Vec<StoredEvent> {
        sqlx::query_as::<_, (i64, String, Option<Uuid>, serde_json::Value)>(
            "SELECT seq, type, turn_id, data FROM events WHERE thread_id = $1 ORDER BY seq",
        )
        .bind(thread)
        .fetch_all(&self.db.pool)
        .await
        .expect("reading events")
        .into_iter()
        .map(|(seq, event_type, turn_id, data)| StoredEvent {
            seq,
            event_type,
            turn_id,
            data,
        })
        .collect()
    }

    /// Waits until the thread has a stored event `pick` accepts (checked
    /// every 50 ms) and returns it; panics after `limit`.
    pub async fn wait_stored_event(
        &self,
        thread: Uuid,
        limit: Duration,
        what: &str,
        pick: impl Fn(&StoredEvent) -> bool,
    ) -> StoredEvent {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let events = self.stored_events(thread).await;
            if let Some(e) = events.iter().find(|e| pick(e)) {
                return e.clone();
            }
            if tokio::time::Instant::now() >= deadline {
                let types: Vec<String> = events
                    .iter()
                    .map(|e| format!("{} {}", e.seq, e.event_type))
                    .collect();
                panic!("no stored {what} within {limit:?}; events: {types:?}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A new device directory for `name` (not signed in).
    pub fn new_device(&self, name: &str) -> Device {
        Device::new(self.devices_dir().join(name))
    }

    fn devices_dir(&self) -> PathBuf {
        self.dir
            .as_ref()
            .map(|d| d.path().join("devices"))
            .unwrap_or_default()
    }

    /// Creates another user in the fake Supabase Auth.
    pub fn create_user(&self) -> TestUser {
        let password = format!("pw-{}", Uuid::new_v4().simple());
        let email = format!("user-{}@example.test", &Uuid::new_v4().simple().to_string()[..8]);
        let created = self.auth.create_user(&email, &password);
        TestUser {
            id: created.id.parse().unwrap_or_default(),
            email,
            password,
        }
    }

    /// Connects the fake Anthropic's key as `user`'s own, the way a person
    /// does in Settings, on the provider's page (client-protocol.md, Model accounts): the
    /// operator holds no model key (decision 0033), so a user runs no model
    /// without one.
    pub async fn connect_model_key(&self, user: &TestUser) -> anyhow::Result<()> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .context("building an HTTP client")?;
        let answer = http
            .put(format!("{}/v1/model-accounts/anthropic/api-key", self.url()))
            .bearer_auth(self.access_token(user))
            .json(&serde_json::json!({ "key": self.anthropic.api_key() }))
            .send()
            .await
            .context("putting the key")?;
        anyhow::ensure!(answer.status() == 200, "the key answered {}", answer.status());
        Ok(())
    }

    /// Links `user`'s GitHub account, `github_user`, the way a person does
    /// in a browser (client-protocol.md, "Linking GitHub"): `install-url`,
    /// the fake GitHub's install page signed in as `github_user`, the
    /// callback page, and its confirm button. Without the link the user may
    /// not use `acme/web`.
    pub async fn link_github(&self, user: &TestUser, github_user: &UserInfo) -> anyhow::Result<()> {
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building the browser's HTTP client")?;
        let answer = browser
            .get(format!("{}/v1/github/install-url", self.url()))
            .bearer_auth(self.access_token(user))
            .send()
            .await
            .context("asking for the install URL")?;
        anyhow::ensure!(answer.status() == 200, "install-url answered {}", answer.status());
        let urls: serde_json::Value = answer.json().await.context("reading install-url")?;
        let install = urls["url"].as_str().context("install-url has a url")?;
        let code = self.link_code_from(install, github_user).await?;

        let done = browser
            .post(format!("{}/v1/github/link", self.url()))
            .bearer_auth(self.access_token(user))
            .json(&serde_json::json!({ "code": code }))
            .send()
            .await
            .context("sending the link code")?;
        let status = done.status();
        let body = done.text().await.unwrap_or_default();
        anyhow::ensure!(status == 204, "POST /v1/github/link answered {status}: {body}");
        Ok(())
    }

    /// The browser's part of linking, as `github_user` signed in to the
    /// fake GitHub: opens `install_url` (from `install-url`), follows GitHub
    /// back to the callback and returns the link code its page shows.
    pub async fn link_code_from(&self, install_url: &str, github_user: &UserInfo) -> anyhow::Result<String> {
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building the browser's HTTP client")?;
        let page = browser
            .get(install_url)
            .header("cookie", github_user.cookie())
            .send()
            .await
            .context("opening the install page")?;
        anyhow::ensure!(
            page.status() == 302,
            "the install page answered {}",
            page.status()
        );
        let callback = page
            .headers()
            .get("location")
            .and_then(|l| l.to_str().ok())
            .context("the install page sends the browser on")?
            .to_owned();

        let page = browser
            .get(&callback)
            .send()
            .await
            .context("opening the callback page")?;
        let status = page.status();
        let body = page.text().await.context("reading the callback page")?;
        anyhow::ensure!(status == 200, "the callback page answered {status}: {body}");
        let lower = body.to_ascii_lowercase();
        anyhow::ensure!(
            !lower.contains("<form") && !lower.contains("<button"),
            "nothing on the linking page can finish the link: {body}"
        );
        link_code(&body)
            .map(str::to_owned)
            .context("the linking page shows a link code")
    }

    /// The machine directories under the local provider's root.
    pub fn sandbox_dirs(&self) -> Vec<PathBuf> {
        std::fs::read_dir(&self.sandbox_root)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    // The provider keeps its own files under hidden names.
                    .filter(|p| {
                        p.is_dir()
                            && !p
                                .file_name()
                                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The system's own directory: the provider's root, the fake GitHub's
    /// repositories and the devices are all below it. Removed by
    /// [`System::stop`].
    pub fn dir(&self) -> PathBuf {
        self.dir
            .as_ref()
            .map(|d| d.path().to_path_buf())
            .unwrap_or_default()
    }

    /// The local provider's root.
    pub fn sandbox_root(&self) -> &Path {
        &self.sandbox_root
    }

    /// Every machine the local provider reports, of any thread.
    pub async fn machines(&self) -> Vec<SandboxInfo> {
        let provider = LocalProvider::new(LocalConfig::new(&self.sandbox_root, &self.bins.nanoded));
        provider
            .list(&BTreeMap::new())
            .await
            .expect("listing the local provider's machines")
    }

    /// The machines the local provider reports for `thread`.
    pub async fn machines_of(&self, thread: Uuid) -> Vec<SandboxInfo> {
        let id = thread.to_string();
        self.machines()
            .await
            .into_iter()
            .filter(|m| m.labels.get(LABEL_THREAD) == Some(&id))
            .collect()
    }

    /// A machine's directory under the local provider's root.
    pub fn machine_dir(&self, machine: &SandboxInfo) -> PathBuf {
        self.sandbox_root.join(&machine.sandbox.id)
    }

    /// The thread's one machine; panics unless there is exactly one.
    pub async fn only_machine(&self, thread: Uuid) -> SandboxInfo {
        let mut machines = self.machines_of(thread).await;
        assert_eq!(machines.len(), 1, "one machine for {thread}: {machines:?}");
        machines.remove(0)
    }

    /// Kills every process of the machine (its daemon, Pi, whatever the
    /// agent runs) and keeps its directory, as a machine that crashed.
    pub async fn kill_machine(&self, machine: &SandboxInfo) {
        let provider = LocalProvider::new(LocalConfig::new(&self.sandbox_root, &self.bins.nanoded));
        provider
            .force_stop(&machine.sandbox)
            .await
            .expect("killing the machine's processes");
    }

    /// The thread's workspace in its one machine.
    pub async fn workspace(&self, thread: Uuid) -> PathBuf {
        let machine = self.only_machine(thread).await;
        self.machine_dir(&machine).join("workspace")
    }

    /// The thread's row as the database holds it.
    pub async fn thread_row(&self, thread: Uuid) -> Option<ThreadRow> {
        sqlx::query_as::<_, (String, i64, Option<i64>, bool)>(
            "SELECT state, generation, capsule_n, capsule_stale FROM threads WHERE id = $1",
        )
        .bind(thread)
        .fetch_optional(&self.db.pool)
        .await
        .expect("reading the thread")
        .map(|(state, generation, capsule_n, capsule_stale)| ThreadRow {
            state,
            generation,
            capsule_n,
            capsule_stale,
        })
    }

    /// How many rows mention the thread, per table: `threads` by `id`, and
    /// every other table of the `public` schema with a `thread_id` column.
    /// Tables with none are left out.
    pub async fn rows_of(&self, thread: Uuid) -> Vec<(String, i64)> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.columns \
             WHERE table_schema = 'public' AND column_name = 'thread_id' ORDER BY table_name",
        )
        .fetch_all(&self.db.pool)
        .await
        .expect("listing the tables");
        let mut counts = Vec::new();
        let queries =
            std::iter::once(("threads".to_owned(), "id")).chain(tables.into_iter().map(|t| (t, "thread_id")));
        for (table, column) in queries {
            let sql = format!("SELECT count(*) FROM public.{table} WHERE {column} = $1");
            let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(thread)
                .fetch_one(&self.db.pool)
                .await
                .expect("counting rows");
            if n > 0 {
                counts.push((table, n));
            }
        }
        counts
    }

    /// Waits until the thread is in `state` (checked every 50 ms) and
    /// returns its row; panics after `limit`, naming the state it is in.
    pub async fn wait_state(&self, thread: Uuid, state: &str, limit: Duration) -> ThreadRow {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let row = self.thread_row(thread).await;
            if let Some(row) = row.as_ref().filter(|r| r.state == state) {
                return row.clone();
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("thread {thread} not {state} within {limit:?}; it is {row:?}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Sets the signed-in user's `idle_to_warm_secs` and
    /// `warm_to_cold_secs` with `nanode settings set`, as a user would.
    pub async fn set_sleep_intervals(&self, idle_to_warm_secs: u64, warm_to_cold_secs: u64) {
        for (key, value) in [
            ("idle_to_warm_secs", idle_to_warm_secs),
            ("warm_to_cold_secs", warm_to_cold_secs),
        ] {
            let out = self
                .run_nanode(
                    &self.device,
                    &["settings", "set", key, &value.to_string(), "--json"],
                    Duration::from_secs(30),
                )
                .await;
            assert_eq!(out.code(), 0, "nanode settings set {key}: {}", out.stderr);
            assert_eq!(
                out.records().0.first().map(|s| s[key].clone()),
                Some(value.into())
            );
        }
    }

    /// `POST /internal/cron/<which>` (`tick` or `sweep`) with the cron
    /// secret; returns the answer's body.
    pub async fn cron(&self, which: &str) -> serde_json::Value {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("an HTTP client");
        let res = http
            .post(format!("{}/internal/cron/{which}", self.direct_url()))
            .bearer_auth(&self.cron_secret)
            .send()
            .await
            .expect("calling the cron endpoint");
        let status = res.status();
        let body = res.text().await.unwrap_or_default();
        assert!(status.is_success(), "cron {which}: {status} {body}");
        serde_json::from_str(&body).unwrap_or(serde_json::Value::Null)
    }

    /// Checks the thread's latest capsule from both sides: the control
    /// plane recorded every blob of its manifest as verified, and every
    /// blob is in the fake S3 under the thread's prefix with bytes that hash
    /// to its name. Returns the capsule's number; panics otherwise.
    pub async fn assert_latest_capsule_verified(&self, thread: Uuid) -> i64 {
        let row = self.thread_row(thread).await.expect("the thread");
        let n = row
            .capsule_n
            .unwrap_or_else(|| panic!("thread {thread} has no capsule"));
        let (manifest,): (serde_json::Value,) =
            sqlx::query_as("SELECT manifest FROM capsules WHERE thread_id = $1 AND n = $2")
                .bind(thread)
                .bind(n)
                .fetch_one(&self.db.pool)
                .await
                .expect("the latest capsule's manifest");
        let prefix = format!("capsules/{}/{thread}/", self.user.id);
        assert!(
            self.s3.object(&format!("{prefix}manifests/{n}.json")).is_some(),
            "manifest {n} of {thread} is in storage"
        );
        let mut blobs = Vec::new();
        blob_refs(&manifest, &mut blobs);
        assert!(!blobs.is_empty(), "a manifest refers to blobs: {manifest}");
        for digest in blobs {
            let (verified,): (Option<chrono::DateTime<chrono::Utc>>,) =
                sqlx::query_as("SELECT verified_at FROM capsule_blobs WHERE thread_id = $1 AND sha256 = $2")
                    .bind(thread)
                    .bind(&digest)
                    .fetch_one(&self.db.pool)
                    .await
                    .unwrap_or_else(|e| panic!("blob {digest} of {thread} is recorded: {e}"));
            assert!(verified.is_some(), "blob {digest} of {thread} is verified");
            let bytes = self
                .s3
                .object(&format!("{prefix}blobs/{digest}"))
                .unwrap_or_else(|| panic!("blob {digest} of {thread} is in storage"));
            assert_eq!(
                hex::encode(Sha256::digest(&bytes)),
                digest,
                "blob {digest} hashes to its name"
            );
        }
        n
    }

    /// The object keys under the thread's capsule prefix in the fake S3.
    pub fn capsule_keys(&self, thread: Uuid) -> Vec<String> {
        let prefix = format!("capsules/{}/{thread}/", self.user.id);
        self.s3
            .keys()
            .into_iter()
            .filter(|k| k.starts_with(&prefix))
            .collect()
    }

    /// The local provider's run log: when each machine started and stopped
    /// running, as the provider recorded it (`nanode_sandbox::local`, "The
    /// run log").
    pub fn run_log(&self) -> Vec<RunChange> {
        nanode_sandbox::local::read_run_log(&self.sandbox_root).expect("reading the provider's run log")
    }

    /// A fresh access token for `user`, as Supabase Auth would issue one.
    pub fn access_token(&self, user: &TestUser) -> String {
        let known = self
            .auth
            .user(&user.email)
            .expect("the user is known to the fake");
        self.auth.mint(&TokenSpec::for_user(&known))
    }

    /// Calls the control plane's HTTP API as [`System::user`], through the
    /// relay as a client does. Returns the status and the body (`Null` when
    /// empty or not JSON).
    pub async fn api(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (u16, serde_json::Value) {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("an HTTP client");
        let mut request = http
            .request(method.clone(), format!("{}{path}", self.url()))
            .bearer_auth(self.access_token(&self.user));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        (
            status,
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
        )
    }

    /// Opens a socket for [`System::user`] as device `device_id`, through
    /// the relay.
    pub async fn socket(&self, device_id: Uuid) -> crate::Socket {
        crate::Socket::open(&self.url(), &self.access_token(&self.user), device_id)
            .await
            .expect("opening a client socket")
    }

    /// Registers device `device_id` of [`System::user`] for push with an
    /// APNs token, as the app does (`PUT /v1/devices/{device_id}`);
    /// `environment` is `production` or `sandbox`.
    pub async fn register_device(&self, device_id: Uuid, apns_token: &str, environment: &str) {
        let body = serde_json::json!({
            "apns_token": apns_token,
            "environment": environment,
            "bundle_id": BUNDLE_ID,
        });
        let (status, answer) = self
            .api(
                reqwest::Method::PUT,
                &format!("/v1/devices/{device_id}"),
                Some(body),
            )
            .await;
        assert_eq!(status, 204, "registering device {device_id}: {answer}");
    }

    /// Stops everything: the control plane, every sandbox process, the
    /// fakes; drops the database and removes every directory.
    pub async fn stop(mut self) {
        self.teardown_async().await;
    }

    async fn teardown_async(&mut self) {
        if self.torn_down {
            return;
        }
        self.torn_down = true;
        nanode_control::app::shutdown(&self.core).await;
        if let Some(serve) = self.serve.take() {
            let _ = tokio::time::timeout(Duration::from_secs(5), serve).await;
        }
        destroy_machines(&self.sandbox_root, &self.bins.nanoded, std::thread::panicking()).await;
        self.db.pool.close().await;
        self.db.drop_now();
        drop(self.dir.take());
    }
}

impl Drop for System {
    fn drop(&mut self) {
        if self.torn_down {
            return;
        }
        self.torn_down = true;
        // Reached when a test panicked or forgot `stop`: no await here, so
        // the async parts run on a runtime of their own.
        self.core.shutdown.cancel();
        if let Some(serve) = self.serve.take() {
            serve.abort();
        }
        let root = self.sandbox_root.clone();
        let daemon = self.bins.nanoded.clone();
        let show_logs = std::thread::panicking();
        let _ = std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                rt.block_on(destroy_machines(&root, &daemon, show_logs));
            }
        })
        .join();
        self.db.drop_now();
        drop(self.dir.take());
    }
}

/// A key ring of one key made now, which the user's secrets are sealed
/// with.
fn secrets_key_ring() -> anyhow::Result<nanode_control::secrets::KeyRing> {
    let mut key = [0u8; nanode_control::secrets::KEY_BYTES];
    for (part, random) in key.chunks_mut(16).zip([Uuid::new_v4(), Uuid::new_v4()]) {
        part.copy_from_slice(random.as_bytes());
    }
    nanode_control::secrets::KeyRing::new([(1, key)]).map_err(|e| anyhow::anyhow!("the secrets key: {e}"))
}

/// The value of the linking page's confirm button
/// (`name="confirm" value="…"`).
/// The text of `<code id="link-code">…</code>` on the linking page: 43
/// base64url characters, which HTML escaping leaves alone.
fn link_code(page: &str) -> Option<&str> {
    const MARK: &str = "<code id=\"link-code\">";
    let rest = &page[page.find(MARK)? + MARK.len()..];
    let code = rest.get(..rest.find("</code>")?)?;
    (code.len() == 43
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(code)
}

/// The digests of every `"blob": "sha256:…"` reference in a manifest.
fn blob_refs(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                match (k.as_str(), v.as_str().and_then(|s| s.strip_prefix("sha256:"))) {
                    ("blob", Some(digest)) => out.push(digest.to_owned()),
                    _ => blob_refs(v, out),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| blob_refs(v, out)),
        _ => {}
    }
}

/// Kills every machine's processes and removes its directory, printing the
/// daemon logs first when asked.
async fn destroy_machines(root: &Path, daemon_bin: &Path, show_logs: bool) {
    let provider = LocalProvider::new(LocalConfig::new(root, daemon_bin));
    let Ok(machines) = provider.list(&BTreeMap::new()).await else {
        return;
    };
    for machine in machines {
        if show_logs || std::env::var_os("NANODE_E2E_LOGS").is_some() {
            let log = root.join(&machine.sandbox.id).join("daemon.log");
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            eprintln!(
                "---- daemon.log of {} ----\n{text}---- end ----",
                machine.sandbox.id
            );
        }
        if let Err(e) = provider.destroy(&machine.sandbox).await {
            eprintln!("could not destroy sandbox {}: {e}", machine.sandbox.id);
        }
    }
}
