//! Phase 6's exit tests (docs/specs/p6-overview.md, "The exit tests";
//! docs/specs/p6-e2e.md). Fake-only: every vendor is a fake (the model,
//! Supabase Auth, GitHub and its CI, S3); Postgres, the control plane,
//! `nanoded`, Pi and git are real, the sandbox provider is the local one,
//! and the client is the real `nanode` binary. The user's GitHub account is
//! linked through the whole linking flow when the system starts.

use std::time::Duration;

use nanode_e2e::{
    Options, REPO_NAME, REPO_OWNER, Records, StoredEvent, System, captured_log, files_containing,
    system_or_skip,
};
use nanode_fakes::anthropic::script;
use nanode_fakes::github::{CiScript, RunOrigin};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;
use tokio::process::ChildStdin;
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

/// Sends `text` to the thread with `nanode send` and waits for the turn it
/// starts to complete; returns that turn's events.
async fn send_turn(sys: &System, thread: Uuid, text: &str) -> Vec<StoredEvent> {
    let out = sys
        .run_nanode(
            &sys.device,
            &["send", &thread.to_string(), text, "--json"],
            TURN_LIMIT,
        )
        .await;
    assert_eq!(out.code(), 0, "nanode send: {}", out.stderr);
    let seq = out
        .records()
        .0
        .first()
        .and_then(|r| r["seq"].as_i64())
        .expect("send prints its seq");
    let started = sys
        .wait_stored_event(thread, TURN_LIMIT, "the message's turn.started", |e| {
            e.event_type == "turn.started"
                && e.data["input_seqs"]
                    .as_array()
                    .is_some_and(|s| s.contains(&Value::from(seq)))
        })
        .await;
    sys.wait_stored_event(thread, TURN_LIMIT, "the message's turn.completed", |e| {
        e.event_type == "turn.completed" && e.turn_id == started.turn_id
    })
    .await;
    sys.stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.turn_id == started.turn_id)
        .collect()
}

/// How many times a `nanode term --json` reconnected, by its output.
fn reconnects(lines: &[String]) -> usize {
    Records::parse(lines).client("reconnected").len()
}

/// The terminal text a `nanode term --json` printed after its `after`-th
/// reconnect (0: all of it).
fn term_text(lines: &[String], after: usize) -> String {
    let mut seen = 0;
    let mut text = String::new();
    for r in Records::parse(lines).0 {
        if r["client"] == "reconnected" {
            seen += 1;
        } else if r["client"] == "output" && seen >= after {
            text.push_str(r["text"].as_str().unwrap_or(""));
        }
    }
    text
}

/// Types `keys` into a `nanode term` through its standard input.
async fn type_into(keys: &mut ChildStdin, text: &str) {
    keys.write_all(text.as_bytes()).await.expect("typing");
    keys.flush().await.expect("typing");
}

/// The tables of the test's database, any schema, with a row whose text
/// holds `needle` or its bytes in hex (as a `bytea` reads).
async fn tables_holding(sys: &System, needle: &str) -> Vec<String> {
    let tables: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_schema::text, table_name::text FROM information_schema.tables \
         WHERE table_type = 'BASE TABLE' AND table_schema NOT IN ('pg_catalog', 'information_schema')",
    )
    .fetch_all(&sys.db.pool)
    .await
    .expect("listing the tables");
    assert!(tables.len() > 10, "the schema's tables: {tables:?}");
    let hex = hex::encode(needle.as_bytes());
    let mut found = Vec::new();
    for (schema, table) in tables {
        let name = format!(
            "\"{}\".\"{}\"",
            schema.replace('"', "\"\""),
            table.replace('"', "\"\"")
        );
        let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {name} AS r WHERE strpos(r::text, $1) > 0 OR strpos(r::text, $2) > 0"
        )))
        .bind(needle)
        .bind(&hex)
        .fetch_one(&sys.db.pool)
        .await
        .unwrap_or_else(|e| panic!("reading {name}: {e}"));
        if rows > 0 {
            found.push(name);
        }
    }
    found
}

