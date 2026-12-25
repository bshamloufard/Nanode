//! The real `nanoded` driving the real Pi (pinned in `harness/`) against an
//! in-test control plane, model server and git server. Skipped, with a
//! message, when `harness/node_modules` is absent.

mod common;

use std::time::Duration;

use common::{Cp, ROOT_AGENT, Reply, Setup, environ, item, pi_or_skip, rebuild, unique, wait_pi};
use nanode_proto::daemon::{DaemonCall, HarnessStatus};
use nanode_proto::{ApprovalDecision, MessageMode};
use serde_json::{Value, json};

/// The turn's events, by type, in order, each `n` once.
fn types_of_turn(cp: &Cp, turn: &str) -> Vec<String> {
    unique(cp.events())
        .into_iter()
        .filter(|e| e.turn_id.map(|t| t.to_string()).as_deref() == Some(turn))
        .map(|e| e.event_type)
        .collect()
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
    let done = s.cp.completed(turn).await;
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
    let turn = s.cp.first_turn().await;
    let done = s.cp.completed(turn).await;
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
    let turn = s.cp.first_turn().await;
    s.cp.wait_event("item.started", |e| item(e)["kind"] == "tool_call")
        .await;
    s.cp.input(2, MessageMode::Queue, "queued words");
    s.cp.input(3, MessageMode::Steer, "steered words");

    let done = s.cp.completed(turn).await;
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
    s.cp.completed(second.turn_id.expect("turn")).await;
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
    s.cp.completed(started.turn_id.expect("turn")).await;
    let text = common::last_user_text(&s.cp.model_requests()[0].body);
    assert_eq!(text.trim_start(), "/model something");
}

#[tokio::test(flavor = "multi_thread")]
async fn abort_cancels_queued_inputs_ends_the_turn_aborted_and_cancels_late_inputs() {
    let pi = pi_or_skip!("abort_cancels_queued_inputs_ends_the_turn_aborted_and_cancels_late_inputs");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.input(1, MessageMode::Queue, "BASH:sleep 30");
    let turn = s.cp.first_turn().await;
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
    let done = s.cp.completed(turn).await;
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
    s.cp.completed(next.turn_id.expect("turn")).await;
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
    let first = s.cp.first_turn().await;
    s.cp.wait_event("item.started", |e| item(e)["tool"] == "bash")
        .await;
    s.cp.abort(1);
    s.cp.input(2, MessageMode::Queue, "say hello");
    let done = s.cp.completed(first).await;
    assert_eq!(done.data["status"], "aborted");
    let next =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([2]))
            .await;
    let done = s.cp.completed(next.turn_id.expect("turn")).await;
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
    let turn = s.cp.first_turn().await;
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
    let done = s.cp.completed(turn).await;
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
    let turn = s.cp.first_turn().await;
    let req = s.cp.wait_request("approval.request", 0).await;
    s.cp.abort(1);
    // Pi does not cancel its own dialog on abort: the daemon answers it,
    // withdraws the approval, and the run ends.
    let cancel = s.cp.wait_request("approval.cancel", 0).await;
    let DaemonCall::ApprovalCancel(c) = &cancel.call else {
        panic!("not a cancel")
    };
    assert_eq!(c.approval_id, s.cp.approval_id(&req));
    let done = s.cp.completed(turn).await;
    assert_eq!(done.data["status"], "aborted");
    assert_eq!(done.data["aborted_by"], "user");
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
    let turn = s.cp.first_turn().await;
    s.cp.wait_event("item.started", |e| item(e)["kind"] == "tool_call")
        .await;

    // Told during the run: the run keeps its model to the end.
    s.cp.config(common::OTHER_MODEL);
    s.cp.completed(turn).await;
    assert!(
        s.cp.model_requests()
            .iter()
            .all(|r| r.body["model"] == common::MODEL),
        "the open run changed model"
    );

    // The next input runs on the new model, in the same session.
    s.cp.input(2, MessageMode::Queue, "now on the other model");
    let second = s.cp.wait_nth("turn.started", 1).await;
    let done = s.cp.completed(second.turn_id.expect("turn")).await;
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
    let turn = s.cp.first_turn().await;
    let done = s.cp.completed(turn).await;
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
    let remote = common::git(
        &s.sb.workspace.join("r"),
        &["config", "--get", "remote.origin.url"],
    );
    assert_eq!(remote.trim(), "https://github.com/o/r.git");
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
    let turn = s.cp.first_turn().await;
    let req = s.cp.wait_request("pr.open", 0).await;
    let DaemonCall::PrOpen(pr) = &req.call else {
        panic!("not pr.open")
    };
    assert_eq!(pr.repo, "o/r");
    assert_eq!(pr.head, "main", "the current branch");
    assert_eq!(pr.base, "main", "the thread's base branch");
    assert_eq!(pr.title, "Fix the thing");
    s.cp.completed(turn).await;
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
    let turn = s.cp.first_turn().await;
    s.cp.completed(turn).await;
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
    let turn = s.cp.first_turn().await;
    s.cp.completed(turn).await;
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
    s.cp.completed(next).await;
    let output = bash_output(&s.cp, 1).await;
    assert!(!output.contains("approval_required"), "{output}");
}

/// The output of the `nth` (from 0) completed bash item.
async fn bash_output(cp: &Cp, nth: usize) -> String {
    let call = cp
        .wait(&format!("bash item #{nth}"), |cp| {
            cp.bash_calls().into_iter().nth(nth)
        })
        .await;
    item(&call)["output"]["text"].as_str().unwrap_or("").to_owned()
}

