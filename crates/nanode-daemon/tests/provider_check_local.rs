//! The whole provider check against the local provider with the real
//! `nanoded`. It lives in this crate because only here can cargo name the
//! daemon binary (`CARGO_BIN_EXE_nanoded`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use nanode_provider_check::{CheckConfig, CheckTarget, Desktop, Outcome, run_check};
use nanode_sandbox::local::{LocalConfig, LocalProvider};
use nanode_sandbox::{
    BootFile, Capabilities, ExecOutput, ExecSpec, ExposedPort, PauseKind, ProviderError, ResumeOutcome,
    SandboxInfo, SandboxProvider, SandboxRef, SandboxSpec,
};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::net::TcpListener;
use url::Url;

/// Kills every machine's process group under the root when dropped, so a
/// failing check leaves nothing running.
struct KillGroups(PathBuf);

impl Drop for KillGroups {
    fn drop(&mut self) {
        let Ok(entries) = std::fs::read_dir(&self.0) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(bytes) = std::fs::read(entry.path().join("meta.json")) else {
                continue;
            };
            let Ok(meta) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            if let Some(pgid) = meta["pgid"].as_i64().and_then(|p| i32::try_from(p).ok()) {
                let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            }
            // Each daemon runs in a session of its own, outside that group.
            let sids: Vec<i32> = meta["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s["sid"].as_i64().and_then(|p| i32::try_from(p).ok()))
                .collect();
            for pid in in_sessions(&sids) {
                let _ = nix::sys::signal::kill(Pid::from_raw(pid), Signal::SIGKILL);
            }
        }
    }
}

/// The live processes whose session is one of `sids`.
fn in_sessions(sids: &[i32]) -> Vec<i32> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // After the name, which may hold spaces: state, parent, group, session.
        let session = stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split(' ').nth(3))
            .and_then(|s| s.parse::<i32>().ok());
        if session.is_some_and(|s| sids.contains(&s)) {
            out.push(pid);
        }
    }
    out
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

/// A port for the desktop's server, which binds it later. Chosen below the
/// kernel's ephemeral range (from 32768 by default), so the port-0 binds of
/// tests running alongside cannot take it in the meantime.
fn free_port() -> u16 {
    for _ in 0..1000 {
        let port = rand::random_range(20_000..32_000);
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port between 20000 and 32000");
}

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
    let _guard = KillGroups(root.clone());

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
    let has_python = on_path("python3");
    if has_python {
        let port = free_port();
        config.desktop = Some(Desktop {
            command: format!("exec python3 -m http.server {port} --bind 127.0.0.1"),
            port,
        });
    }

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
    let _guard = KillGroups(root.clone());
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
