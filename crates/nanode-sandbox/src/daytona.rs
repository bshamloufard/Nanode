//! The Daytona v0 adapter (`provider = "daytona"`). See
//! `docs/specs/p0-daytona.md` and the "Daytona v0" section of
//! `docs/contracts/sandbox-provider.md`.
//!
//! Plain `reqwest` with rustls against Daytona's REST API; no vendor SDK.
//! The adapter holds configuration and an HTTP client and nothing else:
//! every call reads what it needs from Daytona, so a restarted control
//! plane loses nothing.
//!
//! Proved against the fake in `nanode-fakes` only. A few facts of
//! Daytona's API that shaped the container path (decision 0021) were seen
//! on a real account with plain HTTP calls; the contract marks them.
//!
//! `DAYTONA_SANDBOX_CLASS` picks the class: `linux-vm` (the default; a VM
//! with its own kernel, paused with memory) or `container` (the host's
//! kernel is shared; `pause` stops it and `resume` starts the daemon again).

mod config;
mod http;
mod quote;
mod wire;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use reqwest::Method;
use tokio::time::Instant;
use url::Url;

pub use config::{
    DEFAULT_API_URL, DaytonaConfig, Deadlines, SandboxClass, default_pool, default_rates, default_sizes,
};
pub use quote::{quote_arg, quote_argv};

use http::{Failure, Http, is_inactive_snapshot_message, jittered, sleep_before};
use wire::{
    CreateSandbox, ExecuteRequest, ExecuteResponse, ListPage, Session, SessionExecuteRequest, SignedPreview,
    WireSandbox, WireSnapshot, is_transitional,
};

use crate::{
    BOOT_FILE_PATH, BootFile, Capabilities, EXEC_OUTPUT_CAP, EXEC_TIMEOUT_EXIT_CODE, ExecOutput, ExecSpec,
    ExposedPort, LiveViewKind, PauseKind, ProviderCheckHooks, ProviderError, ResumeOutcome, SandboxInfo,
    SandboxProvider, SandboxRef, SandboxSpec,
};

/// The provider name in every [`SandboxRef`] this adapter makes.
pub const PROVIDER: &str = "daytona";

/// The toolbox session the daemon runs in.
pub const DAEMON_SESSION: &str = "nanode";

/// Daytona's longest signed preview URL.
const MAX_PREVIEW_SECS: u64 = 86_400;

/// Ports in a Daytona machine that are never exposed: the vendor's toolbox
/// agent (2280) and the services it runs beside it (SSH on 22220, the web
/// terminal on 22222, the recording dashboard on 33333). A signed preview
/// of one would hand a client the vendor's own agent.
pub const RESERVED_PORTS: [u16; 4] = [2280, 22220, 22222, 33333];

/// TCP ports in a Daytona machine that the agent's user may never connect
/// to: Daytona's own daemon listens on them, on every address, and takes
/// commands from anyone who reaches it from inside the machine. Toolbox
/// (2280), SSH server (22220, which accepts any key), web terminal (22222)
/// and recording dashboard (33333), from Daytona's daemon source
/// (`apps/daemon`, v0.190.0). The daemon closes them to the agent's user
/// with its firewall (`NANODE_FIREWALL_CLOSED_PORTS`); root and the
/// sandbox's own user, which the adapter drives the machine as, still reach
/// them.
pub const AGENT_CLOSED_PORTS: [u16; 4] = [2280, 22220, 22222, 33333];

/// The longest auto-archive interval Daytona takes, in minutes (30 days).
/// A container's auto-archive cannot be turned off: `0` asks for this
/// maximum, and Daytona reads it back as this value (seen on a real
/// account, 2026-12-04; larger values are clamped to it, negative ones
/// refused). Archiving keeps the disk: `start` restores it.
pub const MAX_AUTO_ARCHIVE_MINUTES: f64 = 43_200.0;

/// Most pages `list` reads (200 sandboxes each).
const MAX_LIST_PAGES: usize = 500;

/// Longest list cursor taken; the seen ones are kept to spot a loop.
const MAX_LIST_CURSOR: usize = 4096;

/// Builds the adapter from the environment (see [`DaytonaConfig::from_env`]).
/// The value is both a [`SandboxProvider`] and its [`ProviderCheckHooks`].
pub fn from_env() -> Result<DaytonaProvider, ProviderError> {
    DaytonaProvider::new(DaytonaConfig::from_env()?)
}

/// The Daytona v0 adapter.
#[derive(Clone)]
pub struct DaytonaProvider {
    config: Arc<DaytonaConfig>,
    http: Http,
    capabilities: Arc<Capabilities>,
}

impl std::fmt::Debug for DaytonaProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaytonaProvider")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// One step of a lifecycle loop that posted an action.
enum Posted {
    /// Daytona accepted it; this is the sandbox it answered with.
    Accepted(Box<WireSandbox>),
    /// Try again after a wait (409, rate limit, 5xx, timeout), with
    /// Daytona's hint.
    Wait(Option<Duration>),
    /// 400, and the state has moved since: read it again.
    Reread,
    /// 400 (not a quota), with Daytona's message: the state moved under
    /// us, or Daytona will not do it. Only `sort_posted` answers this;
    /// `post_action` turns it into `Reread` or `Fatal`.
    Refused(String),
}

impl DaytonaProvider {
    /// An adapter for the given configuration.
    pub fn new(config: DaytonaConfig) -> Result<Self, ProviderError> {
        config.validate()?;
        if config.api_url.cannot_be_a_base() {
            return Err(ProviderError::fatal(
                "DAYTONA_API_URL cannot be used as a base URL",
            ));
        }
        let http = Http::new(
            config.api_key.clone(),
            config.organization_id.clone(),
            config.deadlines.request,
        )?;
        // The class decides both (decision 0021): a VM pauses with memory;
        // a container cannot pause, so `pause` stops it.
        let capabilities = Capabilities {
            pause: Some(config.sandbox_class.pause_kind()),
            isolation: config.sandbox_class.isolation(),
            live_view_kind: Some(LiveViewKind::NoVncPage),
            // Daytona v0 has no denylist. The daemon is started with
            // NANODE_FIREWALL=metadata (`daemon_command`): it refuses the
            // metadata addresses with nftables before the agent runs, and
            // does not run the agent when it cannot. The same goes for
            // AGENT_CLOSED_PORTS.
            blocks_metadata: false,
            sizes: config.sizes.clone(),
            regions: config.target.iter().cloned().collect(),
            pool: config.pool,
            rates: config.rates,
            max_run: None,
            reserved_ports: RESERVED_PORTS.to_vec(),
        };
        Ok(Self {
            config: Arc::new(config),
            http,
            capabilities: Arc::new(capabilities),
        })
    }

