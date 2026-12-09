//! Subagents, forks and `start_thread` with the real `nanoded`, the real Pi
//! (pinned in `harness/`) and the in-test control plane, whose canned model
//! tells the main agent's requests from a child's by the child's preamble.
//! Skipped, with a message, when `harness/node_modules` is absent. Reading
//! a child's records, the limits and the lifetime against a fake child are
//! tested beside the code (`src/agents/tests.rs`).

mod common;

use std::time::Duration;

use common::{ROOT_AGENT, Reply, Setup, local_call, unique};
use nanode_proto::ErrorInfo;
use nanode_proto::MessageMode;
use nanode_proto::daemon::{DaemonCall, DaemonEvent};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde_json::{Value, json};
use tokio::time::Instant;

macro_rules! pi_or_skip {
    ($name:expr) => {
        match common::pi($name) {
            Some(pi) => pi,
            None => return,
        }
    };
}

const FRESH: &str = "[Nanode: you are a subagent]";
const FORK: &str = "[Nanode: you are a fork]";
const REFUSED: &str = "Not available to a subagent: report back to the main agent.";

fn tool(name: &str, input: Value) -> Reply {
    Reply::Tool {
        name: name.to_owned(),
        input,
    }
}

fn say(text: &str) -> Reply {
    Reply::Text(vec![text.to_owned()], Duration::from_millis(5))
}

