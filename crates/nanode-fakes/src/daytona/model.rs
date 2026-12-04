//! The fake's world: sandboxes, snapshots, signed previews, fault knobs.
//! Everything sits behind one `std::sync::Mutex` that is never held across
//! an `.await`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use tokio::process::Child;
use tokio::time::Instant;
use url::Url;

use super::procs;

/// Sandbox classes that can pause with memory.
pub fn class_can_pause(class: &str) -> bool {
    matches!(class, "linux-vm" | "windows")
}

/// The longest auto-archive interval, in minutes (30 days): what `0` asks
/// for, and what a larger value is clamped to (seen on a real account,
/// 2026-12-04, through the setter).
pub const MAX_AUTO_ARCHIVE: i64 = 43_200;

/// An auto-archive interval as Daytona stores it, or its refusal of a
/// negative one (seen through the setter; the same check at create is a
/// guess).
pub fn auto_archive(minutes: i64) -> Result<i64, &'static str> {
    match minutes {
        m if m < 0 => Err("Auto-archive interval must be non-negative"),
        0 => Ok(MAX_AUTO_ARCHIVE),
        m => Ok(m.min(MAX_AUTO_ARCHIVE)),
    }
}

/// A snapshot the fake knows.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub id: String,
    pub name: String,
    pub class: String,
    pub state: String,
    pub cpu: u32,
    pub mem: u32,
    pub disk: u32,
    pub created_at: DateTime<Utc>,
}

impl Snapshot {
    pub fn new(name: &str, class: &str, state: &str, (cpu, mem, disk): (u32, u32, u32)) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_owned(),
            class: class.to_owned(),
            state: state.to_owned(),
            cpu,
            mem,
            disk,
            created_at: Utc::now(),
        }
    }

    pub fn json(&self) -> Value {
        let ts = iso(self.created_at);
        json!({
            "id": self.id, "organizationId": "fake-org", "general": false, "name": self.name,
            "imageName": format!("registry.fake/{}:latest", self.name), "state": self.state,
            "size": 1.0, "entrypoint": null, "cpu": self.cpu, "gpu": 0, "mem": self.mem, "disk": self.disk,
            "errorReason": null, "createdAt": ts, "updatedAt": ts, "lastUsedAt": null,
            "sourceSandboxId": null, "sandboxClass": self.class, "regionIds": ["us"],
            "ref": format!("registry.fake/{}:latest", self.name),
        })
    }
}

/// A state change in progress.
#[derive(Debug, Clone)]
pub struct Transition {
    pub until: Instant,
    pub to: &'static str,
    /// A pause that fails: the group is continued again on arrival.
    pub rollback: bool,
}

/// One command in a toolbox session.
#[derive(Debug)]
pub struct CommandRec {
    pub id: String,
    pub command: String,
    pub exit_code: Option<i32>,
    pub pid: Option<u32>,
    pub stdout: PathBuf,
    pub stderr: PathBuf,
}

/// A toolbox session.
#[derive(Debug, Default)]
pub struct SessionRec {
    pub commands: Vec<CommandRec>,
}

/// A sandbox: a record, a directory and a process group.
#[derive(Debug)]
pub struct Sandbox {
    pub id: String,
    pub name: String,
    pub seq: u64,
    pub snapshot: String,
    pub class: String,
    pub labels: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub user: String,
    pub public: bool,
    pub target: String,
    pub cpu: u32,
    pub memory: u32,
    pub disk: u32,
    pub state: String,
    pub desired: String,
    pub error_reason: Option<String>,
    pub recoverable: bool,
    pub auto_stop: i64,
    pub auto_pause: i64,
    pub auto_archive: i64,
    pub auto_delete: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_activity: DateTime<Utc>,
    pub transition: Option<Transition>,
    /// When a destroyed sandbox stops answering (404).
    pub gone_at: Option<Instant>,
    /// Its directory; `None` for a record seeded without one.
    pub dir: Option<PathBuf>,
    /// The process group every command joins; led by an idle anchor
    /// process so the group outlives any one command.
    pub pgid: Option<i32>,
    pub anchor: Option<Child>,
    pub sessions: BTreeMap<String, SessionRec>,
    /// Owners set through `/files/permissions` (the fake cannot chown to
    /// users that do not exist on this machine, so it records them).
    pub owners: BTreeMap<PathBuf, String>,
    pub preview_token: String,
    /// The top-level fields of the create request, so a test can tell
    /// that a field was never sent (a VM-only one for a container, say).
    pub create_fields: BTreeSet<String>,
}

