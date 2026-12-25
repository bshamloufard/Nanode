//! Sleep and wake against real Postgres: pausing, `warm`, archiving,
//! restore, re-drive, deleting and the reaper, with the stub provider, an
//! in-test daemon and the scripted capsule service. Time is moved by short
//! tunables and intervals of 0.

mod common;

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::Utc;
use common::{
    CRON_SECRET, ClientConn, DaemonConn, StubProvider, TestApp, WAIT, fast_tunables, hello, status,
    turn_started,
};
use nanode_control::capsule::VerifyOutcome;
use nanode_control::config::Config;
use nanode_control::store::Move;
use nanode_control::{Deps, ProviderHandle, Tunables};
use nanode_proto::client::{ServerMsg, ThreadPatch};
use nanode_proto::common::{ErrorInfo, ThreadState, ThreadStateReason};
use nanode_proto::daemon::{
    CapsuleWrite, CapsuleWriteReason, ControlCall, ControlToDaemon, DaemonToControl, Response, RestoreDone,
    StartKind, Welcome, close,
};
use serde_json::json;
use uuid::Uuid;

/// The engine's own code for "going away".
const GOING_AWAY: u16 = 1001;

fn sleepy(t: &mut Tunables) {
    t.min_idle_to_warm_secs = 0;
    t.min_warm_to_cold_secs = 0;
    t.capsule_write_timeout = Duration::from_secs(1);
    t.shutdown_wait = Duration::from_millis(200);
}

async fn start(db: common::TestDb) -> TestApp {
    TestApp::start_with(db, sleepy).await
}

