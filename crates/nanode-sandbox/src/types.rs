//! Types of the provider interface. They mirror the contract document; a
//! change here is a change to the contract.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

/// Where an adapter writes the boot file inside a machine. On tmpfs; the
/// daemon runs as `nanoded --boot-file <path>`.
pub const BOOT_FILE_PATH: &str = "/run/nanode/boot.json";

/// Where the daemon binary lives in the image.
pub const DAEMON_PATH: &str = "/opt/nanode/bin/nanoded";

/// Label every Nanode machine carries.
pub const LABEL_NANODE: &str = "nanode";
/// Label holding the thread id.
pub const LABEL_THREAD: &str = "nanode-thread";
/// Label holding the sandbox generation.
pub const LABEL_GENERATION: &str = "nanode-generation";
/// Label holding the idempotency key of `create`.
pub const LABEL_KEY: &str = "nanode-key";
/// Label holding the deployment environment (for example `prod`, `test`).
pub const LABEL_ENV: &str = "nanode-env";

/// A sandbox vendor, as the control plane sees it.
#[async_trait]
pub trait SandboxProvider: Send + Sync {
    /// What this provider can do.
    fn capabilities(&self) -> &Capabilities;

    /// Create a machine and nothing else. Idempotent on `spec.key`. Returns
    /// when the machine is running.
    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, ProviderError>;

    /// Write the boot file and start the daemon as a background process.
    /// Idempotent: a running daemon is left alone and only the file is written.
    async fn start_daemon(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<(), ProviderError>;

    /// The machine's current state, or `NotFound`.
    async fn get(&self, sandbox: &SandboxRef) -> Result<SandboxInfo, ProviderError>;

    /// Stop paying for compute while keeping the disk. Idempotent.
    async fn pause(&self, sandbox: &SandboxRef) -> Result<PauseKind, ProviderError>;

    /// Bring a paused or stopped machine back and deliver a fresh boot file.
    async fn resume(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<ResumeOutcome, ProviderError>;

    /// Delete the machine and its disk. Idempotent.
    async fn destroy(&self, sandbox: &SandboxRef) -> Result<(), ProviderError>;

    /// Every machine carrying all the given labels, in any state.
    async fn list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<SandboxInfo>, ProviderError>;

    /// Run one program without a shell. Never resumes a machine.
    async fn exec(&self, sandbox: &SandboxRef, spec: &ExecSpec) -> Result<ExecOutput, ProviderError>;

    /// A URL reaching one port inside the machine, expiring within `ttl`.
    async fn expose_port(
        &self,
        sandbox: &SandboxRef,
        port: u16,
        ttl: Duration,
    ) -> Result<ExposedPort, ProviderError>;

    /// Make an exposed URL stop working early. Idempotent.
    async fn revoke_port(&self, sandbox: &SandboxRef, exposed: &ExposedPort) -> Result<(), ProviderError>;
}

/// Vendor-specific probes the provider check needs and the control plane
/// never calls. An adapter implements this beside [`SandboxProvider`].
#[async_trait]
pub trait ProviderCheckHooks: Send + Sync {
    /// Read back the vendor's auto-stop, auto-pause and auto-delete timers.
    /// `Ok(true)` when all are off, or when the vendor has none.
    async fn timers_off(&self, sandbox: &SandboxRef) -> Result<bool, ProviderError>;

    /// Stop the machine through the vendor's own API so that memory is lost
    /// and the disk is kept. `Unsupported` where the vendor cannot.
    async fn force_stop(&self, sandbox: &SandboxRef) -> Result<(), ProviderError>;
}

/// What to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSpec {
    /// Idempotency key: `nanode-{thread_id}-{generation}`.
    pub key: String,
    /// Opaque template handle; the adapter's configuration maps it to a
    /// snapshot or image.
    pub image: String,
    /// Name of one of `capabilities().sizes`.
    pub size: String,
    /// One of `capabilities().regions`; `None` lets the vendor choose.
    pub region: Option<String>,
    /// Always `nanode=1`, `nanode-thread`, `nanode-generation`, `nanode-key`,
    /// `nanode-env`. Never a secret.
    pub labels: BTreeMap<String, String>,
}

/// Written as JSON to [`BOOT_FILE_PATH`], mode 0600.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootFile {
    /// Where the daemon dials.
    pub control_url: Url,
    /// Single-use, short-lived.
    pub boot_token: String,
    /// The thread this machine serves.
    pub thread_id: Uuid,
}

