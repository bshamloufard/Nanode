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
    let turn = Some(turn_taking(sys, thread, seq, seq).await);
    sys.wait_stored_event(thread, TURN_LIMIT, "the turn.completed", |e| {
        e.event_type == "turn.completed" && e.turn_id == turn
    })
    .await;
    sys.stored_events(thread)
        .await
        .into_iter()
        .skip_while(|e| !(e.event_type == "turn.started" && e.turn_id == turn))
        .collect()
}

/// Waits for the turn that takes input `seq` after event `after`: one that
/// starts with it, or takes it in while running. Returns the turn.
async fn turn_taking(sys: &System, thread: Uuid, seq: i64, after: i64) -> Uuid {
    let taken = sys
        .wait_stored_event(thread, TURN_LIMIT, &format!("a turn taking input {seq}"), |e| {
            e.seq > after
                && match e.event_type.as_str() {
                    "turn.started" => e.data["input_seqs"]
                        .as_array()
                        .is_some_and(|s| s.contains(&Value::from(seq))),
                    "input.consumed" => e.data["input_seq"] == seq && e.turn_id.is_some(),
                    _ => false,
                }
        })
        .await;
    taken.turn_id.expect("a turn")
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

/// Waits until the thread is `active` again in a generation above `above`,
/// with a `thread.restored` after `after_seq`; returns the generation.
async fn restored_into_new_generation(sys: &System, thread: Uuid, above: i64, after_seq: i64) -> i64 {
    let deadline = tokio::time::Instant::now() + STATE_LIMIT;
    loop {
        let row = sys.thread_row(thread).await.expect("the thread");
        if row.state == "active" && row.generation > above {
            sys.wait_stored_event(thread, STATE_LIMIT, "a thread.restored", |e| {
                e.event_type == "thread.restored" && e.seq > after_seq
            })
            .await;
            return row.generation;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "thread {thread} not restored into a generation above {above}: {row:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_machine_is_restored() {
    let mut options = Options::sleepy();
    options.tunables.daemon_lost_after = Duration::from_secs(2);
    let sys = system_or_skip!("a_lost_machine_is_restored", options);
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;

    let needle = "HERON-2290";
    let prompt = format!(
        "Remember the codeword {needle}.\n\n{}",
        script(&["say: Remembered."])
    );
    let thread = run_turn(&sys, &prompt).await;
    capsule_after(&sys, thread, last_seq(&sys.stored_events(thread).await) - 1).await;

    // 1. The machine of an idle `active` thread dies.
    let first = sys.thread_row(thread).await.expect("the thread");
    assert_eq!(first.state, "active");
    let killed_at = last_seq(&sys.stored_events(thread).await);
    sys.kill_machine(&sys.only_machine(thread).await).await;
    let second = restored_into_new_generation(&sys, thread, first.generation, killed_at).await;
    let ask = format!(
        "Do you still know it?\n\n{}",
        script(&[&format!("recall: {needle}")])
    );
    let seq = send(&sys, thread, &ask).await;
    let turn = turn_of(&sys, thread, seq).await;
    assert_eq!(agent_texts(&turn), [format!("recall \"{needle}\": yes")]);
    capsule_after(&sys, thread, last_seq(&turn) - 1).await;

    // 2. The machine dies during an open turn: the turn is closed for the
    //    lost daemon, and the thread is restored once more.
    let slow = format!(
        "Answer slowly.\n\n{}",
        script(&["slow: 300\nsay: This answer is cut off by a crash."])
    );
    let seq = send(&sys, thread, &slow).await;
    let started = sys
        .wait_stored_event(thread, TURN_LIMIT, "the slow turn's message", |e| {
            e.event_type == "item.started" && e.data["item"]["kind"] == "agent_message" && e.seq > seq
        })
        .await;
    let killed_at = last_seq(&sys.stored_events(thread).await);
    sys.kill_machine(&sys.only_machine(thread).await).await;
    let closed = sys
        .wait_stored_event(thread, STATE_LIMIT, "the lost turn's turn.completed", |e| {
            e.event_type == "turn.completed" && e.turn_id == started.turn_id
        })
        .await;
    assert_eq!(closed.data["status"], "failed", "{closed:?}");
    assert_eq!(closed.data["error"]["code"], "daemon_lost", "{closed:?}");
    restored_into_new_generation(&sys, thread, second, killed_at).await;
    // The restored mark is the capsule's, from before the lost turn, so
    // its input goes to the new machine again (events.md, guarantee 12),
    // with the recovery trigger (daemon-protocol.md) after it.
    let recovery = sys
        .wait_stored_event(thread, STATE_LIMIT, "the recovery trigger", |e| {
            e.event_type == "trigger.received" && e.data["source"] == "recovery" && e.seq > killed_at
        })
        .await;
    for input in [seq, recovery.seq] {
        let turn = turn_taking(&sys, thread, input, killed_at).await;
        sys.wait_stored_event(thread, TURN_LIMIT, "the rerun's turn.completed", |e| {
            e.event_type == "turn.completed" && e.turn_id == Some(turn)
        })
        .await;
    }

    let ask = format!("And now?\n\n{}", script(&[&format!("recall: {needle}")]));
    let seq = send(&sys, thread, &ask).await;
    let turn = turn_of(&sys, thread, seq).await;
    assert!(
        agent_texts(&turn).contains(&format!("recall \"{needle}\": yes")),
        "{:#?}",
        agent_texts(&turn)
    );
    sys.stop().await;
}

/// The daemon boots that wrote the thread's events.
async fn boots_of(sys: &System, thread: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT boot_id FROM events WHERE thread_id = $1 AND boot_id IS NOT NULL \
         GROUP BY boot_id ORDER BY min(seq)",
    )
    .bind(thread)
    .fetch_all(&sys.db.pool)
    .await
    .expect("reading the boots")
}

#[tokio::test(flavor = "multi_thread")]
async fn wake_from_warm_resumes_the_same_machine() {
    let sys = system_or_skip!("wake_from_warm_resumes_the_same_machine", Options::sleepy());
    sys.set_sleep_intervals(1, AWAKE.1).await;

    let needle = "OSPREY-5120";
    let prompt = format!(
        "Remember the codeword {needle}.\n\n{}",
        script(&["bash: echo 'warm work' > warm.txt", "say: Remembered."])
    );
    let thread = run_turn(&sys, &prompt).await;
    let warm = sys.wait_state(thread, "warm", STATE_LIMIT).await;
    let paused = sys.only_machine(thread).await;
    assert_eq!(paused.state, nanode_sandbox::SandboxState::Paused, "{paused:?}");
    let boots = boots_of(&sys, thread).await;
    assert_eq!(boots.len(), 1, "{boots:?}");
    let warm_seq = last_seq(&sys.stored_events(thread).await);

    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let ask = format!(
        "Do you still know it?\n\n{}",
        script(&[&format!("recall: {needle}\nbash: cat warm.txt"), "say: Yes."])
    );
    let seq = send(&sys, thread, &ask).await;
    let turn = turn_of(&sys, thread, seq).await;
    assert!(
        agent_texts(&turn).contains(&format!("recall \"{needle}\": yes")),
        "{:?}",
        agent_texts(&turn)
    );
    assert!(
        tool_outputs(&turn).iter().any(|o| o.contains("warm work")),
        "{:?}",
        tool_outputs(&turn)
    );

    // The same machine, the same daemon process, the same generation;
    // nothing restored.
    let resumed = sys.only_machine(thread).await;
    assert_eq!(resumed.sandbox.id, paused.sandbox.id, "the same machine");
    assert_eq!(resumed.state, nanode_sandbox::SandboxState::Running);
    assert_eq!(boots_of(&sys, thread).await, boots, "the same daemon boot");
    let log = std::fs::read_to_string(sys.machine_dir(&resumed).join("daemon.log")).unwrap_or_default();
    assert_eq!(
        log.matches("daemon starting").count(),
        1,
        "one daemon start:\n{log}"
    );
    let row = sys.thread_row(thread).await.expect("the thread");
    assert_eq!(row.generation, warm.generation, "{row:?}");
    let woke: Vec<StoredEvent> = sys
        .stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.seq > warm_seq)
        .collect();
    assert!(
        !woke.iter().any(|e| e.event_type == "thread.restored"),
        "{woke:#?}"
    );
    let states: Vec<&str> = woke
        .iter()
        .filter(|e| e.event_type == "thread.state")
        .filter_map(|e| e.data["state"].as_str())
        .collect();
    assert_eq!(states, ["waking", "active"]);
    sys.stop().await;
}

/// Waits until the thread's row is gone; panics after `STATE_LIMIT`.
async fn wait_gone(sys: &System, thread: Uuid) {
    let deadline = tokio::time::Instant::now() + STATE_LIMIT;
    while let Some(row) = sys.thread_row(thread).await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "thread {thread} not deleted: {row:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_removes_everything() {
    let sys = system_or_skip!("delete_removes_everything", Options::sleepy());
    let turn = |what: &str| {
        format!(
            "Make a file.\n\n{}",
            script(&[&format!("bash: echo '{what}' > {what}.txt"), "say: Made."])
        )
    };

    // One thread warm (its machine paused), one active (its daemon
    // connected); `nanode watch` follows the warm one in human mode.
    sys.set_sleep_intervals(1, AWAKE.1).await;
    let warm = run_turn(&sys, &turn("warm")).await;
    // A device of its own: one device holds one socket.
    let tablet = sys.new_device("tablet");
    let login = sys.login(&tablet, &sys.user).await;
    assert!(login.status.success(), "{}", login.stderr);
    let watch = sys.spawn_nanode(&tablet, &["watch", &warm.to_string(), "--from-start"]);
    sys.wait_state(warm, "warm", STATE_LIMIT).await;
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let active = run_turn(&sys, &turn("active")).await;
    for thread in [warm, active] {
        capsule_after(&sys, thread, 0).await;
        assert!(!sys.capsule_keys(thread).is_empty(), "{thread} has objects");
        assert_eq!(sys.machines_of(thread).await.len(), 1, "{thread} has a machine");
    }
    assert_eq!(
        sys.thread_row(active).await.map(|r| r.state).as_deref(),
        Some("active")
    );
    // Model rows only: destroying the machines and deleting the objects
    // write sandbox and storage rows of their own.
    let usage_rows = |thread: Uuid| {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM usage_ledger WHERE thread_id = $1 AND kind = 'model'",
        )
        .bind(thread)
        .fetch_one(&sys.db.pool)
    };
    let usage_before = usage_rows(warm).await.expect("usage") + usage_rows(active).await.expect("usage");
    assert!(usage_before > 0, "the turns were metered");
    let kept_before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM usage_ledger WHERE thread_id IS NULL AND kind = 'model'")
            .fetch_one(&sys.db.pool)
            .await
            .expect("usage");

    for thread in [warm, active] {
        let out = sys
            .run_nanode(
                &sys.device,
                &["delete", &thread.to_string(), "--json"],
                TURN_LIMIT,
            )
            .await;
        assert_eq!(out.code(), 0, "nanode delete: {}", out.stderr);
        assert_eq!(
            out.records().0.first().map(|r| r["deleting"].clone()),
            Some(true.into())
        );
    }
    for thread in [warm, active] {
        wait_gone(&sys, thread).await;
        assert!(sys.machines_of(thread).await.is_empty(), "{thread}: no machine");
        assert_eq!(
            sys.capsule_keys(thread),
            Vec::<String>::new(),
            "{thread}: no object"
        );
        assert_eq!(sys.rows_of(thread).await, [], "{thread}: no row");
        let events = sys
            .run_nanode(
                &sys.device,
                &["events", &thread.to_string(), "--json"],
                TURN_LIMIT,
            )
            .await;
        assert!(events.stderr.contains("thread_not_found"), "{}", events.stderr);
        // Deleting again: the thread is gone.
        let again = sys
            .run_nanode(&sys.device, &["delete", &thread.to_string()], TURN_LIMIT)
            .await;
        assert!(again.stderr.contains("thread_not_found"), "{}", again.stderr);
    }
    assert!(sys.machines().await.is_empty(), "no machine at all");
    // What was spent is kept, without its thread.
    let kept_after: i64 =
        sqlx::query_scalar("SELECT count(*) FROM usage_ledger WHERE thread_id IS NULL AND kind = 'model'")
            .fetch_one(&sys.db.pool)
            .await
            .expect("usage");
    assert_eq!(
        kept_after - kept_before,
        usage_before,
        "usage outlives its thread"
    );

    // The watcher saw the thread fall asleep, then its deletion, and ended.
    let watched = watch.finish(TURN_LIMIT).await;
    assert_eq!(watched.code(), 0, "nanode watch: {}", watched.stderr);
    let text = watched.stdout();
    for shown in [
        "thread pausing (idle)",
        "thread warm (idle)",
        "thread deleting",
        "-- the thread was deleted",
    ] {
        assert!(text.contains(shown), "watch shows {shown:?}:\n{text}");
    }
    sys.stop().await;
}

