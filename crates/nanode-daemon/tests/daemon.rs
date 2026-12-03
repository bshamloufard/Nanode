//! The real `nanoded` binary against the provider check's control plane:
//! boot file, environment, session token, close codes, single instance.

use std::collections::HashSet;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use nanode_provider_check::control_plane::ControlPlane;
use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;
use tokio::net::TcpListener;
use tokio::process::{Child, Command};
use tokio::time::Instant;
use uuid::Uuid;

/// Generous: the machine running the tests may be busy.
const DEADLINE: Duration = Duration::from_secs(60);

/// A control plane, a `NANODE_HOME` and a boot-file path in a temporary
/// directory. On a failing test it prints the daemons' logs.
struct Env {
    cp: ControlPlane,
    thread: Uuid,
    home: PathBuf,
    boot: PathBuf,
    tmp: tempfile::TempDir,
    spawned: usize,
}

impl Env {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().expect("temporary directory");
        let thread = Uuid::new_v4();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let cp = ControlPlane::serve(listener, thread).expect("serve");
        std::fs::create_dir_all(tmp.path().join("run/nanode")).expect("boot dir");
        Self {
            cp,
            thread,
            home: tmp.path().join("home"),
            boot: tmp.path().join("run/nanode/boot.json"),
            tmp,
            spawned: 0,
        }
    }

    fn write_boot(&self, token: &str) {
        let body = serde_json::json!({
            "control_url": format!("http://{}", self.cp.local_addr()),
            "boot_token": token,
            "thread_id": self.thread,
        });
        let tmp = self.boot.with_extension("tmp");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .expect("boot file");
        std::io::Write::write_all(&mut file, body.to_string().as_bytes()).expect("write");
        std::fs::rename(&tmp, &self.boot).expect("rename");
    }

    fn session_token_file(&self) -> PathBuf {
        self.home.join("run/session_token")
    }

    fn spawn(&mut self, extra_env: &[(&str, &str)]) -> Daemon {
        self.spawned += 1;
        let log = std::fs::File::create(self.tmp.path().join(format!("daemon-{}.log", self.spawned)))
            .expect("log file");
        let log_err = log.try_clone().expect("log file");
        let child = Command::new(env!("CARGO_BIN_EXE_nanoded"))
            .arg("--boot-file")
            .arg(&self.boot)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("NANODE_HOME", &self.home)
            .env("RUST_LOG", "debug")
            .envs(extra_env.iter().copied())
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err)
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .expect("spawn nanoded");
        let pid = i32::try_from(child.id().expect("pid")).expect("pid fits");
        Daemon { child, pid }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if std::thread::panicking() {
            for n in 1..=self.spawned {
                let log = std::fs::read_to_string(self.tmp.path().join(format!("daemon-{n}.log")));
                eprintln!("---- daemon {n} log ----\n{}", log.unwrap_or_default());
            }
        }
    }
}

/// A running `nanoded`. Dropping it kills its whole process group.
struct Daemon {
    child: Child,
    pid: i32,
}

impl Daemon {
    async fn exit_within(&mut self, timeout: Duration) -> Option<ExitStatus> {
        tokio::time::timeout(timeout, self.child.wait())
            .await
            .ok()
            .and_then(Result::ok)
    }

    fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = killpg(Pid::from_raw(self.pid), Signal::SIGKILL);
    }
}

async fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + DEADLINE;
    while Instant::now() < until {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    condition()
}