/// Input `seq` asks for a push approval with `details`; the user approves
/// it (the `nth` approval request) and the turn completes.
async fn approve_push(cp: &Cp, seq: i64, details: &Value, nth: usize) {
    cp.input(seq, MessageMode::Queue, &format!("PUSH:{details}"));
    let turn = cp.turn_of(seq).await;
    let req = cp.wait_request("approval.request", nth).await;
    cp.resolve(cp.approval_id(&req), ApprovalDecision::Approved);
    cp.completed(turn).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_approval_names_the_old_commit_and_lets_one_push_through_and_tags_are_refused() {
    let pi =
        pi_or_skip!("a_push_approval_names_the_old_commit_and_lets_one_push_through_and_tags_are_refused");
    let s = Setup::start(pi, true, &[ROOT_AGENT]).await;
    let clone = s.sb.workspace.join("r");
    let head = common::git(&clone, &["rev-parse", "HEAD"]).trim().to_owned();
    assert_eq!(head.len(), 40);
    // The remote's main is where the clone is: old_sha and new_sha agree.
    let details = json!({"repo": "o/r", "ref": "refs/heads/main", "old_sha": head, "new_sha": head});

    s.cp.run_input(1, "BASH:git push origin main").await;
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
    s.cp.run_input(3, "BASH:git push origin main").await;
    let output = bash_output(&s.cp, 1).await;
    assert!(output.contains("approval_required"), "{output}");

    // The right one lets one push through, and only one.
    approve_push(&s.cp, 4, &details, 1).await;
    s.cp.run_input(5, "BASH:git push origin main").await;
    let output = bash_output(&s.cp, 2).await;
    assert!(!output.contains("approval_required"), "{output}");
    s.cp.run_input(6, "BASH:git push origin main").await;
    let output = bash_output(&s.cp, 3).await;
    assert!(output.contains("approval_required"), "used once: {output}");

    // Tags are not pushed at all. (The hook reads the repository before
    // the command runs, so the tag is made first.)
    s.cp.run_input(7, "BASH:git tag v1").await;
    for (seq, command) in [
        (8, "git push origin v1"),
        (9, "git push --tags origin"),
        (10, "git push origin HEAD:refs/tags/v2"),
    ] {
        s.cp.run_input(seq, &format!("BASH:{command}")).await;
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
    let turn = s.cp.first_turn().await;
    s.cp.completed(turn).await;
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
async fn pi_and_its_tools_run_as_the_agent_user() {
    let name = "pi_and_its_tools_run_as_the_agent_user";
    let pi = pi_or_skip!(name);
    let Some(nobody) = common::nobody(name) else {
        return;
    };
    let s = Setup::start(pi, true, &[common::AS_NOBODY]).await;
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
    let turn = s.cp.first_turn().await;
    s.cp.completed(turn).await;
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
    let Some(nobody) = common::nobody(name) else {
        return;
    };
    let agent = [common::AS_NOBODY];
    let mut s = Setup::start(pi, false, &agent).await;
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
    s.cp.wait_running_on(before + 1).await;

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
    let turn = s.cp.first_turn().await;
    let done = s.cp.completed(turn).await;
    assert_eq!(done.data["status"], "failed");
    assert_eq!(done.data["error"]["code"], "budget_exceeded");
}

/// Starts a daemon that refuses to run the agent; what its notice says.
async fn refused_start(pi: std::path::PathBuf, env: &[(&str, &str)]) -> (Setup, String) {
    let mut sb = common::Sandbox::new(pi);
    let cp = Cp::start(&sb.git_root).await;
    sb.write_boot(&cp, "tok-boot-1");
    let daemon = sb.spawn(env);
    let notice = cp
        .wait_event("notice", |e| e.data["code"] == "harness_unavailable")
        .await;
    cp.wait_status(|st| st.harness == HarnessStatus::Unavailable)
        .await;
    let message = notice.data["message"].as_str().expect("message").to_owned();
    (Setup { cp, sb, daemon }, message)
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
    let (s, message) = refused_start(pi, &[]).await;
    assert!(message.contains("NANODE_ALLOW_ROOT_AGENT"), "{message}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(common::pi_pids(s.daemon.pid).is_empty(), "Pi was started");
    assert!(
        !s.sb.home.join("pi-agent").exists(),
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
    let (s, message) = refused_start(pi, &[ROOT_AGENT, ("NANODE_FIREWALL", "metadta")]).await;
    assert!(
        message.contains("firewall") && message.contains("NANODE_FIREWALL"),
        "{message}"
    );
    s.cp.input(1, MessageMode::Queue, "say hello");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(common::pi_pids(s.daemon.pid).is_empty(), "Pi was started");
    assert!(
        !s.sb.home.join("pi-agent").exists(),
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
    let (s, message) =
        refused_start(pi, &[ROOT_AGENT, ("NANODE_FIREWALL_CLOSED_PORTS", "2280,22222,")]).await;
    assert!(
        message.contains("firewall") && message.contains("NANODE_FIREWALL_CLOSED_PORTS"),
        "{message}"
    );
    s.cp.input(1, MessageMode::Queue, "say hello");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(common::pi_pids(s.daemon.pid).is_empty(), "Pi was started");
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
    cp.wait_running().await;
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
