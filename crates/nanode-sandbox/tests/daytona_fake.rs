//! The Daytona adapter against the fake Daytona in `nanode-fakes`.
//!
//! **Fake-only.** Every test here proves the adapter against the fake, not
//! against Daytona: no Daytona account has been used. Each test's name ends
//! in `_fake_only` to say so. The fake runs real processes (a sandbox is a
//! directory and a process group), and the daemon is a stand-in shell
//! script, `tests/fixtures/stand-in-nanoded.sh`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use nanode_fakes::daytona::{FakeDaytona, FakeDaytonaConfig, Fault};
use nanode_sandbox::daytona::{DaytonaConfig, DaytonaProvider, Deadlines, SandboxClass};
use nanode_sandbox::{
    BOOT_FILE_PATH, BootFile, ExecSpec, Isolation, PauseKind, ProviderCheckHooks, ProviderError,
    ResumeOutcome, SandboxProvider, SandboxRef, SandboxSpec, SandboxState, sandbox_key, standard_labels,
};
use tokio::time::Instant;
use url::Url;
use uuid::Uuid;

const AGENT: &str = "agent";

fn stand_in_daemon() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stand-in-nanoded.sh")
}

struct Env {
    fake: FakeDaytona,
    p: DaytonaProvider,
}

impl Env {
    async fn new() -> Self {
        Self::with(|_| {}, |_| {}).await
    }

    async fn with(
        fake_cfg: impl FnOnce(&mut FakeDaytonaConfig),
        cfg: impl FnOnce(&mut DaytonaConfig),
    ) -> Self {
        let mut fc = FakeDaytonaConfig {
            daemon_bin: Some(stand_in_daemon()),
            transition: Duration::from_millis(100),
            destroyed_linger: Duration::from_millis(100),
            ..FakeDaytonaConfig::default()
        };
        fake_cfg(&mut fc);
        let fake = FakeDaytona::start(fc).await.expect("fake starts");
        let p = DaytonaProvider::new(provider_config(&fake, cfg)).expect("adapter builds");
        Self { fake, p }
    }

    /// Another adapter value over the same fake.
    fn provider(&self, cfg: impl FnOnce(&mut DaytonaConfig)) -> DaytonaProvider {
        DaytonaProvider::new(provider_config(&self.fake, cfg)).expect("adapter builds")
    }

    async fn create(&self) -> SandboxRef {
        self.p.create(&spec("nanode")).await.expect("create")
    }

    async fn sh(&self, sb: &SandboxRef, script: &str) -> (i32, String) {
        let out = self
            .p
            .exec(sb, &exec(&["sh", "-c", script], None))
            .await
            .expect("exec");
        (out.exit_code, String::from_utf8_lossy(&out.output).into_owned())
    }

    async fn finish(self) {
        self.fake.shutdown().await;
    }
}

fn provider_config(fake: &FakeDaytona, cfg: impl FnOnce(&mut DaytonaConfig)) -> DaytonaConfig {
    let mut c = DaytonaConfig::new(fake.api_url(), fake.api_key());
    c.agent_user = AGENT.into();
    c.poll_interval = Duration::from_millis(20);
    c.deadlines = Deadlines {
        request: Duration::from_secs(10),
        create: Duration::from_secs(60),
        lifecycle: Duration::from_secs(60),
        exec_margin: Duration::from_secs(10),
    };
    c.snapshots = BTreeMap::from([
        image("nanode", "nanode-vm"),
        image("container", "nanode-ctr"),
        image("old", "nanode-old"),
    ]);
    cfg(&mut c);
    c
}

fn image(name: &str, snapshot: &str) -> (String, BTreeMap<String, String>) {
    (
        name.into(),
        BTreeMap::from([("medium".to_owned(), snapshot.to_owned())]),
    )
}

fn spec(image: &str) -> SandboxSpec {
    let thread = Uuid::new_v4();
    let key = sandbox_key(thread, 1);
    SandboxSpec {
        labels: standard_labels(thread, 1, &key, "test"),
        key,
        image: image.into(),
        size: "medium".into(),
        region: None,
    }
}

fn boot() -> BootFile {
    BootFile {
        control_url: Url::parse("http://127.0.0.1:9/").expect("url"),
        boot_token: format!("nanode-dummy-boot-{}", Uuid::new_v4().simple()),
        thread_id: Uuid::new_v4(),
    }
}

fn exec(argv: &[&str], user: Option<&str>) -> ExecSpec {
    ExecSpec {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        user: user.map(str::to_owned),
        timeout: Duration::from_secs(20),
    }
}

/// Polls `check` until it holds, for at most 30 seconds.
async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The single-letter state of a process in `/proc`, if it exists.
fn proc_state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // "pid (comm) S …": the state follows the last ')'.
    stat.rsplit_once(')')?.1.trim_start().chars().next()
}

/// Live daemon commands in the fake's `nanode` session.
fn live_daemons(fake: &FakeDaytona, id: &str) -> usize {
    fake.sandbox(id)
        .and_then(|v| v.sessions.get("nanode").cloned())
        .map(|cmds| cmds.iter().filter(|(_, exit)| exit.is_none()).count())
        .unwrap_or(0)
}

fn no_proxy_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().expect("client")
}

