//! A CI a test scripts, the Actions routes Nanode reads, and webhook
//! deliveries.
//!
//! Sources (GitHub Docs, read 2026-12-03):
//! - "Webhook events and payloads": `workflow_run` (`action` `completed`,
//!   `workflow_run.{id, name, event, head_branch, head_sha, run_attempt,
//!   status, conclusion, html_url, repository, head_repository}`,
//!   `workflow`, `repository`, `installation`, `sender`). `event` is what
//!   started the run (`push`, `pull_request`, `workflow_dispatch`, …) and
//!   `head_repository` the repository the head branch is in: the fork, for
//!   a fork's pull request; `installation` `deleted`; `installation_repositories`
//!   `removed` (`repositories_removed[]`); `pull_request` `closed`
//!   (`number`, `pull_request`, `repository`).
//! - "Webhook events and payloads", delivery headers: `X-GitHub-Hook-ID`,
//!   `X-GitHub-Event`, `X-GitHub-Delivery` (a GUID),
//!   `X-Hub-Signature-256`, `User-Agent: GitHub-Hookshot/…`,
//!   `X-GitHub-Hook-Installation-Target-Type` and `-ID`;
//!   `Content-Type: application/json`.
//! - "Validating webhook deliveries": `X-Hub-Signature-256` is `sha256=`
//!   and the hex HMAC-SHA256 of the body keyed with the secret.
//! - "Handling failed webhook deliveries" / "Redelivering webhooks": a
//!   redelivery carries the same `X-GitHub-Delivery`.
//! - "Best practices for using webhooks": GitHub waits 10 seconds for an
//!   answer.
//! - "REST API endpoints for workflow jobs": "List jobs for a workflow run
//!   attempt" (`{total_count, jobs}`, Actions read) and "Download job logs
//!   for a workflow run" (`302` with `Location` to a URL that expires
//!   after one minute; Actions read).
//!
//! Deviation: GitHub also sends `X-Hub-Signature` (SHA-1) when a secret is
//! set; the fake does not (Nanode ignores it, and the crate has no SHA-1).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hmac::{KeyInit, Mac};
use serde_json::{Value, json};

use super::{FakeError, FakeGitHub, Shared, World, run_git};
use crate::keys::random_hex;

/// How long GitHub waits for a webhook answer.
pub(crate) const DELIVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a log download URL lives.
const LOG_URL_TTL_SECS: i64 = 60;

/// The path of the log download URLs on the REST listener.
pub(crate) const LOG_PATH: &str = "/_fake/job-logs/";

/// One job of a scripted run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiJob {
    /// The job's name.
    pub name: String,
    /// `success`, `failure`, `timed_out`, `cancelled`, `skipped`.
    pub conclusion: String,
    /// The plain-text log; `None` makes the log route answer 404 (logs
    /// expired or deleted).
    pub log: Option<Vec<u8>>,
}

/// What the next run of a branch does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiScript {
    /// The workflow's `name`.
    pub workflow: String,
    /// The run's `conclusion`: `success`, `failure`, `timed_out`,
    /// `startup_failure`, `cancelled`, ….
    pub conclusion: String,
    /// The run's jobs.
    pub jobs: Vec<CiJob>,
}

impl CiScript {
    /// Workflow `CI` passes with one job `build`.
    pub fn passes() -> Self {
        Self {
            workflow: "CI".to_owned(),
            conclusion: "success".to_owned(),
            jobs: vec![CiJob {
                name: "build".to_owned(),
                conclusion: "success".to_owned(),
                log: Some(b"all good\n".to_vec()),
            }],
        }
    }

    /// Workflow `CI` fails: job `job` fails with `log`.
    pub fn fails(job: &str, log: &[u8]) -> Self {
        Self {
            workflow: "CI".to_owned(),
            conclusion: "failure".to_owned(),
            jobs: vec![CiJob {
                name: job.to_owned(),
                conclusion: "failure".to_owned(),
                log: Some(log.to_vec()),
            }],
        }
    }
}

