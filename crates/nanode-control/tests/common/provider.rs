//! A scripted sandbox provider: it records what is asked of it and fails when
//! it is told to.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use nanode_sandbox::{
    BootFile, Capabilities, ExecOutput, ExecSpec, ExposedPort, Isolation, LiveViewKind, PauseKind,
    ProviderError, Rates, ResumeOutcome, SandboxInfo, SandboxProvider, SandboxRef, SandboxSpec, SandboxState,
    SizeClass,
};
use tokio::sync::Notify;
use url::Url;

use super::WAIT;

/// What the stub provider has done and will do.
#[derive(Default)]
pub struct StubState {
    /// `create` calls per key.
    pub create_calls: HashMap<String, u32>,
    /// Machines alive: id to labels.
    pub live: BTreeMap<String, BTreeMap<String, String>>,
    /// Machines destroyed.
    pub destroyed: Vec<String>,
    /// Boot files written, in order.
    pub boots: Vec<BootFile>,
    /// The next this many `create` calls fail with `Transient`.
    pub transient: u32,
    /// `create` fails with `Capacity` while set.
    pub capacity: bool,
    /// `create` fails with `Fatal` while set.
    pub fatal: bool,
    /// Machines paused, in order.
    pub paused: Vec<String>,
    /// Machines resumed, in order.
    pub resumed: Vec<String>,
    /// `pause` answers `Unsupported` while set.
    pub pause_unsupported: bool,
    /// `pause` fails with `Fatal` while set.
    pub pause_fails: bool,
    /// `resume` answers `NotFound` while set.
    pub resume_not_found: bool,
    /// `resume` fails with `Fatal` while set.
    pub resume_fails: bool,
    /// `resume` calls, whatever they answered.
    pub resume_calls: u32,
    /// What `list` reports as a machine's creation time; none when absent.
    pub created_at: HashMap<String, DateTime<Utc>>,
    next_id: u32,
    /// `create` fails with `Capacity` for a key that contains any of these.
    pub capacity_keys: Vec<String>,
    /// `resume` fails with `Capacity` while set.
    pub resume_capacity: bool,
    /// `create` fails with `Capacity` while this many machines exist,
    /// running or paused (a provider whose stopped machines keep their
    /// disk, as Daytona's do).
    pub max_live: Option<usize>,
    /// The `retry_after` of the scripted `Transient` failures.
    pub transient_retry_after: Option<Duration>,
    /// Machines running: made or resumed, and not paused or destroyed since.
    pub running: std::collections::BTreeSet<String>,
    /// `create` calls not yet answered.
    pub creating: usize,
    /// The most machines running plus creates unanswered at any moment
    /// since the start or [`StubState::reset_high_water`].
    pub high_water: usize,
    /// `destroy` fails with `Fatal` (the machine stays) while set.
    pub destroy_fails: bool,
    /// `destroy` calls, whatever they answered.
    pub destroy_calls: u32,
    /// Ports exposed: machine, port, handle, in order.
    pub exposed: Vec<(String, u16, String)>,
    /// `expose_port` calls begun (they wait for `expose_gate`).
    pub expose_calls: u32,
    /// Handles revoked, in order.
    pub revoked: Vec<String>,
    /// `expose_port` answers `Unsupported` while set.
    pub expose_unsupported: bool,
}

impl StubState {
    fn note_high_water(&mut self) {
        self.high_water = self.high_water.max(self.running.len() + self.creating);
    }

    /// Start the high-water mark again from what runs now.
    pub fn reset_high_water(&mut self) {
        self.high_water = self.running.len() + self.creating;
    }

    /// Put a machine there that no create made, as a leak would.
    pub fn plant(&mut self, id: &str, labels: BTreeMap<String, String>, created_at: Option<DateTime<Utc>>) {
        self.live.insert(id.to_owned(), labels);
        if let Some(at) = created_at {
            self.created_at.insert(id.to_owned(), at);
        }
    }
}

