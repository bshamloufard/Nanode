//! The real `nanoded` driving the real Pi when something breaks: the
//! connection, Pi, the daemon itself, or the way to the control plane.
//! Nothing is lost and nothing runs twice. Skipped, with a message, when
//! `harness/node_modules` is absent.

mod common;

use std::time::Duration;

use common::{Cp, NextWelcome, ROOT_AGENT, Setup, item, pi_or_skip, rebuild, wait_pi};
use nanode_proto::MessageMode;
use nanode_proto::daemon::HarnessStatus;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn after_a_reconnect_unacknowledged_events_come_again_with_the_same_n() {
    let pi = pi_or_skip!("after_a_reconnect_unacknowledged_events_come_again_with_the_same_n");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.set_auto_ack(false);
    s.cp.input(1, MessageMode::Queue, "say hello");
    let turn = s.cp.first_turn().await;
    s.cp.completed(turn).await;
    let first: Vec<_> = s.cp.events_on(1);
    let k = first.iter().map(|e| e.n).min().expect("events") + 1;
    s.cp.set_next_welcome(NextWelcome {
        acked_event_n: Some(k),
        ..NextWelcome::default()
    });
    s.cp.close(1001);
    s.cp.wait("a second connection", |cp| (cp.connections() == 2).then_some(()))
        .await;
    let expected: Vec<_> = first.iter().filter(|e| e.n > k).cloned().collect();
    let again =
        s.cp.wait("the resend", |cp| {
            let got = cp.events_on(2);
            (got.len() >= expected.len()).then_some(got)
        })
        .await;
    assert_eq!(
        &again[..expected.len()],
        &expected[..],
        "same n, same order, same content"
    );
    assert_eq!(
        s.cp.hellos()[1].next_event_n,
        first.iter().map(|e| e.n).max().expect("n") + 1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_turn_is_dropped_and_repair_deltas_follow_welcome() {
    let pi = pi_or_skip!("a_closed_turn_is_dropped_and_repair_deltas_follow_welcome");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    // Repair: a slow text item is open across a reconnect.
    s.cp.input(1, MessageMode::Queue, "SLOW");
    let turn = s.cp.first_turn().await;
    s.cp.wait("a few deltas", |cp| (cp.deltas().len() >= 3).then_some(()))
        .await;
    s.cp.close(1001);
    let repair =
        s.cp.wait("a repair delta", |cp| {
            cp.deltas_on(2).into_iter().find(|d| d.offset == 0)
        })
        .await;
    assert!(repair.text.starts_with("part0 part1 "), "{repair:?}");
    let done = s.cp.completed(turn).await;
    assert_eq!(done.data["status"], "completed");
    let message =
        s.cp.wait_event("item.completed", |e| item(e)["kind"] == "agent_message")
            .await;
    let id = item(&message)["id"].as_str().expect("id");
    assert_eq!(
        rebuild(&s.cp.deltas_on(2), id),
        item(&message)["text"].as_str().expect("text")
    );

    // `closed_turn_id`: the control plane closed the open turn while away,
    // without taking its events. Input 2 started it and input 3 was
    // consumed into it.
    s.cp.set_auto_ack(false);
    s.cp.input(2, MessageMode::Queue, "BASH:sleep 1");
    let open = s.cp.wait_nth("turn.started", 1).await.turn_id.expect("turn");
    s.cp.input(3, MessageMode::Queue, "SLOW");
    s.cp.wait_event("input.consumed", |e| e.data["input_seq"] == 3)
        .await;
    s.cp.set_next_welcome(NextWelcome {
        closed_turn_id: Some(open),
        ..NextWelcome::default()
    });
    s.cp.close(1001);
    s.cp.wait("a third connection", |cp| (cp.connections() == 3).then_some(()))
        .await;
    s.cp.set_auto_ack(true);
    // The daemon stops the run; nothing of that turn comes again.
    s.cp.wait_status(|st| st.turn_id.is_none() && st.last_input_seq == 3)
        .await;
    s.cp.input(4, MessageMode::Queue, "next");
    let next = s.cp.turn_of(4).await;
    s.cp.completed(next).await;
    let after = s.cp.events_on(3);
    assert!(
        after.iter().all(|e| e.turn_id != Some(open)),
        "no event of the closed turn after welcome"
    );
    // But the fates of its inputs come, without the turn.
    for seq in [2, 3] {
        assert!(
            after.iter().any(|e| e.event_type == "input.consumed"
                && e.data["input_seq"] == seq
                && e.turn_id.is_none()),
            "input {seq} has its fate: {after:#?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn killing_pi_fails_the_turn_restarts_it_and_three_crashes_stop_the_restarts() {
    let pi = pi_or_skip!("killing_pi_fails_the_turn_restarts_it_and_three_crashes_stop_the_restarts");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    let first = wait_pi(s.daemon.pid, &[]).await;
    s.cp.input(1, MessageMode::Queue, "BASH:sleep 30");
    let turn = s.cp.first_turn().await;
    s.cp.wait_event("item.started", |e| item(e)["kind"] == "tool_call")
        .await;
    // Held by Pi, not consumed: handed over again after the restart.
    s.cp.input(2, MessageMode::Queue, "held across the crash");
    tokio::time::sleep(Duration::from_millis(500)).await;
    kill(Pid::from_raw(first), Signal::SIGKILL).expect("kill Pi");

    let done = s.cp.completed(turn).await;
    assert_eq!(done.data["status"], "failed");
    assert_eq!(done.data["error"]["code"], "harness_crashed");
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["kind"] == "tool_call")
            .await;
    assert_eq!(item(&tool)["status"], "error");
    s.cp.wait_event("notice", |e| e.data["code"] == "harness_restarted")
        .await;
    let second = wait_pi(s.daemon.pid, &[first]).await;
    let resumed = s.cp.turn_of(2).await;
    s.cp.completed(resumed).await;
    // The same session: the restarted Pi sends the model the conversation
    // so far.
    let last = s.cp.model_requests().last().cloned().expect("a model call");
    let history = last.body["messages"].to_string();
    assert!(history.contains("BASH:sleep 30"), "{history}");

    kill(Pid::from_raw(second), Signal::SIGKILL).expect("kill Pi");
    let third = wait_pi(s.daemon.pid, &[first, second]).await;
    kill(Pid::from_raw(third), Signal::SIGKILL).expect("kill Pi");
    s.cp.wait_event("notice", |e| e.data["code"] == "harness_unavailable")
        .await;
    s.cp.wait_status(|st| st.harness == HarnessStatus::Unavailable)
        .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        common::pi_pids(s.daemon.pid).is_empty(),
        "no restart after three crashes"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_input_mark_survives_sigkill_of_the_daemon() {
    let pi = pi_or_skip!("the_input_mark_survives_sigkill_of_the_daemon");
    let mut s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "say hello");
    let turn = s.cp.first_turn().await;
    s.cp.completed(turn).await;
    s.cp.input(2, MessageMode::Queue, "BASH:sleep 30");
    s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([2]))
        .await;
    // Input 2 is settled once Pi has it in its session, which may be a
    // moment after `turn.started`. Killed as soon as the mark is on disk.
    let state_file = s.sb.home.join("state.json");
    let mark = || {
        let state: Value =
            serde_json::from_str(&std::fs::read_to_string(&state_file).expect("state.json")).expect("json");
        state["last_input_seq"].as_i64()
    };
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while mark() != Some(2) {
        assert!(std::time::Instant::now() < until, "input 2 was never settled");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    s.daemon.kill().await;
    assert_eq!(mark(), Some(2));
    let _again = s.sb.spawn(&[ROOT_AGENT]);
    let hello =
        s.cp.wait("a hello from the new daemon", |cp| cp.hellos().get(1).cloned())
            .await;
    assert_eq!(hello.last_input_seq, 2);
    assert_eq!(hello.start, nanode_proto::daemon::StartKind::Restarted);
    // A redelivered input below the mark is ignored.
    s.cp.wait_running().await;
    let before = s.cp.events().len();
    s.cp.input(2, MessageMode::Queue, "BASH:sleep 30");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        s.cp.events()[before..]
            .iter()
            .all(|e| e.event_type != "turn.started"),
        "input 2 is not run twice"
    );
}

/// The mark in `state.json` (0 when there is none yet).
fn saved_mark(sb: &common::Sandbox) -> i64 {
    std::fs::read_to_string(sb.home.join("state.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v["last_input_seq"].as_i64())
        .unwrap_or(0)
}

async fn wait_saved_mark(cp: &Cp, sb: &common::Sandbox, at: i64) {
    cp.wait(&format!("mark {at} in state.json"), |_| {
        (saved_mark(sb) >= at).then_some(())
    })
    .await;
}

/// Every input's fates in the events the control plane took, in order:
/// `turn.started` and `input.consumed` say consumed, `input.cancelled`
/// cancelled.
fn fates(cp: &Cp) -> std::collections::BTreeMap<i64, Vec<&'static str>> {
    let mut fates = std::collections::BTreeMap::<i64, Vec<&'static str>>::new();
    for e in cp.taken() {
        let (seqs, fate) = match e.event_type.as_str() {
            "turn.started" => (e.data["input_seqs"].clone(), "consumed"),
            "input.consumed" => (json!([e.data["input_seq"]]), "consumed"),
            "input.cancelled" => (e.data["input_seqs"].clone(), "cancelled"),
            _ => continue,
        };
        for seq in seqs.as_array().into_iter().flatten().filter_map(Value::as_i64) {
            fates.entry(seq).or_default().push(fate);
        }
    }
    fates
}

/// Starts the daemon again and waits until Pi runs under it.
async fn restart(s: &mut Setup, env: &[(&str, &str)]) {
    let conn = s.cp.connections() + 1;
    s.daemon = s.sb.spawn(env);
    s.cp.wait_running_on(conn).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_input_keeps_one_fate_when_the_daemon_dies_before_the_control_plane_takes_it() {
    let pi = pi_or_skip!("every_input_keeps_one_fate_when_the_daemon_dies_before_the_control_plane_takes_it");
    let mut s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    // Nothing is taken until the last daemon: each one dies after the
    // mark passed an input and before its fate was acknowledged.
    s.cp.set_auto_ack(false);

    // 1: an input that started a turn (its fate is `turn.started`).
    s.cp.input(1, MessageMode::Queue, "say hello");
    let turn = s.cp.turn_of(1).await;
    s.cp.completed(turn).await;
    wait_saved_mark(&s.cp, &s.sb, 1).await;
    s.daemon.kill().await;

    // 2 starts a turn and 3, queued behind it, is cancelled by an abort.
    restart(&mut s, &[ROOT_AGENT]).await;
    s.cp.input(2, MessageMode::Queue, "BASH:sleep 30");
    let turn = s.cp.turn_of(2).await;
    s.cp.input(3, MessageMode::Queue, "say later");
    tokio::time::sleep(Duration::from_millis(300)).await;
    s.cp.abort(3);
    s.cp.completed(turn).await;
    wait_saved_mark(&s.cp, &s.sb, 3).await;
    s.daemon.kill().await;

    // 4 starts a turn and 5, queued behind it, is consumed into it.
    restart(&mut s, &[ROOT_AGENT]).await;
    s.cp.input(4, MessageMode::Queue, "BASH:sleep 1");
    let turn = s.cp.turn_of(4).await;
    s.cp.input(5, MessageMode::Queue, "say hi");
    s.cp.wait_event("input.consumed", |e| e.data["input_seq"] == 5)
        .await;
    s.cp.completed(turn).await;
    wait_saved_mark(&s.cp, &s.sb, 5).await;
    s.daemon.kill().await;

    s.cp.set_auto_ack(true);
    restart(&mut s, &[ROOT_AGENT]).await;
    assert_eq!(s.cp.hellos().last().expect("hello").last_input_seq, 5);
    s.cp.wait("a fate for every input", |cp| {
        (fates(cp).len() == 5).then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let fates = fates(&s.cp);
    let expected: Vec<(i64, Vec<&str>)> = vec![
        (1, vec!["consumed"]),
        (2, vec!["consumed"]),
        (3, vec!["cancelled"]),
        (4, vec!["consumed"]),
        (5, vec!["consumed"]),
    ];
    assert_eq!(fates.into_iter().collect::<Vec<_>>(), expected);
    // Taken, they are forgotten.
    s.cp.wait("state.json without fates", |_| {
        let text = std::fs::read_to_string(s.sb.home.join("state.json")).ok()?;
        let v: Value = serde_json::from_str(&text).ok()?;
        v["outcomes"].as_array().is_some_and(Vec::is_empty).then_some(())
    })
    .await;
}

/// The highest `n` received in this boot.
fn highest_n(cp: &Cp) -> i64 {
    cp.events().iter().map(|e| e.n).max().unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_outbox_stops_the_run_and_holds_no_more_than_its_limit() {
    let pi = pi_or_skip!("a_full_outbox_stops_the_run_and_holds_no_more_than_its_limit");
    const LIMIT: i64 = 8;
    let s = Setup::start(pi, false, &[ROOT_AGENT, ("NANODE_TEST_OUTBOX_MAX_EVENTS", "8")]).await;
    // Everything so far is taken; from here nothing is.
    s.cp.wait("the start acknowledged", |cp| {
        (cp.taken().len() == cp.events().len()).then_some(())
    })
    .await;
    let base = highest_n(&s.cp);
    s.cp.set_auto_ack(false);
    // A run that would go on calling tools for a long time.
    s.cp.push_replies((0..40).map(|i| common::tool("bash", json!({ "command": format!("echo {i}") }))));
    s.cp.input(1, MessageMode::Queue, "go");
    s.cp.wait("a full outbox", |cp| {
        (highest_n(cp) >= base + LIMIT).then_some(())
    })
    .await;
    let calls = s.cp.model_requests().len();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(highest_n(&s.cp), base + LIMIT, "events past the limit were sent");
    assert!(
        s.cp.model_requests().len() <= calls + 1,
        "the agent kept working: {calls} model calls, then {}",
        s.cp.model_requests().len()
    );

    // Once the control plane takes the events, the run ends aborted.
    s.cp.set_auto_ack(true);
    s.cp.ack_all();
    let done =
        s.cp.wait_event("turn.completed", |e| e.data["status"] == "aborted")
            .await;
    assert_eq!(done.data["aborted_by"], "offline");
    assert!(s.cp.model_requests().len() < 20, "the run was not stopped");
    // And new work runs again.
    s.cp.input(2, MessageMode::Queue, "say hello");
    let next = s.cp.turn_of(2).await;
    let done = s.cp.completed(next).await;
    assert_eq!(done.data["status"], "completed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_away_from_the_control_plane_aborts_its_run() {
    let pi = pi_or_skip!("a_daemon_away_from_the_control_plane_aborts_its_run");
    let s = Setup::start(pi, false, &[ROOT_AGENT, ("NANODE_TEST_OFFLINE_ABORT_MS", "1500")]).await;
    s.cp.input(1, MessageMode::Queue, "BASH:sleep 30");
    let turn = s.cp.first_turn().await;
    s.cp.wait_event("item.started", |e| item(e)["tool"] == "bash")
        .await;
    s.cp.set_refuse(true);
    s.cp.close(1001);
    // Back only once the run was given up.
    s.sb.wait_log("the control plane is out of reach", 1).await;
    s.cp.set_refuse(false);
    let done = s.cp.completed(turn).await;
    assert_eq!(done.data["status"], "aborted");
    assert_eq!(done.data["aborted_by"], "offline");
    let took = done.data["duration_ms"].as_u64().expect("duration");
    assert!(took < 10_000, "aborted only after {took} ms");
}

/// Whether `pid` runs: it is not gone, and not a zombie.
fn is_live(pid: i32) -> bool {
    common::process(pid).is_some_and(|p| p.state != 'Z')
}

/// The live processes below `root`.
fn live_descendants(root: i32) -> Vec<i32> {
    let all = common::processes();
    let mut out = Vec::new();
    let mut todo = vec![root];
    while let Some(parent) = todo.pop() {
        for p in &all {
            if p.ppid == parent && !out.contains(&p.pid) {
                out.push(p.pid);
                todo.push(p.pid);
            }
        }
    }
    out
}

/// The pinned Pi exits when its stdin closes and takes its tools along, so
/// a daemon's SIGKILL leaves nothing of a Pi that is well (checked by
/// running it). A harness that hangs notices neither that nor the SIGHUP
/// an orphaned stopped group gets; this stand-in does neither, and keeps
/// children as tools: one in its group, one in a session of its own (as
/// Pi starts its tools).
#[tokio::test(flavor = "multi_thread")]
async fn a_harness_a_killed_daemon_left_running_is_ended_by_the_next() {
    let fakes = tempfile::tempdir().expect("tmp");
    let hung = fakes.path().join("hung-harness");
    nanode_fakes::executable::write(
        &hung,
        "#!/bin/sh\ntrap '' HUP TERM\nsleep 1000 &\nif command -v setsid >/dev/null; then setsid sleep 1001 & fi\nwait\n",
    )
    .expect("write");
    let mut sb = common::Sandbox::new(hung);
    let cp = Cp::start(&sb.git_root).await;
    sb.write_boot(&cp, "tok-boot-1");
    let mut daemon = sb.spawn(&[ROOT_AGENT]);
    let old = wait_pi(daemon.pid, &[]).await;
    let has_setsid = std::process::Command::new("sh")
        .args(["-c", "command -v setsid >/dev/null"])
        .status()
        .is_ok_and(|s| s.success());
    let children = if has_setsid { 2 } else { 1 };
    let tools = cp
        .wait("the harness's children", |_| {
            let below = live_descendants(old);
            (below.len() >= children).then_some(below)
        })
        .await;
    // The daemon records the group it started just after starting it; a
    // daemon killed before that leaves nothing for the next one to find.
    // On a busy machine the harness can have its children before then.
    let record = sb.home.join("run/harness.pid");
    cp.wait("the daemon to record the harness's group", |_| {
        let text = std::fs::read_to_string(&record).ok()?;
        (text.split_whitespace().next() == Some(old.to_string().as_str())).then_some(())
    })
    .await;

    // Only the daemon dies.
    kill(Pid::from_raw(daemon.pid), Signal::SIGKILL).expect("kill");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(is_live(old), "the harness went with the daemon");
    assert!(tools.iter().all(|pid| is_live(*pid)));

    daemon = sb.spawn(&[ROOT_AGENT]);
    let new = wait_pi(daemon.pid, &[old]).await;
    cp.wait("the old harness and its child gone", |_| {
        std::iter::once(&old)
            .chain(&tools)
            .all(|pid| !is_live(*pid))
            .then_some(())
    })
    .await;
    assert_eq!(common::pi_pids(daemon.pid), vec![new]);
    // The new stand-in's child in a session of its own is out of reach of
    // `Daemon::kill`.
    let left = live_descendants(new);
    daemon.kill().await;
    for pid in left {
        let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
    }
}
