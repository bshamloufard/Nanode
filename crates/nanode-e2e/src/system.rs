//! [`System`]: everything a phase's exit test runs against, started inside
//! the test and torn down when the value goes, even when the test panics.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use nanode_control::Core;
use nanode_fakes::anthropic::FakeAnthropic;
use nanode_fakes::apns::FakeApns;
use nanode_fakes::github::{AppInfo, FakeGitHub, UserInfo};
use nanode_fakes::s3::FakeS3;
use nanode_fakes::supabase_auth::FakeSupabaseAuth;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::bins::Bins;
use crate::db::TestDb;
use crate::nanode::Device;
use crate::relay::Relay;

mod agent_user;
mod log_capture;
mod machines;
mod options;
mod start;
mod stored;
mod users;

use machines::destroy_machines;

pub use agent_user::{AgentUser, running_as_root};
pub use log_capture::captured_log;
pub use options::Options;
pub use start::StartError;
pub use stored::{StoredEvent, ThreadRow};
pub use users::TestUser;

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

/// The bundle id devices register with: the topic the fake APNs accepts.
pub const BUNDLE_ID: &str = nanode_fakes::apns::DEFAULT_TOPIC;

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

    /// The system's own directory: the provider's root, the fake GitHub's
    /// repositories and the devices are all below it. Removed by
    /// [`System::stop`].
    pub fn dir(&self) -> PathBuf {
        self.dir
            .as_ref()
            .map(|d| d.path().to_path_buf())
            .unwrap_or_default()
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
