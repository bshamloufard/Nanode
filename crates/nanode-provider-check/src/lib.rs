//! The provider check: the thirteen steps of "The provider check" in
//! `docs/contracts/sandbox-provider.md`, against any
//! [`SandboxProvider`] with its [`ProviderCheckHooks`]
//! (`docs/specs/p0-local-and-check.md`).
//!
//! The check serves its own control plane ([`control_plane`]) on a listener
//! it is given; the daemon in the machine dials the separate
//! `advertise_url`, which for a real vendor must be a public URL that
//! reaches that listener. Every step ends `Pass`, `Partial` (passed, with
//! points it could not check), `Fail` or `Skip`; later steps still run after
//! a failure where they can, and the machine is always destroyed at the end.
//!
//! The end-to-end test against the local provider with the real `nanoded`
//! is in `crates/nanode-daemon/tests/provider_check_local.rs`, where cargo
//! can name the daemon binary.

pub mod control_plane;

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use nanode_sandbox::{
    BootFile, ExecOutput, ExecSpec, Isolation, LABEL_KEY, PauseKind, ProviderCheckHooks, ProviderError,
    ResumeOutcome, SandboxProvider, SandboxRef, SandboxSpec, SandboxState, sandbox_key, standard_labels,
};
use tokio::net::TcpListener;
use tokio::time::Instant;
use url::Url;
use uuid::Uuid;

use crate::control_plane::{ControlPlane, Hello};

/// A startup probe that the configured image yields the isolation the
/// provider reports (the Daytona adapter's `verify()`).
pub type VerifyFn = Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// What is checked.
#[derive(Clone)]
pub struct CheckTarget {
    /// The provider.
    pub provider: Arc<dyn SandboxProvider>,
    /// Its vendor-specific probes.
    pub hooks: Arc<dyn ProviderCheckHooks>,
    /// Whether `revoke_port` really cuts a URL off. Nothing in
    /// `Capabilities` says so, so the caller does.
    pub can_revoke_ports: bool,
    /// Run in step 1 when the provider claims `Vm` isolation.
    pub verify_isolation: Option<VerifyFn>,
}

/// A command that serves HTTP on a port inside the machine (the real image
/// starts noVNC). Run with `sh -c` in the background.
#[derive(Debug, Clone)]
pub struct Desktop {
    /// Shell command that keeps serving until killed.
    pub command: String,
    /// The port it serves on.
    pub port: u16,
}

/// Settings of one run.
#[derive(Debug, Clone)]
pub struct CheckConfig {
    /// The URL the daemon dials (its boot file's `control_url`).
    pub advertise_url: Url,
    /// `SandboxSpec.image`.
    pub image: String,
    /// `SandboxSpec.size`; `None`: the provider's first size class.
    pub size: Option<String>,
    /// `SandboxSpec.region`.
    pub region: Option<String>,
    /// Value of the `nanode-env` label.
    pub env_label: String,
    /// The agent's user, for step 4; `None` checks the default user only.
    pub agent_user: Option<String>,
    /// Step 10's desktop; `None` skips the step.
    pub desktop: Option<Desktop>,
    /// How long to wait for a daemon's `hello`, or for a URL to answer.
    pub hello_timeout: Duration,
    /// How long step 5 watches for a second daemon after the second
    /// `start_daemon`. Proving that something does not happen needs a
    /// window.
    pub settle: Duration,
    /// Deadline of each provider call.
    pub call_timeout: Duration,
    /// The vendor is a simulation running on this computer (the fake
    /// Daytona). It cannot switch users or give a machine its own kernel, so
    /// step 4 reports those two points as not checked instead of failing.
    pub simulated: bool,
}

impl CheckConfig {
    /// Defaults for everything but the URL the daemon dials.
    pub fn new(advertise_url: Url) -> Self {
        Self {
            advertise_url,
            image: "default".to_owned(),
            size: None,
            region: None,
            env_label: "check".to_owned(),
            agent_user: None,
            desktop: None,
            hello_timeout: Duration::from_secs(120),
            settle: Duration::from_secs(3),
            call_timeout: Duration::from_secs(600),
            simulated: false,
        }
    }
}

/// How a step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It did what the contract says.
    Pass,
    /// Everything it could check passed, but these points were not checked
    /// (printed `PART`). Still a pass: [`CheckReport::passed`] holds, and
    /// [`CheckReport::fully_checked`] does not.
    Partial(Vec<String>),
    /// It did not; the reason.
    Fail(String),
    /// It could not be checked; the reason.
    Skip(String),
}

/// One step's result.
#[derive(Debug, Clone)]
pub struct StepReport {
    /// 1 to 13.
    pub number: u8,
    /// What the step checks.
    pub title: &'static str,
    /// How it ended.
    pub outcome: Outcome,
    /// What it observed along the way.
    pub notes: Vec<String>,
    /// How long it took.
    pub elapsed: Duration,
}

/// A `hello` the check saw, as far as the steps care.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenHello {
    /// The daemon process's `boot_id`.
    pub boot_id: String,
    /// `fresh`, `resumed` or `restarted`.
    pub start: String,
}