/// What started a run, and from which repository: `workflow_run.event`
/// and `workflow_run.head_repository`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RunOrigin {
    /// A push to the repository's own branch (`push`). Runs a push starts
    /// are these.
    #[default]
    Push,
    /// A pull request from a branch of the repository itself
    /// (`pull_request`).
    PullRequest,
    /// A pull request from a fork owned by `owner` (`pull_request`): the
    /// head repository is the fork, with its own id, whatever the branch is
    /// called and whatever commit it holds.
    ForkPullRequest {
        /// The fork's owner.
        owner: String,
    },
    /// Started by hand (`workflow_dispatch`).
    Dispatch,
}

impl RunOrigin {
    fn event(&self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::PullRequest | Self::ForkPullRequest { .. } => "pull_request",
            Self::Dispatch => "workflow_dispatch",
        }
    }
}

/// A run, as the fake made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunInfo {
    /// `workflow_run.id`.
    pub id: u64,
    /// `workflow_run.run_attempt`.
    pub attempt: u64,
    /// `owner/name`.
    pub repo: String,
    /// `head_branch`.
    pub branch: String,
    /// `head_sha`.
    pub head_sha: String,
    /// `conclusion`.
    pub conclusion: String,
    /// `html_url`.
    pub html_url: String,
    /// Job ids, in order.
    pub job_ids: Vec<u64>,
    /// The deliveries the run's `workflow_run` `completed` made.
    pub deliveries: Vec<String>,
}

/// A webhook delivery, as the fake sent it.
#[derive(Debug, Clone, PartialEq)]
pub struct DeliveryInfo {
    /// `X-GitHub-Delivery`.
    pub guid: String,
    /// `X-GitHub-Event`.
    pub event: String,
    /// The body.
    pub payload: Value,
    /// The status of each attempt, in order (`None`: no answer).
    pub statuses: Vec<Option<u16>>,
    /// Whether it was sent with a wrong signature.
    pub bad_signature: bool,
}

impl DeliveryInfo {
    /// The last attempt's status.
    pub fn status(&self) -> Option<u16> {
        self.statuses.last().copied().flatten()
    }
}

pub(crate) struct Script {
    pub repo_id: u64,
    pub branch: String,
    pub script: CiScript,
}

pub(crate) struct RunJob {
    pub id: u64,
    pub name: String,
    pub conclusion: String,
    pub log: Option<Vec<u8>>,
    pub at: DateTime<Utc>,
}

pub(crate) struct Run {
    pub id: u64,
    pub repo_id: u64,
    pub event: &'static str,
    /// The fork's id and owner, for a fork's pull request.
    pub fork: Option<(u64, String)>,
    pub branch: String,
    pub head_sha: String,
    pub attempt: u64,
    pub workflow: String,
    pub workflow_id: u64,
    pub conclusion: String,
    pub jobs: Vec<RunJob>,
    pub at: DateTime<Utc>,
    pub deliveries: Vec<String>,
}

pub(crate) struct Delivery {
    pub guid: String,
    pub app_id: u64,
    pub event: String,
    pub body: Vec<u8>,
    pub statuses: Vec<Option<u16>>,
    pub bad_signature: bool,
}