    /// The configuration in use.
    pub fn config(&self) -> &DaytonaConfig {
        &self.config
    }

    /// The startup check: every configured snapshot exists, is of the
    /// configured class (`DAYTONA_SANDBOX_CLASS`), and is active (an
    /// inactive one is activated). Refuses otherwise, because the snapshot
    /// decides the isolation class and the adapter reports the configured
    /// one. Classes are never mixed.
    pub async fn verify(&self) -> Result<(), ProviderError> {
        let class = self.config.sandbox_class;
        tracing::info!(
            sandbox_class = class.as_str(),
            isolation = ?class.isolation(),
            "daytona sandbox class"
        );
        let mut checked = BTreeSet::new();
        for (image, sizes) in &self.config.snapshots {
            for (size, snapshot) in sizes {
                if !checked.insert(snapshot.clone()) {
                    continue;
                }
                self.verify_snapshot(image, size, snapshot).await?;
            }
        }
        if checked.is_empty() {
            return Err(ProviderError::fatal("no Daytona snapshot is configured"));
        }
        Ok(())
    }

    async fn verify_snapshot(&self, image: &str, size: &str, name: &str) -> Result<(), ProviderError> {
        let deadline = Instant::now() + self.config.deadlines.request;
        let url = self.api(&["snapshots", name])?;
        let snap: WireSnapshot = match self
            .http
            .send_json(self.http.request(Method::GET, url), deadline)
            .await
        {
            Ok(s) => s,
            Err(f) if matches!(f.code(), Some(404)) => {
                return Err(ProviderError::fatal(format!("snapshot {name:?} does not exist")));
            }
            Err(f) => return Err(f.to_error()),
        };
        let class = snap.sandbox_class.as_deref().unwrap_or("unknown");
        let wanted = self.config.sandbox_class.as_str();
        if class != wanted {
            return Err(ProviderError::fatal(format!(
                "snapshot {name:?} is of class {class:?}, but DAYTONA_SANDBOX_CLASS asks for {wanted}; \
                 refusing to start"
            )));
        }
        match snap.state.as_deref().unwrap_or("unknown") {
            "active" => {}
            "inactive" => self.activate_snapshot(name, deadline).await?,
            other => {
                return Err(ProviderError::fatal(format!(
                    "snapshot {name:?} is {other}, not active"
                )));
            }
        }
        if let Some(class) = self.config.sizes.iter().find(|s| s.name == size) {
            let differs = snap.cpu.is_some_and(|c| c as u32 != class.vcpus)
                || snap.mem.is_some_and(|m| (m * 1024.0) as u32 != class.memory_mib)
                || snap.disk.is_some_and(|d| d as u32 != class.disk_gib);
            if differs {
                tracing::warn!(
                    snapshot = name,
                    image,
                    size,
                    "snapshot resources differ from the size class"
                );
            }
        }
        tracing::info!(snapshot = name, image, size, class, "daytona snapshot verified");
        Ok(())
    }

    async fn activate_snapshot(&self, name: &str, deadline: Instant) -> Result<(), ProviderError> {
        tracing::info!(snapshot = name, "activating inactive daytona snapshot");
        let url = self.api(&["snapshots", name, "activate"])?;
        match self
            .http
            .send(self.http.request(Method::POST, url), deadline)
            .await
        {
            Ok(_) => Ok(()),
            // Activated meanwhile by someone else.
            Err(f) if f.code() == Some(400) && f.message.to_ascii_lowercase().contains("already") => Ok(()),
            Err(f) => Err(f.to_error()),
        }
    }

    /// `{api_url}/{segments…}`, each segment percent-encoded so an id can
    /// never change the path.
    fn api(&self, segments: &[&str]) -> Result<Url, ProviderError> {
        join(&self.config.api_url, segments)
    }

    /// `{toolboxProxyUrl}/{sandboxId}/{segments…}`.
    fn toolbox(&self, sb: &WireSandbox, segments: &[&str]) -> Result<Url, ProviderError> {
        let base = sb
            .toolbox_proxy_url
            .as_deref()
            .ok_or_else(|| ProviderError::fatal("Daytona sent no toolboxProxyUrl"))?;
        let base =
            Url::parse(base).map_err(|_| ProviderError::fatal("Daytona sent an invalid toolboxProxyUrl"))?;
        // Every toolbox request carries the API key: it goes nowhere but
        // the API's host or Daytona's own domain.
        if !self.config.toolbox_allowed(&base) {
            return Err(ProviderError::fatal(format!(
                "Daytona sent a toolboxProxyUrl on {}://{}, outside the allowed hosts; nothing was sent there \
                 (see DAYTONA_TOOLBOX_HOST_SUFFIX)",
                base.scheme(),
                base.host_str().unwrap_or("")
            )));
        }
        let mut all = vec![sb.id.as_str()];
        all.extend_from_slice(segments);
        join(&base, &all)
    }

    fn check_ref(sandbox: &SandboxRef) -> Result<&str, ProviderError> {
        if sandbox.provider != PROVIDER {
            return Err(ProviderError::fatal(format!(
                "sandbox belongs to provider {:?}, not {PROVIDER}",
                sandbox.provider
            )));
        }
        Ok(&sandbox.id)
    }

    /// One `GET /sandbox/{id}`.
    async fn fetch(&self, id: &str, deadline: Instant) -> Result<WireSandbox, Failure> {
        let url = self.api(&["sandbox", id]).map_err(local_failure)?;
        self.http
            .send_json(self.http.request(Method::GET, url), deadline)
            .await
    }

    /// Reads the sandbox, waiting through transient failures until the
    /// deadline. `None` when it is gone (404, or `destroyed`).
    async fn read(&self, id: &str, deadline: Instant) -> Result<Option<WireSandbox>, ProviderError> {
        loop {
            match self.fetch(id, deadline).await {
                Ok(sb) if sb.state() == "destroyed" => return Ok(None),
                Ok(sb) => return Ok(Some(sb)),
                Err(f) => match f.to_error() {
                    ProviderError::NotFound => return Ok(None),
                    ProviderError::Transient { retry_after } => self.nap(deadline, retry_after).await?,
                    other => return Err(other),
                },
            }
        }
    }

    /// Waits one poll interval (or Daytona's `Retry-After`) before the
    /// deadline, or fails `Transient` when that is not possible.
    async fn nap(&self, deadline: Instant, hint: Option<Duration>) -> Result<(), ProviderError> {
        let wait = hint.unwrap_or_else(|| jittered(self.config.poll_interval));
        // `checked_add`: a hint is clamped already, but an overflowing
        // `Instant + Duration` would panic, so it is never assumed.
        let past_deadline = Instant::now().checked_add(wait).is_none_or(|t| t > deadline);
        if past_deadline && hint.is_some() {
            // Daytona asked for more time than is left: hand the hint up.
            return Err(ProviderError::Transient { retry_after: hint });
        }
        if sleep_before(deadline, wait).await {
            Ok(())
        } else {
            Err(ProviderError::Transient { retry_after: hint })
        }
    }