impl Sandbox {
    pub fn is_transitional(&self) -> bool {
        self.transition.is_some()
    }

    pub fn touch(&mut self) {
        self.updated_at = Utc::now();
    }

    /// Starts a transition to `to`, through `via`, lasting `d`.
    pub fn transit(&mut self, via: &str, to: &'static str, desired: &str, d: Duration) {
        self.state = via.to_owned();
        self.desired = desired.to_owned();
        self.transition = Some(Transition {
            until: Instant::now() + d,
            to,
            rollback: false,
        });
        self.touch();
    }

    /// Kills every process of the sandbox and forgets its sessions.
    pub fn kill_processes(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            procs::signal_group(pgid, nix::sys::signal::Signal::SIGKILL);
        }
        if let Some(mut anchor) = self.anchor.take() {
            // Reaped in the background so no zombie is left behind.
            let _ = anchor.start_kill();
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::spawn(async move {
                    let _ = anchor.wait().await;
                });
            }
        }
        self.sessions.clear();
    }

    pub fn json(&self, base: &Url) -> Value {
        json!({
            "id": self.id, "organizationId": "fake-org", "name": self.name, "snapshot": self.snapshot,
            "user": self.user, "env": self.env, "labels": self.labels, "public": self.public,
            "networkBlockAll": false, "kvm": false, "target": self.target,
            "cpu": self.cpu, "gpu": 0, "memory": self.memory, "disk": self.disk,
            "state": self.state, "desiredState": self.desired,
            "errorReason": self.error_reason, "recoverable": self.recoverable,
            "backupState": "None",
            "autoStopInterval": self.auto_stop, "autoPauseInterval": self.auto_pause,
            "autoArchiveInterval": self.auto_archive, "autoDeleteInterval": self.auto_delete,
            "createdAt": iso(self.created_at), "updatedAt": iso(self.updated_at),
            "lastActivityAt": iso(self.last_activity),
            "sandboxClass": self.class, "daemonVersion": "fake", "runnerId": "fake-runner",
            "toolboxProxyUrl": toolbox_base(base),
        })
    }
}

/// `{base}toolbox`, what every sandbox reports as `toolboxProxyUrl`.
pub fn toolbox_base(base: &Url) -> String {
    format!("{}toolbox", base.as_str())
}

/// A signed preview URL.
#[derive(Debug, Clone)]
pub struct Preview {
    pub sandbox_id: String,
    pub port: u16,
    pub expires: Instant,
    pub revoked: bool,
}

/// A scripted failure. Matching requests are answered with `status`
/// (or held open until shutdown when `hang` is set) instead of reaching
/// the handler, `times` times.
#[derive(Debug, Clone)]
pub struct Fault {
    /// The status to answer with.
    pub status: u16,
    /// How many matching requests to fail.
    pub times: u32,
    /// Only this method (`GET`, `POST`, …), when set.
    pub method: Option<String>,
    /// Only paths containing this, when set.
    pub path_contains: Option<String>,
    /// Hold the request open instead of answering.
    pub hang: bool,
    /// The error message; a reason phrase by default.
    pub message: Option<String>,
}

impl Fault {
    /// Fails the next `times` requests of any kind with `status`.
    pub fn status(status: u16, times: u32) -> Self {
        Self {
            status,
            times,
            method: None,
            path_contains: None,
            hang: false,
            message: None,
        }
    }

    /// Holds the next `times` requests open.
    pub fn hang(times: u32) -> Self {
        Self {
            hang: true,
            ..Self::status(503, times)
        }
    }

    /// Only requests with this method.
    pub fn method(mut self, m: &str) -> Self {
        self.method = Some(m.to_ascii_uppercase());
        self
    }

    /// Only requests whose path contains this.
    pub fn path(mut self, p: &str) -> Self {
        self.path_contains = Some(p.to_owned());
        self
    }