/// The `state` of each `thread.state` event of the thread, in order.
async fn states_of(sys: &System, thread: Uuid) -> Vec<String> {
    sys.stored_events(thread)
        .await
        .iter()
        .filter(|e| e.event_type == "thread.state")
        .filter_map(|e| e.data["state"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_account_runs_nothing() {
    let sys = system_or_skip!("an_idle_account_runs_nothing", Options::sleepy());
    sys.set_sleep_intervals(1, 1).await;

    // Three threads each run a turn and are left alone.
    let mut threads = Vec::new();
    for i in 1..=3 {
        let prompt = format!(
            "Note something down, number {i}.\n\n{}",
            script(&[&format!("bash: echo 'note {i}' > note-{i}.txt"), "say: Noted."])
        );
        threads.push(run_turn(&sys, &prompt).await);
    }

    // Every one goes cold, by way of warm; the provider has no machine
    // left for the account; every latest capsule was verified.
    for &thread in &threads {
        let row = sys.wait_state(thread, "cold", STATE_LIMIT).await;
        assert!(!row.capsule_stale, "{row:?}");
        let states = states_of(&sys, thread).await;
        assert!(
            states.ends_with(&["pausing", "warm", "archiving", "cold"].map(str::to_owned)),
            "{thread} slept by the book: {states:?}"
        );
    }
    let machines = sys.machines().await;
    assert!(machines.is_empty(), "no machine left: {machines:?}");
    for &thread in &threads {
        sys.assert_latest_capsule_verified(thread).await;
    }

    // Nothing is due and nothing is connected: a tick does nothing, and
    // while five ticks pass nothing touches storage, the provider or a log.
    assert!(sys.core.hub.is_idle(), "no socket is open");
    let due = sys.core.store.due_threads().await.expect("due threads");
    assert_eq!((due.due, due.busy, due.next_at), (0, 0, None));
    let tick = sys.core.tick().await.expect("a tick");
    assert_eq!((tick.due, tick.busy), (0, 0));
    // The cron route starts one too, and answers at once.
    assert_eq!(sys.cron("tick").await, serde_json::json!({ "started": true }));
    let s3_requests = sys.s3.requests().len();
    let mut events = Vec::new();
    for &thread in &threads {
        events.push(sys.stored_events(thread).await.len());
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        sys.s3.requests().len(),
        s3_requests,
        "no storage request while idle"
    );
    assert!(sys.machines().await.is_empty(), "no machine made while idle");
    for (&thread, &n) in threads.iter().zip(&events) {
        assert_eq!(sys.stored_events(thread).await.len(), n, "no event while idle");
    }

    // A message to one of them wakes only that one.
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let woken = threads[1];
    let message = format!("Carry on.\n\n{}", script(&["say: Carrying on."]));
    let seq = send(&sys, woken, &message).await;
    let turn = turn_of(&sys, woken, seq).await;
    assert_eq!(agent_texts(&turn), ["Carrying on."]);
    assert!(
        sys.stored_events(woken)
            .await
            .iter()
            .any(|e| e.event_type == "thread.restored"),
        "the woken thread was restored"
    );
    sys.only_machine(woken).await;
    assert_eq!(sys.machines().await.len(), 1, "one machine, the woken thread's");
    for &other in threads.iter().filter(|&&t| t != woken) {
        assert_eq!(
            sys.thread_row(other).await.map(|r| r.state).as_deref(),
            Some("cold"),
            "{other} still sleeps"
        );
    }
    sys.stop().await;
}

// Carried from phase 1 (docs/reports/phase-1.md, Known gaps 1 and 2).

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_push_goes_through_once() {
    let sys = system_or_skip!("an_approved_push_goes_through_once");
    let old = sys.github.branch_head("acme", REPO_NAME, "main").expect("main");

    // The agent commits on `main` in its workspace; the test reads the
    // commit to name it in the approval the script asks for.
    let prompt = format!(
        "Fix the greeting on main.\n\n{}",
        script(&[
            "bash: sed -i 's/world/Nanode/' README.md && git commit -qam 'Fix the greeting'",
            "say: Committed on main.",
        ])
    );
    let thread = run_turn(&sys, &prompt).await;
    let workspace = sys.workspace(thread).await;
    let new = nanode_e2e::git::git(&repo_dir(&workspace), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    assert_ne!(new, old);

    // The agent asks; the client approves; the push goes through.
    let details = serde_json::json!({
        "kind": "push_default_branch",
        "summary": "Push the greeting fix to main",
        "details": { "repo": REPO, "ref": "refs/heads/main", "old_sha": old, "new_sha": new },
    });
    let ask = format!(
        "Push it.\n\n{}",
        script(&[
            &format!("tool: request_approval {details}"),
            "bash: git push origin HEAD:main",
            "say: Pushed.",
        ])
    );
    let seq = send(&sys, thread, &ask).await;
    let requested = sys
        .wait_stored_event(thread, TURN_LIMIT, "approval.requested", |e| {
            e.event_type == "approval.requested" && e.seq > seq
        })
        .await;
    let approval = requested.data["approval_id"]
        .as_str()
        .expect("approval_id")
        .to_owned();
    let out = sys
        .run_nanode(
            &sys.device,
            &["approve", &thread.to_string(), &approval],
            TURN_LIMIT,
        )
        .await;
    assert_eq!(out.code(), 0, "nanode approve: {}", out.stderr);
    let turn = turn_of(&sys, thread, seq).await;
    let outputs = tool_outputs(&turn);
    assert!(
        outputs
            .iter()
            .any(|o| o.starts_with("request_approval ok") && o.contains("Approved.")),
        "{outputs:?}"
    );
    assert!(outputs.iter().any(|o| o.starts_with("bash ok")), "{outputs:?}");
    assert_eq!(
        sys.github.branch_head("acme", REPO_NAME, "main").as_deref(),
        Some(new.as_str()),
        "the approved push went through"
    );

    // The remote branch is put back; the identical push again, through the
    // daemon's checks and past them, is refused: the approval was used.
    sys.github
        .create_branch("acme", REPO_NAME, "main", &old)
        .expect("moving main back");
    let again = format!(
        "Push it again.\n\n{}",
        script(&[
            "bash: git push origin HEAD:main",
            "bash: git push --no-verify origin HEAD:main",
            "say: Refused.",
        ])
    );
    let seq = send(&sys, thread, &again).await;
    let turn = turn_of(&sys, thread, seq).await;
    let outputs = tool_outputs(&turn);
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    for output in &outputs {
        assert!(
            output.starts_with("bash error") && output.contains("approval_required"),
            "{outputs:?}"
        );
    }
    assert_eq!(
        sys.github.branch_head("acme", REPO_NAME, "main").as_deref(),
        Some(old.as_str()),
        "main is unchanged"
    );
    sys.stop().await;
}