    /// `POST /sandbox/{id}/{action}` on a sandbox last seen in state
    /// `before`, sorted into what the loop does next.
    ///
    /// Daytona answers 400 both when the state moved under us (the action
    /// no longer applies) and when it will not do the action at all. The
    /// sandbox is read once more to tell them apart: if it is still in
    /// `before`, nothing is moving, so posting again would loop until the
    /// deadline; that is `Fatal`, with Daytona's message.
    async fn post_action(
        &self,
        id: &str,
        action: &str,
        before: &str,
        deadline: Instant,
    ) -> Result<Posted, ProviderError> {
        let url = self.api(&["sandbox", id, action])?;
        tracing::info!(sandbox = id, action, "daytona lifecycle call");
        let posted = self.sort_posted(
            self.http
                .send_json(self.http.request(Method::POST, url), deadline)
                .await,
        )?;
        let Posted::Refused(message) = posted else {
            return Ok(posted);
        };
        match self.read(id, deadline).await? {
            Some(sb) if sb.state() == before && !is_transitional(before) => {
                tracing::warn!(
                    sandbox = id,
                    action,
                    state = before,
                    "daytona refused a lifecycle call"
                );
                Err(ProviderError::fatal(format!(
                    "Daytona refused to {action} the sandbox in state {before}: {message}"
                )))
            }
            // Moved (or gone): the loop reads it again and carries on.
            _ => Ok(Posted::Reread),
        }
    }

    fn sort_posted(&self, result: Result<WireSandbox, Failure>) -> Result<Posted, ProviderError> {
        match result {
            Ok(sb) => Ok(Posted::Accepted(Box::new(sb))),
            Err(f) if f.code() == Some(400) && !http::is_quota_message(&f.message) => {
                Ok(Posted::Refused(f.message))
            }
            Err(f) => match f.to_error() {
                ProviderError::Transient { retry_after } => Ok(Posted::Wait(retry_after)),
                other => Err(other),
            },
        }
    }

    /// Polls until the sandbox is `started`, starting it once if it is
    /// found stopped or paused.
    async fn wait_started(&self, id: &str, deadline: Instant) -> Result<WireSandbox, ProviderError> {
        let mut asked_start = false;
        loop {
            let mut hint = None;
            let sb = self.read(id, deadline).await?.ok_or(ProviderError::NotFound)?;
            match sb.state() {
                "started" => return Ok(sb),
                "error" | "build_failed" => return Err(sandbox_error(&sb)),
                "destroying" => return Err(ProviderError::NotFound),
                state @ ("stopped" | "paused" | "archived") if !asked_start => {
                    match self.post_action(id, "start", state, deadline).await? {
                        Posted::Accepted(_) => asked_start = true,
                        Posted::Wait(h) => hint = h,
                        Posted::Reread | Posted::Refused(_) => {}
                    }
                }
                _ => {}
            }
            self.nap(deadline, hint).await?;
        }
    }

    /// The command line that starts the daemon, as root: the session runs
    /// as the sandbox's user, so through `sudo -n` unless that is root.
    /// The argv is fixed; nothing in it comes from a caller. `env` sets the
    /// firewall's settings after sudo has reset the environment:
    /// `NANODE_FIREWALL=metadata` because Daytona does not block the cloud
    /// metadata addresses (`blocks_metadata` is false), and
    /// `NANODE_FIREWALL_CLOSED_PORTS` with [`AGENT_CLOSED_PORTS`], so the
    /// agent cannot reach Daytona's own daemon inside the machine.
    fn daemon_command(&self, sb: &WireSandbox) -> Result<String, ProviderError> {
        let user = sb.user.as_deref().unwrap_or(&self.config.agent_user);
        let closed = AGENT_CLOSED_PORTS
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let closed = format!("NANODE_FIREWALL_CLOSED_PORTS={closed}");
        let mut argv = Vec::with_capacity(8);
        if user != "root" {
            argv.extend(["sudo", "-n"]);
        }
        argv.extend(["/usr/bin/env", "NANODE_FIREWALL=metadata", closed.as_str()]);
        argv.extend([self.config.daemon_path.as_str(), "--boot-file", BOOT_FILE_PATH]);
        quote_argv(&argv)
    }

    /// The contract's error for a failed toolbox call. A toolbox 404 says
    /// that a file, folder or session is missing, or that the sandbox is:
    /// only the second is `NotFound`, so the sandbox is read to tell.
    async fn toolbox_error(&self, sb: &WireSandbox, f: Failure, deadline: Instant) -> ProviderError {
        if f.code() != Some(404) {
            return f.to_error();
        }
        match self.read(&sb.id, deadline).await {
            Ok(None) => ProviderError::NotFound,
            Ok(Some(_)) => ProviderError::fatal(format!("the toolbox answered 404: {}", f.message)),
            Err(e) => e,
        }
    }

    /// Writes the boot file, then starts the daemon in the `nanode` session
    /// unless a daemon command there is still running. Returns whether it
    /// started one.
    async fn ensure_daemon(
        &self,
        sb: &WireSandbox,
        boot: &BootFile,
        deadline: Instant,
    ) -> Result<bool, ProviderError> {
        self.write_boot_file(sb, boot, deadline).await?;
        let command = self.daemon_command(sb)?;
        let session_url = self.toolbox(sb, &["process", "session", DAEMON_SESSION])?;
        match self
            .http
            .send_json::<Session>(self.http.request(Method::GET, session_url), deadline)
            .await
        {
            Ok(session) => {
                let alive =
                    session.commands.unwrap_or_default().iter().any(|c| {
                        c.command.contains(self.config.daemon_path.as_str()) && c.exit_code.is_none()
                    });
                if alive {
                    tracing::info!(sandbox = %sb.id, "daemon already running; boot file refreshed");
                    return Ok(false);
                }
            }
            Err(f) if f.code() == Some(404) => {
                let url = self.toolbox(sb, &["process", "session"])?;
                let body = serde_json::json!({ "sessionId": DAEMON_SESSION });
                match self
                    .http
                    .send(self.http.request(Method::POST, url).json(&body), deadline)
                    .await
                {
                    Ok(_) => {}
                    // Made meanwhile by a concurrent call.
                    Err(f) if f.code() == Some(409) => {}
                    Err(f) => return Err(self.toolbox_error(sb, f, deadline).await),
                }
            }
            Err(f) => return Err(f.to_error()),
        }
        let url = self.toolbox(sb, &["process", "session", DAEMON_SESSION, "exec"])?;
        let body = SessionExecuteRequest {
            command: &command,
            run_async: true,
        };
        if let Err(f) = self
            .http
            .send(self.http.request(Method::POST, url).json(&body), deadline)
            .await
        {
            return Err(self.toolbox_error(sb, f, deadline).await);
        }
        tracing::info!(sandbox = %sb.id, "daemon started");
        Ok(true)
    }

