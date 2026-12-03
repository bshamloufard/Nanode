//! Phase 6's exit tests (docs/specs/p6-overview.md, "The exit tests";
//! docs/specs/p6-e2e.md). Fake-only: every vendor is a fake (the model,
//! Supabase Auth, GitHub and its CI, S3); Postgres, the control plane,
//! `nanoded`, Pi and git are real, the sandbox provider is the local one,
//! and the client is the real `nanode` binary. The user's GitHub account is
//! linked through the whole linking flow when the system starts.

use std::time::Duration;

use nanode_e2e::{Options, REPO_NAME, REPO_OWNER, StoredEvent, System, system_or_skip};
use nanode_fakes::anthropic::script;
use nanode_fakes::github::CiScript;
use serde_json::{Value, json};
use uuid::Uuid;

/// The longest a whole scripted turn may take, start-up or restore
/// included. Each takes seconds; this only stops a broken run from hanging.
const TURN_LIMIT: Duration = Duration::from_secs(120);
/// The longest a thread may take to reach a state once it is due.
const STATE_LIMIT: Duration = Duration::from_secs(60);
/// The longest webhook work may take once its delivery was answered.
const WORK_LIMIT: Duration = Duration::from_secs(30);

const REPO: &str = "acme/web";

/// Intervals long enough that nothing sleeps while a test looks.
const AWAKE: (u64, u64) = (600, 3600);

/// Runs `nanode run` with `prompt` on `acme/web`; returns the thread.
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
    first["event"]["thread_id"]
        .as_str()
        .and_then(|t| Uuid::parse_str(t).ok())
        .expect("an event names its thread")
}

/// The thread's events of `event_type`.
async fn events_of(sys: &System, thread: Uuid, event_type: &str) -> Vec<StoredEvent> {
    sys.stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.event_type == event_type)
        .collect()
}

/// The thread's watches: `(branch, head_sha, pr_number, ci_failures)`.
async fn watches(sys: &System, thread: Uuid) -> Vec<(String, Option<String>, Option<i64>, i32)> {
    sqlx::query_as(
        "SELECT branch, head_sha, pr_number, ci_failures FROM thread_watches \
         WHERE thread_id = $1 ORDER BY branch",
    )
    .bind(thread)
    .fetch_all(&sys.db.pool)
    .await
    .expect("reading the watches")
}

async fn delivery_rows(sys: &System) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM webhook_deliveries")
        .fetch_one(&sys.db.pool)
        .await
        .expect("counting deliveries")
}

