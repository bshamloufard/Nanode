//! The whole provider check against the local provider with the real
//! `nanoded`. It lives in this crate because only here can cargo name the
//! daemon binary (`CARGO_BIN_EXE_nanoded`).

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{KillMachines, python_desktop};
use nanode_provider_check::{CheckConfig, CheckTarget, Outcome, run_check};
use nanode_sandbox::local::{LocalConfig, LocalProvider};
use nanode_sandbox::{
    BootFile, Capabilities, ExecOutput, ExecSpec, ExposedPort, PauseKind, ProviderError, ResumeOutcome,
    SandboxInfo, SandboxProvider, SandboxRef, SandboxSpec,
};
use tokio::net::TcpListener;
use url::Url;

fn machine_dirs(root: &Path) -> Vec<String> {
    std::fs::read_dir(root)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_provider_check_passes_against_the_local_provider() {
    let tmp = tempfile::tempdir().expect("temporary directory");
    let root = tmp.path().join("machines");
    let _guard = KillMachines(root.clone());

    let mut local = LocalConfig::new(&root, env!("CARGO_BIN_EXE_nanoded"));
    local.pass_env = vec!["RUST_LOG".to_owned()];
    let provider = Arc::new(LocalProvider::new(local));
    let target = CheckTarget {
        provider: provider.clone(),
        hooks: provider,
        can_revoke_ports: true,
        verify_isolation: None,
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let advertise = Url::parse(&format!("http://{}", listener.local_addr().expect("addr"))).expect("url");
    let mut config = CheckConfig::new(advertise);
    config.hello_timeout = Duration::from_secs(60);
    config.settle = Duration::from_secs(2);
    config.agent_user = Some("agent".to_owned());
    config.desktop = python_desktop();
    let has_python = config.desktop.is_some();

    let report = run_check(target, config, listener, |step| eprintln!("{step}")).await;
    eprintln!("{report}");

    let numbers: Vec<u8> = report.steps.iter().map(|s| s.number).collect();
    assert_eq!(numbers, (1..=13).collect::<Vec<u8>>());
    for step in &report.steps {
        match &step.outcome {
            Outcome::Pass => assert!(
                step.number != 4,
                "step {} cannot pass in full on the local provider",
                step.number
            ),
            // Process isolation ignores the exec user (step 4). A local port
            // is behind the provider's proxy, so its URL is revoked for real
            // (step 10).
            Outcome::Partial(points) => {
                assert!(step.number == 4, "step {} not checked: {points:?}", step.number)
            }
            Outcome::Skip(reason) => assert!(
                step.number == 10 && !has_python,
                "step {} skipped: {reason}",
                step.number
            ),
            Outcome::Fail(reason) => panic!("step {} failed: {reason}", step.number),
        }
    }
    assert!(report.passed());
    assert!(!report.fully_checked());
    let verdict = report.verdict();
    assert!(
        verdict.starts_with("PASS with ")
            && verdict.contains("step 4: ")
            && (has_python != verdict.contains("step 10")),
        "{verdict}"
    );

    let first = report.first_hello.clone().expect("step 5's hello");
    let resumed = report.resumed_hello.clone().expect("step 8's hello");
    let restarted = report.restarted_hello.clone().expect("step 9's hello");
    assert_eq!(first.start, "fresh");
    assert_eq!(
        resumed.boot_id, first.boot_id,
        "step 8: the same process reconnects"
    );
    assert_eq!(resumed.start, "resumed");
    assert_ne!(restarted.boot_id, first.boot_id, "step 9: a new boot_id");
    assert_eq!(restarted.start, "restarted");

    let t = &report.timings;
    assert!(t.create_to_hello.is_some() && t.pause.is_some());
    assert!(t.resume_to_hello.is_some() && t.restart_to_hello.is_some());
    assert!(machine_dirs(&root).is_empty(), "the machine was destroyed");
}

/// The local provider with one fault: every boot file it writes carries a
/// boot token of its own instead of the one it was given.
struct WrongBootToken(Arc<LocalProvider>);

fn swap_token(boot: &BootFile) -> BootFile {
    BootFile {
        boot_token: "nanode-dummy-not-the-minted-one".to_owned(),
        ..boot.clone()
    }
}

#[async_trait::async_trait]
impl SandboxProvider for WrongBootToken {
    fn capabilities(&self) -> &Capabilities {
        self.0.capabilities()
    }
    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, ProviderError> {
        self.0.create(spec).await
    }
    async fn start_daemon(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<(), ProviderError> {
        self.0.start_daemon(sandbox, &swap_token(boot)).await
    }
    async fn get(&self, sandbox: &SandboxRef) -> Result<SandboxInfo, ProviderError> {
        self.0.get(sandbox).await
    }
    async fn pause(&self, sandbox: &SandboxRef) -> Result<PauseKind, ProviderError> {
        self.0.pause(sandbox).await
    }
    async fn resume(&self, sandbox: &SandboxRef, boot: &BootFile) -> Result<ResumeOutcome, ProviderError> {
        self.0.resume(sandbox, &swap_token(boot)).await
    }
    async fn destroy(&self, sandbox: &SandboxRef) -> Result<(), ProviderError> {
        self.0.destroy(sandbox).await
    }
    async fn list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<SandboxInfo>, ProviderError> {
        self.0.list(labels).await
    }
    async fn exec(&self, sandbox: &SandboxRef, spec: &ExecSpec) -> Result<ExecOutput, ProviderError> {
        self.0.exec(sandbox, spec).await
    }
    async fn expose_port(
        &self,
        sandbox: &SandboxRef,
        port: u16,
        ttl: Duration,
    ) -> Result<ExposedPort, ProviderError> {
        self.0.expose_port(sandbox, port, ttl).await
    }
    async fn revoke_port(&self, sandbox: &SandboxRef, exposed: &ExposedPort) -> Result<(), ProviderError> {
        self.0.revoke_port(sandbox, exposed).await
    }
}

/// Step 5 checks that the daemon's first connection presents exactly the
/// boot token the check minted and put in the boot file.
#[tokio::test(flavor = "multi_thread")]
async fn step_5_fails_when_the_boot_file_carries_another_token() {
    let tmp = tempfile::tempdir().expect("temporary directory");
    let root = tmp.path().join("machines");
    let _guard = KillMachines(root.clone());
    let local = Arc::new(LocalProvider::new(LocalConfig::new(
        &root,
        env!("CARGO_BIN_EXE_nanoded"),
    )));
    let target = CheckTarget {
        provider: Arc::new(WrongBootToken(local.clone())),
        hooks: local,
        can_revoke_ports: true,
        verify_isolation: None,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let advertise = Url::parse(&format!("http://{}", listener.local_addr().expect("addr"))).expect("url");
    let mut config = CheckConfig::new(advertise);
    config.hello_timeout = Duration::from_secs(30);
    config.settle = Duration::from_secs(1);
    let report = run_check(target, config, listener, |step| eprintln!("{step}")).await;
    match &report.step(5).expect("step 5").outcome {
        Outcome::Fail(reason) => assert!(reason.contains("boot token"), "{reason}"),
        other => panic!("step 5 must fail, got {other:?}"),
    }
    assert!(!report.passed());
    assert_eq!(report.verdict(), "FAIL");
    assert!(machine_dirs(&root).is_empty(), "the machine was destroyed");
}