    /// With this message.
    pub fn message(mut self, m: &str) -> Self {
        self.message = Some(m.to_owned());
        self
    }

    pub fn matches(&self, method: &str, path: &str) -> bool {
        self.times > 0
            && self.method.as_deref().is_none_or(|m| m == method)
            && self.path_contains.as_deref().is_none_or(|p| path.contains(p))
    }
}

/// Everything the fake holds.
#[derive(Debug, Default)]
pub struct World {
    pub sandboxes: BTreeMap<String, Sandbox>,
    pub snapshots: BTreeMap<String, Snapshot>,
    pub previews: HashMap<String, Preview>,
    pub faults: Vec<Fault>,
    pub quota_exhausted: bool,
    pub rollback_next_pause: bool,
    pub error_next_create: Option<String>,
    pub retry_after_secs: u64,
    pub next_seq: u64,
    pub counters: BTreeMap<String, u64>,
}

impl World {
    pub fn count(&mut self, what: &str) {
        *self.counters.entry(what.to_owned()).or_default() += 1;
    }

    /// Moves every finished transition to its target and forgets
    /// sandboxes destroyed long enough ago.
    pub fn advance(&mut self, linger: Duration) {
        let now = Instant::now();
        for sb in self.sandboxes.values_mut() {
            let Some(t) = sb.transition.clone() else { continue };
            if now < t.until {
                continue;
            }
            sb.transition = None;
            sb.state = t.to.to_owned();
            sb.touch();
            if t.rollback {
                if let Some(pgid) = sb.pgid {
                    procs::signal_group(pgid, nix::sys::signal::Signal::SIGCONT);
                }
                sb.desired = "started".into();
            }
            if t.to == "destroyed" {
                sb.gone_at = Some(now + linger);
            }
        }
        self.sandboxes.retain(|_, sb| sb.gone_at.is_none_or(|g| now < g));
    }

    /// The id of the sandbox with this id or name.
    pub fn resolve(&self, id_or_name: &str) -> Option<String> {
        if self.sandboxes.contains_key(id_or_name) {
            return Some(id_or_name.to_owned());
        }
        self.sandboxes
            .values()
            .find(|s| s.name == id_or_name)
            .map(|s| s.id.clone())
    }

    pub fn snapshot(&self, id_or_name: &str) -> Option<&Snapshot> {
        self.snapshots
            .get(id_or_name)
            .or_else(|| self.snapshots.values().find(|s| s.id == id_or_name))
    }
}

pub fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn reason(status: StatusCode) -> &'static str {
    status.canonical_reason().unwrap_or("Error")
}

/// The main API's error body (NestJS `all-exceptions.filter.ts`).
pub fn api_error(status: u16, path: &str, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = json!({
        "path": path, "timestamp": iso(Utc::now()), "statusCode": status.as_u16(),
        "error": reason(status), "message": message,
    });
    (status, axum::Json(body)).into_response()
}

/// The toolbox's error body.
pub fn toolbox_error(status: u16, path: &str, method: &str, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = json!({
        "message": message, "path": path, "statusCode": status.as_u16(),
        "timestamp": iso(Utc::now()), "method": method, "source": "DAYTONA_DAEMON",
    });
    (status, axum::Json(body)).into_response()
}

/// Daytona's 429, with its per-throttler headers.
pub fn rate_limited(retry_after_secs: u64) -> Response {
    let body = json!({"statusCode": 429, "message": "Rate limit exceeded", "error": "Too Many Requests"});
    let mut resp = (StatusCode::TOO_MANY_REQUESTS, axum::Json(body)).into_response();
    let h = resp.headers_mut();
    let secs = retry_after_secs.to_string();
    for (name, value) in [
        ("retry-after-sandbox-lifecycle", secs.as_str()),
        ("x-ratelimit-limit-sandbox-lifecycle", "10000"),
        ("x-ratelimit-remaining-sandbox-lifecycle", "0"),
        ("x-ratelimit-reset-sandbox-lifecycle", secs.as_str()),
    ] {
        if let Ok(v) = value.parse() {
            h.insert(name, v);
        }
    }
    resp
}