/// Waits until the fake GitHub's background deliveries were answered and
/// every delivery's work after the answer is done.
async fn settled(sys: &System) {
    sys.github.settle().await;
    let deadline = tokio::time::Instant::now() + WORK_LIMIT;
    loop {
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM webhook_deliveries WHERE work IS NOT NULL AND processed_at IS NULL",
        )
        .fetch_one(&sys.db.pool)
        .await
        .expect("counting unfinished deliveries");
        if left == 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{left} deliveries still have work after {WORK_LIMIT:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until `pick` holds of the thread's watches; returns them.
async fn wait_watches(
    sys: &System,
    thread: Uuid,
    what: &str,
    pick: impl Fn(&[(String, Option<String>, Option<i64>, i32)]) -> bool,
) -> Vec<(String, Option<String>, Option<i64>, i32)> {
    let deadline = tokio::time::Instant::now() + STATE_LIMIT;
    loop {
        let w = watches(sys, thread).await;
        if pick(&w) {
            return w;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the watches never showed {what}: {w:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The agent's messages among `events`.
fn agent_texts(events: &[StoredEvent]) -> Vec<String> {
    events
        .iter()
        .filter(|e| e.event_type == "item.completed" && e.data["item"]["kind"] == "agent_message")
        .filter_map(|e| e.data["item"]["text"].as_str().map(str::to_owned))
        .collect()
}

/// The completed tool calls among `events`: `tool status: output`.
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

#[tokio::test(flavor = "multi_thread")]
async fn failing_ci_wakes_a_cold_thread() {
    let sys = system_or_skip!("failing_ci_wakes_a_cold_thread", Options::sleepy());
    let branch = "nanode/ci";

    // The user linked GitHub through the whole flow; the client sees it.
    let repos = sys
        .run_nanode(&sys.device, &["github", "repos", "--json"], TURN_LIMIT)
        .await;
    assert_eq!(repos.code(), 0, "nanode github repos: {}", repos.stderr);
    let linked = repos.records().0.first().cloned().expect("a record");
    assert_eq!(linked["github_login"], REPO_OWNER);
    assert_eq!(
        linked["installations"][0]["repos"],
        json!([{ "owner": REPO_OWNER, "name": REPO_NAME, "default_branch": "main" }])
    );

    // 1. A thread pushes a branch and opens a pull request.
    let prompt = format!(
        "Add a feature on a branch and open a pull request.\n\n{}",
        script(&[
            &format!(
                "bash: git checkout -q -b {branch} && echo 'feature' > feature.txt && git add feature.txt \
                 && git commit -qm 'Add the feature' && git push -q origin {branch}"
            ),
            r#"tool: open_pull_request {"title": "Add the feature", "body": "Adds it."}"#,
            "say: Opened the pull request.",
        ])
    );
    let thread = run_turn(&sys, &prompt).await;
    let pushed = sys
        .github
        .branch_head(REPO_OWNER, REPO_NAME, branch)
        .expect("the branch was pushed");
    let pulls = sys.github.pull_requests(REPO_OWNER, REPO_NAME);
    assert_eq!(pulls.len(), 1, "{pulls:?}");
    let pr = i64::try_from(pulls[0].number).expect("a pull request number");
    // The accepted push made a watch, and the pull request is on it.
    wait_watches(
        &sys,
        thread,
        "the branch at the pushed commit with its pull request",
        |w| w == [(branch.to_owned(), Some(pushed.clone()), Some(pr), 0)],
    )
    .await;

    // 2. It goes cold: its machine is destroyed.
    let old_machine = sys.only_machine(thread).await;
    sys.set_sleep_intervals(1, 1).await;
    let cold = sys.wait_state(thread, "cold", STATE_LIMIT).await;
    assert!(!cold.capsule_stale, "{cold:?}");
    assert!(
        sys.machines_of(thread).await.is_empty(),
        "no machine for a cold thread"
    );
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let cold_seq = sys.stored_events(thread).await.last().map_or(0, |e| e.seq);

    // 3. CI fails on the branch's head and GitHub delivers the signed
    // webhook. The fake model's script rides in the job's log, which the
    // trigger quotes as data.
    let marker = format!("FAILURE-{}", Uuid::new_v4().simple());
    let reaction = script(&[
        &format!(
            "say: CI failed; fixing it.\nrecall: {marker}\n\
             bash: echo 'fixed' >> feature.txt && git commit -qam 'Fix the test' && git push -q origin {branch}"
        ),
        "say: Pushed the fix.",
    ]);
    let log = format!(
        "running 3 tests\ntest greeting ... ok\ntest feature ... FAILED\n{marker}: expected 'fixed'\n{reaction}error: 1 test failed\n"
    );
    sys.github
        .script_ci(
            REPO_OWNER,
            REPO_NAME,
            branch,
            CiScript::fails("test", log.as_bytes()),
        )
        .expect("scripting CI");
    let failed = sys
        .github
        .run_ci(REPO_OWNER, REPO_NAME, branch)
        .await
        .expect("running CI");
    assert_eq!(
        (failed.conclusion.as_str(), failed.head_sha.as_str()),
        ("failure", pushed.as_str())
    );
    let delivery = failed.deliveries.first().cloned().expect("a delivery");
    let sent = sys
        .github
        .deliveries()
        .into_iter()
        .find(|d| d.guid == delivery)
        .expect("the delivery");
    assert_eq!(sent.status(), Some(200), "{sent:?}");

    // 4. The trigger: stored as an input, quoting what failed.
    let trigger = sys
        .wait_stored_event(thread, WORK_LIMIT, "trigger.received", |e| {
            e.event_type == "trigger.received" && e.seq > cold_seq
        })
        .await;
    assert_eq!(trigger.data["source"], "github_ci");
    assert_eq!(
        trigger.data["trigger_id"],
        format!("github_ci:{}:{}", failed.id, failed.attempt)
    );
    assert_eq!(trigger.data["summary"], format!("CI failed: CI on {branch}"));
    let text = trigger.data["text"].as_str().expect("the trigger's text");
    assert!(
        text.starts_with("A CI run failed on the branch you pushed."),
        "{text}"
    );
    assert!(text.contains(&format!("Branch: {branch}\n")), "{text}");
    assert!(text.contains("Failed jobs: test\n"), "{text}");
    assert!(
        text.contains(&format!("\n----- log -----\n{log}----- end of log -----\n")),
        "{text}"
    );
    assert_eq!(trigger.data["ref"]["head_sha"], pushed.as_str());

    // 5. It woke the cold thread, which is restored on a new machine, and
    // the agent saw the failure, fixed it and pushed to the same branch.
    let turn = sys
        .wait_stored_event(thread, TURN_LIMIT, "the turn the trigger started", |e| {
            e.event_type == "turn.started"
                && e.data["input_seqs"]
                    .as_array()
                    .is_some_and(|s| s.contains(&Value::from(trigger.seq)))
        })
        .await;
    assert_eq!(turn.data["trigger"], "trigger");
    sys.wait_stored_event(thread, TURN_LIMIT, "the trigger's turn.completed", |e| {
        e.event_type == "turn.completed" && e.turn_id == turn.turn_id
    })
    .await;
    let after: Vec<StoredEvent> = sys
        .stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.seq > cold_seq)
        .collect();
    assert!(
        after.iter().any(|e| e.event_type == "thread.state"
            && e.data["state"] == "waking"
            && e.data["reason"] == "trigger"),
        "woken by the trigger: {after:#?}"
    );
    assert!(
        after.iter().any(|e| e.event_type == "thread.restored"),
        "restored from its capsule: {after:#?}"
    );
    let new_machine = sys.only_machine(thread).await;
    assert_ne!(new_machine.sandbox.id, old_machine.sandbox.id, "a new machine");
    let turn_events: Vec<StoredEvent> = after
        .iter()
        .filter(|e| e.turn_id == turn.turn_id)
        .cloned()
        .collect();
    let texts = agent_texts(&turn_events);
    assert!(
        texts.contains(&format!("recall \"{marker}\": yes")),
        "the agent saw what failed: {texts:?}"
    );
    let outputs = tool_outputs(&turn_events);
    assert!(
        outputs.len() == 1 && outputs[0].starts_with("bash ok"),
        "{outputs:?}"
    );
    let fixed = sys
        .github
        .branch_head(REPO_OWNER, REPO_NAME, branch)
        .expect("the branch");
    assert_ne!(fixed, pushed, "the fix was pushed to the same branch");
    let commit = sys
        .github
        .commit_info(REPO_OWNER, REPO_NAME, &fixed)
        .expect("the fix");
    assert_eq!(commit.parents, [pushed.clone()]);

    // 6. The next CI run, on the fix, passes; the branch's failures in a
    // row go back to none.
    wait_watches(&sys, thread, "the branch at the fix, one failure", |w| {
        w == [(branch.to_owned(), Some(fixed.clone()), Some(pr), 1)]
    })
    .await;
    let passed = sys
        .github
        .run_ci(REPO_OWNER, REPO_NAME, branch)
        .await
        .expect("running CI");
    assert_eq!(
        (passed.conclusion.as_str(), passed.head_sha.as_str()),
        ("success", fixed.as_str())
    );
    settled(&sys).await;
    assert_eq!(
        watches(&sys, thread).await,
        [(branch.to_owned(), Some(fixed.clone()), Some(pr), 0)]
    );
    let quiet_seq = sys.stored_events(thread).await.last().map_or(0, |e| e.seq);
    let rows = delivery_rows(&sys).await;

    // 7. The same delivery again does nothing.
    let again = sys.github.redeliver(&delivery).await.expect("redelivering");
    assert_eq!(again.status(), Some(200), "{again:?}");
    settled(&sys).await;
    assert_eq!(delivery_rows(&sys).await, rows, "a delivery is recorded once");

    // 8. A delivery with a bad signature is refused before anything is
    // read: a failure on the fix's head that would otherwise trigger.
    let mut forged = sent.payload.clone();
    forged["workflow_run"]["id"] = json!(failed.id + 1_000_000);
    forged["workflow_run"]["head_sha"] = json!(fixed);
    let refused = sys
        .github
        .send_badly_signed(sys.app.id, "workflow_run", &forged)
        .await
        .expect("sending a badly signed delivery");
    assert_eq!(refused.status(), Some(401), "{refused:?}");
    assert_eq!(delivery_rows(&sys).await, rows, "nothing was recorded");

    // 9. A failure on a branch no thread pushed does nothing.
    let elsewhere = "feature/elsewhere";
    sys.github
        .commit(
            REPO_OWNER,
            REPO_NAME,
            elsewhere,
            &[("other.txt", "other\n")],
            "Elsewhere",
        )
        .expect("a branch made on GitHub");
    sys.github
        .script_ci(
            REPO_OWNER,
            REPO_NAME,
            elsewhere,
            CiScript::fails("test", b"boom\n"),
        )
        .expect("scripting CI");
    let unwatched = sys
        .github
        .run_ci(REPO_OWNER, REPO_NAME, elsewhere)
        .await
        .expect("running CI");
    assert_eq!(unwatched.conclusion, "failure");
    settled(&sys).await;
    assert_eq!(delivery_rows(&sys).await, rows + 1, "recorded, and ignored");

    // None of the three reached the thread.
    assert_eq!(events_of(&sys, thread, "trigger.received").await.len(), 1);
    let later: Vec<String> = sys
        .stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.seq > quiet_seq)
        .map(|e| e.event_type)
        .filter(|t| t != "capsule.written")
        .collect();
    assert!(later.is_empty(), "nothing happened to the thread: {later:?}");
    assert_eq!(
        watches(&sys, thread).await,
        [(branch.to_owned(), Some(fixed), Some(pr), 0)]
    );
    sys.stop().await;
}