/// The names in a sandbox directory, sorted.
fn dir_names(env: &Env, sb: &SandboxRef, path: &str) -> Vec<String> {
    let dir = env.fake.host_path(&sb.id, path).expect("path");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A download of `path` through the toolbox, which acts as the sandbox's
/// user, is refused.
async fn assert_toolbox_cannot_read(env: &Env, sb: &SandboxRef, path: &str) {
    let r = no_proxy_client()
        .get(format!("{}toolbox/{}/files/download", env.fake.base_url(), sb.id))
        .query(&[("path", path)])
        .bearer_auth(env.fake.api_key())
        .send()
        .await
        .expect("download");
    assert_eq!(r.status(), 403, "the sandbox's user read {path}");
}

/// The mode bits of a sandbox path.
fn mode(env: &Env, sb: &SandboxRef, path: &str) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(env.fake.host_path(&sb.id, path).expect("path"))
        .expect("metadata")
        .permissions()
        .mode()
        & 0o7777
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_is_idempotent_under_two_concurrent_calls_fake_only() {
    let env = Env::new().await;
    let s = spec("nanode");
    let (a, b) = tokio::join!(env.p.create(&s), env.p.create(&s));
    let (a, b) = (a.expect("first create"), b.expect("second create"));
    assert_eq!(a, b);
    assert_eq!(env.fake.sandbox_count(), 1);
    assert_eq!(env.p.get(&a).await.expect("get").state, SandboxState::Running);
    // And a third, later call with the same key finds it again.
    assert_eq!(env.p.create(&s).await.expect("third create"), a);
    assert_eq!(env.fake.sandbox_count(), 1);
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_sends_timers_off_and_they_read_back_fake_only() {
    let env = Env::new().await;
    let s = spec("nanode");
    let sb = env.p.create(&s).await.expect("create");
    let v = env.fake.sandbox(&sb.id).expect("in fake");
    assert_eq!((v.auto_stop, v.auto_pause, v.auto_delete), (0, 0, -1));
    assert_eq!(v.name, s.key);
    assert_eq!(v.labels, s.labels);
    assert_eq!(v.user, AGENT);
    assert_eq!(v.snapshot, "nanode-vm");
    assert!(env.p.timers_off(&sb).await.expect("timers"));
    let info = env.p.get(&sb).await.expect("get");
    assert_eq!(info.labels, s.labels);
    assert!(info.created_at.is_some());

    // A timer turned on behind the adapter's back reads back as on.
    let url = format!("{}/sandbox/{}/autostop/15", env.fake.api_url(), sb.id);
    let r = no_proxy_client()
        .post(url)
        .bearer_auth(env.fake.api_key())
        .send()
        .await
        .expect("setter");
    assert!(r.status().is_success());
    assert!(!env.p.timers_off(&sb).await.expect("timers"));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_table_rows_through_the_fake_fake_only() {
    use SandboxState::*;
    let env = Env::new().await;
    let sb = env.create().await;
    let rows: &[(&str, bool, SandboxState)] = &[
        ("creating", false, Starting),
        ("pulling_snapshot", false, Starting),
        ("pending_build", false, Starting),
        ("building_snapshot", false, Starting),
        ("starting", false, Starting),
        ("restoring", false, Starting),
        ("resuming", false, Starting),
        ("started", false, Running),
        ("resizing", false, Running),
        ("snapshotting", false, Running),
        ("forking", false, Running),
        ("pausing", false, Pausing),
        ("paused", false, Paused),
        ("stopping", false, Stopped),
        ("stopped", false, Stopped),
        ("archiving", false, Stopped),
        ("archived", false, Stopped),
        ("destroying", false, Destroying),
        ("error", true, Error { recoverable: true }),
        ("error", false, Error { recoverable: false }),
        ("build_failed", false, Error { recoverable: false }),
        ("unknown", false, Unknown),
        ("a_state_from_the_future", false, Unknown),
    ];
    for (daytona, recoverable, want) in rows {
        assert!(env.fake.force_state(&sb.id, daytona, *recoverable));
        let got = env.p.get(&sb).await.expect("get").state;
        assert_eq!(got, *want, "daytona state {daytona}");
    }
    assert!(env.fake.force_state(&sb.id, "destroyed", false));
    assert_eq!(env.p.get(&sb).await, Err(ProviderError::NotFound));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn error_table_rows_through_the_fake_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    let rows: &[(u16, ProviderError)] = &[
        (409, ProviderError::Transient { retry_after: None }),
        (500, ProviderError::Transient { retry_after: None }),
        (502, ProviderError::Transient { retry_after: None }),
        (503, ProviderError::Transient { retry_after: None }),
        (404, ProviderError::NotFound),
        (422, ProviderError::Unsupported),
    ];
    for (status, want) in rows {
        env.fake.fail(Fault::status(*status, 1).path("/api/sandbox/"));
        assert_eq!(env.p.get(&sb).await.as_ref().err(), Some(want), "status {status}");
    }
    env.fake.fail(
        Fault::status(400, 1)
            .path("/api/sandbox/")
            .message("Something else is wrong"),
    );
    assert!(matches!(env.p.get(&sb).await, Err(ProviderError::Fatal { .. })));

    // A wrong key is 401, which is not worth retrying.
    let wrong = env.provider(|c| c.api_key = "nanode-dummy-wrong".into());
    assert!(matches!(wrong.get(&sb).await, Err(ProviderError::Fatal { .. })));
    // Nothing scripted is left over: a plain get works.
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Running);
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limit_with_retry_after_becomes_transient_with_that_delay_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    env.fake.set_retry_after(7);
    env.fake.fail_next(1, 429);
    assert_eq!(
        env.p.get(&sb).await,
        Err(ProviderError::Transient {
            retry_after: Some(Duration::from_secs(7))
        })
    );
    // A long operation hands the hint up when it cannot wait that long.
    let short = env.provider(|c| c.deadlines.lifecycle = Duration::from_secs(2));
    env.fake.fail(Fault::status(429, 1).method("POST").path("/pause"));
    assert_eq!(
        short.pause(&sb).await,
        Err(ProviderError::Transient {
            retry_after: Some(Duration::from_secs(7))
        })
    );
    // And waits it out when it can.
    env.fake.set_retry_after(1);
    env.fake.fail(Fault::status(429, 1).method("POST").path("/pause"));
    assert_eq!(env.p.pause(&sb).await, Ok(PauseKind::Memory));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_and_resume_report_memory_and_a_process_survives_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    env.p.start_daemon(&sb, &boot()).await.expect("start daemon");
    let (code, _) = env.sh(&sb, "sleep 1000 >/dev/null 2>&1 & echo $! > bg.pid").await;
    assert_eq!(code, 0);
    let (_, pid) = env.sh(&sb, "cat bg.pid").await;
    let pid: u32 = pid.trim().parse().expect("pid");
    assert!(matches!(proc_state(pid), Some('S' | 'R')));

    assert_eq!(env.p.pause(&sb).await, Ok(PauseKind::Memory));
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Paused);
    assert_eq!(proc_state(pid), Some('T'), "the process is stopped while paused");
    // Pause is idempotent.
    assert_eq!(env.p.pause(&sb).await, Ok(PauseKind::Memory));

    assert_eq!(env.p.resume(&sb, &boot()).await, Ok(ResumeOutcome::Memory));
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Running);
    assert!(
        matches!(proc_state(pid), Some('S' | 'R')),
        "the process runs again"
    );
    let (code, _) = env.sh(&sb, &format!("kill -0 {pid}")).await;
    assert_eq!(code, 0);
    // The daemon survived too and was not started again.
    assert_eq!(live_daemons(&env.fake, &sb.id), 1);
    assert_eq!(env.fake.count("session_exec"), 1);
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_then_resume_reports_restarted_and_starts_the_daemon_again_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    env.p.start_daemon(&sb, &boot()).await.expect("start daemon");
    eventually("the stand-in daemon to run", || {
        env.fake
            .host_path(&sb.id, "/var/lib/nanode/stand-in-daemon.log")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|s| s.lines().count() == 1)
    })
    .await;
    let (_, pid) = env.sh(&sb, "sleep 1000 >/dev/null 2>&1 & echo $!").await;
    let pid: u32 = pid.trim().parse().expect("pid");

    env.p.force_stop(&sb).await.expect("force stop");
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Stopped);
    eventually(
        "the process to die with the machine",
        || !matches!(proc_state(pid), Some(s) if s != 'Z'),
    )
    .await;

    let fresh = boot();
    assert_eq!(env.p.resume(&sb, &fresh).await, Ok(ResumeOutcome::Restarted));
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Running);
    assert_eq!(live_daemons(&env.fake, &sb.id), 1);
    assert_eq!(env.fake.count("session_exec"), 2);
    eventually("the daemon to run again", || {
        env.fake
            .host_path(&sb.id, "/var/lib/nanode/stand-in-daemon.log")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|s| s.lines().count() == 2)
    })
    .await;
    let written =
        std::fs::read(env.fake.host_path(&sb.id, BOOT_FILE_PATH).expect("path")).expect("boot file");
    let written: BootFile = serde_json::from_slice(&written).expect("boot json");
    assert_eq!(written, fresh);
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_daemon_is_idempotent_and_writes_a_private_boot_file_fake_only() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new().await;
    let sb = env.create().await;
    let first = boot();
    env.p.start_daemon(&sb, &first).await.expect("first start");
    let second = boot();
    env.p.start_daemon(&sb, &second).await.expect("second start");
    assert_eq!(live_daemons(&env.fake, &sb.id), 1);
    assert_eq!(env.fake.count("session_exec"), 1);

    let file = env.fake.host_path(&sb.id, BOOT_FILE_PATH).expect("path");
    let mode = std::fs::metadata(&file).expect("boot file").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let dir_mode = std::fs::metadata(file.parent().expect("dir"))
        .expect("dir")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
    // Root's, in root's 0700 directory (the contract's /run/nanode).
    assert_eq!(
        env.fake.file_owner(&sb.id, BOOT_FILE_PATH).as_deref(),
        Some("root")
    );
    assert_eq!(
        env.fake.file_owner(&sb.id, "/run/nanode").as_deref(),
        Some("root")
    );
    let written: BootFile = serde_json::from_slice(&std::fs::read(&file).expect("read")).expect("json");
    assert_eq!(written, second, "the second call refreshed the file");
    // Each write was staged and moved into place; nothing is left behind,
    // neither a temporary name beside the file nor a staging directory.
    assert_eq!(dir_names(&env, &sb, "/run/nanode"), ["boot.json"]);
    assert!(dir_names(&env, &sb, "/dev/shm").is_empty());
    // The sandbox's own user, which the file API acts as, cannot read it.
    assert_toolbox_cannot_read(&env, &sb, BOOT_FILE_PATH).await;

    // The daemon was started as root, through sudo since the sandbox's
    // user is not root, with the boot-file path, and asked to refuse the
    // cloud metadata addresses, which Daytona does not block, and to close
    // Daytona's own daemon's ports to the agent (H2).
    let session = env.fake.sandbox(&sb.id).expect("sandbox").sessions["nanode"].clone();
    assert_eq!(
        session[0].0,
        "sudo -n /usr/bin/env NANODE_FIREWALL=metadata NANODE_FIREWALL_CLOSED_PORTS=2280,22220,22222,33333 \
         /opt/nanode/bin/nanoded --boot-file /run/nanode/boot.json"
    );

    // Not on a machine that is not running.
    env.p.pause(&sb).await.expect("pause");
    assert!(matches!(
        env.p.start_daemon(&sb, &boot()).await,
        Err(ProviderError::Fatal { .. })
    ));
    env.finish().await;
}

