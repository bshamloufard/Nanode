//! Tests of the local provider alone, with a stand-in daemon (a shell script
//! that holds the daemon's lock with `flock(1)` and appends to a counter
//! file). The real daemon runs against this provider in
//! `crates/nanode-daemon/tests/provider_check_local.rs`.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::time::Instant;
use uuid::Uuid;

use super::machine::*;
use super::procs::*;
use super::*;
use crate::types::{EXEC_OUTPUT_CAP, sandbox_key, standard_labels};

/// Generous: the machine running the tests may be busy.
const DEADLINE: Duration = Duration::from_secs(30);

const STAND_IN: &str = r#"#!/bin/sh
# Stand-in daemon for the local provider's tests. Holds the daemon's
# single-instance lock like nanoded does, and counts while it runs.
mkdir -p "$NANODE_HOME/run"
exec flock -n "$NANODE_HOME/run/nanoded.lock" sh -c 'while :; do echo x >> "$HOME/counter"; sleep 0.02; done'
"#;

/// A provider over a temporary root. Dropping it kills every process group
/// it made, even when the test failed, and removes the directory.
struct Fixture {
    provider: LocalProvider,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::with(|_| {})
    }

    fn with(configure: impl FnOnce(&mut LocalConfig)) -> Self {
        let tmp = tempfile::tempdir().expect("temporary directory");
        let stand_in = tmp.path().join("stand-in-daemon");
        nanode_fakes::executable::write(&stand_in, STAND_IN).expect("write the stand-in daemon");
        let mut config = LocalConfig::new(tmp.path().join("machines"), stand_in);
        configure(&mut config);
        Self {
            provider: LocalProvider::new(config),
            _tmp: tmp,
        }
    }

    fn root(&self) -> &Path {
        &self.provider.config.root
    }

    fn machine_dir(&self, sandbox: &SandboxRef) -> PathBuf {
        self.root().join(&sandbox.id)
    }

    fn spec(&self) -> SandboxSpec {
        let thread = Uuid::new_v4();
        let key = sandbox_key(thread, 1);
        SandboxSpec {
            labels: standard_labels(thread, 1, &key, "test"),
            key,
            image: "local".to_owned(),
            size: SIZE.to_owned(),
            region: None,
        }
    }

    async fn create(&self) -> SandboxRef {
        self.provider.create(&self.spec()).await.expect("create")
    }

    fn meta(&self, sandbox: &SandboxRef) -> Meta {
        serde_json::from_slice(&std::fs::read(self.machine_dir(sandbox).join("meta.json")).expect("meta"))
            .expect("meta.json")
    }

    fn pgid(&self, sandbox: &SandboxRef) -> i32 {
        self.meta(sandbox)
            .pgid
            .expect("a running machine has a process group")
    }

    /// The machine's live processes as the provider sees them: its group
    /// and its daemons' sessions.
    fn members(&self, sandbox: &SandboxRef) -> Vec<Member> {
        let meta = self.meta(sandbox);
        let sessions: Vec<i32> = meta.sessions.iter().map(|s| s.sid).collect();
        machine_members(meta.pgid, &sessions)
    }

    /// Every live process that runs with the machine's home as `HOME`:
    /// whatever the machine started, in any group or session, as found
    /// without the provider's records.
    fn home_processes(&self, sandbox: &SandboxRef) -> Vec<(i32, char)> {
        let home = format!("HOME={}", self.machine_dir(sandbox).join("home").display());
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
                continue;
            };
            let Ok(environ) = std::fs::read(entry.path().join("environ")) else {
                continue;
            };
            if !environ.split(|b| *b == 0).any(|kv| kv == home.as_bytes()) {
                continue;
            }
            if let Some((state, _)) = std::fs::read_to_string(entry.path().join("stat"))
                .ok()
                .and_then(|stat| parse_stat(&stat))
                && !matches!(state, 'Z' | 'X' | 'x')
            {
                found.push((pid, state));
            }
        }
        found
    }

    fn counter_len(&self, sandbox: &SandboxRef) -> u64 {
        std::fs::metadata(self.machine_dir(sandbox).join("home/counter"))
            .map(|m| m.len())
            .unwrap_or(0)
    }

    /// Waits until the stand-in daemon's counter grows past `than`.
    async fn counter_grows(&self, sandbox: &SandboxRef, than: u64) {
        assert!(
            wait_until(DEADLINE, || async { self.counter_len(sandbox) > than }).await,
            "the counter never grew past {than}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let Ok(entries) = std::fs::read_dir(self.root()) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(bytes) = std::fs::read(entry.path().join("meta.json")) else {
                continue;
            };
            let Ok(meta) = serde_json::from_slice::<Meta>(&bytes) else {
                continue;
            };
            let sessions: Vec<i32> = meta
                .sessions
                .iter()
                .filter(|s| is_our_session(**s))
                .map(|s| s.sid)
                .collect();
            let group = meta.pgid.filter(|g| signallable(*g));
            end_all(group, &sessions);
        }
    }
}

/// Ends every process of a machine. One pass is not enough: a daemon that
/// was just started puts its programs in groups of their own only after a
/// moment, and one missed runs on after the test.
fn end_all(group: Option<i32>, sessions: &[i32]) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let members = machine_members(group, sessions);
        if members.is_empty() {
            return;
        }
        for member in members {
            if signallable(member.pgrp) {
                let _ = killpg(Pid::from_raw(member.pgrp), Signal::SIGKILL);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn boot() -> BootFile {
    BootFile {
        control_url: Url::parse("http://127.0.0.1:9/").expect("url"),
        boot_token: "nanode-dummy-boot-token".to_owned(),
        thread_id: Uuid::new_v4(),
    }
}

fn exec_spec(argv: &[&str]) -> ExecSpec {
    ExecSpec {
        argv: argv.iter().map(|s| (*s).to_owned()).collect(),
        user: None,
        timeout: DEADLINE,
    }
}

/// Processes of the machine whose command line mentions `needle`.
fn members_running(fx: &Fixture, m: &SandboxRef, needle: &str) -> usize {
    fx.members(m)
        .iter()
        .map(|m| m.pid)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .map(|c| String::from_utf8_lossy(&c).contains(needle))
                .unwrap_or(false)
        })
        .count()
}