fn flatten(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p["type"].as_str() {
                Some("text") => p["text"].as_str().unwrap_or_default().to_owned(),
                Some("tool_result") => flatten(&p["content"]),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn messages(body: &Value) -> Vec<Value> {
    body["messages"].as_array().cloned().unwrap_or_default()
}

/// The text of a request's last message, a tool result's included.
fn last_text(body: &Value) -> String {
    messages(body)
        .last()
        .map(|m| flatten(&m["content"]))
        .unwrap_or_default()
}

/// The tool results of a request's last message: `(text, is_error)`.
fn last_results(body: &Value) -> Vec<(String, bool)> {
    let Some(last) = messages(body).last().cloned() else {
        return Vec::new();
    };
    last["content"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter(|p| p["type"] == "tool_result")
                .map(|p| (flatten(&p["content"]), p["is_error"] == true))
                .collect()
        })
        .unwrap_or_default()
}

/// How many tool results a request's messages hold.
fn results(body: &Value) -> usize {
    messages(body)
        .iter()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter(|p| p["type"] == "tool_result")
        .count()
}

/// Whether the request is a fresh child's: its first message is the
/// preamble.
fn is_fresh(body: &Value) -> bool {
    messages(body)
        .first()
        .is_some_and(|m| flatten(&m["content"]).starts_with(FRESH))
}

/// Whether the request is a fork's: a user message is the fork preamble.
fn is_fork(body: &Value) -> bool {
    messages(body)
        .iter()
        .any(|m| m["role"] == "user" && flatten(&m["content"]).starts_with(FORK))
}

/// The child's job: the text after its preamble.
fn job(body: &Value) -> String {
    let m = messages(body);
    let preamble = m
        .iter()
        .map(|m| flatten(&m["content"]))
        .find(|t| t.starts_with(FRESH) || t.starts_with(FORK))
        .unwrap_or_default();
    preamble
        .split_once("\n\n")
        .map(|(_, j)| j.to_owned())
        .unwrap_or_default()
}

fn tool_names(body: &Value) -> Vec<String> {
    let mut names: Vec<String> = body["tools"]
        .as_array()
        .map(|t| {
            t.iter()
                .filter_map(|t| t["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// `v` without `cache_control` keys, which Pi places by position.
fn no_cache_marks(v: &Value) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| k.as_str() != "cache_control")
                .map(|(k, v)| (k.clone(), no_cache_marks(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(no_cache_marks).collect()),
        other => other.clone(),
    }
}

async fn completed(s: &Setup, turn: uuid::Uuid) -> DaemonEvent {
    s.cp.wait_event("turn.completed", |e| e.turn_id == Some(turn))
        .await
}

async fn turn_of(s: &Setup, not: &[uuid::Uuid]) -> uuid::Uuid {
    s.cp.wait_event("turn.started", |e| e.turn_id.is_some_and(|t| !not.contains(&t)))
        .await
        .turn_id
        .expect("turn")
}

fn items(s: &Setup, kind: &str) -> Vec<DaemonEvent> {
    unique(s.cp.events())
        .into_iter()
        .filter(|e| e.event_type == kind)
        .collect()
}

/// The processes whose command line has `needle`.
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

async fn until_gone(s: &Setup, what: &str, f: impl Fn() -> bool) {
    s.cp.wait(what, |_| f().then_some(())).await;
}

/// The main agent's requests (not a child's).
fn main_requests(s: &Setup) -> Vec<Value> {
    s.cp.model_requests()
        .into_iter()
        .map(|r| r.body)
        .filter(|b| !is_fresh(b) && !is_fork(b))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_runs_its_own_shell_and_its_final_message_is_the_result() {
    let pi = pi_or_skip!("a_subagent_runs_its_own_shell_and_its_final_message_is_the_result");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.set_script(|body| {
        if is_fresh(body) {
            return if results(body) == 0 {
                tool(
                    "bash",
                    json!({"command": "echo child-$((40+2)); pwd; echo mark=${NANODE_MAIN_MARK:-unset}"}),
                )
            } else {
                say(&format!(
                    "CHILD-ANSWER {}",
                    last_text(body).trim().replace('\n', " ")
                ))
            };
        }
        match results(body) {
            // The main agent's shell state, which a subagent must not see.
            0 => tool(
                "bash",
                json!({"command": "cd /tmp && export NANODE_MAIN_MARK=main-shell && echo ok"}),
            ),
            1 => tool(
                "run_subagent",
                json!({"title": "Count things", "prompt": "Count the things and report."}),
            ),
            _ => say("Main done."),
        }
    });
    s.cp.input(1, MessageMode::Queue, "delegate");
    let turn = turn_of(&s, &[]).await;
    let done = completed(&s, turn).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);

    // The main agent's tool result is the child's final message.
    let main = main_requests(&s);
    assert_eq!(main.len(), 3, "{main:#?}");
    let result = last_results(&main[2]);
    assert_eq!(result.len(), 1);
    let workspace = s.sb.workspace.display().to_string();
    assert!(!result[0].1, "not an error: {result:?}");
    assert_eq!(
        result[0].0,
        format!("CHILD-ANSWER child-42 {workspace} mark=unset"),
        "the child's own shell: not the main agent's cd or export"
    );

    // The child's request: the core tools only, and the preamble and job.
    let child: Vec<Value> =
        s.cp.model_requests()
            .into_iter()
            .map(|r| r.body)
            .filter(is_fresh)
            .collect();
    assert_eq!(child.len(), 2);
    assert_eq!(
        tool_names(&child[0]),
        ["bash", "edit", "find", "grep", "ls", "read", "write"]
    );
    let first = flatten(&messages(&child[0])[0]["content"]);
    assert!(
        first.starts_with(&format!("{FRESH}\nYou were started by the main agent")),
        "{first}"
    );
    assert!(
        first.ends_with("Your job:\n\nCount the things and report."),
        "{first}"
    );
    assert_eq!(messages(&child[0]).len(), 1);
    assert_eq!(child[0]["model"], main[0]["model"]);

    // The items: the call on the `agent` channel, titled; the child's
    // `bash` in the same turn, with `agent_id` and no terminal.
    let started = items(&s, "item.started");
    let call = started
        .iter()
        .find(|e| e.data["item"]["tool"] == "run_subagent")
        .expect("the run_subagent item");
    assert_eq!(call.data["item"]["channel"], "agent");
    assert_eq!(call.data["item"]["title"], "Count things");
    let agent_id = call.data["item"]["id"].as_str().expect("id").to_owned();
    let child_items: Vec<&DaemonEvent> = started
        .iter()
        .filter(|e| e.data["item"]["agent_id"] == agent_id.as_str())
        .collect();
    assert_eq!(child_items.len(), 1, "{started:#?}");
    let item = &child_items[0].data["item"];
    assert_eq!(item["tool"], "bash");
    assert!(item.get("terminal_id").is_none_or(Value::is_null), "{item}");
    assert_eq!(child_items[0].turn_id, Some(turn));
    let child_id = item["id"].as_str().expect("id");
    assert_ne!(child_id, agent_id);
    let ended = items(&s, "item.completed");
    let end = ended
        .iter()
        .find(|e| e.data["item"]["id"] == child_id)
        .expect("the child's item completed");
    assert_eq!(end.data["item"]["status"], "ok");
    assert!(
        end.data["item"]["output"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("child-42")
    );
    let events = unique(s.cp.events());
    let at_end = events
        .iter()
        .position(|e| e.event_type == "turn.completed")
        .expect("done");
    let at_child = events
        .iter()
        .position(|e| e.event_type == "item.completed" && e.data["item"]["id"] == child_id)
        .expect("child");
    assert!(at_child < at_end, "inside the open turn");
    let call_end = ended
        .iter()
        .find(|e| e.data["item"]["id"] == agent_id.as_str())
        .expect("the call completed");
    assert!(
        call_end.data["item"]["output"]["text"]
            .as_str()
            .unwrap_or_default()
            .starts_with("CHILD-ANSWER")
    );
    // The main agent's terminal opened once; the child opened none.
    assert_eq!(items(&s, "terminal.opened").len(), 1);
    // The turn's usage counts the child's calls.
    assert_eq!(done.data["harness_usage"]["model_calls"], 5, "{}", done.data);
    // And its session file is gone.
    let left: Vec<_> = std::fs::read_dir(s.sb.home.join("pi-agents"))
        .expect("pi-agents")
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_subagents_in_one_message_run_in_parallel() {
    let pi = pi_or_skip!("two_subagents_in_one_message_run_in_parallel");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    let dir = tempfile::tempdir().expect("tmp");
    let d = dir.path().display().to_string();
    s.cp.set_script(move |body| {
        if is_fresh(body) {
            let me = job(body);
            let other = if me == "a" { "b" } else { "a" };
            // Each waits for the other's file: only side by side do both see it.
            return if results(body) == 0 {
                tool(
                    "bash",
                    json!({"command": format!(
                        "touch {d}/{me}; for i in $(seq 200); do [ -e {d}/{other} ] && break; sleep 0.05; done; \
                         [ -e {d}/{other} ] && echo {me}-saw-{other}"
                    )}),
                )
            } else {
                say(last_text(body).trim())
            };
        }
        match results(body) {
            0 => Reply::Tools(vec![
                ("run_subagent".into(), json!({"title": "A", "prompt": "a"})),
                ("run_subagent".into(), json!({"title": "B", "prompt": "b"})),
            ]),
            _ => say("Both done."),
        }
    });
    s.cp.input(1, MessageMode::Queue, "two at once");
    let turn = turn_of(&s, &[]).await;
    let done = completed(&s, turn).await;
    assert_eq!(done.data["status"], "completed");
    let main = main_requests(&s);
    let mut answers: Vec<String> = last_results(main.last().expect("last"))
        .into_iter()
        .map(|r| r.0)
        .collect();
    answers.sort();
    assert_eq!(answers, ["a-saw-b", "b-saw-a"]);
    let calls: Vec<DaemonEvent> = items(&s, "item.started")
        .into_iter()
        .filter(|e| e.data["item"]["tool"] == "run_subagent")
        .collect();
    assert_eq!(calls.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_starts_from_the_main_agents_context_and_cannot_fork() {
    let pi = pi_or_skip!("a_fork_starts_from_the_main_agents_context_and_cannot_fork");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.set_script(|body| {
        if is_fork(body) {
            // After the fork message: try to fork again, then answer.
            let after = messages(body)
                .iter()
                .rev()
                .take_while(|m| !(m["role"] == "user" && flatten(&m["content"]).starts_with(FORK)))
                .count();
            return if after == 0 {
                tool("run_subagent", json!({"title": "Deeper", "prompt": "go deeper", "context": "fork"}))
            } else {
                say(&format!("FORK-ANSWER {}", last_text(body).trim()))
            };
        }
        let last = last_text(body);
        if last.trim() == "hello" {
            return say("Hello there.");
        }
        match results(body) {
            0 => tool("bash", json!({"command": "echo before-the-fork"})),
            1 => tool(
                "run_subagent",
                json!({"title": "Use what you know", "prompt": "Check it with what you know.", "context": "fork"}),
            ),
            _ => say("Main done."),
        }
    });
    s.cp.input(1, MessageMode::Queue, "hello");
    let turn1 = turn_of(&s, &[]).await;
    completed(&s, turn1).await;
    s.cp.input(2, MessageMode::Queue, "fork it");
    let turn2 = turn_of(&s, &[turn1]).await;
    let done = completed(&s, turn2).await;
    assert_eq!(done.data["status"], "completed", "{:?}", done.data);

    let main = main_requests(&s);
    // hello; fork it; after bash; after the fork.
    assert_eq!(main.len(), 4, "{main:#?}");
    let calling = &main[2];
    let forks: Vec<Value> =
        s.cp.model_requests()
            .into_iter()
            .map(|r| r.body)
            .filter(is_fork)
            .collect();
    assert_eq!(forks.len(), 2);
    let fork = &forks[0];
    // The prompt cache is reused: system and tools byte for byte.
    assert_eq!(fork["system"].to_string(), calling["system"].to_string());
    assert_eq!(fork["tools"].to_string(), calling["tools"].to_string());
    assert_eq!(fork["model"], calling["model"]);
    // Its messages: the main agent's up to the message that made the call,
    // then the fork's message.
    let mine = messages(fork);
    let theirs = messages(calling);
    assert_eq!(mine.len(), theirs.len() + 1, "{mine:#?}");
    for (a, b) in mine.iter().zip(theirs.iter()) {
        assert_eq!(no_cache_marks(a), no_cache_marks(b));
    }
    let message = flatten(&mine[mine.len() - 1]["content"]);
    assert_eq!(mine[mine.len() - 1]["role"], "user");
    assert!(
        message.starts_with(&format!("{FORK}\nYou are a copy of the main agent")),
        "{message}"
    );
    assert!(
        message.ends_with("Your job:\n\nCheck it with what you know."),
        "{message}"
    );
    let text = fork.to_string();
    assert!(!text.contains("No result provided"), "no dangling call");
    let uses = text.matches("\"type\":\"tool_use\"").count();
    let results_n = text.matches("\"type\":\"tool_result\"").count();
    assert_eq!(uses, results_n, "every call has its result");

    // The fork's own fork is refused, and the main agent gets its answer.
    let refused = last_results(&forks[1]);
    assert_eq!(refused.len(), 1);
    assert!(refused[0].1, "an error");
    assert!(refused[0].0.contains(REFUSED), "{refused:?}");
    let result = last_results(&main[3]);
    assert!(!result[0].1);
    assert!(result[0].0.starts_with("FORK-ANSWER"), "{result:?}");
    assert!(result[0].0.contains(REFUSED), "{result:?}");
    // The copy is gone.
    let left: Vec<_> = std::fs::read_dir(s.sb.home.join("pi-agents"))
        .expect("pi-agents")
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    // The thread's own session is the one file in pi-sessions.
    let sessions = std::fs::read_dir(s.sb.home.join("pi-sessions"))
        .expect("sessions")
        .count();
    assert_eq!(sessions, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abort_ends_the_subagent_and_its_processes_promptly() {
    let pi = pi_or_skip!("an_abort_ends_the_subagent_and_its_processes_promptly");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.set_script(|body| {
        if is_fresh(body) {
            return tool("bash", json!({"command": "setsid sleep 4170031 & sleep 4170032"}));
        }
        match results(body) {
            0 => tool("run_subagent", json!({"title": "Slow", "prompt": "be slow"})),
            _ => say("Main done."),
        }
    });
    s.cp.input(1, MessageMode::Queue, "go");
    let turn = turn_of(&s, &[]).await;
    s.cp.wait("the child's sleeps", |_| {
        (!running("sleep 4170031").is_empty() && !running("sleep 4170032").is_empty()).then_some(())
    })
    .await;
    assert!(!common::agent_groups(s.daemon.pid).is_empty());
    let asked = Instant::now();
    s.cp.abort(1);
    let done = completed(&s, turn).await;
    assert_eq!(done.data["status"], "aborted");
    assert!(asked.elapsed() < Duration::from_secs(15), "{:?}", asked.elapsed());
    until_gone(&s, "the child's processes", || {
        running("sleep 417003").is_empty() && common::agent_groups(s.daemon.pid).is_empty()
    })
    .await;
    // The child's open item was closed, inside the turn.
    let child = items(&s, "item.started")
        .into_iter()
        .find(|e| e.data["item"]["agent_id"].is_string())
        .expect("the child's item");
    let id = child.data["item"]["id"].as_str().expect("id").to_owned();
    let end = items(&s, "item.completed")
        .into_iter()
        .find(|e| e.data["item"]["id"] == id.as_str())
        .expect("closed");
    assert_eq!(end.turn_id, Some(turn));
    assert_eq!(end.data["item"]["status"], "error");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_whose_model_call_fails_is_an_error_not_an_answer() {
    let pi = pi_or_skip!("a_child_whose_model_call_fails_is_an_error_not_an_answer");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.set_script(|body| {
        if is_fresh(body) {
            return Reply::Error(
                400,
                json!({"type": "error", "error": {"type": "invalid_request_error", "message": "child-says-no"}})
                    .to_string(),
            );
        }
        match results(body) {
            0 => tool("run_subagent", json!({"title": "Doomed", "prompt": "fail"})),
            _ => say("Main done."),
        }
    });
    s.cp.input(1, MessageMode::Queue, "go");
    let turn = turn_of(&s, &[]).await;
    completed(&s, turn).await;
    let main = main_requests(&s);
    let result = last_results(main.last().expect("last"));
    assert!(result[0].1, "an error result: {result:?}");
    assert!(
        result[0]
            .0
            .starts_with("The subagent ended without a final message: its model call failed"),
        "{result:?}"
    );
    assert!(result[0].0.contains("child-says-no"), "{result:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_past_its_time_limit_is_ended_and_reported() {
    let pi = pi_or_skip!("a_child_past_its_time_limit_is_ended_and_reported");
    let s = Setup::start(pi, false, &[ROOT_AGENT, ("NANODE_TEST_AGENT_TIMEOUT_MS", "4000")]).await;
    s.cp.set_script(|body| {
        if is_fresh(body) {
            return tool("bash", json!({"command": "sleep 4170041"}));
        }
        match results(body) {
            0 => tool(
                "run_subagent",
                json!({"title": "Too slow", "prompt": "take forever"}),
            ),
            _ => say("Main done."),
        }
    });
    s.cp.input(1, MessageMode::Queue, "go");
    let turn = turn_of(&s, &[]).await;
    completed(&s, turn).await;
    let main = main_requests(&s);
    let result = last_results(main.last().expect("last"));
    assert!(result[0].1, "{result:?}");
    assert_eq!(
        result[0].0,
        "The subagent ended without a final message: timed out after 4 seconds."
    );
    until_gone(&s, "the child's processes", || {
        running("sleep 4170041").is_empty() && common::agent_groups(s.daemon.pid).is_empty()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_main_pi_that_dies_takes_its_subagents_with_it() {
    let pi = pi_or_skip!("a_main_pi_that_dies_takes_its_subagents_with_it");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.set_script(|body| {
        if is_fresh(body) {
            return tool("bash", json!({"command": "sleep 4170051"}));
        }
        match results(body) {
            0 => tool("run_subagent", json!({"title": "Orphan", "prompt": "wait"})),
            _ => say("Main done."),
        }
    });
    s.cp.input(1, MessageMode::Queue, "go");
    let turn = turn_of(&s, &[]).await;
    s.cp.wait("the child's sleep", |_| running("sleep 4170051").first().copied())
        .await;
    let main_pi = common::pi_pids(s.daemon.pid);
    assert_eq!(main_pi.len(), 1, "the main Pi alone: {main_pi:?}");
    let _ = killpg(Pid::from_raw(main_pi[0]), Signal::SIGKILL);
    let done = completed(&s, turn).await;
    assert_eq!(done.data["status"], "failed");
    until_gone(&s, "the child's processes", || {
        running("sleep 4170051").is_empty() && common::agent_groups(s.daemon.pid).is_empty()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn start_thread_asks_the_control_plane_and_tells_the_model() {
    let pi = pi_or_skip!("start_thread_asks_the_control_plane_and_tells_the_model");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.set_script(|body| {
        if last_results(body).is_empty() {
            return tool(
                "start_thread",
                json!({"title": "Docs site", "prompt": "Build the docs site.", "base_branch": "feature/x"}),
            );
        }
        say("Started it.")
    });
    s.cp.input(1, MessageMode::Queue, "start a thread");
    let turn = turn_of(&s, &[]).await;
    completed(&s, turn).await;
    let req = s.cp.wait_request("thread.start", 0).await;
    let DaemonCall::ThreadStart(call) = &req.call else {
        panic!("{req:?}");
    };
    assert_eq!(call.title, "Docs site");
    assert_eq!(call.prompt, "Build the docs site.");
    assert_eq!(call.base_branch.as_deref(), Some("feature/x"));
    let item = items(&s, "item.started")
        .into_iter()
        .find(|e| e.data["item"]["tool"] == "start_thread")
        .expect("the item");
    assert_eq!(call.item_id.as_deref(), item.data["item"]["id"].as_str());
    assert_eq!(item.data["item"]["channel"], "nanode");
    assert_eq!(item.data["item"]["title"], "Start thread: Docs site");
    let thread_id = s.cp.started_threads()[0].to_string();
    let main = main_requests(&s);
    let result = last_results(&main[1]);
    assert!(!result[0].1, "{result:?}");
    assert!(
        result[0].0.contains(&thread_id) && result[0].0.contains("hear nothing back"),
        "{result:?}"
    );
    assert!(result[0].0.contains("branch feature/x"), "{result:?}");

    // A refusal reaches the model with its message.
    s.cp.set_thread_refusal(Some(ErrorInfo::new(
        "quota_exceeded",
        "4 threads were started since the user last wrote",
    )));
    s.cp.input(2, MessageMode::Queue, "another one");
    let turn2 = turn_of(&s, &[turn]).await;
    completed(&s, turn2).await;
    let main = main_requests(&s);
    let result = last_results(main.last().expect("last"));
    assert!(result[0].1, "{result:?}");
    assert!(
        result[0].0.contains("quota_exceeded") && result[0].0.contains("4 threads were started"),
        "{result:?}"
    );

    // Nobody but the main agent's running call may ask.
    for (method, params) in [
        (
            "thread.start",
            json!({"title": "x", "prompt": "y", "item_id": "toolu_nothing"}),
        ),
        (
            "agent.run",
            json!({"title": "x", "prompt": "y", "item_id": "toolu_nothing"}),
        ),
        (
            "task.start",
            json!({"command": "true", "item_id": "toolu_nothing"}),
        ),
        // A call that ran, used again.
        (
            "thread.start",
            json!({"title": "x", "prompt": "y", "item_id": call.item_id}),
        ),
    ] {
        let answer = local_call(&s.sb.socket(), method, params).await;
        assert_eq!(answer["ok"], false, "{method}: {answer}");
        assert_eq!(answer["error"]["code"], "invalid_request", "{method}: {answer}");
    }
    let asked =
        s.cp.requests()
            .into_iter()
            .filter(|r| matches!(r.call, DaemonCall::ThreadStart(_)))
            .count();
    assert_eq!(asked, 2, "the raw requests never reached the control plane");
}
