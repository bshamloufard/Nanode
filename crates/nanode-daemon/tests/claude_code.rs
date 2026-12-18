//! Claude Code as the harness (decision 0032; harness-claude-code.md),
//! against a fake `claude` (`tests/fixtures/fake-claude.py`) that speaks
//! the stream-json lines the real one wrote in recorded runs. No network,
//! no real token.

mod common;

use std::path::{Path, PathBuf};

use common::{Cp, Daemon, ROOT_AGENT, Sandbox};
use nanode_proto::daemon::{ClaudePlanGetResult, ClaudePlanReportStatus, DaemonCall, HarnessStatus};
use nanode_proto::{Harness, MessageMode, Secret};
use serde_json::Value;

/// A dummy plan token, never a real one.
const TOKEN: &str = "sk-ant-oat01-fake-dummy-plan-token";

/// When the dummy plan was connected.
fn connected() -> chrono::DateTime<chrono::Utc> {
    "2026-12-01T10:00:00Z".parse().expect("a time")
}

/// The fake `claude`, copied into the sandbox with its log beside it.
fn fake_claude(sb: &Sandbox) -> PathBuf {
    let dir = sb.user_home.join("fake-claude");
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("claude");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-claude.py"),
        &path,
    )
    .expect("copy the fake claude");
    path
}

fn fake_log(claude: &Path) -> Vec<Value> {
    std::fs::read_to_string(claude.with_file_name("log.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).expect("log line"))
        .collect()
}

async fn start(user_key: bool) -> (Cp, Sandbox, Daemon, PathBuf) {
    let mut sb = Sandbox::new(PathBuf::from("/nonexistent/pi"));
    let cp = Cp::start(&sb.git_root).await;
    cp.set_harness(Harness::ClaudeCode);
    cp.set_claude_plan(ClaudePlanGetResult {
        token: Some(Secret::new(TOKEN)),
        resets_at: None,
        user_key,
        connected_at: Some(connected()),
    });
    let claude = fake_claude(&sb);
    sb.write_boot(&cp, "tok-boot-1");
    let bin = claude.to_string_lossy().into_owned();
    let daemon = sb.spawn(&[ROOT_AGENT, ("NANODE_CLAUDE_BIN", bin.as_str())]);
    cp.wait_status(|s| s.harness == HarnessStatus::Running).await;
    (cp, sb, daemon, claude)
}

#[tokio::test]
async fn a_run_on_the_plan_streams_its_text_and_asks_permission() {
    let (cp, sb, _daemon, claude) = start(true).await;
    cp.input(1, MessageMode::Queue, "BASH please");
    let done = cp
        .wait_event("turn.completed", |e| e.data["status"] == "completed")
        .await;
    let turn = done.turn_id.expect("turn");
    let usage = &done.data["harness_usage"];
    assert_eq!(usage["input_tokens"], 10);
    assert_eq!(usage["output_tokens"], 5);
    let log = fake_log(&claude);
    let first = &log[0];
    assert_eq!(first["plan"], true, "started on the plan");
    assert_eq!(first["token"], TOKEN, "the token came on descriptor 3");
    let env: Vec<String> = serde_json::from_value(first["env"].clone()).expect("env");
    assert!(!env.iter().any(|n| n == "CLAUDE_CODE_OAUTH_TOKEN"), "{env:?}");
    assert!(first["auth"].is_null() && first["base_url"].is_null());
    let args: Vec<String> = serde_json::from_value(first["start"].clone()).expect("args");
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--session-id" && w[1] == cp.thread_id().to_string())
    );
    assert!(args.iter().any(|a| a == "--replay-user-messages"));
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--mcp-config" && w[1] == "/dev/fd/4"),
        "{args:?}"
    );
    assert!(args.iter().any(|a| a == "--setting-sources="), "{args:?}");
    assert!(
        first["mcp_url"]
            .as_str()
            .is_some_and(|u| u.starts_with("http://127.0.0.1:")),
        "{first:?}"
    );
    assert!(
        log.iter().any(|e| e["permission"]["behavior"] == "allow"),
        "the Bash call was allowed: {log:?}"
    );
    // The items: the shell call and the streamed text.
    let items: Vec<Value> = cp
        .events()
        .into_iter()
        .filter(|e| e.turn_id == Some(turn) && e.event_type == "item.completed")
        .map(|e| e.data)
        .collect();
    assert!(items.iter().any(|i| i["item"]["tool"] == "Bash"), "{items:?}");
    assert!(
        items.iter().any(|i| i["item"]["text"] == "echo: BASH please"),
        "{items:?}"
    );
    // The input's fate was recorded, and the plan was asked for.
    assert!(
        cp.requests()
            .iter()
            .any(|r| matches!(r.call, DaemonCall::ClaudePlanGet(_)))
    );
    // The token is in no log.
    let daemon_log = sb.log(1);
    assert!(!daemon_log.contains(TOKEN), "the token reached the daemon's log");
}