#[tokio::test]
async fn concurrent_creates_with_one_key_make_one_machine() {
    let fx = Fixture::new();
    let spec = fx.spec();
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let provider = fx.provider.clone();
        let spec = spec.clone();
        set.spawn(async move { provider.create(&spec).await });
    }
    let refs: Vec<SandboxRef> = set
        .join_all()
        .await
        .into_iter()
        .map(|r| r.expect("create"))
        .collect();
    assert!(refs.iter().all(|r| *r == refs[0]));

    let machines: Vec<String> = std::fs::read_dir(fx.root())
        .expect("root")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    assert_eq!(machines, vec![spec.key.clone()]);
    let staging = std::fs::read_dir(fx.root().join(".creating"))
        .expect("staging")
        .count();
    assert_eq!(staging, 0, "losing creates clean up after themselves");

    assert_eq!(
        fx.provider.get(&refs[0]).await.expect("get").state,
        SandboxState::Running
    );
    let by_key = BTreeMap::from([(crate::LABEL_KEY.to_owned(), spec.key.clone())]);
    assert_eq!(fx.provider.list(&by_key).await.expect("list").len(), 1);
    // Exactly one process group was started.
    assert_eq!(members_running(&fx, &refs[0], "2147483647"), 1);
}

#[tokio::test]
async fn pause_stops_every_process_and_resume_continues_them() {
    let fx = Fixture::new();
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;

    assert_eq!(fx.provider.pause(&m).await.expect("pause"), PauseKind::Memory);
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Paused
    );
    let pgid = fx.pgid(&m);
    assert!(
        group_stopped(pgid).await,
        "pause returns once every process is stopped"
    );
    let frozen = fx.counter_len(&m);

    // `exec` never resumes a machine.
    let err = fx
        .provider
        .exec(&m, &exec_spec(&["true"]))
        .await
        .expect_err("exec on paused");
    assert!(matches!(err, ProviderError::Fatal { .. }), "{err:?}");
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Paused
    );
    // Pausing twice is fine.
    assert_eq!(
        fx.provider.pause(&m).await.expect("pause again"),
        PauseKind::Memory
    );
    assert_eq!(fx.counter_len(&m), frozen, "nothing ran while paused");

    let outcome = fx.provider.resume(&m, &boot()).await.expect("resume");
    assert_eq!(outcome, ResumeOutcome::Memory, "the stand-in daemon survived");
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Running
    );
    fx.counter_grows(&m, frozen).await;
    assert!(
        fx.machine_dir(&m).join("run/nanode/boot.json").exists(),
        "a fresh boot file"
    );
}

#[tokio::test]
async fn exec_on_a_paused_machine_fails_and_leaves_it_paused() {
    let fx = Fixture::new();
    let m = fx.create().await;
    fx.provider.pause(&m).await.expect("pause");
    let err = fx
        .provider
        .exec(&m, &exec_spec(&["sh", "-c", "echo ran > ran.txt"]))
        .await
        .expect_err("exec on paused");
    assert!(matches!(err, ProviderError::Fatal { .. }), "{err:?}");
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Paused
    );
    assert!(group_stopped(fx.pgid(&m)).await);
    assert!(!fx.machine_dir(&m).join("workspace/ran.txt").exists());
}

#[tokio::test]
async fn exec_runs_in_the_workspace_with_a_scrubbed_environment() {
    let fx = Fixture::new();
    let m = fx.create().await;
    let dir = fx.machine_dir(&m);

    let out = fx.provider.exec(&m, &exec_spec(&["pwd"])).await.expect("pwd");
    assert_eq!(out.exit_code, 0);
    assert_eq!(
        String::from_utf8_lossy(&out.output).trim(),
        dir.join("workspace").to_string_lossy()
    );

    let out = fx.provider.exec(&m, &exec_spec(&["env"])).await.expect("env");
    let env = String::from_utf8_lossy(&out.output);
    let mut names: Vec<&str> = env.lines().filter_map(|l| l.split('=').next()).collect();
    names.sort_unstable();
    names.retain(|n| *n != "PWD" && *n != "SHLVL" && *n != "_");
    assert_eq!(names, vec!["HOME", "PATH"]);
    assert!(env.contains(&format!("HOME={}", dir.join("home").to_string_lossy())));

    let out = fx
        .provider
        .exec(&m, &exec_spec(&["sh", "-c", "echo out; echo err >&2; exit 3"]))
        .await
        .expect("exit 3");
    assert_eq!(out.exit_code, 3);
    let text = String::from_utf8_lossy(&out.output);
    assert!(text.contains("out") && text.contains("err"), "{text}");

    let out = fx
        .provider
        .exec(&m, &exec_spec(&["no-such-program-nanode"]))
        .await
        .expect("missing program");
    assert_eq!(out.exit_code, 127);

    let out = fx
        .provider
        .exec(&m, &exec_spec(&["head", "-c", "3000000", "/dev/zero"]))
        .await
        .expect("big output");
    assert_eq!(out.exit_code, 0);
    assert!(out.truncated);
    assert_eq!(out.output.len(), EXEC_OUTPUT_CAP);

    let err = fx
        .provider
        .exec(&m, &exec_spec(&[]))
        .await
        .expect_err("empty argv");
    assert!(matches!(err, ProviderError::Fatal { .. }));
}

#[tokio::test]
async fn exec_kills_the_program_at_its_timeout() {
    let fx = Fixture::new();
    let m = fx.create().await;
    let started = Instant::now();
    let spec = ExecSpec {
        argv: vec!["sleep".to_owned(), "600".to_owned()],
        user: None,
        timeout: Duration::from_millis(300),
    };
    let out = fx.provider.exec(&m, &spec).await.expect("exec");
    assert_eq!(out.exit_code, EXEC_TIMEOUT_EXIT_CODE);
    assert!(started.elapsed() < DEADLINE);
    assert_eq!(members_running(&fx, &m, "600"), 0, "the program was killed");
}

#[tokio::test]
async fn exec_returns_while_a_background_child_keeps_its_pipes() {
    let fx = Fixture::new();
    let m = fx.create().await;
    let out = fx
        .provider
        .exec(&m, &exec_spec(&["sh", "-c", "sleep 600 & echo started"]))
        .await
        .expect("exec");
    assert_eq!(out.exit_code, 0);
    assert_eq!(String::from_utf8_lossy(&out.output).trim(), "started");
    // The background child is in the machine's group, so destroy takes it.
    assert_eq!(members_running(&fx, &m, "600"), 1);
}