/// The toolbox's file API acts as the sandbox's user, which is not root
/// (as on the real service, where the first real thread failed with
/// "mkdir /run/nanode: permission denied"). The boot file is staged in a
/// directory of that user's own and installed by root through `sudo`;
/// the result is root's alone, in root's 0700 directory, whether the
/// sandbox's user is root or not, and the same steps serve both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_boot_file_is_installed_by_root_when_the_toolbox_user_is_not_root_fake_only() {
    for user in [AGENT, "root"] {
        let env = Env::with(|_| {}, |c| c.agent_user = user.into()).await;
        let sb = env.create().await;
        assert_eq!(env.fake.sandbox(&sb.id).expect("sandbox").user, user);
        let first = boot();
        env.p.start_daemon(&sb, &first).await.expect("start daemon");
        assert_eq!(
            env.fake.file_owner(&sb.id, "/run/nanode").as_deref(),
            Some("root")
        );
        assert_eq!(
            env.fake.file_owner(&sb.id, BOOT_FILE_PATH).as_deref(),
            Some("root")
        );
        assert_eq!(mode(&env, &sb, "/run/nanode"), 0o700, "{user}");
        assert_eq!(mode(&env, &sb, BOOT_FILE_PATH), 0o600, "{user}");
        assert_eq!(dir_names(&env, &sb, "/run/nanode"), ["boot.json"]);
        assert!(dir_names(&env, &sb, "/dev/shm").is_empty(), "{user}");
        let written: BootFile = serde_json::from_slice(
            &std::fs::read(env.fake.host_path(&sb.id, BOOT_FILE_PATH).expect("path")).expect("read"),
        )
        .expect("json");
        assert_eq!(written, first);
        // Two commands (make the staging directory, install as root) and
        // one upload; the old file calls are not used.
        assert_eq!(env.fake.count("execute"), 2);
        assert_eq!(env.fake.count("files.move"), 0);
        if user != "root" {
            assert_toolbox_cannot_read(&env, &sb, BOOT_FILE_PATH).await;
        }
        // The daemon is started as root: through sudo only when needed.
        let session = env.fake.sandbox(&sb.id).expect("sandbox").sessions["nanode"].clone();
        assert_eq!(
            session[0].0.starts_with("sudo -n "),
            user != "root",
            "{}",
            session[0].0
        );
        env.finish().await;
    }
}

