//! Terminals and the shared shell (daemon-protocol.md, Terminals;
//! harness-pi.md, The shared shell): the real `nanoded` against the in-test
//! control plane, and, for the shared shell, the real Pi (skipped with a
//! message when `harness/node_modules` is absent). Run as root, the agent,
//! and so every shell, runs as `nobody` (skipped with a message when there
//! is none): no shell here runs as root.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Cp, Reply, Sandbox, Setup, unique};
use nanode_proto::MessageMode;
use nanode_proto::daemon::{ControlCall, DaemonEvent, HarnessStatus, Shutdown, TermDetach, TermResize};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};
use tokio::time::Instant;

/// Pi and the agent user's settings, or a skip.
macro_rules! pi_or_skip {
    ($name:expr) => {
        match (common::pi($name), agent_user()) {
            (Some(pi), Some(env)) => (pi, env),
            (Some(_), None) => {
                eprintln!(
                    "SKIPPED {}: the tests run as root and there is no user nobody",
                    $name
                );
                return;
            }
            (None, _) => return,
        }
    };
}

/// The agent user's settings: `nobody` when the tests run as root, nothing
/// otherwise (the shell then runs as the test's own user). `None` when the
/// tests run as root and there is no `nobody`.
fn agent_user() -> Option<Vec<(&'static str, &'static str)>> {
    if !nix::unistd::Uid::effective().is_root() {
        return Some(Vec::new());
    }
    match nix::unistd::User::from_name("nobody") {
        Ok(Some(_)) => Some(vec![("NANODE_AGENT_USER", "nobody")]),
        _ => None,
    }
}

/// A daemon with no Pi, its terminals and their shells as the agent user.
struct Machine {
    /// First, so that it is killed before its directory is removed.
    daemon: common::Daemon,
    cp: Cp,
    sb: Sandbox,
    /// A directory every user may write, for the shells' files.
    shared: PathBuf,
    env: Vec<(&'static str, &'static str)>,
}

impl Machine {
    async fn start(test: &str, extra: &[(&'static str, &'static str)]) -> Option<Self> {
        let Some(mut env) = agent_user() else {
            eprintln!("SKIPPED {test}: the tests run as root and there is no user nobody");
            return None;
        };
        env.extend_from_slice(extra);
        let mut sb = Sandbox::new(PathBuf::from("/nonexistent/pi"));
        let cp = Cp::start(&sb.git_root).await;
        sb.write_boot(&cp, "tok-boot-1");
        // With no harness there is no set-up: the workspace is made here, as
        // set-up would make it.
        std::fs::create_dir_all(&sb.workspace).expect("workspace");
        std::fs::set_permissions(&sb.workspace, std::fs::Permissions::from_mode(0o777)).expect("mode");
        let daemon = sb.spawn(&env);
        cp.wait_status(|s| s.harness == HarnessStatus::Unavailable).await;
        let shared = sb.tmp.path().join("shared");
        std::fs::create_dir(&shared).expect("shared dir");
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).expect("mode");
        Some(Self {
            cp,
            sb,
            daemon,
            shared,
            env,
        })
    }
}

fn events_of(cp: &Cp, event_type: &str) -> Vec<DaemonEvent> {
    unique(cp.events())
        .into_iter()
        .filter(|e| e.event_type == event_type)
        .collect()
}

/// Types a line into terminal number `number`.
fn type_line(cp: &Cp, number: u32, line: &str) {
    cp.send_input(number, format!("{line}\r").as_bytes());
}