#[tokio::test]
async fn a_plan_used_up_goes_on_on_the_key_in_the_same_turn() {
    let (cp, _sb, _daemon, claude) = start(true).await;
    cp.input(1, MessageMode::Queue, "LIMIT now");
    cp.wait_request("claude_plan.report", 0).await;
    let done = cp.wait_event("turn.completed", |_| true).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    // One turn only.
    let started = cp
        .events()
        .into_iter()
        .filter(|e| e.event_type == "turn.started")
        .count();
    assert_eq!(started, 1);
    let reported = cp.requests().into_iter().find_map(|r| match r.call {
        DaemonCall::ClaudePlanReport(p) => Some(p),
        _ => None,
    });
    let reported = reported.expect("a report");
    assert_eq!(reported.status, ClaudePlanReportStatus::Limited);
    assert!(reported.resets_at.is_some_and(|r| r > chrono::Utc::now()));
    assert_eq!(
        reported.connected_at,
        connected(),
        "the report names the plan the run used"
    );
    cp.wait_event("notice", |e| e.data["code"] == "model_retry").await;

    let log = fake_log(&claude);
    let starts: Vec<&Value> = log.iter().filter(|e| e.get("start").is_some()).collect();
    assert_eq!(starts.len(), 2, "{log:?}");
    assert_eq!(starts[1]["plan"], false, "the second start is on the key");
    assert_eq!(starts[1]["auth"], "nanode-dummy-claude-code-key");
    assert!(
        starts[1]["base_url"]
            .as_str()
            .is_some_and(|u| u.starts_with("http://127.0.0.1:"))
    );
    let args: Vec<String> = serde_json::from_value(starts[1]["start"].clone()).expect("args");
    assert!(args.iter().any(|a| a == "--resume"), "{args:?}");
    assert!(args.iter().any(|a| a == "--allow-account-switch"));
    assert!(
        args.iter().any(|a| a.contains("WebSearch")),
        "WebSearch is off on the key"
    );
    let told: Vec<&str> = log.iter().filter_map(|e| e["user"].as_str()).collect();
    assert!(
        told.last().is_some_and(|t| t.contains("usage limit")),
        "the new process was told to carry on: {told:?}"
    );
}

#[tokio::test]
async fn a_refused_plan_token_goes_on_on_the_key_in_the_same_turn() {
    let (cp, _sb, _daemon, claude) = start(true).await;
    cp.input(1, MessageMode::Queue, "REFUSED now");
    let done = cp.wait_event("turn.completed", |_| true).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    let reported = reports(&cp);
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(reported[0].status, ClaudePlanReportStatus::Refused);
    cp.wait_event("notice", |e| e.data["code"] == "model_retry").await;
    let s = starts(&claude);
    assert_eq!(s.len(), 2, "{s:?}");
    assert_eq!(s[1]["plan"], false, "the second start is on the key");
    let log = fake_log(&claude);
    let told: Vec<&str> = log.iter().filter_map(|e| e["user"].as_str()).collect();
    assert!(
        told.last().is_some_and(|t| t.contains("refused")),
        "the new process was told to carry on: {told:?}"
    );
}

#[tokio::test]
async fn a_refused_plan_token_with_no_key_fails_the_turn() {
    let (cp, _sb, _daemon, claude) = start(false).await;
    cp.input(1, MessageMode::Queue, "REFUSED now");
    let done = cp.wait_event("turn.completed", |_| true).await;
    assert_eq!(done.data["status"], "failed");
    assert_eq!(done.data["error"]["code"], "model_account_missing");
    let s = starts(&claude);
    assert!(s.iter().all(|s| s["plan"] == true), "no start on a key: {s:?}");
}

