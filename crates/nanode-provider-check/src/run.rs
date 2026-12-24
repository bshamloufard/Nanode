//! One run of the check: its working state, how a step is run and recorded,
//! and the calls the steps make. The steps themselves are in [`steps`].

mod steps;

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use nanode_sandbox::{
    BootFile, ExecOutput, ExecSpec, ProviderError, SandboxProvider, SandboxRef, SandboxState, sandbox_key,
};
use tokio::net::TcpListener;
use tokio::time::Instant;
use uuid::Uuid;

use crate::control_plane::{ControlPlane, Hello};
use crate::report::{CheckReport, Outcome, StepReport, secs};
use crate::{CheckConfig, CheckTarget};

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
