//! Phase 3's exit tests and their companions (docs/specs/p3-overview.md,
//! "The exit tests"; docs/specs/p3-e2e.md). Fake-only: every vendor is a
//! fake (the model, Supabase Auth, GitHub, S3); Postgres, the control
//! plane, `nanoded`, Pi and git are real, the sandbox provider is the local
//! one, and the client is the real `nanode` binary.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nanode_e2e::{Options, REPO_NAME, RepoState, StoredEvent, System, system_or_skip};
use nanode_fakes::anthropic::script;
use serde_json::Value;
use uuid::Uuid;

/// The longest a whole scripted turn may take, start-up or restore
/// included. Each takes seconds; this only stops a broken run from hanging.
const TURN_LIMIT: Duration = Duration::from_secs(120);
/// The longest a thread may take to reach a state once it is due. The
/// intervals are a second each and the reaper ticks every 200 ms; this
/// only stops a broken run from hanging.
const STATE_LIMIT: Duration = Duration::from_secs(60);

const REPO: &str = "acme/web";

/// The project's test, committed on `main` before the thread starts.
const TEST_SCRIPT: &str = "#!/bin/sh\ngrep -q 'Hello' README.md && echo 'project tests passed'\n";

/// Intervals long enough that nothing sleeps while a test looks.
const AWAKE: (u64, u64) = (600, 3600);

fn thread_of(record: &Value) -> Uuid {
    record["event"]["thread_id"]
        .as_str()
        .and_then(|t| Uuid::parse_str(t).ok())
        .expect("an event names its thread")
}

/// Runs `nanode run` with `prompt` on `acme/web` and returns the thread.
async fn run_turn(sys: &System, prompt: &str) -> Uuid {
    let out = sys
        .run_nanode(
            &sys.device,
            &["run", "--repo", REPO, "--json", prompt],
            TURN_LIMIT,
        )
        .await;
    assert_eq!(
        out.code(),
        0,
        "nanode run: {}\nstdout:\n{}",
        out.stderr,
        out.stdout()
    );
    let first = out.records().ops("event").first().cloned().expect("an event");
    thread_of(&first)
}

/// Sends `text` with `nanode send` and returns its `seq`.
async fn send(sys: &System, thread: Uuid, text: &str) -> i64 {
    let out = sys
        .run_nanode(
            &sys.device,
            &["send", &thread.to_string(), text, "--json"],
            TURN_LIMIT,
        )
        .await;
    assert_eq!(out.code(), 0, "nanode send: {}", out.stderr);
    out.records()
        .0
        .first()
        .and_then(|r| r["seq"].as_i64())
        .expect("send prints its seq")
}

/// Waits for the turn that input `seq` started to complete; returns the
/// thread's stored events from that turn's start.
async fn turn_of(sys: &System, thread: Uuid, seq: i64) -> Vec<StoredEvent> {
    let started = sys
        .wait_stored_event(thread, TURN_LIMIT, "the turn.started", |e| {
            e.event_type == "turn.started"
                && e.data["input_seqs"]
                    .as_array()
                    .is_some_and(|s| s.contains(&Value::from(seq)))
        })
        .await;
    let turn = started.turn_id;
    sys.wait_stored_event(thread, TURN_LIMIT, "the turn.completed", |e| {
        e.event_type == "turn.completed" && e.turn_id == turn
    })
    .await;
    sys.stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.seq >= started.seq)
        .collect()
}

/// Waits for a `capsule.written` after `seq` and returns its capsule number.
async fn capsule_after(sys: &System, thread: Uuid, seq: i64) -> i64 {
    let written = sys
        .wait_stored_event(thread, TURN_LIMIT, "a capsule.written", |e| {
            e.event_type == "capsule.written" && e.seq > seq
        })
        .await;
    written.data["capsule_n"].as_i64().expect("capsule_n")
}

fn last_seq(events: &[StoredEvent]) -> i64 {
    events.last().map_or(0, |e| e.seq)
}

/// The agent's messages in `events`.
fn agent_texts(events: &[StoredEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|e| e.event_type == "item.completed" && e.data["item"]["kind"] == "agent_message")
        .filter_map(|e| e.data["item"]["text"].as_str().map(str::to_owned))
        .collect()
}

/// The output of the completed tool calls in `events`.
fn tool_outputs(events: &[StoredEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|e| e.event_type == "item.completed" && e.data["item"]["kind"] == "tool_call")
        .map(|e| {
            format!(
                "{} {}: {}",
                e.data["item"]["tool"].as_str().unwrap_or(""),
                e.data["item"]["status"].as_str().unwrap_or(""),
                e.data["item"]["output"]["text"].as_str().unwrap_or("")
            )
        })
        .collect()
}

fn notes_of(machine_dir: &Path) -> Option<String> {
    std::fs::read_to_string(machine_dir.join("var/lib/nanode/notes.md")).ok()
}