/// Wait until `check` holds.
async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let ok = tokio::time::timeout(WAIT, async {
        loop {
            if check().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(ok.is_ok(), "never happened: {what}");
}

async fn row(app: &TestApp, thread: Uuid) -> nanode_control::store::ThreadRow {
    app.core.store.thread(thread).await.unwrap().expect("thread row")
}

async fn next_input(d: &mut DaemonConn) -> i64 {
    d.until(|m| match m {
        ControlToDaemon::Input(i) => Some(i.seq),
        _ => None,
    })
    .await
}

/// An `active` thread whose daemon has taken its one input and is idle.
async fn idle_thread(app: &TestApp, token: &str) -> (Uuid, DaemonConn, Welcome, i64) {
    let thread = app.thread(token).await;
    let (mut d, welcome) = app.running_daemon(token, thread).await;
    let mark = next_input(&mut d).await;
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    eventually("the input is delivered", || async {
        row(app, thread).await.delivered_input_seq == mark
    })
    .await;
    (thread, d, welcome, mark)
}

/// Tick, answer `capsule.write` (committing a capsule or failing it), and
/// wait for `warm`.
async fn pause(app: &TestApp, d: &mut DaemonConn, thread: Uuid, commit: bool, mark: i64) -> Option<i64> {
    app.core.tick().await.unwrap();
    let n = d.write_capsule(thread, commit, mark).await;
    assert_eq!(d.closed().await, GOING_AWAY);
    app.wait_state(thread, "warm").await;
    n
}

/// Age the `warm` thread and archive it.
async fn archive(app: &TestApp, token: &str, thread: Uuid) {
    app.intervals(token, 0, 0).await;
    app.core.tick().await.unwrap();
    app.wait_state(thread, "cold").await;
}

/// Connect the daemon of the `n`th boot file as a new machine would.
async fn fresh_daemon(app: &TestApp, n: usize) -> (DaemonConn, Welcome) {
    let boot = app.provider.boot(n).await;
    let mut d = DaemonConn::connect(app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let w = d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
    (d, w)
}

/// Report a restore of capsule `n` with input mark `mark`, then a running
/// harness.
async fn restored(d: &mut DaemonConn, n: i64, mark: i64) {
    d.send(&DaemonToControl::RestoreDone(RestoreDone {
        ok: true,
        capsule_n: n,
        last_input_seq: mark,
        error: None,
        warnings: Vec::new(),
    }))
    .await;
    d.send(&DaemonToControl::Status(status(None, mark))).await;
}

fn restore_failed(n: i64) -> DaemonToControl {
    DaemonToControl::RestoreDone(RestoreDone {
        ok: false,
        capsule_n: n,
        last_input_seq: 0,
        error: Some(ErrorInfo::new(nanode_proto::codes::UNAVAILABLE, "scripted")),
        warnings: Vec::new(),
    })
}

/// Inputs among `msgs`.
fn inputs(msgs: &[ControlToDaemon]) -> Vec<i64> {
    msgs.iter()
        .filter_map(|m| match m {
            ControlToDaemon::Input(i) => Some(i.seq),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_happy_round_pauses_archives_and_restores() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;

    // Idle: a capsule is written, the machine paused, the daemon closed.
    assert_eq!(pause(&app, &mut d, thread, true, mark).await, Some(1));
    let t = row(&app, thread).await;
    assert_eq!(t.capsule_n, Some(1));
    assert!(!t.capsule_stale);
    assert_eq!(app.provider.with(|s| s.paused.clone()), ["m-1"]);
    assert!(app.provider.with(|s| s.destroyed.is_empty()));
    assert_eq!(app.capsules.calls("verify_latest"), 0);

    // Aged: verified, then destroyed, then cold.
    archive(&app, &token, thread).await;
    assert!(app.capsules.calls("verify_latest") >= 1);
    assert_eq!(app.provider.with(|s| s.destroyed.clone()), ["m-1"]);
    assert_eq!(
        app.states(thread).await,
        ["waking", "active", "pausing", "warm", "archiving", "cold"]
    );

    // A message restores capsule 1 into a new machine and is delivered.
    let seq = app.message(&token, thread, "m-again", "again").await;
    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    restored(&mut d, 1, mark).await;
    assert_eq!(next_input(&mut d).await, seq);
    app.wait_state(thread, "active").await;
    let types: Vec<String> = app
        .event_types(thread)
        .await
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert!(types.iter().any(|t| t == "thread.restored"), "{types:?}");
    assert!(!types.iter().any(|t| t == "notice"), "{types:?}");
    assert_eq!(app.provider.total_creates(), 2);
}

#[tokio::test]
async fn a_failed_capsule_pauses_stale_and_is_woken_to_write_one_before_archiving() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;

    // The capsule fails: paused anyway, stale.
    assert_eq!(pause(&app, &mut d, thread, false, mark).await, None);
    assert!(row(&app, thread).await.capsule_stale);
    assert_eq!(app.provider.with(|s| s.paused.clone()), ["m-1"]);

    // Aged and stale: woken (the paused machine resumed), not archived.
    app.intervals(&token, 0, 0).await;
    app.core.tick().await.unwrap();
    let boot = app.provider.boot(2).await;
    assert_eq!(app.provider.with(|s| s.resumed.clone()), ["m-1"]);
    assert!(app.provider.with(|s| s.destroyed.is_empty()));
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Restarted;
    let w = d.hello(h).await;
    assert!(w.restore.is_none());
    d.send(&DaemonToControl::Status(status(None, mark))).await;

    // Active, then pausing at once: this time the capsule is written.
    assert_eq!(d.write_capsule(thread, true, mark).await, Some(1));
    assert_eq!(d.closed().await, GOING_AWAY);
    app.wait_state(thread, "warm").await;
    assert!(!row(&app, thread).await.capsule_stale);
    assert!(app.provider.with(|s| s.destroyed.is_empty()));

    // Now it is archived.
    app.core.tick().await.unwrap();
    app.wait_state(thread, "cold").await;
    assert_eq!(app.provider.with(|s| s.destroyed.clone()), ["m-1"]);
    assert_eq!(app.provider.total_creates(), 1);
    assert_eq!(
        app.states(thread).await,
        [
            "waking",
            "active",
            "pausing",
            "warm",
            "waking",
            "active",
            "pausing",
            "warm",
            "archiving",
            "cold"
        ]
    );
}

#[tokio::test]
async fn a_capsule_that_takes_too_long_pauses_stale() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, _) = idle_thread(&app, &token).await;
    app.core.tick().await.unwrap();
    // The request comes and is never answered.
    d.until(|m| match m {
        ControlToDaemon::Req(r) if matches!(r.call, ControlCall::CapsuleWrite(_)) => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(d.closed().await, GOING_AWAY);
    app.wait_state(thread, "warm").await;
    let t = row(&app, thread).await;
    assert!(t.capsule_stale);
    assert_eq!(t.capsule_n, None);
    assert_eq!(app.provider.with(|s| s.paused.len()), 1);
}

#[tokio::test]
async fn a_corrupt_blob_destroys_nothing() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    pause(&app, &mut d, thread, true, mark).await;
    app.capsules.with(|s| {
        s.verify = Some(VerifyOutcome::Bad {
            capsule_n: 1,
            sha256: "0".repeat(64),
            why: "mismatch",
        });
    });
    app.intervals(&token, 0, 0).await;
    app.core.tick().await.unwrap();
    eventually("archiving gives up", || async {
        let states = app.states(thread).await;
        states.windows(2).any(|w| w == ["archiving", "warm"])
    })
    .await;
    let t = row(&app, thread).await;
    assert!(t.capsule_stale);
    assert!(app.provider.with(|s| s.destroyed.is_empty()));
    assert!(app.provider.with(|s| s.live.contains_key("m-1")));
}

/// Wake the `warm`, stale thread's paused machine (the `n`th boot file) to
/// write a capsule, and return its daemon and the `capsule.write` asked of
/// it.
async fn woken_for_a_capsule(
    app: &TestApp,
    token: &str,
    n: usize,
    mark: i64,
) -> (DaemonConn, u64, CapsuleWrite) {
    app.intervals(token, 0, 0).await;
    app.core.tick().await.unwrap();
    let boot = app.provider.boot(n).await;
    let mut d = DaemonConn::connect(app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Restarted;
    d.hello(h).await;
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    let (id, write) = d
        .until(|m| match m {
            ControlToDaemon::Req(r) => match &r.call {
                ControlCall::CapsuleWrite(w) => Some((r.id, w.clone())),
                _ => None,
            },
            _ => None,
        })
        .await;
    (d, id, write)
}

/// A capsule that did not verify is written again with reason `repair`,
/// and a `skipped` answer does not make it fresh.
#[tokio::test]
async fn a_capsule_that_did_not_verify_is_repaired_and_a_skip_keeps_it_stale() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    assert_eq!(pause(&app, &mut d, thread, true, mark).await, Some(1));
    app.capsules.with(|s| {
        s.verify = Some(VerifyOutcome::Bad {
            capsule_n: 1,
            sha256: "0".repeat(64),
            why: "mismatch",
        });
    });
    app.intervals(&token, 0, 0).await;
    app.core.tick().await.unwrap();
    eventually("archiving gives up", || async {
        row(&app, thread).await.state == "warm" && row(&app, thread).await.capsule_stale
    })
    .await;

    let (mut d, id, write) = woken_for_a_capsule(&app, &token, 2, mark).await;
    assert_eq!(write.reason, CapsuleWriteReason::Repair);
    d.send(&DaemonToControl::Res(Response {
        id,
        ok: true,
        result: Some(json!({ "capsule_n": 1, "skipped": true })),
        error: None,
    }))
    .await;
    assert_eq!(d.closed().await, GOING_AWAY);
    app.wait_state(thread, "warm").await;
    assert!(
        row(&app, thread).await.capsule_stale,
        "a skip made a capsule that did not verify fresh"
    );
}

/// `capsule_failures` and the seconds from now to `capsule_retry_at`.
async fn capsule_retry(app: &TestApp, thread: Uuid) -> (i32, f64) {
    sqlx::query_as(
        "SELECT capsule_failures,
                COALESCE(EXTRACT(EPOCH FROM capsule_retry_at - now())::float8, 0)
         FROM threads WHERE id = $1",
    )
    .bind(thread)
    .fetch_one(&app.db.pool)
    .await
    .unwrap()
}

/// How many `notice` events with `code` the thread has.
async fn notices(app: &TestApp, thread: Uuid, code: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM events WHERE thread_id = $1 AND type = 'notice' AND data->>'code' = $2",
    )
    .bind(thread)
    .bind(code)
    .fetch_one(&app.db.pool)
    .await
    .unwrap()
}

/// A capsule that keeps failing is tried less and less often: the delay
/// doubles from the user's idle interval up to a day, with one notice.
#[tokio::test]
async fn a_capsule_that_keeps_failing_is_retried_less_often() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    app.intervals(&token, 60, 3600).await;
    backdate_use(&app, thread).await;

    // The first failure: retried after the idle interval, one notice.
    assert_eq!(pause(&app, &mut d, thread, false, mark).await, None);
    let (failures, wait) = capsule_retry(&app, thread).await;
    assert_eq!(failures, 1);
    assert!((50.0..=60.0).contains(&wait), "{wait}");
    assert_eq!(notices(&app, thread, "capsule_failing").await, 1);

    // Aged, but not yet due: not woken.
    app.intervals(&token, 60, 0).await;
    app.core.tick().await.unwrap();
    assert_eq!(row(&app, thread).await.state, "warm");
    assert!(app.provider.with(|s| s.resumed.is_empty()));

    // Due: woken, and it fails again; the delay doubles, no new notice.
    sqlx::query("UPDATE threads SET capsule_retry_at = now() - interval '1 second' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    app.core.tick().await.unwrap();
    let boot = app.provider.boot(2).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Restarted;
    d.hello(h).await;
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    assert_eq!(d.write_capsule(thread, false, mark).await, None);
    assert_eq!(d.closed().await, GOING_AWAY);
    app.wait_state(thread, "warm").await;
    let (failures, wait) = capsule_retry(&app, thread).await;
    assert_eq!(failures, 2);
    assert!((110.0..=120.0).contains(&wait), "{wait}");
    assert_eq!(notices(&app, thread, "capsule_failing").await, 1);
    assert!(app.provider.with(|s| s.destroyed.is_empty()), "nothing destroyed");

    // The delay stops at a day.
    sqlx::query("UPDATE threads SET capsule_failures = 40 WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    app.core.capsule_failed(thread).await.unwrap();
    let (_, wait) = capsule_retry(&app, thread).await;
    assert!((86_390.0..=86_400.0).contains(&wait), "{wait}");

    // A committed capsule ends it.
    sqlx::query("UPDATE threads SET capsule_retry_at = now() - interval '1 second' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    app.intervals(&token, 0, 0).await;
    app.core.tick().await.unwrap();
    let boot = app.provider.boot(3).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Restarted;
    d.hello(h).await;
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    assert_eq!(d.write_capsule(thread, true, mark).await, Some(1));
    assert_eq!(d.closed().await, GOING_AWAY);
    app.wait_state(thread, "warm").await;
    app.core.tick().await.unwrap();
    app.wait_state(thread, "cold").await;
    assert_eq!(capsule_retry(&app, thread).await, (0, 0.0));
}

/// An incomplete capsule never lets the machine go: archiving leaves the
/// thread `warm` and not stale, says so once, and neither archives nor wakes
/// it again on a timer. A later capsule, once complete, is archived.
#[tokio::test]
async fn an_incomplete_capsule_keeps_the_machine_until_a_later_capsule() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    assert_eq!(pause(&app, &mut d, thread, true, mark).await, Some(1));
    app.capsules.with(|s| {
        s.verify = Some(VerifyOutcome::Incomplete {
            capsule_n: 1,
            paths: vec!["data/big.bin".to_owned(), "logs".to_owned()],
        });
    });
    app.intervals(&token, 0, 0).await;
    app.core.tick().await.unwrap();
    eventually("archiving gives up", || async {
        app.states(thread)
            .await
            .windows(2)
            .any(|w| w == ["archiving", "warm"])
    })
    .await;
    let t = row(&app, thread).await;
    assert!(!t.capsule_stale);
    assert!(app.provider.with(|s| s.destroyed.is_empty()));
    assert_eq!(notices(&app, thread, "capsule_incomplete").await, 1);
    let message: String = sqlx::query_scalar(
        "SELECT data->>'message' FROM events WHERE thread_id = $1 AND data->>'code' = 'capsule_incomplete'",
    )
    .bind(thread)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert!(message.contains("data/big.bin"), "{message}");
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT data->>'level' FROM events WHERE thread_id = $1 AND data->>'code' = 'capsule_incomplete'"
        )
        .bind(thread)
        .fetch_one(&app.db.pool)
        .await
        .unwrap(),
        "warning"
    );

    // Not archived, not woken, nothing due.
    let verifies = app.capsules.calls("verify_latest");
    app.core.tick().await.unwrap();
    let due = app.core.tick().await.unwrap();
    assert_eq!(due.due, 0);
    assert_eq!(app.capsules.calls("verify_latest"), verifies);
    assert_eq!(row(&app, thread).await.state, "warm");
    assert!(app.provider.with(|s| s.resumed.is_empty()));
    assert_eq!(notices(&app, thread, "capsule_incomplete").await, 1);

    // Used again, it writes a later capsule, which is complete.
    app.capsules.with(|s| s.verify = None);
    let seq = app.message(&token, thread, "m-more", "more").await;
    let boot = app.provider.boot(2).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Restarted;
    d.hello(h).await;
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    assert_eq!(next_input(&mut d).await, seq);
    d.send(&DaemonToControl::Status(status(None, seq))).await;
    eventually("the input is delivered", || async {
        row(&app, thread).await.delivered_input_seq == seq
    })
    .await;
    assert_eq!(pause(&app, &mut d, thread, true, seq).await, Some(2));
    app.core.tick().await.unwrap();
    app.wait_state(thread, "cold").await;
    assert_eq!(app.provider.with(|s| s.destroyed.clone()), ["m-1"]);
}

/// `resume_failures` and the seconds from now to `resume_retry_at`.
async fn resume_retry(app: &TestApp, thread: Uuid) -> (i32, f64) {
    sqlx::query_as(
        "SELECT resume_failures,
                COALESCE(EXTRACT(EPOCH FROM resume_retry_at - now())::float8, 0)
         FROM threads WHERE id = $1",
    )
    .bind(thread)
    .fetch_one(&app.db.pool)
    .await
    .unwrap()
}

/// A paused machine that holds work no capsule has is never destroyed
/// because resuming it failed: the thread goes back to `warm` and tries
/// again later, then `failed` with the machine kept, which the sweep leaves
/// alone and a later message resumes.
#[tokio::test]
async fn a_resume_error_never_destroys_the_only_copy_of_unsaved_work() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        sleepy(t);
        t.max_wake_attempts = 2;
        t.resume_retry_backoff = Duration::from_secs(3600);
    })
    .await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    assert_eq!(pause(&app, &mut d, thread, false, mark).await, None);
    assert!(row(&app, thread).await.capsule_stale);
    let generation = row(&app, thread).await.generation;
    app.provider.with(|s| s.resume_fails = true);

    // A message: the resume fails, the thread is `warm` again, the machine
    // is kept, and the next try is put off.
    app.message(&token, thread, "m-1", "one").await;
    eventually("the resume failed", || async {
        app.provider.with(|s| s.resume_calls) >= 1 && row(&app, thread).await.state == "warm"
    })
    .await;
    assert!(app.provider.with(|s| s.destroyed.is_empty()));
    assert_eq!(app.provider.total_creates(), 1);
    assert_eq!(row(&app, thread).await.generation, generation);
    let (failures, wait) = resume_retry(&app, thread).await;
    assert_eq!(failures, 1);
    assert!((3590.0..=3600.0).contains(&wait), "{wait}");
    let calls = app.provider.with(|s| s.resume_calls);
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        app.provider.with(|s| s.resume_calls),
        calls,
        "tried again before its time"
    );

    // Due again, it fails again: the attempts are used up. `failed`, and
    // the machine is kept.
    sqlx::query("UPDATE threads SET resume_retry_at = now() - interval '1 second' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    app.core.tick().await.unwrap();
    app.wait_state(thread, "failed").await;
    assert!(app.provider.with(|s| s.destroyed.is_empty()));
    assert!(app.provider.with(|s| s.live.contains_key("m-1")));
    assert_eq!(app.provider.total_creates(), 1);
    let kept: String = sqlx::query_scalar(
        "SELECT data->>'message' FROM events WHERE thread_id = $1 AND type = 'notice' ORDER BY seq DESC LIMIT 1",
    )
    .bind(thread)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert!(kept.contains("kept"), "{kept}");

    // The sweep leaves it alone, even when old.
    app.provider.with(|s| {
        s.created_at
            .insert("m-1".to_owned(), Utc::now() - chrono::Duration::days(1));
    });
    app.core.sweep().await.unwrap();
    assert!(app.provider.with(|s| s.live.contains_key("m-1")));

    // A later message resumes it.
    app.provider.with(|s| s.resume_fails = false);
    let seq = app.message(&token, thread, "m-2", "two").await;
    let boot = app.provider.boot(2).await;
    assert_eq!(app.provider.with(|s| s.resumed.clone()), ["m-1"]);
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Restarted;
    assert!(d.hello(h).await.restore.is_none());
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    d.until(|m| matches!(m, ControlToDaemon::Input(i) if i.seq == seq).then_some(()))
        .await;
    app.wait_state(thread, "active").await;
    assert_eq!(app.provider.total_creates(), 1);
    assert_eq!(resume_retry(&app, thread).await, (0, 0.0));
}