/// Waits a little, for what should not happen.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(700)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_terminal_echoes_resizes_shares_and_closes_with_its_exit_code() {
    let Some(m) = Machine::start(
        "a_user_terminal_echoes_resizes_shares_and_closes_with_its_exit_code",
        &[],
    )
    .await
    else {
        return;
    };
    let cp = &m.cp;
    let opened = cp.term_open(None, 80, 24).await.expect("term.open");
    assert_eq!(opened.terminal_id, "u1");
    assert_eq!(opened.number, 1);
    assert!(opened.created);
    let event = cp.wait_event("terminal.opened", |_| true).await;
    assert_eq!(event.data["terminal_id"], "u1");
    assert_eq!(event.data["owner"], "user");
    assert_eq!(event.data["cols"], 80);
    assert_eq!(event.turn_id, None);
    cp.wait_status(|s| s.terminals.iter().any(|t| t.terminal_id == "u1"))
        .await;

    type_line(cp, 1, "echo hi-$((40+2))");
    cp.wait_output(1, "hi-42").await;

    let res = cp
        .term_request(ControlCall::TermResize(TermResize {
            number: 1,
            cols: 100,
            rows: 30,
        }))
        .await;
    assert!(res.ok, "{res:?}");
    type_line(cp, 1, "stty size");
    cp.wait_output(1, "30 100").await;
    cp.wait_status(|s| s.terminals.iter().any(|t| t.cols == 100 && t.rows == 30))
        .await;

    // A second attach gets the scrollback first, then what follows.
    let second = cp.term_open(Some("u1"), 100, 30).await.expect("attach");
    assert_eq!(second.terminal_id, "u1");
    assert_eq!(second.number, 2);
    assert!(!second.created);
    cp.wait_output(2, "hi-42").await;
    type_line(cp, 2, "echo both-$((1+1))");
    cp.wait_output(1, "both-2").await;
    cp.wait_output(2, "both-2").await;

    // Detaching one leaves the other.
    let res = cp
        .term_request(ControlCall::TermDetach(TermDetach { number: 1 }))
        .await;
    assert!(res.ok);
    let res = cp
        .term_request(ControlCall::TermDetach(TermDetach { number: 1 }))
        .await;
    assert!(res.ok, "detaching twice does nothing");
    type_line(cp, 2, "echo after-$((2+2))");
    cp.wait_output(2, "after-4").await;
    settle().await;
    assert!(
        !cp.output(1).contains("after-4"),
        "a detached number gets nothing"
    );
    // Input for a detached number is dropped.
    type_line(cp, 1, "echo dropped-$((3+3))");
    settle().await;
    assert!(!cp.output(2).contains("dropped-6"));
    // A resize of a detached number is refused.
    let res = cp
        .term_request(ControlCall::TermResize(TermResize {
            number: 1,
            cols: 90,
            rows: 20,
        }))
        .await;
    assert_eq!(res.error.expect("an error").code.as_str(), "terminal_not_found");

    type_line(cp, 2, "exit 3");
    let closed = cp.wait_event("terminal.closed", |_| true).await;
    assert_eq!(closed.data, json!({"terminal_id": "u1", "exit_code": 3}));
    cp.wait_status(|s| s.terminals.is_empty()).await;
    assert_eq!(events_of(cp, "terminal.opened").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ninth_user_terminal_is_refused_and_ids_are_not_used_twice() {
    let Some(m) = Machine::start(
        "the_ninth_user_terminal_is_refused_and_ids_are_not_used_twice",
        &[],
    )
    .await
    else {
        return;
    };
    let cp = &m.cp;
    for n in 1..=8 {
        let t = cp.term_open(None, 80, 24).await.expect("term.open");
        assert_eq!(t.terminal_id, format!("u{n}"));
        assert_eq!(t.number, n);
    }
    let refused = cp.term_open(None, 80, 24).await.expect_err("a ninth");
    assert_eq!(refused.code.as_str(), "terminal_limit");
    // The agent's terminal is not a user terminal.
    let agent = cp.term_open(Some("agent"), 80, 24).await.expect("agent");
    assert!(agent.created);
    assert_eq!(agent.number, 9, "a refused open takes no number");

    type_line(cp, 8, "exit");
    cp.wait_event("terminal.closed", |e| e.data["terminal_id"] == "u8")
        .await;
    let next = cp.term_open(None, 80, 24).await.expect("room again");
    assert_eq!(next.terminal_id, "u9");
    let gone = cp.term_open(Some("u8"), 80, 24).await.expect_err("u8 is gone");
    assert_eq!(gone.code.as_str(), "terminal_not_found");
    for (cols, rows) in [(1, 24), (501, 24), (80, 0), (80, 201)] {
        let bad = cp.term_open(None, cols, rows).await.expect_err("bad size");
        assert_eq!(bad.code.as_str(), "invalid_request", "{cols}x{rows}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_runs_as_the_agent_user_and_cannot_read_the_session_token() {
    if !nix::unistd::Uid::effective().is_root() {
        eprintln!("SKIPPED a_terminal_runs_as_the_agent_user_and_cannot_read_the_session_token: not root");
        return;
    }
    let Some(m) = Machine::start(
        "a_terminal_runs_as_the_agent_user_and_cannot_read_the_session_token",
        &[],
    )
    .await
    else {
        return;
    };
    let nobody = nix::unistd::User::from_name("nobody")
        .expect("lookup")
        .expect("nobody");
    let cp = &m.cp;
    let t = cp.term_open(None, 80, 24).await.expect("term.open");
    let token = m.sb.home.join("run/session_token");
    assert!(token.exists());
    type_line(
        cp,
        t.number,
        &format!(
            "echo uid=$(id -u); cat {} || echo CANNOT-$((1+1))-READ",
            token.display()
        ),
    );
    let out = cp.wait_output(t.number, "CANNOT-2-READ").await;
    assert!(out.contains(&format!("uid={}", nobody.uid)), "{out}");
    assert!(!out.contains("tok-session"), "{out}");
    // The shell itself and a child of it.
    type_line(cp, t.number, "sleep 300 &");
    let sessions = common::terminal_sessions(m.daemon.pid);
    assert_eq!(sessions.len(), 1);
    let members = cp
        .wait("the child", |_| {
            Some(common::session_members(&sessions)).filter(|m| m.len() >= 2)
        })
        .await;
    for pid in members {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        if let Some(uid) = status.lines().find(|l| l.starts_with("Uid:")) {
            assert!(
                uid.split_whitespace()
                    .skip(1)
                    .all(|u| u == nobody.uid.to_string()),
                "{pid}: {uid}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_keeps_the_terminal_and_its_scrollback() {
    let Some(m) = Machine::start("a_reconnect_keeps_the_terminal_and_its_scrollback", &[]).await else {
        return;
    };
    let cp = &m.cp;
    let t = cp.term_open(None, 80, 24).await.expect("term.open");
    type_line(cp, t.number, "echo kept-$((5*5))");
    cp.wait_output(t.number, "kept-25").await;
    let before = cp.connections();
    cp.close(1000);
    cp.wait("a new connection", |cp| (cp.connections() > before).then_some(()))
        .await;
    cp.wait_status(|s| s.terminals.iter().any(|t| t.terminal_id == "u1"))
        .await;
    // The attach ended with the connection; the terminal did not.
    let again = cp.term_open(Some("u1"), 80, 24).await.expect("attach again");
    assert_eq!(again.number, 1, "numbers start again on a new connection");
    assert!(!again.created);
    cp.wait_output(1, "kept-25").await;
    type_line(cp, 1, "echo still-$((6*6))");
    cp.wait_output(1, "still-36").await;
    assert_eq!(events_of(cp, "terminal.opened").len(), 1);
    assert!(events_of(cp, "terminal.closed").is_empty());
}

/// The number a shell loop keeps writing to `path` with `echo $i >`; 0
/// before the first. The file is empty for a moment while it is
/// rewritten, so that is read again. The shell can be put aside by a busy
/// machine between emptying the file and writing it for longer than a
/// fixed number of quick tries lasts, so the wait is by the clock.
fn count_in(path: &Path) -> u64 {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        match std::fs::read_to_string(path) {
            Err(_) => return 0,
            Ok(text) => {
                if let Ok(n) = text.trim().parse() {
                    return n;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("{} never held a number", path.display());
}

/// The daemon's resident memory, in KiB.
fn rss_kib(pid: i32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_reader_bounds_what_the_daemon_holds_and_reading_resumes() {
    let Some(m) = Machine::start(
        "a_slow_reader_bounds_what_the_daemon_holds_and_reading_resumes",
        &[],
    )
    .await
    else {
        return;
    };
    let cp = &m.cp;
    let t = cp.term_open(None, 200, 50).await.expect("term.open");
    let count = m.shared.join("count");
    type_line(
        cp,
        t.number,
        &format!(
            "i=0; while :; do i=$((i+1)); echo $i > {}; printf '%01000d\\n' $i; done",
            count.display()
        ),
    );
    let read_count = || count_in(&count);
    cp.wait("the loop to print", |_| (read_count() > 100).then_some(()))
        .await;
    let baseline = rss_kib(m.daemon.pid);
    cp.set_reading(false);
    // The program stops once the connection, the daemon's bound and the
    // pseudo-terminal are full.
    let mut last = read_count();
    let stalled = loop {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let now = read_count();
        if now == last {
            break now;
        }
        last = now;
        assert!(
            rss_kib(m.daemon.pid) < baseline + 64 * 1024,
            "memory grows without bound"
        );
    };
    let held = rss_kib(m.daemon.pid);
    assert!(
        held < baseline + 24 * 1024,
        "the daemon holds {held} KiB, from {baseline} KiB"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(read_count(), stalled, "stays stopped while nobody reads");
    cp.set_reading(true);
    cp.wait("the loop to print again", |_| {
        (read_count() > stalled + 100).then_some(())
    })
    .await;
    cp.send_input(t.number, b"\x03");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_output_to_an_attach_and_input_move_the_last_activity() {
    let Some(m) = Machine::start(
        "only_output_to_an_attach_and_input_move_the_last_activity",
        &[("NANODE_TEST_STATUS_MS", "250")],
    )
    .await
    else {
        return;
    };
    let cp = &m.cp;
    let t = cp.term_open(None, 80, 24).await.expect("term.open");
    type_line(cp, t.number, "while :; do echo tick; sleep 0.1; done");
    cp.wait_output(t.number, "tick").await;
    let res = cp
        .term_request(ControlCall::TermDetach(TermDetach { number: t.number }))
        .await;
    assert!(res.ok);
    let quiet = settled_activity(cp).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let later = cp.statuses().last().expect("a status").clone();
    assert_eq!(
        later.last_activity_at, quiet,
        "a terminal nobody is attached to does not count"
    );
    assert!(later.terminals.iter().any(|t| t.terminal_id == "u1"));

    // Attached, its output counts.
    let again = cp.term_open(Some("u1"), 80, 24).await.expect("attach");
    let moved = cp.wait_status(|s| s.last_activity_at > quiet).await;
    assert!(cp.output(again.number).contains("tick"));

    // Attached and silent, it does not; input does. The loop's end and
    // the new shell's first prompt are output to an attach: both are
    // waited for, however long a busy machine takes to print them.
    cp.send_input(again.number, b"\x03");
    cp.wait("the loop to stop at a prompt", |cp| {
        let out = cp.output(again.number);
        (out.contains("^C") && at_prompt(&out)).then_some(())
    })
    .await;
    let res = cp
        .term_request(ControlCall::TermDetach(TermDetach { number: again.number }))
        .await;
    assert!(res.ok);
    let silent = cp.term_open(None, 80, 24).await.expect("a second terminal");
    cp.wait("the second terminal's prompt", |cp| {
        at_prompt(&cp.output(silent.number)).then_some(())
    })
    .await;
    let before = settled_activity(cp).await;
    assert!(before >= moved.last_activity_at);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(cp.statuses().last().expect("a status").last_activity_at, before);
    cp.send_input(silent.number, b" ");
    cp.wait_status(|s| s.last_activity_at > before).await;
}

/// Whether a terminal's output ends at a shell's prompt.
fn at_prompt(out: &str) -> bool {
    out.ends_with("$ ") || out.ends_with("# ")
}

/// The last activity once what came before has reached a status: the
/// daemon checks for a status once a second, and activity alone sends
/// none.
async fn settled_activity(cp: &Cp) -> chrono::DateTime<chrono::Utc> {
    tokio::time::sleep(Duration::from_millis(2500)).await;
    cp.statuses().last().expect("a status").last_activity_at
}

/// Pids whose command line holds `needle`.
fn running(needle: &str) -> Vec<i32> {
    common::processes()
        .into_iter()
        .map(|(pid, ..)| pid)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .map(|c| String::from_utf8_lossy(&c).replace('\0', " ").contains(needle))
                .unwrap_or(false)
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_leaves_no_process_of_any_terminal() {
    let Some(mut m) = Machine::start("shutdown_leaves_no_process_of_any_terminal", &[]).await else {
        return;
    };
    let cp = &m.cp;
    let a = cp.term_open(None, 80, 24).await.expect("term.open");
    let b = cp.term_open(Some("agent"), 80, 24).await.expect("agent");
    // A job, one that ignores hangups, and one in a session of its own.
    type_line(
        cp,
        a.number,
        "sleep 4170001 & nohup sleep 4170002 >/dev/null 2>&1 &",
    );
    type_line(cp, b.number, "setsid sleep 4170003 & echo started-$((1+2))");
    cp.wait_output(b.number, "started-3").await;
    cp.wait("the sleeps", |_| {
        (["4170001", "4170002", "4170003"]
            .iter()
            .all(|n| !running(&format!("sleep {n}")).is_empty()))
        .then_some(())
    })
    .await;
    let id = cp.request(ControlCall::Shutdown(Shutdown {
        reason: "test".to_owned(),
    }));
    cp.wait_response(id).await;
    let exited = tokio::time::timeout(Duration::from_secs(30), m.daemon.child.wait()).await;
    assert!(exited.is_ok(), "the daemon exits");
    for n in ["4170001", "4170002", "4170003"] {
        assert!(running(&format!("sleep {n}")).is_empty(), "sleep {n} is left");
    }
    assert!(!m.sb.home.join("run/terminals.pid").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_daemon_ends_what_the_last_ones_terminals_left() {
    let Some(mut m) = Machine::start("a_restarted_daemon_ends_what_the_last_ones_terminals_left", &[]).await
    else {
        return;
    };
    let t = m.cp.term_open(None, 80, 24).await.expect("term.open");
    type_line(
        &m.cp,
        t.number,
        "nohup sleep 4170011 >/dev/null 2>&1 & setsid sleep 4170012 & echo up-$((2+2))",
    );
    m.cp.wait_output(t.number, "up-4").await;
    m.cp.wait("the sleeps", |_| {
        (!running("sleep 4170011").is_empty() && !running("sleep 4170012").is_empty()).then_some(())
    })
    .await;
    // Killed outright: nothing of its own is cleaned up.
    kill(Pid::from_raw(m.daemon.pid), Signal::SIGKILL).expect("kill");
    let _ = m.daemon.child.wait().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !running("sleep 4170011").is_empty(),
        "a program that ignores hangups outlives the daemon"
    );
    let before = m.cp.connections();
    m.daemon = m.sb.spawn(&m.env);
    m.cp.wait("the second daemon", |cp| {
        (cp.connections() > before).then_some(())
    })
    .await;
    m.cp.wait("the leftovers to be ended", |_| {
        (running("sleep 4170011").is_empty() && running("sleep 4170012").is_empty()).then_some(())
    })
    .await;
    // No terminal survives a restart: the first daemon's statuses all
    // listed one.
    m.cp.wait_status(|s| s.terminals.is_empty()).await;
    let next = m.cp.term_open(None, 80, 24).await.expect("term.open");
    assert_eq!(
        next.terminal_id, "u2",
        "ids are not used twice in a machine's life"
    );
}

// ---- The shared shell, through the real Pi --------------------------------

/// The agent's `bash` tool items, completed, in order.
fn bash_items(cp: &Cp) -> Vec<Value> {
    unique(cp.events())
        .into_iter()
        .filter(|e| e.event_type == "item.completed" && e.data["item"]["kind"] == "tool_call")
        .map(|e| e.data["item"].clone())
        .filter(|i| i["tool"] == "bash")
        .collect()
}

/// Sends input `seq` and waits for its turn to end; returns the turn's
/// last `bash` item.
async fn agent_runs(cp: &Cp, seq: i64, text: &str) -> Value {
    cp.input(seq, MessageMode::Queue, text);
    let started = cp
        .wait_event("turn.started", |e| e.data["input_seqs"] == json!([seq]))
        .await;
    let turn = started.turn_id.expect("turn");
    cp.wait_event("turn.completed", |e| e.turn_id == Some(turn)).await;
    bash_items(cp)
        .into_iter()
        .rev()
        .find(|i| {
            unique(cp.events()).iter().any(|e| {
                e.turn_id == Some(turn) && e.event_type == "item.completed" && e.data["item"]["id"] == i["id"]
            })
        })
        .expect("a bash item in the turn")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agents_command_runs_in_the_agent_terminal_where_the_user_sees_it() {
    let (pi, env) = pi_or_skip!("the_agents_command_runs_in_the_agent_terminal_where_the_user_sees_it");
    let s = Setup::start(pi, false, &env).await;
    let attach = s.cp.term_open(Some("agent"), 120, 40).await.expect("agent");
    assert!(attach.created);
    let opened = s.cp.wait_event("terminal.opened", |_| true).await;
    assert_eq!(opened.data["terminal_id"], "agent");
    assert_eq!(opened.data["owner"], "agent");

    let item = agent_runs(&s.cp, 1, "BASH:echo shared-$((6*7))").await;
    assert_eq!(item["status"], "ok");
    assert_eq!(item["exit_code"], 0);
    assert_eq!(item["terminal_id"], "agent");
    assert_eq!(item["output"]["text"], "shared-42\n");
    let screen = s.cp.output(attach.number);
    assert!(
        screen.contains("echo shared-$((6*7))"),
        "the command is on the screen: {screen:?}"
    );
    assert!(screen.contains("shared-42"), "{screen:?}");
    assert!(
        !screen.contains("\\x"),
        "the command reached the shell unseen: {screen:?}"
    );

    // A failing command reports its status; one that does not parse,
    // bash's complaint.
    let item = agent_runs(&s.cp, 2, "BASH:echo before; (exit 7)").await;
    assert_eq!(item["status"], "error");
    assert_eq!(item["exit_code"], 7);
    assert!(
        item["output"]["text"]
            .as_str()
            .expect("text")
            .starts_with("before\n")
    );
    let item = agent_runs(&s.cp, 3, "BASH:if then fi").await;
    assert_eq!(item["status"], "error");
    assert_eq!(item["exit_code"], 2);
    assert!(
        item["output"]["text"]
            .as_str()
            .expect("text")
            .contains("syntax error"),
        "{item}"
    );

    // Text that looks like a mark, with or without the escape, is output.
    let item = agent_runs(
        &s.cp,
        4,
        "BASH:printf '\\033]6973;guess;p;9;0\\007'; echo ']6973;guess;p;9;0'; echo real-end",
    )
    .await;
    assert_eq!(item["exit_code"], 0);
    assert_eq!(item["output"]["text"], "]6973;guess;p;9;0\nreal-end\n");

    // Quotes, newlines and a here-document run as written.
    let command = "cat <<'EOF' > note.txt\nit's \"quoted\" $HOME \\n\nEOF\nX='a  b'; echo \"[$X]\" 'single $X'\ncat note.txt";
    let item = agent_runs(&s.cp, 5, &format!("BASH:{command}")).await;
    assert_eq!(item["exit_code"], 0, "{item}");
    assert_eq!(
        item["output"]["text"],
        "[a  b] single $X\nit's \"quoted\" $HOME \\n\n"
    );
    assert_eq!(
        events_of(&s.cp, "terminal.opened").len(),
        1,
        "one agent terminal throughout"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_shell_is_kept_between_commands_and_shared_with_the_user() {
    let (pi, env) = pi_or_skip!("the_shell_is_kept_between_commands_and_shared_with_the_user");
    let s = Setup::start(pi, false, &env).await;
    let dir = s.sb.tmp.path().join("elsewhere");
    std::fs::create_dir(&dir).expect("dir");
    let item = agent_runs(
        &s.cp,
        1,
        &format!("BASH:cd {} && export KEPT=yes-$((1+1))", dir.display()),
    )
    .await;
    assert_eq!(item["exit_code"], 0);
    let item = agent_runs(&s.cp, 2, "BASH:pwd; echo $KEPT").await;
    assert_eq!(item["output"]["text"], format!("{}\nyes-2\n", dir.display()));

    // What the user types is seen by the agent's next command.
    let attach = s.cp.term_open(Some("agent"), 80, 24).await.expect("agent");
    assert!(!attach.created);
    type_line(
        &s.cp,
        attach.number,
        "export TYPED=by-the-user; echo typed-$((3+4))",
    );
    s.cp.wait_output(attach.number, "typed-7").await;
    settle().await;
    let item = agent_runs(&s.cp, 3, "BASH:echo got=$TYPED").await;
    assert_eq!(item["output"]["text"], "got=by-the-user\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn abort_and_the_timeout_stop_a_command_and_the_shell_carries_on() {
    let (pi, env) = pi_or_skip!("abort_and_the_timeout_stop_a_command_and_the_shell_carries_on");
    let s = Setup::start(pi, false, &env).await;
    s.cp.input(1, MessageMode::Queue, "BASH:sleep 4170021; echo not-reached");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    s.cp.wait("the command to run", |_| {
        (!running("sleep 4170021").is_empty()).then_some(())
    })
    .await;
    s.cp.abort(1);
    let done =
        s.cp.wait_event("turn.completed", |e| e.turn_id == Some(turn))
            .await;
    assert_eq!(
        done.data["status"],
        "aborted",
        "{}; its command: {:?}",
        done.data,
        bash_items(&s.cp)
    );
    s.cp.wait("the command to stop", |_| {
        running("sleep 4170021").is_empty().then_some(())
    })
    .await;

    let started = Instant::now();
    s.cp.push_replies([Reply::Tool {
        name: "bash".into(),
        input: json!({"command": "echo partial; sleep 4170022; echo not-reached", "timeout": 1}),
    }]);
    s.cp.input(2, MessageMode::Queue, "a command with a timeout");
    let started_turn =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([2]))
            .await;
    s.cp.wait_event("turn.completed", |e| e.turn_id == started_turn.turn_id)
        .await;
    let item = bash_items(&s.cp).pop().expect("the item");
    assert_eq!(item["status"], "error");
    let text = item["output"]["text"].as_str().expect("text");
    assert!(text.starts_with("partial\n"), "{text}");
    assert!(text.contains("timed out after 1 seconds"), "{text}");
    assert!(!text.contains("not-reached"), "{text}");
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(running("sleep 4170022").is_empty());

    // The same shell runs the next command.
    let item = agent_runs(&s.cp, 3, "BASH:echo after-$((4+4))").await;
    assert_eq!(item["output"]["text"], "after-8\n");
    assert_eq!(events_of(&s.cp, "terminal.opened").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bash_tool_takes_a_timeout_as_pi_does_and_says_what_its_shell_keeps() {
    let (pi, env) = pi_or_skip!("the_bash_tool_takes_a_timeout_as_pi_does_and_says_what_its_shell_keeps");
    let s = Setup::start(pi, false, &env).await;
    // A timeout Pi refuses is refused, and the command does not run.
    for (seq, timeout, refusal) in [
        (1, json!(0), "Invalid timeout: must be a finite number of seconds"),
        (
            2,
            json!(-1),
            "Invalid timeout: must be a finite number of seconds",
        ),
        (
            3,
            json!(3_000_000),
            "Invalid timeout: maximum is 2147483.647 seconds",
        ),
    ] {
        s.cp.push_replies([Reply::Tool {
            name: "bash".into(),
            input: json!({"command": "echo ran-4170091", "timeout": timeout}),
        }]);
        s.cp.input(seq, MessageMode::Queue, "a command with a bad timeout");
        let started =
            s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([seq]))
                .await;
        s.cp.wait_event("turn.completed", |e| e.turn_id == started.turn_id)
            .await;
        let item = bash_items(&s.cp).pop().expect("the item");
        assert_eq!(item["status"], "error", "{timeout}: {item}");
        let text = item["output"]["text"].as_str().expect("text");
        assert!(text.contains(refusal), "{timeout}: {text}");
        assert!(!text.contains("ran-4170091"), "{timeout}: {text}");
    }
    // The description says what the shared shell does differently.
    let tools = s.cp.model_requests()[0].body["tools"].clone();
    let bash = tools
        .as_array()
        .expect("tools")
        .iter()
        .find(|t| t["name"] == "bash")
        .expect("bash")
        .clone();
    let description = bash["description"].as_str().expect("description");
    assert!(!description.contains("do not get input"), "{description}");
    assert!(description.contains("waits for the user"), "{description}");
    assert!(description.contains("keep running"), "{description}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_terminal_fails_the_command_and_a_dead_shell_is_replaced() {
    let (pi, mut env) = pi_or_skip!("a_busy_terminal_fails_the_command_and_a_dead_shell_is_replaced");
    env.push(("NANODE_TEST_TERM_BUSY_MS", "1500"));
    let s = Setup::start(pi, false, &env).await;
    let attach = s.cp.term_open(Some("agent"), 80, 24).await.expect("agent");
    // The user runs a program in the agent's terminal.
    type_line(&s.cp, attach.number, "sleep 4170031");
    s.cp.wait("the user's program", |_| {
        (!running("sleep 4170031").is_empty()).then_some(())
    })
    .await;
    let started = Instant::now();
    let item = agent_runs(&s.cp, 1, "BASH:echo never-$((1+1))").await;
    let waited = started.elapsed();
    assert_eq!(item["status"], "error");
    let text = item["output"]["text"].as_str().expect("text");
    assert!(text.contains("the user is using the agent's terminal"), "{text}");
    assert!(waited >= Duration::from_millis(1500), "{waited:?}");
    assert!(!s.cp.output(attach.number).contains("never-2"));
    assert!(
        !running("sleep 4170031").is_empty(),
        "the user's program is left alone"
    );

    // The user ends it; then leaves the shell.
    s.cp.send_input(attach.number, b"\x03");
    s.cp.wait("the user's program to end", |_| {
        running("sleep 4170031").is_empty().then_some(())
    })
    .await;
    type_line(&s.cp, attach.number, "exit 0");
    let closed =
        s.cp.wait_event("terminal.closed", |e| e.data["terminal_id"] == "agent")
            .await;
    assert_eq!(closed.data["exit_code"], 0);
    let item = agent_runs(&s.cp, 2, "BASH:echo alive-$((2+3))").await;
    assert_eq!(item["exit_code"], 0, "{item}");
    let text = item["output"]["text"].as_str().expect("text");
    assert!(text.starts_with("alive-5\n"), "{text}");
    assert!(text.contains("shell was started again"), "{text}");
    assert_eq!(events_of(&s.cp, "terminal.opened").len(), 2);
}

// ---- The local provider -----------------------------------------------------

/// Kills, when dropped, every process that names `root` in its environment
/// and the machines' groups and sessions, so a failing test leaves nothing
/// running.
struct KillMachines(PathBuf);

impl Drop for KillMachines {
    fn drop(&mut self) {
        let needle = self.0.to_string_lossy().into_owned();
        for (pid, ..) in common::processes() {
            let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            if String::from_utf8_lossy(&environ).contains(&needle) {
                let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
            }
        }
        for entry in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let Ok(bytes) = std::fs::read(entry.path().join("meta.json")) else {
                continue;
            };
            let Ok(meta) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if let Some(pgid) = meta["pgid"].as_i64().and_then(|p| i32::try_from(p).ok()) {
                let _ = nix::sys::signal::killpg(Pid::from_raw(pgid), Signal::SIGKILL);
            }
            let sids: Vec<i32> = meta["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s["sid"].as_i64().and_then(|p| i32::try_from(p).ok()))
                .collect();
            common::kill_sessions(&sids);
        }
    }
}

/// The state letters of the processes whose command line holds `needle`.
fn states(needle: &str) -> Vec<char> {
    running(needle)
        .into_iter()
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            stat[stat.rfind(')')? + 2..].chars().next()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_local_provider_freezes_resumes_and_ends_a_terminals_child() {
    use nanode_sandbox::local::{LocalConfig, LocalProvider, SIZE};
    use nanode_sandbox::{BootFile, PauseKind, ResumeOutcome, SandboxProvider, SandboxSpec};
    let name = "the_local_provider_freezes_resumes_and_ends_a_terminals_child";
    let user = if nix::unistd::Uid::effective().is_root() {
        match nix::unistd::User::from_name("nobody") {
            Ok(Some(user)) => Some(user),
            _ => {
                eprintln!("SKIPPED {name}: the tests run as root and there is no user nobody");
                return;
            }
        }
    } else {
        None
    };
    let tmp = tempfile::tempdir().expect("temporary directory");
    std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
    let root = tmp.path().join("machines");
    let _guard = KillMachines(root.clone());
    let shared = tmp.path().join("shared");
    std::fs::create_dir(&shared).expect("shared");
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).expect("mode");
    let git_root = tmp.path().join("git");
    std::fs::create_dir(&git_root).expect("git");
    let cp = Cp::start(&git_root).await;

    let mut config = LocalConfig::new(&root, env!("CARGO_BIN_EXE_nanoded"));
    config.agent_user = user.as_ref().map(|u| u.name.clone());
    config.daemon_env = vec![("NANODE_PI_BIN".to_owned(), "/nonexistent/pi".to_owned())];
    let provider = LocalProvider::new(config);
    let thread = cp.thread_id();
    let key = nanode_sandbox::sandbox_key(thread, 1);
    let spec = SandboxSpec {
        labels: nanode_sandbox::standard_labels(thread, 1, &key, "test"),
        key,
        image: "local".to_owned(),
        size: SIZE.to_owned(),
        region: None,
    };
    let machine = provider.create(&spec).await.expect("create");
    // With no harness there is no set-up to give the workspace to the
    // agent: given here, with a way to it.
    if let Some(user) = &user {
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o711)).expect("mode");
        let workspace = root.join(&machine.id).join("workspace");
        std::os::unix::fs::chown(&workspace, Some(user.uid.as_raw()), Some(user.gid.as_raw()))
            .expect("chown");
    }
    let boot = BootFile {
        control_url: url::Url::parse(&cp.url()).expect("url"),
        boot_token: "tok-boot-1".to_owned(),
        thread_id: thread,
    };
    provider
        .start_daemon(&machine, &boot)
        .await
        .expect("start_daemon");
    cp.wait_status(|s| s.harness == HarnessStatus::Unavailable).await;

    // A terminal, and a child of its shell that counts.
    let t = cp.term_open(None, 80, 24).await.expect("term.open");
    let count = shared.join("count");
    type_line(
        &cp,
        t.number,
        &format!(
            "sh -c 'i=0; while :; do i=$((i+1)); echo $i > {}; sleep 0.05; done' &",
            count.display()
        ),
    );
    let read_count = || count_in(&count);
    cp.wait("the child to count", |_| (read_count() > 3).then_some(()))
        .await;

    assert_eq!(provider.pause(&machine).await.expect("pause"), PauseKind::Memory);
    // The child's command line names this test's own file.
    let child = count.display().to_string();
    let paused = states(&child);
    assert!(
        !paused.is_empty() && paused.iter().all(|s| *s == 'T'),
        "{paused:?}"
    );
    let frozen = read_count();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(read_count(), frozen, "the child counted while paused");

    assert_eq!(
        provider.resume(&machine, &boot).await.expect("resume"),
        ResumeOutcome::Memory
    );
    cp.wait("the child to count again", |_| {
        (read_count() > frozen + 3).then_some(())
    })
    .await;

    provider.destroy(&machine).await.expect("destroy");
    assert!(running(&child).is_empty(), "the child is left");
    assert!(!root.join(&machine.id).exists());
}

/// Opens terminals until one's shell prints `want` for `$APP_TOKEN` and
/// returns what `$LANG` was in it. The daemon reads a changed
/// list a moment after it asks, so the first shell may be too early; five
/// are tried.
async fn app_token_in_a_new_terminal(cp: &Cp, want: &str) -> String {
    let mut last = String::new();
    for round in 0..5 {
        let t = cp.term_open(None, 80, 24).await.expect("term.open");
        type_line(
            cp,
            t.number,
            &format!("echo \"token=${{APP_TOKEN:-none}} git=$LANG end-$(({round}+1))\"; exit"),
        );
        let out = cp.wait_output(t.number, &format!("end-{}", round + 1)).await;
        if out.contains(&format!("token={want} ")) {
            let lang = out.rsplit("git=").next().unwrap_or_default();
            return lang.split(" end-").next().unwrap_or_default().to_owned();
        }
        last = out;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("no new terminal had APP_TOKEN={want}; the last one printed: {last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_terminal_has_the_secrets_of_the_moment_and_never_instead_of_a_machine_setting() {
    const VALUE: &str = "nanode-dummy-terminal-secret-0001";
    let Some(m) = Machine::start(
        "a_new_terminal_has_the_secrets_of_the_moment_and_never_instead_of_a_machine_setting",
        &[],
    )
    .await
    else {
        return;
    };
    let cp = &m.cp;
    // A secret, and one named for something the daemon sets itself.
    cp.set_secrets(Some(&[("APP_TOKEN", VALUE), ("LANG", "from-a-secret")]));
    cp.secrets_changed();
    cp.wait_request("secrets.list", 1).await;
    let git = app_token_in_a_new_terminal(cp, VALUE).await;
    assert!(!git.is_empty(), "the machine sets LANG");
    assert!(!git.contains("from-a-secret"), "{git}");

    // Deleted: no shell opened afterwards has it.
    cp.set_secrets(Some(&[]));
    cp.secrets_changed();
    cp.wait_request("secrets.list", 2).await;
    app_token_in_a_new_terminal(cp, "none").await;
}