impl Delivery {
    fn info(&self) -> DeliveryInfo {
        DeliveryInfo {
            guid: self.guid.clone(),
            event: self.event.clone(),
            payload: serde_json::from_slice(&self.body).unwrap_or(Value::Null),
            statuses: self.statuses.clone(),
            bad_signature: self.bad_signature,
        }
    }
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// A GUID, as GitHub's delivery ids are.
fn guid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn hook_id(app_id: u64) -> u64 {
    // Guess: any stable number; GitHub's hook id of the App's webhook.
    400_000_000 + app_id
}

/// `sha256=` and the hex HMAC-SHA256 of `body` keyed with `secret`.
pub fn signature_256(secret: &str, body: &[u8]) -> String {
    let mut mac =
        hmac::Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// The `sender` of events the fake makes on its own.
fn sender() -> Value {
    // Guess: GitHub names the user who acted; the fake has none to name.
    json!({"login": "fake-github", "id": 1, "type": "User"})
}

fn installation_ref(id: u64) -> Value {
    json!({"id": id, "node_id": format!("MDIzOkludGVncmF0aW9uSW5zdGFsbGF0aW9u{id}")})
}

impl World {
    fn run_json(&self, s: &Shared, run: &Run) -> Value {
        let repo = self.repos.iter().find(|r| r.id == run.repo_id);
        let full = repo
            .map(|r| format!("{}/{}", r.owner, r.name))
            .unwrap_or_default();
        json!({
            "id": run.id,
            "name": run.workflow,
            "node_id": format!("WFR_fake{}", run.id),
            "head_branch": run.branch,
            "head_sha": run.head_sha,
            "path": ".github/workflows/ci.yml",
            "display_title": run.workflow,
            "run_number": run.id,
            "event": run.event,
            "status": "completed",
            "conclusion": run.conclusion,
            "workflow_id": run.workflow_id,
            "url": format!("{}repos/{full}/actions/runs/{}", s.api_url, run.id),
            "html_url": format!("{}{full}/actions/runs/{}", s.git_url, run.id),
            "jobs_url": format!("{}repos/{full}/actions/runs/{}/jobs", s.api_url, run.id),
            "logs_url": format!("{}repos/{full}/actions/runs/{}/logs", s.api_url, run.id),
            "pull_requests": [],
            "created_at": ts(run.at),
            "updated_at": ts(run.at),
            "run_attempt": run.attempt,
            "run_started_at": ts(run.at),
            "head_commit": {"id": run.head_sha},
            "repository": repo.map(|r| super::rest::repo_json(s, self, r)),
            "head_repository": match (&run.fork, repo) {
                (Some((id, owner)), Some(r)) => fork_json(*id, owner, &r.name),
                (None, Some(r)) => super::rest::repo_json(s, self, r),
                _ => Value::Null,
            },
        })
    }

    fn job_json(&self, s: &Shared, run: &Run, job: &RunJob) -> Value {
        let full = self
            .repos
            .iter()
            .find(|r| r.id == run.repo_id)
            .map(|r| format!("{}/{}", r.owner, r.name))
            .unwrap_or_default();
        json!({
            "id": job.id,
            "run_id": run.id,
            "run_attempt": run.attempt,
            "run_url": format!("{}repos/{full}/actions/runs/{}", s.api_url, run.id),
            "node_id": format!("CR_fake{}", job.id),
            "head_sha": run.head_sha,
            "head_branch": run.branch,
            "url": format!("{}repos/{full}/actions/jobs/{}", s.api_url, job.id),
            "html_url": format!("{}{full}/actions/runs/{}/job/{}", s.git_url, run.id, job.id),
            "status": "completed",
            "conclusion": job.conclusion,
            "started_at": ts(job.at),
            "completed_at": ts(job.at),
            "name": job.name,
            "workflow_name": run.workflow,
            "steps": [],
            "labels": ["ubuntu-latest"],
        })
    }

    /// The App webhooks an event on `repo_id` goes to: `(app id, url,
    /// secret, installation id)` for each installation reaching it.
    fn hooks_for_repo(&self, repo_id: u64) -> Vec<(u64, u64)> {
        self.installations
            .iter()
            .filter(|i| self.installation_repos(i).contains(&repo_id))
            .filter(|i| self.apps.iter().any(|a| a.id == i.app_id && a.webhook.is_some()))
            .map(|i| (i.app_id, i.id))
            .collect()
    }

    /// Records a delivery; returns its guid.
    fn new_delivery(&mut self, app_id: u64, event: &str, payload: &Value, bad_signature: bool) -> String {
        let guid = guid();
        self.deliveries.push(Delivery {
            guid: guid.clone(),
            app_id,
            event: event.to_owned(),
            body: payload.to_string().into_bytes(),
            statuses: Vec::new(),
            bad_signature,
        });
        guid
    }
}

/// Sends a recorded delivery (again); records the status.
async fn send(s: &Arc<Shared>, guid: &str) -> Result<DeliveryInfo, FakeError> {
    let (app_id, event, body, bad) = {
        let w = s.world();
        let d = w
            .deliveries
            .iter()
            .find(|d| d.guid == guid)
            .ok_or_else(|| FakeError::NotFound(format!("delivery {guid}")))?;
        (d.app_id, d.event.clone(), d.body.clone(), d.bad_signature)
    };
    let (url, secret) = s
        .world()
        .apps
        .iter()
        .find(|a| a.id == app_id)
        .and_then(|a| a.webhook.clone())
        .ok_or_else(|| FakeError::NotFound(format!("webhook of app {app_id}")))?;
    let signature = if bad {
        signature_256(&format!("not-{secret}"), &body)
    } else {
        signature_256(&secret, &body)
    };
    let status = s
        .hooks
        .post(&url)
        .header("content-type", "application/json")
        .header("user-agent", "GitHub-Hookshot/fake")
        .header("x-github-hook-id", hook_id(app_id).to_string())
        .header("x-github-event", &event)
        .header("x-github-delivery", guid)
        .header("x-github-hook-installation-target-type", "integration")
        .header("x-github-hook-installation-target-id", app_id.to_string())
        .header("x-hub-signature-256", signature)
        .body(body)
        .send()
        .await
        .ok()
        .map(|r| r.status().as_u16());
    let mut w = s.world();
    let d = w
        .deliveries
        .iter_mut()
        .find(|d| d.guid == guid)
        .ok_or_else(|| FakeError::NotFound(format!("delivery {guid}")))?;
    d.statuses.push(status);
    Ok(d.info())
}

/// Sends deliveries in the background, counted so [`FakeGitHub::settle`]
/// can wait for them.
fn spawn_sends(s: &Arc<Shared>, guids: Vec<String>) {
    if guids.is_empty() {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        tracing::warn!("fake github: no runtime to send webhooks on");
        return;
    };
    s.pending.fetch_add(1, Ordering::SeqCst);
    let s = s.clone();
    rt.spawn(async move {
        for g in guids {
            let _ = send(&s, &g).await;
        }
        s.pending.fetch_sub(1, Ordering::SeqCst);
    });
}

/// A fork as `workflow_run.head_repository` names it.
fn fork_json(id: u64, owner: &str, name: &str) -> Value {
    json!({
        "id": id,
        "node_id": format!("R_fake{id}"),
        "name": name,
        "full_name": format!("{owner}/{name}"),
        "private": false,
        "fork": true,
        "owner": {"login": owner, "type": "User"},
    })
}

/// Starts a run of `branch` at `head_sha` with `script`, started as
/// `origin` says; records the `workflow_run` deliveries (not yet sent).
fn start_run(
    s: &Shared,
    w: &mut World,
    repo_id: u64,
    branch: &str,
    head_sha: &str,
    script: CiScript,
    origin: &RunOrigin,
) -> u64 {
    let id = w.next();
    let workflow_id = w.next();
    let fork = match origin {
        RunOrigin::ForkPullRequest { owner } => Some((w.next(), owner.clone())),
        _ => None,
    };
    let now = Utc::now();
    let jobs = script
        .jobs
        .into_iter()
        .map(|j| RunJob {
            id: w.next(),
            name: j.name,
            conclusion: j.conclusion,
            log: j.log,
            at: now,
        })
        .collect();
    let mut run = Run {
        id,
        repo_id,
        event: origin.event(),
        fork,
        branch: branch.to_owned(),
        head_sha: head_sha.to_owned(),
        attempt: 1,
        workflow: script.workflow,
        workflow_id,
        conclusion: script.conclusion,
        jobs,
        at: now,
        deliveries: Vec::new(),
    };
    let run_json = w.run_json(s, &run);
    let repo_json = w
        .repos
        .iter()
        .find(|r| r.id == repo_id)
        .map(|r| super::rest::repo_json(s, w, r))
        .unwrap_or(Value::Null);
    for (app_id, installation_id) in w.hooks_for_repo(repo_id) {
        let payload = json!({
            "action": "completed",
            "workflow_run": run_json,
            "workflow": {"id": workflow_id, "name": run.workflow, "path": ".github/workflows/ci.yml", "state": "active"},
            "repository": repo_json,
            "installation": installation_ref(installation_id),
            "sender": sender(),
        });
        let g = w.new_delivery(app_id, "workflow_run", &payload, false);
        run.deliveries.push(g);
    }
    w.runs.push(run);
    id
}

fn run_info(s: &Shared, w: &World, id: u64) -> Option<RunInfo> {
    let run = w.runs.iter().find(|r| r.id == id)?;
    let repo = w.repos.iter().find(|r| r.id == run.repo_id)?;
    let full = format!("{}/{}", repo.owner, repo.name);
    Some(RunInfo {
        id: run.id,
        attempt: run.attempt,
        html_url: format!("{}{full}/actions/runs/{}", s.git_url, run.id),
        repo: full,
        branch: run.branch.clone(),
        head_sha: run.head_sha.clone(),
        conclusion: run.conclusion.clone(),
        job_ids: run.jobs.iter().map(|j| j.id).collect(),
        deliveries: run.deliveries.clone(),
    })
}

/// Whether a repository has a scripted run waiting.
pub(crate) fn has_scripts(w: &World, repo_id: u64) -> bool {
    w.ci_scripts.iter().any(|x| x.repo_id == repo_id)
}

/// Every branch head of a bare repository.
pub(crate) fn heads(s: &Shared, path: &std::path::Path) -> BTreeMap<String, String> {
    run_git(
        &s.cfg.git_bin,
        path,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2) %(objectname)",
            "refs/heads/",
        ],
        &[],
        None,
    )
    .map(|out| {
        out.lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(b, sha)| (b.to_owned(), sha.to_owned()))
            .collect()
    })
    .unwrap_or_default()
}