#[tokio::test]
async fn a_wake_from_warm_resumes_the_same_machine() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    pause(&app, &mut d, thread, true, mark).await;
    let generation = row(&app, thread).await.generation;

    let seq = app.message(&token, thread, "m-warm", "back").await;
    let boot = app.provider.boot(2).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Restarted;
    assert!(d.hello(h).await.restore.is_none());
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    assert_eq!(next_input(&mut d).await, seq);
    app.wait_state(thread, "active").await;
    assert_eq!(app.provider.with(|s| s.resumed.clone()), ["m-1"]);
    assert_eq!(app.provider.total_creates(), 1);
    assert_eq!(row(&app, thread).await.generation, generation);
}

#[tokio::test]
async fn a_paused_machine_that_is_gone_is_restored_from_the_capsule() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    pause(&app, &mut d, thread, true, mark).await;
    app.provider.with(|s| s.resume_not_found = true);

    let seq = app.message(&token, thread, "m-gone", "back").await;
    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    restored(&mut d, 1, mark).await;
    assert_eq!(next_input(&mut d).await, seq);
    app.wait_state(thread, "active").await;
    assert_eq!(app.provider.total_creates(), 2);
}

#[tokio::test]
async fn a_failed_restore_falls_back_to_the_older_capsule_with_a_notice() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    assert_eq!(d.commit_capsule(thread, mark).await, 1);
    assert_eq!(pause(&app, &mut d, thread, true, mark).await, Some(2));
    archive(&app, &token, thread).await;

    let seq = app.message(&token, thread, "m-fallback", "back").await;
    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(2));
    d.send(&restore_failed(2)).await;
    assert_eq!(d.closed().await, close::STALE_GENERATION);

    let (mut d, w) = fresh_daemon(&app, 3).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    restored(&mut d, 1, mark).await;
    assert_eq!(next_input(&mut d).await, seq);
    app.wait_state(thread, "active").await;
    let code: Option<String> = sqlx::query_scalar(
        "SELECT data->>'code' FROM events WHERE thread_id = $1 AND type = 'notice' ORDER BY seq DESC LIMIT 1",
    )
    .bind(thread)
    .fetch_optional(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(code.as_deref(), Some("restored_older_capsule"));
    // Each failed machine was destroyed before the next was made.
    assert_eq!(app.provider.with(|s| s.live.len()), 1);
}

#[tokio::test]
async fn a_failed_restore_with_nothing_older_fails_the_thread() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    pause(&app, &mut d, thread, true, mark).await;
    archive(&app, &token, thread).await;

    app.message(&token, thread, "m-nothing", "back").await;
    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    d.send(&restore_failed(1)).await;
    app.wait_state(thread, "failed").await;
    // Destroyed after the state is committed.
    eventually("the machine is destroyed", || async {
        app.provider.with(|s| s.live.is_empty())
    })
    .await;
}