#[tokio::test]
async fn start_daemon_twice_runs_one_daemon() {
    let fx = Fixture::new();
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    fx.provider
        .start_daemon(&m, &boot())
        .await
        .expect("start_daemon again");
    // The stand-in became `flock -n <lock> sh -c …`.
    assert_eq!(members_running(&fx, &m, "nanoded.lock"), 1);
    let boot_file = fx.machine_dir(&m).join("run/nanode/boot.json");
    let mode = std::fs::metadata(&boot_file)
        .expect("boot file")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// The value of `name` in the environment of the machine's processes whose
/// command line mentions `needle`, one entry per process.
fn members_env(fx: &Fixture, m: &SandboxRef, needle: &str, name: &str) -> Vec<Option<String>> {
    fx.members(m)
        .iter()
        .map(|m| m.pid)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .map(|c| String::from_utf8_lossy(&c).contains(needle))
                .unwrap_or(false)
        })
        .map(|pid| {
            let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            let prefix = format!("{name}=");
            environ
                .split(|b| *b == 0)
                .map(String::from_utf8_lossy)
                .find_map(|kv| kv.strip_prefix(&prefix).map(str::to_owned))
        })
        .collect()
}

fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

#[tokio::test]
async fn without_an_agent_user_every_machine_directory_is_private() {
    let fx = Fixture::new();
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    let dir = fx.machine_dir(&m);
    for sub in [
        "",
        "run",
        "run/nanode",
        "var",
        "var/lib",
        "var/lib/nanode",
        "workspace",
        "home",
    ] {
        assert_eq!(mode_of(&dir.join(sub)), 0o700, "{sub}");
    }
    assert_eq!(
        members_env(&fx, &m, "nanoded.lock", "NANODE_AGENT_USER"),
        vec![None]
    );
}

#[tokio::test]
async fn an_agent_user_is_named_to_the_daemon_and_can_pass_its_directories() {
    let fx = Fixture::with(|c| c.agent_user = Some("nobody".to_owned()));
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    let dir = fx.machine_dir(&m);
    // Every directory on the way to NANODE_HOME.
    for sub in ["", "var", "var/lib", "var/lib/nanode"] {
        assert_eq!(mode_of(&dir.join(sub)), 0o711, "{sub}");
    }
    for sub in ["run", "run/nanode", "workspace", "home"] {
        assert_eq!(mode_of(&dir.join(sub)), 0o700, "{sub}");
    }
    assert_eq!(
        members_env(&fx, &m, "nanoded.lock", "NANODE_AGENT_USER"),
        vec![Some("nobody".to_owned())]
    );
}

/// The local provider's daemons run on this computer and must never change
/// its firewall: `NANODE_FIREWALL` and `NANODE_FIREWALL_CLOSED_PORTS` reach
/// them by no route.
#[tokio::test]
async fn the_daemon_is_never_asked_for_a_firewall() {
    let fx = Fixture::with(|c| {
        c.pass_env.push("NANODE_FIREWALL".to_owned());
        c.pass_env.push("NANODE_FIREWALL_CLOSED_PORTS".to_owned());
        c.daemon_env
            .push(("NANODE_FIREWALL".to_owned(), "metadata".to_owned()));
        c.daemon_env
            .push(("NANODE_FIREWALL_CLOSED_PORTS".to_owned(), "2280".to_owned()));
    });
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    for name in ["NANODE_FIREWALL", "NANODE_FIREWALL_CLOSED_PORTS"] {
        assert_eq!(members_env(&fx, &m, "nanoded.lock", name), vec![None], "{name}");
    }
}

#[tokio::test]
async fn lose_paused_loses_the_machine() {
    let fx = Fixture::with(|c| c.lose_paused = true);
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    let pgid = fx.pgid(&m);
    fx.provider.pause(&m).await.expect("pause");
    assert_eq!(fx.provider.get(&m).await, Err(ProviderError::NotFound));
    assert_eq!(
        fx.provider.resume(&m, &boot()).await,
        Err(ProviderError::NotFound)
    );
    assert!(!fx.machine_dir(&m).exists());
    assert!(!group_alive(pgid).await);
}

#[tokio::test]
async fn a_second_provider_over_the_same_root_sees_the_same_machines() {
    let fx = Fixture::new();
    let m = fx.create().await;
    let other = LocalProvider::new(fx.provider.config().clone());
    assert_eq!(other.get(&m).await.expect("get").state, SandboxState::Running);
    let all = other.list(&BTreeMap::new()).await.expect("list");
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].sandbox, m);

    other.pause(&m).await.expect("pause through the second value");
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Paused
    );
    fx.provider
        .resume(&m, &boot())
        .await
        .expect("resume through the first");
    assert_eq!(other.get(&m).await.expect("get").state, SandboxState::Running);
    other.destroy(&m).await.expect("destroy");
    assert_eq!(fx.provider.get(&m).await, Err(ProviderError::NotFound));
}

#[tokio::test]
async fn destroy_leaves_no_process_behind() {
    let fx = Fixture::new();
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.provider
        .exec(&m, &exec_spec(&["sh", "-c", "sleep 600 >/dev/null 2>&1 &"]))
        .await
        .expect("background process");
    let pgid = fx.pgid(&m);
    fx.provider.pause(&m).await.expect("pause");
    assert!(group_alive(pgid).await);

    let home = fx.home_processes(&m);
    assert!(home.len() >= 3, "the placeholders and the daemon: {home:?}");
    fx.provider.destroy(&m).await.expect("destroy");
    assert!(
        proc_group_members(pgid).is_empty(),
        "no process is left in the group"
    );
    assert_eq!(fx.home_processes(&m), [], "no process of the machine is left");
    assert!(!fx.machine_dir(&m).exists());
    assert_eq!(fx.provider.get(&m).await, Err(ProviderError::NotFound));
    fx.provider.destroy(&m).await.expect("destroy is idempotent");
    assert!(fx.provider.list(&BTreeMap::new()).await.expect("list").is_empty());
}

#[tokio::test]
async fn force_stop_then_resume_restarts_the_daemon() {
    let fx = Fixture::new();
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    let pgid = fx.pgid(&m);

    fx.provider.force_stop(&m).await.expect("force_stop");
    assert!(!group_alive(pgid).await);
    assert_eq!(fx.home_processes(&m), [], "no process of the machine is left");
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Stopped
    );
    assert!(fx.provider.exec(&m, &exec_spec(&["true"])).await.is_err());
    assert!(fx.provider.timers_off(&m).await.expect("timers"));

    let before = fx.counter_len(&m);
    assert_eq!(
        fx.provider.resume(&m, &boot()).await.expect("resume"),
        ResumeOutcome::Restarted
    );
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Running
    );
    fx.counter_grows(&m, before).await;
    // A machine that is already running only gets its boot file.
    assert_eq!(
        fx.provider.resume(&m, &boot()).await.expect("resume"),
        ResumeOutcome::Memory
    );
}