    /// Writes [`BOOT_FILE_PATH`], mode 0600, owned by root, in a directory
    /// of mode 0700 owned by root (the contract's `/run/nanode`).
    ///
    /// The toolbox's upload has no mode parameter and cannot replace a file
    /// in one step, so the file is uploaded under a temporary name in the
    /// same directory, narrowed there with `POST /files/permissions`, and
    /// only then moved onto the boot file's name with `POST /files/move`.
    /// The daemon never reads a half-written or wider file, and the
    /// directory is narrowed first so no unprivileged user can read the
    /// temporary one either. The move refuses an existing destination
    /// (409), so an old boot file is deleted just before it.
    async fn write_boot_file(
        &self,
        sb: &WireSandbox,
        boot: &BootFile,
        deadline: Instant,
    ) -> Result<(), ProviderError> {
        let (dir, _) = BOOT_FILE_PATH
            .rsplit_once('/')
            .filter(|(d, _)| !d.is_empty())
            .ok_or_else(|| ProviderError::fatal("boot file path has no directory"))?;
        match self.set_permissions(sb, dir, "0700", deadline).await {
            Ok(()) => {}
            Err(f) if f.code() == Some(404) => {
                let mut url = self.toolbox(sb, &["files", "folder"])?;
                url.query_pairs_mut()
                    .append_pair("path", dir)
                    .append_pair("mode", "0700");
                if let Err(f) = self
                    .http
                    .send(self.http.request(Method::POST, url), deadline)
                    .await
                {
                    return Err(self.toolbox_error(sb, f, deadline).await);
                }
                if let Err(f) = self.set_permissions(sb, dir, "0700", deadline).await {
                    return Err(self.toolbox_error(sb, f, deadline).await);
                }
            }
            Err(f) => return Err(f.to_error()),
        }
        let temp = format!("{dir}/.boot.json.{}", uuid::Uuid::new_v4().simple());
        let written = self.place_boot_file(sb, boot, &temp, deadline).await;
        if written.is_err() {
            // Best effort: a leftover holds a token only root can read.
            let _ = self.delete_file(sb, &temp, deadline).await;
        }
        written?;
        tracing::info!(sandbox = %sb.id, "boot file written");
        Ok(())
    }

    /// Uploads the boot file as `temp`, narrows it, and moves it into place.
    async fn place_boot_file(
        &self,
        sb: &WireSandbox,
        boot: &BootFile,
        temp: &str,
        deadline: Instant,
    ) -> Result<(), ProviderError> {
        let json =
            serde_json::to_vec(boot).map_err(|_| ProviderError::fatal("cannot serialise the boot file"))?;
        let mut url = self.toolbox(sb, &["files", "upload-v2"])?;
        url.query_pairs_mut().append_pair("path", temp);
        let part = reqwest::multipart::Part::bytes(json)
            .file_name("boot.json")
            .mime_str("application/octet-stream")
            .map_err(|_| ProviderError::fatal("cannot build the upload"))?;
        let form = reqwest::multipart::Form::new().part("file", part);
        if let Err(f) = self
            .http
            .send(self.http.request(Method::POST, url).multipart(form), deadline)
            .await
        {
            return Err(self.toolbox_error(sb, f, deadline).await);
        }
        if let Err(f) = self.set_permissions(sb, temp, "0600", deadline).await {
            return Err(self.toolbox_error(sb, f, deadline).await);
        }
        // Delete, then move; a concurrent write can slip a file in
        // between, so the pair is tried a few times.
        for _ in 0..3 {
            match self.delete_file(sb, BOOT_FILE_PATH, deadline).await {
                Ok(()) => {}
                Err(f) if f.code() == Some(404) => {}
                Err(f) => return Err(self.toolbox_error(sb, f, deadline).await),
            }
            let mut url = self.toolbox(sb, &["files", "move"])?;
            url.query_pairs_mut()
                .append_pair("source", temp)
                .append_pair("destination", BOOT_FILE_PATH);
            match self
                .http
                .send(self.http.request(Method::POST, url), deadline)
                .await
            {
                Ok(_) => return Ok(()),
                Err(f) if f.code() == Some(409) => continue,
                Err(f) => return Err(self.toolbox_error(sb, f, deadline).await),
            }
        }
        Err(ProviderError::transient())
    }

    /// `DELETE /files?path=`.
    async fn delete_file(&self, sb: &WireSandbox, path: &str, deadline: Instant) -> Result<(), Failure> {
        let mut url = self.toolbox(sb, &["files"]).map_err(local_failure)?;
        url.query_pairs_mut().append_pair("path", path);
        self.http
            .send(self.http.request(Method::DELETE, url), deadline)
            .await
            .map(|_| ())
    }

    /// `POST /files/permissions`: `mode`, owner and group root.
    async fn set_permissions(
        &self,
        sb: &WireSandbox,
        path: &str,
        mode: &str,
        deadline: Instant,
    ) -> Result<(), Failure> {
        let mut url = self
            .toolbox(sb, &["files", "permissions"])
            .map_err(local_failure)?;
        url.query_pairs_mut()
            .append_pair("path", path)
            .append_pair("owner", "root")
            .append_pair("group", "root")
            .append_pair("mode", mode);
        self.http
            .send(self.http.request(Method::POST, url), deadline)
            .await
            .map(|_| ())
    }

    /// The sandbox, which must be `started`: nothing here resumes one.
    async fn running(&self, id: &str, deadline: Instant) -> Result<WireSandbox, ProviderError> {
        let sb = self.fetch(id, deadline).await.map_err(|f| f.to_error())?;
        match sb.state() {
            "started" => Ok(sb),
            "destroyed" => Err(ProviderError::NotFound),
            other => Err(ProviderError::fatal(format!(
                "sandbox is {other}, not running; this call never resumes a machine"
            ))),
        }
    }

    fn info(sb: WireSandbox) -> Result<SandboxInfo, ProviderError> {
        let state = sb.mapped_state().ok_or(ProviderError::NotFound)?;
        let created_at = sb.created_at();
        Ok(SandboxInfo {
            sandbox: SandboxRef {
                provider: PROVIDER.into(),
                id: sb.id,
            },
            state,
            labels: sb.labels.unwrap_or_default(),
            created_at,
        })
    }
}

