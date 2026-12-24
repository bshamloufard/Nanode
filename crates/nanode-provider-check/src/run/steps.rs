//! The thirteen steps of "The provider check" in
//! `docs/contracts/sandbox-provider.md`, one function each, in order.

use std::collections::BTreeMap;
use std::time::Duration;

use nanode_sandbox::{
    Isolation, LABEL_KEY, PauseKind, ProviderError, ResumeOutcome, SandboxSpec, SandboxState, standard_labels,
};
use tokio::time::Instant;
use url::Url;

use super::{Run, Step, lock, poll};
use crate::control_plane::Hello;
use crate::report::{SeenHello, secs};

const NO_MACHINE: &str = "no machine: step 2 failed";
const MARKER: &str = "nanode-check";

impl Run {
    pub(super) async fn capabilities(&mut self) -> Step {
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

    pub(super) async fn create(&mut self) -> Step {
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

    pub(super) async fn timers(&mut self) -> Step {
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

    pub(super) async fn exec_users(&mut self) -> Step {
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

    pub(super) async fn daemon(&mut self, create_started: Instant) -> Step {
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

    pub(super) async fn workload(&mut self) -> Step {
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

    pub(super) async fn pause(&mut self) -> Step {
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

    pub(super) async fn resume_memory(&mut self) -> Step {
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

    pub(super) async fn resume_stopped(&mut self) -> Step {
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

    pub(super) async fn desktop(&mut self) -> Step {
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

    pub(super) async fn list(&mut self) -> Step {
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

    pub(super) async fn destroy(&mut self) -> Step {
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

    pub(super) async fn timings(&mut self) -> Step {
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