#[tokio::test]
async fn a_group_that_dies_by_itself_is_a_stopped_machine() {
    let fx = Fixture::new();
    let m = fx.create().await;
    let pgid = fx.pgid(&m);
    killpg(Pid::from_raw(pgid), Signal::SIGKILL).expect("kill");
    assert!(wait_until(DEADLINE, || async { !group_alive(pgid).await }).await);
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Stopped
    );
    // Create with the same key does not hand back a machine that is not
    // running as if it were (see the next test).
    let spec = SandboxSpec {
        key: m.id.clone(),
        ..fx.spec()
    };
    assert!(matches!(
        fx.provider.create(&spec).await,
        Err(ProviderError::Fatal { .. })
    ));
}

/// `create` returns when the machine is running; a repeated key used to
/// hand back a paused or stopped machine as if it were.
#[tokio::test]
async fn create_with_the_key_of_a_machine_not_running_is_fatal() {
    let fx = Fixture::new();
    let spec = fx.spec();
    let m = fx.provider.create(&spec).await.expect("create");
    assert_eq!(fx.provider.create(&spec).await.expect("again, running"), m);
    fx.provider.pause(&m).await.expect("pause");
    match fx.provider.create(&spec).await {
        Err(ProviderError::Fatal { message }) => {
            assert!(
                message.contains("Paused") && message.contains(&spec.key),
                "{message}"
            );
        }
        other => panic!("expected Fatal, got {other:?}"),
    }
    fx.provider.force_stop(&m).await.expect("force stop");
    match fx.provider.create(&spec).await {
        Err(ProviderError::Fatal { message }) => assert!(message.contains("Stopped"), "{message}"),
        other => panic!("expected Fatal, got {other:?}"),
    }
    // Nothing was started by the refused creates.
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Stopped
    );
}

fn rewrite_meta(fx: &Fixture, m: &SandboxRef, edit: impl FnOnce(&mut Meta)) {
    let path = fx.machine_dir(m).join("meta.json");
    let mut meta: Meta = serde_json::from_slice(&std::fs::read(&path).expect("meta")).expect("json");
    edit(&mut meta);
    std::fs::write(&path, serde_json::to_vec(&meta).expect("encode")).expect("write meta");
}

/// A remembered group id whose leader is not the process the provider
/// started (the id was reused) is never trusted or signalled.
#[tokio::test]
async fn a_reused_process_group_id_is_never_signalled() {
    let fx = Fixture::new();
    let m = fx.create().await;
    let pgid = fx.pgid(&m);
    let start = leader_start_time(pgid).await.expect("start time");
    // Same id, another start time: as if the group died and its id now
    // belongs to someone else's processes.
    rewrite_meta(&fx, &m, |meta| {
        assert_eq!(meta.pgid_start, Some(start), "create records the start time");
        meta.pgid_start = Some(start + 1);
    });
    assert_eq!(
        fx.provider.get(&m).await.expect("get").state,
        SandboxState::Stopped
    );
    fx.provider.destroy(&m).await.expect("destroy");
    assert!(group_alive(pgid).await, "the stranger's group was killed");
    killpg(Pid::from_raw(pgid), Signal::SIGKILL).expect("clean up");
}

/// Group ids 0, 1, negative and the provider's own are never signalled,
/// whatever `meta.json` says.
#[tokio::test]
async fn init_and_the_providers_own_group_are_never_signalled() {
    let fx = Fixture::new();
    let own = nix::unistd::getpgrp().as_raw();
    let own_start = leader_start_time(own).await;
    for (pgid, start) in [
        (1, leader_start_time(1).await),
        (0, None),
        (-1, None),
        (own, own_start),
    ] {
        let m = fx.create().await;
        let real = fx.pgid(&m);
        rewrite_meta(&fx, &m, |meta| {
            meta.pgid = Some(pgid);
            meta.pgid_start = start;
        });
        assert_eq!(
            fx.provider.get(&m).await.expect("get").state,
            SandboxState::Stopped,
            "pgid {pgid}"
        );
        // Each of these would signal the group if it trusted it.
        assert_eq!(fx.provider.pause(&m).await, Ok(PauseKind::Disk));
        fx.provider.force_stop(&m).await.expect("force stop");
        fx.provider.destroy(&m).await.expect("destroy");
        assert!(signal_group(pgid, Signal::SIGCONT).is_err(), "pgid {pgid}");
        killpg(Pid::from_raw(real), Signal::SIGKILL).expect("clean up");
    }
}

#[test]
fn start_times_parse() {
    let stat = "7 (a) b) S 1 7 7 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 123456 2000000 100";
    assert_eq!(parse_start_time(stat), Some(123_456));
    assert_eq!(parse_start_time("7 (x) S 1"), None);
}

#[tokio::test]
async fn bad_names_and_foreign_refs_are_refused() {
    let fx = Fixture::new();
    let mut spec = fx.spec();
    spec.key = "../escape".to_owned();
    assert!(matches!(
        fx.provider.create(&spec).await,
        Err(ProviderError::Fatal { .. })
    ));
    let foreign = SandboxRef {
        provider: "daytona".to_owned(),
        id: "x".to_owned(),
    };
    assert!(matches!(
        fx.provider.get(&foreign).await,
        Err(ProviderError::Fatal { .. })
    ));
    let missing = LocalProvider::sandbox_ref("nanode-missing");
    assert_eq!(fx.provider.get(&missing).await, Err(ProviderError::NotFound));
    assert_eq!(
        fx.provider.resume(&missing, &boot()).await,
        Err(ProviderError::NotFound)
    );
    fx.provider
        .destroy(&missing)
        .await
        .expect("destroying nothing succeeds");
}

#[test]
fn stat_lines_parse_with_odd_command_names() {
    assert_eq!(parse_stat("42 (a) b) T 1 77 77 0"), Some(('T', 77)));
    assert_eq!(parse_stat("7 (sleep) S 1 7 7 0 -1"), Some(('S', 7)));
    assert_eq!(parse_stat("garbage"), None);
}

/// A daemon whose programs run in process groups of their own, as the
/// agent, the desktop, the browser and the recorder do: one counts, one
/// only waits. Only `flock` holds the daemon's lock (`-o`), as only
/// nanoded does.
const GROUPS_OF_THEIR_OWN: &str = r#"#!/bin/sh
mkdir -p "$NANODE_HOME/run"
exec flock -o -n "$NANODE_HOME/run/nanoded.lock" bash -c 'set -m
(while :; do echo x >> "$HOME/counter"; sleep 0.02; done) &
sleep 2147483646 &
while :; do sleep 1; done'
"#;

/// Whether the counter stays as it is for a while.
async fn counter_frozen(fx: &Fixture, m: &SandboxRef) -> bool {
    let before = fx.counter_len(m);
    tokio::time::sleep(Duration::from_millis(300)).await;
    fx.counter_len(m) == before
}