/// Root refuses a `/run/nanode` that is not a directory of its own (a
/// file, or a symlink that could send the token elsewhere), and the
/// staged copy is removed when the install fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_boot_directory_that_is_not_a_directory_is_refused_and_nothing_is_left_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    for (setup, undo) in [
        (
            "sudo -n sh -c 'echo x > /run/nanode'",
            "sudo -n rm -f /run/nanode",
        ),
        ("sudo -n ln -s /tmp /run/nanode", "sudo -n rm -f /run/nanode"),
    ] {
        assert_eq!(env.sh(&sb, setup).await.0, 0, "{setup}");
        match env.p.start_daemon(&sb, &boot()).await {
            Err(ProviderError::Fatal { message }) => {
                assert!(message.contains("not a directory"), "{setup}: {message}");
                assert!(!message.contains("nanode-dummy-boot"), "{message}");
            }
            other => panic!("{setup}: expected Fatal, got {other:?}"),
        }
        assert!(dir_names(&env, &sb, "/dev/shm").is_empty(), "{setup}");
        assert!(dir_names(&env, &sb, "/tmp").is_empty(), "{setup}");
        assert_eq!(env.sh(&sb, undo).await.0, 0);
    }
    assert_eq!(live_daemons(&env.fake, &sb.id), 0);
    env.p
        .start_daemon(&sb, &boot())
        .await
        .expect("start once it is fixed");
    env.finish().await;
}

