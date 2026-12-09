//! Background work end to end (decision 0026; harness-pi.md, "Background
//! tasks", "Subagents" and "Starting a thread"; client-protocol.md, the task
//! routes, `caught_up.tasks` and `parent_thread_id`; events.md,
//! `task.started`, `task.ended`, `thread.spawned` and `agent_id`).
//!
//! Fake-only: every vendor is a fake (the model, Supabase Auth, GitHub, S3,
//! APNs); Postgres, the control plane, `nanoded`, Pi and git are real, the
//! sandbox provider is the local one, and the client is the real `nanode`
//! binary. The model is scripted through the prompt; a subagent's or a new
//! thread's own script travels inside the JSON input of the tool call that
//! starts it, and runs from its step 1 there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use nanode_e2e::{Output, Running, StoredEvent, System, system_or_skip};
use nanode_fakes::anthropic::{RecordedCall, script};
use serde_json::{Value, json};
use uuid::Uuid;

/// The longest a whole scripted turn may take, start-up included. Each
/// takes seconds; this only stops a broken run from hanging.
const TURN_LIMIT: Duration = Duration::from_secs(120);
/// The longest one step (a client command, an event the system owes) may
/// take on a loaded machine.
const STEP_LIMIT: Duration = Duration::from_secs(30);
/// The longest a thread may take to reach a state once it is due.
const STATE_LIMIT: Duration = Duration::from_secs(60);
/// How long a process that was ended may take to be gone.
const GONE_LIMIT: Duration = Duration::from_secs(20);
/// How long the tests watch for something that must not happen.
const QUIET_WINDOW: Duration = Duration::from_secs(3);

const REPO: &str = "acme/web";

/// The first line of every notice the agent is given (harness-pi.md,
/// Background tasks, Notices).
const NOTICE: &str = "[Nanode notice: automated, not a message from the user]";
/// What a subagent is told when it calls a tool it may not use.
const NOT_FOR_CHILD: &str = "Not available to a subagent: report back to the main agent.";
/// The first line of a fresh subagent's message.
const SUBAGENT: &str = "[Nanode: you are a subagent]";
/// The first line of a fork's message.
const FORK: &str = "[Nanode: you are a fork]";
/// The start of a failed subagent's result.
const NO_FINAL_MESSAGE: &str = "The subagent ended without a final message";

/// Intervals long enough that nothing sleeps while a test looks.
const AWAKE: (u64, u64) = (600, 3600);

// ---- Building prompts --------------------------------------------------

/// A `tool:` directive: one line, whatever `input` holds (a nested script's
/// newlines are escaped in the JSON).
fn tool(name: &str, input: Value) -> String {
    format!("tool: {name} {input}")
}

/// A message: `intro`, a blank line and a script of `steps`.
fn job(intro: &str, steps: &[&str]) -> String {
    format!("{intro}\n\n{}", script(steps))
}

// ---- Driving the client ------------------------------------------------

/// The thread named by the first event a `nanode … --json` printed.
fn thread_of(out: &Output) -> Uuid {
    out.records()
        .ops("event")
        .first()
        .and_then(|r| r["event"]["thread_id"].as_str())
        .and_then(|t| Uuid::parse_str(t).ok())
        .unwrap_or_else(|| panic!("an event names its thread:\n{}", out.stdout()))
}

/// `nanode run --repo acme/web <args> --json <prompt>` to the end of its
/// turn, which must complete; returns the thread and the output.
async fn run_turn_with(sys: &System, args: &[&str], prompt: &str) -> (Uuid, Output) {
    let mut all = vec!["run", "--repo", REPO];
    all.extend_from_slice(args);
    all.extend(["--json", prompt]);
    let out = sys.run_nanode(&sys.device, &all, TURN_LIMIT).await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    (thread_of(&out), out)
}

/// `nanode run` with `prompt` on `acme/web`, to the end of its turn.
async fn run_turn(sys: &System, prompt: &str) -> (Uuid, Output) {
    run_turn_with(sys, &[], prompt).await
}

/// Starts `nanode run` with `prompt` and returns the thread once its first
/// event arrived, with the command still following the turn.
async fn start_run(sys: &System, prompt: &str) -> (Uuid, Running) {
    let mut run = sys.spawn_nanode(&sys.device, &["run", "--repo", REPO, "--json", prompt]);
    let first = run
        .wait_for(TURN_LIMIT, "the thread's first event", |r| r["op"] == "event")
        .await;
    let thread = first["event"]["thread_id"]
        .as_str()
        .and_then(|t| Uuid::parse_str(t).ok())
        .expect("an event names its thread");
    (thread, run)
}

/// `nanode <args> --json`, which must succeed; its first record.
async fn nanode_ok(sys: &System, args: &[&str]) -> Value {
    let mut all = args.to_vec();
    all.push("--json");
    let out = sys.run_nanode(&sys.device, &all, STEP_LIMIT).await;
    assert_eq!(
        out.code(),
        0,
        "nanode {args:?}: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    out.records()
        .0
        .first()
        .cloned()
        .unwrap_or_else(|| panic!("nanode {args:?} printed a record: {}", out.stdout()))
}

/// `nanode send`; returns the message's `seq`.
async fn send(sys: &System, thread: Uuid, text: &str) -> i64 {
    let sent = nanode_ok(sys, &["send", &thread.to_string(), text]).await;
    sent["seq"].as_i64().expect("send prints its seq")
}

/// The `turn.started` the input at `seq` started.
async fn turn_started_by(sys: &System, thread: Uuid, seq: i64, limit: Duration) -> StoredEvent {
    sys.wait_stored_event(thread, limit, "the message's turn.started", |e| {
        e.event_type == "turn.started"
            && e.data["input_seqs"]
                .as_array()
                .is_some_and(|s| s.contains(&Value::from(seq)))
    })
    .await
}

/// The `turn.completed` of `turn`.
async fn turn_completed(sys: &System, thread: Uuid, turn: Option<Uuid>, limit: Duration) -> StoredEvent {
    sys.wait_stored_event(thread, limit, "the turn's turn.completed", |e| {
        e.event_type == "turn.completed" && e.turn_id == turn
    })
    .await
}

/// Sends `text` and waits for the end of the turn it starts (at most
/// `limit` from the send); returns that turn's events.
async fn send_turn(sys: &System, thread: Uuid, text: &str, limit: Duration) -> Vec<StoredEvent> {
    let seq = send(sys, thread, text).await;
    let started = turn_started_by(sys, thread, seq, limit).await;
    turn_completed(sys, thread, started.turn_id, limit).await;
    sys.stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.turn_id == started.turn_id)
        .collect()
}

/// `nanode tasks <thread> --json`: the list.
async fn tasks_list(sys: &System, thread: Uuid) -> Vec<Value> {
    let list = nanode_ok(sys, &["tasks", &thread.to_string()]).await;
    list["tasks"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| panic!("a task list: {list}"))
}

/// The task `task_id` in `list`.
fn task_in<'a>(list: &'a [Value], task_id: &str) -> Option<&'a Value> {
    list.iter().find(|t| t["task_id"] == task_id)
}

/// `nanode task output <thread> <task> [--offset] [--limit] --json`.
async fn task_output(
    sys: &System,
    thread: Uuid,
    task_id: &str,
    offset: Option<u64>,
    limit: Option<u64>,
) -> Value {
    let thread = thread.to_string();
    let (offset, limit) = (offset.map(|o| o.to_string()), limit.map(|l| l.to_string()));
    let mut args = vec!["task", "output", thread.as_str(), task_id];
    if let Some(o) = &offset {
        args.extend(["--offset", o.as_str()]);
    }
    if let Some(l) = &limit {
        args.extend(["--limit", l.as_str()]);
    }
    nanode_ok(sys, &args).await
}

