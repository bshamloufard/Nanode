//! The real `nanoded` driving the real Pi (pinned in `harness/`) against an
//! in-test control plane, model server and git server. Skipped, with a
//! message, when `harness/node_modules` is absent.

mod common;

use std::time::Duration;

use common::{Cp, NextWelcome, ROOT_AGENT, Reply, Setup, environ, rebuild, unique, wait_pi};
use nanode_proto::daemon::{DaemonCall, HarnessStatus};
use nanode_proto::{ApprovalDecision, MessageMode};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};

macro_rules! pi_or_skip {
    ($name:expr) => {
        match common::pi($name) {
            Some(pi) => pi,
            None => return,
        }
    };
}

fn item(e: &nanode_proto::daemon::DaemonEvent) -> &Value {
    &e.data["item"]
}

/// The turn's events, by type, in order, each `n` once.
fn types_of_turn(cp: &Cp, turn: &str) -> Vec<String> {
    unique(cp.events())
        .into_iter()
        .filter(|e| e.turn_id.map(|t| t.to_string()).as_deref() == Some(turn))
        .map(|e| e.event_type)
        .collect()
}

async fn completed(cp: &Cp, turn: uuid::Uuid) -> nanode_proto::daemon::DaemonEvent {
    cp.wait_event("turn.completed", |e| e.turn_id == Some(turn)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_streams_a_text_item_and_completes_with_harness_usage() {
    let pi = pi_or_skip!("a_prompt_streams_a_text_item_and_completes_with_harness_usage");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    let hello = &s.cp.hellos()[0];
    assert_eq!(hello.harness.name, "pi");
    assert_eq!(hello.harness.version, "1.7.0");

    // Pi is idle: a prompt with a streaming behaviour starts a run.
    s.cp.input(1, MessageMode::Queue, "say hello");
    let started = s.cp.wait_event("turn.started", |_| true).await;
    assert_eq!(started.data["input_seqs"], json!([1]));
    assert_eq!(started.data["trigger"], "user");
    let turn = started.turn_id.expect("turn id");
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    let usage = &done.data["harness_usage"];
    assert_eq!(usage["model_calls"], 1);
    assert_eq!(usage["input_tokens"], 100);
    assert_eq!(usage["output_tokens"], 7);

    let events = unique(s.cp.events());
    let message = events
        .iter()
        .find(|e| e.event_type == "item.completed" && item(e)["kind"] == "agent_message")
        .expect("a message item");
    assert_eq!(item(message)["text"], "Hello there.");
    let id = item(message)["id"].as_str().expect("id").to_owned();
    assert_eq!(rebuild(&s.cp.deltas(), &id), "Hello there.", "the deltas add up");
    let started_item = events
        .iter()
        .position(|e| e.event_type == "item.started" && item(e)["id"] == id.as_str())
        .expect("item.started");
    let completed_item = events
        .iter()
        .position(|e| e.event_type == "item.completed" && item(e)["id"] == id.as_str())
        .expect("item.completed");
    assert!(started_item < completed_item);

    // The model call went through the forwarder: the proxy token, the
    // turn, and never the dummy key.
    let request = &s.cp.model_requests()[0];
    assert_eq!(request.header("authorization"), Some("Bearer tok-proxy-1"));
    assert_eq!(request.header("x-api-key"), None);
    assert_eq!(request.header("x-nanode-turn"), Some(turn.to_string().as_str()));
    assert_eq!(request.body["model"], common::MODEL);

    // The mark moved and `status` says so.
    s.cp.wait_status(|st| st.last_input_seq == 1 && st.turn_id.is_none())
        .await;
    assert_eq!(s.cp.unparsed(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bash_call_becomes_a_tool_item_with_suffix_deltas_and_an_exit_code() {
    let pi = pi_or_skip!("a_bash_call_becomes_a_tool_item_with_suffix_deltas_and_an_exit_code");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(
        1,
        MessageMode::Queue,
        "BASH:for i in 1 2 3; do echo line$i; sleep 0.4; done",
    );
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    assert_eq!(done.data["harness_usage"]["model_calls"], 2);

    let events = unique(s.cp.events());
    let tool = events
        .iter()
        .find(|e| e.event_type == "item.completed" && item(e)["kind"] == "tool_call")
        .expect("a tool item");
    let t = item(tool);
    assert_eq!(t["tool"], "bash");
    assert_eq!(t["channel"], "shell");
    assert_eq!(t["status"], "ok");
    assert_eq!(t["exit_code"], 0);
    assert_eq!(t["output"]["text"], "line1\nline2\nline3\n");
    assert_eq!(t["output"]["truncated"], false);
    assert!(
        t["input"]["command"]
            .as_str()
            .expect("command")
            .starts_with("for i")
    );
    let id = t["id"].as_str().expect("id");
    let deltas: Vec<_> = s.cp.deltas().into_iter().filter(|d| d.item_id == id).collect();
    assert!(
        deltas.len() >= 2,
        "partial output streams as several deltas: {deltas:?}"
    );
    assert!(
        deltas
            .iter()
            .all(|d| d.kind == nanode_proto::DeltaKind::ToolOutput)
    );
    assert_eq!(rebuild(&deltas, id), "line1\nline2\nline3\n");
    assert!(types_of_turn(&s.cp, &turn.to_string()).ends_with(&["turn.completed".to_owned()]));
}

#[tokio::test(flavor = "multi_thread")]
async fn queue_and_steer_join_the_running_turn_and_an_input_after_idle_starts_a_new_one() {
    let pi = pi_or_skip!("queue_and_steer_join_the_running_turn_and_an_input_after_idle_starts_a_new_one");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "BASH:sleep 2; echo slept");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    s.cp.wait_event("item.started", |e| item(e)["kind"] == "tool_call")
        .await;
    s.cp.input(2, MessageMode::Queue, "queued words");
    s.cp.input(3, MessageMode::Steer, "steered words");

    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    for seq in [2, 3] {
        let consumed =
            s.cp.wait_event("input.consumed", |e| e.data["input_seq"] == seq)
                .await;
        assert_eq!(consumed.turn_id, Some(turn), "input {seq} joins the running turn");
    }
    let turns = unique(s.cp.events())
        .into_iter()
        .filter(|e| e.event_type == "turn.started")
        .count();
    assert_eq!(turns, 1, "one turn for all three inputs");
    let texts: Vec<String> =
        s.cp.model_requests()
            .iter()
            .map(|r| common::last_user_text(&r.body))
            .collect();
    assert!(texts.iter().any(|t| t.contains("steered words")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("queued words")), "{texts:?}");

    // Idle again: the next input starts a new turn.
    s.cp.input(4, MessageMode::Queue, "again");
    let second = s.cp.wait_nth("turn.started", 1).await;
    assert_eq!(second.data["input_seqs"], json!([4]));
    assert_ne!(second.turn_id, Some(turn));
    completed(&s.cp, second.turn_id.expect("turn")).await;
    s.cp.wait_status(|st| st.last_input_seq == 4).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_starting_with_a_slash_reaches_the_model_and_is_not_a_command() {
    let pi = pi_or_skip!("a_text_starting_with_a_slash_reaches_the_model_and_is_not_a_command");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    // `/model` is one of Pi's own commands.
    s.cp.input(1, MessageMode::Queue, "/model something");
    let started = s.cp.wait_event("turn.started", |_| true).await;
    assert_eq!(started.data["input_seqs"], json!([1]));
    completed(&s.cp, started.turn_id.expect("turn")).await;
    let text = common::last_user_text(&s.cp.model_requests()[0].body);
    assert_eq!(text.trim_start(), "/model something");
}

#[tokio::test(flavor = "multi_thread")]
async fn abort_cancels_queued_inputs_ends_the_turn_aborted_and_cancels_late_inputs() {
    let pi = pi_or_skip!("abort_cancels_queued_inputs_ends_the_turn_aborted_and_cancels_late_inputs");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "BASH:sleep 30");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    s.cp.wait_event("item.started", |e| item(e)["kind"] == "tool_call")
        .await;
    s.cp.input(2, MessageMode::Queue, "queued then aborted");
    // Let Pi take it into its queue.
    tokio::time::sleep(Duration::from_millis(500)).await;
    s.cp.abort(3);

    let cancelled =
        s.cp.wait_event("input.cancelled", |e| e.data["input_seqs"] == json!([2]))
            .await;
    assert_eq!(cancelled.data["reason"], "user");
    assert_eq!(cancelled.turn_id, None);
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "aborted");
    assert_eq!(done.data["aborted_by"], "user");
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["kind"] == "tool_call")
            .await;
    assert_eq!(item(&tool)["status"], "error");

    // An input at or below `through_input_seq` that arrives late is cancelled.
    s.cp.input(3, MessageMode::Queue, "late");
    let late =
        s.cp.wait_event("input.cancelled", |e| e.data["input_seqs"] == json!([3]))
            .await;
    assert_eq!(late.data["reason"], "user");
    // One above it starts a new turn.
    s.cp.input(4, MessageMode::Queue, "after the abort");
    let next = s.cp.wait_nth("turn.started", 1).await;
    assert_eq!(next.data["input_seqs"], json!([4]));
    completed(&s.cp, next.turn_id.expect("turn")).await;
    s.cp.wait_status(|st| st.last_input_seq == 4).await;
}

/// An input that arrives while an abort is on its way is prompted only
/// after Pi answers the abort, and Pi answers it only once the aborted run
/// has settled (Pi 1.7.0: the RPC `abort` awaits `session.abort()`, which
/// waits for idle; `agent_settled` comes before the response). So it starts
/// a turn of its own and is neither swallowed by nor aborted with the old
/// run.
#[tokio::test(flavor = "multi_thread")]
async fn an_input_sent_with_an_abort_runs_in_a_turn_of_its_own() {
    let pi = pi_or_skip!("an_input_sent_with_an_abort_runs_in_a_turn_of_its_own");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "BASH:sleep 30");
    let first =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    s.cp.wait_event("item.started", |e| item(e)["tool"] == "bash")
        .await;
    s.cp.abort(1);
    s.cp.input(2, MessageMode::Queue, "say hello");
    let done = completed(&s.cp, first).await;
    assert_eq!(done.data["status"], "aborted");
    let next =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([2]))
            .await;
    let done = completed(&s.cp, next.turn_id.expect("turn")).await;
    assert_eq!(done.data["status"], "completed");
    let message =
        s.cp.wait_event("item.completed", |e| {
            e.turn_id == next.turn_id && item(e)["kind"] == "agent_message"
        })
        .await;
    assert_eq!(item(&message)["text"], "Hello there.");
    assert!(
        s.cp.events()
            .iter()
            .all(|e| !(e.event_type == "input.cancelled" && e.data["input_seqs"] == json!([2]))),
        "input 2 was cancelled"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_is_asked_for_and_its_decision_reaches_the_tool() {
    let pi = pi_or_skip!("an_approval_is_asked_for_and_its_decision_reaches_the_tool");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "APPROVE:Deploy the thing");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let req = s.cp.wait_request("approval.request", 0).await;
    let DaemonCall::ApprovalRequest(params) = &req.call else {
        panic!("not an approval request")
    };
    assert_eq!(params.kind, nanode_proto::ApprovalKind::Other);
    assert_eq!(params.summary, "Deploy the thing");
    assert_eq!(params.details.get("why"), Some(&json!("a test")));
    let tool =
        s.cp.wait_event("item.started", |e| item(e)["tool"] == "request_approval")
            .await;
    assert_eq!(params.item_id.as_deref(), item(&tool)["id"].as_str());
    s.cp.wait_status(|st| st.turn_id == Some(turn)).await;

    s.cp.resolve(s.cp.approval_id(&req), ApprovalDecision::Approved);
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["tool"] == "request_approval")
            .await;
    assert_eq!(item(&tool)["output"]["text"], "Approved.");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_approval_does_not_keep_an_aborted_run_alive() {
    let pi = pi_or_skip!("an_open_approval_does_not_keep_an_aborted_run_alive");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "APPROVE:Spend money");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let req = s.cp.wait_request("approval.request", 0).await;
    s.cp.abort(1);
    // Pi does not cancel its own dialog on abort: the daemon answers it,
    // withdraws the approval, and the run ends.
    let cancel = s.cp.wait_request("approval.cancel", 0).await;
    let DaemonCall::ApprovalCancel(c) = &cancel.call else {
        panic!("not a cancel")
    };
    assert_eq!(c.approval_id, s.cp.approval_id(&req));
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "aborted");
    assert_eq!(done.data["aborted_by"], "user");
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_reconnect_unacknowledged_events_come_again_with_the_same_n() {
    let pi = pi_or_skip!("after_a_reconnect_unacknowledged_events_come_again_with_the_same_n");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.set_auto_ack(false);
    s.cp.input(1, MessageMode::Queue, "say hello");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    completed(&s.cp, turn).await;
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
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    s.cp.wait("a few deltas", |cp| (cp.deltas().len() >= 3).then_some(()))
        .await;
    s.cp.close(1001);
    let repair =
        s.cp.wait("a repair delta", |cp| {
            cp.deltas_on(2).into_iter().find(|d| d.offset == 0)
        })
        .await;
    assert!(repair.text.starts_with("part0 part1 "), "{repair:?}");
    let done = completed(&s.cp, turn).await;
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
    let next =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([4]))
            .await;
    completed(&s.cp, next.turn_id.expect("turn")).await;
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
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    s.cp.wait_event("item.started", |e| item(e)["kind"] == "tool_call")
        .await;
    // Held by Pi, not consumed: handed over again after the restart.
    s.cp.input(2, MessageMode::Queue, "held across the crash");
    tokio::time::sleep(Duration::from_millis(500)).await;
    kill(Pid::from_raw(first), Signal::SIGKILL).expect("kill Pi");

    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "failed");
    assert_eq!(done.data["error"]["code"], "harness_crashed");
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["kind"] == "tool_call")
            .await;
    assert_eq!(item(&tool)["status"], "error");
    s.cp.wait_event("notice", |e| e.data["code"] == "harness_restarted")
        .await;
    let second = wait_pi(s.daemon.pid, &[first]).await;
    let resumed =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([2]))
            .await;
    completed(&s.cp, resumed.turn_id.expect("turn")).await;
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

