//! Tests of what the adapter decides by itself; its calls run against the
//! fake in `tests/daytona_fake.rs`.

use super::daemon::{STAGING_BASES, boot_install_script};
use super::lifecycle::Pace;
use super::*;
use crate::Isolation;

#[test]
fn ids_cannot_escape_their_path_segment() {
    let base = Url::parse("https://app.daytona.io/api").unwrap();
    let url = join(&base, &["sandbox", "../snapshots/x?y=1#z"]).unwrap();
    assert_eq!(
        url.as_str(),
        "https://app.daytona.io/api/sandbox/..%2Fsnapshots%2Fx%3Fy=1%23z"
    );
    let url = join(&Url::parse("http://h/toolbox/").unwrap(), &["id", "files"]).unwrap();
    assert_eq!(url.as_str(), "http://h/toolbox/id/files");
}

#[test]
fn capabilities_are_vm_with_memory_pause() {
    let p = DaytonaProvider::new(DaytonaConfig::new(
        Url::parse("http://127.0.0.1:9/api").unwrap(),
        "nanode-dummy-key",
    ))
    .unwrap();
    let c = p.capabilities();
    assert_eq!(c.isolation, Isolation::Vm);
    assert_eq!(c.pause, Some(PauseKind::Memory));
    assert_eq!(c.live_view_kind, Some(LiveViewKind::NoVncPage));
    assert!(!c.blocks_metadata);
    assert_eq!(c.sizes.len(), 3);
    assert!(!format!("{p:?}").contains("nanode-dummy-key"));
}

#[test]
fn capabilities_of_a_container_are_container_with_disk_pause() {
    let mut config = DaytonaConfig::new(Url::parse("http://127.0.0.1:9/api").unwrap(), "nanode-dummy-key");
    config.sandbox_class = SandboxClass::Container;
    let p = DaytonaProvider::new(config).unwrap();
    let c = p.capabilities();
    assert_eq!(c.isolation, Isolation::Container);
    assert_eq!(c.pause, Some(PauseKind::Disk));
    // Everything else is as for a VM.
    assert_eq!(c.live_view_kind, Some(LiveViewKind::NoVncPage));
    assert!(!c.blocks_metadata);
    assert_eq!(c.reserved_ports, RESERVED_PORTS.to_vec());
}

/// The create body of each class carries only the timers that class has.
#[test]
fn the_create_body_carries_the_timers_of_its_class_only() {
    let labels = BTreeMap::new();
    let body = |pause: Option<i64>, archive: Option<i64>| {
        serde_json::to_value(CreateSandbox {
            name: "k",
            snapshot: "s",
            user: "u",
            labels: &labels,
            public: false,
            auto_stop_interval: 0,
            auto_pause_interval: pause,
            auto_archive_interval: archive,
            auto_delete_interval: -1,
            target: None,
        })
        .unwrap()
    };
    let vm = body(Some(0), None);
    assert_eq!(vm["autoPauseInterval"], 0);
    assert!(vm.get("autoArchiveInterval").is_none());
    let ctr = body(None, Some(0));
    assert!(ctr.get("autoPauseInterval").is_none());
    assert_eq!(ctr["autoArchiveInterval"], 0);
    assert_eq!(
        (ctr["autoStopInterval"].clone(), ctr["autoDeleteInterval"].clone()),
        (0.into(), (-1).into())
    );
}

#[test]
fn timers_off_per_class() {
    let sb = |stop: Option<f64>, pause: Option<f64>, archive: Option<f64>, delete: Option<f64>| {
        let mut sb: WireSandbox = serde_json::from_value(serde_json::json!({ "id": "x" })).unwrap();
        sb.auto_stop_interval = stop;
        sb.auto_pause_interval = pause;
        sb.auto_archive_interval = archive;
        sb.auto_delete_interval = delete;
        sb
    };
    let vm = SandboxClass::LinuxVm;
    let ctr = SandboxClass::Container;
    // What Daytona reads back after Nanode's create (a container as
    // seen on a real account: auto-pause 0, auto-archive 43200).
    assert!(timers_off(
        vm,
        &sb(Some(0.0), Some(0.0), Some(10080.0), Some(-1.0))
    ));
    assert!(timers_off(
        ctr,
        &sb(Some(0.0), Some(0.0), Some(43200.0), Some(-1.0))
    ));
    assert!(timers_off(ctr, &sb(Some(0.0), None, Some(43200.0), Some(-1.0))));
    // Any timer on, for either class.
    for class in [vm, ctr] {
        assert!(!timers_off(
            class,
            &sb(Some(15.0), Some(0.0), Some(43200.0), Some(-1.0))
        ));
        assert!(!timers_off(
            class,
            &sb(Some(0.0), Some(0.0), Some(43200.0), Some(0.0))
        ));
        assert!(!timers_off(class, &sb(Some(0.0), Some(0.0), Some(43200.0), None)));
        assert!(!timers_off(
            class,
            &sb(Some(0.0), Some(60.0), Some(43200.0), Some(-1.0))
        ));
    }
    // A VM's auto-pause must read back as off; a container's archive
    // must be at its longest.
    assert!(!timers_off(vm, &sb(Some(0.0), None, None, Some(-1.0))));
    assert!(!timers_off(
        ctr,
        &sb(Some(0.0), Some(0.0), Some(10080.0), Some(-1.0))
    ));
    assert!(!timers_off(ctr, &sb(Some(0.0), Some(0.0), None, Some(-1.0))));
}