/// Whether Daytona will never stop, pause or delete the sandbox by itself:
/// auto-stop is 0 (off) and auto-delete negative (off) for both classes. A
/// VM's auto-pause must read 0. A container has no auto-pause (Daytona
/// reports 0 or nothing), and its auto-archive cannot be turned off, so it
/// must be at the maximum, [`MAX_AUTO_ARCHIVE_MINUTES`]; an archived
/// container keeps its disk and `resume` starts it from there.
fn timers_off(class: SandboxClass, sb: &WireSandbox) -> bool {
    let common = sb.auto_stop_interval == Some(0.0) && sb.auto_delete_interval.is_some_and(|d| d < 0.0);
    common
        && match class {
            SandboxClass::LinuxVm => sb.auto_pause_interval == Some(0.0),
            SandboxClass::Container => {
                sb.auto_pause_interval.is_none_or(|p| p == 0.0)
                    && sb
                        .auto_archive_interval
                        .is_some_and(|a| a >= MAX_AUTO_ARCHIVE_MINUTES)
            }
        }
}

fn local_failure(e: ProviderError) -> Failure {
    Failure::local_fatal(e.to_string())
}

fn sandbox_error(sb: &WireSandbox) -> ProviderError {
    ProviderError::fatal(format!(
        "sandbox is in state {}: {}",
        sb.state(),
        sb.error_reason.as_deref().unwrap_or("no reason given")
    ))
}

/// Appends percent-encoded path segments to a base URL.
fn join(base: &Url, segments: &[&str]) -> Result<Url, ProviderError> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|_| ProviderError::fatal("base URL cannot take a path"))?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

#[async_trait]
impl SandboxProvider for DaytonaProvider {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, ProviderError> {
        let deadline = Instant::now() + self.config.deadlines.create;
        let snapshot = self.config.snapshot_for(&spec.image, &spec.size).ok_or_else(|| {
            ProviderError::fatal(format!(
                "no snapshot is configured for image {:?} and size {:?}",
                spec.image, spec.size
            ))
        })?;
        // Nanode owns the clocks: auto-stop off (0), auto-delete off (-1).
        // A VM's auto-pause is off (0); a container has none, and its
        // auto-archive, which cannot be turned off, is at its longest (0
        // asks for Daytona's maximum, 30 days). Each class is sent only the
        // fields Daytona documents for it (decision 0021, rule 5).
        let (auto_pause_interval, auto_archive_interval) = match self.config.sandbox_class {
            SandboxClass::LinuxVm => (Some(0), None),
            SandboxClass::Container => (None, Some(0)),
        };
        let body = CreateSandbox {
            name: &spec.key,
            snapshot,
            user: &self.config.agent_user,
            labels: &spec.labels,
            public: false,
            auto_stop_interval: 0,
            auto_pause_interval,
            auto_archive_interval,
            auto_delete_interval: -1,
            target: spec.region.as_deref().or(self.config.target.as_deref()),
        };
        let mut activated = false;
        let id = loop {
            let url = self.api(&["sandbox"])?;
            let mut hint = None;
            match self
                .http
                .send_json::<WireSandbox>(self.http.request(Method::POST, url).json(&body), deadline)
                .await
            {
                Ok(sb) => {
                    tracing::info!(sandbox = %sb.id, key = %spec.key, snapshot, "daytona sandbox created");
                    break sb.id;
                }
                // The name is the key: this is the machine an earlier call made.
                Err(f) if f.code() == Some(409) => match self.fetch(&spec.key, deadline).await {
                    Ok(sb) if matches!(sb.state(), "destroying" | "destroyed") => {}
                    Ok(sb) => {
                        tracing::info!(sandbox = %sb.id, key = %spec.key, "daytona sandbox already exists for key");
                        break sb.id;
                    }
                    Err(f) => match f.to_error() {
                        ProviderError::NotFound => {}
                        ProviderError::Transient { retry_after } => hint = retry_after,
                        other => return Err(other),
                    },
                },
                Err(f) if f.code() == Some(400) && is_inactive_snapshot_message(&f.message) && !activated => {
                    self.activate_snapshot(snapshot, deadline).await?;
                    activated = true;
                    continue;
                }
                Err(f) => match f.to_error() {
                    ProviderError::Transient { retry_after } => hint = retry_after,
                    other => return Err(other),
                },
            }
            self.nap(deadline, hint).await?;
        };
        match self.wait_started(&id, deadline).await {
            // It vanished while starting: a new create makes a new one.
            Err(ProviderError::NotFound) => Err(ProviderError::transient()),
            Err(e) => Err(e),
            Ok(_) => Ok(SandboxRef {
                provider: PROVIDER.into(),
                id,
            }),
        }
    }

    async fn start_daemon(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<(), ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let deadline = Instant::now() + self.config.deadlines.lifecycle;
        let sb = self.running(id, deadline).await?;
        self.ensure_daemon(&sb, boot, deadline).await.map(|_| ())
    }