#[tokio::test]
async fn without_a_key_the_turn_fails_naming_the_reset() {
    let (cp, _sb, _daemon, claude) = start(false).await;
    cp.input(1, MessageMode::Queue, "LIMIT now");
    let done = cp.wait_event("turn.completed", |_| true).await;
    assert_eq!(done.data["status"], "failed");
    assert_eq!(done.data["error"]["code"], "usage_limit");
    assert!(
        done.data["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains(" UTC")),
        "{:?}",
        done.data
    );
    let s = starts(&claude);
    assert!(s.iter().all(|s| s["plan"] == true), "no start on a key: {s:?}");
}

/// Claude Code exits (status 1) after a run that ended on an API error.
/// The turn fails with that error, the exit is no crash, and the next
/// input runs in a new process: three in a row do not stop the harness.
#[tokio::test]
async fn an_api_error_fails_the_turn_and_its_exit_is_no_crash() {
    let (cp, _sb, _daemon, claude) = start(false).await;
    for seq in 1..=3 {
        cp.input(seq, MessageMode::Queue, "APIERROR please");
        let done = cp.wait_nth("turn.completed", seq as usize - 1).await;
        assert_eq!(done.data["status"], "failed", "{:?}", done.data);
        assert_eq!(done.data["error"]["code"], "model_error", "{:?}", done.data);
        assert!(
            done.data["error"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("404 API Error: 404")),
            "{:?}",
            done.data
        );
    }
    cp.input(4, MessageMode::Queue, "hello after");
    let done = cp.wait_nth("turn.completed", 3).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    let notices: Vec<Value> = cp
        .events()
        .into_iter()
        .filter(|e| e.event_type == "notice")
        .map(|e| e.data)
        .collect();
    assert!(
        !notices
            .iter()
            .any(|n| n["code"] == "harness_restarted" || n["code"] == "harness_unavailable"),
        "{notices:?}"
    );
    // Each input went to a process that was alive: one start per input.
    let log = fake_log(&claude);
    let users = log.iter().filter(|e| e.get("user").is_some()).count();
    assert_eq!(users, 4, "{log:?}");
    assert!(starts(&claude).len() >= 4, "{log:?}");
}

fn starts(claude: &Path) -> Vec<Value> {
    fake_log(claude)
        .into_iter()
        .filter(|e| e.get("start").is_some())
        .collect()
}

fn reports(cp: &Cp) -> Vec<nanode_proto::daemon::ClaudePlanReportParams> {
    cp.requests()
        .into_iter()
        .filter_map(|r| match r.call {
            DaemonCall::ClaudePlanReport(p) => Some(p),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_plan_used_up_with_no_reset_goes_on_on_the_key_and_stays_there() {
    let (cp, _sb, _daemon, claude) = start(true).await;
    cp.input(1, MessageMode::Queue, "LIMIT NORESET");
    let done = cp.wait_nth("turn.completed", 0).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    // Plan, then key: no going back to the plan, which says no reset.
    let s = starts(&claude);
    assert_eq!(s.len(), 2, "{s:?}");
    assert_eq!(s[1]["plan"], false);
    // Reported with the five hours assumed.
    let reported = reports(&cp);
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(reported[0].status, ClaudePlanReportStatus::Limited);
    let until = reported[0].resets_at.expect("a reset") - chrono::Utc::now();
    assert!(
        until > chrono::TimeDelta::hours(4) && until <= chrono::TimeDelta::hours(5),
        "{until:?}"
    );
    // The next turn stays on the key.
    cp.input(2, MessageMode::Queue, "and again");
    let done = cp.wait_nth("turn.completed", 1).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    assert_eq!(starts(&claude).len(), 2);
}

#[tokio::test]
async fn a_rejected_event_with_the_run_going_on_is_not_the_end_of_the_plan() {
    let (cp, _sb, _daemon, claude) = start(true).await;
    cp.input(1, MessageMode::Queue, "OVERAGE");
    let done = cp.wait_event("turn.completed", |_| true).await;
    assert_eq!(done.data["status"], "completed");
    assert_eq!(starts(&claude).len(), 1, "no switch");
    assert!(reports(&cp).is_empty());
}

#[tokio::test]
async fn a_key_process_that_dies_in_the_switch_leaves_the_next_input_a_turn() {
    let (cp, _sb, _daemon, claude) = start(true).await;
    cp.input(1, MessageMode::Queue, "LIMIT CRASHKEY");
    let done = cp.wait_nth("turn.completed", 0).await;
    assert_eq!(done.data["status"], "failed", "{:?}", done.data);
    assert!(fake_log(&claude).iter().any(|e| e.get("crashed").is_some()));
    cp.wait_status(|s| s.harness == HarnessStatus::Running).await;
    cp.input(2, MessageMode::Queue, "hello after");
    let done = cp.wait_nth("turn.completed", 1).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    let turn = done.turn_id.expect("turn");
    assert!(
        cp.events().iter().any(|e| e.turn_id == Some(turn)
            && e.event_type == "item.completed"
            && e.data["item"]["text"] == "echo: hello after"),
        "the input ran in its own turn"
    );
}

#[tokio::test]
async fn nanodes_tools_answer_the_running_claude_only() {
    let (cp, sb, _daemon, claude) = start(true).await;
    cp.input(1, MessageMode::Queue, "MCP please");
    let done = cp.wait_event("turn.completed", |_| true).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);
    let log = fake_log(&claude);
    let call = log
        .iter()
        .find(|e| e.get("mcp_status").is_some())
        .expect("an MCP call");
    assert_eq!(call["mcp_refused"], 401, "without the token: {call:?}");
    assert_eq!(call["mcp_status"], 200);
    assert_eq!(call["mcp_answer"]["result"]["isError"], false, "{call:?}");
    assert_eq!(
        call["mcp_answer"]["result"]["content"][0]["text"],
        "Recorded: apt-get install -y jq"
    );
    // The server's token is in no log.
    assert!(
        !sb.log(1).contains("nanode-mcp-"),
        "the MCP token reached the log"
    );
}