/// Every object in the fake S3 holding `needle`, zstd objects (the tar
/// archives of a capsule) read decompressed.
fn objects_holding(sys: &System, needle: &str) -> Vec<String> {
    sys.s3
        .keys()
        .into_iter()
        .filter(|key| {
            let bytes = sys.s3.object(key).map(|b| b.to_vec()).unwrap_or_default();
            let plain = zstd::decode_all(bytes.as_slice()).unwrap_or(bytes);
            plain.windows(needle.len()).any(|w| w == needle.as_bytes())
        })
        .collect()
}

/// The mark and the quoted log of a CI trigger's text: what lies between
/// `----- log <mark> -----` and `----- end of log <mark> -----`, the mark
/// 16 hex digits (webhooks.md, CI runs).
fn quoted_log(text: &str) -> Option<(&str, &str)> {
    const OPEN: &str = "\n----- log ";
    let at = text.find(OPEN)? + OPEN.len();
    let mark = text.get(at..at + 16)?;
    if !mark.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rest = text.get(at + 16..)?.strip_prefix(" -----\n")?;
    let end = rest.find(&format!("----- end of log {mark} -----\n"))?;
    Some((mark, &rest[..end]))
}

/// A line of a job's log without the time GitHub puts at its start
/// (`2026-12-03T17:04:05.1234567Z `); `None` when it has none.
fn without_timestamp(line: &str) -> Option<&str> {
    let (stamp, rest) = (line.get(..28)?, line.get(28..)?.strip_prefix(' ')?);
    let shape = stamp.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        10 => b == b'T',
        13 | 16 => b == b':',
        19 => b == b'.',
        27 => b == b'Z',
        _ => b.is_ascii_digit(),
    });
    shape.then_some(rest)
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
    // The client links again itself: `nanode github link` prints the URLs,
    // the browser ends at a page with a link code, and the client reads it.
    let (mut link, mut keys) = sys.spawn_nanode_piped(&sys.device, &["github", "link", "--json"]);
    let urls = link
        .wait_for(TURN_LIMIT, "the linking URLs", |r| r["url"].is_string())
        .await;
    let code = sys
        .link_code_from(urls["url"].as_str().unwrap_or(""), &sys.github_user)
        .await
        .expect("the browser's part of linking");
    type_into(&mut keys, &format!("{code}\n")).await;
    drop(keys);
    let linked = link.finish(TURN_LIMIT).await;
    assert_eq!(linked.code(), 0, "nanode github link: {}", linked.stderr);
    assert_eq!(linked.records().0.last(), Some(&json!({ "linked": true })));
    // A code works once; `--code` finishes a linking started elsewhere.
    let again = sys
        .run_nanode(&sys.device, &["github", "link", "--code", &code], TURN_LIMIT)
        .await;
    assert_ne!(again.code(), 0, "a used code: {}", again.stdout());
    assert!(again.stderr.contains("did not work"), "{}", again.stderr);
    let (status, urls) = sys
        .api(reqwest::Method::GET, "/v1/github/install-url", None)
        .await;
    assert_eq!(status, 200, "{urls}");
    let code = sys
        .link_code_from(urls["url"].as_str().unwrap_or(""), &sys.github_user)
        .await
        .expect("the browser's part of linking");
    let linked = sys
        .run_nanode(&sys.device, &["github", "link", "--code", &code], TURN_LIMIT)
        .await;
    assert_eq!(linked.code(), 0, "nanode github link --code: {}", linked.stderr);

    // 1. A thread pushes a branch and opens a pull request. Its script
    // also holds the agent's reaction to the CI failure (steps 4 and 5):
    // the fake model answers from the newest message holding a script, and
    // the trigger holds none (a job log's lines start with GitHub's
    // timestamps, so a script cannot ride in it). `recall` shows whether
    // the failure's marker reached the model, the scripts left out.
    let marker = format!("FAILURE-{}", Uuid::new_v4().simple());
    let prompt = format!(
        "Add a feature on a branch and open a pull request.\n\n{}",
        script(&[
            &format!(
                "bash: git checkout -q -b {branch} && echo 'feature' > feature.txt && git add feature.txt \
                 && git commit -qm 'Add the feature' && git push -q origin {branch}"
            ),
            r#"tool: open_pull_request {"title": "Add the feature", "body": "Adds it."}"#,
            &format!("say: Opened the pull request.\nrecall: {marker}"),
            &format!(
                "say: CI failed; fixing it.\nrecall: {marker}\n\
                 bash: echo 'fixed' >> feature.txt && git commit -qam 'Fix the test' && git push -q origin {branch}"
            ),
            "say: Pushed the fix.",
        ])
    );
    let thread = run_turn(&sys, &prompt).await;
    let texts = agent_texts(&sys.stored_events(thread).await);
    assert!(
        texts.contains(&format!("recall \"{marker}\": no")),
        "the marker is not known before CI fails: {texts:?}"
    );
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
    // webhook. The job's log carries the marker; the trigger quotes it as
    // data.
    let log = format!(
        "running 3 tests\ntest greeting ... ok\ntest feature ... FAILED\n{marker}: expected 'fixed'\nerror: 1 test failed\n"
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
    // The quote is the job's log as GitHub serves it, a timestamp at the
    // start of each line, between two lines with a mark made for it.
    let (mark, quoted) = quoted_log(text).unwrap_or_else(|| panic!("a quoted log: {text}"));
    assert!(
        text.contains(&format!("between the two lines marked\n{mark}.")),
        "{text}"
    );
    let lines: Option<Vec<&str>> = quoted.lines().map(without_timestamp).collect();
    assert_eq!(
        lines.unwrap_or_else(|| panic!("every quoted line has a timestamp: {quoted}")),
        log.lines().collect::<Vec<_>>()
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
    assert_eq!(commit.parents, std::slice::from_ref(&pushed));

    // 6. The next CI run, on the fix, passes. That changes nothing: only a
    // message from the user starts the count of failures again.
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
        [(branch.to_owned(), Some(fixed.clone()), Some(pr), 1)]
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

    // 10. A stranger's pull request from a fork, its branch named as the
    // thread's and holding the thread's commit, fails CI: nothing wakes.
    sys.github
        .script_ci(
            REPO_OWNER,
            REPO_NAME,
            branch,
            CiScript::fails("test", format!("{marker}: from a fork\n").as_bytes()),
        )
        .expect("scripting CI");
    let forked = sys
        .github
        .run_ci_as(
            REPO_OWNER,
            REPO_NAME,
            branch,
            &fixed,
            RunOrigin::ForkPullRequest {
                owner: "stranger".to_owned(),
            },
        )
        .await
        .expect("running CI for the fork's pull request");
    assert_eq!(
        (
            forked.conclusion.as_str(),
            forked.head_sha.as_str(),
            forked.deliveries.len()
        ),
        ("failure", fixed.as_str(), 1)
    );
    settled(&sys).await;
    assert_eq!(delivery_rows(&sys).await, rows + 2, "recorded, and ignored");

    // None of the four reached the thread.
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
        [(branch.to_owned(), Some(fixed), Some(pr), 1)]
    );
    sys.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_is_shared() {
    let sys = system_or_skip!("a_terminal_is_shared");
    let tag = format!("typed-{}", Uuid::new_v4().simple());

    // 1. The agent runs a command that prints a line and then reads one
    // from its terminal: it cannot finish until the user types.
    let prompt = format!(
        "Ask me something in the shell.\n\n{}",
        script(&[
            r#"bash: echo started-$((2+3)); read -r reply; echo "reply=$reply""#,
            "say: Got the reply.",
        ])
    );
    let mut run = sys.spawn_nanode(&sys.device, &["run", "--repo", REPO, "--json", &prompt]);
    let first = run
        .wait_for(TURN_LIMIT, "the thread's first event", |r| r["op"] == "event")
        .await;
    let thread = first["event"]["thread_id"]
        .as_str()
        .and_then(|t| Uuid::parse_str(t).ok())
        .expect("an event names its thread");
    let tid = thread.to_string();

    // The client opens the `agent` terminal while the command runs and sees
    // its output.
    let (mut agent_term, mut agent_keys) =
        sys.spawn_nanode_piped(&sys.device, &["term", &tid, "--terminal", "agent", "--json"]);
    let attached = agent_term
        .wait_for(TURN_LIMIT, "term.attached to agent", |r| {
            r["op"] == "term.attached"
        })
        .await;
    assert_eq!(attached["terminal_id"], "agent", "{attached}");
    agent_term
        .wait_lines(TURN_LIMIT, "the agent's command's output", |l| {
            term_text(l, 0).contains("started-5")
        })
        .await;
    assert!(
        events_of(&sys, thread, "turn.completed").await.is_empty(),
        "the command is still running"
    );
    // What the user types there is the command's input.
    type_into(&mut agent_keys, &format!("{tag}\r")).await;
    agent_term
        .wait_lines(TURN_LIMIT, "the command's answer", |l| {
            term_text(l, 0).contains(&format!("reply={tag}"))
        })
        .await;
    let out = run.finish(TURN_LIMIT).await;
    assert_eq!(out.code(), 0, "nanode run: {}\n{}", out.stderr, out.stdout());
    let outputs = tool_outputs(&sys.stored_events(thread).await);
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    assert!(
        outputs[0].starts_with("bash ok: ")
            && outputs[0].contains("started-5\n")
            && outputs[0].contains(&format!("reply={tag}"))
            && !outputs[0].contains('\u{1b}'),
        "the agent's result is the command's output: {outputs:?}"
    );

    // 2. A terminal of the client's own: it types a command and reads the
    // answer.
    let (mut own_term, mut own_keys) = sys.spawn_nanode_piped(&sys.device, &["term", &tid, "--json"]);
    let attached = own_term
        .wait_for(TURN_LIMIT, "term.attached to a new terminal", |r| {
            r["op"] == "term.attached"
        })
        .await;
    let own_id = attached["terminal_id"]
        .as_str()
        .expect("a terminal id")
        .to_owned();
    assert!(own_id.starts_with('u'), "a user terminal: {attached}");
    type_into(&mut own_keys, "echo own-$((6*7))\r").await;
    own_term
        .wait_lines(TURN_LIMIT, "the answer in the user's terminal", |l| {
            term_text(l, 0).contains("own-42")
        })
        .await;
    assert!(
        !term_text(own_term.lines(), 0).contains("started-5"),
        "a terminal of its own"
    );

    // 3. After a reconnect each attaches again to the same terminal and
    // gets its scrollback.
    sys.cut_client_connections();
    agent_term
        .wait_lines(
            TURN_LIMIT,
            "the agent terminal's scrollback after a reconnect",
            |l| reconnects(l) >= 1 && term_text(l, 1).contains(&format!("reply={tag}")),
        )
        .await;
    own_term
        .wait_lines(
            TURN_LIMIT,
            "the user terminal's scrollback after a reconnect",
            |l| reconnects(l) >= 1 && term_text(l, 1).contains("own-42"),
        )
        .await;
    for (term, id) in [(&agent_term, "agent"), (&own_term, own_id.as_str())] {
        let attaches: Vec<Value> = Records::parse(term.lines()).ops("term.attached");
        assert_eq!(attaches.len(), 2, "attached again once: {attaches:?}");
        assert!(attaches.iter().all(|a| a["terminal_id"] == id), "{attaches:?}");
    }

    // 4. What the user types into the `agent` terminal changes what the
    // agent's next command sees.
    type_into(
        &mut agent_keys,
        &format!("export DEMO_NOTE={tag}; echo note-$((1+1))\r"),
    )
    .await;
    agent_term
        .wait_lines(TURN_LIMIT, "the user's command in the agent terminal", |l| {
            term_text(l, 1).contains("note-2")
        })
        .await;
    let events = send_turn(
        &sys,
        thread,
        &format!(
            "What is the note?\n\n{}",
            script(&[r#"bash: echo "note=$DEMO_NOTE""#, "say: That is the note."])
        ),
    )
    .await;
    let outputs = tool_outputs(&events);
    assert_eq!(outputs, [format!("bash ok: note={tag}\n")], "the agent saw it");
    agent_term
        .wait_lines(TURN_LIMIT, "the agent's next command in the terminal", |l| {
            term_text(l, 1).contains(&format!("note={tag}"))
        })
        .await;

    // 5. `--exec` on the user's terminal: its scrollback, then the answer.
    let exec = sys
        .run_nanode(
            &sys.device,
            &[
                "term",
                &tid,
                "--terminal",
                &own_id,
                "--exec",
                "echo exec-$((3*3))",
            ],
            TURN_LIMIT,
        )
        .await;
    assert_eq!(exec.code(), 0, "nanode term --exec: {}", exec.stderr);
    let shown = exec.stdout();
    assert!(shown.contains("own-42") && shown.contains("exec-9"), "{shown}");

    drop((agent_keys, own_keys));
    agent_term.kill().await;
    own_term.kill().await;
    let opened: Vec<Value> = events_of(&sys, thread, "terminal.opened")
        .await
        .into_iter()
        .map(|e| e.data["terminal_id"].clone())
        .collect();
    assert_eq!(opened, [json!("agent"), json!(own_id)], "each made once");
    sys.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_reaches_the_agent_only() {
    const NAME: &str = "DEMO_API_TOKEN";
    let sys = system_or_skip!("a_secret_reaches_the_agent_only", Options::sleepy());
    let value = format!("nanode-dummy-secret-{}", Uuid::new_v4().simple());
    let digest = hex::encode(Sha256::digest(value.as_bytes()));
    let redacted = format!("[redacted:{NAME}]");

    // 1. A thread whose agent does not have it yet.
    let thread = run_turn(
        &sys,
        &format!(
            "Is the token there?\n\n{}",
            script(&[
                &format!("bash: echo \"before=${{{NAME}:-none}}\""),
                "say: Looked.",
            ])
        ),
    )
    .await;
    assert_eq!(
        tool_outputs(&sys.stored_events(thread).await),
        ["bash ok: before=none\n"]
    );

    // 2. The user sets it through the API; the value is read from standard
    // input and never shown again.
    let set = sys
        .run_nanode_with_input(
            &sys.device,
            &["secrets", "set", NAME],
            format!("{value}\n").as_bytes(),
            TURN_LIMIT,
        )
        .await;
    assert_eq!(set.code(), 0, "nanode secrets set: {}", set.stderr);
    let list = sys
        .run_nanode(&sys.device, &["secrets", "--json"], TURN_LIMIT)
        .await;
    assert_eq!(list.code(), 0, "nanode secrets: {}", list.stderr);
    let listed = list.records().0.first().cloned().expect("a record");
    let names: Vec<&Value> = listed["secrets"]
        .as_array()
        .map(|s| s.iter().map(|s| &s["name"]).collect())
        .unwrap_or_default();
    assert_eq!(names, [NAME], "{listed}");
    for out in [&set, &list] {
        assert!(!out.stdout().contains(&value) && !out.stderr.contains(&value));
    }

    // 3. The thread goes cold; on its next wake its machine starts afresh.
    sys.set_sleep_intervals(1, 1).await;
    sys.wait_state(thread, "cold", STATE_LIMIT).await;
    assert!(sys.machines_of(thread).await.is_empty());
    sys.set_sleep_intervals(AWAKE.0, AWAKE.1).await;
    let cold_seq = sys.stored_events(thread).await.last().map_or(0, |e| e.seq);

    // 4. The agent has it, and prints it; its message repeats what it
    // printed. A client follows the thread meanwhile. The message streams in
    // one delta; a value split across deltas is the daemon's own test
    // (`a_value_split_across_deltas_is_never_sent_and_other_text_is_not_held`).
    let watch = sys.spawn_nanode(&sys.device, &["watch", &thread.to_string(), "--json"]);
    let events = send_turn(
        &sys,
        thread,
        &format!(
            "Show me the token.\n\n{}",
            script(&[
                &format!("bash: printf %s \"${NAME}\" | sha256sum; echo \"token=${NAME}\""),
                "chunk: 4096\necho-result",
            ])
        ),
    )
    .await;
    let restored = sys
        .stored_events(thread)
        .await
        .into_iter()
        .any(|e| e.seq > cold_seq && e.event_type == "thread.restored");
    assert!(restored, "the wake restored the thread on a new machine");
    let outputs = tool_outputs(&events);
    assert_eq!(
        outputs,
        [format!("bash ok: {digest}  -\ntoken={redacted}\n")],
        "in the agent's environment, and shown redacted"
    );
    let texts = agent_texts(&events);
    assert_eq!(
        texts,
        [format!("{digest}  -\ntoken={redacted}\n")],
        "the agent's message, redacted"
    );
    let watched = watch.kill().await;
    assert!(
        watched.stdout().contains(&redacted),
        "the client saw the event: {}",
        watched.stdout()
    );
    let seen: Vec<String> = watched
        .lines
        .iter()
        .filter(|l| l.contains(&value))
        .map(|l| l.replace(&value, "<THE VALUE>"))
        .collect();
    assert!(seen.is_empty(), "the client never saw the value: {seen:#?}");

    // 5. Nowhere the test can read holds it while the machine runs, except
    // the harness's own session log inside the machine, which the contract
    // leaves as it was (daemon-protocol.md, Secrets).
    let machine = sys.machine_dir(&sys.only_machine(thread).await);
    let live: Vec<_> = files_containing(&sys.dir(), &[&value])
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| !path.starts_with(machine.join("var/lib/nanode/pi-sessions")))
        .collect();
    assert!(
        live.is_empty(),
        "files holding it while the machine runs: {live:?}"
    );
    assert!(
        !captured_log().windows(value.len()).any(|w| w == value.as_bytes()),
        "no log line holds it"
    );

    // 6. It sleeps again: the capsule written now holds the turn that
    // printed the value.
    sys.set_sleep_intervals(1, 1).await;
    sys.wait_state(thread, "cold", STATE_LIMIT).await;
    sys.assert_latest_capsule_verified(thread).await;
    assert!(
        !objects_holding(&sys, &redacted).is_empty(),
        "the capsule's copy of the session log holds the redacted output"
    );
    assert_eq!(
        objects_holding(&sys, &value),
        Vec::<String>::new(),
        "no blob holds it"
    );
    assert_eq!(
        tables_holding(&sys, &value).await,
        Vec::<String>::new(),
        "no table holds it"
    );
    assert!(
        !tables_holding(&sys, &redacted).await.is_empty(),
        "the events hold the redacted output"
    );
    assert_eq!(
        files_containing(&sys.dir(), &[&value]),
        Vec::new(),
        "no file the test can read holds it"
    );
    let log = captured_log();
    let id = thread.to_string();
    assert!(
        log.windows(id.len()).any(|w| w == id.as_bytes()),
        "the log holds the control plane's records of the thread"
    );
    assert!(
        !log.windows(value.len()).any(|w| w == value.as_bytes()),
        "no log line holds it"
    );
    sys.stop().await;
}
