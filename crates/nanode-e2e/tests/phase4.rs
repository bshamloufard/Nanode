//! Phase 4's exit tests (docs/specs/p4-overview.md, "The exit tests";
//! docs/specs/p4-e2e.md). Fake-only: every vendor is a fake (the model,
//! Supabase Auth, GitHub, S3, Apple's push service); Postgres, the control
//! plane, `nanoded`, Pi and git are real, the sandbox provider is the local
//! one, and the client is the real `nanode` binary, with a socket of the
//! harness standing in for the app where the app's `presence` is needed.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nanode_control::pricing::{MeteredUsage, PriceTable};
use nanode_e2e::{
    LOCAL_MACHINE_MICROS_PER_SEC, Options, REPO_NAME, REPO_OWNER, StoredEvent, System, system_or_skip,
};
use nanode_fakes::anthropic::{RecordedCall, Usage, script, usage_for};
use nanode_fakes::apns::ApnsPush;
use nanode_proto::client::MAX_MESSAGE_TEXT_BYTES;
use nanode_sandbox::local::{RunChange, most_running};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

const REPO: &str = "acme/web";

/// The longest a single scripted turn may take, start-up included. Each
/// takes seconds; this only stops a broken run from hanging.
const TURN_LIMIT: Duration = Duration::from_secs(120);

/// The longest a thread may take to reach a state once it is due.
const STATE_LIMIT: Duration = Duration::from_secs(60);

/// How long a test waits to show that a push did not arrive. Pushes are
/// sent from memory right after the commit, in milliseconds.
const NO_PUSH_WINDOW: Duration = Duration::from_millis(300);

/// Intervals long enough that a warm thread does not go cold during a test.
const WARM_TO_COLD_SECS: u64 = 3600;

/// A text that names one thread and no other, in its prompt, workspace,
/// branch and everything the model is sent.
fn marker(i: usize) -> String {
    format!("mark-{i:02}-{}", &Uuid::new_v4().simple().to_string()[..10])
}

/// `nanode settings set <key> <value>`.
async fn set(sys: &System, key: &str, value: &str) {
    let out = sys
        .run_nanode(
            &sys.device,
            &["settings", "set", key, value, "--json"],
            Duration::from_secs(30),
        )
        .await;
    assert_eq!(out.code(), 0, "nanode settings set {key}: {}", out.stderr);
}

/// `POST /v1/threads` on `acme/web` with `prompt` as the first message,
/// as a client sends it; returns the thread.
async fn create_thread(sys: &System, prompt: &str) -> Uuid {
    let id = Uuid::new_v4();
    let body = json!({
        "id": id,
        "repo": { "provider": "github", "owner": REPO_OWNER, "name": REPO_NAME },
        "message": { "client_msg_id": Uuid::new_v4().to_string(), "text": prompt },
    });
    let (status, thread) = sys.api(Method::POST, "/v1/threads", Some(body)).await;
    assert_eq!(status, 201, "creating a thread: {thread}");
    id
}

/// `GET /v1/threads/{id}`.
async fn thread_of(sys: &System, thread: Uuid) -> Value {
    let (status, value) = sys.api(Method::GET, &format!("/v1/threads/{thread}"), None).await;
    assert_eq!(status, 200, "reading thread {thread}: {value}");
    value
}

/// `nanode send`; returns the message's `seq`.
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

/// The first `turn.completed` after `after`.
async fn completed_after(sys: &System, thread: Uuid, after: i64, limit: Duration) -> StoredEvent {
    sys.wait_stored_event(thread, limit, "a turn.completed", |e| {
        e.event_type == "turn.completed" && e.seq > after
    })
    .await
}

/// What is left of `limit` counted from `began`; panics when nothing is.
fn left(began: Instant, limit: Duration, what: &str) -> Duration {
    limit
        .checked_sub(began.elapsed())
        .filter(|d| !d.is_zero())
        .unwrap_or_else(|| panic!("{what}: over {limit:?} since the start"))
}

/// The model calls the fake answered whose request carries `marker`.
fn calls_with(sys: &System, marker: &str) -> Vec<RecordedCall> {
    sys.anthropic
        .message_calls()
        .into_iter()
        .filter(|c| c.status == 200 && c.contains(marker))
        .collect()
}

/// Every answered model call carries exactly one of `markers`.
fn assert_each_call_names_one_thread(sys: &System, markers: &[String]) {
    for call in sys.anthropic.message_calls() {
        let named: Vec<&String> = markers.iter().filter(|m| call.contains(m)).collect();
        assert_eq!(named.len(), 1, "model call {} names {named:?}", call.seq);
    }
}