#[tokio::test]
async fn a_daemons_programs_in_groups_of_their_own_are_paused_resumed_and_ended() {
    let fx = Fixture::new();
    std::fs::write(&fx.provider.config.daemon_bin, GROUPS_OF_THEIR_OWN).expect("write the stand-in");
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    let pgid = fx.pgid(&m);
    let groups: Vec<i32> = fx
        .home_processes(&m)
        .iter()
        .filter_map(|(pid, _)| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            parse_stat(&stat).map(|(_, pgrp)| pgrp)
        })
        .collect();
    assert!(
        groups.iter().filter(|g| **g != pgid).count() >= 3,
        "the stand-in's programs are in groups of their own: {groups:?}"
    );

    // Pause stops every one of them; resume lets them all go on.
    fx.provider.pause(&m).await.expect("pause");
    let home = fx.home_processes(&m);
    assert!(
        home.iter().all(|(_, state)| is_stopped(*state)),
        "a process of the machine still runs: {home:?}"
    );
    assert!(counter_frozen(&fx, &m).await, "the counter ran on while paused");
    assert_eq!(
        fx.provider.resume(&m, &boot()).await.expect("resume"),
        ResumeOutcome::Memory
    );
    fx.counter_grows(&m, fx.counter_len(&m)).await;
    assert!(
        fx.home_processes(&m).iter().all(|(_, state)| !is_stopped(*state)),
        "resume left a process stopped"
    );

    // Destroy ends them all.
    fx.provider.destroy(&m).await.expect("destroy");
    assert_eq!(fx.home_processes(&m), [], "no process of the machine is left");

    // So does force_stop, and a daemon started again after it gets a new
    // session; the old one is gone.
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    let first = fx.meta(&m).sessions;
    assert_eq!(first.len(), 1);
    fx.provider.force_stop(&m).await.expect("force_stop");
    assert_eq!(fx.home_processes(&m), []);
    assert!(fx.meta(&m).sessions.is_empty());
    fx.provider.resume(&m, &boot()).await.expect("resume");
    let second = fx.meta(&m).sessions;
    assert_eq!(second.len(), 1);
    assert_ne!(first, second);
}