impl std::fmt::Debug for BootFile {
    // The boot token is a credential and must not reach a log through `{:?}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootFile")
            .field("control_url", &self.control_url.as_str())
            .field("boot_token", &"[redacted]")
            .field("thread_id", &self.thread_id)
            .finish()
    }
}

/// A machine, as stored by the control plane.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SandboxRef {
    /// `daytona`, `local`, …
    pub provider: String,
    /// The provider's own identifier.
    pub id: String,
}

/// A machine's current state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxInfo {
    /// The machine.
    pub sandbox: SandboxRef,
    /// Its state.
    pub state: SandboxState,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// When the vendor says it was created.
    pub created_at: Option<DateTime<Utc>>,
}

/// The states a machine can be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxState {
    /// Being created, started or resumed.
    Starting,
    /// Running.
    Running,
    /// On its way to paused.
    Pausing,
    /// Compute stopped; memory kept or not, per [`PauseKind`].
    Paused,
    /// Compute stopped and memory lost; the disk is kept.
    Stopped,
    /// Being deleted.
    Destroying,
    /// The vendor lost the machine; nothing on it can be recovered.
    Lost,
    /// The vendor reports an error.
    Error {
        /// Whether the vendor says the machine can be recovered.
        recoverable: bool,
    },
    /// A state this adapter does not know.
    Unknown,
}

/// What survives a pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseKind {
    /// Processes survive.
    Memory,
    /// Only the filesystem survives.
    Disk,
}

/// How a machine came back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeOutcome {
    /// The processes survived; the running daemon reconnects by itself.
    Memory,
    /// The machine booted afresh and the adapter started the daemon again.
    Restarted,
}

/// One program to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecSpec {
    /// Program and arguments; no shell.
    pub argv: Vec<String>,
    /// `None`: the image's default user.
    pub user: Option<String>,
    /// How long it may run.
    pub timeout: Duration,
}

/// Longest output `exec` returns.
pub const EXEC_OUTPUT_CAP: usize = 1024 * 1024;

/// Exit code `exec` reports for a program that ran past its timeout, as
/// `timeout(1)` does.
pub const EXEC_TIMEOUT_EXIT_CODE: i32 = 124;

/// What a program printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    /// Its exit code.
    pub exit_code: i32,
    /// Stdout and stderr together, at most [`EXEC_OUTPUT_CAP`] bytes.
    pub output: Vec<u8>,
    /// Whether output was cut.
    pub truncated: bool,
}

/// A port made reachable from the internet. `Debug` redacts `url` and
/// `handle`, which are credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct ExposedPort {
    /// Where it answers. A credential: never logged.
    pub url: Url,
    /// When it stops answering.
    pub expires_at: DateTime<Utc>,
    /// What `revoke_port` needs; opaque to the caller. May hold the URL's
    /// token: never logged.
    pub handle: String,
}

impl std::fmt::Debug for ExposedPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExposedPort")
            .field("url", &"[redacted]")
            .field("expires_at", &self.expires_at)
            .field("handle", &"[redacted]")
            .finish()
    }
}

/// What a provider can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// `None`: cannot pause at all; warm is skipped.
    pub pause: Option<PauseKind>,
    /// How strongly machines are isolated.
    pub isolation: Isolation,
    /// What `expose_port` of the desktop's web port yields.
    pub live_view_kind: Option<LiveViewKind>,
    /// Whether cloud metadata addresses are blocked by the provider.
    pub blocks_metadata: bool,
    /// The size classes on offer.
    pub sizes: Vec<SizeClass>,
    /// Empty: no choice of region.
    pub regions: Vec<String>,
    /// The account's total resources, where the vendor bounds concurrency so.
    pub pool: Option<ResourcePool>,
    /// Prices per state.
    pub rates: Rates,
    /// The longest a machine may run before the vendor stops it.
    pub max_run: Option<Duration>,
    /// Ports inside the machine that `expose_port` refuses besides those
    /// below 1024: the vendor's own agents and services listen there.
    pub reserved_ports: Vec<u16>,
}

impl Capabilities {
    /// The lowest port `expose_port` serves; the ones below are the
    /// system's.
    pub const FIRST_EXPOSABLE_PORT: u16 = 1024;