/// Waits until the task's log holds `needle`; returns the log read whole.
async fn wait_output(sys: &System, thread: Uuid, task_id: &str, needle: &str) -> Value {
    let deadline = Instant::now() + STEP_LIMIT;
    loop {
        let out = task_output(sys, thread, task_id, Some(0), None).await;
        if out["text"].as_str().is_some_and(|t| t.contains(needle)) {
            return out;
        }
        assert!(
            Instant::now() < deadline,
            "task {task_id}'s output never held {needle:?}: {out}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Subscribes a fresh client socket to the thread and returns its
/// `caught_up`.
async fn caught_up(sys: &System, thread: Uuid) -> Value {
    let socket = sys.socket(Uuid::new_v4()).await;
    socket
        .send(json!({ "op": "subscribe", "thread_id": thread }))
        .await
        .expect("subscribing");
    let id = thread.to_string();
    let message = socket
        .wait_for(STEP_LIMIT, "caught_up", |m| {
            m["op"] == "caught_up" && m["thread_id"] == id.as_str()
        })
        .await
        .expect("caught_up");
    socket.close().await;
    message
}

// ---- Reading the log ---------------------------------------------------

/// The one event of `event_type`; panics unless there is exactly one.
fn only<'a>(events: &'a [StoredEvent], event_type: &str) -> &'a StoredEvent {
    let found: Vec<&StoredEvent> = events.iter().filter(|e| e.event_type == event_type).collect();
    assert_eq!(found.len(), 1, "one {event_type}: {found:#?}");
    found[0]
}

/// The events of `event_type`.
fn all_of<'a>(events: &'a [StoredEvent], event_type: &str) -> Vec<&'a StoredEvent> {
    events.iter().filter(|e| e.event_type == event_type).collect()
}

/// The completed items, as `item.completed` carries them.
fn completed_items(events: &[StoredEvent]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e.event_type == "item.completed")
        .map(|e| e.data["item"].clone())
        .collect()
}

/// The completed tool calls of `tool`.
fn tool_items(events: &[StoredEvent], tool: &str) -> Vec<Value> {
    completed_items(events)
        .into_iter()
        .filter(|i| i["kind"] == "tool_call" && i["tool"] == tool)
        .collect()
}

/// The one completed tool call of `tool`.
fn one_tool_item(events: &[StoredEvent], tool: &str) -> Value {
    let items = tool_items(events, tool);
    assert_eq!(items.len(), 1, "one {tool} item: {items:#?}");
    items[0].clone()
}

/// The agent's completed messages: `(seq, text)`.
fn agent_messages(events: &[StoredEvent]) -> Vec<(i64, String)> {
    events
        .iter()
        .filter(|e| e.event_type == "item.completed" && e.data["item"]["kind"] == "agent_message")
        .map(|e| (e.seq, e.data["item"]["text"].as_str().unwrap_or("").to_owned()))
        .collect()
}

/// The agent's completed messages' texts.
fn agent_texts(events: &[StoredEvent]) -> Vec<String> {
    agent_messages(events).into_iter().map(|(_, t)| t).collect()
}

/// An item's output text.
fn output_of(item: &Value) -> &str {
    item["output"]["text"].as_str().unwrap_or("")
}

/// When each of the thread's events was stored, by `seq`.
async fn event_times(sys: &System, thread: Uuid) -> BTreeMap<i64, DateTime<Utc>> {
    sqlx::query_as::<_, (i64, DateTime<Utc>)>("SELECT seq, ts FROM events WHERE thread_id = $1")
        .bind(thread)
        .fetch_all(&sys.db.pool)
        .await
        .expect("reading event times")
        .into_iter()
        .collect()
}

/// The model rows of the usage ledger for one turn.
async fn ledger_model_rows(sys: &System, thread: Uuid, turn: Option<Uuid>) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM usage_ledger WHERE thread_id = $1 AND turn_id = $2 AND kind = 'model'",
    )
    .bind(thread)
    .bind(turn)
    .fetch_one(&sys.db.pool)
    .await
    .expect("counting ledger rows")
}

/// The thread as `nanode threads --json` lists it.
async fn listed_thread(sys: &System, thread: Uuid) -> Value {
    let list = nanode_ok(sys, &["threads"]).await;
    list["threads"]
        .as_array()
        .and_then(|ts| ts.iter().find(|t| t["id"] == thread.to_string().as_str()))
        .cloned()
        .unwrap_or_else(|| panic!("thread {thread} is listed: {list}"))
}

// ---- The model's side --------------------------------------------------

/// The request's messages as JSON text.
fn messages_of(call: &RecordedCall) -> String {
    call.body["messages"].to_string()
}

/// The request's last message as JSON text.
fn last_message(call: &RecordedCall) -> String {
    call.body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .map(Value::to_string)
        .unwrap_or_default()
}

/// Whether a subagent (fresh or fork) made the request.
fn is_child_call(call: &RecordedCall) -> bool {
    let text = messages_of(call);
    text.contains(SUBAGENT) || text.contains(FORK)
}

/// The main agents' model calls (no subagent's), in order.
fn main_calls(sys: &System) -> Vec<RecordedCall> {
    sys.anthropic
        .message_calls()
        .into_iter()
        .filter(|c| !is_child_call(c))
        .collect()
}

fn occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

// ---- Processes ---------------------------------------------------------

/// A number of six digits, new each time, that makes a test's commands
/// unique on the machine (other runs of these tests may be running).
fn nonce() -> u32 {
    100_000 + (Uuid::new_v4().as_u128() % 900_000) as u32
}

/// Every process whose command line holds `needle`, as `pid: command`.
fn processes_with(needle: &str) -> Vec<String> {
    let me = std::process::id();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            if pid == me {
                return None;
            }
            let raw = std::fs::read(e.path().join("cmdline")).ok()?;
            let command = String::from_utf8_lossy(&raw).replace('\0', " ");
            command.contains(needle).then(|| format!("{pid}: {command}"))
        })
        .collect()
}

/// The process whose command line holds `needle` and whose parent's does
/// not: a task's shell, not the children it forks.
fn task_root_pid(needle: &str) -> Option<u32> {
    let pids: Vec<u32> = processes_with(needle)
        .iter()
        .filter_map(|p| p.split(':').next()?.parse().ok())
        .collect();
    let roots: Vec<u32> = pids
        .iter()
        .copied()
        .filter(|pid| {
            stat_field(*pid, 1)
                .and_then(|p| p.parse().ok())
                .is_none_or(|parent: u32| !pids.contains(&parent))
        })
        .collect();
    assert!(roots.len() <= 1, "one process runs {needle:?}: {roots:?}");
    roots.first().copied()
}

/// Field `n` (0 = the state) after the command name of `/proc/<pid>/stat`.
fn stat_field(pid: u32, n: usize) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(n).map(str::to_owned)
}

/// The process's state letter (`R`, `S`, `T`, …).
fn process_state(pid: u32) -> Option<char> {
    stat_field(pid, 0).and_then(|s| s.chars().next())
}