/// After a push: each branch it created or moved that has a scripted run
/// waiting runs, and its deliveries are sent. Ends the count taken when
/// the push began.
pub(crate) async fn after_push(s: Arc<Shared>, repo_id: u64, before: BTreeMap<String, String>) {
    let path = s
        .world()
        .repos
        .iter()
        .find(|r| r.id == repo_id)
        .map(|r| r.path.clone());
    if let Some(path) = path {
        let s2 = s.clone();
        let after = tokio::task::spawn_blocking(move || heads(&s2, &path))
            .await
            .unwrap_or_default();
        let mut guids = Vec::new();
        {
            let mut w = s.world();
            for (branch, sha) in &after {
                if before.get(branch) == Some(sha) {
                    continue;
                }
                let Some(pos) = w
                    .ci_scripts
                    .iter()
                    .position(|x| x.repo_id == repo_id && &x.branch == branch)
                else {
                    continue;
                };
                let script = w.ci_scripts.remove(pos).script;
                let id = start_run(&s, &mut w, repo_id, branch, sha, script, &RunOrigin::Push);
                if let Some(r) = w.runs.iter().find(|r| r.id == id) {
                    guids.extend(r.deliveries.iter().cloned());
                }
            }
        }
        for g in guids {
            let _ = send(&s, &g).await;
        }
    }
    s.pending.fetch_sub(1, Ordering::SeqCst);
}