#[tokio::test]
async fn a_message_while_pausing_wins_and_is_delivered_once() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    app.core.tick().await.unwrap();
    app.wait_state(thread, "pausing").await;
    let seq = app.message(&token, thread, "m-pausing", "wait").await;
    assert_eq!(d.write_capsule(thread, true, mark).await, Some(1));
    assert_eq!(next_input(&mut d).await, seq);
    d.send(&DaemonToControl::Status(status(None, seq))).await;
    app.wait_state(thread, "active").await;
    let later = d.drain(Duration::from_millis(500)).await;
    assert!(inputs(&later).is_empty(), "delivered again: {later:?}");
    assert!(app.provider.with(|s| s.paused.is_empty()));
    let states = app.states(thread).await;
    assert_eq!(states[states.len() - 3..], ["pausing", "waking", "active"]);
}

/// The reason of the thread's latest move into `state`.
async fn reason_of(app: &TestApp, thread: Uuid, state: &str) -> String {
    sqlx::query_scalar(
        "SELECT data->>'reason' FROM events
         WHERE thread_id = $1 AND type = 'thread.state' AND data->>'state' = $2
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(thread)
    .bind(state)
    .fetch_one(&app.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_user_pauses_an_idle_thread_the_way_idleness_does() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 3600, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    let path = format!("/v1/threads/{thread}/pause");

    // Idle and awake: when it would pause by itself.
    let (_, t) = app.get(&token, &format!("/v1/threads/{thread}")).await;
    let r = row(&app, thread).await;
    let pauses_at = r.last_used_at.max(r.state_since) + chrono::Duration::seconds(3600);
    assert_eq!(r.to_api().pauses_at, Some(pauses_at));
    assert!(t["pauses_at"].is_string(), "{t}");
    assert!(t.get("shuts_down_at").is_none(), "{t}");

    // Paused now, by the normal path: a capsule first, then the machine.
    let (status, body) = app.post(&token, &path, json!({})).await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(app.state(thread).await, "pausing");
    assert_eq!(reason_of(&app, thread, "pausing").await, "user_pause");
    assert_eq!(d.write_capsule(thread, true, mark).await, Some(1));
    assert_eq!(d.closed().await, GOING_AWAY);
    app.wait_state(thread, "warm").await;
    assert_eq!(app.provider.with(|s| s.paused.clone()), ["m-1"]);
    assert!(!row(&app, thread).await.capsule_stale);

    // Warm: when its machine is shut down. Asking again does nothing.
    let r = row(&app, thread).await;
    let api = r.to_api();
    assert_eq!(api.pauses_at, None);
    assert_eq!(
        api.shuts_down_at,
        Some(r.state_since + chrono::Duration::seconds(3600))
    );
    let (status, _) = app.post(&token, &path, json!({})).await;
    assert_eq!(status, 202);
    assert_eq!(app.states(thread).await.last().map(String::as_str), Some("warm"));
}

/// Opening the machine's screen wakes nothing; the user's tap does
/// (`POST …/wake`): the paused machine is resumed without a message.
#[tokio::test]
async fn the_user_wakes_a_paused_thread_without_a_message() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    let path = format!("/v1/threads/{thread}/wake");

    // Running: nothing to do.
    let (status, body) = app.post(&token, &path, json!({})).await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(app.state(thread).await, "active");

    // Warm: resumed, with the user's reason, and no input is made.
    pause(&app, &mut d, thread, true, mark).await;
    app.intervals(&token, 3600, 3600).await;
    let (status, body) = app.post(&token, &path, json!({})).await;
    assert_eq!(status, 202, "{body}");
    eventually("the machine is resumed", || async {
        app.provider.with(|s| s.resumed.clone()) == ["m-1"]
    })
    .await;
    assert_eq!(reason_of(&app, thread, "waking").await, "user_wake");
    assert_eq!(row(&app, thread).await.last_input_seq, mark);

    // Someone else's thread is not found.
    let (_, other) = app.user().await;
    let (status, _) = app.post(&other, &path, json!({})).await;
    assert_eq!(status, 404);
}

/// A wake asked while the machine pauses: the pause ends, then the machine
/// is resumed.
#[tokio::test]
async fn a_wake_during_a_pause_resumes_once_it_has_paused() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    app.core.tick().await.unwrap();
    app.wait_state(thread, "pausing").await;
    let (status, body) = app
        .post(&token, &format!("/v1/threads/{thread}/wake"), json!({}))
        .await;
    assert_eq!(status, 202, "{body}");
    app.intervals(&token, 3600, 3600).await;
    d.write_capsule(thread, true, mark).await;
    assert_eq!(d.closed().await, GOING_AWAY);
    eventually("the machine is resumed", || async {
        app.provider.with(|s| s.resumed.clone()) == ["m-1"]
    })
    .await;
    assert_eq!(reason_of(&app, thread, "waking").await, "user_wake");
}

#[tokio::test]
async fn a_pause_is_refused_while_a_turn_runs_or_the_machine_starts() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 3600, 3600).await;
    let refusal = |(status, body): (u16, serde_json::Value)| (status, body["error"]["code"].clone());
    let pause = |thread: Uuid| format!("/v1/threads/{thread}/pause");

    // A turn runs: stop it first. No `pauses_at` meanwhile.
    let (thread, mut d, _, _) = idle_thread(&app, &token).await;
    let seq = app.message(&token, thread, "m-turn", "work").await;
    assert_eq!(next_input(&mut d).await, seq);
    assert_eq!(
        refusal(app.post(&token, &pause(thread), json!({})).await),
        (409, json!("turn_open")),
        "an input waits for its turn"
    );
    d.event(turn_started(1, Uuid::new_v4(), &[seq])).await.unwrap();
    assert_eq!(
        refusal(app.post(&token, &pause(thread), json!({})).await),
        (409, json!("turn_open"))
    );
    assert_eq!(app.state(thread).await, "active");
    assert_eq!(row(&app, thread).await.to_api().pauses_at, None);

    // Still starting.
    let waking = app.thread(&token).await;
    app.message(&token, waking, "m-waking", "hi").await;
    app.wait_state(waking, "waking").await;
    assert_eq!(
        refusal(app.post(&token, &pause(waking), json!({})).await),
        (409, json!("thread_not_active"))
    );

    // Nothing runs: nothing to do. Another user's: no such thread.
    let cold = app.thread(&token).await;
    let (status, _) = app.post(&token, &pause(cold), json!({})).await;
    assert_eq!(status, 202);
    assert_eq!(app.state(cold).await, "cold");
    let (_, stranger) = app.user().await;
    assert_eq!(
        refusal(app.post(&stranger, &pause(thread), json!({})).await),
        (404, json!("thread_not_found"))
    );
}

#[tokio::test]
async fn a_change_of_the_sleep_intervals_is_sent_to_clients() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 3600, 3600).await;
    let (thread, _d, _, _) = idle_thread(&app, &token).await;
    let mut client = ClientConn::open(&app, &token).await;
    let before = row(&app, thread).await;

    app.intervals(&token, 600, 3600).await;
    let sent = client
        .until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread: t }) if t.id == thread => Some(t.clone()),
            _ => None,
        })
        .await;
    assert!(sent.rev > before.rev);
    let pauses_at = before.last_used_at.max(before.state_since) + chrono::Duration::seconds(600);
    // To the millisecond, as the wire carries it.
    assert_eq!(
        sent.pauses_at.map(|t| t.timestamp_millis()),
        Some(pauses_at.timestamp_millis())
    );

    // The same values again move nothing.
    let rev = row(&app, thread).await.rev;
    app.intervals(&token, 600, 3600).await;
    assert_eq!(row(&app, thread).await.rev, rev);
}

#[tokio::test]
async fn a_message_while_archiving_wins_and_is_delivered_once() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    pause(&app, &mut d, thread, true, mark).await;

    // Verification is in flight when the message comes.
    let gate = app.capsules.verify_gate.lock().await;
    app.intervals(&token, 0, 0).await;
    app.core.tick().await.unwrap();
    app.wait_state(thread, "archiving").await;
    eventually("verification starts", || async {
        app.capsules.calls("verify_latest") >= 1
    })
    .await;
    let seq = app.message(&token, thread, "m-archiving", "wait").await;
    assert_eq!(app.state(thread).await, "archiving");
    drop(gate);

    // Archiving finishes, and the message wakes the thread from `cold`.
    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    restored(&mut d, 1, mark).await;
    assert_eq!(next_input(&mut d).await, seq);
    d.send(&DaemonToControl::Status(status(None, seq))).await;
    app.wait_state(thread, "active").await;
    let later = d.drain(Duration::from_millis(500)).await;
    assert!(inputs(&later).is_empty(), "delivered again: {later:?}");
    assert_eq!(app.provider.with(|s| s.destroyed.clone()), ["m-1"]);
    let states = app.states(thread).await;
    assert!(
        states.windows(2).any(|w| w == ["archiving", "cold"]),
        "{states:?}"
    );
}

