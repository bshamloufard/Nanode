//! Starting a system: the fakes, a fresh database, the control plane with the
//! local provider, a linked user, and one signed-in device.

use anyhow::Context as _;
use nanode_control::Deps;
use nanode_control::config::{
    ApnsConfig, Config, GitHubAppConfig, LocalSandboxConfig, S3Config, SandboxProviderConfig,
    SignInAdminConfig,
};
use nanode_fakes::anthropic::{FakeAnthropic, FakeAnthropicConfig};
use nanode_fakes::apns::{FakeApns, FakeApnsConfig};
use nanode_fakes::github::{FakeGitHub, FakeGitHubConfig};
use nanode_fakes::s3::{FakeS3, FakeS3Config};
use nanode_fakes::supabase_auth::{FakeSupabaseAuth, FakeSupabaseAuthConfig};
use nanode_proto::Secret;
use uuid::Uuid;

use super::agent_user::{AgentUser, make_passable, running_as_root};
use super::log_capture::init_tracing;
use super::{DEFAULT_BRANCH, Options, REPO_NAME, REPO_OWNER, SEED_FILE, SEED_TEXT, System, TestUser};
use crate::bins::bins;
use crate::db::TestDb;
use crate::nanode::Device;
use crate::relay::Relay;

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

/// The longest Unix socket path, in bytes, without its final NUL.
const MAX_SOCKET_PATH: usize = 107;
/// What a machine adds to the provider's root before the daemon's socket:
/// `/nanode-<thread uuid>-<generation>/var/lib/nanode/run/daemon.sock`,
/// with a two-digit generation.
const MACHINE_SOCKET_SUFFIX_LEN: usize =
    "/nanode-".len() + 36 + "-10".len() + "/var/lib/nanode/run/daemon.sock".len();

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

impl System {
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