    async fn get(&self, sandbox: &SandboxRef) -> Result<SandboxInfo, ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let deadline = Instant::now() + self.config.deadlines.request;
        let sb = self.fetch(id, deadline).await.map_err(|f| f.to_error())?;
        Self::info(sb)
    }

    async fn pause(&self, sandbox: &SandboxRef) -> Result<PauseKind, ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let deadline = Instant::now() + self.config.deadlines.lifecycle;
        if self.config.sandbox_class == SandboxClass::Container {
            // Daytona's `pause` is for VMs only (it answers a container
            // 422): a container is stopped, which keeps its disk and loses
            // its processes. `resume` starts it and the daemon again.
            self.stop_until_stopped(id, deadline).await?;
            return Ok(PauseKind::Disk);
        }
        // Set once Daytona has answered the pause with a pausing sandbox; a
        // later `started` is then the runner rolling the pause back.
        let mut accepted = false;
        loop {
            let mut hint = None;
            let sb = self.read(id, deadline).await?.ok_or(ProviderError::NotFound)?;
            match sb.state() {
                "paused" => return Ok(PauseKind::Memory),
                // Compute is already off and memory already lost.
                "stopped" | "archived" => return Ok(PauseKind::Disk),
                "started" if accepted => {
                    tracing::warn!(sandbox = id, "daytona rolled the pause back");
                    return Err(ProviderError::transient());
                }
                "started" => match self.post_action(id, "pause", "started", deadline).await? {
                    Posted::Accepted(sb) => accepted = sb.state() != "started",
                    Posted::Wait(h) => hint = h,
                    Posted::Reread | Posted::Refused(_) => {}
                },
                "error" | "build_failed" => return Err(sandbox_error(&sb)),
                "destroying" => return Err(ProviderError::NotFound),
                _ => {}
            }
            self.nap(deadline, hint).await?;
        }
    }

    async fn resume(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<ResumeOutcome, ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let deadline = Instant::now() + self.config.deadlines.lifecycle;
        let mut memory_lost = false;
        let sb = loop {
            let mut hint = None;
            let sb = self.read(id, deadline).await?.ok_or(ProviderError::NotFound)?;
            match sb.state() {
                "started" => break sb,
                state @ ("paused" | "stopped" | "archived") => {
                    memory_lost |= state != "paused";
                    // The toolbox does not answer while paused: start first.
                    match self.post_action(id, "start", state, deadline).await? {
                        Posted::Accepted(_) | Posted::Reread | Posted::Refused(_) => {}
                        Posted::Wait(h) => hint = h,
                    }
                }
                "stopping" | "starting" | "restoring" | "archiving" => memory_lost = true,
                "error" | "build_failed" => return Err(sandbox_error(&sb)),
                "destroying" => return Err(ProviderError::NotFound),
                _ => {}
            }
            self.nap(deadline, hint).await?;
        };
        let started = self.ensure_daemon(&sb, boot, deadline).await?;
        Ok(if started || memory_lost {
            ResumeOutcome::Restarted
        } else {
            ResumeOutcome::Memory
        })
    }

    async fn destroy(&self, sandbox: &SandboxRef) -> Result<(), ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let deadline = Instant::now() + self.config.deadlines.lifecycle;
        loop {
            let mut hint = None;
            let Some(sb) = self.read(id, deadline).await? else {
                return Ok(());
            };
            if !is_transitional(sb.state()) {
                let url = self.api(&["sandbox", id])?;
                tracing::info!(sandbox = id, "daytona delete");
                match self.sort_posted(
                    self.http
                        .send_json(self.http.request(Method::DELETE, url), deadline)
                        .await,
                ) {
                    Ok(Posted::Accepted(_)) => {}
                    Ok(Posted::Wait(h)) => hint = h,
                    // A sandbox with fork children cannot be deleted.
                    Ok(Posted::Reread) => {
                        return Err(ProviderError::fatal("Daytona refused to delete the sandbox"));
                    }
                    Ok(Posted::Refused(message)) => {
                        return Err(ProviderError::fatal(format!(
                            "Daytona refused to delete the sandbox: {message}"
                        )));
                    }
                    Err(ProviderError::NotFound) => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
            self.nap(deadline, hint).await?;
        }
    }

    async fn list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<SandboxInfo>, ProviderError> {
        let selector =
            serde_json::to_string(labels).map_err(|_| ProviderError::fatal("cannot serialise labels"))?;
        let mut cursor: Option<String> = None;
        let mut seen_cursors = BTreeSet::new();
        let mut out = Vec::new();
        // The whole walk, however many pages, ends by the lifecycle deadline
        // and after at most MAX_LIST_PAGES pages: an answer that keeps
        // handing out new cursors cannot keep the caller forever.
        let overall = Instant::now() + self.config.deadlines.lifecycle;
        for _ in 0..MAX_LIST_PAGES {
            let now = Instant::now();
            if now >= overall {
                tracing::warn!("daytona list ran past its deadline");
                return Err(ProviderError::transient());
            }
            let deadline = (now + self.config.deadlines.request).min(overall);
            let mut url = self.api(&["sandbox"])?;
            {
                let mut q = url.query_pairs_mut();
                q.append_pair("labels", &selector)
                    .append_pair("limit", "200")
                    // "In any state": the sweep needs errored ones too.
                    .append_pair("includeErroredDeleted", "true");
                if let Some(c) = &cursor {
                    q.append_pair("cursor", c);
                }
            }
            let page: ListPage = self
                .http
                .send_json(self.http.request(Method::GET, url), deadline)
                .await
                .map_err(|f| f.to_error())?;
            for sb in page.items {
                // Daytona filters by containment; checked again here because
                // the list is documented as eventually consistent.
                let carries_all = {
                    let have = sb.labels.as_ref();
                    labels.iter().all(|(k, v)| have.and_then(|h| h.get(k)) == Some(v))
                };
                if !carries_all {
                    continue;
                }
                if let Ok(info) = Self::info(sb) {
                    out.push(info);
                }
            }
            match page.next_cursor.filter(|c| !c.is_empty()) {
                None => return Ok(out),
                Some(c) if c.len() > MAX_LIST_CURSOR => {
                    return Err(ProviderError::fatal("Daytona sent an oversized list cursor"));
                }
                Some(c) => {
                    if !seen_cursors.insert(c.clone()) {
                        return Err(ProviderError::fatal("Daytona repeated a list cursor"));
                    }
                    cursor = Some(c);
                }
            }
        }
        Err(ProviderError::fatal(format!(
            "Daytona's list ran past {MAX_LIST_PAGES} pages"
        )))
    }

    async fn exec(&self, sandbox: &SandboxRef, spec: &ExecSpec) -> Result<ExecOutput, ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let started = Instant::now();
        let sb = self.running(id, started + self.config.deadlines.request).await?;
        let mut argv: Vec<&str> = Vec::with_capacity(spec.argv.len() + 6);
        if let Some(user) = &spec.user {
            argv.extend(["sudo", "-n", "-H", "-u", user.as_str(), "--"]);
        }
        argv.extend(spec.argv.iter().map(String::as_str));
        let command = quote_argv(&argv)?;
        let timeout_secs = spec.timeout.as_secs() + u64::from(spec.timeout.subsec_nanos() > 0);
        let timeout_secs = timeout_secs.max(1);
        let http_timeout = Duration::from_secs(timeout_secs) + self.config.deadlines.exec_margin;
        let url = self.toolbox(&sb, &["process", "execute"])?;
        let body = ExecuteRequest {
            command: &command,
            timeout: timeout_secs,
        };
        let deadline = Instant::now() + http_timeout;
        // The JSON-escaped output can be longer than the output; the slack
        // covers the envelope. Past it, the body is cut, not buffered.
        let body = match self
            .http
            .send_limited(
                self.http.request(Method::POST, url).json(&body),
                deadline,
                http_timeout,
                EXEC_OUTPUT_CAP + http::EXEC_BODY_SLACK,
                true,
            )
            .await
        {
            Ok(body) => body,
            // The toolbox killed the program at its timeout: the contract's
            // 124, as `timeout(1)` reports it. Its output is not sent.
            Err(f) if f.code() == Some(408) => {
                tracing::info!(sandbox = id, timeout_secs, "exec timed out");
                return Ok(ExecOutput {
                    exit_code: EXEC_TIMEOUT_EXIT_CODE,
                    output: Vec::new(),
                    truncated: false,
                });
            }
            Err(f) => return Err(self.toolbox_error(&sb, f, deadline).await),
        };
        let (exit_code, mut output, mut truncated) = if body.truncated {
            let (exit_code, output) = http::parse_cut_exec(&body.bytes, &body.tail);
            (exit_code, output, true)
        } else {
            let resp: ExecuteResponse = http::parse_json(&body.bytes).map_err(|f| f.to_error())?;
            (resp.exit_code, resp.result.into_bytes(), false)
        };
        truncated |= output.len() > EXEC_OUTPUT_CAP;
        output.truncate(EXEC_OUTPUT_CAP);
        Ok(ExecOutput {
            exit_code: exit_code.unwrap_or(-1),
            output,
            truncated,
        })
    }

    async fn expose_port(
        &self,
        sandbox: &SandboxRef,
        port: u16,
        ttl: Duration,
    ) -> Result<ExposedPort, ProviderError> {
        self.capabilities.check_exposable(port)?;
        let id = Self::check_ref(sandbox)?;
        // Rounded down so the URL never outlives the ttl.
        let secs = ttl.as_secs().min(MAX_PREVIEW_SECS);
        if secs == 0 {
            return Err(ProviderError::fatal(
                "an exposed port must live at least one second",
            ));
        }
        let issued = Utc::now();
        let deadline = Instant::now() + self.config.deadlines.request;
        let port_s = port.to_string();
        let mut url = self.api(&["sandbox", id, "ports", &port_s, "signed-preview-url"])?;
        url.query_pairs_mut()
            .append_pair("expiresInSeconds", &secs.to_string());
        let preview: SignedPreview = self
            .http
            .send_json(self.http.request(Method::GET, url), deadline)
            .await
            .map_err(|f| f.to_error())?;
        let url = Url::parse(&preview.url)
            .map_err(|_| ProviderError::fatal("Daytona sent an invalid preview URL"))?;
        let expires_at = issued + chrono::Duration::seconds(secs as i64);
        Ok(ExposedPort {
            url,
            expires_at,
            handle: format!("{port}:{}", preview.token),
        })
    }

    async fn revoke_port(&self, sandbox: &SandboxRef, exposed: &ExposedPort) -> Result<(), ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let (port, token) = exposed
            .handle
            .split_once(':')
            .filter(|(p, t)| p.parse::<u16>().is_ok() && !t.is_empty())
            .ok_or_else(|| ProviderError::fatal("not a Daytona exposed-port handle"))?;
        let deadline = Instant::now() + self.config.deadlines.request;
        let url = self.api(&[
            "sandbox",
            id,
            "ports",
            port,
            "signed-preview-url",
            token,
            "expire",
        ])?;
        match self
            .http
            .send(self.http.request(Method::POST, url), deadline)
            .await
        {
            Ok(_) => Ok(()),
            Err(f) => match f.to_error() {
                // Gone already: the URL cannot answer either way.
                ProviderError::NotFound => Ok(()),
                other => Err(other),
            },
        }
    }
}