/// The times step 13 prints.
#[derive(Debug, Clone, Default)]
pub struct Timings {
    /// From the first `create` call to the daemon's first `hello`.
    pub create_to_hello: Option<Duration>,
    /// The `pause` call.
    pub pause: Option<Duration>,
    /// From `resume` of the paused machine to the daemon's `hello`.
    pub resume_to_hello: Option<Duration>,
    /// From `resume` of the stopped machine to the new daemon's `hello`.
    pub restart_to_hello: Option<Duration>,
}

/// What a run found.
#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    /// Every step, in order.
    pub steps: Vec<StepReport>,
    /// Step 13's times.
    pub timings: Timings,
    /// The first daemon's `hello` (step 5).
    pub first_hello: Option<SeenHello>,
    /// The `hello` after resuming the paused machine (step 8).
    pub resumed_hello: Option<SeenHello>,
    /// The `hello` after resuming the stopped machine (step 9).
    pub restarted_hello: Option<SeenHello>,
}

impl CheckReport {
    /// True when no step failed. Steps that passed only in part count.
    pub fn passed(&self) -> bool {
        !self.steps.iter().any(|s| matches!(s.outcome, Outcome::Fail(_)))
    }

    /// True when every step passed in full: none failed, none was skipped,
    /// and none left a point unchecked.
    pub fn fully_checked(&self) -> bool {
        !self.steps.is_empty() && self.steps.iter().all(|s| s.outcome == Outcome::Pass)
    }

    /// Every point not checked, as `step N: what`: those of `Partial`
    /// steps and every skipped step.
    pub fn not_checked(&self) -> Vec<String> {
        let mut points = Vec::new();
        for step in &self.steps {
            match &step.outcome {
                Outcome::Partial(list) => {
                    points.extend(list.iter().map(|p| format!("step {}: {p}", step.number)));
                }
                Outcome::Skip(reason) => points.push(format!("step {} skipped: {reason}", step.number)),
                Outcome::Pass | Outcome::Fail(_) => {}
            }
        }
        points
    }

    /// The last line of a run: `PASS`, `PASS with N points not checked`
    /// followed by them, or `FAIL`.
    pub fn verdict(&self) -> String {
        if !self.passed() {
            return "FAIL".to_owned();
        }
        let points = self.not_checked();
        if points.is_empty() {
            return "PASS".to_owned();
        }
        let mut line = format!(
            "PASS with {} point{} not checked:",
            points.len(),
            if points.len() == 1 { "" } else { "s" }
        );
        for point in points {
            line.push_str("\n  ");
            line.push_str(&point);
        }
        line
    }

    /// The report of step `number`.
    pub fn step(&self, number: u8) -> Option<&StepReport> {
        self.steps.iter().find(|s| s.number == number)
    }
}

impl fmt::Display for StepReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let partial;
        let (word, reason) = match &self.outcome {
            Outcome::Pass => ("PASS", None),
            Outcome::Partial(points) => {
                partial = format!("not checked: {}", points.join("; "));
                ("PART", Some(&partial))
            }
            Outcome::Fail(r) => ("FAIL", Some(r)),
            Outcome::Skip(r) => ("SKIP", Some(r)),
        };
        write!(
            f,
            "{word} {:>2} {} ({})",
            self.number,
            self.title,
            secs(self.elapsed)
        )?;
        if let Some(reason) = reason {
            write!(f, ": {reason}")?;
        }
        for note in &self.notes {
            write!(f, "\n        {note}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Timings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let t = |d: Option<Duration>| d.map_or_else(|| "not measured".to_owned(), secs);
        write!(
            f,
            "create to hello {}; pause {}; resume to hello {}; resume after stop to hello {}",
            t(self.create_to_hello),
            t(self.pause),
            t(self.resume_to_hello),
            t(self.restart_to_hello)
        )
    }
}

impl fmt::Display for CheckReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for step in &self.steps {
            writeln!(f, "{step}")?;
        }
        write!(f, "timings: {}", self.timings)
    }
}

fn secs(d: Duration) -> String {
    format!("{:.2}s", d.as_secs_f64())
}

