//! The Daytona v0 adapter (`provider = "daytona"`). See the "Daytona v0"
//! section of `docs/contracts/sandbox-provider.md`.
//!
//! Plain `reqwest` with rustls against Daytona's REST API; no vendor SDK.
//! The adapter holds configuration and an HTTP client and nothing else:
//! every call reads what it needs from Daytona, so a restarted control
//! plane loses nothing.
//!
//! Proved against the fake in `nanode-fakes`. A few facts of Daytona's API
//! that shaped the container path (decision 0021) were seen on a real
//! account with plain HTTP calls; the contract marks them. On 2026-12-04
//! `create`, `start_daemon`, `exec`, `pause` (a stop), `resume` and
//! `destroy` also ran against one real container sandbox
//! (`tests/daytona_real.rs`, ignored by default).
//!
//! `DAYTONA_SANDBOX_CLASS` picks the class: `linux-vm` (the default; a VM
//! with its own kernel, paused with memory) or `container` (the host's
//! kernel is shared; `pause` stops it and `resume` starts the daemon again).

mod config;
mod cut_exec;
mod daemon;
mod http;
mod lifecycle;
mod quote;
mod snapshot;
#[cfg(test)]
mod tests;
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

use http::{Http, is_inactive_snapshot_message};
use lifecycle::{Posted, sandbox_error};
use wire::{
    CreateSandbox, ExecuteRequest, ExecuteResponse, ListPage, SignedPreview, WireSandbox, is_transitional,
};

use crate::{
    BootFile, Capabilities, EXEC_OUTPUT_CAP, EXEC_TIMEOUT_EXIT_CODE, ExecOutput, ExecSpec, ExposedPort,
    LiveViewKind, PauseKind, ProviderCheckHooks, ProviderError, ResumeOutcome, SandboxInfo, SandboxProvider,
    SandboxRef, SandboxSpec,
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
pub const AGENT_CLOSED_PORTS: [u16; 4] = RESERVED_PORTS;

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
        let mut pace = self.pace();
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
                // Made, but the answer does not say what: the name is the
                // key, so asking again finds it (409).
                Err(f) if f.unreadable => {}
                Err(f) => match f.to_error() {
                    ProviderError::Transient { retry_after } => hint = retry_after,
                    other => return Err(other),
                },
            }
            self.nap(&mut pace, deadline, hint).await?;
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
        let mut pace = self.pace();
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
            self.nap(&mut pace, deadline, hint).await?;
        }
    }

    async fn resume(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<ResumeOutcome, ProviderError> {
        let id = Self::check_ref(sandbox)?;
        let deadline = Instant::now() + self.config.deadlines.lifecycle;
        let mut memory_lost = false;
        let mut pace = self.pace();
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
            self.nap(&mut pace, deadline, hint).await?;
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
        let mut pace = self.pace();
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
            self.nap(&mut pace, deadline, hint).await?;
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
            let (exit_code, output) = cut_exec::parse_cut_exec(&body.bytes, &body.tail);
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