#[tokio::test]
async fn a_message_while_storage_is_down_resumes_instead_of_waiting() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    pause(&app, &mut d, thread, true, mark).await;

    // Archiving cannot reach storage: back to `warm` at once, nothing
    // destroyed, rather than `archiving` until its deadline.
    app.capsules.with(|s| s.verify_fails = true);
    app.intervals(&token, 0, 0).await;
    app.core.tick().await.unwrap();
    eventually("archiving gives way", || async {
        app.states(thread)
            .await
            .windows(2)
            .any(|w| w == ["archiving", "warm"])
    })
    .await;
    app.intervals(&token, 0, 3600).await;

    // A message that comes after the error resumes the paused machine.
    let seq = app.message(&token, thread, "m-storage", "wait").await;
    let boot = app.provider.boot(2).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Restarted;
    assert!(d.hello(h).await.restore.is_none());
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    assert_eq!(next_input(&mut d).await, seq);
    app.wait_state(thread, "active").await;
    assert!(app.provider.with(|s| s.destroyed.is_empty()));
    assert_eq!(app.provider.with(|s| s.resumed.clone()), ["m-1"]);
}

/// A provider that cannot pause right now does not park the thread in
/// `pausing`: it is running again, and a message that comes after the
/// error is delivered at once.
#[tokio::test]
async fn a_failed_provider_pause_leaves_the_thread_running() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    app.provider.with(|s| s.pause_fails = true);
    app.intervals(&token, 3600, 3600).await;
    backdate_use(&app, thread).await;
    app.core.tick().await.unwrap();
    assert_eq!(d.write_capsule(thread, true, mark).await, Some(1));
    eventually("the thread runs again", || async {
        app.states(thread)
            .await
            .windows(2)
            .any(|w| w[0] == "pausing" && w[1] != "warm")
    })
    .await;
    app.wait_state(thread, "active").await;
    assert!(app.provider.with(|s| s.paused.is_empty()));

    let seq = app.message(&token, thread, "m-after", "after").await;
    assert_eq!(next_input(&mut d).await, seq);
}

/// With a provider that cannot pause, a thread whose capsule then fails
/// verification is `warm` on a machine that still runs: its daemon is
/// closed first, and a wake lets it reconnect rather than resume a machine
/// that was never paused.
#[tokio::test]
async fn a_machine_that_was_never_paused_is_not_resumed() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, w, mark) = idle_thread(&app, &token).await;
    app.provider.with(|s| s.pause_unsupported = true);
    app.capsules.with(|s| {
        s.verify = Some(VerifyOutcome::Bad {
            capsule_n: 1,
            sha256: "0".repeat(64),
            why: "missing",
        });
    });
    app.core.tick().await.unwrap();
    assert_eq!(d.write_capsule(thread, true, mark).await, Some(1));
    assert_eq!(
        d.closed().await,
        GOING_AWAY,
        "the daemon is closed before archiving"
    );
    eventually("archiving gives up", || async {
        app.states(thread)
            .await
            .windows(2)
            .any(|w| w == ["archiving", "warm"])
    })
    .await;
    assert!(app.provider.with(|s| s.destroyed.is_empty()));

    // A message: the running machine's daemon reconnects by itself.
    let seq = app.message(&token, thread, "m-back", "back").await;
    app.wait_state(thread, "waking").await;
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .expect("daemon accepted");
    let mut h = hello(Uuid::new_v4(), mark, 1, None);
    h.start = StartKind::Resumed;
    assert!(d.hello(h).await.restore.is_none());
    d.send(&DaemonToControl::Status(status(None, mark))).await;
    assert_eq!(next_input(&mut d).await, seq);
    app.wait_state(thread, "active").await;
    assert_eq!(app.provider.with(|s| s.resume_calls), 0);
    assert_eq!(app.provider.total_creates(), 1);
}

#[tokio::test]
async fn a_daemon_lost_mid_turn_is_restored_into_a_new_generation() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        sleepy(t);
        t.daemon_lost_after = Duration::from_millis(300);
    })
    .await;
    let (_, token) = app.user().await;
    let (thread, mut d, welcome, mark) = idle_thread(&app, &token).await;
    assert_eq!(d.commit_capsule(thread, mark).await, 1);
    let seq = app.message(&token, thread, "m-turn", "work").await;
    assert_eq!(next_input(&mut d).await, seq);
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[seq])).await.unwrap();
    let before = row(&app, thread).await.generation;

    drop(d);
    // Unseen for longer than `daemon_lost_after`, and no longer connected:
    // the server sees the close a moment after the test makes it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    app.wait_daemon_gone(thread).await;
    app.core.tick().await.unwrap();
    app.wait_state(thread, "waking").await;
    assert!(row(&app, thread).await.generation > before);
    let data: serde_json::Value = sqlx::query_scalar(
        "SELECT data FROM events WHERE thread_id = $1 AND type = 'turn.completed' AND turn_id = $2",
    )
    .bind(thread)
    .bind(turn)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(data["error"]["code"], "daemon_lost");

    // The old generation's daemon comes back too late.
    match DaemonConn::connect(&app, Some(welcome.session_token.expose())).await {
        Err(code) => assert_eq!(code, close::STALE_GENERATION),
        Ok(mut old) => {
            old.send(&DaemonToControl::Hello(hello(Uuid::new_v4(), seq, 2, Some(turn))))
                .await;
            assert_eq!(old.closed().await, close::STALE_GENERATION);
        }
    }

    // The new machine restores the capsule.
    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    restored(&mut d, 1, mark).await;
    app.wait_state(thread, "active").await;
    assert_eq!(app.provider.with(|s| s.destroyed.clone()), ["m-1"]);
}

#[tokio::test]
async fn after_a_crash_mid_pause_and_mid_archive_two_ticks_finish_the_job_once() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;

    // The process died right after moving the thread to `pausing`.
    let m = Move::new(&["active"], ThreadState::Pausing, ThreadStateReason::Idle).deadline(Duration::ZERO);
    assert!(
        app.core
            .store
            .transition(thread, None, &m)
            .await
            .unwrap()
            .is_some()
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (a, b) = tokio::join!(app.core.tick(), app.core.tick());
    a.unwrap();
    b.unwrap();
    assert_eq!(d.write_capsule(thread, true, mark).await, Some(1));
    let rest = d.drain(Duration::from_millis(500)).await;
    assert!(
        !rest
            .iter()
            .any(|m| matches!(m, ControlToDaemon::Req(r) if matches!(r.call, ControlCall::CapsuleWrite(_)))),
        "a second capsule.write"
    );
    app.wait_state(thread, "warm").await;
    assert_eq!(app.provider.with(|s| s.paused.len()), 1);

    // The process died right after moving the thread to `archiving`.
    let m = Move::new(&["warm"], ThreadState::Archiving, ThreadStateReason::Aged).deadline(Duration::ZERO);
    assert!(
        app.core
            .store
            .transition(thread, None, &m)
            .await
            .unwrap()
            .is_some()
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (a, b) = tokio::join!(app.core.tick(), app.core.tick());
    a.unwrap();
    b.unwrap();
    app.wait_state(thread, "cold").await;
    assert_eq!(app.capsules.calls("verify_latest"), 1);
    assert_eq!(app.provider.with(|s| s.destroyed.clone()), ["m-1"]);
    // A later tick finds nothing to do again.
    app.core.tick().await.unwrap();
    assert_eq!(app.state(thread).await, "cold");
    assert_eq!(app.capsules.calls("verify_latest"), 1);
}

#[tokio::test]
async fn after_a_crash_mid_restore_two_ticks_make_one_machine() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        sleepy(t);
        t.waking_deadline = Duration::from_secs(1);
    })
    .await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    pause(&app, &mut d, thread, true, mark).await;
    archive(&app, &token, thread).await;

    // The new machine is made but its daemon never connects.
    app.message(&token, thread, "m-crash", "back").await;
    app.provider.boot(2).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let (a, b) = tokio::join!(app.core.tick(), app.core.tick());
    a.unwrap();
    b.unwrap();
    let (mut d, w) = fresh_daemon(&app, 3).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    assert_eq!(app.provider.total_creates(), 3);
    restored(&mut d, 1, mark).await;
    app.wait_state(thread, "active").await;
    assert_eq!(app.provider.with(|s| s.live.len()), 1);
}