/// Runs the check. `on_step` sees each step as it ends (the binary prints
/// it). The machine is destroyed at the end whatever happened, panics in a
/// step included.
pub async fn run_check(
    target: CheckTarget,
    config: CheckConfig,
    listener: TcpListener,
    on_step: impl Fn(&StepReport) + Send + Sync + 'static,
) -> CheckReport {
    let thread_id = Uuid::new_v4();
    let cp = match ControlPlane::serve(listener, thread_id) {
        Ok(cp) => Arc::new(cp),
        Err(e) => {
            let step = StepReport {
                number: 1,
                title: "serve the check's control plane",
                outcome: Outcome::Fail(format!("cannot serve: {e}")),
                notes: Vec::new(),
                elapsed: Duration::ZERO,
            };
            on_step(&step);
            return CheckReport {
                steps: vec![step],
                ..CheckReport::default()
            };
        }
    };
    let shared = Arc::new(Mutex::new(CheckReport::default()));
    let machine: Arc<Mutex<Option<SandboxRef>>> = Arc::new(Mutex::new(None));
    let run = Run {
        target: target.clone(),
        config: config.clone(),
        cp,
        thread_id,
        key: sandbox_key(thread_id, 1),
        report: shared.clone(),
        machine: machine.clone(),
        on_step: Arc::new(on_step),
        bg_pid: None,
    };
    let on_step = run.on_step.clone();
    if let Err(e) = tokio::spawn(run.all()).await {
        let step = StepReport {
            number: 0,
            title: "the check itself",
            outcome: Outcome::Fail(format!("the check stopped early: {e}")),
            notes: Vec::new(),
            elapsed: Duration::ZERO,
        };
        on_step(&step);
        lock(&shared).steps.push(step);
    }
    let leftover = lock(&machine).take();
    if let Some(sandbox) = leftover {
        tracing::info!(sandbox = %sandbox.id, "destroying the machine the check left behind");
        if let Err(e) = target.provider.destroy(&sandbox).await {
            tracing::error!(sandbox = %sandbox.id, error = %e, "could not destroy the machine");
        }
    }
    lock(&shared).clone()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One run's working state.
struct Run {
    target: CheckTarget,
    config: CheckConfig,
    cp: Arc<ControlPlane>,
    thread_id: Uuid,
    key: String,
    report: Arc<Mutex<CheckReport>>,
    /// The machine while it exists; cleared by a successful destroy.
    machine: Arc<Mutex<Option<SandboxRef>>>,
    on_step: Arc<dyn Fn(&StepReport) + Send + Sync>,
    /// The background process of step 6.
    bg_pid: Option<u32>,
}

/// What a step function returns: its outcome, what it noted, and what it
/// could not check.
struct Step {
    outcome: Outcome,
    notes: Vec<String>,
    not_checked: Vec<String>,
}

impl Step {
    fn new() -> Self {
        Self {
            outcome: Outcome::Pass,
            notes: Vec::new(),
            not_checked: Vec::new(),
        }
    }

    fn note(&mut self, note: impl Into<String>) {
        self.notes.push(note.into());
    }

    /// Records a point this step could not check. A step that otherwise
    /// passes ends `Partial`.
    fn not_checked(&mut self, point: impl Into<String>) {
        self.not_checked.push(point.into());
    }

    /// The outcome with the unchecked points folded in.
    fn finish(self) -> (Outcome, Vec<String>) {
        let outcome = match self.outcome {
            Outcome::Pass if !self.not_checked.is_empty() => Outcome::Partial(self.not_checked),
            Outcome::Fail(reason) if !self.not_checked.is_empty() => {
                let mut notes = self.notes;
                notes.extend(self.not_checked.into_iter().map(|p| format!("not checked: {p}")));
                return (Outcome::Fail(reason), notes);
            }
            other => other,
        };
        (outcome, self.notes)
    }

    /// Records a failure; the first one is the step's reason, later ones
    /// become notes.
    fn fail(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        match self.outcome {
            Outcome::Fail(_) => self.notes.push(format!("also: {reason}")),
            _ => self.outcome = Outcome::Fail(reason),
        }
    }

    fn skip(reason: impl Into<String>) -> Self {
        Self {
            outcome: Outcome::Skip(reason.into()),
            notes: Vec::new(),
            not_checked: Vec::new(),
        }
    }
}

const NO_MACHINE: &str = "no machine: step 2 failed";
const MARKER: &str = "nanode-check";

impl Run {
    async fn all(mut self) {
        let create_started = Instant::now();
        self.step(1, "capabilities", |r| Box::pin(r.capabilities())).await;
        self.step(2, "two concurrent creates make one running machine", |r| {
            Box::pin(r.create())
        })
        .await;
        self.step(3, "vendor timers read back as off", |r| Box::pin(r.timers()))
            .await;
        self.step(4, "exec as the default and the agent's user", |r| {
            Box::pin(r.exec_users())
        })
        .await;
        self.step(5, "the daemon dials out and says hello; one daemon only", |r| {
            Box::pin(r.daemon(create_started))
        })
        .await;
        self.step(6, "write a file and start a background process", |r| {
            Box::pin(r.workload())
        })
        .await;
        self.step(7, "pause; exec fails and the machine stays paused", |r| {
            Box::pin(r.pause())
        })
        .await;
        self.step(8, "resume keeps memory; the same daemon reconnects", |r| {
            Box::pin(r.resume_memory())
        })
        .await;
        self.step(
            9,
            "stop through the vendor, then resume restarts the daemon",
            |r| Box::pin(r.resume_stopped()),
        )
        .await;
        self.step(10, "desktop port exposed and revoked", |r| Box::pin(r.desktop()))
            .await;
        self.step(11, "list by label finds the machine", |r| Box::pin(r.list()))
            .await;
        self.step(12, "destroy; the machine is gone everywhere", |r| {
            Box::pin(r.destroy())
        })
        .await;
        self.step(13, "times measured", |r| Box::pin(r.timings())).await;
    }

    async fn step<F>(&mut self, number: u8, title: &'static str, body: F)
    where
        F: for<'a> FnOnce(&'a mut Run) -> BoxFuture<'a, Step>,
    {
        let started = Instant::now();
        let (outcome, notes) = body(self).await.finish();
        let report = StepReport {
            number,
            title,
            outcome,
            notes,
            elapsed: started.elapsed(),
        };
        (self.on_step)(&report);
        lock(&self.report).steps.push(report);
    }

    fn machine(&self) -> Option<SandboxRef> {
        lock(&self.machine).clone()
    }

    fn provider(&self) -> &dyn SandboxProvider {
        self.target.provider.as_ref()
    }

    /// Runs a provider call under the call deadline.
    async fn call<T>(&self, fut: impl Future<Output = Result<T, ProviderError>>) -> Result<T, ProviderError> {
        match tokio::time::timeout(self.config.call_timeout, fut).await {
            Ok(result) => result,
            Err(_) => Err(ProviderError::fatal(format!(
                "no answer within {}",
                secs(self.config.call_timeout)
            ))),
        }
    }

    /// A boot file with a boot token the check's control plane minted, so
    /// that a `hello` presenting it can be recognised.
    fn boot(&self) -> BootFile {
        BootFile {
            control_url: self.config.advertise_url.clone(),
            boot_token: self.cp.mint_boot_token(),
            thread_id: self.thread_id,
        }
    }

    async fn exec(
        &self,
        sandbox: &SandboxRef,
        argv: &[&str],
        user: Option<&str>,
    ) -> Result<ExecOutput, ProviderError> {
        let spec = ExecSpec {
            argv: argv.iter().map(|s| (*s).to_owned()).collect(),
            user: user.map(str::to_owned),
            timeout: Duration::from_secs(60),
        };
        self.call(self.provider().exec(sandbox, &spec)).await
    }

    /// Runs a shell command and returns its trimmed output when it exits 0.
    async fn sh(&self, sandbox: &SandboxRef, script: &str) -> Result<String, String> {
        match self.exec(sandbox, &["sh", "-c", script], None).await {
            Ok(out) if out.exit_code == 0 => Ok(String::from_utf8_lossy(&out.output).trim().to_owned()),
            Ok(out) => Err(format!(
                "exit code {}: {}",
                out.exit_code,
                String::from_utf8_lossy(&out.output).trim()
            )),
            Err(e) => Err(e.to_string()),
        }
    }

    async fn get_state(&self, sandbox: &SandboxRef) -> Result<SandboxState, ProviderError> {
        self.call(self.provider().get(sandbox))
            .await
            .map(|info| info.state)
    }

    /// Waits for the `index`-th hello.
    async fn hello(&self, index: usize) -> Option<Hello> {
        self.cp.wait_for_hello(index, self.config.hello_timeout).await
    }

    async fn capabilities(&mut self) -> Step {
        let mut step = Step::new();
        let caps = self.provider().capabilities().clone();
        step.note(format!(
            "isolation {:?}, pause {:?}, live view {:?}, blocks metadata {}, sizes [{}], regions [{}], max run {:?}",
            caps.isolation,
            caps.pause,
            caps.live_view_kind,
            caps.blocks_metadata,
            caps.sizes.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", "),
            caps.regions.join(", "),
            caps.max_run,
        ));
        match &self.config.size {
            Some(size) if !caps.sizes.iter().any(|s| &s.name == size) => {
                step.fail(format!("size {size:?} is not one of the provider's sizes"));
            }
            Some(_) => {}
            None => match caps.sizes.first() {
                Some(first) => self.config.size = Some(first.name.clone()),
                None => step.fail("the provider offers no size class"),
            },
        }
        if let Some(region) = &self.config.region
            && !caps.regions.contains(region)
        {
            step.fail(format!("region {region:?} is not one of the provider's regions"));
        }
        // A VM's claim is also checked in step 4 (its own kernel); a
        // container claims no more than the class of its image, which the
        // adapter's probe checks all the same.
        let claim = match caps.isolation {
            Isolation::Vm => Some(("VM", "; step 4's kernel comparison is the only check")),
            Isolation::Container => Some(("container", "")),
            Isolation::Process => None,
        };
        if let Some((what, otherwise)) = claim {
            match &self.target.verify_isolation {
                Some(verify) => match verify().await {
                    Ok(()) => step.note(format!(
                        "the configured image yields {what} isolation (adapter's verify)"
                    )),
                    Err(e) => step.fail(format!(
                        "the configured image does not yield {what} isolation: {e}"
                    )),
                },
                None => step.not_checked(format!(
                    "the configured image yields {what} isolation (no isolation probe given{otherwise})"
                )),
            }
        }
        step
    }

    async fn create(&mut self) -> Step {
        let mut step = Step::new();
        let spec = SandboxSpec {
            key: self.key.clone(),
            image: self.config.image.clone(),
            size: self.config.size.clone().unwrap_or_default(),
            region: self.config.region.clone(),
            labels: standard_labels(self.thread_id, 1, &self.key, &self.config.env_label),
        };
        let provider = self.provider();
        let (a, b) = tokio::join!(
            self.call(provider.create(&spec)),
            self.call(provider.create(&spec))
        );
        let made = match (a, b) {
            (Ok(a), Ok(b)) => {
                if a != b {
                    step.fail(format!(
                        "the two creates returned different machines ({} and {})",
                        a.id, b.id
                    ));
                }
                Some(a)
            }
            (Ok(r), Err(e)) | (Err(e), Ok(r)) => {
                step.fail(format!("one of the two creates failed: {e}"));
                Some(r)
            }
            (Err(e), Err(_)) => {
                step.fail(format!("create failed: {e}"));
                None
            }
        };
        let Some(sandbox) = made else { return step };
        step.note(format!("machine {}", sandbox.id));
        *lock(&self.machine) = Some(sandbox.clone());

        let by_key = BTreeMap::from([(LABEL_KEY.to_owned(), self.key.clone())]);
        match self.call(self.provider().list(&by_key)).await {
            Ok(found) if found.len() == 1 => {}
            Ok(found) => step.fail(format!("{} machines carry the key, not one", found.len())),
            Err(e) => step.fail(format!("list failed: {e}")),
        }
        match self.get_state(&sandbox).await {
            Ok(SandboxState::Running) => {}
            Ok(state) => step.fail(format!("get reports {state:?}, not Running")),
            Err(e) => step.fail(format!("get failed: {e}")),
        }
        step
    }

    async fn timers(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let mut step = Step::new();
        match self.call(self.target.hooks.timers_off(&sandbox)).await {
            Ok(true) => {}
            Ok(false) => step.fail("a vendor timer is still on"),
            Err(ProviderError::Unsupported) => return Step::skip("the adapter cannot read its timers back"),
            Err(e) => step.fail(format!("reading the timers failed: {e}")),
        }
        step
    }

    async fn exec_users(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let mut step = Step::new();
        let isolation = self.provider().capabilities().isolation;
        match self.exec(&sandbox, &["id", "-un"], None).await {
            Ok(out) if out.exit_code == 0 => {
                step.note(format!(
                    "default user: {}",
                    String::from_utf8_lossy(&out.output).trim()
                ));
            }
            Ok(out) => step.fail(format!("`id -un` exited {}", out.exit_code)),
            Err(e) => step.fail(format!("exec failed: {e}")),
        }
        match self.config.agent_user.clone() {
            None => step.not_checked("exec as the agent's user (no agent user configured)"),
            Some(agent) => match self.exec(&sandbox, &["id", "-un"], Some(&agent)).await {
                Ok(out) if out.exit_code == 0 => {
                    let who = String::from_utf8_lossy(&out.output).trim().to_owned();
                    if isolation == Isolation::Process {
                        step.note(format!("as {agent}: {who}"));
                        step.not_checked(format!(
                            "exec as {agent} runs as {agent} (process isolation ignores the user)"
                        ));
                    } else if who != agent && self.config.simulated {
                        step.note(format!("as {agent}: {who}"));
                        step.not_checked(format!(
                            "exec as {agent} runs as {agent} (a simulated vendor cannot switch users)"
                        ));
                    } else if who != agent {
                        step.fail(format!("exec as {agent} ran as {who}"));
                    } else {
                        step.note(format!("agent user: {who}"));
                    }
                }
                Ok(out) => step.fail(format!("`id -un` as {agent} exited {}", out.exit_code)),
                Err(e) => step.fail(format!("exec as {agent} failed: {e}")),
            },
        }
        if isolation == Isolation::Vm {
            let inside = self.sh(&sandbox, "cat /proc/sys/kernel/random/boot_id").await;
            let here = tokio::fs::read_to_string("/proc/sys/kernel/random/boot_id").await;
            match (inside, here) {
                (Ok(inside), Ok(here)) if inside == here.trim() && self.config.simulated => {
                    step.not_checked(
                        "the machine has its own kernel (a simulated vendor runs on this computer's)",
                    );
                }
                (Ok(inside), Ok(here)) if inside == here.trim() => {
                    step.fail("the machine shares this computer's kernel, yet claims Vm isolation");
                }
                (Ok(_), Ok(_)) => step.note("the machine's kernel is its own (boot ids differ)"),
                (Err(e), _) => step.fail(format!("reading the machine's kernel boot id failed: {e}")),
                (_, Err(_)) => {
                    step.not_checked(
                        "the machine has its own kernel (this computer has no boot id to compare with)",
                    );
                }
            }
        } else {
            step.note(format!(
                "isolation is {isolation:?}: no claim of an own kernel to check"
            ));
        }
        step
    }

    async fn daemon(&mut self, create_started: Instant) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let mut step = Step::new();
        let seen = self.cp.hellos().len();
        let boot = self.boot();
        if let Err(e) = self.call(self.provider().start_daemon(&sandbox, &boot)).await {
            step.fail(format!("start_daemon failed: {e}"));
            return step;
        }
        let Some(hello) = self.hello(seen).await else {
            step.fail(format!(
                "no hello within {}: the daemon did not reach the advertised URL (vendor egress limits show here)",
                secs(self.config.hello_timeout)
            ));
            return step;
        };
        let elapsed = hello.at.saturating_duration_since(create_started);
        lock(&self.report).timings.create_to_hello = Some(elapsed);
        lock(&self.report).first_hello = Some(seen_hello(&hello));
        step.note(format!("hello: boot_id {}, start {}", hello.boot_id, hello.start));
        if hello.start != "fresh" {
            step.fail(format!("the first hello says start {:?}, not fresh", hello.start));
        }
        // Tokens are compared, never printed.
        if hello.minted_boot_token && hello.bearer == boot.boot_token {
            step.note("the first connection presented the boot token from the boot file");
        } else {
            step.fail("the first connection did not present the boot token from the boot file");
        }
        if !self
            .cp
            .wait_for_status(hello.conn, self.config.hello_timeout)
            .await
        {
            step.fail("no status after welcome (the session-token save is never confirmed)");
        }

        let seen = self.cp.hellos().len();
        if let Err(e) = self
            .call(self.provider().start_daemon(&sandbox, &self.boot()))
            .await
        {
            step.fail(format!("the second start_daemon failed: {e}"));
            return step;
        }
        if let Some(other) = self.cp.wait_for_hello(seen, self.config.settle).await {
            if other.boot_id != hello.boot_id {
                step.fail(format!("a second daemon said hello (boot_id {})", other.boot_id));
            } else {
                step.note("the daemon reconnected after the second start_daemon");
            }
        } else {
            step.note(format!(
                "no second daemon said hello within {} of the second start_daemon",
                secs(self.config.settle)
            ));
        }

        // A reconnect presents the session token of the last welcome, not
        // a boot token.
        let seen = self.cp.hellos().len();
        self.cp.close_all(1001);
        match self.hello(seen).await {
            None => step.fail(format!(
                "the daemon did not reconnect within {} after its connection was closed",
                secs(self.config.hello_timeout)
            )),
            Some(again) => {
                if again.boot_id != hello.boot_id {
                    step.fail(format!(
                        "a different daemon reconnected (boot_id {})",
                        again.boot_id
                    ));
                }
                match again.previous_session_token.as_deref() {
                    Some(token) if token == again.bearer => {
                        step.note("the reconnect presented the session token from the last welcome");
                    }
                    _ if again.minted_boot_token => {
                        step.fail("the reconnect presented a boot token, not the session token from the last welcome");
                    }
                    _ => step.fail("the reconnect did not present the session token from the last welcome"),
                }
            }
        }
        step
    }

    async fn workload(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let mut step = Step::new();
        if let Err(e) = self.sh(&sandbox, &format!("echo {MARKER} > {MARKER}.txt")).await {
            step.fail(format!("writing a file failed: {e}"));
        }
        // Output goes nowhere, so the exec returns while the loop runs on.
        let start_bg = format!(
            "nohup sh -c 'while :; do date >> {MARKER}-bg.log; sleep 1; done' >/dev/null 2>&1 & echo $!"
        );
        match self.sh(&sandbox, &start_bg).await {
            Ok(pid) => match pid.parse::<u32>() {
                Ok(pid) => {
                    self.bg_pid = Some(pid);
                    match self.sh(&sandbox, &format!("kill -0 {pid}")).await {
                        Ok(_) => step.note(format!("background process {pid} running")),
                        Err(e) => step.fail(format!("the background process is not running: {e}")),
                    }
                }
                Err(_) => step.fail(format!(
                    "starting a background process printed {pid:?}, not a pid"
                )),
            },
            Err(e) => step.fail(format!("starting a background process failed: {e}")),
        }
        step
    }

    async fn pause(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let Some(kind) = self.provider().capabilities().pause else {
            return Step::skip("the provider cannot pause");
        };
        let mut step = Step::new();
        let started = Instant::now();
        match self.call(self.provider().pause(&sandbox)).await {
            Ok(got) => {
                let took = started.elapsed();
                lock(&self.report).timings.pause = Some(took);
                step.note(format!("pause took {}, kind {got:?}", secs(took)));
                if got != kind {
                    step.fail(format!("pause reported {got:?}; capabilities say {kind:?}"));
                }
            }
            Err(e) => {
                step.fail(format!("pause failed: {e}"));
                return step;
            }
        }
        // A memory pause leaves the machine `Paused`. A disk pause (a
        // provider that stops the machine, such as a Daytona container)
        // loses its memory, which the contract calls `Stopped`; `Paused`
        // is accepted too, since that state does not say whether memory
        // was kept.
        let paused = |state: &SandboxState| match kind {
            PauseKind::Memory => *state == SandboxState::Paused,
            PauseKind::Disk => matches!(state, SandboxState::Paused | SandboxState::Stopped),
        };
        let want = match kind {
            PauseKind::Memory => "Paused",
            PauseKind::Disk => "Stopped or Paused",
        };
        match self.get_state(&sandbox).await {
            Ok(state) if paused(&state) => step.note(format!("get reports {state:?}")),
            Ok(state) => step.fail(format!("get reports {state:?} after pause, not {want}")),
            Err(e) => step.fail(format!("get failed: {e}")),
        }
        match self.exec(&sandbox, &["true"], None).await {
            Ok(_) => step.fail("exec ran on a paused machine"),
            Err(ProviderError::Fatal { .. }) => step.note("exec on the paused machine failed with Fatal"),
            Err(e) => step.fail(format!("exec on the paused machine failed with {e:?}, not Fatal")),
        }
        match self.get_state(&sandbox).await {
            Ok(state) if paused(&state) => {}
            Ok(state) => step.fail(format!(
                "after the refused exec, get reports {state:?}, not {want}"
            )),
            Err(e) => step.fail(format!("get failed: {e}")),
        }
        // A real pause cuts the daemon's connection; a frozen local process
        // keeps its socket open. Dropping it from this side makes step 8
        // see the daemon reconnect on every provider alike.
        self.cp.close_all(1001);
        step.note("the check's control plane dropped the daemon's connection while paused");
        step
    }

    async fn resume_memory(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let Some(kind) = self.provider().capabilities().pause else {
            return Step::skip("the provider cannot pause");
        };
        let mut step = Step::new();
        let seen = self.cp.hellos().len();
        let started = Instant::now();
        match self.call(self.provider().resume(&sandbox, &self.boot())).await {
            Ok(outcome) => {
                step.note(format!(
                    "resume took {}, outcome {outcome:?}",
                    secs(started.elapsed())
                ));
                let expected = match kind {
                    PauseKind::Memory => ResumeOutcome::Memory,
                    PauseKind::Disk => ResumeOutcome::Restarted,
                };
                if outcome != expected {
                    step.fail(format!(
                        "resume reported {outcome:?}; pause kind {kind:?} means {expected:?}"
                    ));
                }
            }
            Err(e) => {
                step.fail(format!("resume failed: {e}"));
                return step;
            }
        }
        match self.sh(&sandbox, &format!("cat {MARKER}.txt")).await {
            Ok(text) if text == MARKER => {}
            Ok(text) => step.fail(format!("the file holds {text:?}")),
            Err(e) => step.fail(format!("the file is not there: {e}")),
        }
        if kind == PauseKind::Memory {
            match self.bg_pid {
                Some(pid) => match self.sh(&sandbox, &format!("kill -0 {pid}")).await {
                    Ok(_) => step.note(format!("background process {pid} still running")),
                    Err(e) => step.fail(format!("the background process did not survive: {e}")),
                },
                None => step.fail("no background process from step 6 to look for"),
            }
        }
        let Some(hello) = self.hello(seen).await else {
            step.fail(format!(
                "the daemon did not reconnect within {}",
                secs(self.config.hello_timeout)
            ));
            return step;
        };
        let took = hello.at.saturating_duration_since(started);
        lock(&self.report).timings.resume_to_hello = Some(took);
        lock(&self.report).resumed_hello = Some(seen_hello(&hello));
        step.note(format!(
            "hello {} after resume: boot_id {}, start {}",
            secs(took),
            hello.boot_id,
            hello.start
        ));
        let first = lock(&self.report).first_hello.clone();
        if kind == PauseKind::Memory {
            match first {
                Some(first) if first.boot_id == hello.boot_id => {
                    step.note("the same daemon process reconnected (same boot_id)");
                }
                Some(_) => step.fail("a different daemon process said hello (new boot_id)"),
                None => step.fail("no first hello from step 5 to compare with"),
            }
            if hello.start != "resumed" {
                step.fail(format!("start is {:?}, not resumed", hello.start));
            }
        }
        step
    }

    async fn resume_stopped(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let mut step = Step::new();
        match self.call(self.target.hooks.force_stop(&sandbox)).await {
            Ok(()) => {}
            Err(ProviderError::Unsupported) => return Step::skip("the adapter cannot stop a machine"),
            Err(e) => {
                step.fail(format!("force_stop failed: {e}"));
                return step;
            }
        }
        match self.get_state(&sandbox).await {
            Ok(SandboxState::Stopped) => {}
            Ok(state) => step.fail(format!("get reports {state:?} after the stop, not Stopped")),
            Err(e) => step.fail(format!("get failed: {e}")),
        }
        let seen = self.cp.hellos().len();
        let started = Instant::now();
        match self.call(self.provider().resume(&sandbox, &self.boot())).await {
            Ok(ResumeOutcome::Restarted) => {
                step.note(format!(
                    "resume took {}, outcome Restarted",
                    secs(started.elapsed())
                ));
            }
            Ok(other) => step.fail(format!("resume reported {other:?}, not Restarted")),
            Err(e) => {
                step.fail(format!("resume failed: {e}"));
                return step;
            }
        }
        match self.sh(&sandbox, &format!("cat {MARKER}.txt")).await {
            Ok(text) if text == MARKER => step.note("the disk survived the stop"),
            Ok(text) => step.fail(format!("the file holds {text:?}")),
            Err(e) => step.fail(format!("the file did not survive the stop: {e}")),
        }
        let Some(hello) = self.hello(seen).await else {
            step.fail(format!(
                "no daemon said hello within {}",
                secs(self.config.hello_timeout)
            ));
            return step;
        };
        let took = hello.at.saturating_duration_since(started);
        lock(&self.report).timings.restart_to_hello = Some(took);
        lock(&self.report).restarted_hello = Some(seen_hello(&hello));
        step.note(format!(
            "hello {} after resume: boot_id {}, start {}",
            secs(took),
            hello.boot_id,
            hello.start
        ));
        let earlier: Vec<String> = {
            let report = lock(&self.report);
            [&report.first_hello, &report.resumed_hello]
                .into_iter()
                .flatten()
                .map(|h| h.boot_id.clone())
                .collect()
        };
        if earlier.contains(&hello.boot_id) {
            step.fail("the boot_id is not new: the daemon was not restarted");
        } else {
            step.note("a new daemon process (new boot_id)");
        }
        if hello.start != "restarted" {
            step.fail(format!("start is {:?}, not restarted", hello.start));
        }
        step
    }

    async fn desktop(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let Some(desktop) = self.config.desktop.clone() else {
            return Step::skip("no desktop command given (--desktop-command and --desktop-port)");
        };
        let mut step = Step::new();
        let script = format!("({}) >/dev/null 2>&1 &", desktop.command);
        if let Err(e) = self.sh(&sandbox, &script).await {
            step.fail(format!("starting the desktop failed: {e}"));
            return step;
        }
        let exposed = match self
            .call(
                self.provider()
                    .expose_port(&sandbox, desktop.port, Duration::from_secs(600)),
            )
            .await
        {
            Ok(exposed) => exposed,
            Err(e) => {
                step.fail(format!("expose_port failed: {e}"));
                return step;
            }
        };
        // The URL is a credential: it is used, never printed.
        let client = match http_client(&exposed.url) {
            Ok(client) => client,
            Err(e) => {
                step.fail(e);
                return step;
            }
        };
        let deadline = self.config.hello_timeout;
        match poll(deadline, || answers(&client, &exposed.url)).await {
            Some(status) => step.note(format!("the exposed URL answers ({status})")),
            None => {
                step.fail(format!(
                    "the exposed URL did not answer within {}",
                    secs(deadline)
                ));
                return step;
            }
        }
        if let Err(e) = self.call(self.provider().revoke_port(&sandbox, &exposed)).await {
            step.fail(format!("revoke_port failed: {e}"));
            return step;
        }
        if self.target.can_revoke_ports {
            let stopped = poll(deadline, || async {
                answers(&client, &exposed.url).await.is_none().then_some(())
            })
            .await;
            match stopped {
                Some(()) => step.note("after revoke_port the URL stopped answering"),
                None => step.fail(format!(
                    "the URL still answers {} after revoke_port",
                    secs(deadline)
                )),
            }
        } else {
            step.not_checked("revoke_port cuts the URL off (this provider cannot revoke a port URL)");
        }
        step
    }

    async fn list(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let mut step = Step::new();
        let labels = standard_labels(self.thread_id, 1, &self.key, &self.config.env_label);
        match self.call(self.provider().list(&labels)).await {
            Ok(found) if found.iter().any(|i| i.sandbox == sandbox) => {
                step.note(format!(
                    "{} machine(s) carry all the standard labels",
                    found.len()
                ));
            }
            Ok(_) => step.fail("list by the standard labels does not find the machine"),
            Err(e) => step.fail(format!("list failed: {e}")),
        }
        step
    }

    async fn destroy(&mut self) -> Step {
        let Some(sandbox) = self.machine() else {
            return Step::skip(NO_MACHINE);
        };
        let mut step = Step::new();
        if let Err(e) = self.call(self.provider().destroy(&sandbox)).await {
            step.fail(format!("destroy failed: {e}"));
            return step;
        }
        *lock(&self.machine) = None;
        match self.call(self.provider().get(&sandbox)).await {
            Err(ProviderError::NotFound) => {}
            Ok(info) => step.fail(format!("get still reports {:?}", info.state)),
            Err(e) => step.fail(format!("get failed with {e:?}, not NotFound")),
        }
        let by_key = BTreeMap::from([(LABEL_KEY.to_owned(), self.key.clone())]);
        match self.call(self.provider().list(&by_key)).await {
            Ok(found) if found.iter().any(|i| i.sandbox == sandbox) => {
                step.fail("list still finds the machine")
            }
            Ok(_) => {}
            Err(e) => step.fail(format!("list failed: {e}")),
        }
        match self.call(self.provider().resume(&sandbox, &self.boot())).await {
            Err(ProviderError::NotFound) => {}
            Ok(outcome) => step.fail(format!("resume of a destroyed machine reported {outcome:?}")),
            Err(e) => step.fail(format!("resume failed with {e:?}, not NotFound")),
        }
        match self.call(self.provider().destroy(&sandbox)).await {
            Ok(()) => step.note("destroying it again succeeds"),
            Err(e) => step.fail(format!("a second destroy failed: {e}")),
        }
        step
    }

    async fn timings(&mut self) -> Step {
        let mut step = Step::new();
        step.note(lock(&self.report).timings.to_string());
        step
    }
}

fn seen_hello(hello: &Hello) -> SeenHello {
    SeenHello {
        boot_id: hello.boot_id.clone(),
        start: hello.start.clone(),
    }
}

/// An HTTP client for an exposed URL. Loopback URLs bypass any proxy the
/// environment configures.
fn http_client(url: &Url) -> Result<reqwest::Client, String> {
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(d)) => d == "localhost",
        None => false,
    };
    let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(10));
    if loopback {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| format!("building an HTTP client: {e}"))
}

/// The status of a successful answer, or `None`.
async fn answers(client: &reqwest::Client, url: &Url) -> Option<reqwest::StatusCode> {
    match client.get(url.clone()).send().await {
        Ok(response) if response.status().is_success() || response.status().is_redirection() => {
            Some(response.status())
        }
        _ => None,
    }
}

/// Polls `probe` until it yields a value or `deadline` passes.
async fn poll<T, F, Fut>(deadline: Duration, mut probe: F) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let until = Instant::now() + deadline;
    loop {
        if let Some(found) = probe().await {
            return Some(found);
        }
        if Instant::now() >= until {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