#[tokio::test]
async fn boot_file_is_deleted_and_the_session_token_saved() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let _d = e.spawn(&[]);

    let hello = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert_eq!(hello.start, "fresh");
    assert_eq!(hello.bearer, "nanode-dummy-boot-1");
    assert_eq!(hello.message["protocol"], 1);
    assert!(!e.boot.exists(), "the boot file is deleted once read");

    // `status` confirms the save, so the file holds the new token by then.
    assert!(
        e.cp.wait_for_status(hello.conn, DEADLINE).await,
        "status after welcome"
    );
    let saved = std::fs::read_to_string(e.session_token_file()).expect("session token");
    assert_eq!(saved, hello.session_token);
    let mode = std::fs::metadata(e.session_token_file())
        .expect("meta")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn hello_and_status_parse_as_nanode_proto() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let _d = e.spawn(&[]);
    // The control plane reads frames with nanode-proto's types and closes a
    // connection whose frame does not parse, so a hello is recorded only if
    // it parsed.
    let hello = e.cp.wait_for_hello(0, DEADLINE).await;
    assert_eq!(e.cp.violations(), Vec::<String>::new());
    let hello = hello.expect("a hello that parses");
    assert!(e.cp.wait_for_status(hello.conn, DEADLINE).await);
    assert_eq!(e.cp.violations(), Vec::<String>::new());
    // No Pi is installed for these tests: the version is unknown.
    assert_eq!(
        hello.message["harness"],
        serde_json::json!({"name": "pi", "version": ""})
    );
    assert!(hello.message.get("turn_id").is_none(), "absent, never null");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_environment_is_scrubbed_of_nanode_variables() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let d = e.spawn(&[("NANODE_EXTRA", "nanode-dummy-secret"), ("KEEP_ME", "1")]);
    e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");

    let environ = std::fs::read(format!("/proc/{}/environ", d.pid)).expect("environ");
    let vars: Vec<String> = environ
        .split(|b| *b == 0)
        .filter(|v| !v.is_empty())
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .collect();
    assert!(vars.iter().all(|v| !v.starts_with("NANODE_")), "{vars:?}");
    assert!(
        vars.iter().any(|v| v == "KEEP_ME=1"),
        "other variables are kept: {vars:?}"
    );
    let cmdline = std::fs::read(format!("/proc/{}/cmdline", d.pid)).expect("cmdline");
    assert!(
        !String::from_utf8_lossy(&cmdline).contains("nanode-dummy"),
        "no token on the command line"
    );
}

#[tokio::test]
async fn a_reconnect_uses_the_session_token_and_says_resumed() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let _d = e.spawn(&[]);
    let first = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(first.conn, DEADLINE).await);

    e.cp.close_all(1001);
    let second = e.cp.wait_for_hello(1, DEADLINE).await.expect("second hello");
    assert_eq!(second.bearer, first.session_token);
    assert_eq!(second.start, "resumed");
    assert_eq!(second.boot_id, first.boot_id);
    assert!(e.cp.wait_for_status(second.conn, DEADLINE).await);
    assert_eq!(
        std::fs::read_to_string(e.session_token_file()).expect("token"),
        second.session_token,
        "the token rotates on every connect"
    );
}

#[tokio::test]
async fn close_4401_falls_back_to_a_new_boot_file() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let _d = e.spawn(&[]);
    let first = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(first.conn, DEADLINE).await);

    // The session token stops working (a VM paused past its life).
    e.cp.set_accepted_tokens(Some(HashSet::from(["nanode-dummy-boot-2".to_owned()])));
    e.cp.close_all(1001);
    assert!(
        e.cp.wait_for_refusals(1, DEADLINE).await,
        "the session token is refused with 4401"
    );

    // The adapter delivers a fresh boot file, as resume does.
    e.write_boot("nanode-dummy-boot-2");
    let second =
        e.cp.wait_for_hello(1, DEADLINE)
            .await
            .expect("hello with the boot token");
    assert_eq!(second.bearer, "nanode-dummy-boot-2");
    assert_eq!(second.boot_id, first.boot_id);
    assert_eq!(second.start, "resumed");
    assert!(!e.boot.exists(), "the new boot file is deleted too");
}

#[tokio::test]
async fn close_4409_on_the_connection_in_use_reconnects() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let mut d = e.spawn(&[]);
    let first = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(first.conn, DEADLINE).await);

    // The daemon holds one connection at a time, so a 4409 always closes
    // the one in use: it reconnects as after any other drop.
    e.cp.close_all(4409);
    let second =
        e.cp.wait_for_hello(1, DEADLINE)
            .await
            .expect("the daemon reconnects after 4409");
    assert_eq!(second.bearer, first.session_token);
    assert_eq!(second.boot_id, first.boot_id);
    assert_eq!(second.start, "resumed");
    assert!(d.running());
}