/// Counts a push that may start runs; [`after_push`] ends the count.
pub(crate) fn push_started(s: &Shared) {
    s.pending.fetch_add(1, Ordering::SeqCst);
}

/// "List jobs for a workflow run attempt" (`attempt` `None`: the latest).
pub(crate) fn jobs(
    s: &Shared,
    w: &World,
    repo_id: u64,
    run: &str,
    attempt: Option<&str>,
    q: &BTreeMap<String, String>,
) -> Option<Value> {
    let run_id: u64 = run.parse().ok()?;
    let run = w.runs.iter().find(|r| r.id == run_id && r.repo_id == repo_id)?;
    if let Some(a) = attempt
        && a.parse::<u64>().ok() != Some(run.attempt)
    {
        return None;
    }
    let all: Vec<Value> = run.jobs.iter().map(|j| w.job_json(s, run, j)).collect();
    let total = all.len();
    Some(json!({"total_count": total, "jobs": super::rest::paginate(all, q)}))
}

/// "Download job logs for a workflow run": the job, when it is the
/// repository's and its log is there (else 404).
pub(crate) fn job_with_log(w: &World, repo_id: u64, job: &str) -> Option<u64> {
    let job_id: u64 = job.parse().ok()?;
    w.runs
        .iter()
        .filter(|r| r.repo_id == repo_id)
        .flat_map(|r| r.jobs.iter())
        .any(|j| j.id == job_id && j.log.is_some())
        .then_some(job_id)
}