fn repo_dir(workspace: &Path) -> PathBuf {
    workspace.join(REPO_NAME)
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_into_a_fresh_machine() {
    let sys = system_or_skip!("restore_into_a_fresh_machine", Options::sleepy());
    sys.github
        .commit(
            "acme",
            REPO_NAME,
            "main",
            &[
                ("test.sh", TEST_SCRIPT),
                ("logo.bin", "logo\u{0}\u{1}\u{2}"),
                ("old.txt", "an old file\n"),
                ("gone.txt", "a file to delete\n"),
            ],
            "Add the project's test and some files",
        )
        .expect("seeding main");

    // 1. A turn that leaves every kind of change behind.
    let needle = "PELICAN-4417";
    let prompt = format!(
        "Start the capsule work. The codeword is {needle}.\n\n{}",
        script(&[
            "say: Starting on a branch of its own.\n\
             bash: git checkout -q -b nanode/capsule \
             && echo 'committed line' >> README.md && git commit -qam 'Commit on the branch' \
             && echo 'staged line' >> README.md && git add README.md \
             && echo 'unstaged line' >> README.md \
             && printf 'logo\\000\\005\\006\\007' > logo.bin \
             && chmod +x test.sh \
             && git rm -q gone.txt \
             && rm old.txt \
             && mkdir -p drafts && echo 'a draft' > drafts/plan.txt && echo 'scratch' > scratch.txt \
             && echo 'MODE=fake-only' > .env \
             && printf 'Doing: the capsule work.\\nNext: run the tests.\\n' > \"$HOME/../var/lib/nanode/notes.md\"",
            "say: The work is in progress.",
        ])
    );
    let thread = run_turn(&sys, &prompt).await;
    let first_turn = sys.stored_events(thread).await;
    let first_n = capsule_after(&sys, thread, last_seq(&first_turn) - 1).await;

    let old_machine = sys.only_machine(thread).await;
    let old_dir = sys.machine_dir(&old_machine);
    let before = RepoState::read(&repo_dir(&old_dir.join("workspace")));
    assert!(before.branch.ends_with("nanode/capsule"), "{before:?}");
    assert!(before.staged.contains("+staged line"), "{before:?}");
    assert!(before.staged.contains("deleted file mode 100644"), "{before:?}");
    assert!(before.unstaged.contains("+unstaged line"), "{before:?}");
    assert!(before.unstaged.contains("new mode 100755"), "{before:?}");
    assert!(before.unstaged.contains("GIT binary patch"), "{before:?}");
    assert!(before.unstaged.contains("deleted file mode"), "{before:?}");
    assert_eq!(before.untracked, [".env", "drafts/plan.txt", "scratch.txt"]);
    let notes = notes_of(&old_dir).expect("the agent wrote its notes");
    assert!(old_dir.join("workspace/web/.env").exists());

    // 2. The thread goes cold; the provider has no machine for it.
    sys.set_sleep_intervals(1, 1).await;
    let cold = sys.wait_state(thread, "cold", STATE_LIMIT).await;
    assert!(!cold.capsule_stale, "{cold:?}");
    assert!(cold.capsule_n >= Some(first_n), "{cold:?}");
    assert!(
        sys.machines_of(thread).await.is_empty(),
        "no machine for a cold thread"
    );
    assert!(!old_dir.exists(), "the old machine's directory is gone");
    let cold_seq = last_seq(&sys.stored_events(thread).await);

    // 3. A message asking what the agent was doing.
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let ask = format!(
        "What were you doing?\n\n{}",
        script(&[
            &format!("say: Looking back.\nrecall: {needle}\nbash: sh test.sh"),
            "say: Back at it.",
        ])
    );
    let seq = send(&sys, thread, &ask).await;
    let turn = turn_of(&sys, thread, seq).await;

    // 4. In the new machine, everything is as it was.
    let after_wake: Vec<StoredEvent> = sys
        .stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.seq > cold_seq)
        .collect();
    let restored = after_wake
        .iter()
        .find(|e| e.event_type == "thread.restored")
        .unwrap_or_else(|| panic!("a thread.restored: {after_wake:#?}"));
    assert!(restored.data["capsule_n"].as_i64() >= Some(first_n));
    let notice = after_wake
        .iter()
        .find(|e| e.event_type == "notice" && e.data["code"] == "files_not_restored")
        .unwrap_or_else(|| panic!("a files_not_restored notice: {after_wake:#?}"));
    assert!(
        notice.data["message"].as_str().unwrap_or("").contains(".env"),
        "{notice:?}"
    );

    let new_machine = sys.only_machine(thread).await;
    assert_ne!(new_machine.sandbox.id, old_machine.sandbox.id, "a new machine");
    let new_dir = sys.machine_dir(&new_machine);
    let repo = repo_dir(&new_dir.join("workspace"));
    let after = RepoState::read(&repo);
    assert_eq!(after.head, before.head, "the head commit");
    assert_eq!(after.branch, before.branch, "the branch");
    assert_eq!(after.staged, before.staged, "git diff --cached");
    assert_eq!(after.unstaged, before.unstaged, "git diff");
    // Every untracked file but the secret one.
    assert_eq!(
        after.untracked,
        ["drafts/plan.txt", "scratch.txt"],
        "the untracked files"
    );
    assert!(!repo.join(".env").exists(), "the .env file is not restored");
    assert_eq!(notes_of(&new_dir).as_deref(), Some(notes.as_str()), "the notes");

    let texts = agent_texts(&turn);
    assert!(
        texts
            .iter()
            .any(|t| t.contains(&format!("recall \"{needle}\": yes"))),
        "the harness received the earlier conversation: {texts:?}"
    );
    let outputs = tool_outputs(&turn);
    assert!(
        outputs
            .iter()
            .any(|o| o.starts_with("bash ok") && o.contains("project tests passed")),
        "the project's tests ran: {outputs:?}"
    );
    sys.stop().await;
}