    /// Whether `expose_port` serves `port`: not below 1024 and not one the
    /// provider reserves. A caller told which port to expose by what runs
    /// in the machine checks this before asking.
    pub fn may_expose(&self, port: u16) -> bool {
        port >= Self::FIRST_EXPOSABLE_PORT && !self.reserved_ports.contains(&port)
    }

    /// `expose_port`'s refusal of a port [`Self::may_expose`] does not
    /// serve.
    pub fn check_exposable(&self, port: u16) -> Result<(), ProviderError> {
        if self.may_expose(port) {
            Ok(())
        } else {
            Err(ProviderError::fatal(format!(
                "port {port} is not one this provider exposes"
            )))
        }
    }
}

/// How strongly a machine is isolated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Isolation {
    /// Its own kernel.
    Vm,
    /// A shared kernel.
    Container,
    /// A plain process: local development only.
    Process,
}

/// What kind of live view an exposed desktop port gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveViewKind {
    /// A noVNC web page (`novnc_page` in the client protocol).
    NoVncPage,
    /// RFB over WebSocket (`vnc_websocket`).
    VncWebSocket,
}

/// A machine size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeClass {
    /// Its name, used in `SandboxSpec.size`.
    pub name: String,
    /// Virtual CPUs.
    pub vcpus: u32,
    /// Memory in MiB.
    pub memory_mib: u32,
    /// Disk in GiB.
    pub disk_gib: u32,
}

/// An account-wide resource bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourcePool {
    /// Virtual CPUs.
    pub vcpus: u32,
    /// Memory in MiB.
    pub memory_mib: u64,
    /// Disk in GiB.
    pub disk_gib: u32,
}

/// Prices per machine state, for metering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rates {
    /// While running.
    pub running: ResourceRates,
    /// While paused.
    pub paused: ResourceRates,
    /// While stopped.
    pub stopped: ResourceRates,
}

/// Prices per resource, in micro-dollars per hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResourceRates {
    /// Per virtual CPU.
    pub vcpu_hour_usd_micros: u64,
    /// Per GiB of memory.
    pub memory_gib_hour_usd_micros: u64,
    /// Per GiB of disk.
    pub disk_gib_hour_usd_micros: u64,
}

/// Every way a provider call can fail. The variant says whether to retry.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// Timeouts, 5xx, busy, rate limits: retry with backoff.
    #[error("transient provider error")]
    Transient {
        /// How long the vendor asked us to wait.
        retry_after: Option<Duration>,
    },
    /// The machine is gone.
    #[error("sandbox not found")]
    NotFound,
    /// Quota or resource pool exhausted: the thread waits.
    #[error("provider capacity exhausted")]
    Capacity,
    /// The provider cannot do this at all.
    #[error("not supported by this provider")]
    Unsupported,
    /// Anything else: do not retry.
    #[error("provider error: {message}")]
    Fatal {
        /// What went wrong, without secrets.
        message: String,
    },
}

impl ProviderError {
    /// A `Fatal` error with the given message.
    pub fn fatal(message: impl Into<String>) -> Self {
        Self::Fatal {
            message: message.into(),
        }
    }

    /// A `Transient` error with no retry hint.
    pub fn transient() -> Self {
        Self::Transient { retry_after: None }
    }
}

/// The labels every machine of a thread carries.
pub fn standard_labels(thread_id: Uuid, generation: i64, key: &str, env: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (LABEL_NANODE.to_owned(), "1".to_owned()),
        (LABEL_THREAD.to_owned(), thread_id.to_string()),
        (LABEL_GENERATION.to_owned(), generation.to_string()),
        (LABEL_KEY.to_owned(), key.to_owned()),
        (LABEL_ENV.to_owned(), env.to_owned()),
    ])
}

/// The idempotency key of a thread's sandbox at one generation.
pub fn sandbox_key(thread_id: Uuid, generation: i64) -> String {
    format!("nanode-{thread_id}-{generation}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposed_port_debug_redacts_its_credentials() {
        let exposed = ExposedPort {
            url: Url::parse("https://6080-sb.proxy.example/?token=nanode-dummy-url-token").expect("url"),
            expires_at: DateTime::<Utc>::UNIX_EPOCH,
            handle: "6080:nanode-dummy-handle-token".into(),
        };
        let printed = format!("{exposed:?}");
        assert!(!printed.contains("nanode-dummy"), "{printed}");
        assert!(!printed.contains("proxy.example"), "{printed}");
        assert!(printed.contains("expires_at"), "{printed}");
    }
}