/// A fresh short-lived download URL for a job's log.
pub(crate) fn new_log_url(s: &Shared, job_id: u64) -> String {
    let key = random_hex(40);
    s.world().log_urls.insert(
        key.clone(),
        (job_id, Utc::now() + chrono::Duration::seconds(LOG_URL_TTL_SECS)),
    );
    // Guess: GitHub's URL is on another host and signed in its query; the
    // fake's is on the REST listener, with the key in the path.
    format!("{}{}{key}", s.api_url, LOG_PATH.trim_start_matches('/'))
}

/// A request to a log download URL: status and body.
pub(crate) fn serve_log(s: &Shared, key: &str, authorized: bool) -> (u16, Vec<u8>) {
    let w = s.world();
    let Some((job_id, expires)) = w.log_urls.get(key).copied() else {
        return (404, b"The specified blob does not exist.\n".to_vec());
    };
    if expires <= Utc::now() {
        // Guess: the storage behind the URL refuses an expired signature
        // with 403.
        return (
            403,
            b"Signature not valid in the specified time frame.\n".to_vec(),
        );
    }
    if authorized {
        // Guess: the storage refuses a request that also carries an
        // `Authorization` header; a client must follow without the token.
        return (400, b"Authorization header not expected.\n".to_vec());
    }
    let log = w
        .runs
        .iter()
        .flat_map(|r| r.jobs.iter())
        .find(|j| j.id == job_id)
        .and_then(|j| Some((j.log.as_deref()?, j.at)));
    match log {
        Some((l, at)) => (200, timestamped(l, at)),
        None => (404, b"The specified blob does not exist.\n".to_vec()),
    }
}