#[async_trait]
impl ProviderCheckHooks for DaytonaProvider {
    async fn timers_off(&self, sandbox: &SandboxRef) -> Result<bool, ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let deadline = Instant::now() + self.config.deadlines.request;
        let sb = self.fetch(id, deadline).await.map_err(|f| f.to_error())?;
        Ok(timers_off(self.config.sandbox_class, &sb))
    }

    async fn force_stop(&self, sandbox: &SandboxRef) -> Result<(), ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let deadline = Instant::now() + self.config.deadlines.lifecycle;
        self.stop_until_stopped(id, deadline).await
    }
}

impl DaytonaProvider {
    /// `POST /sandbox/{id}/stop` until the sandbox is `stopped` (or
    /// `archived`): the provider check's stop hook, and a container's
    /// `pause`. Idempotent: a stopped sandbox is left as it is.
    async fn stop_until_stopped(&self, id: &str, deadline: Instant) -> Result<(), ProviderError> {
        loop {
            let mut hint = None;
            let sb = self.read(id, deadline).await?.ok_or(ProviderError::NotFound)?;
            match sb.state() {
                "stopped" | "archived" => return Ok(()),
                state @ ("started" | "paused") => {
                    match self.post_action(id, "stop", state, deadline).await? {
                        Posted::Accepted(_) | Posted::Reread | Posted::Refused(_) => {}
                        Posted::Wait(h) => hint = h,
                    }
                }
                "error" | "build_failed" => return Err(sandbox_error(&sb)),
                "destroying" => return Err(ProviderError::NotFound),
                _ => {}
            }
            self.nap(deadline, hint).await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Isolation;

    #[test]
    fn ids_cannot_escape_their_path_segment() {
        let base = Url::parse("https://app.daytona.io/api").unwrap();
        let url = join(&base, &["sandbox", "../snapshots/x?y=1#z"]).unwrap();
        assert_eq!(
            url.as_str(),
            "https://app.daytona.io/api/sandbox/..%2Fsnapshots%2Fx%3Fy=1%23z"
        );
        let url = join(&Url::parse("http://h/toolbox/").unwrap(), &["id", "files"]).unwrap();
        assert_eq!(url.as_str(), "http://h/toolbox/id/files");
    }

    #[test]
    fn capabilities_are_vm_with_memory_pause() {
        let p = DaytonaProvider::new(DaytonaConfig::new(
            Url::parse("http://127.0.0.1:9/api").unwrap(),
            "nanode-dummy-key",
        ))
        .unwrap();
        let c = p.capabilities();
        assert_eq!(c.isolation, Isolation::Vm);
        assert_eq!(c.pause, Some(PauseKind::Memory));
        assert_eq!(c.live_view_kind, Some(LiveViewKind::NoVncPage));
        assert!(!c.blocks_metadata);
        assert_eq!(c.sizes.len(), 3);
        assert!(!format!("{p:?}").contains("nanode-dummy-key"));
    }

    #[test]
    fn capabilities_of_a_container_are_container_with_disk_pause() {
        let mut config =
            DaytonaConfig::new(Url::parse("http://127.0.0.1:9/api").unwrap(), "nanode-dummy-key");
        config.sandbox_class = SandboxClass::Container;
        let p = DaytonaProvider::new(config).unwrap();
        let c = p.capabilities();
        assert_eq!(c.isolation, Isolation::Container);
        assert_eq!(c.pause, Some(PauseKind::Disk));
        // Everything else is as for a VM.
        assert_eq!(c.live_view_kind, Some(LiveViewKind::NoVncPage));
        assert!(!c.blocks_metadata);
        assert_eq!(c.reserved_ports, RESERVED_PORTS.to_vec());
    }

    /// The create body of each class carries only the timers that class has.
    #[test]
    fn the_create_body_carries_the_timers_of_its_class_only() {
        let labels = BTreeMap::new();
        let body = |pause: Option<i64>, archive: Option<i64>| {
            serde_json::to_value(CreateSandbox {
                name: "k",
                snapshot: "s",
                user: "u",
                labels: &labels,
                public: false,
                auto_stop_interval: 0,
                auto_pause_interval: pause,
                auto_archive_interval: archive,
                auto_delete_interval: -1,
                target: None,
            })
            .unwrap()
        };
        let vm = body(Some(0), None);
        assert_eq!(vm["autoPauseInterval"], 0);
        assert!(vm.get("autoArchiveInterval").is_none());
        let ctr = body(None, Some(0));
        assert!(ctr.get("autoPauseInterval").is_none());
        assert_eq!(ctr["autoArchiveInterval"], 0);
        assert_eq!(
            (ctr["autoStopInterval"].clone(), ctr["autoDeleteInterval"].clone()),
            (0.into(), (-1).into())
        );
    }

    #[test]
    fn timers_off_per_class() {
        let sb = |stop: Option<f64>, pause: Option<f64>, archive: Option<f64>, delete: Option<f64>| {
            let mut sb: WireSandbox = serde_json::from_value(serde_json::json!({ "id": "x" })).unwrap();
            sb.auto_stop_interval = stop;
            sb.auto_pause_interval = pause;
            sb.auto_archive_interval = archive;
            sb.auto_delete_interval = delete;
            sb
        };
        let vm = SandboxClass::LinuxVm;
        let ctr = SandboxClass::Container;
        // What Daytona reads back after Nanode's create (a container as
        // seen on a real account: auto-pause 0, auto-archive 43200).
        assert!(timers_off(
            vm,
            &sb(Some(0.0), Some(0.0), Some(10080.0), Some(-1.0))
        ));
        assert!(timers_off(
            ctr,
            &sb(Some(0.0), Some(0.0), Some(43200.0), Some(-1.0))
        ));
        assert!(timers_off(ctr, &sb(Some(0.0), None, Some(43200.0), Some(-1.0))));
        // Any timer on, for either class.
        for class in [vm, ctr] {
            assert!(!timers_off(
                class,
                &sb(Some(15.0), Some(0.0), Some(43200.0), Some(-1.0))
            ));
            assert!(!timers_off(
                class,
                &sb(Some(0.0), Some(0.0), Some(43200.0), Some(0.0))
            ));
            assert!(!timers_off(class, &sb(Some(0.0), Some(0.0), Some(43200.0), None)));
            assert!(!timers_off(
                class,
                &sb(Some(0.0), Some(60.0), Some(43200.0), Some(-1.0))
            ));
        }
        // A VM's auto-pause must read back as off; a container's archive
        // must be at its longest.
        assert!(!timers_off(vm, &sb(Some(0.0), None, None, Some(-1.0))));
        assert!(!timers_off(
            ctr,
            &sb(Some(0.0), Some(0.0), Some(10080.0), Some(-1.0))
        ));
        assert!(!timers_off(ctr, &sb(Some(0.0), Some(0.0), None, Some(-1.0))));
    }

    /// A list endpoint that hands out a new cursor on every page, after
    /// `delay`. Returns its API URL and the count of pages served.
    async fn endless_list(delay: Duration) -> (Url, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let served = Arc::new(AtomicUsize::new(0));
        let counter = served.clone();
        let app = axum::Router::new().route(
            "/api/sandbox",
            axum::routing::get(move || {
                let counter = counter.clone();
                async move {
                    tokio::time::sleep(delay).await;
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({ "items": [], "nextCursor": format!("c{n}") }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        (Url::parse(&format!("http://{addr}/api")).unwrap(), served)
    }

    fn provider_at(api: Url, lifecycle: Duration) -> DaytonaProvider {
        let mut config = DaytonaConfig::new(api, "nanode-dummy-key");
        config.deadlines.lifecycle = lifecycle;
        config.deadlines.request = Duration::from_secs(5);
        DaytonaProvider::new(config).unwrap()
    }

    /// An answer that never stops paging used to keep `list` forever.
    #[tokio::test]
    async fn list_stops_at_its_deadline_and_its_page_cap() {
        let (api, _) = endless_list(Duration::from_millis(50)).await;
        let p = provider_at(api, Duration::from_secs(1));
        let started = Instant::now();
        let r = tokio::time::timeout(Duration::from_secs(30), p.list(&BTreeMap::new()))
            .await
            .expect("list must end by its deadline");
        assert!(matches!(r, Err(ProviderError::Transient { .. })), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(5));

        let (api, served) = endless_list(Duration::ZERO).await;
        let p = provider_at(api, Duration::from_secs(60));
        let r = tokio::time::timeout(Duration::from_secs(30), p.list(&BTreeMap::new()))
            .await
            .expect("list must end at its page cap");
        assert!(matches!(r, Err(ProviderError::Fatal { .. })), "{r:?}");
        assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), MAX_LIST_PAGES);
    }

    /// A sandbox whose `toolboxProxyUrl` names another host: the key must
    /// not be sent there.
    #[tokio::test]
    async fn a_foreign_toolbox_url_is_refused_before_anything_is_sent() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let foreign = axum::Router::new().fallback(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async { "{}" }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let foreign_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, foreign).await });

        let api = axum::Router::new().route(
            "/api/sandbox/{id}",
            axum::routing::get(
                move |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    axum::Json(serde_json::json!({
                        "id": id,
                        "state": "started",
                        // Another name for this machine, but not the API's host.
                        "toolboxProxyUrl": format!("http://localhost:{foreign_port}/toolbox"),
                    }))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, api).await });

        let p = provider_at(
            Url::parse(&format!("http://{addr}/api")).unwrap(),
            Duration::from_secs(5),
        );
        let sb = SandboxRef {
            provider: PROVIDER.into(),
            id: "sb-1".into(),
        };
        let spec = ExecSpec {
            argv: vec!["true".into()],
            user: None,
            timeout: Duration::from_secs(5),
        };
        match p.exec(&sb, &spec).await {
            Err(ProviderError::Fatal { message }) => {
                assert!(message.contains("toolboxProxyUrl"), "{message}");
                assert!(!message.contains("nanode-dummy-key"), "{message}");
            }
            other => panic!("expected Fatal, got {other:?}"),
        }
        assert!(p.start_daemon(&sb, &test_boot()).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0, "the foreign host was called");
    }

    fn test_boot() -> BootFile {
        BootFile {
            control_url: Url::parse("http://127.0.0.1:9/").unwrap(),
            boot_token: "nanode-dummy-boot".into(),
            thread_id: uuid::Uuid::nil(),
        }
    }

    /// Every port a live view may not show is one the agent may not reach
    /// either (H2).
    #[test]
    fn the_ports_closed_to_the_agent_include_every_reserved_one() {
        for port in RESERVED_PORTS {
            assert!(AGENT_CLOSED_PORTS.contains(&port), "{port}");
        }
    }

    #[test]
    fn foreign_refs_are_refused() {
        let r = SandboxRef {
            provider: "local".into(),
            id: "x".into(),
        };
        assert!(DaytonaProvider::check_ref(&r).is_err());
    }
}