/// A provider that only records what is asked of it.
pub struct StubProvider {
    caps: Capabilities,
    pub state: Mutex<StubState>,
    booted: Notify,
    /// `create` waits for this after counting the call: a test holds it to
    /// keep creates in flight.
    pub create_gate: tokio::sync::Mutex<()>,
    /// `destroy` waits for this before acting: a test holds it to make a
    /// destroy slow.
    pub destroy_gate: tokio::sync::Mutex<()>,
    /// `expose_port` waits for this before acting: a test holds it to make
    /// an exposure slow.
    pub expose_gate: tokio::sync::Mutex<()>,
}

impl StubProvider {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            caps: Capabilities {
                pause: Some(PauseKind::Memory),
                isolation: Isolation::Process,
                live_view_kind: Some(LiveViewKind::NoVncPage),
                blocks_metadata: false,
                sizes: vec![SizeClass {
                    name: "medium".to_owned(),
                    vcpus: 1,
                    memory_mib: 1024,
                    disk_gib: 1,
                }],
                regions: Vec::new(),
                pool: None,
                rates: Rates::default(),
                max_run: None,
                reserved_ports: vec![2280],
            },
            state: Mutex::new(StubState::default()),
            booted: Notify::new(),
            create_gate: tokio::sync::Mutex::new(()),
            destroy_gate: tokio::sync::Mutex::new(()),
            expose_gate: tokio::sync::Mutex::new(()),
        })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut StubState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    /// Wait until at least `n` boot files were written; return the `n`th.
    pub async fn boot(&self, n: usize) -> BootFile {
        tokio::time::timeout(WAIT, async {
            loop {
                let notified = self.booted.notified();
                if let Some(b) = self.with(|s| s.boots.get(n - 1).cloned()) {
                    return b;
                }
                notified.await;
            }
        })
        .await
        .expect("boot file written in time")
    }

    pub fn total_creates(&self) -> u32 {
        self.with(|s| s.create_calls.values().sum())
    }
}

#[async_trait]
impl SandboxProvider for StubProvider {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, ProviderError> {
        self.with(|s| {
            *s.create_calls.entry(spec.key.clone()).or_default() += 1;
            s.creating += 1;
            s.note_high_water();
        });
        let _held = self.create_gate.lock().await;
        let mut s = self.state.lock().unwrap();
        s.creating -= 1;
        if s.transient > 0 {
            s.transient -= 1;
            return Err(ProviderError::Transient {
                retry_after: s.transient_retry_after,
            });
        }
        let full = s.max_live.is_some_and(|max| s.live.len() >= max);
        if full || s.capacity || s.capacity_keys.iter().any(|k| spec.key.contains(k.as_str())) {
            return Err(ProviderError::Capacity);
        }
        if s.fatal {
            return Err(ProviderError::fatal("scripted failure"));
        }
        let existing = s
            .live
            .iter()
            .find(|(_, labels)| labels.get(nanode_sandbox::LABEL_KEY) == Some(&spec.key))
            .map(|(id, _)| id.clone());
        let id = match existing {
            Some(id) => id,
            None => {
                s.next_id += 1;
                let id = format!("m-{}", s.next_id);
                s.live.insert(id.clone(), spec.labels.clone());
                id
            }
        };
        s.running.insert(id.clone());
        s.note_high_water();
        Ok(SandboxRef {
            provider: "stub".to_owned(),
            id,
        })
    }

    async fn start_daemon(&self, _sandbox: &SandboxRef, boot: &BootFile) -> Result<(), ProviderError> {
        self.with(|s| s.boots.push(boot.clone()));
        self.booted.notify_waiters();
        Ok(())
    }

    async fn get(&self, sandbox: &SandboxRef) -> Result<SandboxInfo, ProviderError> {
        let s = self.state.lock().unwrap();
        let labels = s.live.get(&sandbox.id).cloned().ok_or(ProviderError::NotFound)?;
        Ok(SandboxInfo {
            sandbox: sandbox.clone(),
            state: SandboxState::Running,
            labels,
            created_at: None,
        })
    }