/// A toolbox 404 names a missing file, folder or session; it used to be
/// reported as the machine being gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_toolbox_404_is_not_found_only_when_the_sandbox_is_gone_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    // start_daemon's boot file goes through both a command and an upload.
    for (path, through_exec) in [
        ("/files/upload-v2", false),
        ("/process/execute", false),
        ("/process/execute", true),
    ] {
        env.fake
            .fail(Fault::status(404, 1).path(path).message("file not found"));
        let r = if through_exec {
            env.p.exec(&sb, &exec(&["true"], None)).await.map(|_| ())
        } else {
            env.p.start_daemon(&sb, &boot()).await
        };
        env.fake.clear_faults();
        match r {
            Err(ProviderError::Fatal { message }) => assert!(message.contains("404"), "{path}: {message}"),
            other => panic!("{path}: expected Fatal, got {other:?}"),
        }
    }
    // A failed upload left no staged copy behind.
    assert!(dir_names(&env, &sb, "/dev/shm").is_empty());
    // The boot file is still written once nothing fails.
    env.p.start_daemon(&sb, &boot()).await.expect("start");
    // Gone for real: the toolbox's 404 is now NotFound.
    assert!(env.fake.lose(&sb.id));
    assert_eq!(
        env.p.exec(&sb, &exec(&["true"], None)).await.err(),
        Some(ProviderError::NotFound)
    );
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_never_resumes_and_fails_on_a_paused_machine_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    env.p.pause(&sb).await.expect("pause");
    let starts = env.fake.count("start");
    let r = env.p.exec(&sb, &exec(&["true"], None)).await;
    assert!(matches!(r, Err(ProviderError::Fatal { .. })), "{r:?}");
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Paused);
    assert_eq!(env.fake.count("start"), starts);
    assert_eq!(env.fake.count("execute"), 0);
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_runs_as_the_default_and_the_agent_user_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    let out = env
        .p
        .exec(&sb, &exec(&["printenv", "USER"], None))
        .await
        .expect("exec");
    assert_eq!(String::from_utf8_lossy(&out.output).trim(), AGENT);
    let out = env
        .p
        .exec(&sb, &exec(&["printenv", "USER"], Some("someone-else")))
        .await
        .expect("exec as user");
    assert_eq!(out.exit_code, 0);
    assert_eq!(String::from_utf8_lossy(&out.output).trim(), "someone-else");

    // Exit codes and output come back; arguments arrive byte for byte.
    let (code, out) = env.sh(&sb, "echo out; echo err >&2; exit 3").await;
    assert_eq!(code, 3);
    assert!(out.contains("out") && out.contains("err"));
    let nasty = ["a b", "", "it's", "$HOME `id` $(id)", "new\nline", "; rm -rf / #"];
    let mut argv = vec!["printf", "[%s]"];
    argv.extend(nasty);
    let out = env.p.exec(&sb, &exec(&argv, Some(AGENT))).await.expect("exec");
    let want: String = nasty.iter().map(|a| format!("[{a}]")).collect();
    assert_eq!(String::from_utf8_lossy(&out.output), want);
    assert!(!out.truncated);
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_output_is_capped_and_a_timeout_is_reported_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    let out = env
        .p
        .exec(
            &sb,
            &exec(&["sh", "-c", "head -c 1100000 /dev/zero | tr '\\0' x"], None),
        )
        .await
        .expect("exec");
    assert!(out.truncated);
    assert_eq!(out.output.len(), nanode_sandbox::EXEC_OUTPUT_CAP);

    let started = Instant::now();
    let spec = ExecSpec {
        argv: vec!["sleep".into(), "30".into()],
        user: None,
        timeout: Duration::from_secs(1),
    };
    // A timeout is exit code 124, as the contract's `exec` row says.
    let out = env.p.exec(&sb, &spec).await.expect("a timeout is an answer");
    assert_eq!(out.exit_code, nanode_sandbox::EXEC_TIMEOUT_EXIT_CODE);
    assert_eq!(out.exit_code, 124);
    assert!(started.elapsed() < Duration::from_secs(20));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_pages_through_the_cursor_fake_only() {
    let env = Env::new().await;
    let mine = BTreeMap::from([
        ("nanode".to_owned(), "1".to_owned()),
        ("nanode-env".to_owned(), "t".to_owned()),
    ]);
    for i in 0..450 {
        env.fake.seed_record(&format!("mine-{i}"), mine.clone());
    }
    for i in 0..30 {
        env.fake.seed_record(&format!("other-{i}"), BTreeMap::new());
    }
    for i in 0..5 {
        let other_env = BTreeMap::from([
            ("nanode".to_owned(), "1".to_owned()),
            ("nanode-env".to_owned(), "prod".to_owned()),
        ]);
        env.fake.seed_record(&format!("prod-{i}"), other_env);
    }
    let lists = env.fake.count("list");
    let found = env.p.list(&mine).await.expect("list");
    assert_eq!(found.len(), 450);
    assert!(found.iter().all(|i| i.labels == mine));
    let ids: std::collections::BTreeSet<_> = found.iter().map(|i| i.sandbox.id.clone()).collect();
    assert_eq!(ids.len(), 450, "no duplicates across pages");
    assert_eq!(env.fake.count("list") - lists, 3, "200 + 200 + 50");

    // Any state: a paused and an errored machine are listed too.
    let s = spec("nanode");
    let sb = env.p.create(&s).await.expect("create");
    env.p.pause(&sb).await.expect("pause");
    let key_only = BTreeMap::from([("nanode-key".to_owned(), s.key.clone())]);
    let found = env.p.list(&key_only).await.expect("list");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].state, SandboxState::Paused);
    env.fake.force_state(&sb.id, "error", false);
    assert_eq!(env.p.list(&key_only).await.expect("list").len(), 1);
    env.finish().await;
}