#[tokio::test]
async fn close_4410_makes_the_daemon_exit() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let mut d = e.spawn(&[]);
    let hello = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(hello.conn, DEADLINE).await);

    e.cp.close_all(4410);
    let status = d.exit_within(DEADLINE).await.expect("the daemon exits");
    assert!(status.success(), "{status:?}");
    assert_eq!(e.cp.hellos().len(), 1, "it does not reconnect");
}

#[tokio::test]
async fn a_second_daemon_with_the_same_home_exits_at_once() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let mut first = e.spawn(&[]);
    let hello = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(hello.conn, DEADLINE).await);

    e.write_boot("nanode-dummy-boot-2");
    let mut second = e.spawn(&[]);
    let status = second
        .exit_within(DEADLINE)
        .await
        .expect("the second daemon exits");
    assert!(status.success(), "{status:?}");
    assert!(e.boot.exists(), "the boot file is left for the running daemon");
    assert_eq!(e.cp.hellos().len(), 1, "the second daemon never connected");
    assert!(first.running());
    assert_eq!(e.cp.open_connections(), 1);
}

#[tokio::test]
async fn a_restarted_daemon_says_restarted_and_uses_its_saved_token() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let mut first = e.spawn(&[]);
    let hello = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(hello.conn, DEADLINE).await);
    let _ = killpg(Pid::from_raw(first.pid), Signal::SIGKILL);
    first.exit_within(DEADLINE).await.expect("killed");

    e.write_boot("nanode-dummy-boot-2");
    let _second = e.spawn(&[]);
    let again =
        e.cp.wait_for_hello(1, DEADLINE)
            .await
            .expect("hello from the new daemon");
    assert_eq!(again.start, "restarted");
    assert_eq!(again.bearer, hello.session_token, "the session token comes first");
    assert_ne!(again.boot_id, hello.boot_id);
    assert!(!e.boot.exists());
}

#[tokio::test]
async fn a_restarted_daemon_without_a_boot_file_dials_the_saved_control_url() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let mut first = e.spawn(&[]);
    let hello = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(hello.conn, DEADLINE).await);
    let saved = std::fs::read_to_string(e.home.join("run/control_url")).expect("control URL saved");
    assert_eq!(saved, format!("http://{}/", e.cp.local_addr()));
    let _ = killpg(Pid::from_raw(first.pid), Signal::SIGKILL);
    first.exit_within(DEADLINE).await.expect("killed");

    // No boot file this time: the session token and the saved URL suffice.
    assert!(!e.boot.exists());
    let _second = e.spawn(&[]);
    let again =
        e.cp.wait_for_hello(1, DEADLINE)
            .await
            .expect("hello from the restarted daemon");
    assert_eq!(again.start, "restarted");
    assert_eq!(again.bearer, hello.session_token);
}

#[tokio::test]
async fn a_boot_file_is_deleted_after_every_welcome() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let _d = e.spawn(&[]);
    let first = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(first.conn, DEADLINE).await);

    // A resume writes a fresh file; the daemon reconnects with its session
    // token and must not leave the boot token lying there.
    e.write_boot("nanode-dummy-boot-2");
    e.cp.close_all(1001);
    let second = e.cp.wait_for_hello(1, DEADLINE).await.expect("second hello");
    assert_eq!(second.bearer, first.session_token);
    assert!(e.cp.wait_for_status(second.conn, DEADLINE).await);
    assert!(!e.boot.exists(), "the unused boot file is deleted after welcome");
}

#[tokio::test]
async fn the_run_directory_is_traversable_and_its_token_files_private() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let _d = e.spawn(&[]);
    let hello = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(hello.conn, DEADLINE).await);
    let mode = |p: PathBuf| {
        std::fs::metadata(&p)
            .unwrap_or_else(|err| panic!("{}: {err}", p.display()))
            .permissions()
            .mode()
            & 0o777
    };
    // The agent user will reach `daemon.sock` here in phase 1.
    let dir = mode(e.home.join("run"));
    assert_eq!(dir & 0o111, 0o111, "run/ is traversable: {dir:o}");
    assert_eq!(dir & 0o044, 0, "run/ cannot be listed by others: {dir:o}");
    assert_eq!(mode(e.home.join("run/session_token")), 0o600);
    assert_eq!(mode(e.home.join("run/control_url")), 0o600);
    // No temporary file is left behind.
    let names: Vec<String> = std::fs::read_dir(e.home.join("run"))
        .expect("run dir")
        .flatten()
        .map(|d| d.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.starts_with('.')), "{names:?}");
}