/// A list endpoint that hands out a new cursor on every page, after
/// `delay`. Returns its API URL and the count of pages served.
async fn endless_list(delay: Duration) -> (Url, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let served = Arc::new(AtomicUsize::new(0));
    let counter = served.clone();
    let app = axum::Router::new().route(
        "/api/sandbox",
        axum::routing::get(move || {
            let counter = counter.clone();
            async move {
                tokio::time::sleep(delay).await;
                let n = counter.fetch_add(1, Ordering::SeqCst);
                axum::Json(serde_json::json!({ "items": [], "nextCursor": format!("c{n}") }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (Url::parse(&format!("http://{addr}/api")).unwrap(), served)
}

fn provider_at(api: Url, lifecycle: Duration) -> DaytonaProvider {
    let mut config = DaytonaConfig::new(api, "nanode-dummy-key");
    config.deadlines.lifecycle = lifecycle;
    config.deadlines.request = Duration::from_secs(5);
    DaytonaProvider::new(config).unwrap()
}

/// An answer that never stops paging used to keep `list` forever.
#[tokio::test]
async fn list_stops_at_its_deadline_and_its_page_cap() {
    let (api, _) = endless_list(Duration::from_millis(50)).await;
    let p = provider_at(api, Duration::from_secs(1));
    let started = Instant::now();
    let r = tokio::time::timeout(Duration::from_secs(30), p.list(&BTreeMap::new()))
        .await
        .expect("list must end by its deadline");
    assert!(matches!(r, Err(ProviderError::Transient { .. })), "{r:?}");
    assert!(started.elapsed() < Duration::from_secs(5));

    let (api, served) = endless_list(Duration::ZERO).await;
    let p = provider_at(api, Duration::from_secs(60));
    let r = tokio::time::timeout(Duration::from_secs(30), p.list(&BTreeMap::new()))
        .await
        .expect("list must end at its page cap");
    assert!(matches!(r, Err(ProviderError::Fatal { .. })), "{r:?}");
    assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), MAX_LIST_PAGES);
}

/// A sandbox whose `toolboxProxyUrl` names another host: the key must
/// not be sent there.
#[tokio::test]
async fn a_foreign_toolbox_url_is_refused_before_anything_is_sent() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let foreign = axum::Router::new().fallback(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        async { "{}" }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let foreign_port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, foreign).await });

    let api = axum::Router::new().route(
        "/api/sandbox/{id}",
        axum::routing::get(
            move |axum::extract::Path(id): axum::extract::Path<String>| async move {
                axum::Json(serde_json::json!({
                    "id": id,
                    "state": "started",
                    // Another name for this machine, but not the API's host.
                    "toolboxProxyUrl": format!("http://localhost:{foreign_port}/toolbox"),
                }))
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, api).await });

    let p = provider_at(
        Url::parse(&format!("http://{addr}/api")).unwrap(),
        Duration::from_secs(5),
    );
    let sb = SandboxRef {
        provider: PROVIDER.into(),
        id: "sb-1".into(),
    };
    let spec = ExecSpec {
        argv: vec!["true".into()],
        user: None,
        timeout: Duration::from_secs(5),
    };
    match p.exec(&sb, &spec).await {
        Err(ProviderError::Fatal { message }) => {
            assert!(message.contains("toolboxProxyUrl"), "{message}");
            assert!(!message.contains("nanode-dummy-key"), "{message}");
        }
        other => panic!("expected Fatal, got {other:?}"),
    }
    assert!(p.start_daemon(&sb, &test_boot()).await.is_err());
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the foreign host was called");
}

/// Serves `app` on a local port and returns its API URL.
async fn serve(app: axum::Router) -> Url {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    Url::parse(&format!("http://{addr}/api")).unwrap()
}

fn sandbox_ref() -> SandboxRef {
    SandboxRef {
        provider: PROVIDER.into(),
        id: "sb-1".into(),
    }
}

/// Daytona renamed a field, say: asking again gives the same answer, and
/// what does not parse is what the operator needs to read.
#[tokio::test]
async fn an_answer_that_does_not_parse_is_fatal_and_is_not_asked_for_again() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    let api = axum::Router::new().fallback(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        async { axum::Json(serde_json::json!({ "sandboxId": "sb-1", "state": "started" })) }
    });
    let mut config = DaytonaConfig::new(serve(api).await, "nanode-dummy-key");
    config.poll_interval = Duration::from_millis(20);
    config.deadlines.lifecycle = Duration::from_secs(2);
    let p = DaytonaProvider::new(config).unwrap();
    match p.pause(&sandbox_ref()).await {
        Err(ProviderError::Fatal { message }) => assert!(message.contains("missing field"), "{message}"),
        other => panic!("expected Fatal, got {other:?}"),
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// Daytona did what was asked, whatever it answered: the state it reads
/// back decides, not the answer's shape.
#[tokio::test]
async fn an_accepted_action_whose_answer_does_not_parse_still_counts() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stopped = Arc::new(AtomicBool::new(false));
    let (stop, read) = (stopped.clone(), stopped.clone());
    let api = axum::Router::new()
        .route(
            "/api/sandbox/{id}/stop",
            axum::routing::post(move || {
                stop.store(true, Ordering::SeqCst);
                async { "" }
            }),
        )
        .route(
            "/api/sandbox/{id}",
            axum::routing::get(move || {
                let state = if read.load(Ordering::SeqCst) {
                    "stopped"
                } else {
                    "started"
                };
                async move { axum::Json(serde_json::json!({ "id": "sb-1", "state": state })) }
            }),
        );
    let mut config = DaytonaConfig::new(serve(api).await, "nanode-dummy-key");
    config.poll_interval = Duration::from_millis(20);
    config.deadlines.lifecycle = Duration::from_secs(5);
    let p = DaytonaProvider::new(config).unwrap();
    p.force_stop(&sandbox_ref()).await.expect("stopped");
}