#[tokio::test]
async fn a_daemon_that_dies_leaves_its_programs_to_be_ended() {
    let fx = Fixture::new();
    std::fs::write(&fx.provider.config.daemon_bin, GROUPS_OF_THEIR_OWN).expect("write the stand-in");
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    // The daemon itself (`flock`, then `bash`) dies; its programs run on.
    let daemon: Vec<i32> = fx
        .members(&m)
        .iter()
        .map(|m| m.pid)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .map(|c| String::from_utf8_lossy(&c).contains("nanoded.lock"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(daemon.len(), 1);
    nix::sys::signal::kill(Pid::from_raw(daemon[0]), Signal::SIGKILL).expect("kill the daemon");
    fx.counter_grows(&m, fx.counter_len(&m)).await;

    // A new daemon is started; the old session still holds the programs and
    // is kept, and pause stops them with the rest.
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    assert_eq!(fx.meta(&m).sessions.len(), 2);
    fx.provider.pause(&m).await.expect("pause");
    assert!(fx.home_processes(&m).iter().all(|(_, s)| is_stopped(*s)));
    fx.provider.destroy(&m).await.expect("destroy");
    assert_eq!(fx.home_processes(&m), []);
}

/// A daemon with a terminal: a child in a session of its own made after the
/// daemon started (a pseudo-terminal's shell needs one), whose own child
/// counts.
const A_TERMINAL: &str = r#"#!/bin/sh
mkdir -p "$NANODE_HOME/run"
exec flock -o -n "$NANODE_HOME/run/nanoded.lock" bash -c 'setsid bash -c '"'"'(while :; do echo x >> "$HOME/counter"; sleep 0.02; done) & wait'"'"' &
while :; do sleep 1; done'
"#;

#[tokio::test]
async fn a_terminal_in_a_session_made_later_is_paused_resumed_and_ended() {
    let fx = Fixture::new();
    std::fs::write(&fx.provider.config.daemon_bin, A_TERMINAL).expect("write the stand-in");
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    // The counting child is in a session the provider did not record.
    let recorded: Vec<i32> = fx.meta(&m).sessions.iter().map(|s| s.sid).collect();
    let sessions: Vec<i32> = fx
        .home_processes(&m)
        .iter()
        .filter_map(|(pid, _)| parse_session(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?))
        .collect();
    assert!(
        sessions.iter().any(|s| !recorded.contains(s)),
        "a process is in a session made later: {sessions:?}, recorded {recorded:?}"
    );

    fx.provider.pause(&m).await.expect("pause");
    let home = fx.home_processes(&m);
    assert!(
        home.iter().all(|(_, state)| is_stopped(*state)),
        "a process of the machine still runs: {home:?}"
    );
    assert!(counter_frozen(&fx, &m).await, "the counter ran on while paused");
    assert_eq!(
        fx.provider.resume(&m, &boot()).await.expect("resume"),
        ResumeOutcome::Memory
    );
    fx.counter_grows(&m, fx.counter_len(&m)).await;
    assert!(
        fx.home_processes(&m).iter().all(|(_, state)| !is_stopped(*state)),
        "resume left a process stopped"
    );
    fx.provider.destroy(&m).await.expect("destroy");
    assert_eq!(fx.home_processes(&m), [], "no process of the machine is left");
}

#[test]
fn a_machines_processes_hold_what_is_below_them_and_the_sessions_they_lead() {
    // This test's process starts a child in a session of its own, with a
    // child of its own: both are below this process.
    let mut child = std::process::Command::new("setsid")
        .args(["sh", "-c", "sleep 30 & wait"])
        .spawn()
        .expect("setsid");
    let pid = i32::try_from(child.id()).expect("pid");
    let mut found = Vec::new();
    for _ in 0..200 {
        let me = parse_session(&std::fs::read_to_string("/proc/self/stat").expect("stat")).expect("session");
        // Seeded with this process's own session: the provider's own
        // process and group are left out, what is below is found.
        found = machine_members(None, &[me]);
        if found.iter().filter(|m| m.pgrp == pid).count() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let me = i32::try_from(std::process::id()).expect("pid");
    assert!(found.iter().all(|m| m.pid != me), "never the provider itself");
    assert!(found.iter().any(|m| m.pid == pid), "{found:?}");
    assert!(found.iter().filter(|m| m.pgrp == pid).count() >= 2, "{found:?}");
    let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    let _ = child.wait();
}

#[tokio::test]
async fn a_session_with_only_its_placeholder_left_is_ended_at_the_next_start() {
    let fx = Fixture::new();
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    let first = fx.meta(&m).sessions[0];
    // The daemon exits; only the session's placeholder is left.
    let program: Vec<i32> = fx
        .members(&m)
        .iter()
        .filter(|p| p.pid != first.sid && p.pgrp != fx.pgid(&m))
        .map(|p| p.pgrp)
        .collect();
    for group in &program {
        let _ = killpg(Pid::from_raw(*group), Signal::SIGKILL);
    }
    assert!(
        wait_until(DEADLINE, || async {
            fx.members(&m)
                .iter()
                .all(|p| p.pid == first.sid || p.pgrp == fx.pgid(&m))
        })
        .await
    );
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    let sessions = fx.meta(&m).sessions;
    assert_eq!(sessions.len(), 1);
    assert_ne!(sessions[0], first);
    assert!(
        wait_until(DEADLINE, || async {
            std::fs::read_to_string(format!("/proc/{}/stat", first.sid))
                .ok()
                .and_then(|stat| parse_stat(&stat))
                .is_none_or(|(state, _)| matches!(state, 'Z' | 'X'))
        })
        .await,
        "the old placeholder was ended"
    );
}

/// A remembered session whose leader is not the process the provider
/// started, and the provider's own session or init's, are never signalled.
#[tokio::test]
async fn a_session_not_the_providers_is_never_signalled() {
    let fx = Fixture::new();
    let m = fx.create().await;
    fx.provider.start_daemon(&m, &boot()).await.expect("start_daemon");
    fx.counter_grows(&m, 0).await;
    let real = fx.meta(&m).sessions[0];
    let own = own_session().expect("own session");
    let own_start = leader_start_time(own).await;
    let init_start = leader_start_time(1).await;
    let mut cases = vec![
        Session {
            sid: real.sid,
            start: real.start + 1,
        },
        Session { sid: 0, start: 0 },
        Session { sid: -1, start: 0 },
    ];
    cases.extend(own_start.map(|start| Session { sid: own, start }));
    cases.extend(init_start.map(|start| Session { sid: 1, start }));
    for case in cases {
        rewrite_meta(&fx, &m, |meta| meta.sessions = vec![case]);
        assert!(!is_our_session(case), "{case:?}");
        fx.provider.pause(&m).await.expect("pause");
        fx.provider.resume(&m, &boot()).await.expect("resume");
        // The daemon runs on in the session the provider no longer trusts.
        let before = fx.counter_len(&m);
        fx.counter_grows(&m, before).await;
    }
    // Restore the real one so the fixture can end it.
    rewrite_meta(&fx, &m, |meta| meta.sessions = vec![real]);
}

#[test]
fn sessions_parse() {
    assert_eq!(parse_session("42 (a) b) T 1 77 78 0"), Some(78));
    assert_eq!(parse_session("7 (x) S 1"), None);
}

/// The keys and changes of the run log, in order.
fn run_log(fx: &Fixture) -> Vec<(String, bool)> {
    read_run_log(fx.root())
        .expect("the run log")
        .into_iter()
        .map(|c| (c.key, c.running))
        .collect()
}

#[tokio::test]
async fn the_run_log_records_when_machines_start_and_stop() {
    let fx = Fixture::new();
    assert_eq!(read_run_log(fx.root()).expect("no log yet"), []);
    let a = fx.create().await;
    let b = fx.create().await;
    fx.provider.start_daemon(&a, &boot()).await.expect("start_daemon");
    fx.provider.pause(&a).await.expect("pause");
    fx.provider.resume(&a, &boot()).await.expect("resume");
    fx.provider.force_stop(&b).await.expect("force_stop");
    fx.provider.destroy(&a).await.expect("destroy");
    fx.provider.destroy(&b).await.expect("destroy");
    let (a, b) = (a.id, b.id);
    assert_eq!(
        run_log(&fx),
        [
            (a.clone(), true),
            (b.clone(), true),
            (a.clone(), false),
            (a.clone(), true),
            (b.clone(), false),
            (a, false),
            (b, false),
        ]
    );
    let log = read_run_log(fx.root()).expect("the run log");
    assert!(log.windows(2).all(|w| w[0].at <= w[1].at), "{log:?}");
    assert_eq!(most_running(&log), 2);
    // Not a machine: listing skips it.
    assert_eq!(fx.provider.list(&BTreeMap::new()).await.expect("list"), []);
}

/// A daemon that does nothing but start programs, as fast as it can.
const SPAWNER: &str = r#"#!/bin/sh
mkdir -p "$NANODE_HOME/run"
exec flock -n "$NANODE_HOME/run/nanoded.lock" sh -c 'while :; do /bin/true; done'
"#;

/// A shell that has just made a child with `vfork` cannot be stopped until
/// the child starts its program. One stop signal that reaches the child
/// first leaves the shell waiting for ever, and the group never all
/// stopped. `pause` must still succeed, and quickly.
#[tokio::test(flavor = "multi_thread")]
async fn pause_stops_a_machine_that_is_starting_programs() {
    let fx = Fixture::new();
    std::fs::write(&fx.provider.config.daemon_bin, SPAWNER).expect("write the spawner");
    let sb = fx.create().await;
    fx.provider
        .start_daemon(&sb, &boot())
        .await
        .expect("start_daemon");
    for round in 0..60 {
        let began = Instant::now();
        fx.provider
            .pause(&sb)
            .await
            .unwrap_or_else(|e| panic!("pause {round}: {e:?}"));
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "pause {round} took {:?}",
            began.elapsed()
        );
        fx.provider.resume(&sb, &boot()).await.expect("resume");
    }
    fx.provider.destroy(&sb).await.expect("destroy");
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_creates_and_pauses_keep_the_run_log_whole() {
    let fx = Fixture::new();
    let mut creates = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (provider, spec) = (fx.provider.clone(), fx.spec());
        creates.spawn(async move { provider.create(&spec).await });
    }
    let made: Vec<SandboxRef> = creates
        .join_all()
        .await
        .into_iter()
        .map(|r| r.expect("create"))
        .collect();
    let mut pauses = tokio::task::JoinSet::new();
    for m in made {
        let provider = fx.provider.clone();
        pauses.spawn(async move { provider.pause(&m).await });
    }
    for paused in pauses.join_all().await {
        paused.expect("pause");
    }
    let log = read_run_log(fx.root()).expect("every line parses");
    assert_eq!(log.len(), 16, "{log:?}");
    assert_eq!(most_running(&log), 8);
    assert!(log[8..].iter().all(|c| !c.running), "{log:?}");
}

#[test]
fn most_running_counts_each_machine_once() {
    let change = |key: &str, running: bool| RunChange {
        at: Utc::now(),
        key: key.to_owned(),
        running,
    };
    let log = [
        change("a", true),
        change("a", true),
        change("b", true),
        change("a", false),
        change("c", true),
        change("c", false),
        change("b", false),
        change("b", false),
    ];
    assert_eq!(most_running(&log), 2);
    assert_eq!(most_running(&[]), 0);
}

// ---- expose_port: the token-checked proxy ----

/// What the machine's web server saw: each request's path and whether it
/// carried a cookie, an authorization or a referrer.
#[derive(Default)]
struct Seen {
    requests: Mutex<Vec<(String, bool)>>,
    /// Each request's `X-Forwarded-Host`.
    forwarded_hosts: Mutex<Vec<Option<String>>>,
}

impl Seen {
    fn count(&self) -> usize {
        self.requests.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

fn note(seen: &Seen, uri: &axum::http::Uri, headers: &axum::http::HeaderMap) {
    let private = headers.contains_key("cookie")
        || headers.contains_key("authorization")
        || headers.contains_key("referer");
    seen.requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((uri.to_string(), private));
    seen.forwarded_hosts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(
            headers
                .get("x-forwarded-host")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
        );
}

/// A stand-in for the desktop's web port: `/hello` answers text and tries
/// to set a cookie, `/go` redirects to `/hello`, `/websockify` echoes
/// WebSocket messages.
async fn web_port(seen: Arc<Seen>) -> u16 {
    use axum::extract::ws::{Message, WebSocketUpgrade};
    use axum::http::{HeaderMap, Uri};
    use axum::response::IntoResponse;

    let app = axum::Router::new()
        .route(
            "/hello",
            axum::routing::get({
                let seen = seen.clone();
                move |uri: Uri, headers: HeaderMap| async move {
                    note(&seen, &uri, &headers);
                    ([("set-cookie", "s=1")], "hi").into_response()
                }
            }),
        )
        .route(
            "/go",
            axum::routing::get({
                let seen = seen.clone();
                move |uri: Uri, headers: HeaderMap| async move {
                    note(&seen, &uri, &headers);
                    axum::response::Redirect::temporary("/hello")
                }
            }),
        )
        .route(
            "/websockify",
            axum::routing::get({
                let seen = seen.clone();
                move |uri: Uri, headers: HeaderMap, ws: WebSocketUpgrade| async move {
                    note(&seen, &uri, &headers);
                    ws.on_upgrade(|mut socket| async move {
                        while let Some(Ok(msg)) = socket.recv().await {
                            if let Message::Text(_) | Message::Binary(_) = msg
                                && socket.send(msg).await.is_err()
                            {
                                return;
                            }
                        }
                    })
                }
            }),
        )
        .fallback({
            let seen = seen.clone();
            move |uri: Uri, headers: HeaderMap| async move {
                note(&seen, &uri, &headers);
                axum::http::StatusCode::IM_A_TEAPOT
            }
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    port
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .expect("client")
}

fn ws_url(exposed: &ExposedPort, path: &str) -> String {
    let mut url = exposed.url.join(path).expect("join");
    url.set_scheme("ws").expect("ws scheme");
    url.to_string()
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn echo(ws: &mut Ws, text: &str) -> Option<String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    ws.send(Message::text(text)).await.ok()?;
    match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
        Ok(Some(Ok(Message::Text(t)))) => Some(t.to_string()),
        _ => None,
    }
}

/// Whether the URL still answers anything other than 404.
async fn answers(url: &str) -> bool {
    matches!(http().get(url).send().await, Ok(r) if r.status() != reqwest::StatusCode::NOT_FOUND)
}

/// Waits until an open WebSocket is closed by the other side.
async fn closed(ws: &mut Ws) -> bool {
    use futures_util::StreamExt;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                None | Some(Err(_)) | Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) => return,
                Some(Ok(_)) => {}
            }
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn an_exposed_port_carries_http_and_a_websocket() {
    let fx = Fixture::new();
    let sb = fx.create().await;
    let seen = Arc::new(Seen::default());
    let port = web_port(seen.clone()).await;
    let exposed = fx
        .provider
        .expose_port(&sb, port, DEADLINE)
        .await
        .expect("expose");

    assert_eq!(exposed.url.host_str(), Some("127.0.0.1"));
    assert_ne!(
        exposed.url.port(),
        Some(port),
        "the proxy listens on a port of its own"
    );
    let token = exposed.url.path().trim_matches('/').to_owned();
    assert!(token.len() >= 64, "a long random token");
    assert!(!exposed.handle.contains(&token), "the handle is not the token");
    assert!(!format!("{exposed:?}").contains(&token));

    let resp = http()
        .get(exposed.url.join("hello?x=1").expect("join"))
        .header("cookie", "control=1")
        .header("authorization", "Bearer tok-1")
        .header("referer", exposed.url.as_str())
        .header("x-forwarded-host", "elsewhere.test")
        .send()
        .await
        .expect("get");
    assert_eq!(resp.status(), 200);
    assert!(
        resp.headers().get("set-cookie").is_none(),
        "the machine cannot set cookies"
    );
    assert_eq!(
        resp.headers().get("referrer-policy").expect("policy"),
        "no-referrer"
    );
    assert_eq!(resp.text().await.expect("body"), "hi");

    let resp = http()
        .get(exposed.url.join("go").expect("join"))
        .send()
        .await
        .expect("get");
    assert_eq!(resp.status(), 307);
    assert_eq!(
        resp.headers()
            .get("location")
            .expect("location")
            .to_str()
            .expect("text"),
        format!("/{token}/hello"),
        "a redirect within the port keeps the token"
    );

    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url(&exposed, "websockify"))
        .await
        .expect("websocket through the proxy");
    assert_eq!(echo(&mut ws, "ping").await.as_deref(), Some("ping"));
    assert_eq!(echo(&mut ws, "again").await.as_deref(), Some("again"));

    let requests = seen.requests.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(
        requests,
        vec![
            ("/hello?x=1".to_owned(), false),
            ("/go".to_owned(), false),
            ("/websockify".to_owned(), false)
        ],
        "the token is not passed on, nor cookies, credentials or the referrer"
    );
    // The host the client asked the proxy for, whatever the client claimed:
    // the desktop's bridge compares it with a viewer's `Origin`.
    let asked = format!("127.0.0.1:{}", exposed.url.port().expect("port"));
    let hosts = seen
        .forwarded_hosts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert_eq!(hosts, vec![Some(asked.clone()), Some(asked.clone()), Some(asked)]);
    fx.provider.destroy(&sb).await.expect("destroy");
}

#[tokio::test]
async fn a_wrong_token_is_refused_before_anything_is_forwarded() {
    let fx = Fixture::new();
    let sb = fx.create().await;
    let seen = Arc::new(Seen::default());
    let port = web_port(seen.clone()).await;
    let exposed = fx
        .provider
        .expose_port(&sb, port, DEADLINE)
        .await
        .expect("expose");
    let token = exposed.url.path().trim_matches('/').to_owned();
    let proxy_port = exposed.url.port().expect("port");
    let base = format!("http://127.0.0.1:{proxy_port}");
    let mut wrong = token.clone().into_bytes();
    wrong[10] = if wrong[10] == b'a' { b'b' } else { b'a' };
    let wrong = String::from_utf8(wrong).expect("text");

    for path in [
        "/".to_owned(),
        "/hello".to_owned(),
        "/websockify".to_owned(),
        format!("/{wrong}/hello"),
        format!("/{}/hello", &token[..token.len() - 1]),
        format!("/{token}x/hello"),
        format!("/x/{token}/hello"),
        format!("/hello?{token}"),
    ] {
        let resp = http().get(format!("{base}{path}")).send().await.expect("get");
        assert_eq!(resp.status(), 404, "{path} must be refused");
    }
    // An absolute URI cannot pick another host either.
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("connect");
    stream
        .write_all(b"GET http://127.0.0.1:9/hello HTTP/1.1\r\nhost: 127.0.0.1:9\r\nconnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.expect("read");
    assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");

    let refused =
        tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{proxy_port}/{wrong}/websockify")).await;
    assert!(refused.is_err(), "a WebSocket with a wrong token is refused");
    assert_eq!(seen.count(), 0, "nothing reached the machine's port");

    // The right token, to a port where nothing listens: a 502, not a hang.
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let dead_port = dead.local_addr().expect("addr").port();
    drop(dead);
    let nothing = fx
        .provider
        .expose_port(&sb, dead_port, DEADLINE)
        .await
        .expect("expose");
    let resp = http().get(nothing.url.clone()).send().await.expect("get");
    assert_eq!(resp.status(), 502);
    fx.provider.destroy(&sb).await.expect("destroy");
}

#[tokio::test]
async fn a_system_port_is_not_exposed() {
    let fx = Fixture::new();
    let sb = fx.create().await;
    assert!(!fx.provider.capabilities().may_expose(1023));
    assert!(fx.provider.capabilities().may_expose(1024));
    for port in [0, 22, 80, 443, 1023] {
        let refused = fx.provider.expose_port(&sb, port, DEADLINE).await;
        assert!(
            matches!(refused, Err(ProviderError::Fatal { .. })),
            "port {port} was exposed"
        );
    }
    assert_eq!(fx.provider.proxies.open_count(), 0, "no proxy was started");
    fx.provider.destroy(&sb).await.expect("destroy");
}

#[tokio::test]
async fn an_exposed_port_stops_answering_at_its_expiry() {
    let fx = Fixture::new();
    let sb = fx.create().await;
    let port = web_port(Arc::new(Seen::default())).await;
    let ttl = Duration::from_secs(2);
    let before = Utc::now();
    let exposed = fx.provider.expose_port(&sb, port, ttl).await.expect("expose");
    assert!(exposed.expires_at >= before + chrono::Duration::seconds(2));
    assert!(exposed.expires_at <= Utc::now() + chrono::Duration::seconds(2));

    let hello = exposed.url.join("hello").expect("join").to_string();
    assert!(answers(&hello).await);
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url(&exposed, "websockify"))
        .await
        .expect("websocket");
    assert_eq!(echo(&mut ws, "ping").await.as_deref(), Some("ping"));

    tokio::time::sleep(ttl + Duration::from_millis(300)).await;
    assert!(!answers(&hello).await, "the URL still answers after its expiry");
    assert!(closed(&mut ws).await, "an open WebSocket outlived the expiry");
    assert_eq!(fx.provider.proxies.open_count(), 0);
    fx.provider.destroy(&sb).await.expect("destroy");
}

#[tokio::test]
async fn revoking_cuts_the_url_and_open_websockets() {
    let fx = Fixture::new();
    let sb = fx.create().await;
    let other = fx.create().await;
    let port = web_port(Arc::new(Seen::default())).await;
    let exposed = fx
        .provider
        .expose_port(&sb, port, DEADLINE)
        .await
        .expect("expose");
    let kept = fx
        .provider
        .expose_port(&sb, port, DEADLINE)
        .await
        .expect("expose");
    let hello = exposed.url.join("hello").expect("join").to_string();
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url(&exposed, "websockify"))
        .await
        .expect("websocket");
    assert_eq!(echo(&mut ws, "ping").await.as_deref(), Some("ping"));

    // Another machine's ref does not revoke it.
    fx.provider.revoke_port(&other, &exposed).await.expect("revoke");
    assert!(answers(&hello).await);

    fx.provider.revoke_port(&sb, &exposed).await.expect("revoke");
    assert!(!answers(&hello).await, "the URL still answers after revoke_port");
    assert!(closed(&mut ws).await, "an open WebSocket outlived the revocation");
    fx.provider
        .revoke_port(&sb, &exposed)
        .await
        .expect("revoking twice is fine");
    assert!(
        answers(kept.url.join("hello").expect("join").as_str()).await,
        "the other URL still answers"
    );

    fx.provider.destroy(&sb).await.expect("destroy");
    fx.provider.destroy(&other).await.expect("destroy");
}

#[tokio::test]
async fn pause_and_destroy_revoke_a_machines_urls() {
    let fx = Fixture::new();
    let sb = fx.create().await;
    let port = web_port(Arc::new(Seen::default())).await;

    let exposed = fx
        .provider
        .expose_port(&sb, port, DEADLINE)
        .await
        .expect("expose");
    let hello = exposed.url.join("hello").expect("join").to_string();
    assert!(answers(&hello).await);
    fx.provider.pause(&sb).await.expect("pause");
    assert!(!answers(&hello).await, "a paused machine's URL still answers");
    fx.provider.resume(&sb, &boot()).await.expect("resume");
    assert!(!answers(&hello).await, "resume does not bring a URL back");

    let exposed = fx
        .provider
        .expose_port(&sb, port, DEADLINE)
        .await
        .expect("expose");
    let hello = exposed.url.join("hello").expect("join").to_string();
    assert!(answers(&hello).await);
    fx.provider.destroy(&sb).await.expect("destroy");
    assert!(!answers(&hello).await, "a destroyed machine's URL still answers");
    assert_eq!(fx.provider.proxies.open_count(), 0);
}