/// Waits until no process's command line holds `needle`.
async fn wait_gone(needle: &str, what: &str) {
    let deadline = Instant::now() + GONE_LIMIT;
    loop {
        let left = processes_with(needle);
        if left.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what} still runs after {GONE_LIMIT:?}: {left:#?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Waits until a process runs `command` (its command line ends with it:
/// the command itself, or a shell running it), not merely names it.
async fn wait_running(command: &str, what: &str) {
    let deadline = Instant::now() + STEP_LIMIT;
    while !processes_with(command)
        .iter()
        .any(|p| p.trim_end().ends_with(command))
    {
        assert!(Instant::now() < deadline, "{what} never ran");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The machine's subagent session directory.
async fn pi_agents_dir(sys: &System, thread: Uuid) -> PathBuf {
    let machine = sys.only_machine(thread).await;
    sys.machine_dir(&machine).join("var/lib/nanode/pi-agents")
}

/// Waits until no subagent of the machine runs and its session directory
/// is empty.
async fn wait_no_children(dir: &Path) {
    wait_gone(&dir.display().to_string(), "a subagent's Pi").await;
    let deadline = Instant::now() + GONE_LIMIT;
    loop {
        let left: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|e| e.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default();
        if left.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "subagent sessions are left: {left:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// ---- Background tasks --------------------------------------------------

/// A task started with `notify` keeps the turn open until it ends; the
/// agent is then told, in one more model request whose last message is the
/// notice, and the turn completes after that.
#[tokio::test(flavor = "multi_thread")]
async fn a_notify_task_holds_the_turn_and_the_agent_is_told() {
    let sys = system_or_skip!("a_notify_task_holds_the_turn_and_the_agent_is_told");
    // The marker is computed, so it is in the task's output and not in its
    // command.
    let prompt = job(
        "Run the marker task and tell me how it went.",
        &[
            &tool(
                "task_start",
                json!({"command": "echo MARK-$((4000+321)); sleep 2; exit 3", "title": "Marker"}),
            ),
            "say: Waiting for the marker task.",
            "recall: MARK-4321",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let turn = done.turn_id;

    let item = one_tool_item(&events, "task_start");
    let started = only(&events, "task.started");
    assert_eq!(started.data["item_id"], item["id"], "{}", started.data);
    assert_eq!(started.data["notify"], true);
    assert_eq!(started.data["title"], "Marker");
    assert_eq!(started.turn_id, turn, "the open turn's");
    let ended = only(&events, "task.ended");
    assert_eq!(ended.data["task_id"], started.data["task_id"]);
    assert_eq!(ended.data["status"], "exited", "{}", ended.data);
    assert_eq!(ended.data["exit_code"], 3);
    let ran = ended.data["duration_ms"].as_u64().expect("duration_ms");
    assert!(ran >= 2000, "the task ran its 2 s: {ran} ms");
    assert_eq!(ended.turn_id, turn, "it ended while the turn was held");

    // The run would have ended after its second message; the turn stayed
    // open, and the agent spoke again once told.
    let messages = agent_messages(&events);
    let texts: Vec<&str> = messages.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(
        texts,
        ["Waiting for the marker task.", "recall \"MARK-4321\": yes"],
        "the agent saw the task's output"
    );
    assert!(
        ended.seq < messages[1].0 && messages[1].0 < done.seq,
        "task.ended ({}), then the second message ({}), then turn.completed ({})",
        ended.seq,
        messages[1].0,
        done.seq
    );
    let took = done.data["duration_ms"].as_u64().expect("the turn's duration_ms");
    assert!(
        took >= ran,
        "the turn ({took} ms) covers the task's run ({ran} ms)"
    );
    eprintln!("held turn: {took} ms for a task of {ran} ms");

    // Three model calls: the third answers the notice, its last message.
    let calls = sys.anthropic.message_calls();
    assert_eq!(
        calls.iter().map(|c| c.step).collect::<Vec<_>>(),
        [Some(1), Some(2), Some(3)],
        "one call per step"
    );
    for call in &calls[..2] {
        assert!(
            !messages_of(call).contains(NOTICE),
            "no notice before the task ended"
        );
    }
    let notice = last_message(&calls[2]);
    for needle in [
        NOTICE,
        "exited with code 3",
        "MARK-4321",
        started.data["task_id"].as_str().unwrap_or("?"),
    ] {
        assert!(notice.contains(needle), "the notice holds {needle:?}: {notice}");
    }
    sys.stop().await;
}

/// A task started with `notify: false` holds no turn. The client lists it,
/// reads its output by pages and stops it; it ends `stopped` by `user`, and
/// no turn opens for that. The agent hears of it at its next run.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_without_notify_does_not_hold_and_the_client_lists_reads_and_stops_it() {
    let sys = system_or_skip!("a_task_without_notify_does_not_hold_and_the_client_lists_reads_and_stops_it");
    let printer = format!("seq 1 9{}", nonce());
    let command = format!("for i in $({printer}); do echo line-$i; sleep 0.05; done");
    let prompt = job(
        "Start the line printer.",
        &[
            &tool(
                "task_start",
                json!({"command": command, "notify": false, "title": "Line printer"}),
            ),
            "say: The line printer is running.",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let item = one_tool_item(&events, "task_start");
    let started = only(&events, "task.started");
    assert_eq!(started.data["notify"], false);
    assert_eq!(started.data["item_id"], item["id"]);
    assert_eq!(started.turn_id, done.turn_id, "started in the open turn");
    assert_eq!(started.data["command"], command.as_str());
    assert!(
        all_of(&events, "task.ended").is_empty(),
        "the turn completed while the task runs"
    );
    let task_id = started.data["task_id"].as_str().expect("task_id").to_owned();
    assert!(!processes_with(&printer).is_empty(), "the task runs");

    // The list.
    let list = tasks_list(&sys, thread).await;
    let info = task_in(&list, &task_id).unwrap_or_else(|| panic!("listed: {list:?}"));
    assert_eq!(info["state"], "running", "{info}");
    assert_eq!(info["notify"], false);
    assert_eq!(info["title"], "Line printer");
    assert_eq!(info["command"], command.as_str());
    assert!(info["started_at"].is_string(), "{info}");

    // Its output, by pages: bytes count, and each page starts where the
    // last ended.
    let full: String = (1..=20).map(|i| format!("line-{i}\n")).collect();
    let deadline = Instant::now() + STEP_LIMIT;
    loop {
        let out = task_output(&sys, thread, &task_id, Some(0), Some(1)).await;
        if out["total_bytes"].as_u64().unwrap_or(0) >= 64 {
            break;
        }
        assert!(Instant::now() < deadline, "the task printed 64 bytes: {out}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let first = task_output(&sys, thread, &task_id, Some(0), Some(20)).await;
    assert_eq!(first["task_id"], task_id.as_str());
    assert_eq!(first["text"], &full[..20], "{first}");
    assert_eq!(first["offset"], 0);
    assert_eq!(first["next_offset"], 20);
    assert!(first["total_bytes"].as_u64() >= Some(64), "{first}");
    assert_eq!(first["state"], "running");
    let second = task_output(&sys, thread, &task_id, first["next_offset"].as_u64(), Some(30)).await;
    assert_eq!(second["text"], &full[20..50], "{second}");
    assert_eq!(second["offset"], 20);
    assert_eq!(second["next_offset"], 50);
    assert!(second["total_bytes"].as_u64() >= first["total_bytes"].as_u64());
    // Without an offset: the last bytes.
    let tail = task_output(&sys, thread, &task_id, None, Some(14)).await;
    let (offset, next) = (
        tail["offset"].as_u64().expect("offset"),
        tail["next_offset"].as_u64().expect("next_offset"),
    );
    assert_eq!(next - offset, 14, "{tail}");
    assert_eq!(tail["text"].as_str().map(str::len), Some(14), "{tail}");
    assert!(
        next <= tail["total_bytes"].as_u64().expect("total_bytes"),
        "{tail}"
    );
    assert!(offset >= 50, "the end of a growing log: {tail}");

    // A subscriber's caught_up holds it.
    let snapshot = caught_up(&sys, thread).await;
    let tasks = snapshot["tasks"].as_array().cloned().unwrap_or_default();
    let shown = task_in(&tasks, &task_id).unwrap_or_else(|| panic!("caught_up.tasks: {snapshot}"));
    assert_eq!(shown["state"], "running", "{shown}");

    // The user stops it.
    let stopped = nanode_ok(&sys, &["task", "stop", &thread.to_string(), &task_id]).await;
    assert_eq!(stopped["task"]["task_id"], task_id.as_str(), "{stopped}");
    assert_eq!(stopped["task"]["state"], "stopped", "{stopped}");
    let ended = sys
        .wait_stored_event(thread, STEP_LIMIT, "the task's task.ended", |e| {
            e.event_type == "task.ended" && e.data["task_id"] == task_id.as_str()
        })
        .await;
    assert_eq!(ended.data["status"], "stopped", "{}", ended.data);
    assert_eq!(ended.data["stopped_by"], "user");
    assert_eq!(ended.turn_id, None, "no turn was open");
    wait_gone(&printer, "the stopped task").await;
    let list = tasks_list(&sys, thread).await;
    assert_eq!(
        task_in(&list, &task_id).map(|t| t["state"].clone()),
        Some(json!("stopped")),
        "{list:?}"
    );
    let snapshot = caught_up(&sys, thread).await;
    let tasks = snapshot["tasks"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        task_in(&tasks, &task_id).map(|t| t["state"].clone()),
        Some(json!("stopped")),
        "{snapshot}"
    );

    // No turn opens for the stop.
    let quiet = Instant::now() + QUIET_WINDOW;
    while Instant::now() < quiet {
        let late: Vec<StoredEvent> = sys
            .stored_events(thread)
            .await
            .into_iter()
            .filter(|e| e.seq > done.seq && e.event_type == "turn.started")
            .collect();
        assert!(late.is_empty(), "no turn opens: {late:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let calls = sys.anthropic.message_calls().len();
    assert_eq!(calls, 2, "the model was not called for the stop");

    // The agent's next run is told.
    let turn = send_turn(
        &sys,
        thread,
        &job("Anything new?", &["recall: was stopped by the user"]),
        TURN_LIMIT,
    )
    .await;
    assert_eq!(agent_texts(&turn), ["recall \"was stopped by the user\": yes"]);
    sys.stop().await;
}

/// A task that ends while the agent works is told at the next tool result,
/// once: not again when the run settles, nor at the next run.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_comes_with_the_next_tool_result_once() {
    let sys = system_or_skip!("a_notice_comes_with_the_next_tool_result_once");
    let prompt = job(
        "Start the quick task, then wait a little.",
        &[
            &tool(
                "task_start",
                json!({"command": "sleep 1; echo QUICK-$((40+2))", "title": "Quick"}),
            ),
            "bash: sleep 4",
            // A tool call keeps the run going past this step.
            "recall: QUICK-42\nbash: true",
            "say: All done.",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let ended = only(&events, "task.ended");
    assert_eq!(ended.data["status"], "exited", "{}", ended.data);
    assert_eq!(ended.data["exit_code"], 0);
    assert_eq!(ended.turn_id, done.turn_id, "it ended in the turn");
    assert_eq!(agent_texts(&events), ["recall \"QUICK-42\": yes", "All done."]);

    let calls = sys.anthropic.message_calls();
    assert_eq!(calls.len(), 4, "one call per step, none after the settle");
    assert!(
        !messages_of(&calls[1]).contains(NOTICE),
        "the task had not ended at task_start's result"
    );
    let result = last_message(&calls[2]);
    assert!(
        result.contains("tool_result") && result.contains(NOTICE) && result.contains("QUICK-42"),
        "bash's result carries the notice: {result}"
    );
    assert_eq!(
        occurrences(&messages_of(&calls[3]), NOTICE),
        1,
        "told once in the turn"
    );

    // The next run is not told again.
    let turn = send_turn(&sys, thread, &job("Hello again.", &["say: Hello."]), TURN_LIMIT).await;
    assert_eq!(agent_texts(&turn), ["Hello."]);
    let calls = sys.anthropic.message_calls();
    assert_eq!(calls.len(), 5);
    assert_eq!(
        occurrences(&messages_of(&calls[4]), NOTICE),
        1,
        "only the notice already in the history: {}",
        last_message(&calls[4])
    );
    sys.stop().await;
}

/// A task that ends with no turn open is told at the start of the next run.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_ends_between_turns_is_told_at_the_next_run() {
    let sys = system_or_skip!("a_task_that_ends_between_turns_is_told_at_the_next_run");
    let prompt = job(
        "Start the late task.",
        &[
            &tool(
                "task_start",
                json!({"command": "sleep 5; echo LATE-$((500+5)); exit 4", "notify": false, "title": "Late"}),
            ),
            "say: Started it.",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let done = only(&sys.stored_events(thread).await, "turn.completed").clone();
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let ended = sys
        .wait_stored_event(thread, STATE_LIMIT, "task.ended", |e| {
            e.event_type == "task.ended"
        })
        .await;
    assert!(ended.seq > done.seq, "it ended after the turn");
    assert_eq!(ended.turn_id, None, "with no turn open");
    assert_eq!(ended.data["status"], "exited", "{}", ended.data);
    assert_eq!(ended.data["exit_code"], 4);
    let before = sys.anthropic.message_calls();
    assert_eq!(before.len(), 2);
    assert!(before.iter().all(|c| !c.contains(NOTICE)));

    let turn = send_turn(
        &sys,
        thread,
        &job("What happened to the late task?", &["recall: LATE-505"]),
        TURN_LIMIT,
    )
    .await;
    assert_eq!(agent_texts(&turn), ["recall \"LATE-505\": yes"]);
    let calls = sys.anthropic.message_calls();
    assert_eq!(calls.len(), 3, "one call for the one step");
    let first = messages_of(&calls[2]);
    assert_eq!(occurrences(&first, NOTICE), 1, "{first}");
    assert!(first.contains("exited with code 4"), "{first}");
    sys.stop().await;
}

/// An abort ends a turn held by a task, promptly; the task keeps running,
/// and the next turn is not held by it again.
#[tokio::test(flavor = "multi_thread")]
async fn an_abort_ends_a_held_turn_and_the_task_holds_no_later_turn() {
    let sys = system_or_skip!("an_abort_ends_a_held_turn_and_the_task_holds_no_later_turn");
    let long = format!("sleep 300.{}", nonce());
    let prompt = job(
        "Start the long task.",
        &[
            &tool("task_start", json!({"command": long, "title": "Long"})),
            "say: Waiting for the long task.",
        ],
    );
    let (thread, run) = start_run(&sys, &prompt).await;
    sys.wait_stored_event(thread, TURN_LIMIT, "the agent's message", |e| {
        e.event_type == "item.completed" && e.data["item"]["text"] == "Waiting for the long task."
    })
    .await;
    // The run is over and the turn is held.
    let quiet = Instant::now() + QUIET_WINDOW;
    while Instant::now() < quiet {
        let events = sys.stored_events(thread).await;
        assert!(all_of(&events, "turn.completed").is_empty(), "the turn is held");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(sys.anthropic.message_calls().len(), 2);

    let asked = Instant::now();
    let abort = sys
        .run_nanode(&sys.device, &["abort", &thread.to_string()], STEP_LIMIT)
        .await;
    assert_eq!(abort.code(), 0, "nanode abort: {}", abort.stderr);
    let out = run.finish(STEP_LIMIT).await;
    let took = asked.elapsed();
    eprintln!("abort to the end of the run: {took:?}");
    assert_eq!(out.code(), 3, "run exits 3 for an aborted turn: {}", out.stderr);
    assert!(took < Duration::from_secs(15), "the abort took {took:?}");
    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "aborted", "{}", done.data);
    assert_eq!(done.data["aborted_by"], "user");

    // The task still runs.
    let task_id = only(&events, "task.started").data["task_id"]
        .as_str()
        .expect("task_id")
        .to_owned();
    assert!(
        all_of(&events, "task.ended").is_empty(),
        "the abort stopped no task"
    );
    let list = tasks_list(&sys, thread).await;
    assert_eq!(
        task_in(&list, &task_id).map(|t| t["state"].clone()),
        Some(json!("running")),
        "{list:?}"
    );
    assert!(!processes_with(&long).is_empty(), "the task's process runs");

    // The next turn ends at its own end, the task still running.
    let turn = send_turn(&sys, thread, &job("Hello.", &["say: Hello."]), STATE_LIMIT).await;
    let next = only(&turn, "turn.completed");
    assert_eq!(next.data["status"], "completed", "{}", next.data);
    assert_eq!(agent_texts(&turn), ["Hello."]);
    assert!(
        all_of(&sys.stored_events(thread).await, "task.ended").is_empty(),
        "the task still runs after the next turn"
    );

    let stopped = nanode_ok(&sys, &["task", "stop", &thread.to_string(), &task_id]).await;
    assert_eq!(stopped["task"]["state"], "stopped", "{stopped}");
    wait_gone(&long, "the stopped task").await;
    sys.stop().await;
}

/// A secret's value in a task's command, and in its output, is shown to no
/// client: not in `task.started`, the task list, its output or
/// `caught_up`.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_in_a_tasks_command_is_not_shown_to_clients() {
    const NAME: &str = "DEMO_TASK_TOKEN";
    let sleep = format!("sleep 300.{}", nonce());
    let sys = system_or_skip!("a_secret_in_a_tasks_command_is_not_shown_to_clients");
    let value = format!("nanode-dummy-secret-{}", Uuid::new_v4().simple());
    let redacted = format!("[redacted:{NAME}]");
    let set = sys
        .run_nanode_with_input(
            &sys.device,
            &["secrets", "set", NAME],
            format!("{value}\n").as_bytes(),
            STEP_LIMIT,
        )
        .await;
    assert_eq!(set.code(), 0, "nanode secrets set: {}", set.stderr);

    let command = format!("echo \"literal={value}\"; echo \"env=${NAME}\"; {sleep}");
    let prompt = job(
        "Start the token check.",
        &[
            &tool(
                "task_start",
                json!({"command": command, "notify": false, "title": "Token check"}),
            ),
            "say: Started.",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(thread).await;
    let started = only(&events, "task.started");
    let task_id = started.data["task_id"].as_str().expect("task_id").to_owned();
    let shown = |what: &str, text: &str| {
        assert!(
            !text.contains(&value),
            "{what} shows the secret's value: {}",
            text.replace(&value, "<THE VALUE>")
        );
    };
    shown("task.started", &started.data.to_string());
    assert!(
        started.data["command"]
            .as_str()
            .is_some_and(|c| c.contains(&format!("literal={redacted}"))),
        "the command is shown redacted: {}",
        started.data
    );
    for e in events.iter().filter(|e| e.event_type != "message.user") {
        shown(&format!("event {} {}", e.seq, e.event_type), &e.data.to_string());
    }

    wait_output(&sys, thread, &task_id, "env=").await;
    let thread_arg = thread.to_string();
    let outputs = [
        (
            "nanode task output --json",
            vec![
                "task",
                "output",
                thread_arg.as_str(),
                task_id.as_str(),
                "--offset",
                "0",
                "--json",
            ],
        ),
        (
            "nanode task output",
            vec![
                "task",
                "output",
                thread_arg.as_str(),
                task_id.as_str(),
                "--offset",
                "0",
            ],
        ),
        (
            "nanode tasks --json",
            vec!["tasks", thread_arg.as_str(), "--json"],
        ),
    ];
    for (what, args) in &outputs {
        let out = sys.run_nanode(&sys.device, args, STEP_LIMIT).await;
        assert_eq!(out.code(), 0, "{what}: {}", out.stderr);
        shown(what, &out.stdout());
        shown(what, &out.stderr);
        assert!(
            out.stdout().contains(&redacted),
            "{what} shows it redacted: {}",
            out.stdout()
        );
    }
    let read = task_output(&sys, thread, &task_id, Some(0), None).await;
    let text = read["text"].as_str().unwrap_or("");
    assert!(
        text.contains(&format!("literal={redacted}")) && text.contains(&format!("env={redacted}")),
        "both lines, redacted: {text}"
    );
    shown("caught_up", &caught_up(&sys, thread).await.to_string());

    let stop = sys
        .run_nanode(
            &sys.device,
            &["task", "stop", &thread_arg, &task_id, "--json"],
            STEP_LIMIT,
        )
        .await;
    assert_eq!(stop.code(), 0, "nanode task stop: {}", stop.stderr);
    shown("nanode task stop --json", &stop.stdout());
    wait_gone(&sleep, "the stopped task").await;
    sys.stop().await;
}

/// A running task does not keep the machine awake: with no turn open the
/// thread sleeps on time. A warm pause freezes the task and a wake resumes
/// the same process. Once the machine is gone (cold), the daemon that
/// restores the capsule reports the task `lost` (harness-pi.md, Background
/// tasks, Ends; capsule.md, `running_tasks`): one `task.ended` with no
/// turn, `lost` in the list and in `caught_up`, and a notice at the agent's
/// next run.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_does_not_keep_the_machine_awake_and_is_gone_after_sleep() {
    const LOST: &str = "is no longer running: the machine it ran on was replaced while this thread slept";
    let ticker = format!("seq 1 8{}", nonce());
    let sys = system_or_skip!(
        "a_task_does_not_keep_the_machine_awake_and_is_gone_after_sleep",
        nanode_e2e::Options::sleepy()
    );
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let command = format!("for i in $({ticker}); do echo tick-$i; sleep 0.2; done");
    let prompt = job(
        "Start the ticker.",
        &[
            &tool(
                "task_start",
                json!({"command": command, "notify": false, "title": "Ticker"}),
            ),
            "say: The ticker runs.",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let started = only(&sys.stored_events(thread).await, "task.started").clone();
    let task_id = started.data["task_id"].as_str().expect("task_id").to_owned();
    wait_output(&sys, thread, &task_id, "tick-3").await;
    let pid = task_root_pid(&ticker).expect("the task's process");

    // 1. It prints all the while, and the machine still sleeps (warm): the
    // task is frozen, and the wake resumes the same process.
    sys.set_sleep_intervals(1, AWAKE.1).await;
    sys.wait_state(thread, "warm", STATE_LIMIT).await;
    assert_eq!(
        process_state(pid),
        Some('T'),
        "a warm machine's task is stopped, not ended"
    );
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let turn = send_turn(&sys, thread, &job("Wake up.", &["say: Awake."]), TURN_LIMIT).await;
    assert_eq!(agent_texts(&turn), ["Awake."]);
    assert_eq!(task_root_pid(&ticker), Some(pid), "the same process runs on");
    assert!(
        all_of(&sys.stored_events(thread).await, "task.ended").is_empty(),
        "a warm sleep ends no task"
    );
    let list = tasks_list(&sys, thread).await;
    assert_eq!(
        task_in(&list, &task_id).map(|t| t["state"].clone()),
        Some(json!("running")),
        "{list:?}"
    );
    let before = task_output(&sys, thread, &task_id, None, Some(1)).await["total_bytes"]
        .as_u64()
        .expect("total_bytes");
    let deadline = Instant::now() + STEP_LIMIT;
    loop {
        let now = task_output(&sys, thread, &task_id, None, Some(1)).await["total_bytes"]
            .as_u64()
            .expect("total_bytes");
        if now > before {
            break;
        }
        assert!(Instant::now() < deadline, "the task prints again after the wake");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 2. It goes cold: the machine, and the task with it, are gone.
    sys.set_sleep_intervals(1, 1).await;
    sys.wait_state(thread, "cold", STATE_LIMIT).await;
    assert!(sys.machines_of(thread).await.is_empty(), "the machine is gone");
    wait_gone(&ticker, "the task of a machine that is gone").await;
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let cold_seq = sys.stored_events(thread).await.last().map_or(0, |e| e.seq);
    let calls_before = main_calls(&sys).len();

    // 3. Woken on a new machine: the task is reported lost, and the agent
    // is told at its run.
    let turn = send_turn(
        &sys,
        thread,
        &job(
            "Is the ticker still going?",
            &["recall: the machine it ran on was replaced while this thread slept"],
        ),
        TURN_LIMIT,
    )
    .await;
    assert_eq!(
        agent_texts(&turn),
        ["recall \"the machine it ran on was replaced while this thread slept\": yes"]
    );
    let events = sys.stored_events(thread).await;
    let restored = events
        .iter()
        .find(|e| e.seq > cold_seq && e.event_type == "thread.restored")
        .expect("restored on a new machine");
    let ended: Vec<&StoredEvent> = all_of(&events, "task.ended")
        .into_iter()
        .filter(|e| e.data["task_id"] == task_id.as_str())
        .collect();
    assert_eq!(ended.len(), 1, "one end of the task: {ended:#?}");
    let ended = ended[0];
    assert_eq!(ended.data["status"], "lost", "{}", ended.data);
    assert_eq!(ended.turn_id, None, "with no turn: {ended:?}");
    let next_turn = only(&turn, "turn.started");
    eprintln!(
        "after the cold wake: thread.restored {}, task.ended {}, turn.started {}",
        restored.seq, ended.seq, next_turn.seq
    );
    assert!(
        restored.seq < ended.seq && ended.seq < next_turn.seq,
        "thread.restored ({}), then task.ended ({}), then the turn ({})",
        restored.seq,
        ended.seq,
        next_turn.seq
    );

    let calls = main_calls(&sys);
    assert_eq!(calls.len(), calls_before + 1, "one call for the one step");
    let first = calls.last().expect("the run's call");
    let notice = last_message(first);
    for needle in [NOTICE, LOST, task_id.as_str(), "Its output is gone."] {
        assert!(notice.contains(needle), "the notice holds {needle:?}: {notice}");
    }
    assert_eq!(occurrences(&messages_of(first), LOST), 1, "told once");

    let list = tasks_list(&sys, thread).await;
    assert_eq!(
        task_in(&list, &task_id).map(|t| t["state"].clone()),
        Some(json!("lost")),
        "{list:?}"
    );
    let snapshot = caught_up(&sys, thread).await;
    let tasks = snapshot["tasks"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        task_in(&tasks, &task_id).map(|t| t["state"].clone()),
        Some(json!("lost")),
        "{snapshot}"
    );
    // Its output went with the machine: the read answers it empty.
    let read = task_output(&sys, thread, &task_id, Some(0), None).await;
    assert_eq!(read["state"], "lost", "{read}");
    assert_eq!(read["text"], "", "{read}");
    assert!(processes_with(&ticker).is_empty(), "nothing runs it");
    sys.stop().await;
}

// ---- Subagents ---------------------------------------------------------

/// A fresh subagent runs its own script in a second Pi; its tool calls are
/// items of the same turn with `agent_id`, its text is not in the log, its
/// final message is the call's result, its model calls are the turn's, and
/// nothing of it is left afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_subagent_runs_and_returns_its_final_message() {
    let sys = system_or_skip!("a_fresh_subagent_runs_and_returns_its_final_message");
    let child = job(
        "Do the child job.",
        &[
            "say: CHILD-CHATTER-77\nbash: echo child-marker-$((1+1))",
            "say: CHILD-RESULT-123",
        ],
    );
    let prompt = job(
        "Delegate the child job.",
        &[
            &tool("run_subagent", json!({"title": "Child job", "prompt": child})),
            "say: The child job is done.",
        ],
    );
    let (thread, out) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let turn = done.turn_id;

    let agent = one_tool_item(&events, "run_subagent");
    let agent_id = agent["id"].as_str().expect("id").to_owned();
    assert_eq!(agent["channel"], "agent", "{agent}");
    assert_eq!(agent["title"], "Child job");
    assert_eq!(agent["status"], "ok", "{agent}");
    assert!(output_of(&agent).contains("CHILD-RESULT-123"), "{agent}");

    // The child's bash call: an item of the same turn, with agent_id.
    let children: Vec<&StoredEvent> = events
        .iter()
        .filter(|e| e.event_type == "item.completed" && e.data["item"]["agent_id"] == agent_id.as_str())
        .collect();
    assert_eq!(children.len(), 1, "one child item: {children:#?}");
    let bash = &children[0].data["item"];
    assert_eq!(children[0].turn_id, turn);
    assert_eq!(bash["tool"], "bash", "{bash}");
    assert_eq!(bash["status"], "ok", "{bash}");
    assert!(
        bash.get("terminal_id").is_none_or(Value::is_null),
        "no terminal: {bash}"
    );
    assert!(output_of(bash).contains("child-marker-2"), "{bash}");
    assert!(
        events.iter().any(|e| e.event_type == "item.started"
            && e.data["item"]["id"] == bash["id"]
            && e.data["item"]["agent_id"] == agent_id.as_str()),
        "its item.started carries agent_id too"
    );

    // The child's text is in no item and no delta (its final message only
    // in the call's output).
    for e in &events {
        if e.event_type == "message.user" || e.data["item"]["id"] == agent_id.as_str() {
            continue;
        }
        let text = e.data.to_string();
        assert!(
            !text.contains("CHILD-CHATTER") && !text.contains("CHILD-RESULT"),
            "event {} {} holds the child's text: {text}",
            e.seq,
            e.event_type
        );
    }
    for d in out.records().deltas(&thread.to_string()) {
        if d["item_id"] == agent_id.as_str() {
            continue;
        }
        let text = d.to_string();
        assert!(
            !text.contains("CHILD-CHATTER") && !text.contains("CHILD-RESULT"),
            "a delta holds the child's text: {text}"
        );
    }
    assert_eq!(agent_texts(&events), ["The child job is done."]);

    // Two calls of the main agent and two of the child, all the turn's.
    let calls = sys.anthropic.message_calls();
    assert_eq!(calls.iter().filter(|c| is_child_call(c)).count(), 2);
    assert_eq!(calls.iter().filter(|c| !is_child_call(c)).count(), 2);
    assert_eq!(done.data["usage"]["model_calls"], 4, "{}", done.data);
    assert_eq!(done.data["harness_usage"]["model_calls"], 4, "{}", done.data);
    assert_eq!(ledger_model_rows(&sys, thread, turn).await, 4);

    wait_no_children(&pi_agents_dir(&sys, thread).await).await;
    sys.stop().await;
}

/// Two `run_subagent` calls in one assistant message run side by side, and
/// each child's items carry its own `agent_id`.
#[tokio::test(flavor = "multi_thread")]
async fn two_subagents_in_one_message_run_in_parallel() {
    let sys = system_or_skip!("two_subagents_in_one_message_run_in_parallel");
    let child = |sleep: &str, said: &str| {
        job(
            "Do your part.",
            &[&format!("bash: {sleep}"), &format!("say: {said}")],
        )
    };
    let prompt = job(
        "Do both parts at once.",
        &[
            &format!(
                "{}\n{}",
                tool(
                    "run_subagent",
                    json!({"title": "Part A", "prompt": child("sleep 3.01", "A-DONE")})
                ),
                tool(
                    "run_subagent",
                    json!({"title": "Part B", "prompt": child("sleep 3.02", "B-DONE")})
                ),
            ),
            "say: Both parts are done.",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "completed", "{}", done.data);

    let agents = tool_items(&events, "run_subagent");
    assert_eq!(agents.len(), 2, "{agents:#?}");
    let id_of = |title: &str| {
        let a = agents
            .iter()
            .find(|a| a["title"] == title)
            .unwrap_or_else(|| panic!("{title}: {agents:#?}"));
        assert_eq!(a["status"], "ok", "{a}");
        a["id"].as_str().expect("id").to_owned()
    };
    let (a, b) = (id_of("Part A"), id_of("Part B"));
    assert!(output_of(agents.iter().find(|x| x["id"] == a.as_str()).expect("A")).contains("A-DONE"));
    assert!(output_of(agents.iter().find(|x| x["id"] == b.as_str()).expect("B")).contains("B-DONE"));

    // Each child's bash call, by its own agent_id; their runs overlap.
    let times = event_times(&sys, thread).await;
    let span_of = |agent: &str, command: &str| {
        let bash = events
            .iter()
            .find(|e| e.event_type == "item.completed" && e.data["item"]["agent_id"] == agent)
            .unwrap_or_else(|| panic!("a child item of {agent}"));
        assert_eq!(bash.data["item"]["input"]["command"], command, "{}", bash.data);
        let start = events
            .iter()
            .find(|e| e.event_type == "item.started" && e.data["item"]["id"] == bash.data["item"]["id"])
            .expect("its item.started");
        (times[&start.seq], times[&bash.seq])
    };
    let (a_start, a_end) = span_of(&a, "sleep 3.01");
    let (b_start, b_end) = span_of(&b, "sleep 3.02");
    let overlap = (a_end.min(b_end) - a_start.max(b_start)).num_milliseconds();
    let span = (a_end.max(b_end) - a_start.min(b_start)).num_milliseconds();
    eprintln!("two 3 s child commands: overlap {overlap} ms, span {span} ms");
    assert!(
        overlap >= 1000,
        "the two 3 s commands ran side by side: overlap {overlap} ms (A {a_start}..{a_end}, B {b_start}..{b_end})"
    );
    assert!(span < 5500, "both 3 s commands within {span} ms, not 6 s");

    // Both results came back to the one next step.
    let mains = main_calls(&sys);
    assert_eq!(mains.len(), 2, "two calls of the main agent");
    let results = last_message(&mains[1]);
    assert!(
        results.contains("A-DONE") && results.contains("B-DONE"),
        "{results}"
    );
    sys.stop().await;
}

/// A fork starts from what the main agent knew; a fresh subagent does not.
/// A fork that calls `run_subagent` gets the refusal as its tool result.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_knows_what_the_parent_knew_and_cannot_fork() {
    let sys = system_or_skip!("a_fork_knows_what_the_parent_knew_and_cannot_fork");
    let recall = job("Check what you know.", &["recall: SECRET-FACT-777"]);
    let deeper = job(
        "Try to go deeper.",
        &[
            &tool(
                "run_subagent",
                json!({"title": "Deeper", "prompt": "Go deeper.", "context": "fork"}),
            ),
            "echo-result",
        ],
    );
    let prompt = job(
        "Learn the fact, then check it three ways.",
        &[
            // Computed, so only the command's output holds the fact.
            "bash: echo SECRET-FACT-$((700+77))",
            &[
                tool(
                    "run_subagent",
                    json!({"title": "Fork recall", "prompt": recall, "context": "fork"}),
                ),
                tool("run_subagent", json!({"title": "Fresh recall", "prompt": recall})),
                tool(
                    "run_subagent",
                    json!({"title": "Fork fork", "prompt": deeper, "context": "fork"}),
                ),
            ]
            .join("\n"),
            "say: Checked.",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let agents = tool_items(&events, "run_subagent");
    let result = |title: &str| {
        let a = agents
            .iter()
            .find(|a| a["title"] == title)
            .unwrap_or_else(|| panic!("{title}: {agents:#?}"));
        assert_eq!(a["status"], "ok", "{a}");
        output_of(a).to_owned()
    };
    assert!(
        result("Fork recall").contains("recall \"SECRET-FACT-777\": yes"),
        "the fork saw the fact: {}",
        result("Fork recall")
    );
    assert!(
        result("Fresh recall").contains("recall \"SECRET-FACT-777\": no"),
        "a fresh subagent did not: {}",
        result("Fresh recall")
    );
    assert!(
        result("Fork fork").contains(NOT_FOR_CHILD),
        "a fork cannot fork: {}",
        result("Fork fork")
    );
    let forks = sys
        .anthropic
        .message_calls()
        .into_iter()
        .filter(|c| messages_of(c).contains(FORK))
        .count();
    assert_eq!(forks, 3, "the two forks' calls: one, and two");
    sys.stop().await;
}

/// A subagent whose model call fails returns an error that says it ended
/// without a final message, not an empty success.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_that_fails_says_so() {
    let sys = system_or_skip!("a_subagent_that_fails_says_so");
    let child = job("Fail.", &["error: 400"]);
    let prompt = job(
        "Delegate a doomed job.",
        &[
            &tool("run_subagent", json!({"title": "Doomed", "prompt": child})),
            "say: Noted.",
        ],
    );
    let (thread, _) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let agent = one_tool_item(&events, "run_subagent");
    assert_eq!(agent["status"], "error", "{agent}");
    assert!(output_of(&agent).starts_with(NO_FINAL_MESSAGE), "{agent}");
    let mains = main_calls(&sys);
    assert_eq!(mains.len(), 2);
    let result = &mains[1].body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .cloned()
        .unwrap_or_default();
    let block = result["content"]
        .as_array()
        .and_then(|c| c.iter().find(|b| b["type"] == "tool_result"))
        .cloned()
        .unwrap_or_else(|| panic!("a tool result: {result}"));
    assert_eq!(block["is_error"], true, "{block}");
    assert!(block.to_string().contains(NO_FINAL_MESSAGE), "{block}");
    assert_eq!(agent_texts(&events), ["Noted."]);
    sys.stop().await;
}

/// An abort while a subagent runs ends the turn promptly, closes the
/// child's items and leaves no process of it.
#[tokio::test(flavor = "multi_thread")]
async fn an_abort_while_a_subagent_runs_ends_it() {
    let sys = system_or_skip!("an_abort_while_a_subagent_runs_ends_it");
    let sleep = format!("sleep 60.{}", nonce());
    let child = job(
        "Take your time.",
        &[&format!("bash: {sleep}"), "say: Never said."],
    );
    let prompt = job(
        "Delegate a slow job.",
        &[
            &tool("run_subagent", json!({"title": "Slow job", "prompt": child})),
            "say: Never said either.",
        ],
    );
    let (thread, run) = start_run(&sys, &prompt).await;
    sys.wait_stored_event(thread, TURN_LIMIT, "the child's bash item", |e| {
        e.event_type == "item.started" && e.data["item"]["agent_id"].is_string()
    })
    .await;
    wait_running(&sleep, "the child's command").await;
    let pi_agents = pi_agents_dir(&sys, thread).await;

    let asked = Instant::now();
    let abort = sys
        .run_nanode(&sys.device, &["abort", &thread.to_string()], STEP_LIMIT)
        .await;
    assert_eq!(abort.code(), 0, "nanode abort: {}", abort.stderr);
    let out = run.finish(STEP_LIMIT).await;
    let took = asked.elapsed();
    eprintln!("abort to the end of the run: {took:?}");
    assert_eq!(out.code(), 3, "run exits 3 for an aborted turn: {}", out.stderr);
    assert!(took < Duration::from_secs(15), "the abort took {took:?}");

    let events = sys.stored_events(thread).await;
    let done = only(&events, "turn.completed");
    assert_eq!(done.data["status"], "aborted", "{}", done.data);
    for started in all_of(&events, "item.started") {
        let id = &started.data["item"]["id"];
        let closed = events
            .iter()
            .find(|e| e.event_type == "item.completed" && &e.data["item"]["id"] == id)
            .unwrap_or_else(|| panic!("item {id} was closed: {}", started.data));
        assert!(closed.seq < done.seq, "item {id} closed before the turn");
    }
    let child: Vec<Value> = completed_items(&events)
        .into_iter()
        .filter(|i| i["agent_id"].is_string())
        .collect();
    assert_eq!(child.len(), 1, "{child:#?}");
    assert_eq!(child[0]["status"], "error", "{}", child[0]);
    assert!(agent_texts(&events).is_empty(), "{:?}", agent_texts(&events));
    wait_gone(&sleep, "the child's command").await;
    wait_no_children(&pi_agents).await;
    sys.stop().await;
}

// ---- Background sessions -----------------------------------------------

/// The agent starts a thread: a new thread of the same user, repository and
/// model, linked to its parent, whose first input is a trigger with
/// Nanode's framing; it runs its own turn and pushes its own end, and the
/// parent hears nothing back.
#[tokio::test(flavor = "multi_thread")]
async fn the_agent_starts_a_thread() {
    let sys = system_or_skip!("the_agent_starts_a_thread");
    let (device, token) = (
        Uuid::new_v4(),
        format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
    );
    sys.register_device(device, &token, "production").await;
    let side = job(
        "Do the side job.",
        &["bash: echo side-marker-$((1+2))", "say: SIDE-DONE"],
    );
    let prompt = job(
        "Start a side job.",
        &[
            &tool("start_thread", json!({"title": "Side job", "prompt": side})),
            "say: Started the side job.",
        ],
    );
    let (parent, _) = run_turn(&sys, &prompt).await;
    let events = sys.stored_events(parent).await;
    let done = only(&events, "turn.completed").clone();
    assert_eq!(done.data["status"], "completed", "{}", done.data);
    let item = one_tool_item(&events, "start_thread");
    assert_eq!(item["status"], "ok", "{item}");
    let said = output_of(&item);
    let child = said
        .split_whitespace()
        .find_map(|w| Uuid::parse_str(w.trim_matches(|c: char| !c.is_ascii_hexdigit() && c != '-')).ok())
        .unwrap_or_else(|| panic!("the result names the thread: {said}"));
    assert!(said.contains("Side job"), "{said}");

    // The parent's log.
    let spawned = only(&events, "thread.spawned");
    assert_eq!(
        spawned.data["thread_id"],
        child.to_string().as_str(),
        "{}",
        spawned.data
    );
    assert_eq!(spawned.data["title"], "Side job");
    assert_eq!(spawned.data["item_id"], item["id"]);
    assert_eq!(spawned.turn_id, done.turn_id, "the open turn's");

    // The new thread, as clients list it.
    let parent_row = listed_thread(&sys, parent).await;
    let child_row = listed_thread(&sys, child).await;
    assert_eq!(
        child_row["parent_thread_id"],
        parent.to_string().as_str(),
        "{child_row}"
    );
    assert_eq!(child_row["repo"], parent_row["repo"], "{child_row}");
    assert_eq!(child_row["model"], parent_row["model"], "{child_row}");
    assert_eq!(child_row["title"], "Side job");
    assert!(parent_row.get("parent_thread_id").is_none_or(Value::is_null));

    // Its log: created with its parent, then the trigger.
    let first = sys
        .wait_stored_event(child, TURN_LIMIT, "the side job's turn.completed", |e| {
            e.event_type == "turn.completed"
        })
        .await;
    assert_eq!(first.data["status"], "completed", "{}", first.data);
    let log = sys.stored_events(child).await;
    assert_eq!(log[0].event_type, "thread.created", "{:?}", log[0]);
    assert_eq!(log[0].data["parent_thread_id"], parent.to_string().as_str());
    let trigger = only(&log, "trigger.received");
    assert_eq!(trigger.data["source"], "thread", "{}", trigger.data);
    assert_eq!(
        trigger.data["ref"]["parent_thread_id"],
        parent.to_string().as_str()
    );
    let parent_title = parent_row["title"].as_str().expect("title");
    assert_eq!(
        trigger.data["summary"],
        format!("Started by \"{parent_title}\"").as_str()
    );
    let text = trigger.data["text"].as_str().unwrap_or("");
    assert!(
        text.starts_with(&format!(
            "This thread was started by the agent working in the thread \"{parent_title}\", for the same user."
        )),
        "{text}"
    );
    assert!(
        text.contains("Do the side job.") && text.contains("say: SIDE-DONE"),
        "{text}"
    );
    assert!(
        log.iter()
            .take_while(|e| e.event_type != "turn.started")
            .all(|e| e.event_type != "message.user"),
        "no user message before its turn"
    );
    assert_eq!(only(&log, "turn.started").data["trigger"], "trigger");
    assert_eq!(agent_texts(&log), ["SIDE-DONE"]);
    assert!(output_of(&one_tool_item(&log, "bash")).contains("side-marker-3"));

    // Its end is pushed, for itself.
    let deadline = Instant::now() + STATE_LIMIT;
    loop {
        let pushed = sys.apns.delivered().iter().any(|p| {
            p.device_token == token
                && p.payload
                    .as_ref()
                    .is_some_and(|v| v["kind"] == "turn_done" && v["thread_id"] == child.to_string().as_str())
        });
        if pushed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no turn_done push for the new thread: {:?}",
            sys.apns.delivered()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Nothing of the child's end reaches the parent's log.
    let later: Vec<StoredEvent> = sys
        .stored_events(parent)
        .await
        .into_iter()
        .filter(|e| e.seq > done.seq)
        .collect();
    assert!(
        later
            .iter()
            .all(|e| !e.data.to_string().contains(&child.to_string())),
        "the parent's log after its turn: {later:#?}"
    );
    // A thread an agent started cannot be named as a parent either.
    let refused = sys
        .run_nanode(
            &sys.device,
            &["new", "--parent", &child.to_string(), "--json", "Hello."],
            STEP_LIMIT,
        )
        .await;
    assert_ne!(refused.code(), 0, "{}", refused.stdout());
    assert!(refused.stderr.contains("invalid_request"), "{}", refused.stderr);
    sys.stop().await;
}

/// At most 4 threads start between two user messages, and a started thread
/// cannot start one.
#[tokio::test(flavor = "multi_thread")]
async fn spawned_threads_are_limited() {
    let sys = system_or_skip!("spawned_threads_are_limited");
    // Room for the parent and every thread it starts, so none waits.
    let set = nanode_ok(&sys, &["settings", "set", "max_active_threads", "8"]).await;
    assert_eq!(set["max_active_threads"], 8, "{set}");
    let grandchild = job(
        "Try to start another.",
        &[
            &tool(
                "start_thread",
                json!({"title": "Grandchild", "prompt": "Never runs."}),
            ),
            "echo-result",
        ],
    );
    let starts: Vec<String> = (1..=5)
        .map(|n| {
            let prompt = if n == 1 {
                grandchild.clone()
            } else {
                format!("Side job {n}.")
            };
            tool(
                "start_thread",
                json!({"title": format!("Side {n}"), "prompt": prompt}),
            )
        })
        .collect();
    let mut steps: Vec<&str> = starts.iter().map(String::as_str).collect();
    steps.push("say: Tried five.");
    let (parent, _) = run_turn(&sys, &job("Start five side jobs.", &steps)).await;
    let events = sys.stored_events(parent).await;
    let items = tool_items(&events, "start_thread");
    assert_eq!(items.len(), 5, "{items:#?}");
    for item in &items[..4] {
        assert_eq!(item["status"], "ok", "{item}");
    }
    assert_eq!(items[4]["status"], "error", "{}", items[4]);
    assert!(
        output_of(&items[4]).contains("The user must write to it before it can start more."),
        "{}",
        items[4]
    );
    let spawned = all_of(&events, "thread.spawned");
    assert_eq!(spawned.len(), 4, "{spawned:#?}");
    let children: Vec<Uuid> = spawned
        .iter()
        .map(|e| {
            e.data["thread_id"]
                .as_str()
                .and_then(|t| Uuid::parse_str(t).ok())
                .expect("thread_id")
        })
        .collect();

    // The first one tried to start a thread and was refused.
    let first = children[0];
    sys.wait_stored_event(first, TURN_LIMIT, "Side 1's turn.completed", |e| {
        e.event_type == "turn.completed"
    })
    .await;
    let log = sys.stored_events(first).await;
    let refused = one_tool_item(&log, "start_thread");
    assert_eq!(refused["status"], "error", "{refused}");
    assert!(
        output_of(&refused).contains("A thread started by an agent cannot start threads."),
        "{refused}"
    );
    assert!(all_of(&log, "thread.spawned").is_empty());

    // After the user writes, one more works.
    let turn = send_turn(
        &sys,
        parent,
        &job(
            "One more, please.",
            &[
                &tool(
                    "start_thread",
                    json!({"title": "Side 6", "prompt": "Side job 6."}),
                ),
                "say: Started one more.",
            ],
        ),
        TURN_LIMIT,
    )
    .await;
    let item = one_tool_item(&turn, "start_thread");
    assert_eq!(item["status"], "ok", "{item}");
    let spawned = all_of(&sys.stored_events(parent).await, "thread.spawned").len();
    assert_eq!(spawned, 5);

    let list = nanode_ok(&sys, &["threads"]).await;
    let threads = list["threads"].as_array().cloned().unwrap_or_default();
    let of_parent = threads
        .iter()
        .filter(|t| t["parent_thread_id"] == parent.to_string().as_str())
        .count();
    assert_eq!(of_parent, 5, "{list}");
    assert!(
        threads
            .iter()
            .all(|t| t["parent_thread_id"] != first.to_string().as_str()),
        "Side 1 started nothing: {list}"
    );
    sys.stop().await;
}

/// A client starts a thread linked to another (`--parent`); a thread that
/// has a parent cannot be one.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_starts_a_linked_thread() {
    let sys = system_or_skip!("a_client_starts_a_linked_thread");
    let (parent, _) = run_turn(&sys, &job("The first thread.", &["say: First."])).await;
    let (child, _) = run_turn_with(
        &sys,
        &["--parent", &parent.to_string()],
        &job("A linked thread.", &["say: Linked."]),
    )
    .await;
    assert_ne!(child, parent);
    let row = listed_thread(&sys, child).await;
    assert_eq!(row["parent_thread_id"], parent.to_string().as_str(), "{row}");
    let log = sys.stored_events(child).await;
    assert_eq!(log[0].event_type, "thread.created");
    assert_eq!(log[0].data["parent_thread_id"], parent.to_string().as_str());
    assert_eq!(agent_texts(&log), ["Linked."]);
    assert!(all_of(&sys.stored_events(parent).await, "thread.spawned").is_empty());

    let refused = sys
        .run_nanode(
            &sys.device,
            &["new", "--parent", &child.to_string(), "--json", "Hello."],
            STEP_LIMIT,
        )
        .await;
    assert_ne!(refused.code(), 0, "{}", refused.stdout());
    assert!(refused.stderr.contains("invalid_request"), "{}", refused.stderr);
    let unknown = sys
        .run_nanode(
            &sys.device,
            &["new", "--parent", &Uuid::new_v4().to_string(), "--json", "Hello."],
            STEP_LIMIT,
        )
        .await;
    assert_ne!(unknown.code(), 0, "{}", unknown.stdout());
    assert!(unknown.stderr.contains("thread_not_found"), "{}", unknown.stderr);
    sys.stop().await;
}