    async fn pause(&self, sandbox: &SandboxRef) -> Result<PauseKind, ProviderError> {
        let mut s = self.state.lock().unwrap();
        if s.pause_unsupported {
            return Err(ProviderError::Unsupported);
        }
        if s.pause_fails {
            return Err(ProviderError::fatal("scripted pause failure"));
        }
        if !s.live.contains_key(&sandbox.id) {
            return Err(ProviderError::NotFound);
        }
        s.paused.push(sandbox.id.clone());
        s.running.remove(&sandbox.id);
        Ok(PauseKind::Memory)
    }

    /// The machine boots afresh and the daemon is started again with the
    /// boot file given.
    async fn resume(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<ResumeOutcome, ProviderError> {
        {
            let mut s = self.state.lock().unwrap();
            s.resume_calls += 1;
            if s.resume_not_found || !s.live.contains_key(&sandbox.id) {
                return Err(ProviderError::NotFound);
            }
            if s.resume_fails {
                return Err(ProviderError::fatal("scripted resume failure"));
            }
            if s.resume_capacity {
                return Err(ProviderError::Capacity);
            }
            s.resumed.push(sandbox.id.clone());
            s.boots.push(boot.clone());
            s.running.insert(sandbox.id.clone());
            s.note_high_water();
        }
        self.booted.notify_waiters();
        Ok(ResumeOutcome::Restarted)
    }

    async fn destroy(&self, sandbox: &SandboxRef) -> Result<(), ProviderError> {
        self.with(|s| s.destroy_calls += 1);
        let _held = self.destroy_gate.lock().await;
        let mut s = self.state.lock().unwrap();
        if s.destroy_fails && s.live.contains_key(&sandbox.id) {
            return Err(ProviderError::fatal("scripted destroy failure"));
        }
        if s.live.remove(&sandbox.id).is_some() {
            s.destroyed.push(sandbox.id.clone());
        }
        s.running.remove(&sandbox.id);
        Ok(())
    }

    async fn list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<SandboxInfo>, ProviderError> {
        let s = self.state.lock().unwrap();
        Ok(s.live
            .iter()
            .filter(|(_, l)| labels.iter().all(|(k, v)| l.get(k) == Some(v)))
            .map(|(id, l)| SandboxInfo {
                sandbox: SandboxRef {
                    provider: "stub".to_owned(),
                    id: id.clone(),
                },
                state: SandboxState::Running,
                labels: l.clone(),
                created_at: s.created_at.get(id).copied(),
            })
            .collect())
    }

    async fn exec(&self, _sandbox: &SandboxRef, _spec: &ExecSpec) -> Result<ExecOutput, ProviderError> {
        Err(ProviderError::Unsupported)
    }

    /// A URL that answers nothing, with a token per call (`tok-N`).
    async fn expose_port(
        &self,
        sandbox: &SandboxRef,
        port: u16,
        ttl: Duration,
    ) -> Result<ExposedPort, ProviderError> {
        let exposed = {
            let mut s = self.state.lock().unwrap();
            s.expose_calls += 1;
            if s.expose_unsupported {
                return Err(ProviderError::Unsupported);
            }
            let n = s.exposed.len() + 1;
            let handle = format!("h-{n}");
            s.exposed.push((sandbox.id.clone(), port, handle.clone()));
            ExposedPort {
                url: Url::parse(&format!("http://127.0.0.1:9/tok-{n}/")).expect("url"),
                expires_at: Utc::now() + chrono::Duration::from_std(ttl).expect("ttl"),
                handle,
            }
        };
        // The URL exists at the vendor's from here; the answer is slow.
        let _held = self.expose_gate.lock().await;
        Ok(exposed)
    }

    async fn revoke_port(&self, _sandbox: &SandboxRef, exposed: &ExposedPort) -> Result<(), ProviderError> {
        self.with(|s| s.revoked.push(exposed.handle.clone()));
        Ok(())
    }
}