/// Daemon-protocol.md, Model changes: `config` takes effect at the next
/// run. Pi is told with its own `set_model` between runs: the same process
/// and session go on, and the session records the change.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_model_runs_from_the_next_turn_on_the_same_session() {
    let pi = pi_or_skip!("a_new_model_runs_from_the_next_turn_on_the_same_session");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    let first_pi = wait_pi(s.daemon.pid, &[]).await;
    // Pi's files declare every model the thread may move to.
    let models: Value = serde_json::from_str(
        &std::fs::read_to_string(s.sb.home.join("pi-agent/models.json")).expect("models.json"),
    )
    .expect("json");
    let ids: Vec<&str> = models["providers"]["nanode"]["models"]
        .as_array()
        .expect("models")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(ids, [common::MODEL, common::OTHER_MODEL]);

    s.cp.input(1, MessageMode::Queue, "BASH:sleep 2; echo on the first model");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    s.cp.wait_event("item.started", |e| item(e)["kind"] == "tool_call")
        .await;

    // Told during the run: the run keeps its model to the end.
    s.cp.config(common::OTHER_MODEL);
    completed(&s.cp, turn).await;
    assert!(
        s.cp.model_requests()
            .iter()
            .all(|r| r.body["model"] == common::MODEL),
        "the open run changed model"
    );

    // The next input runs on the new model, in the same session.
    s.cp.input(2, MessageMode::Queue, "now on the other model");
    let second = s.cp.wait_nth("turn.started", 1).await;
    let done = completed(&s.cp, second.turn_id.expect("turn")).await;
    assert_eq!(done.data["status"], "completed");
    let last = s.cp.model_requests().last().cloned().expect("a model call");
    assert_eq!(last.body["model"], common::OTHER_MODEL);
    let history = last.body["messages"].to_string();
    assert!(history.contains("on the first model"), "{history}");

    // The same Pi, told by `set_model`: no restart, and its session
    // records the change.
    assert!(common::pi_pids(s.daemon.pid).contains(&first_pi));
    assert!(
        !unique(s.cp.events())
            .iter()
            .any(|e| e.event_type == "notice" && e.data["code"] == "harness_restarted"),
        "a model change is not a crash"
    );
    assert!(
        session_text(&s.sb.home).contains("\"model_change\""),
        "the session has no model_change entry"
    );
}