#[tokio::test]
async fn after_a_crash_mid_delete_two_ticks_delete_once() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (thread, mut d, _, _) = idle_thread(&app, &token).await;

    // The process died right after moving the thread to `deleting`.
    assert!(
        app.core
            .store
            .begin_delete(thread, Duration::ZERO)
            .await
            .unwrap()
            .is_some()
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (a, b) = tokio::join!(app.core.tick(), app.core.tick());
    a.unwrap();
    b.unwrap();
    assert_eq!(d.closed().await, close::STALE_GENERATION);
    eventually("the row is gone", || async {
        app.core.store.thread(thread).await.unwrap().is_none()
    })
    .await;
    assert_eq!(app.capsules.calls("delete_all"), 1);
    assert_eq!(app.provider.with(|s| s.destroyed.clone()), ["m-1"]);
    app.core.tick().await.unwrap();
    assert_eq!(app.capsules.calls("delete_all"), 1);
}

/// Machines the provider still has for `thread`.
fn machines_of(app: &TestApp, thread: Uuid) -> usize {
    let id = thread.to_string();
    app.provider.with(|s| {
        s.live
            .values()
            .filter(|l| l.get(nanode_sandbox::LABEL_THREAD) == Some(&id))
            .count()
    })
}

#[tokio::test]
async fn a_thread_is_deleted_from_every_state() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;

    // warm
    let (warm, mut d, _, mark) = idle_thread(&app, &token).await;
    pause(&app, &mut d, warm, true, mark).await;
    app.intervals(&token, 600, 3600).await;
    // active
    let (active, _active_daemon, _, _) = idle_thread(&app, &token).await;
    // failed
    let (failed, _failed_daemon, _, _) = idle_thread(&app, &token).await;
    assert!(
        app.core
            .fail(failed, &["active"], "test".to_owned())
            .await
            .unwrap()
    );
    // waking: its daemon never connects
    let waking = app.thread(&token).await;
    app.message(&token, waking, "m-waking", "hi").await;
    app.wait_state(waking, "waking").await;
    // cold
    let cold = app.thread(&token).await;

    let mut client = ClientConn::open(&app, &token).await;
    for (state, thread) in [
        ("warm", warm),
        ("active", active),
        ("failed", failed),
        ("waking", waking),
        ("cold", cold),
    ] {
        assert_eq!(app.state(thread).await, state);
        sqlx::query("INSERT INTO usage_ledger (user_id, thread_id, kind, cost_usd_micros) VALUES ($1, $2, 'model', 5)")
            .bind(user)
            .bind(thread)
            .execute(&app.db.pool)
            .await
            .unwrap();
        let (status, body) = app.delete(&token, &format!("/v1/threads/{thread}")).await;
        assert_eq!(status, 202, "{state}: {body}");
        let rev = client
            .until(|m| match m {
                ServerMsg::ThreadPatch(ThreadPatch::Deleted {
                    thread_id,
                    rev,
                    deleted,
                    ..
                }) if *thread_id == thread => {
                    assert!(*deleted);
                    Some(*rev)
                }
                _ => None,
            })
            .await;
        assert!(rev > 0);
        assert!(app.core.store.thread(thread).await.unwrap().is_none(), "{state}");
        assert_eq!(machines_of(&app, thread), 0, "{state}");
        assert!(app.capsules.with(|s| s.deleted.contains(&thread)), "{state}");
        let kept: i64 =
            sqlx::query_scalar("SELECT count(*) FROM usage_ledger WHERE user_id = $1 AND thread_id IS NULL")
                .bind(user)
                .fetch_one(&app.db.pool)
                .await
                .unwrap();
        assert!(kept >= 1, "{state}");
        let (status, body) = app.delete(&token, &format!("/v1/threads/{thread}")).await;
        assert_eq!(status, 404, "{state}: {body}");
        assert_eq!(body["error"]["code"], "thread_not_found");
    }
    // The five model rows written above; the machines' own sandbox rows are
    // kept beside them.
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM usage_ledger WHERE user_id = $1 AND thread_id IS NULL AND kind = 'model'",
    )
    .bind(user)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(kept, 5);
}

#[tokio::test]
async fn the_sweep_destroys_unknown_machines_and_spares_young_ones() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let env = app.core.config.env.clone();
    let labels = |env: &str, key: &str| {
        [
            (nanode_sandbox::LABEL_NANODE, "1"),
            (nanode_sandbox::LABEL_ENV, env),
            (nanode_sandbox::LABEL_KEY, key),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
    };
    let old = Utc::now() - chrono::Duration::hours(1);
    app.provider.with(|s| {
        s.plant("x-old", labels(&env, "k-old"), Some(old));
        s.plant("x-young", labels(&env, "k-young"), Some(Utc::now()));
        s.plant("x-elsewhere", labels("elsewhere", "k-elsewhere"), Some(old));
    });
    // A row whose create never reached the provider.
    let thread = app.thread(&token).await;
    sqlx::query(
        "INSERT INTO sandboxes (id, thread_id, generation, key, provider, state, size, created_at)
         VALUES ($1, $2, 0, 'k-lost', 'stub', 'creating', 'medium', now() - interval '1 hour')",
    )
    .bind(Uuid::new_v4())
    .bind(thread)
    .execute(&app.db.pool)
    .await
    .unwrap();

    let report = app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert_eq!(report.machines_destroyed, 1, "{report:?}");
    assert_eq!(report.rows_cleared, 1, "{report:?}");
    let live: Vec<String> = app.provider.with(|s| s.live.keys().cloned().collect());
    assert_eq!(live, ["x-elsewhere", "x-young"]);
    let cleared: bool =
        sqlx::query_scalar("SELECT destroyed_at IS NOT NULL FROM sandboxes WHERE key = 'k-lost'")
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert!(cleared);
    // A second sweep does nothing more.
    let report = app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert_eq!(report.machines_destroyed, 0, "{report:?}");
    assert_eq!(report.rows_cleared, 0, "{report:?}");
}

/// An old machine of this environment that no row knows: the sweep
/// destroys it.
fn plant_orphan(app: &TestApp, id: &str) {
    let labels = [
        (nanode_sandbox::LABEL_NANODE, "1"),
        (nanode_sandbox::LABEL_ENV, app.core.config.env.as_str()),
        (nanode_sandbox::LABEL_KEY, id),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let old = Utc::now() - chrono::Duration::hours(1);
    app.provider.with(|s| s.plant(id, labels, Some(old)));
}

/// M4: the cron routes start the work and answer 202 at once, so the
/// request's time limit or a caller that hangs up cannot cut it short; one
/// sweep runs at a time in the process, and one asked for meanwhile is not
/// started.
#[tokio::test]
async fn the_cron_routes_answer_at_once_and_one_sweep_runs_at_a_time() {
    let db = need_db!();
    let app = start(db).await;
    plant_orphan(&app, "x-orphan");
    // The sweep's destroy waits until the test lets it go.
    let gate = app.provider.destroy_gate.lock().await;
    let (status, body) = tokio::time::timeout(Duration::from_secs(2), app.cron("sweep", Some(CRON_SECRET)))
        .await
        .expect("the route answers while the sweep runs");
    assert_eq!(status, 202, "{body}");
    assert_eq!(body, json!({ "started": true }));
    eventually("the sweep reaches the machine", || async {
        app.provider.with(|s| s.destroy_calls) > 0
    })
    .await;
    // Meanwhile, no second sweep starts, by the route or the timer's way.
    let (status, body) = app.cron("sweep", Some(CRON_SECRET)).await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body, json!({ "started": false }));
    assert!(app.core.sweep().await.unwrap().is_none(), "a second sweep ran");
    assert_eq!(app.provider.with(|s| s.destroy_calls), 1);
    // The work goes on after the answer.
    drop(gate);
    eventually("the machine is destroyed", || async {
        app.provider.with(|s| s.live.is_empty())
    })
    .await;
    eventually("the sweep is over", || async {
        app.core.sweep().await.unwrap().is_some()
    })
    .await;

    // The tick too: 202 at once.
    let (status, body) = app.cron("tick", Some(CRON_SECRET)).await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body, json!({ "started": true }));
}

