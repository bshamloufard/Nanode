//! Driving a thread through its turns with the `nanode` client, as a person
//! would: run a prompt, send a message, wait for the turn it starts.

use std::time::Duration;

use serde_json::Value;
use uuid::Uuid;

use crate::nanode::{Device, Output, Running};
use crate::system::{StoredEvent, System};

/// The seeded repository, as `--repo` names it.
pub const REPO: &str = "acme/web";

/// The longest a whole scripted turn may take, its machine's start or
/// restore and a browser's first start included. Each takes seconds; this
/// only stops a broken run from hanging.
pub const TURN_LIMIT: Duration = Duration::from_secs(180);
/// The longest a client command that waits for no turn may take on a loaded
/// machine.
pub const COMMAND_LIMIT: Duration = Duration::from_secs(90);
/// The longest a thread may take to reach a state once it is due.
pub const STATE_LIMIT: Duration = Duration::from_secs(60);

/// Sleep intervals (`idle_to_warm_secs`, `warm_to_cold_secs`) long enough
/// that nothing sleeps while a test looks.
pub const AWAKE: (u64, u64) = (600, 3600);

/// The thread an `event` record of a `nanode … --json` belongs to.
pub fn thread_of(record: &Value) -> Uuid {
    record["event"]["thread_id"]
        .as_str()
        .and_then(|t| Uuid::parse_str(t).ok())
        .expect("an event names its thread")
}

/// `nanode run <args> --json <prompt>` on `device`, to the end of its turn,
/// which must complete; returns the thread and the output.
pub async fn run_turn_on(sys: &System, device: &Device, args: &[&str], prompt: &str) -> (Uuid, Output) {
    let mut all = vec!["run"];
    all.extend_from_slice(args);
    all.extend(["--json", prompt]);
    let out = sys.run_nanode(device, &all, TURN_LIMIT).await;
    out.assert_success("nanode run");
    let first = out.records().ops("event").first().cloned().expect("an event");
    (thread_of(&first), out)
}

/// `nanode run` with `prompt` on the seeded repository, to the end of its
/// turn; returns the thread.
pub async fn run_turn(sys: &System, prompt: &str) -> Uuid {
    run_turn_on(sys, &sys.device, &["--repo", REPO], prompt).await.0
}

/// Starts `nanode run` with `prompt` and returns the thread once its first
/// event arrived, with the command still following the turn.
pub async fn start_run(sys: &System, prompt: &str) -> (Uuid, Running) {
    let mut run = sys.spawn_nanode(&sys.device, &["run", "--repo", REPO, "--json", prompt]);
    let first = run
        .wait_for(TURN_LIMIT, "the thread's first event", |r| r["op"] == "event")
        .await;
    (thread_of(&first), run)
}

/// `nanode <args> --json`, which must succeed; its first record.
pub async fn nanode_ok(sys: &System, args: &[&str]) -> Value {
    let mut all = args.to_vec();
    all.push("--json");
    let out = sys.run_nanode(&sys.device, &all, COMMAND_LIMIT).await;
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
pub async fn send(sys: &System, thread: Uuid, text: &str) -> i64 {
    let sent = nanode_ok(sys, &["send", &thread.to_string(), text]).await;
    sent["seq"].as_i64().expect("send prints its seq")
}

/// Whether `event` is the `turn.started` that took the input at `seq`.
pub fn starts_with_input(event: &StoredEvent, seq: i64) -> bool {
    event.event_type == "turn.started"
        && event.data["input_seqs"]
            .as_array()
            .is_some_and(|seqs| seqs.contains(&Value::from(seq)))
}

/// The `turn.started` of the turn that the input at `seq` started.
pub async fn turn_started_by(sys: &System, thread: Uuid, seq: i64, limit: Duration) -> StoredEvent {
    sys.wait_stored_event(thread, limit, "the message's turn.started", |e| {
        starts_with_input(e, seq)
    })
    .await
}

/// The `turn.completed` of `turn`.
pub async fn turn_completed(sys: &System, thread: Uuid, turn: Option<Uuid>, limit: Duration) -> StoredEvent {
    sys.wait_stored_event(thread, limit, "the turn's turn.completed", |e| {
        e.event_type == "turn.completed" && e.turn_id == turn
    })
    .await
}

/// The first `turn.completed` after `after`.
pub async fn completed_after(sys: &System, thread: Uuid, after: i64, limit: Duration) -> StoredEvent {
    sys.wait_stored_event(thread, limit, "a turn.completed", |e| {
        e.event_type == "turn.completed" && e.seq > after
    })
    .await
}

/// Sends `text` and waits for the turn it starts to end; returns that
/// turn's events.
pub async fn send_turn(sys: &System, thread: Uuid, text: &str) -> Vec<StoredEvent> {
    let seq = send(sys, thread, text).await;
    let turn = turn_started_by(sys, thread, seq, TURN_LIMIT).await.turn_id;
    turn_completed(sys, thread, turn, TURN_LIMIT).await;
    let mut events = sys.stored_events(thread).await;
    events.retain(|e| e.turn_id == turn);
    events
}