/// A model Pi does not have is refused: the thread is told, and the next
/// run goes on with the model Pi had.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_pi_refuses_leaves_the_one_it_had() {
    let pi = pi_or_skip!("a_model_pi_refuses_leaves_the_one_it_had");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    wait_pi(s.daemon.pid, &[]).await;
    s.cp.config("nanode-undeclared-model");
    s.cp.input(1, MessageMode::Queue, "hello");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    s.cp.wait_event("notice", |e| e.data["code"] == "model_unchanged")
        .await;
    assert!(
        s.cp.model_requests()
            .iter()
            .all(|r| r.body["model"] == common::MODEL)
    );
}

/// Everything Pi's session files hold, as text.
fn session_text(home: &std::path::Path) -> String {
    let mut text = String::new();
    let mut dirs = vec![home.join("pi-sessions")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                text.push_str(&std::fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn the_repository_is_cloned_through_the_git_proxy_with_the_credential_helper() {
    let pi = pi_or_skip!("the_repository_is_cloned_through_the_git_proxy_with_the_credential_helper");
    let s = Setup::start(pi, true, &[ROOT_AGENT]).await;
    let readme = s.sb.workspace.join("r/README.md");
    assert_eq!(
        std::fs::read_to_string(&readme).expect("cloned"),
        "hello from the test repository\n"
    );
    // The first request has no credentials; git asks the helper, which asks
    // the daemon.
    let auth = s.cp.git_auth();
    assert_eq!(auth.first(), Some(&None));
    assert!(auth.iter().flatten().count() >= 1);
    // The remote keeps its GitHub URL; the rewrite happens in the config.
    let remote = std::process::Command::new("git")
        .args(["config", "--get", "remote.origin.url"])
        .current_dir(s.sb.workspace.join("r"))
        .output()
        .expect("git");
    assert_eq!(
        String::from_utf8_lossy(&remote.stdout).trim(),
        "https://github.com/o/r.git"
    );
    // No token was written into the workspace.
    let grep = std::process::Command::new("grep")
        .args(["-r", "-l", "tok-", "."])
        .current_dir(&s.sb.workspace)
        .output()
        .expect("grep");
    assert!(
        grep.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&grep.stdout)
    );

    // The helper answers for the git proxy's host and for nothing else.
    let helper = |input: &str| {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_nanoded"))
            .args(["git-credential", "--socket"])
            .arg(s.sb.socket())
            .arg("get")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("helper");
        std::io::Write::write_all(child.stdin.as_mut().expect("stdin"), input.as_bytes()).expect("write");
        let out = child.wait_with_output().expect("helper output");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let ours = helper(&format!("protocol=http\nhost={}\n\n", s.cp.addr));
    assert!(ours.contains("username=x-nanode\n"), "{ours}");
    assert!(
        ours.contains(&format!("password={}\n", s.cp.git_token())),
        "{ours}"
    );
    assert_eq!(helper("protocol=https\nhost=github.com\n\n"), "");
    assert_eq!(helper("protocol=https\nhost=example.com\n\n"), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn open_pull_request_reaches_the_control_plane_and_returns_its_url() {
    let pi = pi_or_skip!("open_pull_request_reaches_the_control_plane_and_returns_its_url");
    let s = Setup::start(pi, true, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "PR:Fix the thing");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let req = s.cp.wait_request("pr.open", 0).await;
    let DaemonCall::PrOpen(pr) = &req.call else {
        panic!("not pr.open")
    };
    assert_eq!(pr.repo, "o/r");
    assert_eq!(pr.head, "main", "the current branch");
    assert_eq!(pr.base, "main", "the thread's base branch");
    assert_eq!(pr.title, "Fix the thing");
    completed(&s.cp, turn).await;
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["tool"] == "open_pull_request")
            .await;
    assert_eq!(item(&tool)["status"], "ok");
    assert_eq!(item(&tool)["channel"], "nanode");
    assert!(
        item(&tool)["output"]["text"]
            .as_str()
            .expect("output")
            .contains("https://github.com/o/r/pull/7")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_extension_declares_the_screen_tools_and_forwards_them() {
    let pi = pi_or_skip!("the_extension_declares_the_screen_tools_and_forwards_them");
    let s = Setup::start(pi, true, &[ROOT_AGENT]).await;
    s.cp.push_replies([Reply::Tool {
        name: "browser_snapshot".into(),
        input: json!({}),
    }]);
    s.cp.input(1, MessageMode::Queue, "look at the page");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    completed(&s.cp, turn).await;
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["tool"] == "browser_snapshot")
            .await;
    assert_eq!(item(&tool)["channel"], "browser");
    // No browser is open: the daemon's refusal reaches the agent.
    assert_eq!(item(&tool)["status"], "error");
    let output = item(&tool)["output"]["text"].as_str().expect("output");
    assert!(output.contains("browser_unavailable"), "{output}");
    // Every screen tool is offered to the model.
    let tools: Vec<String> = s.cp.model_requests()[0].body["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();
    for name in [
        "browser_open",
        "browser_snapshot",
        "browser_click",
        "browser_type",
        "browser_press",
        "browser_eval",
        "browser_screenshot",
        "browser_close",
        "screen_screenshot",
        "screen_click",
        "screen_move",
        "screen_drag",
        "screen_type",
        "screen_key",
        "screen_scroll",
        "record_screen",
    ] {
        assert!(
            tools.iter().any(|t| t == name),
            "{name} is not offered: {tools:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_to_the_default_branch_is_blocked_until_approved() {
    let pi = pi_or_skip!("a_push_to_the_default_branch_is_blocked_until_approved");
    let s = Setup::start(pi, true, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "BASH:git push origin main");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    completed(&s.cp, turn).await;
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["tool"] == "bash")
            .await;
    assert_eq!(item(&tool)["status"], "error");
    let output = item(&tool)["output"]["text"].as_str().expect("output");
    assert!(output.contains("approval_required"), "{output}");
    assert!(output.contains("request_approval"), "{output}");
    // A push of another branch is not touched by the hook.
    s.cp.input(2, MessageMode::Queue, "BASH:git push origin HEAD:refs/heads/work");
    let next = s.cp.wait_nth("turn.started", 1).await.turn_id.expect("turn");
    completed(&s.cp, next).await;
    let tool =
        s.cp.wait("the second bash item", |cp| {
            unique(cp.events())
                .into_iter()
                .filter(|e| e.event_type == "item.completed" && item(e)["tool"] == "bash")
                .nth(1)
        })
        .await;
    let output = item(&tool)["output"]["text"].as_str().unwrap_or("").to_owned();
    assert!(!output.contains("approval_required"), "{output}");
}

/// The output of the `nth` (from 0) completed bash item.
async fn bash_output(cp: &Cp, nth: usize) -> String {
    let tool = cp
        .wait(&format!("bash item #{nth}"), |cp| {
            unique(cp.events())
                .into_iter()
                .filter(|e| e.event_type == "item.completed" && item(e)["tool"] == "bash")
                .nth(nth)
        })
        .await;
    item(&tool)["output"]["text"].as_str().unwrap_or("").to_owned()
}

/// Runs `text` as the next input and waits for its turn to complete.
async fn run_input(cp: &Cp, seq: i64, text: &str) {
    cp.input(seq, MessageMode::Queue, text);
    let started = cp
        .wait_event("turn.started", |e| e.data["input_seqs"] == json!([seq]))
        .await;
    completed(cp, started.turn_id.expect("turn")).await;
}

/// Input `seq` asks for a push approval with `details`; the user approves
/// it (the `nth` approval request) and the turn completes.
async fn approve_push(cp: &Cp, seq: i64, details: &Value, nth: usize) {
    cp.input(seq, MessageMode::Queue, &format!("PUSH:{details}"));
    let started = cp
        .wait_event("turn.started", |e| e.data["input_seqs"] == json!([seq]))
        .await;
    let req = cp.wait_request("approval.request", nth).await;
    cp.resolve(cp.approval_id(&req), ApprovalDecision::Approved);
    completed(cp, started.turn_id.expect("turn")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_approval_names_the_old_commit_and_lets_one_push_through_and_tags_are_refused() {
    let pi =
        pi_or_skip!("a_push_approval_names_the_old_commit_and_lets_one_push_through_and_tags_are_refused");
    let s = Setup::start(pi, true, &[ROOT_AGENT]).await;
    let clone = s.sb.workspace.join("r");
    let head = std::process::Command::new("git")
        .args(["-C", &clone.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .expect("git");
    let head = String::from_utf8_lossy(&head.stdout).trim().to_owned();
    assert_eq!(head.len(), 40);
    // The remote's main is where the clone is: old_sha and new_sha agree.
    let details = json!({"repo": "o/r", "ref": "refs/heads/main", "old_sha": head, "new_sha": head});

    run_input(&s.cp, 1, "BASH:git push origin main").await;
    let blocked = bash_output(&s.cp, 0).await;
    assert!(blocked.contains("approval_required"), "{blocked}");
    assert!(blocked.contains(&format!("\"old_sha\":\"{head}\"")), "{blocked}");
    assert!(
        blocked.contains("git ls-remote origin refs/heads/main"),
        "{blocked}"
    );
    assert!(blocked.contains("exactly one push"), "{blocked}");

    // An approval for another old commit does not do.
    let wrong = json!({"repo": "o/r", "ref": "refs/heads/main", "old_sha": "1".repeat(40), "new_sha": head});
    approve_push(&s.cp, 2, &wrong, 0).await;
    run_input(&s.cp, 3, "BASH:git push origin main").await;
    let output = bash_output(&s.cp, 1).await;
    assert!(output.contains("approval_required"), "{output}");

    // The right one lets one push through, and only one.
    approve_push(&s.cp, 4, &details, 1).await;
    run_input(&s.cp, 5, "BASH:git push origin main").await;
    let output = bash_output(&s.cp, 2).await;
    assert!(!output.contains("approval_required"), "{output}");
    run_input(&s.cp, 6, "BASH:git push origin main").await;
    let output = bash_output(&s.cp, 3).await;
    assert!(output.contains("approval_required"), "used once: {output}");

    // Tags are not pushed at all. (The hook reads the repository before
    // the command runs, so the tag is made first.)
    run_input(&s.cp, 7, "BASH:git tag v1").await;
    for (seq, command) in [
        (8, "git push origin v1"),
        (9, "git push --tags origin"),
        (10, "git push origin HEAD:refs/tags/v2"),
    ] {
        run_input(&s.cp, seq, &format!("BASH:{command}")).await;
        let output = bash_output(&s.cp, seq as usize - 3).await;
        assert!(output.contains("ref_not_allowed"), "{command}: {output}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_token_reaches_the_daemons_or_pis_environment_and_pi_holds_only_the_dummy_key() {
    let pi = pi_or_skip!("no_token_reaches_the_daemons_or_pis_environment_and_pi_holds_only_the_dummy_key");
    let s = Setup::start(pi, true, &[ROOT_AGENT]).await;
    let pi_pid = wait_pi(s.daemon.pid, &[]).await;
    for (who, pid) in [("daemon", s.daemon.pid), ("Pi", pi_pid)] {
        let env = environ(pid);
        assert!(env.iter().all(|v| !v.contains("tok-")), "{who}: {env:?}");
        assert!(env.iter().all(|v| !v.starts_with("NANODE_")), "{who}: {env:?}");
        let cmdline =
            String::from_utf8_lossy(&std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default())
                .into_owned();
        assert!(!cmdline.contains("tok-"), "{who}: {cmdline}");
    }
    let env = environ(pi_pid);
    let keys: Vec<&String> = env
        .iter()
        .filter(|v| {
            let name = v.split('=').next().unwrap_or("").to_ascii_uppercase();
            name.contains("KEY") || name.contains("TOKEN") || name.contains("SECRET")
        })
        .collect();
    assert_eq!(keys, Vec::<&String>::new());
    // Pi's configuration names the dummy key and the forwarder only.
    let models = std::fs::read_to_string(s.sb.home.join("pi-agent/models.json")).expect("models.json");
    let models: Value = serde_json::from_str(&models).expect("json");
    let provider = &models["providers"]["nanode"];
    assert_eq!(provider["apiKey"], "nanode-dummy-key");
    assert!(
        provider["baseUrl"]
            .as_str()
            .expect("url")
            .starts_with("http://127.0.0.1:")
    );
    for dir in [s.sb.home.join("pi-agent"), s.sb.workspace.clone()] {
        let grep = std::process::Command::new("grep")
            .args(["-r", "-l", "tok-"])
            .arg(&dir)
            .output()
            .expect("grep");
        assert!(
            grep.stdout.is_empty(),
            "{}",
            String::from_utf8_lossy(&grep.stdout)
        );
    }
    // And a run's events hold no token either.
    s.cp.input(
        1,
        MessageMode::Queue,
        "BASH:cat ~/.gitconfig $GIT_CONFIG_GLOBAL; echo tok-proxy-1",
    );
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    completed(&s.cp, turn).await;
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["tool"] == "bash")
            .await;
    let output = item(&tool)["output"]["text"].as_str().expect("output");
    assert!(output.contains("[redacted:proxy_token]"), "{output}");
    let all = serde_json::to_string(&s.cp.events()).expect("json")
        + &serde_json::to_string(&s.cp.deltas()).expect("json");
    assert!(!all.contains("tok-proxy-1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_input_mark_survives_sigkill_of_the_daemon() {
    let pi = pi_or_skip!("the_input_mark_survives_sigkill_of_the_daemon");
    let mut s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "say hello");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    completed(&s.cp, turn).await;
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
    s.cp.wait_status(|st| st.harness == HarnessStatus::Running).await;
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
    s.cp.wait("Pi running under the restarted daemon", |cp| {
        cp.statuses_on(conn)
            .into_iter()
            .find(|st| st.harness == HarnessStatus::Running)
    })
    .await;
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
    let turn =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([1]))
            .await
            .turn_id
            .expect("turn");
    completed(&s.cp, turn).await;
    wait_saved_mark(&s.cp, &s.sb, 1).await;
    s.daemon.kill().await;

    // 2 starts a turn and 3, queued behind it, is cancelled by an abort.
    restart(&mut s, &[ROOT_AGENT]).await;
    s.cp.input(2, MessageMode::Queue, "BASH:sleep 30");
    let turn =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([2]))
            .await
            .turn_id
            .expect("turn");
    s.cp.input(3, MessageMode::Queue, "say later");
    tokio::time::sleep(Duration::from_millis(300)).await;
    s.cp.abort(3);
    completed(&s.cp, turn).await;
    wait_saved_mark(&s.cp, &s.sb, 3).await;
    s.daemon.kill().await;

    // 4 starts a turn and 5, queued behind it, is consumed into it.
    restart(&mut s, &[ROOT_AGENT]).await;
    s.cp.input(4, MessageMode::Queue, "BASH:sleep 1");
    let turn =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([4]))
            .await
            .turn_id
            .expect("turn");
    s.cp.input(5, MessageMode::Queue, "say hi");
    s.cp.wait_event("input.consumed", |e| e.data["input_seq"] == 5)
        .await;
    completed(&s.cp, turn).await;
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
    s.cp.push_replies((0..40).map(|i| Reply::Tool {
        name: "bash".into(),
        input: json!({ "command": format!("echo {i}") }),
    }));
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
    let next =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([2]))
            .await;
    let done = completed(&s.cp, next.turn_id.expect("turn")).await;
    assert_eq!(done.data["status"], "completed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_away_from_the_control_plane_aborts_its_run() {
    let pi = pi_or_skip!("a_daemon_away_from_the_control_plane_aborts_its_run");
    let s = Setup::start(pi, false, &[ROOT_AGENT, ("NANODE_TEST_OFFLINE_ABORT_MS", "1500")]).await;
    s.cp.input(1, MessageMode::Queue, "BASH:sleep 30");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    s.cp.wait_event("item.started", |e| item(e)["tool"] == "bash")
        .await;
    s.cp.set_refuse(true);
    s.cp.close(1001);
    tokio::time::sleep(Duration::from_secs(3)).await;
    s.cp.set_refuse(false);
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "aborted");
    assert_eq!(done.data["aborted_by"], "offline");
    let took = done.data["duration_ms"].as_u64().expect("duration");
    assert!(took < 10_000, "aborted only after {took} ms");
}

/// `/proc/<pid>/stat` from field 3 (the state) on; `None` for a process
/// that is gone or a zombie.
fn live_stat(pid: i32) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<String> = stat[stat.rfind(')')? + 1..]
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    (fields.first().map(String::as_str) != Some("Z")).then_some(fields)
}

/// The live processes below `root`.
fn live_descendants(root: i32) -> Vec<i32> {
    let all: Vec<(i32, i32)> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter_map(|pid| Some((pid, live_stat(pid)?.get(1)?.parse().ok()?)))
        .collect();
    let mut out = Vec::new();
    let mut todo = vec![root];
    while let Some(parent) = todo.pop() {
        for &(pid, ppid) in &all {
            if ppid == parent && !out.contains(&pid) {
                out.push(pid);
                todo.push(pid);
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
    assert!(live_stat(old).is_some(), "the harness went with the daemon");
    assert!(tools.iter().all(|pid| live_stat(*pid).is_some()));

    daemon = sb.spawn(&[ROOT_AGENT]);
    let new = wait_pi(daemon.pid, &[old]).await;
    cp.wait("the old harness and its child gone", |_| {
        std::iter::once(&old)
            .chain(&tools)
            .all(|pid| live_stat(*pid).is_none())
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

#[tokio::test(flavor = "multi_thread")]
async fn pi_and_its_tools_run_as_the_agent_user() {
    let pi = pi_or_skip!("pi_and_its_tools_run_as_the_agent_user");
    if !nix::unistd::Uid::effective().is_root() {
        eprintln!("SKIPPED pi_and_its_tools_run_as_the_agent_user: the test process is not root");
        return;
    }
    let Ok(Some(nobody)) = nix::unistd::User::from_name("nobody") else {
        eprintln!("SKIPPED pi_and_its_tools_run_as_the_agent_user: there is no user nobody");
        return;
    };
    let s = Setup::start(pi, true, &[("NANODE_AGENT_USER", "nobody")]).await;
    let pi_pid = wait_pi(s.daemon.pid, &[]).await;
    let status = std::fs::read_to_string(format!("/proc/{pi_pid}/status")).expect("status");
    let uid_line = status.lines().find(|l| l.starts_with("Uid:")).expect("Uid");
    assert!(
        uid_line
            .split_whitespace()
            .skip(1)
            .all(|u| u == nobody.uid.to_string()),
        "{uid_line}"
    );
    let groups = status.lines().find(|l| l.starts_with("Groups:")).expect("Groups");
    assert!(!groups.split_whitespace().skip(1).any(|g| g == "0"), "{groups}");
    // The clone belongs to the agent user.
    let owner = std::os::unix::fs::MetadataExt::uid(
        &std::fs::metadata(s.sb.workspace.join("r/README.md")).expect("clone"),
    );
    assert_eq!(owner, nobody.uid.as_raw());

    let token_file = s.sb.home.join("run/session_token");
    let socket = s.sb.socket();
    s.cp.input(
        1,
        MessageMode::Queue,
        &format!(
            "BASH:id -u; cat {} || echo CANNOT-READ; test -w {} && echo SOCKET-OK",
            token_file.display(),
            socket.display()
        ),
    );
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    completed(&s.cp, turn).await;
    let tool =
        s.cp.wait_event("item.completed", |e| item(e)["tool"] == "bash")
            .await;
    let output = item(&tool)["output"]["text"].as_str().expect("output");
    assert!(output.starts_with(&format!("{}\n", nobody.uid)), "{output}");
    assert!(output.contains("CANNOT-READ"), "{output}");
    assert!(output.contains("SOCKET-OK"), "{output}");
    assert!(!output.contains("tok-session"), "{output}");

    // The extension reaches the socket as the agent user.
    s.cp.input(2, MessageMode::Queue, "PR:From nobody");
    s.cp.wait_request("pr.open", 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn links_the_agent_plants_where_the_daemon_writes_reach_nothing_of_roots() {
    let name = "links_the_agent_plants_where_the_daemon_writes_reach_nothing_of_roots";
    let pi = pi_or_skip!(name);
    if !nix::unistd::Uid::effective().is_root() {
        eprintln!("SKIPPED {name}: the test process is not root");
        return;
    }
    let Ok(Some(nobody)) = nix::unistd::User::from_name("nobody") else {
        eprintln!("SKIPPED {name}: there is no user nobody");
        return;
    };
    let agent = [("NANODE_AGENT_USER", "nobody")];
    let mut s = Setup::start(pi, false, &agent).await;
    s.cp.wait_status(|st| st.harness == HarnessStatus::Running).await;
    s.daemon.kill().await;

    // What the agent user could do between two starts of the daemon: put
    // links to root's files where the daemon writes.
    let victims = s.sb.tmp.path().join("root-only");
    std::fs::create_dir(&victims).expect("dir");
    let agent_dir = s.sb.home.join("pi-agent");
    let plants = [
        agent_dir.join("nanode.json"),
        agent_dir.join("models.json"),
        agent_dir.join("skills/nanode/SKILL.md"),
        s.sb.home.join("pi-sessions/planted"),
    ];
    let mut targets = Vec::new();
    for (i, plant) in plants.iter().enumerate() {
        let victim = victims.join(format!("victim-{i}"));
        std::fs::write(&victim, "untouched\n").expect("victim");
        let _ = std::fs::remove_file(plant);
        std::os::unix::fs::symlink(&victim, plant).expect("symlink");
        std::os::unix::fs::lchown(plant, Some(nobody.uid.as_raw()), Some(nobody.gid.as_raw()))
            .expect("lchown");
        targets.push(victim);
    }
    // The agent's directory itself swapped for a link to a directory of
    // root's.
    let sessions = s.sb.home.join("pi-sessions");
    let moved = s.sb.home.join("pi-sessions-moved");
    std::fs::rename(&sessions, &moved).expect("rename");
    let root_dir = victims.join("root-dir");
    std::fs::create_dir(&root_dir).expect("dir");
    std::os::unix::fs::symlink(&root_dir, &sessions).expect("symlink");

    let before = s.cp.connections();
    s.daemon = s.sb.spawn(&agent);
    // Pi runs again only once the set-up is done.
    s.cp.wait("Pi running under the restarted daemon", |cp| {
        cp.statuses_on(before + 1)
            .into_iter()
            .find(|st| st.harness == HarnessStatus::Running)
    })
    .await;

    for victim in targets.iter().chain(std::iter::once(&root_dir)) {
        let meta = std::fs::metadata(victim).expect("victim");
        assert_eq!(
            std::os::unix::fs::MetadataExt::uid(&meta),
            0,
            "{} was given away",
            victim.display()
        );
        if meta.is_file() {
            assert_eq!(
                std::fs::read_to_string(victim).expect("read"),
                "untouched\n",
                "{} was written",
                victim.display()
            );
        }
    }
    assert_eq!(
        std::fs::read_dir(&root_dir).expect("dir").count(),
        0,
        "something was written into root's directory"
    );
    // The daemon's files are in place again, as the agent's.
    let config = std::fs::symlink_metadata(agent_dir.join("nanode.json")).expect("nanode.json");
    assert!(config.file_type().is_file());
    assert_eq!(std::os::unix::fs::MetadataExt::uid(&config), nobody.uid.as_raw());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_model_call_fails_the_turn_with_the_code_of_its_status() {
    let pi = pi_or_skip!("a_failed_model_call_fails_the_turn_with_the_code_of_its_status");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    let body = json!({"type": "error", "error": {"type": "budget_exceeded", "message": "the thread's budget is spent"}});
    s.cp.push_replies((0..4).map(|_| Reply::Error(402, body.to_string())));
    s.cp.input(1, MessageMode::Queue, "say hello");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "failed");
    assert_eq!(done.data["error"]["code"], "budget_exceeded");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_daemon_with_no_agent_user_does_not_run_pi_as_root() {
    let pi = pi_or_skip!("a_root_daemon_with_no_agent_user_does_not_run_pi_as_root");
    if !nix::unistd::Uid::effective().is_root() {
        eprintln!(
            "SKIPPED a_root_daemon_with_no_agent_user_does_not_run_pi_as_root: the test process is not root"
        );
        return;
    }
    let mut sb = common::Sandbox::new(pi);
    let cp = Cp::start(&sb.git_root).await;
    sb.write_boot(&cp, "tok-boot-1");
    let daemon = sb.spawn(&[]);
    let notice = cp
        .wait_event("notice", |e| e.data["code"] == "harness_unavailable")
        .await;
    let message = notice.data["message"].as_str().expect("message");
    assert!(message.contains("NANODE_ALLOW_ROOT_AGENT"), "{message}");
    cp.wait_status(|st| st.harness == HarnessStatus::Unavailable)
        .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(common::pi_pids(daemon.pid).is_empty(), "Pi was started");
    assert!(
        !sb.home.join("pi-agent").exists(),
        "nothing is set up for an agent that will not run"
    );
}

/// A firewall setting the daemon does not know keeps the agent from
/// running, and the owner is told why (S10). The rules themselves are not
/// added here: that would change this computer's firewall. The image's
/// checks add them in a container.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_firewall_setting_keeps_the_agent_from_running() {
    let pi = pi_or_skip!("an_unknown_firewall_setting_keeps_the_agent_from_running");
    let mut sb = common::Sandbox::new(pi);
    let cp = Cp::start(&sb.git_root).await;
    sb.write_boot(&cp, "tok-boot-1");
    let daemon = sb.spawn(&[ROOT_AGENT, ("NANODE_FIREWALL", "metadta")]);
    let notice = cp
        .wait_event("notice", |e| e.data["code"] == "harness_unavailable")
        .await;
    let message = notice.data["message"].as_str().expect("message");
    assert!(
        message.contains("firewall") && message.contains("NANODE_FIREWALL"),
        "{message}"
    );
    cp.wait_status(|st| st.harness == HarnessStatus::Unavailable)
        .await;
    cp.input(1, MessageMode::Queue, "say hello");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(common::pi_pids(daemon.pid).is_empty(), "Pi was started");
    assert!(
        !sb.home.join("pi-agent").exists(),
        "nothing is set up for an agent that will not run"
    );
}

/// A list of closed ports the daemon cannot read keeps the agent from
/// running, as a firewall that cannot be added does (H2): the setting
/// reaches the daemon past its re-exec and is not dropped. The rule itself
/// is not added here: that would change this computer's firewall. The
/// image's checks add it in a container.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_closed_ports_setting_keeps_the_agent_from_running() {
    let pi = pi_or_skip!("an_unreadable_closed_ports_setting_keeps_the_agent_from_running");
    let mut sb = common::Sandbox::new(pi);
    let cp = Cp::start(&sb.git_root).await;
    sb.write_boot(&cp, "tok-boot-1");
    let daemon = sb.spawn(&[ROOT_AGENT, ("NANODE_FIREWALL_CLOSED_PORTS", "2280,22222,")]);
    let notice = cp
        .wait_event("notice", |e| e.data["code"] == "harness_unavailable")
        .await;
    let message = notice.data["message"].as_str().expect("message");
    assert!(
        message.contains("firewall") && message.contains("NANODE_FIREWALL_CLOSED_PORTS"),
        "{message}"
    );
    cp.wait_status(|st| st.harness == HarnessStatus::Unavailable)
        .await;
    cp.input(1, MessageMode::Queue, "say hello");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(common::pi_pids(daemon.pid).is_empty(), "Pi was started");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_descriptor_the_daemon_inherited_reaches_pi() {
    let pi = pi_or_skip!("no_descriptor_the_daemon_inherited_reaches_pi");
    let mut sb = common::Sandbox::new(pi);
    let cp = Cp::start(&sb.git_root).await;
    let canary = sb.tmp.path().join("inherited-canary");
    std::fs::write(&canary, "x").expect("canary");
    sb.write_boot(&cp, "tok-boot-1");
    let daemon = sb.spawn_with(Some(&canary), &[ROOT_AGENT]);
    cp.wait_status(|st| st.harness == HarnessStatus::Running).await;
    let pi_pid = wait_pi(daemon.pid, &[]).await;
    for (who, pid) in [("daemon", daemon.pid), ("Pi", pi_pid)] {
        let open: Vec<std::path::PathBuf> = std::fs::read_dir(format!("/proc/{pid}/fd"))
            .expect("fd dir")
            .flatten()
            .filter_map(|e| std::fs::read_link(e.path()).ok())
            .collect();
        assert!(
            !open.contains(&canary),
            "{who} holds the inherited descriptor: {open:?}"
        );
    }
}