/// M4: the service's own timer runs the sweep shortly after start and then
/// every interval, with no cron.
#[tokio::test]
async fn the_service_sweeps_by_itself() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        sleepy(t);
        t.sweep_first_after = Duration::from_millis(200);
        t.sweep_interval = Duration::from_millis(500);
    })
    .await;
    plant_orphan(&app, "x-first");
    eventually("the first sweep destroys the machine", || async {
        app.provider.with(|s| s.live.is_empty())
    })
    .await;
    plant_orphan(&app, "x-later");
    eventually("a later sweep destroys the next", || async {
        app.provider.with(|s| s.live.is_empty())
    })
    .await;
    assert_eq!(app.provider.with(|s| s.destroyed.clone()), ["x-first", "x-later"]);
}

#[tokio::test]
async fn the_cron_endpoints_want_the_secret() {
    let db = need_db!();
    let app = start(db).await;
    for what in ["tick", "sweep"] {
        assert_eq!(app.cron(what, None).await.0, 401, "{what}");
        assert_eq!(app.cron(what, Some("nanode-dummy-wrong")).await.0, 401, "{what}");
        assert_eq!(app.cron(what, Some("")).await.0, 401, "{what}");
        let (status, body) = app.cron(what, Some(CRON_SECRET)).await;
        assert_eq!(status, 202, "{what}: {body}");
    }
    let (_, body) = app.cron("tick", Some(CRON_SECRET)).await;
    assert_eq!(body, json!({ "started": true }));
}

#[tokio::test]
async fn the_idle_timer_makes_no_query() {
    let db = need_db!();
    let count = Arc::new(AtomicU64::new(0));
    let pool = db.counting_pool(count.clone()).await;
    let app = TestApp::start_full(
        db,
        |_| {},
        |c| c.tick_interval = Duration::from_millis(150),
        Some(pool),
    )
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    assert_eq!(app.state(thread).await, "cold");

    // Every thread cold and no client: several ticks long, no query.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let idle = count.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(count.load(Ordering::SeqCst), idle, "an idle service queried");

    // A client starts it again; it ticks while the client is there.
    let client = ClientConn::open(&app, &token).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let open = count.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(count.load(Ordering::SeqCst) >= open + 3, "no tick with a client");

    // And it stops again once the client is gone.
    drop(client);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let idle = count.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(count.load(Ordering::SeqCst), idle, "an idle service queried");
}

#[tokio::test]
async fn the_sleep_intervals_have_bounds() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let t = Tunables::default();
    let (lo_idle, lo_warm) = (t.min_idle_to_warm_secs, t.min_warm_to_cold_secs);
    for (patch, ok) in [
        (json!({ "idle_to_warm_secs": lo_idle - 1 }), false),
        (json!({ "idle_to_warm_secs": lo_idle }), true),
        (json!({ "idle_to_warm_secs": 86_400 }), true),
        (json!({ "idle_to_warm_secs": 86_401 }), false),
        (json!({ "warm_to_cold_secs": lo_warm - 1 }), false),
        (json!({ "warm_to_cold_secs": lo_warm }), true),
        (json!({ "warm_to_cold_secs": 2_592_000 }), true),
        (json!({ "warm_to_cold_secs": 2_592_001 }), false),
    ] {
        let (status, body) = app.patch(&token, "/v1/me/settings", patch.clone()).await;
        if ok {
            assert_eq!(status, 200, "{patch}: {body}");
        } else {
            assert_eq!(status, 400, "{patch}: {body}");
            assert_eq!(body["error"]["code"], "setting_out_of_range", "{patch}");
        }
    }
    let (_, me) = app.get(&token, "/v1/me").await;
    assert_eq!(me["settings"]["idle_to_warm_secs"], 86_400);
    assert_eq!(me["settings"]["warm_to_cold_secs"], 2_592_000);
}

#[tokio::test]
async fn build_refuses_a_size_the_provider_does_not_have() {
    let db = need_db!();
    let mut config = Config::for_tests();
    config.sandbox_size = "huge".to_owned();
    let provider: Arc<StubProvider> = StubProvider::new();
    let refused = nanode_control::build(
        config,
        Deps {
            pool: Some(db.pool.clone()),
            provider: Some(ProviderHandle {
                name: "stub".to_owned(),
                provider,
            }),
            tunables: Some(fast_tunables()),
            ..Deps::default()
        },
    )
    .await;
    let Err(e) = refused else {
        panic!("built with an unknown size");
    };
    let message = e.to_string();
    assert!(
        message.contains("huge") && message.contains("medium"),
        "{message}"
    );
}

#[tokio::test]
async fn two_reports_of_the_same_lost_daemon_make_one_machine() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (thread, _d, _, _) = idle_thread(&app, &token).await;
    let seen = row(&app, thread).await.generation;

    // Two ticks (or two processes) saw the same daemon gone at `seen`.
    app.core.daemon_lost(thread, seen).await.unwrap();
    app.core.daemon_lost(thread, seen).await.unwrap();
    eventually("the new machine is made", || async {
        app.provider.total_creates() == 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(app.provider.total_creates(), 2);
    assert_eq!(row(&app, thread).await.generation, seen + 1);
}

#[tokio::test]
async fn a_reconnect_during_a_restore_gets_the_restore_again() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    assert_eq!(pause(&app, &mut d, thread, true, mark).await, Some(1));
    archive(&app, &token, thread).await;
    app.message(&token, thread, "m-again", "again").await;

    // The new machine's daemon gets the restore, then its link drops.
    let boot = app.provider.boot(2).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    let boot_id = Uuid::new_v4();
    let w = d.hello(hello(boot_id, 0, 1, None)).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    drop(d);

    // The same process comes back (`resumed`): the restore is still
    // pending, so the welcome carries it again, and the daemon can resend
    // the result it holds.
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    let mut h = hello(boot_id, 0, 1, None);
    h.start = StartKind::Resumed;
    let w = d.hello(h).await;
    assert_eq!(w.restore.expect("the restore again").manifest.n, Some(1));
    restored(&mut d, 1, mark).await;
    app.wait_state(thread, "active").await;
}

/// A restore result the control plane already recorded (the link that
/// carried it was replaced while the next welcome was being built) comes
/// again: it is taken, changes nothing, and the link stays up.
#[tokio::test]
async fn a_restore_result_sent_again_is_taken_and_changes_nothing() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    assert_eq!(pause(&app, &mut d, thread, true, mark).await, Some(1));
    archive(&app, &token, thread).await;
    app.message(&token, thread, "m-again", "again").await;

    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    // The result reaches the control plane over the earlier link.
    let generation = row(&app, thread).await.generation;
    let done = RestoreDone {
        ok: true,
        capsule_n: 1,
        last_input_seq: mark,
        error: None,
        warnings: Vec::new(),
    };
    assert!(
        app.core
            .store
            .restore_done(thread, generation, &done)
            .await
            .unwrap()
            .is_some()
    );
    let before = app.event_types(thread).await;

    // The daemon sends its stored result again on this link.
    restored(&mut d, 1, mark).await;
    app.wait_state(thread, "active").await;
    let seq = app.message(&token, thread, "m-after", "after").await;
    // The link stays up and inputs flow (the held one, then this one).
    d.until(|m| matches!(m, ControlToDaemon::Input(i) if i.seq == seq).then_some(()))
        .await;
    let restored_events =
        |events: &[(i64, String)]| events.iter().filter(|(_, t)| t == "thread.restored").count();
    assert_eq!(
        restored_events(&app.event_types(thread).await),
        restored_events(&before)
    );
    assert_eq!(row(&app, thread).await.generation, generation);

    // A result for another capsule is still refused.
    let other = RestoreDone {
        ok: true,
        capsule_n: 7,
        last_input_seq: mark,
        error: None,
        warnings: Vec::new(),
    };
    assert!(
        app.core
            .store
            .restore_done(thread, generation, &other)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_restore_plan_that_fails_leaves_the_boot_token_usable() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 0, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    assert_eq!(pause(&app, &mut d, thread, true, mark).await, Some(1));
    archive(&app, &token, thread).await;
    app.message(&token, thread, "m-again", "again").await;

    // Storage is down when the new machine's daemon says hello.
    app.capsules.with(|s| s.plan_fails = true);
    let boot = app.provider.boot(2).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    d.send(&DaemonToControl::Hello(hello(Uuid::new_v4(), 0, 1, None)))
        .await;
    assert_eq!(d.closed().await, 1011);

    // It retries with the same boot token once storage is back.
    app.capsules.with(|s| s.plan_fails = false);
    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    restored(&mut d, 1, mark).await;
    app.wait_state(thread, "active").await;
}