async fn serve_hello() -> nanode_fakes::serve::Served {
    let app = axum::Router::new().route("/", axum::routing::get(|| async { "hello from the sandbox" }));
    nanode_fakes::serve::serve_local(app).await.expect("serve")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expose_port_reaches_a_server_and_revoke_port_stops_it_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    // The fake's sandboxes share this machine's network, so a server the
    // test runs on 127.0.0.1 is a server "in the sandbox".
    let server = serve_hello().await;
    let port = server.addr().port();
    let before = chrono::Utc::now();
    let exposed = env
        .p
        .expose_port(&sb, port, Duration::from_secs(60))
        .await
        .expect("expose");
    assert!(exposed.expires_at > before);
    assert!(exposed.expires_at <= chrono::Utc::now() + chrono::Duration::seconds(60));
    let client = no_proxy_client();
    let r = client.get(exposed.url.clone()).send().await.expect("get");
    assert_eq!(r.status(), 200);
    assert_eq!(r.text().await.expect("body"), "hello from the sandbox");

    env.p.revoke_port(&sb, &exposed).await.expect("revoke");
    let r = client.get(exposed.url.clone()).send().await.expect("get");
    assert!(!r.status().is_success(), "revoked URL still answers");
    env.p
        .revoke_port(&sb, &exposed)
        .await
        .expect("revoke is idempotent");

    // A URL stops answering on its own when its ttl runs out.
    let short = env
        .p
        .expose_port(&sb, port, Duration::from_secs(1))
        .await
        .expect("expose");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let r = client.get(short.url.clone()).send().await.expect("get");
        if !r.status().is_success() {
            break;
        }
        assert!(Instant::now() < deadline, "the short URL never expired");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    server.shutdown().await;
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_vendors_own_ports_and_system_ports_are_not_exposed_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    let caps = env.p.capabilities();
    for port in [0, 80, 1023, 2280, 22220, 22222, 33333] {
        assert!(!caps.may_expose(port), "port {port} may be exposed");
        let refused = env.p.expose_port(&sb, port, Duration::from_secs(60)).await;
        assert!(
            matches!(refused, Err(ProviderError::Fatal { .. })),
            "port {port} was exposed"
        );
    }
    assert!(caps.may_expose(6080));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setters_answering_201_are_accepted_fake_only() {
    let env = Env::with(|f| f.setter_status = 201, |_| {}).await;
    let sb = env.create().await;
    let server = serve_hello().await;
    let exposed = env
        .p
        .expose_port(&sb, server.addr().port(), Duration::from_secs(60))
        .await
        .expect("expose");
    let r = no_proxy_client()
        .get(exposed.url.clone())
        .send()
        .await
        .expect("get");
    assert_eq!(r.status(), 200);
    env.p.revoke_port(&sb, &exposed).await.expect("revoke with 201");
    let r = no_proxy_client()
        .get(exposed.url.clone())
        .send()
        .await
        .expect("get");
    assert!(!r.status().is_success());
    server.shutdown().await;
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destroy_is_idempotent_and_then_everything_is_not_found_fake_only() {
    let env = Env::new().await;
    let s = spec("nanode");
    let sb = env.p.create(&s).await.expect("create");
    env.p.start_daemon(&sb, &boot()).await.expect("daemon");
    let dir = env.fake.sandbox(&sb.id).and_then(|v| v.dir).expect("dir");
    env.p.destroy(&sb).await.expect("destroy");
    env.p.destroy(&sb).await.expect("destroy again");
    assert_eq!(env.p.get(&sb).await, Err(ProviderError::NotFound));
    assert_eq!(env.p.resume(&sb, &boot()).await, Err(ProviderError::NotFound));
    assert_eq!(env.p.pause(&sb).await, Err(ProviderError::NotFound));
    let key_only = BTreeMap::from([("nanode-key".to_owned(), s.key.clone())]);
    assert!(env.p.list(&key_only).await.expect("list").is_empty());
    assert!(!dir.exists(), "the disk went with it");
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_sandbox_is_not_found_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    assert!(env.fake.lose(&sb.id));
    assert_eq!(env.p.get(&sb).await, Err(ProviderError::NotFound));
    assert_eq!(env.p.pause(&sb).await, Err(ProviderError::NotFound));
    assert_eq!(env.p.resume(&sb, &boot()).await, Err(ProviderError::NotFound));
    assert_eq!(
        env.p.exec(&sb, &exec(&["true"], None)).await,
        Err(ProviderError::NotFound)
    );
    assert_eq!(env.p.force_stop(&sb).await, Err(ProviderError::NotFound));
    env.p.destroy(&sb).await.expect("destroying the lost is fine");
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exhausted_pool_is_capacity_fake_only() {
    let env = Env::new().await;
    env.fake.set_quota_exhausted(true);
    assert_eq!(env.p.create(&spec("nanode")).await, Err(ProviderError::Capacity));
    assert_eq!(env.fake.sandbox_count(), 0);
    env.fake.set_quota_exhausted(false);
    env.create().await;
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inactive_snapshot_is_activated_once_fake_only() {
    let env = Env::new().await;
    let sb = env
        .p
        .create(&spec("old"))
        .await
        .expect("create from an inactive snapshot");
    assert_eq!(env.fake.count("activate:nanode-old"), 1);
    assert_eq!(env.fake.sandbox(&sb.id).expect("sandbox").snapshot, "nanode-old");
    // Inactive again, and activation does not help: one try, then Fatal.
    env.fake.add_snapshot("nanode-old", "linux-vm", "inactive");
    env.fake.fail(
        Fault::status(400, 2)
            .method("POST")
            .path("/api/sandbox")
            .message("Snapshot nanode-old is inactive"),
    );
    let r = env.p.create(&spec("old")).await;
    assert!(matches!(r, Err(ProviderError::Fatal { .. })), "{r:?}");
    assert_eq!(env.fake.count("activate:nanode-old"), 2);
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_refuses_a_container_snapshot_and_activates_an_inactive_one_fake_only() {
    let env = Env::new().await;
    let only = |img: &'static str, snap: &'static str| {
        env.provider(move |c| c.snapshots = BTreeMap::from([image(img, snap)]))
    };
    only("nanode", "nanode-vm")
        .verify()
        .await
        .expect("a VM snapshot passes");
    match only("container", "nanode-ctr").verify().await {
        Err(ProviderError::Fatal { message }) => assert!(message.contains("linux-vm"), "{message}"),
        other => panic!("a container snapshot must be refused: {other:?}"),
    }
    assert!(matches!(
        only("nanode", "no-such-snapshot").verify().await,
        Err(ProviderError::Fatal { .. })
    ));
    only("old", "nanode-old")
        .verify()
        .await
        .expect("an inactive VM snapshot is activated");
    assert_eq!(env.fake.count("activate:nanode-old"), 1);
    // The default configuration (several images) fails as a whole on one bad snapshot.
    assert!(env.p.verify().await.is_err());
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_of_a_container_is_unsupported_fake_only() {
    let env = Env::new().await;
    let sb = env.p.create(&spec("container")).await.expect("create");
    assert_eq!(env.p.pause(&sb).await, Err(ProviderError::Unsupported));
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Running);
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pause_rolled_back_by_daytona_is_transient_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    env.fake.rollback_next_pause();
    assert_eq!(
        env.p.pause(&sb).await,
        Err(ProviderError::Transient { retry_after: None })
    );
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Running);
    // The processes were continued again: exec works.
    assert_eq!(env.sh(&sb, "true").await.0, 0);
    assert_eq!(env.p.pause(&sb).await, Ok(PauseKind::Memory));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_calls_wait_out_a_busy_sandbox_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    env.fake.fail(
        Fault::status(409, 2)
            .method("POST")
            .path("/pause")
            .message("Sandbox state change in progress"),
    );
    assert_eq!(env.p.pause(&sb).await, Ok(PauseKind::Memory));
    env.fake.fail(Fault::status(409, 2).method("POST").path("/start"));
    assert_eq!(
        env.p.resume(&sb, &boot()).await,
        Ok(ResumeOutcome::Restarted),
        "no daemon was running"
    );
    env.fake.fail(Fault::status(409, 2).method("DELETE"));
    env.p.destroy(&sb).await.expect("destroy");
    assert_eq!(env.p.get(&sb).await, Err(ProviderError::NotFound));
    env.finish().await;
}

/// A 400 that leaves the sandbox where it was is Daytona refusing the
/// action, not the state moving: it used to be posted again until the
/// lifecycle deadline and then reported as `Transient`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_lifecycle_call_is_fatal_with_daytonas_message_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    let p = env.provider(|c| c.deadlines.lifecycle = Duration::from_secs(20));
    // Every try is refused, as Daytona would.
    let refuse = |path: &str| {
        Fault::status(400, 10_000)
            .method("POST")
            .path(path)
            .message("Sandbox runner is unschedulable")
    };
    for (action, path) in [("pause", "/pause"), ("stop", "/stop")] {
        env.fake.fail(refuse(path));
        let started = Instant::now();
        let r = match action {
            "pause" => p.pause(&sb).await.map(|_| ()),
            _ => p.force_stop(&sb).await,
        };
        env.fake.clear_faults();
        match r {
            Err(ProviderError::Fatal { message }) => {
                assert!(message.contains("unschedulable"), "{action}: {message}");
                assert!(!message.contains(env.fake.api_key()), "{action}: {message}");
            }
            other => panic!("{action}: expected Fatal, got {other:?}"),
        }
        assert!(started.elapsed() < Duration::from_secs(10), "{action} looped");
    }
    assert_eq!(p.pause(&sb).await, Ok(PauseKind::Memory));
    env.fake.fail(refuse("/start"));
    let r = p.resume(&sb, &boot()).await;
    env.fake.clear_faults();
    match r {
        Err(ProviderError::Fatal { message }) => assert!(message.contains("unschedulable"), "{message}"),
        other => panic!("resume: expected Fatal, got {other:?}"),
    }
    // Once nothing refuses, the same sandbox resumes.
    assert_eq!(p.resume(&sb, &boot()).await, Ok(ResumeOutcome::Restarted));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_create_that_ends_in_error_is_fatal_fake_only() {
    let env = Env::new().await;
    env.fake.error_next_create("runner exploded");
    match env.p.create(&spec("nanode")).await {
        Err(ProviderError::Fatal { message }) => assert!(message.contains("runner exploded"), "{message}"),
        other => panic!("expected Fatal, got {other:?}"),
    }
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deadlines_are_honoured_when_the_fake_hangs_fake_only() {
    let env = Env::new().await;
    let sb = env.create().await;
    let quick = env.provider(|c| {
        c.deadlines.request = Duration::from_millis(500);
        c.deadlines.lifecycle = Duration::from_secs(2);
    });
    env.fake.fail(Fault::hang(1).method("GET").path("/api/sandbox/"));
    let started = Instant::now();
    assert_eq!(
        quick.get(&sb).await,
        Err(ProviderError::Transient { retry_after: None })
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "get took {:?}",
        started.elapsed()
    );

    // A long operation whose every poll hangs gives up at its own deadline.
    env.fake
        .fail(Fault::hang(1000).method("GET").path("/api/sandbox/"));
    let started = Instant::now();
    assert!(matches!(
        quick.pause(&sb).await,
        Err(ProviderError::Transient { .. })
    ));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "pause took {:?}",
        started.elapsed()
    );
    env.finish().await;
}

// ---- The container class (decision 0021) ----

/// An adapter configured with `DAYTONA_SANDBOX_CLASS=container`.
async fn container_env() -> Env {
    Env::with(|_| {}, |c| c.sandbox_class = SandboxClass::Container).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_takes_only_snapshots_of_the_configured_class_fake_only() {
    let env = container_env().await;
    let only = |class: SandboxClass, img: &'static str, snap: &'static str| {
        env.provider(move |c| {
            c.sandbox_class = class;
            c.snapshots = BTreeMap::from([image(img, snap)]);
        })
    };
    only(SandboxClass::Container, "container", "nanode-ctr")
        .verify()
        .await
        .expect("a container snapshot passes when containers are asked for");
    // Each direction of a mismatch is refused, naming both classes.
    for (asked, snap, found) in [
        (SandboxClass::Container, "nanode-vm", "linux-vm"),
        (SandboxClass::LinuxVm, "nanode-ctr", "container"),
    ] {
        match only(asked, "x", snap).verify().await {
            Err(ProviderError::Fatal { message }) => {
                assert!(message.contains(snap), "{message}");
                assert!(message.contains(&format!("class {found:?}")), "{message}");
                assert!(
                    message.contains(&format!("asks for {}", asked.as_str())),
                    "{message}"
                );
            }
            other => panic!("{snap} must be refused when {asked} is asked for: {other:?}"),
        }
    }
    // An inactive container snapshot is activated, as a VM one is.
    env.fake.add_snapshot("nanode-ctr-old", "container", "inactive");
    only(SandboxClass::Container, "container", "nanode-ctr-old")
        .verify()
        .await
        .expect("an inactive container snapshot is activated");
    assert_eq!(env.fake.count("activate:nanode-ctr-old"), 1);
    // The test configuration maps VM snapshots too: classes are never mixed.
    assert!(env.p.verify().await.is_err());
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_class_is_sent_only_its_own_timers_and_they_read_back_off_fake_only() {
    let env = container_env().await;
    let caps = env.p.capabilities();
    assert_eq!(caps.isolation, Isolation::Container);
    assert_eq!(caps.pause, Some(PauseKind::Disk));

    let sb = env.p.create(&spec("container")).await.expect("create");
    let v = env.fake.sandbox(&sb.id).expect("in fake");
    assert_eq!(v.class, "container");
    assert!(
        !v.create_fields.contains("autoPauseInterval"),
        "a VM-only field was sent for a container: {:?}",
        v.create_fields
    );
    assert!(v.create_fields.contains("autoArchiveInterval"));
    assert_eq!((v.auto_stop, v.auto_delete, v.auto_archive), (0, -1, 43200));
    assert!(env.p.timers_off(&sb).await.expect("timers"));

    // A timer changed behind the adapter's back reads back as on: auto-stop,
    // or an auto-archive shorter than the longest.
    let set = |what: &str, minutes: &str| {
        let url = format!("{}/sandbox/{}/{what}/{minutes}", env.fake.api_url(), sb.id);
        let key = env.fake.api_key().to_owned();
        async move {
            let r = no_proxy_client()
                .post(url)
                .bearer_auth(key)
                .send()
                .await
                .expect("setter");
            assert!(r.status().is_success());
        }
    };
    set("autostop", "15").await;
    assert!(!env.p.timers_off(&sb).await.expect("timers"));
    set("autostop", "0").await;
    set("autoarchive", "60").await;
    assert!(!env.p.timers_off(&sb).await.expect("timers"));
    set("autoarchive", "0").await;
    assert!(env.p.timers_off(&sb).await.expect("timers"));

    // And a VM is sent its auto-pause and no auto-archive, as before.
    let vm = env.provider(|_| {});
    let vm_sb = vm.create(&spec("nanode")).await.expect("create");
    let v = env.fake.sandbox(&vm_sb.id).expect("in fake");
    assert!(v.create_fields.contains("autoPauseInterval"));
    assert!(!v.create_fields.contains("autoArchiveInterval"));
    env.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_container_is_stopped_for_pause_and_restarted_on_resume_fake_only() {
    let env = container_env().await;
    let sb = env.p.create(&spec("container")).await.expect("create");
    env.p.start_daemon(&sb, &boot()).await.expect("start daemon");
    eventually("the stand-in daemon to run", || {
        env.fake
            .host_path(&sb.id, "/var/lib/nanode/stand-in-daemon.log")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|s| s.lines().count() == 1)
    })
    .await;
    let (code, _) = env.sh(&sb, "echo kept > marker.txt").await;
    assert_eq!(code, 0);
    let (_, pid) = env.sh(&sb, "sleep 1000 >/dev/null 2>&1 & echo $!").await;
    let pid: u32 = pid.trim().parse().expect("pid");

    assert_eq!(env.p.pause(&sb).await, Ok(PauseKind::Disk));
    assert_eq!(
        env.fake.count("pause"),
        0,
        "Daytona's pause was called for a container"
    );
    assert_eq!(env.fake.count("stop"), 1);
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Stopped);
    eventually(
        "the process to die with the stop",
        || !matches!(proc_state(pid), Some(s) if s != 'Z'),
    )
    .await;
    // Idempotent: a stopped container is left as it is.
    assert_eq!(env.p.pause(&sb).await, Ok(PauseKind::Disk));
    assert_eq!(env.fake.count("stop"), 1);
    assert_eq!(env.fake.count("pause"), 0);
    // Nothing resumes it but `resume`.
    let r = env.p.exec(&sb, &exec(&["true"], None)).await;
    assert!(matches!(r, Err(ProviderError::Fatal { .. })), "{r:?}");
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Stopped);

    let fresh = boot();
    assert_eq!(env.p.resume(&sb, &fresh).await, Ok(ResumeOutcome::Restarted));
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Running);
    assert_eq!(env.fake.count("start"), 1);
    assert_eq!(env.fake.count("pause"), 0);
    // The disk was kept; the daemon was started again with the new file.
    let (code, text) = env.sh(&sb, "cat marker.txt").await;
    assert_eq!((code, text.trim()), (0, "kept"));
    assert_eq!(live_daemons(&env.fake, &sb.id), 1);
    assert_eq!(env.fake.count("session_exec"), 2);
    eventually("the daemon to run again", || {
        env.fake
            .host_path(&sb.id, "/var/lib/nanode/stand-in-daemon.log")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|s| s.lines().count() == 2)
    })
    .await;
    let written =
        std::fs::read(env.fake.host_path(&sb.id, BOOT_FILE_PATH).expect("path")).expect("boot file");
    let written: BootFile = serde_json::from_slice(&written).expect("boot json");
    assert_eq!(written, fresh);

    // The provider check's stop hook still stops it too.
    env.p.force_stop(&sb).await.expect("force stop");
    assert_eq!(env.p.get(&sb).await.expect("get").state, SandboxState::Stopped);
    assert_eq!(env.fake.count("pause"), 0);
    env.finish().await;
}
