//! Background tasks with the real `nanoded` and the real Pi (pinned in
//! `harness/`): the agent's tools, the events, the notices at a tool
//! result, at the end of a run (the wait) and at the start of the next run,
//! and the control plane's `task.*` requests. Skipped, with a message, when
//! `harness/node_modules` is absent. The task component's own behaviour
//! (process trees, limits, logs, a restart) is tested beside it
//! (`src/tasks/tests.rs`).

mod common;

use std::time::Duration;

use common::{Cp, NextWelcome, ROOT_AGENT, Reply, Sandbox, Setup, local_call, unique};
use nanode_proto::daemon::{ControlCall, DaemonEvent, TaskRead, TaskStop};
use nanode_proto::{MessageMode, TaskState};
use nix::sys::signal::{Signal, kill};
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

const NOTICE: &str = "[Nanode notice: automated, not a message from the user]";

/// The daemon's log line when a run starts to wait for its tasks.
const HOLDING: &str = "a run waits for its background tasks";

fn tool(name: &str, input: Value) -> Reply {
    Reply::Tool {
        name: name.to_owned(),
        input,
    }
}

fn say(text: &str) -> Reply {
    Reply::Text(vec![text.to_owned()], Duration::from_millis(5))
}

/// The text of a model request's last message, whatever its kind (a tool
/// result's text included).
fn last_text(body: &Value) -> String {
    let Some(last) = body["messages"].as_array().and_then(|m| m.last()) else {
        return String::new();
    };
    flatten(&last["content"])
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

/// Every model request's whole text, in order.
fn request_texts(cp: &Cp) -> Vec<String> {
    cp.model_requests()
        .iter()
        .map(|r| {
            r.body["messages"]
                .as_array()
                .map(|m| {
                    m.iter()
                        .map(|m| flatten(&m["content"]))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default()
        })
        .collect()
}

async fn wait_requests(cp: &Cp, n: usize) -> Vec<common::ModelRequest> {
    cp.wait(&format!("{n} model requests"), |cp| {
        let r = cp.model_requests();
        (r.len() >= n).then_some(r)
    })
    .await
}

async fn completed(cp: &Cp, turn: uuid::Uuid) -> DaemonEvent {
    cp.wait_event("turn.completed", |e| e.turn_id == Some(turn)).await
}

/// Waits until the daemon's log has `needle` `n` times.
async fn wait_log(s: &Setup, needle: &str, n: usize) {
    let until = Instant::now() + common::DEADLINE;
    while s.sb.log(1).matches(needle).count() < n {
        assert!(
            Instant::now() < until,
            "the daemon never logged {needle:?} {n} times"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The position (by `n`) of the first event matching.
fn position(events: &[DaemonEvent], f: impl Fn(&DaemonEvent) -> bool) -> Option<usize> {
    events.iter().position(f)
}

fn task_ended(cp: &Cp, task_id: &str) -> Option<DaemonEvent> {
    unique(cp.events())
        .into_iter()
        .find(|e| e.event_type == "task.ended" && e.data["task_id"] == task_id)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_waits_for_its_task_and_the_model_is_told_how_it_ended() {
    let pi = pi_or_skip!("a_turn_waits_for_its_task_and_the_model_is_told_how_it_ended");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.push_replies([
        tool(
            "task_start",
            json!({"command": "sleep 2; echo all-tests-passed", "title": "Tests"}),
        ),
        say("Started the tests; I will wait."),
        say("The tests passed."),
    ]);
    s.cp.input(1, MessageMode::Queue, "run the tests");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let started = s.cp.wait_event("task.started", |_| true).await;
    assert_eq!(started.turn_id, Some(turn));
    assert_eq!(started.data["title"], "Tests");
    assert_eq!(started.data["notify"], true);
    let task_id = started.data["task_id"].as_str().expect("id").to_owned();
    // The item of the tool call that started it.
    let item = unique(s.cp.events())
        .into_iter()
        .find(|e| e.event_type == "item.started" && e.data["item"]["tool"] == "task_start")
        .expect("the tool's item");
    assert_eq!(started.data["item_id"], item.data["item"]["id"]);
    assert_eq!(item.data["item"]["channel"], "shell");
    assert_eq!(item.data["item"]["title"], "sleep 2; echo all-tests-passed");
    // The tool's answer names the task and says not to poll.
    let requests = wait_requests(&s.cp, 2).await;
    let answer = last_text(&requests[1].body);
    assert!(
        answer.contains(&task_id) && answer.contains("do not poll"),
        "{answer}"
    );

    // The run waits: no turn.completed before the task ends.
    let ended = s.cp.wait_event("task.ended", |_| true).await;
    assert_eq!(ended.data["status"], "exited");
    assert_eq!(ended.data["exit_code"], 0);
    assert_eq!(ended.turn_id, Some(turn));
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    let events = unique(s.cp.events());
    let at_end = position(&events, |e| e.event_type == "task.ended").expect("ended");
    let at_done = position(&events, |e| e.event_type == "turn.completed").expect("done");
    assert!(at_end < at_done, "the turn completes after the task");
    assert_eq!(
        events.iter().filter(|e| e.event_type == "turn.started").count(),
        1,
        "one turn"
    );
    // The model's next request is the notice.
    let requests = s.cp.model_requests();
    assert_eq!(requests.len(), 3, "the notice, then the end");
    let notice = last_text(&requests[2].body);
    assert!(notice.starts_with(NOTICE), "{notice}");
    assert!(
        notice.contains(&task_id) && notice.contains("exited with code 0"),
        "{notice}"
    );
    assert!(notice.contains("all-tests-passed"), "{notice}");
    assert_eq!(
        requests[2].body["messages"]
            .as_array()
            .and_then(|m| m.last())
            .map(|m| &m["role"]),
        Some(&json!("user"))
    );
    // Told once: the extension's settle and the start of a run have nothing more.
    assert_eq!(
        request_texts(&s.cp).iter().filter(|t| t.contains(NOTICE)).count(),
        1,
        "only the last request carries it"
    );
    // The list in `status`.
    let status =
        s.cp.wait_status(|st| {
            st.tasks
                .iter()
                .any(|t| t.task_id == task_id && t.state == TaskState::Exited)
        })
        .await;
    assert_eq!(status.tasks.len(), 1);
    assert_eq!(status.tasks[0].exit_code, Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_ends_while_the_agent_works_is_told_with_the_next_tool_result() {
    let pi = pi_or_skip!("a_task_that_ends_while_the_agent_works_is_told_with_the_next_tool_result");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.push_replies([
        tool("task_start", json!({"command": "echo quick-one"})),
        tool("bash", json!({"command": "sleep 2; echo slept"})),
        say("Both done."),
    ]);
    s.cp.input(1, MessageMode::Queue, "work");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    let requests = s.cp.model_requests();
    assert_eq!(requests.len(), 3, "no extra request for the notice");
    // The task had ended before the bash command did: its notice comes with
    // that command's result (or the task's own, if it ended that fast).
    let texts: Vec<String> = requests.iter().map(|r| last_text(&r.body)).collect();
    let with = texts.iter().filter(|t| t.contains(NOTICE)).count();
    assert_eq!(with, 1, "{texts:?}");
    let notice = texts.iter().find(|t| t.contains(NOTICE)).expect("notice");
    assert!(
        notice.contains("quick-one") && notice.contains("exited with code 0"),
        "{notice}"
    );
    assert_eq!(
        request_texts(&s.cp).last().map(|t| t.matches(NOTICE).count()),
        Some(1),
        "given once"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_ends_between_turns_is_told_at_the_next_start_with_what_still_runs() {
    let pi = pi_or_skip!("a_task_that_ends_between_turns_is_told_at_the_next_start_with_what_still_runs");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.push_replies([
        tool(
            "task_start",
            json!({"command": "sleep 2; echo ended-between-turns", "notify": false}),
        ),
        tool("task_start", json!({"command": "sleep 300", "notify": false})),
        say("Servers started."),
    ]);
    s.cp.input(1, MessageMode::Queue, "start the servers");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    // `notify: false` holds no run: the turn completes while both run.
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    let started: Vec<DaemonEvent> = unique(s.cp.events())
        .into_iter()
        .filter(|e| e.event_type == "task.started")
        .collect();
    assert_eq!(started.len(), 2);
    assert!(started.iter().all(|e| e.data["notify"] == false));
    let first = started[0].data["task_id"].as_str().expect("id").to_owned();
    let second = started[1].data["task_id"].as_str().expect("id").to_owned();
    assert!(
        task_ended(&s.cp, &first).is_none(),
        "it was still running at the turn's end"
    );

    // It ends with no turn open: the event carries none, and is sent.
    let ended =
        s.cp.wait("the first task's end", |cp| task_ended(cp, &first))
            .await;
    assert_eq!(ended.turn_id, None);
    assert_eq!(ended.data["status"], "exited");

    // The next run starts with the notice and the list of what runs.
    let before = s.cp.model_requests().len();
    s.cp.input(2, MessageMode::Queue, "what happened?");
    let turn2 =
        s.cp.wait_event("turn.started", |e| e.turn_id != Some(turn))
            .await
            .turn_id
            .expect("turn");
    let done = completed(&s.cp, turn2).await;
    assert_eq!(done.data["status"], "completed");
    let requests = s.cp.model_requests();
    assert_eq!(requests.len(), before + 1);
    let body = &requests[before].body;
    let messages = body["messages"].as_array().expect("messages");
    let prompt = messages
        .iter()
        .rposition(|m| flatten(&m["content"]) == "what happened?")
        .expect("the prompt");
    let notice = flatten(&messages[prompt + 1]["content"]);
    assert!(notice.starts_with(NOTICE), "right after the prompt: {notice}");
    assert!(
        notice.contains(&first) && notice.contains("ended-between-turns"),
        "{notice}"
    );
    assert!(
        notice.contains("still running") && notice.contains(&second),
        "{notice}"
    );
    // The custom message is not taken for an input, nor for an item.
    assert_eq!(
        unique(s.cp.events())
            .iter()
            .filter(|e| e.turn_id == Some(turn2)
                && e.event_type == "item.completed"
                && e.data["item"]["kind"] == "user_message")
            .count(),
        0
    );
    let res =
        s.cp.wait_response(s.cp.request(ControlCall::TaskStop(TaskStop {
            task_id: second.clone(),
        })))
        .await;
    assert!(res.ok, "{res:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abort_during_the_wait_ends_the_turn_and_leaves_the_task_running() {
    let pi = pi_or_skip!("an_abort_during_the_wait_ends_the_turn_and_leaves_the_task_running");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.push_replies([
        tool("task_start", json!({"command": "sleep 300"})),
        say("Waiting for it."),
    ]);
    s.cp.input(1, MessageMode::Queue, "start it");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let task_id = s.cp.wait_event("task.started", |_| true).await.data["task_id"]
        .as_str()
        .expect("id")
        .to_owned();
    wait_log(&s, HOLDING, 1).await;
    // The wait keeps the turn open.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !unique(s.cp.events())
            .iter()
            .any(|e| e.event_type == "turn.completed"),
        "the turn waits"
    );
    let asked = Instant::now();
    s.cp.abort(1);
    let done = completed(&s.cp, turn).await;
    assert!(
        asked.elapsed() < Duration::from_secs(10),
        "promptly: {:?}",
        asked.elapsed()
    );
    assert_eq!(done.data["status"], "aborted");
    // The task runs on.
    assert!(task_ended(&s.cp, &task_id).is_none());
    // The next turn is told it runs, and does not wait for it: the abort
    // ended what it held.
    s.cp.push_replies([say("Hello again.")]);
    s.cp.input(2, MessageMode::Queue, "something else");
    let next =
        s.cp.wait_event("turn.started", |e| e.data["input_seqs"] == json!([2]))
            .await
            .turn_id
            .expect("turn");
    let asked = Instant::now();
    let done = completed(&s.cp, next).await;
    assert_eq!(done.data["status"], "completed");
    assert!(
        asked.elapsed() < Duration::from_secs(20),
        "no wait: {:?}",
        asked.elapsed()
    );
    assert_eq!(s.sb.log(1).matches(HOLDING).count(), 1, "one wait only");
    let last = request_texts(&s.cp).pop().unwrap_or_default();
    assert!(
        last.contains("Background tasks still running") && last.contains(&task_id),
        "{last}"
    );
    let listed =
        s.cp.wait_response(s.cp.request(ControlCall::TaskList(Default::default())))
            .await;
    assert!(listed.ok, "{listed:?}");
    let tasks = &listed.result.as_ref().expect("result")["tasks"];
    assert_eq!(tasks[0]["task_id"], task_id.as_str());
    assert_eq!(tasks[0]["state"], "running");
    // The user stops it.
    let res =
        s.cp.wait_response(s.cp.request(ControlCall::TaskStop(TaskStop {
            task_id: task_id.clone(),
        })))
        .await;
    assert!(res.ok, "{res:?}");
    let ended = s.cp.wait("its end", |cp| task_ended(cp, &task_id)).await;
    assert_eq!(ended.data["stopped_by"], "user");
    assert_eq!(ended.turn_id, None, "no turn is open");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_during_the_wait_runs_in_the_same_turn() {
    let pi = pi_or_skip!("a_message_during_the_wait_runs_in_the_same_turn");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.push_replies([
        tool("task_start", json!({"command": "sleep 300"})),
        say("Waiting for it."),
        say("Answering the new message."),
        say("It was stopped."),
    ]);
    s.cp.input(1, MessageMode::Queue, "start it");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let task_id = s.cp.wait_event("task.started", |_| true).await.data["task_id"]
        .as_str()
        .expect("id")
        .to_owned();
    wait_log(&s, HOLDING, 1).await;
    s.cp.input(2, MessageMode::Queue, "a second message");
    let requests = wait_requests(&s.cp, 3).await;
    assert_eq!(last_text(&requests[2].body), "a second message");
    // Consumed in the same turn.
    s.cp.wait_event("input.consumed", |e| {
        e.data["input_seq"] == 2 && e.turn_id == Some(turn)
    })
    .await;
    // The run waits again for the task; the user stops it, and the agent
    // is told.
    wait_log(&s, HOLDING, 2).await;
    let res =
        s.cp.wait_response(s.cp.request(ControlCall::TaskStop(TaskStop {
            task_id: task_id.clone(),
        })))
        .await;
    assert!(res.ok, "{res:?}");
    assert_eq!(res.result.as_ref().expect("result")["task"]["state"], "stopped");
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    let requests = s.cp.model_requests();
    assert_eq!(requests.len(), 4);
    let notice = last_text(&requests[3].body);
    assert!(
        notice.starts_with(NOTICE) && notice.contains("stopped by the user"),
        "{notice}"
    );
    assert_eq!(
        unique(s.cp.events())
            .iter()
            .filter(|e| e.event_type == "turn.started")
            .count(),
        1,
        "one turn"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_control_plane_lists_reads_and_stops_tasks() {
    let pi = pi_or_skip!("the_control_plane_lists_reads_and_stops_tasks");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    // The agent starts one; only the main agent's running `task_start`
    // call may.
    s.cp.push_replies([
        tool(
            "task_start",
            json!({"command": "seq 1 100; echo nanode-dummy-secret-shown; sleep 300", "title": "Counter", "notify": false}),
        ),
        say("Started the counter."),
    ]);
    s.cp.input(1, MessageMode::Queue, "start the counter");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let started = s.cp.wait_event("task.started", |_| true).await;
    assert_eq!(started.turn_id, Some(turn));
    assert_eq!(started.data["title"], "Counter");
    let task_id = started.data["task_id"].as_str().expect("id").to_owned();
    completed(&s.cp, turn).await;
    let answer = last_text(&s.cp.model_requests()[1].body);
    assert!(answer.contains(&format!("tasks/{task_id}.log")), "{answer}");
    let status =
        s.cp.wait_status(|st| st.tasks.iter().any(|t| t.task_id == task_id))
            .await;
    assert_eq!(status.tasks[0].state, TaskState::Running);

    let list =
        s.cp.wait_response(s.cp.request(ControlCall::TaskList(Default::default())))
            .await;
    assert!(list.ok, "{list:?}");
    assert_eq!(
        list.result.as_ref().expect("list")["tasks"][0]["title"],
        "Counter"
    );

    // Read the end until the output is all there.
    let until = Instant::now() + common::DEADLINE;
    let tail = loop {
        let res =
            s.cp.wait_response(s.cp.request(ControlCall::TaskRead(TaskRead {
                task_id: task_id.clone(),
                offset: None,
                limit: Some(40),
            })))
            .await;
        assert!(res.ok, "{res:?}");
        let result = res.result.expect("read");
        if result["text"].as_str().unwrap_or_default().contains("100\n") {
            break result;
        }
        assert!(Instant::now() < until, "{result}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(tail["state"], "running");
    assert!(tail["next_offset"] == tail["total_bytes"], "{tail}");
    let head =
        s.cp.wait_response(s.cp.request(ControlCall::TaskRead(TaskRead {
            task_id: task_id.clone(),
            offset: Some(0),
            limit: Some(6),
        })))
        .await;
    let head = head.result.expect("read");
    assert_eq!(head["text"], "1\n2\n3\n");
    assert_eq!(head["next_offset"], 6);
    let missing =
        s.cp.wait_response(s.cp.request(ControlCall::TaskRead(TaskRead {
            task_id: "t-nothere".to_owned(),
            offset: None,
            limit: None,
        })))
        .await;
    assert!(!missing.ok);
    assert_eq!(missing.error.expect("error").code.to_string(), "not_found");

    let stopped =
        s.cp.wait_response(s.cp.request(ControlCall::TaskStop(TaskStop {
            task_id: task_id.clone(),
        })))
        .await;
    assert!(stopped.ok, "{stopped:?}");
    assert_eq!(
        stopped.result.as_ref().expect("stopped")["task"]["state"],
        "stopped"
    );
    let ended = s.cp.wait("its end", |cp| task_ended(cp, &task_id)).await;
    assert_eq!(ended.data["status"], "stopped");
    assert_eq!(ended.data["stopped_by"], "user");
    assert_eq!(ended.turn_id, None);
    s.cp.wait_status(|st| {
        st.tasks
            .iter()
            .any(|t| t.task_id == task_id && t.state == TaskState::Stopped)
    })
    .await;
    // Again: answered as it is.
    let again =
        s.cp.wait_response(s.cp.request(ControlCall::TaskStop(TaskStop {
            task_id: task_id.clone(),
        })))
        .await;
    assert!(again.ok, "{again:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_the_agent_stops_gives_no_notice() {
    let pi = pi_or_skip!("a_task_the_agent_stops_gives_no_notice");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    // A first run starts it, without keeping the run open.
    s.cp.push_replies([
        tool(
            "task_start",
            json!({"command": "echo stop-me; sleep 300", "notify": false}),
        ),
        say("Started it."),
    ]);
    s.cp.input(1, MessageMode::Queue, "start it");
    let turn0 =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let started = s.cp.wait_event("task.started", |_| true).await;
    let task_id = started.data["task_id"].as_str().expect("id").to_owned();
    completed(&s.cp, turn0).await;
    s.cp.push_replies([tool("task_stop", json!({"task_id": task_id})), say("Stopped it.")]);
    s.cp.input(2, MessageMode::Queue, "stop it");
    let turn =
        s.cp.wait_event("turn.started", |e| e.turn_id != Some(turn0))
            .await
            .turn_id
            .expect("turn");
    let done = completed(&s.cp, turn).await;
    assert_eq!(done.data["status"], "completed");
    let ended = s.cp.wait("its end", |cp| task_ended(cp, &task_id)).await;
    assert_eq!(ended.data["stopped_by"], "agent");
    let requests = s.cp.model_requests();
    assert_eq!(requests.len(), 4, "no wait, no notice");
    let answer = last_text(&requests[3].body);
    assert!(
        answer.contains("was stopped by you") && answer.contains("stop-me"),
        "{answer}"
    );
    // The run started with it in the list of running tasks; its end is
    // told by the tool's answer alone.
    let texts = request_texts(&s.cp);
    assert!(
        texts[2].contains(NOTICE) && texts[2].contains(&format!("- {task_id} ")),
        "{texts:#?}"
    );
    let end = format!("Background task {task_id} (");
    assert!(!texts.iter().any(|t| t.contains(&end)), "{texts:#?}");
    // Nor at the start of the next run.
    s.cp.input(3, MessageMode::Queue, "anything else?");
    let turn2 =
        s.cp.wait_event("turn.started", |e| {
            e.turn_id != Some(turn) && e.turn_id != Some(turn0)
        })
        .await
        .turn_id
        .expect("turn");
    completed(&s.cp, turn2).await;
    let requests = s.cp.model_requests();
    assert_eq!(requests.len(), 5);
    let last = last_text(&requests[4].body);
    assert_eq!(last, "anything else?", "nothing to tell, nothing running");
}

// ---- As the agent user --------------------------------------------------------

/// The agent user's settings: `nobody` when the tests run as root, nothing
/// otherwise. `None` when the tests run as root and there is no `nobody`.
fn agent_user() -> Option<Vec<(&'static str, &'static str)>> {
    if !nix::unistd::Uid::effective().is_root() {
        return Some(Vec::new());
    }
    match nix::unistd::User::from_name("nobody") {
        Ok(Some(_)) => Some(vec![("NANODE_AGENT_USER", "nobody")]),
        _ => None,
    }
}

/// The processes whose command line is exactly `args`.
fn running(args: &str) -> Vec<i32> {
    common::processes()
        .into_iter()
        .map(|(pid, ..)| pid)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .map(|c| String::from_utf8_lossy(&c).replace('\0', " ").trim() == args)
                .unwrap_or(false)
        })
        .collect()
}

fn uid_of(pid: i32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|l| l.split_whitespace().next())
        .and_then(|u| u.parse().ok())
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_run_as_the_agent_outlive_idle_threads_and_a_new_daemon_reports_them_lost() {
    use std::os::unix::fs::PermissionsExt;
    let test = "tasks_run_as_the_agent_outlive_idle_threads_and_a_new_daemon_reports_them_lost";
    let pi = pi_or_skip!(test);
    let Some(env) = agent_user() else {
        eprintln!("SKIPPED {test}: the tests run as root and there is no user nobody");
        return;
    };
    let mut sb = common::Sandbox::new(pi);
    let cp = Cp::start(&sb.git_root).await;
    sb.write_boot(&cp, "tok-boot-1");
    std::fs::create_dir_all(&sb.workspace).expect("workspace");
    std::fs::set_permissions(&sb.workspace, std::fs::Permissions::from_mode(0o777)).expect("mode");
    let mut daemon = sb.spawn(&env);
    cp.wait_status(|s| s.harness == nanode_proto::daemon::HarnessStatus::Running)
        .await;
    // Only the main agent's running `task_start` call may start one.
    cp.push_replies([
        tool(
            "task_start",
            json!({"command": "sleep 4170021 & echo up; wait", "notify": false}),
        ),
        say("Started it."),
    ]);
    cp.input(1, MessageMode::Queue, "start it");
    let started = cp.wait_event("task.started", |_| true).await;
    let task_id = started.data["task_id"].as_str().expect("id").to_owned();
    let turn = started.turn_id.expect("in the turn");
    completed(&cp, turn).await;
    let sleep = cp
        .wait("the task's sleep", |_| running("sleep 4170021").first().copied())
        .await;
    if let Some(user) = nix::unistd::User::from_name("nobody").ok().flatten()
        && nix::unistd::Uid::effective().is_root()
    {
        assert_eq!(uid_of(sleep), Some(user.uid.as_raw()), "the agent user's");
    }
    // The runtime's blocking threads end after ten idle seconds; a task
    // started from one would die with it (`--pdeathsig`).
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert!(task_ended(&cp, &task_id).is_none(), "it runs on");
    assert!(!running("sleep 4170021").is_empty());

    // Killed outright: the task's shell dies with it (as the agent user,
    // with the thread that started it), what it started does not.
    kill(Pid::from_raw(daemon.pid), Signal::SIGKILL).expect("kill");
    let _ = daemon.child.wait().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !running("sleep 4170021").is_empty(),
        "the orphan outlives the daemon"
    );
    let before = cp.connections();
    daemon = sb.spawn(&env);
    cp.wait("the second daemon", |cp| {
        (cp.connections() > before).then_some(())
    })
    .await;
    cp.wait("the leftovers to be ended", |_| {
        running("sleep 4170021").is_empty().then_some(())
    })
    .await;
    let lost = cp
        .wait("the lost task", |cp| {
            cp.events().into_iter().find(|e| {
                e.event_type == "task.ended"
                    && e.data["task_id"] == task_id.as_str()
                    && e.data["status"] == "lost"
            })
        })
        .await;
    assert_eq!(lost.turn_id, None);
    cp.wait_status(|s| {
        s.tasks
            .iter()
            .any(|t| t.task_id == task_id && t.state == TaskState::Lost)
    })
    .await;
    // The agent is told at its next tool result or run.
    let notes = local_call(&sb.socket(), "notes.take", json!({"at": "tool", "record": false})).await;
    let text = notes["result"]["text"].as_str().unwrap_or_default();
    assert!(
        text.starts_with(NOTICE) && text.contains(&task_id) && text.contains("is gone"),
        "{notes}"
    );

    // A shutdown ends what runs.
    cp.push_replies([
        tool("task_start", json!({"command": "sleep 4170022", "notify": false})),
        say("Started it."),
    ]);
    cp.input(2, MessageMode::Queue, "start another");
    cp.wait("the second sleep", |_| running("sleep 4170022").first().copied())
        .await;
    cp.request(ControlCall::Shutdown(nanode_proto::daemon::Shutdown {
        reason: "test".to_owned(),
    }));
    let _ = tokio::time::timeout(common::DEADLINE, daemon.child.wait()).await;
    assert!(running("sleep 4170022").is_empty(), "ended by the shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_ended_by_a_shutdown_is_reported_before_the_connection_closes() {
    let pi = pi_or_skip!("a_task_ended_by_a_shutdown_is_reported_before_the_connection_closes");
    let mut s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.push_replies([
        tool("task_start", json!({"command": "sleep 4170023", "notify": false})),
        say("Started it."),
    ]);
    s.cp.input(1, MessageMode::Queue, "start it");
    let started = s.cp.wait_event("task.started", |_| true).await;
    let task_id = started.data["task_id"].as_str().expect("id").to_owned();
    completed(&s.cp, started.turn_id.expect("in the turn")).await;

    s.cp.request(ControlCall::Shutdown(nanode_proto::daemon::Shutdown {
        reason: "test".to_owned(),
    }));
    tokio::time::timeout(common::DEADLINE, s.daemon.child.wait())
        .await
        .expect("the daemon exits")
        .expect("its status");

    let ended = s.cp.wait("the task's end", |cp| task_ended(cp, &task_id)).await;
    assert_eq!(ended.data["status"], "stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_in_a_tasks_command_does_not_leave_the_machine() {
    const VALUE: &str = "nanode-dummy-task-secret-value";
    let pi = pi_or_skip!("a_secret_in_a_tasks_command_does_not_leave_the_machine");
    let mut sb = Sandbox::new(pi);
    let cp = Cp::start(&sb.git_root).await;
    cp.set_secrets(Some(&[("TASK_TOKEN", VALUE)]));
    sb.write_boot(&cp, "tok-boot-1");
    let daemon = sb.spawn(&[ROOT_AGENT]);
    cp.wait_status(|s| s.harness == nanode_proto::daemon::HarnessStatus::Running)
        .await;
    let s = Setup { cp, sb, daemon };
    s.cp.push_replies([
        tool(
            "task_start",
            json!({
                "command": format!("echo {VALUE}; sleep 300"),
                "title": format!("uses {VALUE}"),
                "notify": false,
            }),
        ),
        say("Started."),
    ]);
    s.cp.input(1, MessageMode::Queue, "start it");
    let started = s.cp.wait_event("task.started", |_| true).await;
    let task_id = started.data["task_id"].as_str().expect("id").to_owned();
    let redacted = "[redacted:TASK_TOKEN]";
    assert_eq!(started.data["command"], format!("echo {redacted}; sleep 300"));
    assert_eq!(started.data["title"], format!("uses {redacted}"));
    let status =
        s.cp.wait_status(|st| st.tasks.iter().any(|t| t.task_id == task_id))
            .await;
    let task = status.tasks.iter().find(|t| t.task_id == task_id).expect("task");
    assert_eq!(task.command, format!("echo {redacted}; sleep 300"));
    assert_eq!(task.title, format!("uses {redacted}"));
    let list =
        s.cp.wait_response(s.cp.request(ControlCall::TaskList(Default::default())))
            .await;
    let list = serde_json::to_string(&list.result).expect("json");
    assert!(list.contains(redacted) && !list.contains(VALUE), "{list}");
    let stopped =
        s.cp.wait_response(s.cp.request(ControlCall::TaskStop(TaskStop {
            task_id: task_id.clone(),
        })))
        .await;
    assert!(stopped.ok, "{stopped:?}");
    let stopped = serde_json::to_string(&stopped.result).expect("json");
    assert!(
        stopped.contains(redacted) && !stopped.contains(VALUE),
        "{stopped}"
    );
    s.cp.wait("its end", |cp| task_ended(cp, &task_id)).await;
    for status in s.cp.statuses() {
        let text = serde_json::to_string(&status.tasks).expect("json");
        assert!(!text.contains(VALUE), "{text}");
    }
    for event in s.cp.events() {
        assert!(!event.data.to_string().contains(VALUE), "{event:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_turns_task_events_come_again_without_the_turn() {
    let pi = pi_or_skip!("a_closed_turns_task_events_come_again_without_the_turn");
    let s = Setup::start(pi, false, &[ROOT_AGENT]).await;
    s.cp.push_replies([
        tool("task_start", json!({"command": "sleep 300"})),
        say("Waiting for it."),
    ]);
    // Nothing of the turn is taken before the control plane closes it.
    s.cp.set_auto_ack(false);
    s.cp.input(1, MessageMode::Queue, "start it");
    let open =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    let started = s.cp.wait_event("task.started", |_| true).await;
    assert_eq!(started.turn_id, Some(open));
    let task_id = started.data["task_id"].as_str().expect("id").to_owned();
    wait_log(&s, HOLDING, 1).await;
    s.cp.set_next_welcome(NextWelcome {
        closed_turn_id: Some(open),
        ..NextWelcome::default()
    });
    s.cp.close(1001);
    s.cp.wait("a second connection", |cp| (cp.connections() == 2).then_some(()))
        .await;
    s.cp.set_auto_ack(true);
    s.cp.wait_status(|st| st.turn_id.is_none()).await;
    // The user stops the task: its end comes, with no turn.
    let res =
        s.cp.wait_response(s.cp.request(ControlCall::TaskStop(TaskStop {
            task_id: task_id.clone(),
        })))
        .await;
    assert!(res.ok, "{res:?}");
    let after =
        s.cp.wait("the task's events again", |cp| {
            let after = cp.events_on(2);
            after
                .iter()
                .any(|e| e.event_type == "task.ended" && e.data["task_id"] == task_id.as_str())
                .then_some(after)
        })
        .await;
    assert!(
        after.iter().all(|e| e.turn_id != Some(open)),
        "no event of the closed turn: {after:#?}"
    );
    assert!(
        after.iter().any(|e| e.event_type == "task.started"
            && e.data["task_id"] == task_id.as_str()
            && e.turn_id.is_none()),
        "its start comes again, without the turn: {after:#?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_from_a_machine_that_is_gone_is_reported_lost_and_told() {
    let pi = pi_or_skip!("a_task_from_a_machine_that_is_gone_is_reported_lost_and_told");
    let mut sb = Sandbox::new(pi);
    // A capsule's `running_tasks`, as a restore leaves them in
    // `state.json`; no registry: this machine never ran it.
    let state = json!({
        "last_input_seq": 0,
        "running_tasks": [{
            "task_id": "t-gone22",
            "title": "Dev server",
            "command": "npm run dev",
            "notify": false,
            "started_at": "2026-12-01T10:00:00.000Z",
        }],
    });
    std::fs::create_dir_all(&sb.home).expect("home");
    std::fs::write(sb.home.join("state.json"), state.to_string()).expect("state");
    let cp = Cp::start(&sb.git_root).await;
    sb.write_boot(&cp, "tok-boot-1");
    let daemon = sb.spawn(&[ROOT_AGENT]);
    cp.wait_status(|s| s.harness == nanode_proto::daemon::HarnessStatus::Running)
        .await;
    let s = Setup { cp, sb, daemon };
    let ended = s.cp.wait("its end", |cp| task_ended(cp, "t-gone22")).await;
    assert_eq!(ended.data["status"], "lost");
    assert_eq!(ended.turn_id, None);
    let list =
        s.cp.wait_response(s.cp.request(ControlCall::TaskList(Default::default())))
            .await;
    let tasks = &list.result.as_ref().expect("list")["tasks"];
    assert_eq!(tasks[0]["task_id"], "t-gone22");
    assert_eq!(tasks[0]["state"], "lost");
    assert_eq!(tasks[0]["title"], "Dev server");
    // Not listed as running any more.
    let saved: Value =
        serde_json::from_slice(&std::fs::read(s.sb.home.join("state.json")).expect("state")).expect("json");
    assert!(saved.get("running_tasks").is_none(), "{saved}");

    // The agent is told at its next run, and task_output says the same.
    s.cp.push_replies([
        tool("task_output", json!({"task_id": "t-gone22"})),
        say("It is gone; I will start it again if needed."),
    ]);
    s.cp.input(1, MessageMode::Queue, "how is the server?");
    let turn =
        s.cp.wait_event("turn.started", |_| true)
            .await
            .turn_id
            .expect("turn");
    completed(&s.cp, turn).await;
    let texts = request_texts(&s.cp);
    assert!(
        texts[0].contains(NOTICE)
            && texts[0].contains("t-gone22")
            && texts[0].contains("the machine it ran on was replaced while this thread slept"),
        "{}",
        texts[0]
    );
    let answer = last_text(&s.cp.model_requests()[1].body);
    assert!(answer.contains("Its output is gone"), "{answer}");
    assert_eq!(
        unique(s.cp.events())
            .iter()
            .filter(|e| e.event_type == "task.ended")
            .count(),
        1,
        "reported once"
    );
}