#[tokio::test]
async fn inputs_settled_after_the_capsule_are_not_sent_again_after_a_restore() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    assert_eq!(d.commit_capsule(thread, mark).await, 1);

    // An input after the capsule runs to the end of its turn.
    let seq = app.message(&token, thread, "m-ran", "ran").await;
    assert_eq!(next_input(&mut d).await, seq);
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[seq])).await.unwrap();
    d.event(common::turn_completed(2, turn)).await.unwrap();

    // Another starts a turn that the lost machine never finishes.
    let lost = app.message(&token, thread, "m-lost", "lost").await;
    assert_eq!(next_input(&mut d).await, lost);
    d.event(turn_started(3, Uuid::new_v4(), &[lost])).await.unwrap();

    // The machine is lost; the new one restores the capsule, whose mark is
    // below both inputs. The finished one is not sent again; the one whose
    // turn was closed for the lost daemon runs again (events.md, guarantee
    // 12), before the recovery trigger.
    let generation = row(&app, thread).await.generation;
    app.core.daemon_lost(thread, generation).await.unwrap();
    let (mut d, w) = fresh_daemon(&app, 2).await;
    assert_eq!(w.restore.expect("a restore").manifest.n, Some(1));
    restored(&mut d, 1, mark).await;
    app.wait_state(thread, "active").await;
    let later = app.message(&token, thread, "m-new", "new").await;
    let sent = inputs(&d.drain(Duration::from_millis(500)).await);
    assert!(!sent.contains(&seq), "{sent:?}");
    assert_eq!(sent.first(), Some(&lost), "{sent:?}");
    assert_eq!(sent.last(), Some(&later), "{sent:?}");
}

/// Move the thread's idle clock (and its time in this state) an hour back.
async fn backdate_use(app: &TestApp, thread: Uuid) {
    sqlx::query(
        "UPDATE threads SET last_used_at = now() - interval '1 hour',
                            state_since = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(thread)
    .execute(&app.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn daemon_activity_with_no_turn_open_does_not_hold_the_thread_awake() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 60, 3600).await;
    let (thread, mut d, _, mark) = idle_thread(&app, &token).await;
    backdate_use(&app, thread).await;
    let used = row(&app, thread).await.last_used_at;

    // The daemon reports activity again and again, with no turn open.
    for _ in 0..3 {
        d.send(&DaemonToControl::Status(status(None, mark))).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    eventually("the activity is recorded", || async {
        row(&app, thread)
            .await
            .last_daemon_output_at
            .is_some_and(|t| t > used)
    })
    .await;
    assert_eq!(row(&app, thread).await.last_used_at, used);
    app.core.tick().await.unwrap();
    app.wait_state(thread, "pausing").await;
}

#[tokio::test]
async fn the_idle_clock_runs_from_the_end_of_the_last_turn() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (thread, mut d, _, _) = idle_thread(&app, &token).await;
    let seq = app.message(&token, thread, "m-turn", "work").await;
    assert_eq!(next_input(&mut d).await, seq);
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[seq])).await.unwrap();
    backdate_use(&app, thread).await;
    let used = row(&app, thread).await.last_used_at;
    d.event(common::item(2, "item.started", turn, "it_1", ""))
        .await
        .unwrap();
    assert_eq!(row(&app, thread).await.last_used_at, used);
    d.event(common::turn_completed(3, turn)).await.unwrap();
    assert!(row(&app, thread).await.last_used_at > used);
}

#[tokio::test]
async fn a_message_clears_the_capsule_wake_mark() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (thread, _d, _, _) = idle_thread(&app, &token).await;
    sqlx::query("UPDATE threads SET woken_for = 'capsule_stale' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    app.message(&token, thread, "m-user", "hello").await;
    assert_eq!(row(&app, thread).await.woken_for, None);
}

#[tokio::test]
async fn a_daemon_connection_runs_one_capsule_request_at_a_time() {
    use nanode_proto::daemon::{BlobSize, CapsuleBegin, DaemonCall, DaemonRequest};
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (_thread, mut d, _, _) = idle_thread(&app, &token).await;

    let gate = app.capsules.begin_gate.lock().await;
    for id in [1, 2] {
        d.send(&DaemonToControl::Req(DaemonRequest {
            id,
            key: format!("cap-{id}-begin"),
            call: DaemonCall::CapsuleBegin(CapsuleBegin {
                blobs: vec![BlobSize {
                    sha256: nanode_proto::capsule::Sha256Hex::parse(&"a".repeat(64)).unwrap(),
                    bytes: 1,
                }],
            }),
        }))
        .await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(app.capsules.calls("begin"), 1);
    drop(gate);
    let done = d
        .drain(Duration::from_millis(500))
        .await
        .into_iter()
        .filter(|m| matches!(m, ControlToDaemon::Res(r) if r.ok))
        .count();
    assert_eq!(done, 2);
    assert_eq!(app.capsules.calls("begin"), 2);
}

#[tokio::test]
async fn a_capsule_begin_stores_no_upload_url_and_a_resend_gets_fresh_ones() {
    use nanode_proto::daemon::{BlobSize, CapsuleBegin, DaemonCall, DaemonRequest};
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (thread, mut d, _, _) = idle_thread(&app, &token).await;
    app.capsules.with(|s| s.begin_missing = true);

    let begin = |id: u64| {
        DaemonToControl::Req(DaemonRequest {
            id,
            key: "cap-1-begin".to_owned(),
            call: DaemonCall::CapsuleBegin(CapsuleBegin {
                blobs: vec![BlobSize {
                    sha256: nanode_proto::capsule::Sha256Hex::parse(&"b".repeat(64)).unwrap(),
                    bytes: 7,
                }],
            }),
        })
    };
    let mut urls = Vec::new();
    for id in [1, 2] {
        d.send(&begin(id)).await;
        let res = d
            .until(|m| match m {
                ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
                _ => None,
            })
            .await;
        assert!(res.ok, "{:?}", res.error);
        let result = res.result.unwrap();
        urls.push(result["missing"][0]["put_url"].as_str().unwrap().to_owned());
        assert_eq!(result["missing"][0]["sha256"], "b".repeat(64));
    }
    // Acted on once; the resend is signed afresh.
    assert_eq!(app.capsules.calls("begin"), 1);
    assert_ne!(urls[0], urls[1]);
    assert!(urls[1].contains("bytes=7"), "{}", urls[1]);
    let stored: String = sqlx::query_scalar(
        "SELECT result::text FROM daemon_requests WHERE thread_id = $1 AND key = 'cap-1-begin'",
    )
    .bind(thread)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert!(!stored.contains("scripted://"), "{stored}");
    assert!(stored.contains(&"b".repeat(64)), "{stored}");
}

#[tokio::test]
async fn the_welcome_names_the_capsule_caps_the_control_plane_enforces() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        sleepy(t);
        t.capsule.blob_max_bytes = 1000;
        t.capsule.capsule_max_bytes = 5000;
    })
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (_d, welcome) = app.running_daemon(&token, thread).await;
    assert_eq!(welcome.config.limits.get("capsule_blob_cap"), Some(&json!(1000)));
    assert_eq!(welcome.config.limits.get("capsule_total_cap"), Some(&json!(5000)));
}