fn test_boot() -> BootFile {
    BootFile {
        control_url: Url::parse("http://127.0.0.1:9/").unwrap(),
        boot_token: "nanode-dummy-boot".into(),
        thread_id: uuid::Uuid::nil(),
    }
}

/// Every port a live view may not show is one the agent may not reach
/// either (H2).
#[test]
fn the_ports_closed_to_the_agent_include_every_reserved_one() {
    for port in RESERVED_PORTS {
        assert!(AGENT_CLOSED_PORTS.contains(&port), "{port}");
    }
}

/// The install script takes only a staging path of the adapter's own
/// making (it goes into the script unquoted, and root removes it), and
/// is valid `sh`.
#[test]
fn the_install_script_takes_only_the_staging_paths_it_made() {
    let nonce = "0123456789abcdef0123456789abcdef";
    for base in STAGING_BASES {
        let script = boot_install_script(&format!("{base}/nanode-boot.{nonce}"), nonce).expect("script");
        assert!(script.contains(&format!("stage={base}/nanode-boot.{nonce}\n")));
        assert!(script.contains("dir=/run/nanode\n"));
        let parsed = std::process::Command::new("sh")
            .args(["-n", "-c", &script])
            .status()
            .expect("sh");
        assert!(parsed.success());
    }
    for (stage, nonce) in [
        ("/tmp/x", nonce),
        ("/dev/shm/nanode-boot.other", nonce),
        ("/home/daytona/nanode-boot.0123", "0123"),
        ("/dev/shm/nanode-boot.a b", "a b"),
        ("/dev/shm/nanode-boot.a;rm -rf /", "a;rm -rf /"),
        ("/dev/shm/nanode-boot.$(id)", "$(id)"),
        ("/dev/shm/nanode-boot.", ""),
    ] {
        assert!(boot_install_script(stage, nonce).is_err(), "{stage}");
    }
}

#[test]
fn foreign_refs_are_refused() {
    let r = SandboxRef {
        provider: "local".into(),
        id: "x".into(),
    };
    assert!(DaytonaProvider::check_ref(&r).is_err());
}

#[test]
fn looks_at_a_sandbox_come_quickly_at_first_and_slow_to_the_configured_interval() {
    let mut pace = Pace::new(Duration::from_millis(1000));
    let waits: Vec<u128> = (0..5).map(|_| pace.step().as_millis()).collect();
    assert_eq!(waits, [150, 300, 600, 1000, 1000]);
    // An interval shorter than the first look is kept to.
    let mut short = Pace::new(Duration::from_millis(20));
    assert_eq!([short.step(), short.step()], [Duration::from_millis(20); 2]);
}
