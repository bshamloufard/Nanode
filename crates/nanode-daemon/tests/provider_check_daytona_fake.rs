//! The whole provider check through the Daytona adapter, against the fake
//! Daytona, with the real `nanoded`, for each sandbox class. **Fake only**:
//! no real Daytona account has seen this code. The fake runs each sandbox
//! as a process group on this computer, so it cannot switch users or give
//! a machine its own kernel; the check reports those points as not checked
//! (`simulated`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use nanode_fakes::daytona::{FakeDaytona, FakeDaytonaConfig};
use nanode_provider_check::{CheckConfig, CheckReport, CheckTarget, Desktop, Outcome, run_check};
use nanode_sandbox::daytona::{DaytonaConfig, DaytonaProvider, SandboxClass};
use tokio::net::TcpListener;
use url::Url;

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

/// Below the kernel's ephemeral range, so a port-0 bind elsewhere cannot
/// take it before the desktop command binds it.
fn free_port() -> u16 {
    for _ in 0..1000 {
        let port = rand::random_range(20_000..32_000);
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port between 20000 and 32000");
}

/// Runs the whole check through an adapter that `configure` adjusts, and
/// says whether step 10 had a desktop to serve.
async fn check(configure: impl FnOnce(&mut DaytonaConfig)) -> (CheckReport, bool) {
    let fake = FakeDaytona::start(FakeDaytonaConfig {
        daemon_bin: Some(env!("CARGO_BIN_EXE_nanoded").into()),
        transition: Duration::from_millis(100),
        ..FakeDaytonaConfig::default()
    })
    .await
    .expect("fake Daytona starts");

    let mut daytona = DaytonaConfig::new(fake.api_url(), fake.api_key());
    daytona.poll_interval = Duration::from_millis(50);
    configure(&mut daytona);
    let provider = Arc::new(DaytonaProvider::new(daytona).expect("adapter"));
    let verifier = provider.clone();
    let target = CheckTarget {
        provider: provider.clone(),
        hooks: provider,
        can_revoke_ports: true,
        verify_isolation: Some(Arc::new(move || {
            let provider = verifier.clone();
            Box::pin(async move { provider.verify().await.map_err(|e| e.to_string()) })
        })),
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let advertise = Url::parse(&format!("http://{}", listener.local_addr().expect("addr"))).expect("url");
    let mut config = CheckConfig::new(advertise);
    config.hello_timeout = Duration::from_secs(60);
    config.settle = Duration::from_secs(2);
    config.agent_user = Some("agent".to_owned());
    config.simulated = true;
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
    fake.shutdown().await;
    (report, has_python)
}

/// Every step passes, except step 4, which passes in part naming
/// `not_checked` points, and step 10, skipped only without python.
fn assert_passes(report: &CheckReport, has_python: bool, not_checked: usize) {
    for step in &report.steps {
        match &step.outcome {
            Outcome::Pass => assert_ne!(step.number, 4, "a simulated vendor cannot pass step 4 in full"),
            Outcome::Partial(points) => {
                assert_eq!(step.number, 4, "step {} not checked: {points:?}", step.number);
                assert_eq!(points.len(), not_checked, "{points:?}");
            }
            Outcome::Skip(reason) => {
                assert!(
                    step.number == 10 && !has_python,
                    "step {} skipped: {reason}",
                    step.number
                );
            }
            Outcome::Fail(reason) => panic!("step {} failed: {reason}", step.number),
        }
    }
    assert_eq!(report.steps.len(), 13);
    assert!(report.passed());
    assert!(!report.fully_checked());
    assert!(report.verdict().starts_with("PASS with "), "{}", report.verdict());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_provider_check_passes_through_the_daytona_adapter_fake_only() {
    let (report, has_python) = check(|_| {}).await;
    // A simulated vendor can neither switch users nor have its own kernel:
    // step 4 names both.
    assert_passes(&report, has_python, 2);

    let first = report.first_hello.clone().expect("step 5's hello");
    let resumed = report.resumed_hello.clone().expect("step 8's hello");
    let restarted = report.restarted_hello.clone().expect("step 9's hello");
    assert_eq!(
        resumed.boot_id, first.boot_id,
        "pause and resume keep the daemon process"
    );
    assert_ne!(
        restarted.boot_id, first.boot_id,
        "stop and start need a new daemon"
    );
}

/// With `DAYTONA_SANDBOX_CLASS=container` (decision 0021): step 1 checks
/// that the snapshot is a container's, step 4 has no own kernel to check,
/// step 7's pause stops the machine, and step 8's resume starts a new
/// daemon.
#[tokio::test(flavor = "multi_thread")]
async fn the_provider_check_passes_through_the_daytona_adapter_with_containers_fake_only() {
    let (report, has_python) = check(|c| {
        c.sandbox_class = SandboxClass::Container;
        c.snapshots = BTreeMap::from([(
            "default".to_owned(),
            BTreeMap::from([("small".to_owned(), "nanode-ctr".to_owned())]),
        )]);
    })
    .await;
    // Only the user switch is not checked: a container claims no kernel.
    assert_passes(&report, has_python, 1);
    let notes = |n: u8| {
        report
            .steps
            .iter()
            .find(|s| s.number == n)
            .expect("step")
            .notes
            .join("\n")
    };
    assert!(
        notes(1).contains("isolation Container, pause Some(Disk)"),
        "{}",
        notes(1)
    );
    assert!(notes(1).contains("yields container isolation"), "{}", notes(1));
    assert!(notes(4).contains("no claim of an own kernel"), "{}", notes(4));
    assert!(notes(7).contains("get reports Stopped"), "{}", notes(7));

    let first = report.first_hello.clone().expect("step 5's hello");
    let resumed = report.resumed_hello.clone().expect("step 8's hello");
    let restarted = report.restarted_hello.clone().expect("step 9's hello");
    assert_ne!(
        resumed.boot_id, first.boot_id,
        "a container's pause is a stop: its resume needs a new daemon"
    );
    assert_ne!(restarted.boot_id, resumed.boot_id);
}