/// A scripted log as GitHub serves a job's log: every line starts with the
/// time it was written, in UTC with seven decimals, and a space
/// (`2026-12-03T17:04:05.1234567Z make test`). Guess: the fake gives every
/// line the job's time, a millisecond apart.
fn timestamped(log: &[u8], at: DateTime<Utc>) -> Vec<u8> {
    let mut out = Vec::with_capacity(log.len() + log.len() / 2);
    let lines = log.strip_suffix(b"\n").unwrap_or(log);
    if log.is_empty() {
        return out;
    }
    for (i, line) in lines.split(|&b| b == b'\n').enumerate() {
        let t = at + chrono::Duration::milliseconds(i64::try_from(i).unwrap_or(0));
        out.extend_from_slice(
            format!(
                "{}.{:07}Z ",
                t.format("%Y-%m-%dT%H:%M:%S"),
                t.timestamp_subsec_nanos() / 100
            )
            .as_bytes(),
        );
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    out
}

/// `pull_request` `closed` deliveries for a pull request just closed.
pub(crate) fn pull_closed(s: &Arc<Shared>, repo_id: u64, number: u64) {
    let guids = {
        let mut w = s.world();
        let Some(repo) = w.repos.iter().find(|r| r.id == repo_id) else {
            return;
        };
        let Some(pull) = w
            .pulls
            .iter()
            .find(|p| p.repo_id == repo_id && p.number == number)
        else {
            return;
        };
        let pr = super::rest::pull_json(s, &w, repo, pull);
        let repo_json = super::rest::repo_json(s, &w, repo);
        let mut guids = Vec::new();
        for (app_id, inst) in w.hooks_for_repo(repo_id) {
            let payload = json!({
                "action": "closed",
                "number": number,
                "pull_request": pr,
                "repository": repo_json,
                "installation": installation_ref(inst),
                "sender": sender(),
            });
            guids.push(w.new_delivery(app_id, "pull_request", &payload, false));
        }
        guids
    };
    spawn_sends(s, guids);
}

impl FakeGitHub {
    /// The next run of `branch` does what `script` says. Runs start when a
    /// push creates or moves the branch, or on [`Self::run_ci`]; scripts
    /// queue, one per run.
    pub fn script_ci(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        script: CiScript,
    ) -> Result<(), FakeError> {
        let mut w = self.shared.world();
        let repo_id = w
            .repo(owner, name)
            .map(|r| r.id)
            .ok_or_else(|| FakeError::NotFound(format!("repository {owner}/{name}")))?;
        w.ci_scripts.push(Script {
            repo_id,
            branch: branch.to_owned(),
            script,
        });
        Ok(())
    }

    /// Runs CI on `branch` now, at its head: the next scripted run, else
    /// one that passes. Waits for its `workflow_run` deliveries.
    pub async fn run_ci(&self, owner: &str, name: &str, branch: &str) -> Result<RunInfo, FakeError> {
        let head = self
            .branch_head(owner, name, branch)
            .ok_or_else(|| FakeError::NotFound(format!("branch {branch}")))?;
        self.run_ci_at(owner, name, branch, &head).await
    }

    /// Runs CI on `branch` as of `head_sha` (a stale commit when the
    /// branch has moved on), as a push to the repository starts it.
    pub async fn run_ci_at(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        head_sha: &str,
    ) -> Result<RunInfo, FakeError> {
        self.run_ci_as(owner, name, branch, head_sha, RunOrigin::Push)
            .await
    }

    /// Runs CI on `branch` at `head_sha` as `origin` starts it: for
    /// example a fork's pull request whose branch has that name and
    /// commit, or a run started by hand. Waits for its `workflow_run`
    /// deliveries.
    pub async fn run_ci_as(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        head_sha: &str,
        origin: RunOrigin,
    ) -> Result<RunInfo, FakeError> {
        let (id, guids) = {
            let mut w = self.shared.world();
            let repo_id = w
                .repo(owner, name)
                .map(|r| r.id)
                .ok_or_else(|| FakeError::NotFound(format!("repository {owner}/{name}")))?;
            let script = match w
                .ci_scripts
                .iter()
                .position(|x| x.repo_id == repo_id && x.branch == branch)
            {
                Some(pos) => w.ci_scripts.remove(pos).script,
                None => CiScript::passes(),
            };
            let id = start_run(&self.shared, &mut w, repo_id, branch, head_sha, script, &origin);
            let guids = w
                .runs
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.deliveries.clone())
                .unwrap_or_default();
            (id, guids)
        };
        for g in &guids {
            send(&self.shared, g).await?;
        }
        let w = self.shared.world();
        run_info(&self.shared, &w, id).ok_or_else(|| FakeError::NotFound(format!("run {id}")))
    }

    /// Every run so far.
    pub fn runs(&self) -> Vec<RunInfo> {
        let w = self.shared.world();
        w.runs
            .iter()
            .filter_map(|r| run_info(&self.shared, &w, r.id))
            .collect()
    }

    /// Sends an event to the App's webhook as GitHub would, signed with
    /// its secret.
    pub async fn send_event(
        &self,
        app_id: u64,
        event: &str,
        payload: &Value,
    ) -> Result<DeliveryInfo, FakeError> {
        let g = self.shared.world().new_delivery(app_id, event, payload, false);
        send(&self.shared, &g).await
    }

    /// Sends an event signed with the wrong secret.
    pub async fn send_badly_signed(
        &self,
        app_id: u64,
        event: &str,
        payload: &Value,
    ) -> Result<DeliveryInfo, FakeError> {
        let g = self.shared.world().new_delivery(app_id, event, payload, true);
        send(&self.shared, &g).await
    }

    /// Sends a delivery again, with the same `X-GitHub-Delivery` and body.
    pub async fn redeliver(&self, guid: &str) -> Result<DeliveryInfo, FakeError> {
        send(&self.shared, guid).await
    }

    /// Every delivery so far, in order.
    pub fn deliveries(&self) -> Vec<DeliveryInfo> {
        self.shared
            .world()
            .deliveries
            .iter()
            .map(Delivery::info)
            .collect()
    }

    /// Waits (up to ten seconds) until deliveries sent in the background
    /// (after a push, a closed pull request) have been answered.
    pub async fn settle(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.shared.pending.load(Ordering::SeqCst) > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Uninstalls the App from an account: the installation and its tokens
    /// are gone, then `installation` `deleted` is sent.
    pub async fn delete_installation(&self, installation_id: u64) -> Result<Vec<DeliveryInfo>, FakeError> {
        let guids = {
            let mut w = self.shared.world();
            let pos = w
                .installations
                .iter()
                .position(|i| i.id == installation_id)
                .ok_or_else(|| FakeError::NotFound(format!("installation {installation_id}")))?;
            let inst_json = super::rest::installation_json(&self.shared, &w, &w.installations[pos]);
            let app_id = w.installations[pos].app_id;
            let repos: Vec<Value> = w
                .installation_repos(&w.installations[pos])
                .iter()
                .filter_map(|id| w.repos.iter().find(|r| r.id == *id))
                .map(short_repo)
                .collect();
            w.installations.remove(pos);
            w.tokens.retain(|_, t| t.installation_id != installation_id);
            let has_hook = w.apps.iter().any(|a| a.id == app_id && a.webhook.is_some());
            if has_hook {
                let payload = json!({
                    "action": "deleted",
                    "installation": inst_json,
                    "repositories": repos,
                    "requester": null,
                    "sender": sender(),
                });
                vec![w.new_delivery(app_id, "installation", &payload, false)]
            } else {
                Vec::new()
            }
        };
        let mut out = Vec::new();
        for g in guids {
            out.push(send(&self.shared, &g).await?);
        }
        Ok(out)
    }

    /// Takes repositories out of an installation, then sends
    /// `installation_repositories` `removed`.
    pub async fn remove_installation_repos(
        &self,
        installation_id: u64,
        names: &[&str],
    ) -> Result<Vec<DeliveryInfo>, FakeError> {
        let guids = {
            let mut w = self.shared.world();
            let pos = w
                .installations
                .iter()
                .position(|i| i.id == installation_id)
                .ok_or_else(|| FakeError::NotFound(format!("installation {installation_id}")))?;
            let account = w.installations[pos].account.clone();
            let app_id = w.installations[pos].app_id;
            let mut removed = Vec::new();
            for n in names {
                let r = w
                    .repo(&account, n)
                    .ok_or_else(|| FakeError::NotFound(format!("repository {account}/{n}")))?;
                removed.push((r.id, short_repo(r)));
            }
            let mut keep = w.installation_repos(&w.installations[pos]);
            keep.retain(|id| !removed.iter().any(|(r, _)| r == id));
            w.installations[pos].repos = Some(keep);
            let inst_json = super::rest::installation_json(&self.shared, &w, &w.installations[pos]);
            let has_hook = w.apps.iter().any(|a| a.id == app_id && a.webhook.is_some());
            if has_hook {
                let payload = json!({
                    "action": "removed",
                    "installation": inst_json,
                    "repository_selection": "selected",
                    "repositories_added": [],
                    "repositories_removed": removed.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
                    "requester": null,
                    "sender": sender(),
                });
                vec![w.new_delivery(app_id, "installation_repositories", &payload, false)]
            } else {
                Vec::new()
            }
        };
        let mut out = Vec::new();
        for g in guids {
            out.push(send(&self.shared, &g).await?);
        }
        Ok(out)
    }
}

/// A repository as installation events list it.
fn short_repo(r: &super::Repo) -> Value {
    json!({
        "id": r.id,
        "node_id": format!("R_fake{}", r.id),
        "name": r.name,
        "full_name": format!("{}/{}", r.owner, r.name),
        "private": true,
    })
}