/// The JSON of every stored event of the thread, as one text.
async fn events_text(sys: &System, thread: Uuid) -> String {
    sys.stored_events(thread)
        .await
        .iter()
        .map(|e| e.data.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The thread's machine keys in the provider's run log.
fn machine_keys(log: &[RunChange], thread: Uuid) -> Vec<String> {
    let prefix = format!("nanode-{thread}-");
    let mut keys: Vec<String> = log
        .iter()
        .filter(|c| c.key.starts_with(&prefix))
        .map(|c| c.key.clone())
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

// ---- Ten threads ------------------------------------------------------------

/// The user's cap in the ten-thread test.
const CAP: usize = 4;

/// How long all ten threads may take, from the first being sent to the last
/// being asleep. See [`ten_threads_in_parallel`] for why this number.
const TEN_LIMIT: Duration = Duration::from_secs(90);

/// When each thread was first seen out of `cold`, by a poll of the
/// database every few milliseconds: the poll's number. A poll reads one
/// snapshot, so a thread seen started in a poll where another is not was
/// started after it.
struct StartOrder {
    seen: Arc<Mutex<HashMap<Uuid, u64>>>,
    task: tokio::task::JoinHandle<()>,
}

impl StartOrder {
    fn watch(sys: &System) -> Self {
        let seen = Arc::new(Mutex::new(HashMap::new()));
        let pool = sys.db.pool.clone();
        let user = sys.user.id;
        let kept = seen.clone();
        let task = tokio::spawn(async move {
            for poll in 0u64.. {
                let started: Vec<Uuid> =
                    sqlx::query_scalar("SELECT id FROM threads WHERE user_id = $1 AND state <> 'cold'")
                        .bind(user)
                        .fetch_all(&pool)
                        .await
                        .unwrap_or_default();
                {
                    let mut seen = kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    for id in started {
                        seen.entry(id).or_insert(poll);
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        Self { seen, task }
    }

    fn stop(self) -> HashMap<Uuid, u64> {
        self.task.abort();
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// What each of the ten threads is asked to do: write its marker to a file,
/// run a command for a few seconds, and push a branch named after it.
fn ten_prompt(marker: &str) -> String {
    format!(
        "Record the work as {marker}.\n\n{}",
        script(&[
            &format!(
                "say: Working on {marker}.\n\
                 bash: echo '{marker}' > marker.txt && sleep 3 && git checkout -q -b nanode/{marker} \
                 && git add marker.txt && git commit -qm 'Add {marker}' \
                 && git push -q origin nanode/{marker} && echo pushed {marker}"
            ),
            &format!("say: Pushed nanode/{marker}."),
        ])
    )
}

/// Waits until the client sees the new thread placed: awake, or waiting
/// for a slot. Sending the next thread only then makes "the order they
/// were sent" the order they reached the queue (creating a thread starts
/// its wake in the background).
async fn wait_placed(sys: &System, thread: Uuid) -> bool {
    let deadline = Instant::now() + STATE_LIMIT;
    loop {
        let t = thread_of(sys, thread).await;
        if t["waiting_for_slot"] == true {
            return true;
        }
        if t["state"] != "cold" {
            return false;
        }
        assert!(Instant::now() < deadline, "thread {thread} never placed: {t}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Every blob of the thread's capsules in the fake S3, decompressed where
/// it is zstd (the tar archives), else as stored.
fn capsule_contents(sys: &System, thread: Uuid) -> Vec<(String, Vec<u8>)> {
    sys.capsule_keys(thread)
        .into_iter()
        .map(|key| {
            let bytes = sys.s3.object(&key).expect("a listed object").to_vec();
            let plain = zstd::decode_all(bytes.as_slice()).unwrap_or(bytes);
            (key, plain)
        })
        .collect()
}

fn holds(bytes: &[u8], needle: &str) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// Whether `bytes` hold `marker` other than as the name of the branch its
/// thread pushed (`nanode/<marker>`). The threads share one repository, so
/// a clone made after another thread pushed lists that branch among the
/// remote's refs: that comes from GitHub, not from another thread's data.
fn holds_beyond_branch_name(bytes: &[u8], marker: &str) -> bool {
    let text = String::from_utf8_lossy(bytes).replace(&format!("nanode/{marker}"), "");
    holds(text.as_bytes(), marker)
}

/// The files of a machine that hold another thread's marker other than as
/// that thread's branch name in the repository's own refs (under `.git`).
fn foreign_files(machine_dir: &std::path::Path, others: &[&str]) -> Vec<(std::path::PathBuf, String)> {
    nanode_e2e::files_containing(machine_dir, others)
        .into_iter()
        .filter(|(path, i)| {
            let in_git = path.components().any(|c| c.as_os_str() == ".git");
            let bytes = std::fs::read(path).unwrap_or_default();
            !in_git || holds_beyond_branch_name(&bytes, others[*i])
        })
        .map(|(path, i)| (path, others[i].to_owned()))
        .collect()
}

/// One user with `max_active_threads` 4 starts ten threads at once. All
/// ten finish; the provider never ran more than four machines; each
/// thread's events, workspace, capsule, branch and model calls hold its own
/// marker and no other; the six that waited showed `waiting_for_slot` and
/// started in the order they were sent.
///
/// Timing: [`TEN_LIMIT`] covers sending, all ten turns and all ten pauses.
/// Each turn sleeps 3 s and makes two model calls; with four at a time,
/// three waves of start-up, turn, one idle second and a pause cannot take
/// much under 13 s. On the 4-CPU machine this was written on it took 16 to
/// 18 s alone or beside the other phase 4 tests, and 24 to 25 s with the
/// phase 1 and phase 3 tests and a second copy of phase 4 running at the
/// same time. 90 s is between three and four times that worst case: room
/// for a loaded machine, while a slot that is never handed on fails in a
/// minute and a half instead of hanging. That at most four ran, and that
/// four did, is asserted from the provider's run log, not from timing.
#[tokio::test(flavor = "multi_thread")]
async fn ten_threads_in_parallel() {
    let sys = system_or_skip!("ten_threads_in_parallel", Options::sleepy());
    set(&sys, "max_active_threads", &CAP.to_string()).await;
    // One idle second, then the machine pauses and its slot is handed on.
    sys.set_sleep_intervals(1, WARM_TO_COLD_SECS).await;
    // A device watching the thread list, as the app's list screen does.
    let watcher = sys.socket(Uuid::new_v4()).await;
    let order = StartOrder::watch(&sys);

    let markers: Vec<String> = (1..=10).map(marker).collect();
    let began = Instant::now();
    let mut threads = Vec::new();
    let mut placed_waiting = Vec::new();
    for m in &markers {
        let thread = create_thread(&sys, &ten_prompt(m)).await;
        placed_waiting.push(wait_placed(&sys, thread).await);
        threads.push(thread);
    }
    let sent_in = began.elapsed();
    let expected_waiting: Vec<bool> = (0..threads.len()).map(|i| i >= CAP).collect();
    assert_eq!(
        placed_waiting, expected_waiting,
        "the first four start, the six others wait"
    );

    // The command-line client shows the six as waiting.
    let listed = sys
        .run_nanode(&sys.device, &["threads"], Duration::from_secs(30))
        .await;
    assert_eq!(listed.code(), 0, "nanode threads: {}", listed.stderr);
    for (i, thread) in threads.iter().enumerate() {
        let id = thread.to_string();
        let line = listed
            .lines
            .iter()
            .find(|l| l.contains(&id))
            .unwrap_or_else(|| panic!("nanode threads lists {id}:\n{}", listed.stdout()));
        assert_eq!(
            line.contains(&format!("{id} waiting ")),
            i >= CAP,
            "thread {} of ten: {line}",
            i + 1
        );
    }

    // All ten finish, and fall asleep.
    for (thread, m) in threads.iter().zip(&markers) {
        let done = completed_after(&sys, *thread, 0, left(began, TEN_LIMIT, "ten turns")).await;
        assert_eq!(done.data["status"], "completed", "{m}: {done:?}");
    }
    let finished_in = began.elapsed();
    for thread in &threads {
        sys.wait_state(*thread, "warm", left(began, TEN_LIMIT, "ten pauses"))
            .await;
    }
    let asleep_in = began.elapsed();
    let started = order.stop();
    eprintln!(
        "ten_threads_in_parallel: sent in {sent_in:?}; all ten turns done in {finished_in:?}, \
         all ten asleep in {asleep_in:?} (limit {TEN_LIMIT:?})"
    );

    // The provider's record: never more than four running, the cap reached,
    // one machine per thread, none running now.
    let log = sys.run_log();
    let most = most_running(&log);
    eprintln!("ten_threads_in_parallel: at most {most} machines ran at once");
    assert!(most <= CAP, "the provider ran {most} machines at once:\n{log:#?}");
    assert_eq!(
        most, CAP,
        "with ten threads at once the cap was reached:\n{log:#?}"
    );
    for thread in &threads {
        assert_eq!(machine_keys(&log, *thread).len(), 1, "one machine for {thread}");
    }
    let still = log
        .iter()
        .fold(BTreeMap::new(), |mut m, c| {
            m.insert(c.key.clone(), c.running);
            m
        })
        .into_iter()
        .filter(|(_, running)| *running)
        .count();
    assert_eq!(still, 0, "every machine paused:\n{log:#?}");

    // The six that waited showed it to the client, and left the queue; the
    // four others never waited.
    for (i, thread) in threads.iter().enumerate() {
        let patches = watcher.patches(*thread);
        let waited = patches.iter().position(|p| p["waiting_for_slot"] == true);
        assert_eq!(waited.is_some(), i >= CAP, "thread {}: {patches:#?}", i + 1);
        if let Some(at) = waited {
            assert!(
                patches[at..]
                    .iter()
                    .any(|p| p["waiting_for_slot"] == false && p["state"] != "cold"),
                "thread {} left the queue: {patches:#?}",
                i + 1
            );
        }
    }
    // Started in the order sent: never one seen started before an earlier.
    let polls: Vec<u64> = threads
        .iter()
        .map(|t| *started.get(t).expect("every thread was seen started"))
        .collect();
    assert!(
        polls.windows(2).all(|w| w[0] <= w[1]),
        "the threads started in the order they were sent (poll numbers): {polls:?}"
    );

    // Each thread holds its own marker and no other's.
    assert_each_call_names_one_thread(&sys, &markers);
    for (i, (thread, own)) in threads.iter().zip(&markers).enumerate() {
        let others: Vec<&str> = markers.iter().filter(|m| *m != own).map(String::as_str).collect();
        let events = events_text(&sys, *thread).await;
        assert!(events.contains(&format!("pushed {own}")), "{own}: its push ran");
        for other in &others {
            assert!(!events.contains(other), "the events of {own} hold {other}");
        }

        let machine = sys.only_machine(*thread).await;
        let dir = sys.machine_dir(&machine);
        let marker_file = dir.join("workspace").join(REPO_NAME).join("marker.txt");
        assert_eq!(
            std::fs::read_to_string(&marker_file).ok().as_deref(),
            Some(format!("{own}\n").as_str()),
            "{}",
            marker_file.display()
        );
        let found = foreign_files(&dir, &others);
        assert!(
            found.is_empty(),
            "the machine of {own} holds other markers: {found:?}"
        );

        let capsule = capsule_contents(&sys, *thread);
        assert!(!capsule.is_empty(), "{own} has a capsule");
        assert!(
            capsule.iter().any(|(_, bytes)| holds(bytes, own)),
            "the capsule of {own} holds its marker"
        );
        for (key, bytes) in &capsule {
            for other in &others {
                assert!(!holds(bytes, other), "{key} of {own} holds {other}");
            }
        }

        let branch = format!("nanode/{own}");
        assert_eq!(
            sys.github
                .file_at(REPO_OWNER, REPO_NAME, &branch, "marker.txt")
                .as_deref(),
            Some(format!("{own}\n").as_str()),
            "the branch {branch} holds its marker"
        );

        let (_, usage) = sys
            .api(Method::GET, &format!("/v1/threads/{thread}/usage"), None)
            .await;
        let calls = calls_with(&sys, own);
        assert_eq!(calls.len(), 2, "thread {}: two model calls", i + 1);
        assert_eq!(usage["model_calls"], calls.len(), "{own}: {usage}");
        let input: u64 = calls.iter().filter_map(|c| c.usage).map(|u| u.input_tokens).sum();
        assert_eq!(usage["input_tokens"], input, "{own}: {usage}");
    }
    let branches: Vec<String> = sys
        .github
        .branches(REPO_OWNER, REPO_NAME)
        .into_iter()
        .filter(|b| b.starts_with("nanode/"))
        .collect();
    assert_eq!(branches.len(), 10, "{branches:?}");
    watcher.close().await;
    sys.stop().await;
}

// ---- Pushes -----------------------------------------------------------------

/// A device token as APNs issues them: 32 bytes in hex, made at run time.
fn apns_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// `(kind, thread_id, seq)` of every push delivered to `token`, in order.
fn pushes_to(sys: &System, token: &str) -> Vec<(String, String, i64)> {
    sys.apns
        .delivered()
        .iter()
        .filter(|p| p.device_token == token)
        .map(|p: &ApnsPush| {
            let payload = p.payload.clone().unwrap_or_default();
            (
                payload["kind"].as_str().unwrap_or("").to_owned(),
                payload["thread_id"].as_str().unwrap_or("").to_owned(),
                payload["seq"].as_i64().unwrap_or(-1),
            )
        })
        .collect()
}

/// Waits until `token` has had `n` pushes delivered (pushes leave after the
/// commit, in the background), then [`NO_PUSH_WINDOW`] more, and returns
/// them by `seq` (the order they arrive in is not promised): exactly `n`,
/// or the test fails.
async fn exactly_pushes(sys: &System, token: &str, n: usize) -> Vec<(String, String, i64)> {
    let deadline = Instant::now() + STATE_LIMIT;
    while pushes_to(sys, token).len() < n {
        assert!(
            Instant::now() < deadline,
            "{n} pushes to a device; got {:?}",
            pushes_to(sys, token)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(NO_PUSH_WINDOW).await;
    let mut got = pushes_to(sys, token);
    assert_eq!(got.len(), n, "exactly {n} pushes: {got:?}");
    got.sort_by_key(|(_, thread, seq)| (thread.clone(), *seq));
    got
}

/// The pushes a turn should cause: an artifact (the pull request), an
/// approval request and the turn's end, as `(kind, thread, seq)`, read from
/// the stored events after `after`.
async fn expected_pushes(sys: &System, thread: Uuid, after: i64) -> Vec<(String, String, i64)> {
    let tid = thread.to_string();
    sys.stored_events(thread)
        .await
        .into_iter()
        .filter(|e| e.seq > after)
        .filter_map(|e| {
            let kind = match e.event_type.as_str() {
                "artifact.created" if e.data["kind"] == "pull_request" => "artifact",
                "approval.requested" => "needs_input",
                "turn.completed" => "turn_done",
                _ => return None,
            };
            Some((kind.to_owned(), tid.clone(), e.seq))
        })
        .collect()
}

/// A turn that opens a pull request from branch `n`, asks for an approval
/// and ends.
fn push_prompt(n: u32) -> String {
    let approval = json!({ "kind": "deploy", "summary": format!("Deploy preview {n}"), "details": {} });
    format!(
        "Open pull request {n} and ask before deploying.\n\n{}",
        script(&[
            &format!(
                "bash: git checkout -q -b nanode/push-{n} && echo 'change {n}' >> README.md \
                 && git commit -qam 'Change {n}' && git push -q origin nanode/push-{n}"
            ),
            &format!(r#"tool: open_pull_request {{"title": "Change {n}", "body": "Change number {n}."}}"#),
            &format!("tool: request_approval {approval}"),
            "say: Deployed.",
        ])
    )
}

/// Approves the approval the thread asks for after `after`.
async fn approve_next(sys: &System, thread: Uuid, after: i64) {
    let requested = sys
        .wait_stored_event(thread, TURN_LIMIT, "approval.requested", |e| {
            e.event_type == "approval.requested" && e.seq > after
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
}

/// A turn ending, an approval request and a pull request each reach a
/// registered device once, through the fake APNs; none reaches a device
/// while it is in the foreground on that thread, and it is pushed to again
/// once it is not.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_for_each_reason() {
    let sys = system_or_skip!("a_push_for_each_reason");
    // Two devices of the user: a phone (production) whose app is open,
    // and a tablet (sandbox build) with no socket. The command-line client
    // that drives the turns is a third device with no token.
    let (phone, phone_token) = (Uuid::new_v4(), apns_token());
    let (tablet, tablet_token) = (Uuid::new_v4(), apns_token());
    sys.register_device(phone, &phone_token, "production").await;
    sys.register_device(tablet, &tablet_token, "sandbox").await;
    let phone_socket = sys.socket(phone).await;
    phone_socket.presence(None).await.expect("presence");

    // 1. The phone's app is in the background: every reason reaches both.
    let mut run = sys.spawn_nanode(&sys.device, &["run", "--repo", REPO, "--json", &push_prompt(1)]);
    let first = run
        .wait_for(TURN_LIMIT, "the thread's first event", |r| r["op"] == "event")
        .await;
    let thread: Uuid = first["event"]["thread_id"]
        .as_str()
        .and_then(|t| t.parse().ok())
        .expect("an event names its thread");
    approve_next(&sys, thread, 0).await;
    let out = run.finish(TURN_LIMIT).await;
    assert_eq!(out.code(), 0, "nanode run: {}\n{}", out.stderr, out.stdout());
    let first_turn = expected_pushes(&sys, thread, 0).await;
    let kinds: Vec<&str> = first_turn.iter().map(|(k, _, _)| k.as_str()).collect();
    assert_eq!(kinds, ["artifact", "needs_input", "turn_done"], "{first_turn:?}");
    assert_eq!(exactly_pushes(&sys, &phone_token, 3).await, first_turn);
    assert_eq!(exactly_pushes(&sys, &tablet_token, 3).await, first_turn);
    let tablet_pushes: Vec<ApnsPush> = sys
        .apns
        .delivered()
        .into_iter()
        .filter(|p| p.device_token == tablet_token)
        .collect();
    assert!(
        tablet_pushes.iter().all(|p| p.environment == "sandbox"),
        "the sandbox build is pushed through the sandbox host"
    );

    // 2. The phone shows the thread: the same three reach the tablet only.
    phone_socket.presence(Some(thread)).await.expect("presence");
    let before = sys.stored_events(thread).await.last().map_or(0, |e| e.seq);
    let seq = send(&sys, thread, &push_prompt(2)).await;
    approve_next(&sys, thread, seq).await;
    completed_after(&sys, thread, seq, TURN_LIMIT).await;
    let second_turn = expected_pushes(&sys, thread, before).await;
    let kinds: Vec<&str> = second_turn.iter().map(|(k, _, _)| k.as_str()).collect();
    assert_eq!(kinds, ["artifact", "needs_input", "turn_done"], "{second_turn:?}");
    let both_turns: Vec<_> = first_turn.iter().chain(&second_turn).cloned().collect();
    assert_eq!(exactly_pushes(&sys, &tablet_token, 6).await, both_turns);
    assert_eq!(
        exactly_pushes(&sys, &phone_token, 3).await,
        first_turn,
        "nothing reached the phone while it showed the thread"
    );

    // 3. The phone goes to the background: the next turn's end reaches it.
    phone_socket.presence(None).await.expect("presence");
    let seq = send(
        &sys,
        thread,
        &format!("Anything else?\n\n{}", script(&["say: No."])),
    )
    .await;
    let done = completed_after(&sys, thread, seq, TURN_LIMIT).await;
    let turn_done = ("turn_done".to_owned(), thread.to_string(), done.seq);
    let phone_all: Vec<_> = first_turn.iter().chain([&turn_done]).cloned().collect();
    assert_eq!(exactly_pushes(&sys, &phone_token, 4).await, phone_all);
    let tablet_all: Vec<_> = both_turns.iter().chain([&turn_done]).cloned().collect();
    assert_eq!(exactly_pushes(&sys, &tablet_token, 7).await, tablet_all);

    phone_socket.close().await;
    sys.stop().await;
}

// ---- Usage ------------------------------------------------------------------

/// The usage test's thread budget is derived from what it observes, so it
/// holds however large the agent's prompt grows: above what the small
/// threads can spend by the test's end, below what the spender's first call
/// costs. Their machines may run, and be charged, for at most this long:
/// the test asserts it took no longer.
const MACHINE_ALLOWANCE_SECS: i64 = 240;

/// What one more short turn can add to a small thread's request beyond its
/// own message (counted twice over, for JSON escaping): the last answer,
/// the turn's framing and Pi's bookkeeping. Checked against the call made.
const TURN_FRAMING_BYTES: usize = 4096;

/// The most a short turn's one answer may generate, in bytes. Checked
/// against the call made.
const SHORT_ANSWER_BYTES: usize = 1024;

/// The fields of `Usage` that are counted, not money or bytes.
const MODEL_FIELDS: [&str; 5] = [
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "model_calls",
];

/// Every field of `Usage`.
const USAGE_FIELDS: [&str; 9] = [
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "model_calls",
    "model_cost_usd_micros",
    "sandbox_secs",
    "sandbox_cost_usd_micros",
    "stored_bytes",
];

/// The model fields of a `Usage`, as the fake model server says they
/// should be for `calls`: the tokens it reported and the price table's
/// cost of each call.
fn usage_of_calls(calls: &[RecordedCall]) -> BTreeMap<&'static str, i64> {
    let mut sums = BTreeMap::new();
    for call in calls {
        let u = call.usage.expect("an answered call reports its usage");
        let n = |v: u64| i64::try_from(v).expect("tokens fit");
        let cost = cost_of(call, &u);
        for (field, v) in [
            ("input_tokens", n(u.input_tokens)),
            ("output_tokens", n(u.output_tokens)),
            ("cache_read_tokens", n(u.cache_read_input_tokens)),
            ("cache_write_tokens", n(u.cache_creation_input_tokens)),
            ("model_calls", 1),
            ("model_cost_usd_micros", cost),
        ] {
            *sums.entry(field).or_insert(0) += v;
        }
    }
    sums
}

/// The price table's cost of `usage` for the model `call` named.
fn cost_of(call: &RecordedCall, u: &Usage) -> i64 {
    let n = |v: u64| i64::try_from(v).expect("tokens fit");
    PriceTable::builtin().cost_of(
        call.body["model"].as_str().expect("a model"),
        &MeteredUsage {
            input_tokens: n(u.input_tokens),
            output_tokens: n(u.output_tokens),
            cache_read_tokens: n(u.cache_read_input_tokens),
            cache_write_5m_tokens: n(u.cache_creation_5m),
            cache_write_1h_tokens: n(u.cache_creation_1h),
            ..MeteredUsage::default()
        },
    )
}

/// What a call like `like` (same model and caching) would cost with a body
/// of `body_len` bytes generating `output_bytes`, by the fake's rule.
fn cost_with(like: &RecordedCall, body_len: usize, output_bytes: usize) -> i64 {
    cost_of(like, &usage_for(&vec![b' '; body_len], &like.body, output_bytes))
}

/// `text`'s length inside a JSON string.
fn escaped_len(text: &str) -> usize {
    serde_json::to_string(text).expect("a string").len() - 2
}

fn field(usage: &Value, name: &str) -> i64 {
    usage[name]
        .as_i64()
        .unwrap_or_else(|| panic!("{name} in {usage}"))
}

/// `nanode usage <args> --json`.
async fn usage_cli(sys: &System, args: &[&str]) -> Value {
    let mut all = vec!["usage"];
    all.extend_from_slice(args);
    all.push("--json");
    let out = sys.run_nanode(&sys.device, &all, Duration::from_secs(30)).await;
    assert_eq!(out.code(), 0, "nanode {all:?}: {}", out.stderr);
    out.records()
        .0
        .first()
        .cloned()
        .expect("nanode usage prints the usage")
}

/// How many of the thread's model ledger rows name no turn.
async fn untagged_model_calls(sys: &System, thread: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM usage_ledger
         WHERE thread_id = $1 AND kind = 'model' AND turn_id IS NULL",
    )
    .bind(thread)
    .fetch_one(&sys.db.pool)
    .await
    .expect("reading the ledger")
}

/// What a failed per-turn check needs to be understood: the thread's model
/// ledger rows (turn, tokens, when) and its `turn.started`/`turn.completed`
/// events.
async fn turn_usage_evidence(sys: &System, thread: Uuid, events: &[StoredEvent]) -> String {
    let rows = sqlx::query_as::<_, (Option<Uuid>, i64, Option<String>, chrono::DateTime<chrono::Utc>)>(
        "SELECT turn_id, input_tokens, meta->>'started_at', ts FROM usage_ledger
         WHERE thread_id = $1 AND kind = 'model' ORDER BY ts",
    )
    .bind(thread)
    .fetch_all(&sys.db.pool)
    .await
    .expect("reading the ledger");
    let mut out = format!("model ledger rows of {thread}:\n");
    for (turn, input, started, finished) in rows {
        out.push_str(&format!(
            "  turn {turn:?} input {input}, call started {started:?}, finished {finished}\n"
        ));
    }
    let times = sqlx::query_as::<_, (i64, chrono::DateTime<chrono::Utc>)>(
        "SELECT seq, ts FROM events WHERE thread_id = $1 AND type LIKE 'turn.%' ORDER BY seq",
    )
    .bind(thread)
    .fetch_all(&sys.db.pool)
    .await
    .expect("reading the events");
    let ts: HashMap<i64, chrono::DateTime<chrono::Utc>> = times.into_iter().collect();
    out.push_str("turn events (ts: when the daemon emitted it):\n");
    for e in events.iter().filter(|e| e.event_type.starts_with("turn.")) {
        out.push_str(&format!(
            "  seq {} {} at {:?} turn {:?} usage {}\n",
            e.seq,
            e.event_type,
            ts.get(&e.seq),
            e.turn_id,
            e.data["usage"]
        ));
    }
    out
}

/// Text that makes a request large, so its first model call costs more than
/// the thread budget: as much as a message may hold
/// (`MAX_MESSAGE_TEXT_BYTES`) less `room` for the rest of the message.
fn padding(room: usize) -> String {
    let mut text = String::new();
    for i in 0.. {
        let line = format!("Background note {i:05}: nothing here needs doing yet.\n");
        if text.len() + line.len() + room > MAX_MESSAGE_TEXT_BYTES {
            break;
        }
        text.push_str(&line);
    }
    text
}

/// After turns in several threads, `GET /v1/usage` lists every thread with
/// its own model tokens and cost, sandbox seconds and stored bytes; the
/// total is their sum; each thread's own usage agrees with its row; and the
/// amounts agree with what the fake model server says it was asked for. A
/// thread with a budget of a few cents stops with `budget_exceeded` once it
/// is spent while the others carry on.
#[tokio::test(flavor = "multi_thread")]
async fn usage_shows_per_thread() {
    let sys = system_or_skip!("usage_shows_per_thread", Options::sleepy());
    sys.set_sleep_intervals(1, WARM_TO_COLD_SECS).await;
    let began = chrono::Utc::now();
    let began_at = Instant::now();

    // 1. Three threads at once, doing different amounts of work: one, two
    //    and three model calls.
    let small: Vec<String> = (1..=3).map(marker).collect();
    let work = [
        vec!["say: One call.".to_owned()],
        vec!["bash: echo two".to_owned(), "say: Two calls.".to_owned()],
        vec![
            "bash: echo three".to_owned(),
            "bash: ls".to_owned(),
            "say: Three calls.".to_owned(),
        ],
    ];
    let mut threads = Vec::new();
    let mut prompts = Vec::new();
    for (m, steps) in small.iter().zip(&work) {
        let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
        let prompt = format!("Count for {m}.\n\n{}", script(&steps));
        threads.push(create_thread(&sys, &prompt).await);
        prompts.push(prompt);
    }
    for thread in &threads {
        let done = completed_after(&sys, *thread, 0, TURN_LIMIT).await;
        assert_eq!(done.data["status"], "completed", "{done:?}");
    }

    // 2. A budget per thread, derived from the calls so far: above what
    //    each small thread has spent, plus its next turn's one call (its
    //    last request grown by the new message and the turn's framing),
    //    plus its machine's time for as long as the test may run; and a
    //    thread whose first call costs more: its next call is refused, its
    //    turn fails with `budget_exceeded`, and it says so once.
    let again: Vec<String> = small
        .iter()
        .map(|m| format!("Again for {m}.\n\n{}", script(&["say: Still here."])))
        .collect();
    let mut next_bodies = Vec::new();
    let mut small_bound = 0;
    for (m, message) in small.iter().zip(&again) {
        let calls = calls_with(&sys, m);
        let last = calls.last().expect("a small thread's call");
        let next_body = last.body_len + 2 * escaped_len(message) + TURN_FRAMING_BYTES;
        let next = cost_with(last, next_body, SHORT_ANSWER_BYTES);
        small_bound = small_bound.max(usage_of_calls(&calls)["model_cost_usd_micros"] + next);
        next_bodies.push((calls.len(), next_body));
    }
    let budget = small_bound + MACHINE_ALLOWANCE_SECS * LOCAL_MACHINE_MICROS_PER_SEC;
    let spender = marker(4);
    let head = format!("Read all of this for {spender}.\n\n");
    let tail = format!(
        "\n{}",
        script(&["bash: echo spent", "say: This call is never made."])
    );
    let prompt = format!("{head}{}{tail}", padding(head.len() + tail.len()));
    // The spender's first request holds all that the first small request
    // held besides its prompt, and this prompt.
    let like = calls_with(&sys, &small[0])
        .into_iter()
        .next()
        .expect("a first call");
    let spender_floor = cost_with(
        &like,
        like.body_len - escaped_len(&prompts[0]) + escaped_len(&prompt),
        0,
    );
    eprintln!(
        "usage_shows_per_thread: budget {budget} µ$ (small threads at most {small_bound} µ$ of model, \
         {MACHINE_ALLOWANCE_SECS} s of machine); the spender's first call costs at least {spender_floor} µ$"
    );
    assert!(
        spender_floor > budget,
        "the spender's first call ({spender_floor} µ$ at least) must cost more than the budget \
         ({budget} µ$): the agent's requests have grown past what a message can pad"
    );
    set(&sys, "thread_budget_usd_micros", &budget.to_string()).await;
    let spending = create_thread(&sys, &prompt).await;
    let failed = completed_after(&sys, spending, 0, TURN_LIMIT).await;
    assert_eq!(failed.data["status"], "failed", "{failed:?}");
    assert_eq!(failed.data["error"]["code"], "budget_exceeded", "{failed:?}");
    assert_eq!(calls_with(&sys, &spender).len(), 1, "one call went through");

    // 3. The others carry on under the same budget, each with the one call
    //    the budget allowed for, no larger than allowed for.
    for (((thread, m), message), (before, next_body)) in
        threads.iter().zip(&small).zip(&again).zip(&next_bodies)
    {
        let seq = send(&sys, *thread, message).await;
        let done = completed_after(&sys, *thread, seq, TURN_LIMIT).await;
        assert_eq!(done.data["status"], "completed", "{m} carries on: {done:?}");
        let calls = calls_with(&sys, m);
        assert_eq!(calls.len(), before + 1, "{m}: one call for the short turn");
        let call = calls.last().expect("the short turn's call");
        let u = call.usage.expect("usage");
        assert!(
            call.body_len <= *next_body && u.output_tokens <= SHORT_ANSWER_BYTES.div_ceil(4) as u64,
            "{m}: the short turn's call ({} bytes, {} output tokens) is within what the budget \
             allowed for ({next_body} bytes, {SHORT_ANSWER_BYTES} bytes out)",
            call.body_len,
            u.output_tokens
        );
    }
    // A new message to the spent thread still fails, with no second notice.
    let seq = send(
        &sys,
        spending,
        &format!("Try again for {spender}.\n\n{}", script(&["say: No."])),
    )
    .await;
    let again = completed_after(&sys, spending, seq, TURN_LIMIT).await;
    assert_eq!(again.data["error"]["code"], "budget_exceeded", "{again:?}");
    let notices: Vec<StoredEvent> = sys
        .stored_events(spending)
        .await
        .into_iter()
        .filter(|e| e.event_type == "notice" && e.data["code"] == "budget_exceeded")
        .collect();
    assert_eq!(notices.len(), 1, "one budget notice: {notices:#?}");
    threads.push(spending);
    let mut markers = small.clone();
    markers.push(spender.clone());

    // Everything asleep: sandbox rows written, capsules stored.
    for thread in &threads {
        sys.wait_state(*thread, "warm", STATE_LIMIT).await;
    }
    let elapsed_secs = began_at.elapsed().as_secs() + 1;
    assert!(
        i64::try_from(elapsed_secs).unwrap_or(i64::MAX) <= MACHINE_ALLOWANCE_SECS,
        "the budget allowed for {MACHINE_ALLOWANCE_SECS} s of machine time; the test took {elapsed_secs} s"
    );

    // 4. The account's usage, by thread.
    let report = usage_cli(&sys, &[]).await;
    let rows: BTreeMap<String, Value> = report["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .map(|r| {
            (
                r["thread_id"].as_str().expect("thread_id").to_owned(),
                r["usage"].clone(),
            )
        })
        .collect();
    assert_eq!(rows.len(), threads.len(), "{report:#}");
    for name in USAGE_FIELDS {
        let sum: i64 = rows.values().map(|u| field(u, name)).sum();
        assert_eq!(
            field(&report["total"], name),
            sum,
            "the total's {name} is the sum: {report:#}"
        );
    }
    assert_each_call_names_one_thread(&sys, &markers);
    let all_calls: Vec<RecordedCall> = sys
        .anthropic
        .message_calls()
        .into_iter()
        .filter(|c| c.status == 200)
        .collect();
    for (name, want) in usage_of_calls(&all_calls) {
        assert_eq!(
            field(&report["total"], name),
            want,
            "the total's {name} is what the model was asked for"
        );
    }

    let log = sys.run_log();
    for (thread, m) in threads.iter().zip(&markers) {
        let row = rows
            .get(&thread.to_string())
            .unwrap_or_else(|| panic!("a row for {m}"));
        eprintln!("usage_shows_per_thread: {m}: {row}");
        // Its own endpoint and the thread itself agree with the row.
        let own = usage_cli(&sys, &["--thread", &thread.to_string()]).await;
        assert_eq!(&own, row, "{m}: GET /v1/threads/{{id}}/usage");
        assert_eq!(
            &thread_of(&sys, *thread).await["usage"],
            row,
            "{m}: the thread's usage"
        );

        // The model's side: what the fake answered for this thread's calls.
        let calls = calls_with(&sys, m);
        for (name, want) in usage_of_calls(&calls) {
            assert_eq!(
                field(row, name),
                want,
                "{m}: {name} is what the model was asked for"
            );
        }
        // Each turn's usage is its share, which needs every call tagged with
        // its turn (events.md, Usage). This fails now and then: Pi can reach
        // the forwarder with a turn's first call before the daemon's core
        // has read Pi's `agent_start` and opened the turn, and the call goes
        // untagged. The evidence printed then shows it.
        let events = sys.stored_events(*thread).await;
        let untagged = untagged_model_calls(&sys, *thread).await;
        if untagged != 0 {
            eprintln!("{}", turn_usage_evidence(&sys, *thread, &events).await);
        }
        assert_eq!(
            untagged, 0,
            "{m}: every model call is recorded with its turn (x-nanode-turn from the daemon's forwarder)"
        );
        for name in MODEL_FIELDS {
            let turns: i64 = events
                .iter()
                .filter(|e| e.event_type == "turn.completed")
                .map(|e| e.data["usage"][name].as_i64().unwrap_or(0))
                .sum();
            if field(row, name) != turns {
                eprintln!("{}", turn_usage_evidence(&sys, *thread, &events).await);
            }
            assert_eq!(field(row, name), turns, "{m}: {name} over its turns");
        }

        // The sandbox's side: priced at the harness's rate, and at least as
        // long as the provider ran the machine.
        let secs = field(row, "sandbox_secs");
        assert!(secs > 0, "{m}: sandbox seconds");
        assert_eq!(
            field(row, "sandbox_cost_usd_micros"),
            secs * LOCAL_MACHINE_MICROS_PER_SEC,
            "{m}: sandbox cost"
        );
        let keys = machine_keys(&log, *thread);
        assert_eq!(keys.len(), 1, "{m}: one machine");
        let changes: Vec<&RunChange> = log.iter().filter(|c| c.key == keys[0]).collect();
        let first_up = changes.first().expect("the machine started").at;
        let last_down = changes.last().expect("the machine stopped").at;
        assert!(!changes.last().expect("a change").running, "{m}: paused now");
        let ran = (last_down - first_up).num_seconds();
        assert!(
            secs + 1 >= ran && u64::try_from(secs).unwrap_or(u64::MAX) <= elapsed_secs,
            "{m}: {secs} sandbox seconds; the provider ran it {ran} s; the test took {elapsed_secs} s"
        );

        // Storage's side: what the thread's blobs take in the bucket.
        let prefix = format!("capsules/{}/{thread}/blobs/", sys.user.id);
        let stored: usize = sys
            .s3
            .keys()
            .into_iter()
            .filter(|k| k.starts_with(&prefix))
            .map(|k| sys.s3.object(&k).map_or(0, |b| b.len()))
            .sum();
        assert!(stored > 0, "{m}: blobs stored");
        assert_eq!(
            field(row, "stored_bytes"),
            i64::try_from(stored).unwrap_or(-1),
            "{m}: stored bytes"
        );
    }

    // The budget: the spender went past it with its one call; the others
    // stayed under it.
    for (thread, m) in threads.iter().zip(&markers) {
        let row = &rows[&thread.to_string()];
        let spent = field(row, "model_cost_usd_micros") + field(row, "sandbox_cost_usd_micros");
        if *m == spender {
            assert!(spent >= budget, "{m} spent {spent}, past the budget");
        } else {
            assert!(spent < budget, "{m} spent {spent}, under the budget");
        }
    }

    // For people: the total, then a line per thread.
    let shown = sys
        .run_nanode(&sys.device, &["usage"], Duration::from_secs(30))
        .await;
    assert_eq!(shown.code(), 0, "nanode usage: {}", shown.stderr);
    assert!(
        shown.lines.first().is_some_and(|l| l.starts_with("total: ")),
        "{}",
        shown.stdout()
    );
    for thread in &threads {
        let calls = rows[&thread.to_string()]["model_calls"].clone();
        assert!(
            shown
                .lines
                .iter()
                .any(|l| l.starts_with(&thread.to_string()) && l.contains(&format!("in {calls} model calls"))),
            "nanode usage shows {thread}:\n{}",
            shown.stdout()
        );
    }

    // A period: everything is after `began`; nothing before it but what is
    // stored now.
    let from = began.to_rfc3339();
    let since = usage_cli(&sys, &["--from", &from]).await;
    assert_eq!(since["total"], report["total"], "everything is after the start");
    let before = usage_cli(&sys, &["--to", &from]).await;
    for name in USAGE_FIELDS {
        let want = if name == "stored_bytes" {
            field(&report["total"], name)
        } else {
            0
        };
        assert_eq!(
            field(&before["total"], name),
            want,
            "{name} before the start: {before:#}"
        );
    }
    sys.stop().await;
}