#[tokio::test]
async fn a_daemon_without_a_boot_file_waits_for_one() {
    let mut e = Env::new().await;
    let _d = e.spawn(&[]);
    let lock = e.home.join("run/nanoded.lock");
    assert!(wait_until(|| lock.exists()).await, "the daemon started");
    assert!(e.cp.hellos().is_empty());

    e.write_boot("nanode-dummy-boot-1");
    let hello =
        e.cp.wait_for_hello(0, DEADLINE)
            .await
            .expect("hello once the file is there");
    assert_eq!(hello.start, "fresh");
    assert_eq!(hello.bearer, "nanode-dummy-boot-1");
}

#[tokio::test]
async fn sigterm_exits_cleanly_and_closes_the_connection() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let mut d = e.spawn(&[]);
    let hello = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(hello.conn, DEADLINE).await);

    kill(Pid::from_raw(d.pid), Signal::SIGTERM).expect("SIGTERM");
    let status = d.exit_within(DEADLINE).await.expect("the daemon exits");
    assert!(status.success(), "{status:?}");
    assert!(wait_until(|| e.cp.open_connections() == 0).await);
}

/// One request on the daemon's local socket, as the extension sends it.
async fn local_call(socket: &std::path::Path, method: &str, params: serde_json::Value) -> serde_json::Value {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(socket).await.expect("connect");
    let request = serde_json::json!({"method": method, "params": params});
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .expect("write");
    let mut line = String::new();
    tokio::io::BufReader::new(stream)
        .read_line(&mut line)
        .await
        .expect("read");
    serde_json::from_str(&line).expect("json")
}

/// The names of a process's children.
fn children_of(pid: i32) -> Vec<String> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").expect("proc").flatten() {
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
            continue;
        };
        let ppid = stat[close + 1..].split_whitespace().nth(1);
        if ppid == Some(pid.to_string().as_str()) {
            out.push(stat[open + 1..close].to_owned());
        }
    }
    out
}

#[tokio::test]
async fn the_screen_tools_answer_on_the_socket_and_start_nothing_unasked() {
    let mut e = Env::new().await;
    e.write_boot("nanode-dummy-boot-1");
    let d = e.spawn(&[("NANODE_CHROMIUM_BIN", "/nonexistent/chromium")]);
    let hello = e.cp.wait_for_hello(0, DEADLINE).await.expect("hello");
    assert!(e.cp.wait_for_status(hello.conn, DEADLINE).await);
    let socket = e.home.join("run/daemon.sock");

    let snapshot = local_call(&socket, "browser.snapshot", serde_json::json!({})).await;
    assert_eq!(snapshot["ok"], false);
    assert_eq!(snapshot["error"]["code"], "browser_unavailable");
    let stop = local_call(&socket, "record.stop", serde_json::json!({})).await;
    assert_eq!(stop["error"]["code"], "invalid_request");
    let refused = local_call(
        &socket,
        "browser.open",
        serde_json::json!({"url": "file:///etc/passwd"}),
    )
    .await;
    assert_eq!(refused["error"]["code"], "invalid_request");
    // The setting survives the daemon's re-exec, and a missing browser is
    // said before any desktop is started for it.
    let missing = local_call(
        &socket,
        "browser.open",
        serde_json::json!({"url": "http://127.0.0.1:9/"}),
    )
    .await;
    assert_eq!(missing["error"]["code"], "browser_unavailable");
    assert!(
        missing["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("/nonexistent/chromium")),
        "{missing}"
    );
    let unknown = local_call(&socket, "screen.nothing", serde_json::json!({})).await;
    assert_eq!(unknown["error"]["code"], "unknown_method");

    // Nothing was started for any of it.
    let children = children_of(d.pid);
    assert!(
        children.iter().all(|c| !["chrom", "ffmpeg", "Xvfb", "xdotool"]
            .iter()
            .any(|p| c.contains(p))),
        "{children:?}"
    );
}
