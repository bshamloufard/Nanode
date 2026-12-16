//! The concurrency cap and the queue (p4-queue.md) against real Postgres,
//! with the stub provider and in-test daemons. "Running" below is what the
//! stub counts: machines made or resumed and not since paused or destroyed,
//! plus creates not yet answered; its high-water mark is the most there
//! ever were at once.

mod common;

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::time::{Duration, Instant};

use common::{ClientConn, DaemonConn, TestApp, WAIT, hello, status, turn_completed, turn_started};
use nanode_control::Tunables;
use nanode_control::store::ThreadRow;
use nanode_proto::client::{ServerMsg, ThreadPatch};
use nanode_proto::daemon::{DaemonToControl, RestoreDone};
use nanode_sandbox::BootFile;
use serde_json::json;
use uuid::Uuid;

fn tunables(t: &mut Tunables) {
    t.min_idle_to_warm_secs = 0;
    t.capsule_write_timeout = Duration::from_secs(2);
    t.shutdown_wait = Duration::from_millis(200);
}

async fn start(db: common::TestDb) -> TestApp {
    TestApp::start_with(db, tunables).await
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

/// A new user with `max_active_threads` `cap`, whose idle threads pause as
/// soon as they are asked to and whose warm ones stay warm for an hour.
async fn user(app: &TestApp, cap: u32) -> (Uuid, String) {
    let (user, token) = app.user().await;
    let (status, body) = app
        .patch(
            &token,
            "/v1/me/settings",
            json!({ "max_active_threads": cap, "idle_to_warm_secs": 0, "warm_to_cold_secs": 3600 }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    (user, token)
}

async fn set_cap(app: &TestApp, token: &str, cap: u32) {
    let (status, body) = app
        .patch(token, "/v1/me/settings", json!({ "max_active_threads": cap }))
        .await;
    assert_eq!(status, 200, "{body}");
}

async fn row(app: &TestApp, thread: Uuid) -> ThreadRow {
    app.core.store.thread(thread).await.unwrap().expect("thread row")
}

/// The thread of each machine started or resumed, in order.
fn started(app: &TestApp) -> Vec<Uuid> {
    app.provider
        .with(|s| s.boots.iter().map(|b| b.thread_id).collect())
}

fn high_water(app: &TestApp) -> usize {
    app.provider.with(|s| s.high_water)
}

/// The user's queue, oldest first.
async fn queued(app: &TestApp, user: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT id FROM threads WHERE user_id = $1 AND waiting_for_slot_at IS NOT NULL
         ORDER BY waiting_for_slot_at, id",
    )
    .bind(user)
    .fetch_all(&app.db.pool)
    .await
    .unwrap()
}

/// Threads `t` that hold a slot (data-model.md, Thread lifecycle): in a
/// slot state, or with a machine that may run.
const HOLDS: &str = "(t.state IN ('waking', 'active', 'pausing')
    OR EXISTS (SELECT 1 FROM sandboxes m WHERE m.thread_id = t.id AND m.destroyed_at IS NULL
               AND m.paused_at IS NULL AND (m.provider_ref <> '' OR m.created_at > now() - interval '600 seconds')))";

/// The user's threads that hold a slot.
async fn awake(app: &TestApp, user: Uuid) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM threads t WHERE t.user_id = $1 AND {HOLDS}"
    )))
    .bind(user)
    .fetch_one(&app.db.pool)
    .await
    .unwrap()
}

/// Every user's threads that hold a slot.
async fn awake_all(app: &TestApp) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM threads t WHERE {HOLDS}"
    )))
    .fetch_one(&app.db.pool)
    .await
    .unwrap()
}

/// The `message` of the thread's notices with `code`, oldest first.
async fn notice_texts(app: &TestApp, thread: Uuid, code: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT data->>'message' FROM events WHERE thread_id = $1 AND type = 'notice' AND data->>'code' = $2
         ORDER BY seq",
    )
    .bind(thread)
    .bind(code)
    .fetch_all(&app.db.pool)
    .await
    .unwrap()
}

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

async fn wait_in(app: &TestApp, thread: Uuid, states: &[&str]) {
    let what = format!("{thread} in one of {states:?}");
    eventually(&what, || async {
        states.contains(&app.state(thread).await.as_str())
    })
    .await;
}

/// Wait for the next machine started after the `seen` already handled.
async fn next_boot(app: &TestApp, seen: &mut usize) -> BootFile {
    let n = *seen + 1;
    let boot = app.provider.boot(n).await;
    *seen = n;
    boot
}

/// A thread's daemon, connected.
struct Running {
    thread: Uuid,
    d: DaemonConn,
    /// The welcome carried a restore.
    restored: bool,
}

/// Connect the machine `boot` started as its daemon would: finish any
/// restore, report every input taken, and wait until the thread is
/// `active` (or already pausing, when it was woken to write a capsule).
async fn run(app: &TestApp, boot: &BootFile) -> Running {
    let thread = boot.thread_id;
    let mut d = DaemonConn::connect(app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    let welcome = d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
    let restored = welcome.restore.is_some();
    if let Some(r) = welcome.restore {
        d.send(&DaemonToControl::RestoreDone(RestoreDone {
            ok: true,
            capsule_n: r.manifest.n.expect("a stored manifest"),
            last_input_seq: r.manifest.last_input_seq,
            error: None,
            warnings: Vec::new(),
        }))
        .await;
    }
    // Report the daemon's mark until the thread is up with every input
    // taken: inputs may still be appended as it comes up (a recovery
    // trigger), and a status sent during a restore is not taken.
    let up = tokio::time::timeout(WAIT, async {
        loop {
            let r = row(app, thread).await;
            if matches!(r.state.as_str(), "active" | "pausing") && r.delivered_input_seq >= r.last_input_seq {
                return;
            }
            d.send(&DaemonToControl::Status(status(None, r.last_input_seq)))
                .await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(up.is_ok(), "{thread} never came up");
    Running { thread, d, restored }
}

/// Pause the thread's machine as the idle timer would, answering the
/// capsule request (`commit`: with a capsule; otherwise failing it), and
/// wait for `warm`.
async fn pause(app: &TestApp, r: Running, commit: bool) {
    let Running { thread, mut d, .. } = r;
    let mark = row(app, thread).await.last_input_seq;
    let core = app.core.clone();
    let pausing = tokio::spawn(async move { core.pause(thread).await });
    d.write_capsule(thread, commit, mark).await;
    pausing.await.unwrap().unwrap();
    app.wait_state(thread, "warm").await;
}

#[tokio::test]
async fn twenty_simultaneous_wakes_run_three_at_a_time_in_queue_order() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = user(&app, 3).await;
    let mut threads = Vec::new();
    for _ in 0..20 {
        threads.push(app.thread(&token).await);
    }
    let ids: Vec<String> = (0..threads.len()).map(|i| format!("m-{i}")).collect();
    let sends = threads
        .iter()
        .zip(&ids)
        .map(|(t, id)| app.message(&token, *t, id, "go"));
    futures_util::future::join_all(sends).await;
    eventually("three start and seventeen queue", || async {
        started(&app).len() == 3 && queued(&app, user).await.len() == 17
    })
    .await;
    let order = queued(&app, user).await;

    // Each running thread pauses in turn; each pause starts the next.
    let (mut seen, mut running) = (0, VecDeque::new());
    for done in 0..20 {
        let expect = (3 + done).min(20);
        eventually("the next queued thread starts", || async {
            started(&app).len() >= expect
        })
        .await;
        while seen < started(&app).len() {
            let boot = next_boot(&app, &mut seen).await;
            running.push_back(run(&app, &boot).await);
        }
        assert!(running.len() <= 3, "{} running", running.len());
        pause(&app, running.pop_front().unwrap(), true).await;
    }

    assert_eq!(started(&app)[3..], order[..], "queued threads start oldest first");
    assert_eq!(app.provider.total_creates(), 20);
    assert!(high_water(&app) <= 3, "high-water mark {}", high_water(&app));
    for t in threads {
        let r = row(&app, t).await;
        assert_eq!((r.state.as_str(), r.waiting_for_slot_at), ("warm", None));
    }
}

/// First wake, wake from warm, restore from cold, re-drive after a lost
/// daemon and a `capsule_stale` wake, all at once, under a cap of 2.
#[tokio::test]
async fn every_way_into_a_machine_goes_through_the_gate() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        t.daemon_lost_after = Duration::from_millis(300);
    })
    .await;
    let (user, token) = user(&app, 5).await;
    let mut seen = 0;

    // Warm, on a paused machine.
    let warm = app.thread(&token).await;
    app.message(&token, warm, "m-w", "w").await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause(&app, r, true).await;
    // Cold, with a capsule.
    let cold = app.thread(&token).await;
    app.message(&token, cold, "m-c", "c").await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause(&app, r, true).await;
    sqlx::query("UPDATE threads SET state_since = now() - interval '2 hours' WHERE id = $1")
        .bind(cold)
        .execute(&app.db.pool)
        .await
        .unwrap();
    app.core.archive(cold).await.unwrap();
    app.wait_state(cold, "cold").await;
    // Warm and stale, aged: the tick wakes it to write a capsule.
    let stale = app.thread(&token).await;
    app.message(&token, stale, "m-s", "s").await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause(&app, r, false).await;
    sqlx::query("UPDATE threads SET state_since = now() - interval '2 hours' WHERE id = $1")
        .bind(stale)
        .execute(&app.db.pool)
        .await
        .unwrap();
    // Active with a turn open and a capsule; its daemon is about to be lost.
    let lost = app.thread(&token).await;
    let seq = app.message(&token, lost, "m-l", "l").await;
    let mut r = run(&app, &next_boot(&app, &mut seen).await).await;
    r.d.commit_capsule(lost, seq).await;
    r.d.event(turn_started(1, Uuid::new_v4(), &[seq])).await.unwrap();
    let lost_generation = row(&app, lost).await.generation;
    // New.
    let fresh = app.thread(&token).await;

    set_cap(&app, &token, 2).await;
    app.provider.with(|s| s.reset_high_water());
    drop(r);
    // Unseen for longer than `daemon_lost_after`, and no longer connected:
    // the server sees the close a moment after the test makes it.
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.wait_daemon_gone(lost).await;
    let core = app.core.clone();
    let tick = tokio::spawn(async move { core.tick().await });
    let sends =
        [(warm, "m-w2"), (cold, "m-c2"), (fresh, "m-f")].map(|(t, id)| app.message(&token, t, id, "go"));
    futures_util::future::join_all(sends).await;
    tick.await.unwrap().unwrap();

    let mut ran = Vec::new();
    while ran.len() < 5 {
        let boot = next_boot(&app, &mut seen).await;
        let r = run(&app, &boot).await;
        assert!(awake(&app, user).await <= 2);
        ran.push((r.thread, r.restored));
        pause(&app, r, true).await;
    }
    let threads: HashSet<Uuid> = ran.iter().map(|(t, _)| *t).collect();
    assert_eq!(threads, HashSet::from([warm, cold, stale, lost, fresh]));
    assert!(high_water(&app) <= 2, "high-water mark {}", high_water(&app));
    let restored: HashSet<Uuid> = ran.iter().filter(|(_, r)| *r).map(|(t, _)| *t).collect();
    assert_eq!(restored, HashSet::from([cold, lost]), "restores");
    assert_eq!(
        app.provider.with(|s| s.resumed.len()),
        2,
        "warm and stale resumed"
    );
    assert!(row(&app, lost).await.generation > lost_generation);
    assert!(
        !row(&app, stale).await.capsule_stale,
        "the stale thread wrote a capsule"
    );
}

#[tokio::test]
async fn a_slot_freed_by_pause_failure_delete_or_a_raised_cap_starts_the_next_at_once() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = user(&app, 1).await;
    let mut seen = 0;
    let t: Vec<Uuid> = futures_util::future::join_all((0..5).map(|_| app.thread(&token))).await;

    app.message(&token, t[0], "m-0", "go").await;
    let a = run(&app, &next_boot(&app, &mut seen).await).await;
    app.message(&token, t[1], "m-1", "go").await;
    eventually("t1 queued", || async { queued(&app, user).await == [t[1]] }).await;

    // A pause.
    pause(&app, a, true).await;
    let b = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(b.thread, t[1]);
    app.message(&token, t[2], "m-2", "go").await;
    eventually("t2 queued", || async { queued(&app, user).await == [t[2]] }).await;

    // A failure.
    app.core.fail(t[1], &["active"], "test".to_owned()).await.unwrap();
    let c = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(c.thread, t[2]);
    drop(b);
    app.message(&token, t[3], "m-3", "go").await;
    eventually("t3 queued", || async { queued(&app, user).await == [t[3]] }).await;

    // A delete.
    let (status, _) = app.delete(&token, &format!("/v1/threads/{}", t[2])).await;
    assert_eq!(status, 202);
    let d = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(d.thread, t[3]);
    drop(c);
    app.message(&token, t[4], "m-4", "go").await;
    eventually("t4 queued", || async { queued(&app, user).await == [t[4]] }).await;
    assert!(high_water(&app) <= 1, "high-water mark {}", high_water(&app));

    // A raised cap.
    set_cap(&app, &token, 2).await;
    let e = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(e.thread, t[4]);
    assert_eq!(awake(&app, user).await, 2);
    drop((d, e));
}

#[tokio::test]
async fn lowering_the_cap_stops_new_starts_and_interrupts_nothing() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = user(&app, 3).await;
    let mut seen = 0;
    let mut running = Vec::new();
    for i in 0..3 {
        let t = app.thread(&token).await;
        app.message(&token, t, &format!("m-{i}"), "go").await;
        running.push(run(&app, &next_boot(&app, &mut seen).await).await);
    }
    set_cap(&app, &token, 1).await;
    let late = app.thread(&token).await;
    app.message(&token, late, "m-late", "go").await;
    eventually("queued", || async { queued(&app, user).await == [late] }).await;
    for r in &running {
        assert_eq!(app.state(r.thread).await, "active", "nothing is interrupted");
    }
    // Two pauses leave one awake: still at the cap.
    for _ in 0..2 {
        pause(&app, running.pop().unwrap(), true).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(started(&app).len(), 3);
    assert_eq!(queued(&app, user).await, [late]);
    // The third frees the one slot.
    pause(&app, running.pop().unwrap(), true).await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, late);
}

#[tokio::test]
async fn a_missed_start_is_picked_up_by_the_next_tick() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = user(&app, 1).await;
    let mut seen = 0;
    let a = app.thread(&token).await;
    let b = app.thread(&token).await;
    app.message(&token, a, "m-a", "go").await;
    let _a = run(&app, &next_boot(&app, &mut seen).await).await;
    let starts = app.core.queue_starts_finished();
    app.message(&token, b, "m-b", "go").await;
    eventually("b queued", || async { queued(&app, user).await == [b] }).await;
    // Queuing B starts the queue once more in the background (a slot may
    // have been given back meanwhile). Made after that has looked, the
    // moves below are the only ones nobody was told of; a start still to
    // come would find A's slot free and start B itself.
    eventually("the queue started once more", || async {
        app.core.queue_starts_finished() > starts
    })
    .await;

    // The process that paused A's machine and moved A out of its slot died
    // before it started the queue: the moves are made here, with nobody
    // told.
    sqlx::query("UPDATE sandboxes SET paused_at = now() WHERE thread_id = $1")
        .bind(a)
        .execute(&app.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE threads SET state = 'warm', state_since = now() WHERE id = $1")
        .bind(a)
        .execute(&app.db.pool)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(queued(&app, user).await, [b], "nothing started it");
    assert_eq!(
        app.core.store.due_threads().await.unwrap().due,
        1,
        "the queue keeps the tick going"
    );

    app.core.tick().await.unwrap();
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, b);
}

#[tokio::test]
async fn users_at_their_caps_do_not_delay_each_other() {
    let db = need_db!();
    let app = start(db).await;
    let (x, x_token) = user(&app, 1).await;
    let (_, y_token) = user(&app, 1).await;
    let mut seen = 0;
    let x1 = app.thread(&x_token).await;
    let x2 = app.thread(&x_token).await;
    let y1 = app.thread(&y_token).await;
    app.message(&x_token, x1, "m-x1", "go").await;
    let _x1 = run(&app, &next_boot(&app, &mut seen).await).await;
    app.message(&x_token, x2, "m-x2", "go").await;
    eventually("x2 queued", || async { queued(&app, x).await == [x2] }).await;
    app.message(&y_token, y1, "m-y1", "go").await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, y1, "the other user's queue does not hold this one up");
    assert_eq!(queued(&app, x).await, [x2]);
}

#[tokio::test]
async fn the_global_cap_starts_the_oldest_across_users() {
    let db = need_db!();
    let app = TestApp::start_full(db, tunables, |c| c.max_sandboxes = 2, None).await;
    let (x, x_token) = user(&app, 5).await;
    let (y, y_token) = user(&app, 5).await;
    let mut seen = 0;
    let [x1, x2, x3] = [
        app.thread(&x_token).await,
        app.thread(&x_token).await,
        app.thread(&x_token).await,
    ];
    let [y1, y2] = [app.thread(&y_token).await, app.thread(&y_token).await];

    app.message(&x_token, x1, "m-x1", "go").await;
    let rx1 = run(&app, &next_boot(&app, &mut seen).await).await;
    app.message(&y_token, y1, "m-y1", "go").await;
    let ry1 = run(&app, &next_boot(&app, &mut seen).await).await;
    // Both users are below their own caps; all slots are taken.
    app.message(&x_token, x2, "m-x2", "go").await;
    eventually("x2 queued", || async { queued(&app, x).await == [x2] }).await;
    app.message(&y_token, y2, "m-y2", "go").await;
    eventually("y2 queued", || async { queued(&app, y).await == [y2] }).await;
    app.message(&x_token, x3, "m-x3", "go").await;
    eventually("x3 queued", || async { queued(&app, x).await == [x2, x3] }).await;
    for t in [x2, y2, x3] {
        assert_eq!(notices(&app, t, "provider_busy").await, 1);
    }
    let (_, body) = app.get(&y_token, &format!("/v1/threads/{y2}")).await;
    assert_eq!(body["waiting_for_slot"], true);

    // X's slot goes to X's oldest, then Y's slot to Y's (older than X's
    // next), then X's next.
    pause(&app, rx1, true).await;
    let rx2 = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(rx2.thread, x2);
    pause(&app, ry1, true).await;
    let ry2 = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(ry2.thread, y2);
    pause(&app, rx2, true).await;
    let rx3 = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(rx3.thread, x3);
    assert!(high_water(&app) <= 2, "high-water mark {}", high_water(&app));
    drop((ry2, rx3));
}

#[tokio::test]
async fn the_global_cap_lets_a_younger_thread_by_when_the_older_ones_user_is_full() {
    let db = need_db!();
    let app = TestApp::start_full(db, tunables, |c| c.max_sandboxes = 2, None).await;
    let (x, x_token) = user(&app, 1).await;
    let (_, y_token) = user(&app, 5).await;
    let mut seen = 0;
    let [x1, x2] = [app.thread(&x_token).await, app.thread(&x_token).await];
    let [y1, y2] = [app.thread(&y_token).await, app.thread(&y_token).await];
    app.message(&x_token, x1, "m-x1", "go").await;
    let _rx1 = run(&app, &next_boot(&app, &mut seen).await).await;
    app.message(&y_token, y1, "m-y1", "go").await;
    let ry1 = run(&app, &next_boot(&app, &mut seen).await).await;
    app.message(&x_token, x2, "m-x2", "go").await;
    eventually("x2 queued", || async { queued(&app, x).await == [x2] }).await;
    app.message(&y_token, y2, "m-y2", "go").await;
    eventually("y2 queued", || async {
        row(&app, y2).await.waiting_for_slot_at.is_some()
    })
    .await;
    // A global slot frees; X is at its own cap, so Y's younger thread goes.
    pause(&app, ry1, true).await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, y2);
    assert_eq!(queued(&app, x).await, [x2]);
}

#[tokio::test]
async fn capacity_then_success_waits_with_one_notice_and_backs_off() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        t.capacity_backoff = Duration::from_millis(300);
        t.capacity_backoff_max = Duration::from_millis(500);
    })
    .await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    app.provider.with(|s| s.capacity = true);
    app.message(&token, thread, "m-1", "go").await;
    eventually("queued after the provider's answer", || async {
        let r = row(&app, thread).await;
        r.state == "cold" && r.waiting_for_slot_at.is_some()
    })
    .await;
    assert_eq!(app.states(thread).await, ["waking", "cold"]);
    assert_eq!(notices(&app, thread, "provider_busy").await, 1);
    let texts = notice_texts(&app, thread, "provider_busy").await;
    assert!(texts[0].contains("provider"), "{texts:?}");
    let (_, body) = app.get(&token, &format!("/v1/threads/{thread}")).await;
    assert_eq!(body["waiting_for_slot"], true);

    // Not even the first retry is at once.
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app.provider.total_creates(), 1, "not before the first backoff");
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.core.tick().await.unwrap();
    eventually("a second try", || async { app.provider.total_creates() == 2 }).await;
    wait_in(&app, thread, &["cold"]).await;
    // The same answer doubles the wait (capped at 500 ms) and posts no
    // second notice.
    tokio::time::sleep(Duration::from_millis(350)).await;
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(app.provider.total_creates(), 2, "not before the doubled backoff");
    assert_eq!(notices(&app, thread, "provider_busy").await, 1);

    app.provider.with(|s| s.capacity = false);
    tokio::time::sleep(Duration::from_millis(200)).await;
    app.core.tick().await.unwrap();
    let mut seen = 0;
    let _r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(app.state(thread).await, "active");
    assert_eq!(notices(&app, thread, "provider_busy").await, 1);
    assert_eq!(
        capacity_since(&app, thread).await,
        None,
        "the run ends once active"
    );
    let (_, body) = app.get(&token, &format!("/v1/threads/{thread}")).await;
    assert_eq!(body["waiting_for_slot"], false);
}

/// Run the tick every 50 ms for `dur`.
async fn tick_for(app: &TestApp, dur: Duration) {
    let end = Instant::now() + dur;
    while Instant::now() < end {
        app.core.tick().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// When the thread's run of `Capacity` answers began.
async fn capacity_since(app: &TestApp, thread: Uuid) -> Option<chrono::DateTime<chrono::Utc>> {
    sqlx::query_scalar("SELECT capacity_since FROM threads WHERE id = $1")
        .bind(thread)
        .fetch_one(&app.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_full_provider_is_waited_for_by_time_not_by_count() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        t.capacity_backoff = Duration::from_millis(20);
        t.capacity_backoff_max = Duration::from_millis(40);
        t.capacity_wait = Duration::from_secs(5);
    })
    .await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    app.provider.with(|s| s.capacity = true);
    app.message(&token, thread, "m-1", "go").await;
    // Far more answers than `max_wake_attempts`, well inside the wait. The
    // count is what is waited for: a slow machine gets through fewer ticks
    // in the same length of time.
    let end = Instant::now() + Duration::from_secs(4);
    while app.provider.total_creates() <= 5 && Instant::now() < end {
        tick_for(&app, Duration::from_millis(100)).await;
    }
    let tries = app.provider.total_creates();
    assert!(tries > 5, "{tries} tries");
    assert_ne!(app.state(thread).await, "failed");
    assert!(capacity_since(&app, thread).await.is_some());

    app.provider.with(|s| s.capacity = false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    app.core.tick().await.unwrap();
    let mut seen = 0;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, thread);
    assert_eq!(
        capacity_since(&app, thread).await,
        None,
        "the run ends once active"
    );
}

#[tokio::test]
async fn capacity_past_the_wait_fails_the_thread_and_spares_the_rest() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        t.capacity_backoff = Duration::from_millis(20);
        t.capacity_backoff_max = Duration::from_millis(40);
        t.capacity_wait = Duration::from_millis(600);
    })
    .await;
    let (_, token) = user(&app, 3).await;
    // Ticks run below: keep the running threads from idling out.
    app.intervals(&token, 3600, 3600).await;
    let [busy, u, v] = [
        app.thread(&token).await,
        app.thread(&token).await,
        app.thread(&token).await,
    ];
    app.provider.with(|s| s.capacity_keys.push(busy.to_string()));
    let sent = Instant::now();
    for (t, id) in [(busy, "m-b"), (u, "m-u"), (v, "m-v")] {
        app.message(&token, t, id, "go").await;
    }
    let mut seen = 0;
    let mut others = Vec::new();
    for _ in 0..2 {
        others.push(run(&app, &next_boot(&app, &mut seen).await).await);
    }
    let failed = tokio::time::timeout(WAIT, async {
        while app.state(busy).await != "failed" {
            tokio::time::sleep(Duration::from_millis(50)).await;
            app.core.tick().await.unwrap();
        }
    })
    .await;
    assert!(failed.is_ok(), "the busy thread never failed");
    assert!(
        sent.elapsed() >= Duration::from_millis(600),
        "{:?}",
        sent.elapsed()
    );
    let r = row(&app, busy).await;
    assert_eq!(r.waiting_for_slot_at, None);
    let detail: String = sqlx::query_scalar(
        "SELECT data->>'detail' FROM events WHERE thread_id = $1 AND type = 'thread.state'
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(busy)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert!(detail.contains("A new message tries again"), "{detail}");
    assert_eq!(notices(&app, busy, "provider_busy").await, 1);
    for r in &others {
        assert_eq!(app.state(r.thread).await, "active", "the others carry on");
    }
    assert!(others.iter().any(|r| r.thread == u) && others.iter().any(|r| r.thread == v));

    // Failed for good: the tick does not try it again; a new message does.
    let creates = app.provider.total_creates();
    tick_for(&app, Duration::from_millis(200)).await;
    assert_eq!(app.provider.total_creates(), creates);
    app.provider.with(|s| s.capacity_keys.clear());
    app.message(&token, busy, "m-b2", "again").await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, busy);
    drop(others);
}

/// Pause a running thread with a complete capsule, then mark that capsule
/// incomplete: its machine holds work no capsule has.
async fn pause_incomplete(app: &TestApp, r: Running) {
    let thread = r.thread;
    pause(app, r, true).await;
    sqlx::query("UPDATE threads SET capsule_incomplete_n = capsule_n WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let r = row(app, thread).await;
    assert!(!r.capsule_stale && r.holds_unsaved_work());
}

#[tokio::test]
async fn capacity_on_resume_keeps_the_paused_machine() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    app.message(&token, thread, "m-1", "go").await;
    let mut seen = 0;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause(&app, r, false).await;
    let generation = row(&app, thread).await.generation;
    let machines = app.provider.with(|s| s.live.len());

    app.provider.with(|s| s.resume_capacity = true);
    app.message(&token, thread, "m-2", "again").await;
    eventually("queued, warm", || async {
        let r = row(&app, thread).await;
        r.state == "warm" && r.waiting_for_slot_at.is_some()
    })
    .await;
    assert_eq!(
        app.states(thread).await,
        ["waking", "active", "pausing", "warm", "waking", "warm"]
    );
    assert_eq!(app.provider.with(|s| s.live.len()), machines, "nothing destroyed");
    assert_eq!(row(&app, thread).await.generation, generation);
    assert_eq!(notices(&app, thread, "provider_busy").await, 1);

    app.provider.with(|s| s.resume_capacity = false);
    tokio::time::sleep(Duration::from_millis(100)).await;
    app.core.tick().await.unwrap();
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, thread);
    assert_eq!(app.provider.with(|s| s.resumed.len()), 1);
    assert_eq!(row(&app, thread).await.generation, generation);
}

/// C2 and C3: a machine whose latest capsule is incomplete, under a
/// provider full for longer than the wait, fails the thread and is kept.
#[tokio::test]
async fn capacity_past_the_wait_on_resume_fails_keeping_an_incomplete_machine() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        t.capacity_backoff = Duration::from_millis(20);
        t.capacity_backoff_max = Duration::from_millis(40);
        t.capacity_wait = Duration::from_millis(400);
    })
    .await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    app.message(&token, thread, "m-1", "go").await;
    let mut seen = 0;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause_incomplete(&app, r).await;
    let generation = row(&app, thread).await.generation;

    app.provider.with(|s| s.resume_capacity = true);
    app.message(&token, thread, "m-2", "again").await;
    let failed = tokio::time::timeout(WAIT, async {
        while app.state(thread).await != "failed" {
            tokio::time::sleep(Duration::from_millis(50)).await;
            app.core.tick().await.unwrap();
        }
    })
    .await;
    assert!(failed.is_ok(), "never failed");
    assert!(app.provider.with(|s| s.destroyed.is_empty()), "nothing destroyed");
    assert_eq!(app.provider.total_creates(), 1, "no new machine");
    assert_eq!(row(&app, thread).await.generation, generation);
    // The sweep keeps it too.
    sqlx::query("UPDATE sandboxes SET created_at = now() - interval '2 hours' WHERE thread_id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert!(app.provider.with(|s| s.destroyed.is_empty()), "the sweep kept it");

    // The next message resumes the same machine.
    app.provider.with(|s| s.resume_capacity = false);
    app.message(&token, thread, "m-3", "once more").await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, thread);
    assert_eq!(app.provider.with(|s| s.resumed.len()), 1);
}

/// C3: a plain resume error on a machine whose latest capsule is
/// incomplete keeps the machine and tries the resume again later.
#[tokio::test]
async fn a_resume_error_keeps_a_machine_whose_capsule_is_incomplete() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        t.resume_retry_backoff = Duration::from_secs(60);
    })
    .await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    app.message(&token, thread, "m-1", "go").await;
    let mut seen = 0;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause_incomplete(&app, r).await;

    app.provider.with(|s| s.resume_fails = true);
    app.message(&token, thread, "m-2", "again").await;
    eventually("back to warm to try again later", || async {
        let (state, failures): (String, i32) =
            sqlx::query_as("SELECT state, resume_failures FROM threads WHERE id = $1")
                .bind(thread)
                .fetch_one(&app.db.pool)
                .await
                .unwrap();
        state == "warm" && failures == 1
    })
    .await;
    assert!(app.provider.with(|s| s.destroyed.is_empty()), "nothing destroyed");
    assert_eq!(app.provider.total_creates(), 1, "no new machine");
}

/// C2: a repair wake (no input waiting) under a full provider never fails:
/// it ends `warm` with its machine and is tried again after the backoff.
#[tokio::test]
async fn a_repair_wake_under_a_full_provider_ends_warm_and_is_retried() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        t.capacity_backoff = Duration::from_millis(20);
        t.capacity_backoff_max = Duration::from_millis(40);
        t.capacity_wait = Duration::from_millis(200);
    })
    .await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    app.message(&token, thread, "m-1", "go").await;
    let mut seen = 0;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause(&app, r, false).await;
    sqlx::query("UPDATE threads SET state_since = now() - interval '2 hours' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();

    app.provider.with(|s| s.resume_capacity = true);
    tick_for(&app, Duration::from_millis(700)).await;
    let calls = app.provider.with(|s| s.resume_calls);
    assert!(calls >= 3, "{calls} resumes tried");
    eventually("warm between tries", || async {
        app.state(thread).await == "warm"
    })
    .await;
    assert!(!app.states(thread).await.contains(&"failed".to_owned()));
    assert!(app.provider.with(|s| s.destroyed.is_empty()), "nothing destroyed");

    app.provider.with(|s| s.resume_capacity = false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    app.core.tick().await.unwrap();
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, thread);
    pause(&app, r, true).await;
    assert!(!row(&app, thread).await.capsule_stale);
}

#[tokio::test]
async fn a_transient_answer_waits_at_least_its_retry_after() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    app.provider.with(|s| {
        s.transient = 1;
        s.transient_retry_after = Some(Duration::from_millis(500));
    });
    let sent = Instant::now();
    app.message(&token, thread, "m-1", "go").await;
    app.provider.boot(1).await;
    assert!(
        sent.elapsed() >= Duration::from_millis(500),
        "{:?}",
        sent.elapsed()
    );
    assert_eq!(app.provider.total_creates(), 2);
}

#[tokio::test]
async fn a_capsule_stale_wake_never_takes_the_slot_from_a_waiting_message() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = user(&app, 2).await;
    let mut seen = 0;
    // A stale, aged warm thread.
    let stale = app.thread(&token).await;
    app.message(&token, stale, "m-s", "s").await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause(&app, r, false).await;
    sqlx::query("UPDATE threads SET state_since = now() - interval '2 hours' WHERE id = $1")
        .bind(stale)
        .execute(&app.db.pool)
        .await
        .unwrap();
    // A thread mid-turn holds the one slot.
    let busy = app.thread(&token).await;
    let seq = app.message(&token, busy, "m-b", "b").await;
    let mut a = run(&app, &next_boot(&app, &mut seen).await).await;
    let turn = Uuid::new_v4();
    a.d.event(turn_started(1, turn, &[seq])).await.unwrap();
    set_cap(&app, &token, 1).await;

    // The reaper's wake queues first; a message queues after it.
    app.core.tick().await.unwrap();
    eventually("stale queued", || async { queued(&app, user).await == [stale] }).await;
    let waiting = app.thread(&token).await;
    app.message(&token, waiting, "m-w", "w").await;
    eventually("message queued", || async {
        queued(&app, user).await == [stale, waiting]
    })
    .await;

    // The slot goes to the message although the capsule wake is older.
    a.d.event(turn_completed(2, turn)).await.unwrap();
    pause(&app, a, true).await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, waiting);
    assert_eq!(queued(&app, user).await, [stale]);
    // With no message waiting, the capsule wake takes the next slot.
    pause(&app, r, true).await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, stale);
    pause(&app, r, true).await;
    assert!(!row(&app, stale).await.capsule_stale);
}

#[tokio::test]
async fn a_queued_thread_can_be_aborted_or_deleted_and_frees_nothing() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = user(&app, 1).await;
    let mut seen = 0;
    let a = app.thread(&token).await;
    let b = app.thread(&token).await;
    let c = app.thread(&token).await;
    app.message(&token, a, "m-a", "go").await;
    let ra = run(&app, &next_boot(&app, &mut seen).await).await;
    let mut client = ClientConn::open(&app, &token).await;

    // Entering the queue is a patch.
    app.message(&token, b, "m-b", "go").await;
    client
        .until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread })
                if thread.id == b && thread.waiting_for_slot =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
    let (status, _) = app
        .post(&token, &format!("/v1/threads/{b}/abort"), json!({}))
        .await;
    assert_eq!(status, 202);
    app.message(&token, c, "m-c", "go").await;
    eventually("b and c queued", || async { queued(&app, user).await == [b, c] }).await;

    let (status, _) = app.delete(&token, &format!("/v1/threads/{b}")).await;
    assert_eq!(status, 202);
    eventually("b gone", || async {
        app.core.store.thread(b).await.unwrap().is_none()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(started(&app), [a], "deleting a queued thread frees nothing");
    assert_eq!(queued(&app, user).await, [c]);
    assert_eq!(app.state(a).await, "active");

    // Leaving the queue is a patch too.
    pause(&app, ra, true).await;
    client
        .until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread })
                if thread.id == c && !thread.waiting_for_slot && thread.state.as_str() == "waking" =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
}

/// xorshift64*: a small generator with a fixed seed, so a failure can be
/// run again.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % n
    }
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Message(usize),
    Activate(usize),
    Pause(usize),
    Fail(usize),
    Delete(usize),
    Cap(u32),
}

async fn apply(app: &TestApp, token: &str, threads: &[Uuid], op: Op, n: u64) {
    match op {
        Op::Message(i) => {
            // A deleted thread answers 404 or 409; that is fine here.
            let _ = app
                .post(
                    token,
                    &format!("/v1/threads/{}/messages", threads[i]),
                    json!({ "client_msg_id": format!("m-{n}"), "text": "go" }),
                )
                .await;
        }
        Op::Activate(i) => {
            // The daemon of the current generation connects.
            if let Some(t) = app.core.store.thread(threads[i]).await.unwrap()
                && t.state == "waking"
            {
                let _ = app.core.store.activate(t.id, t.generation).await.unwrap();
            }
        }
        Op::Pause(i) => {
            // The daemon has taken every input; no daemon answers the
            // capsule request, so the pause goes ahead stale.
            sqlx::query(
                "UPDATE threads SET delivered_input_seq = last_input_seq WHERE id = $1 AND state = 'active'",
            )
            .bind(threads[i])
            .execute(&app.db.pool)
            .await
            .unwrap();
            app.core.pause(threads[i]).await.unwrap();
        }
        Op::Fail(i) => {
            app.core
                .fail(threads[i], &["waking", "active", "pausing"], "test".to_owned())
                .await
                .unwrap();
        }
        Op::Delete(i) => {
            app.core.delete_thread(threads[i]).await.unwrap();
        }
        Op::Cap(c) => set_cap(app, token, c).await,
    }
}

/// The user's queue that could start now, and the cap.
async fn startable_and_cap(app: &TestApp, user: Uuid) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM threads WHERE user_id = $1 AND waiting_for_slot_at IS NOT NULL
                   AND state IN ('cold', 'warm', 'failed')),
                (SELECT max_active_threads::bigint FROM user_settings WHERE user_id = $1)",
    )
    .bind(user)
    .fetch_one(&app.db.pool)
    .await
    .unwrap()
}

/// The user's `max_active_threads` now.
async fn cap_in_force(app: &TestApp, user: Uuid) -> u32 {
    let settings = app.core.store.settings(user).await.unwrap();
    u32::try_from(settings.expect("a settings row").max_active_threads).unwrap()
}

/// Waits until the threads of `users` have settled: nothing changes, and no
/// thread waits beside a slot it could take (under `max` in all, when the
/// service has a cap). The reaper never ticks here, so a start that was
/// lost is never made up for, and this fails.
///
/// Quiet alone is not settled: a start queued by a freed slot runs in the
/// background, and on a busy machine it can take longer than any pause
/// between two looks.
async fn settled(app: &TestApp, users: &[Uuid], max: Option<i64>, seed: u64) {
    let deadline = Instant::now() + WAIT;
    let mut last = None;
    loop {
        let all = awake_all(app).await;
        let mut now = Vec::new();
        let mut idle_slot = None;
        for &user in users {
            let mine = awake(app, user).await;
            let (startable, cap) = startable_and_cap(app, user).await;
            if startable > 0 && mine < cap && max.is_none_or(|max| all < max) {
                idle_slot = Some(format!(
                    "{startable} queued with {mine} of the user's awake under a cap of {cap}, {all} in all"
                ));
            }
            now.push((mine, queued(app, user).await));
        }
        let now = Some((all, now));
        if idle_slot.is_none() && now == last {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "seed {seed}: never settled: {}",
            idle_slot.as_deref().unwrap_or("still changing")
        );
        last = now;
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// The stub's high-water mark of running machines, started again from what
/// runs now.
fn take_high_water(app: &TestApp) -> i64 {
    app.provider.with(|s| {
        let hw = s.high_water;
        s.reset_high_water();
        hw as i64
    })
}

fn running_now(app: &TestApp) -> i64 {
    app.provider.with(|s| (s.running.len() + s.creating) as i64)
}

/// Random interleavings of wakes, activations, pauses, failures, deletes
/// and cap changes: a start happens only below the cap in force, the
/// machines the provider runs never pass it either, and once everything
/// has settled no thread waits beside a free slot.
#[tokio::test]
async fn random_interleavings_keep_the_cap_and_leave_no_slot_idle() {
    let db = need_db!();
    let app = start(db).await;
    for seed in [0x9e37_79b9_7f4a_7c15_u64, 7, 1234, 0xdead_beef] {
        let mut rng = Rng(seed);
        let (user, token) = user(&app, 2).await;
        let threads: Vec<Uuid> = futures_util::future::join_all((0..8).map(|_| app.thread(&token))).await;
        // Machines of earlier seeds' users, settled.
        let others = running_now(&app);
        take_high_water(&app);
        let mut cap = 2_u32;
        let mut awake_before = awake(&app, user).await;
        for round in 0..20_u64 {
            let mut ops = Vec::new();
            let mut allowed = cap;
            for _ in 0..3 {
                let i = rng.below(threads.len() as u64) as usize;
                let op = match rng.below(12) {
                    0..=3 => Op::Message(i),
                    4..=6 => Op::Activate(i),
                    7 | 8 => Op::Pause(i),
                    9 => Op::Fail(i),
                    10 if rng.below(3) == 0 => Op::Delete(i),
                    _ => {
                        cap = 1 + rng.below(4) as u32;
                        allowed = allowed.max(cap);
                        Op::Cap(cap)
                    }
                };
                ops.push(op);
            }
            let n = round * 10;
            futures_util::future::join_all(
                ops.iter()
                    .enumerate()
                    .map(|(k, op)| apply(&app, &token, &threads, *op, seed ^ (n + k as u64))),
            )
            .await;
            // Starts happen only below the cap in force at the time, so
            // the count passes neither what it was nor a cap of this round.
            let now = awake(&app, user).await;
            let bound = awake_before.max(i64::from(allowed));
            assert!(
                now <= bound,
                "seed {seed} round {round}: {now} awake, bound {bound}, ops {ops:?}"
            );
            let hw = take_high_water(&app) - others;
            assert!(
                hw <= bound,
                "seed {seed} round {round}: {hw} machines ran at once, bound {bound}, ops {ops:?}"
            );
            awake_before = now;
            // Of two changes sent at once, either may have come last.
            cap = cap_in_force(&app, user).await;
        }
        settled(&app, &[user], None, seed).await;
        let now = awake(&app, user).await;
        let bound = awake_before.max(i64::from(cap));
        assert!(now <= bound, "seed {seed}: {now} awake, cap {cap}, bound {bound}");
        let hw = take_high_water(&app) - others;
        assert!(
            hw <= bound,
            "seed {seed}: {hw} machines ran at once, bound {bound}"
        );
    }
}

/// The same under the service-wide cap, with two users acting at once: the
/// threads holding a slot and the machines the provider runs never pass
/// it, and once settled no thread waits beside a slot it could take.
#[tokio::test]
async fn random_interleavings_of_two_users_keep_the_service_wide_cap() {
    const MAX: i64 = 3;
    let db = need_db!();
    let app = TestApp::start_full(db, tunables, |c| c.max_sandboxes = MAX as u32, None).await;
    for seed in [0x51ed_2701_u64, 99, 4242] {
        let mut rng = Rng(seed);
        let users = [user(&app, 3).await, user(&app, 2).await];
        let mut threads = Vec::new();
        for (_, token) in &users {
            threads.push(futures_util::future::join_all((0..5).map(|_| app.thread(token))).await);
        }
        take_high_water(&app);
        for round in 0..20_u64 {
            let mut ops = Vec::new();
            for _ in 0..4 {
                let u = rng.below(2) as usize;
                let i = rng.below(threads[u].len() as u64) as usize;
                let op = match rng.below(11) {
                    0..=4 => Op::Message(i),
                    5..=7 => Op::Activate(i),
                    8 | 9 => Op::Pause(i),
                    _ if rng.below(2) == 0 => Op::Fail(i),
                    _ => Op::Delete(i),
                };
                ops.push((u, op));
            }
            let n = round * 10;
            futures_util::future::join_all(ops.iter().enumerate().map(|(k, (u, op))| {
                let salt = seed ^ (n + k as u64) ^ ((*u as u64) << 40);
                apply(&app, &users[*u].1, &threads[*u], *op, salt)
            }))
            .await;
            let all = awake_all(&app).await;
            assert!(
                all <= MAX,
                "seed {seed} round {round}: {all} hold a slot, ops {ops:?}"
            );
            let hw = take_high_water(&app);
            assert!(
                hw <= MAX,
                "seed {seed} round {round}: {hw} machines ran at once, ops {ops:?}"
            );
        }
        settled(&app, &[users[0].0, users[1].0], Some(MAX), seed).await;
        // Clear the seed's threads: their machines would count against the
        // next seed's cap.
        for ((_, token), ts) in users.iter().zip(&threads) {
            for t in ts {
                let _ = app.delete(token, &format!("/v1/threads/{t}")).await;
            }
        }
        eventually("the seed's threads gone", || async { awake_all(&app).await == 0 }).await;
    }
}

/// Two users wake threads at the same moment under the service-wide cap:
/// no more than the cap ever hold a slot or run, and the rest queue.
#[tokio::test]
async fn simultaneous_wakes_of_two_users_never_pass_the_service_wide_cap() {
    let db = need_db!();
    let app = TestApp::start_full(db, tunables, |c| c.max_sandboxes = 2, None).await;
    let (x, x_token) = user(&app, 5).await;
    let (y, y_token) = user(&app, 5).await;
    let xs: Vec<Uuid> = futures_util::future::join_all((0..4).map(|_| app.thread(&x_token))).await;
    let ys: Vec<Uuid> = futures_util::future::join_all((0..4).map(|_| app.thread(&y_token))).await;
    // Creates stay in flight while every wake goes through the gate.
    let gate = app.provider.create_gate.lock().await;
    let pairs: Vec<(&str, Uuid)> = xs
        .iter()
        .map(|t| (x_token.as_str(), *t))
        .chain(ys.iter().map(|t| (y_token.as_str(), *t)))
        .collect();
    let ids: Vec<String> = (0..pairs.len()).map(|i| format!("m-{i}")).collect();
    let sends = pairs
        .iter()
        .zip(&ids)
        .map(|((token, t), id)| app.message(token, *t, id, "go"));
    futures_util::future::join_all(sends).await;
    eventually("six queued", || async {
        queued(&app, x).await.len() + queued(&app, y).await.len() == 6
    })
    .await;
    assert_eq!(awake_all(&app).await, 2);
    drop(gate);
    eventually("two machines", || async { started(&app).len() == 2 }).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(started(&app).len(), 2);
    assert!(high_water(&app) <= 2, "high-water mark {}", high_water(&app));
}

/// Make the thread's machines old enough for the sweep to look at.
async fn age_machines(app: &TestApp, thread: Uuid) {
    sqlx::query("UPDATE sandboxes SET created_at = now() - interval '2 hours' WHERE thread_id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
}

/// C1: a failed thread whose machine could not be destroyed keeps its
/// slot until the sweep destroys the machine; then the queue starts.
#[tokio::test]
async fn a_machine_that_cannot_be_destroyed_keeps_its_slot_until_the_sweep() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = user(&app, 1).await;
    let mut seen = 0;
    let [a, b] = [app.thread(&token).await, app.thread(&token).await];
    app.message(&token, a, "m-a", "go").await;
    let ra = run(&app, &next_boot(&app, &mut seen).await).await;
    app.message(&token, b, "m-b", "go").await;
    eventually("b queued", || async { queued(&app, user).await == [b] }).await;

    app.provider.with(|s| s.destroy_fails = true);
    app.core.fail(a, &["active"], "test".to_owned()).await.unwrap();
    drop(ra);
    assert_eq!(app.state(a).await, "failed");
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(started(&app).len(), 1, "the machine still runs, so B waits");
    assert_eq!(queued(&app, user).await, [b]);
    assert_eq!(awake(&app, user).await, 1);

    app.provider.with(|s| s.destroy_fails = false);
    age_machines(&app, a).await;
    let report = app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert_eq!(report.machines_destroyed, 1);
    let rb = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(rb.thread, b);
    assert!(high_water(&app) <= 1, "high-water mark {}", high_water(&app));
}

/// C1: while a destroy is slow, the slot stays taken; the next thread
/// starts once the machine is gone.
#[tokio::test]
async fn a_slow_destroy_holds_the_slot_until_the_machine_is_gone() {
    let db = need_db!();
    let app = TestApp::start_full(db, tunables, |c| c.max_sandboxes = 1, None).await;
    let (_, x_token) = user(&app, 5).await;
    let (y, y_token) = user(&app, 5).await;
    let mut seen = 0;
    let a = app.thread(&x_token).await;
    let b = app.thread(&y_token).await;
    app.message(&x_token, a, "m-a", "go").await;
    let ra = run(&app, &next_boot(&app, &mut seen).await).await;

    let gate = app.provider.destroy_gate.lock().await;
    let core = app.core.clone();
    let failing = tokio::spawn(async move { core.fail(a, &["active"], "test".to_owned()).await });
    eventually("a failed, its destroy under way", || async {
        app.state(a).await == "failed" && app.provider.with(|s| s.destroy_calls) > 0
    })
    .await;
    drop(ra);
    // Another user's message, and the tick, while the destroy is slow.
    app.message(&y_token, b, "m-b", "go").await;
    eventually("b queued", || async { queued(&app, y).await == [b] }).await;
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        started(&app).len(),
        1,
        "no second machine beside the one being destroyed"
    );

    drop(gate);
    failing.await.unwrap().unwrap();
    let rb = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(rb.thread, b);
    assert!(high_water(&app) <= 1, "high-water mark {}", high_water(&app));
}

/// Under the service-wide cap, a queued thread that its own user's cap
/// keeps waiting holds nobody else back: here its earlier machine, which
/// could not be destroyed, fills its user's only slot, so it cannot start
/// beside it, and another user's thread takes the free slot.
#[tokio::test]
async fn a_thread_its_own_machine_keeps_waiting_holds_no_other_user_back() {
    let db = need_db!();
    let app = TestApp::start_full(db, tunables, |c| c.max_sandboxes = 3, None).await;
    let (x, x_token) = user(&app, 1).await;
    let (_, y_token) = user(&app, 5).await;
    let mut seen = 0;
    let a = app.thread(&x_token).await;
    let b = app.thread(&y_token).await;
    app.message(&x_token, a, "m-a1", "go").await;
    let ra = run(&app, &next_boot(&app, &mut seen).await).await;
    app.provider.with(|s| s.destroy_fails = true);
    app.core.fail(a, &["active"], "test".to_owned()).await.unwrap();
    drop(ra);
    app.message(&x_token, a, "m-a2", "go").await;
    eventually("a queued", || async { queued(&app, x).await == [a] }).await;

    app.message(&y_token, b, "m-b", "go").await;
    let rb = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(rb.thread, b);
    assert_eq!(queued(&app, x).await, [a], "its machine still runs");
}

/// S4: under the service-wide cap, a freed slot goes to the waiting user
/// holding the fewest slots, though another user's thread waited longer.
#[tokio::test]
async fn the_global_cap_starts_the_user_holding_the_fewest_slots_first() {
    let db = need_db!();
    let app = TestApp::start_full(db, tunables, |c| c.max_sandboxes = 3, None).await;
    let (x, x_token) = user(&app, 5).await;
    let (y, y_token) = user(&app, 5).await;
    let mut seen = 0;
    let xs: Vec<Uuid> = futures_util::future::join_all((0..3).map(|_| app.thread(&x_token))).await;
    let ys: Vec<Uuid> = futures_util::future::join_all((0..2).map(|_| app.thread(&y_token))).await;
    app.message(&x_token, xs[0], "m-x0", "go").await;
    let _rx0 = run(&app, &next_boot(&app, &mut seen).await).await;
    app.message(&x_token, xs[1], "m-x1", "go").await;
    let _rx1 = run(&app, &next_boot(&app, &mut seen).await).await;
    app.message(&y_token, ys[0], "m-y0", "go").await;
    let ry0 = run(&app, &next_boot(&app, &mut seen).await).await;
    // X's thread waits first, then Y's.
    app.message(&x_token, xs[2], "m-x2", "go").await;
    eventually("x2 queued", || async { queued(&app, x).await == [xs[2]] }).await;
    app.message(&y_token, ys[1], "m-y1", "go").await;
    eventually("y1 queued", || async { queued(&app, y).await == [ys[1]] }).await;

    // Y's slot frees: Y holds none, X two; Y's thread goes first.
    pause(&app, ry0, true).await;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, ys[1]);
    assert_eq!(queued(&app, x).await, [xs[2]]);
}

/// S4: under the service-wide cap, while another user waits, a user above
/// their share has an idle thread paused after `fair_share_grace` instead
/// of `idle_to_warm_secs`; a thread with an open turn is never paused.
#[tokio::test]
async fn a_user_above_their_share_gives_back_an_idle_slot_to_a_waiting_user() {
    let db = need_db!();
    let app = TestApp::start_full(
        db,
        |t| {
            tunables(t);
            t.fair_share_grace = Duration::from_millis(200);
            t.capsule_write_timeout = Duration::from_millis(300);
        },
        |c| c.max_sandboxes = 2,
        None,
    )
    .await;
    let (_, x_token) = user(&app, 5).await;
    app.intervals(&x_token, 3600, 3600).await;
    let (y, y_token) = user(&app, 5).await;
    let mut seen = 0;
    let [x1, x2] = [app.thread(&x_token).await, app.thread(&x_token).await];
    let y1 = app.thread(&y_token).await;
    app.message(&x_token, x1, "m-x1", "go").await;
    let _rx1 = run(&app, &next_boot(&app, &mut seen).await).await;
    let seq = app.message(&x_token, x2, "m-x2", "go").await;
    let mut rx2 = run(&app, &next_boot(&app, &mut seen).await).await;
    // X2 is mid-turn.
    rx2.d
        .event(turn_started(1, Uuid::new_v4(), &[seq]))
        .await
        .unwrap();

    // Nobody waits: idle X threads stay up past the grace.
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app.state(x1).await, "active");

    app.message(&y_token, y1, "m-y1", "go").await;
    eventually("y1 queued", || async { queued(&app, y).await == [y1] }).await;
    let notes = notice_texts(&app, y1, "provider_busy").await;
    assert_eq!(notes.len(), 1);
    assert!(!notes[0].contains("provider"), "the service's own cap: {notes:?}");
    // X holds 2 of 2, share 1: its idle thread goes; the busy one stays.
    app.core.tick().await.unwrap();
    wait_in(&app, x1, &["warm"]).await;
    let ry = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(ry.thread, y1);
    assert_eq!(app.state(x2).await, "active");
    // X now holds its share: nothing more is paused.
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app.state(x2).await, "active");
}

/// C6: a thread queued with no request in flight (here the provider had no
/// machine) pokes the reaper timer, which had stopped for lack of work, so
/// the retry happens without any request.
#[tokio::test]
async fn a_queued_thread_restarts_a_stopped_timer() {
    let db = need_db!();
    let app = TestApp::start_full(
        db,
        |t| {
            tunables(t);
            t.capacity_backoff = Duration::from_millis(100);
            t.capacity_backoff_max = Duration::from_millis(100);
        },
        |c| c.tick_interval = Duration::from_millis(100),
        None,
    )
    .await;
    let (user, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    // Let the timer find nothing due and stop.
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.provider.with(|s| s.capacity = true);
    let appended = app
        .core
        .store
        .append_message(user, thread, "m-1", "go", &Default::default())
        .await
        .unwrap();
    assert!(matches!(
        appended,
        nanode_control::store::MessageOutcome::Appended { .. }
    ));
    app.core
        .wake(thread, nanode_proto::common::ThreadStateReason::UserMessage)
        .await
        .unwrap();
    assert_eq!(queued(&app, user).await, [thread]);
    app.provider.with(|s| s.capacity = false);
    // No request from here on: only the timer can start it.
    app.provider.boot(1).await;
}

// ---- A sandbox cannot hold its machine by itself (S3) -----------------------

async fn last_used_at(app: &TestApp, thread: Uuid) -> chrono::DateTime<chrono::Utc> {
    row(app, thread).await.last_used_at
}

#[tokio::test]
async fn a_turn_naming_no_owed_input_is_refused() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    let seq = app.message(&token, thread, "m-1", "go").await;
    let mut seen = 0;
    let mut r = run(&app, &next_boot(&app, &mut seen).await).await;
    let turn = Uuid::new_v4();
    r.d.event(turn_started(1, turn, &[seq])).await.unwrap();
    r.d.event(turn_completed(2, turn)).await.unwrap();
    // The input has had its turn: a second one for it is refused.
    r.d.send(&turn_started(3, Uuid::new_v4(), &[seq])).await;
    assert_eq!(r.d.closed().await, 4400);
    assert_eq!(row(&app, thread).await.open_turn_id, None);
}

#[tokio::test]
async fn an_empty_turn_is_taken_only_while_an_input_is_owed_and_leaves_the_idle_clock() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    app.message(&token, thread, "m-1", "go").await;
    let mut seen = 0;
    let mut r = run(&app, &next_boot(&app, &mut seen).await).await;
    // An input the daemon has not reported taking.
    let seq = app.message(&token, thread, "m-2", "more").await;
    let before = last_used_at(&app, thread).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    // The daemon's harness started a run whose prompt it had not matched
    // yet: taken, but its end does not move the idle clock.
    let empty = Uuid::new_v4();
    r.d.event(turn_started(1, empty, &[])).await.unwrap();
    r.d.event(turn_completed(2, empty)).await.unwrap();
    assert_eq!(last_used_at(&app, thread).await, before);
    // A turn for the input does.
    let turn = Uuid::new_v4();
    r.d.event(turn_started(3, turn, &[seq])).await.unwrap();
    r.d.event(turn_completed(4, turn)).await.unwrap();
    assert!(last_used_at(&app, thread).await > before);
    // Nothing owed now: an empty turn is refused.
    r.d.send(&turn_started(5, Uuid::new_v4(), &[])).await;
    assert_eq!(r.d.closed().await, 4400);
}

#[tokio::test]
async fn the_daemons_input_mark_never_moves_backwards() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = user(&app, 5).await;
    let thread = app.thread(&token).await;
    let seq = app.message(&token, thread, "m-1", "go").await;
    let mut seen = 0;
    let mut r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(row(&app, thread).await.delivered_input_seq, seq);
    r.d.send(&DaemonToControl::Status(status(None, 0))).await;
    r.d.send(&DaemonToControl::Status(status(None, seq + 100))).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = row(&app, thread).await;
    assert_eq!(
        t.delivered_input_seq, seq,
        "neither backwards nor past the newest input"
    );
}

/// Wait for `give_up` to have run on a thread whose daemon has left an
/// input untaken, answering the pause's capsule request with `commit`.
async fn leave_an_input_untaken(app: &TestApp, commit: bool) -> (Uuid, String, Running) {
    let (_, token) = user(app, 5).await;
    let thread = app.thread(&token).await;
    let first = app.message(&token, thread, "m-1", "go").await;
    let mut seen = 0;
    let r = run(app, &next_boot(app, &mut seen).await).await;
    let untaken = app.message(&token, thread, "m-2", "more").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.core.tick().await.unwrap();
    let Running {
        thread,
        mut d,
        restored,
    } = r;
    d.write_capsule(thread, commit, first).await;
    app.wait_state(thread, "failed").await;
    let cancelled: Vec<(serde_json::Value, String)> = sqlx::query_as(
        "SELECT data->'input_seqs', data->>'reason' FROM events
         WHERE thread_id = $1 AND type = 'input.cancelled'",
    )
    .bind(thread)
    .fetch_all(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(cancelled, [(json!([untaken]), "no_events".to_owned())]);
    assert_eq!(notices(app, thread, "unavailable").await, 1);
    let t = row(app, thread).await;
    assert_eq!(t.delivered_input_seq, t.last_input_seq, "the inputs wake nothing");
    (thread, token, Running { thread, d, restored })
}

fn unanswered(t: &mut Tunables) {
    tunables(t);
    t.unanswered_input_limit = Duration::from_millis(300);
}

/// S3 and C3: a daemon that never takes an input loses its machine after
/// `unanswered_input_limit`. With the capsule not current, the paused
/// machine is kept, and the next message resumes it.
#[tokio::test]
async fn inputs_left_untaken_stop_the_thread_keeping_unsaved_work() {
    let db = need_db!();
    let app = TestApp::start_with(db, unanswered).await;
    let (thread, token, r) = leave_an_input_untaken(&app, false).await;
    drop(r);
    let t = row(&app, thread).await;
    assert!(t.capsule_stale);
    assert!(
        app.provider.with(|s| s.destroyed.is_empty()),
        "the machine is kept"
    );
    assert_eq!(app.provider.with(|s| s.paused.len()), 1);
    assert!(app.provider.with(|s| s.running.is_empty()), "nor does it run");

    app.message(&token, thread, "m-3", "again").await;
    let mut seen = 1;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, thread);
    assert_eq!(app.provider.with(|s| s.resumed.len()), 1);
}

/// The same with a current capsule: the machine is destroyed.
#[tokio::test]
async fn inputs_left_untaken_stop_the_thread_and_free_its_machine() {
    let db = need_db!();
    let app = TestApp::start_with(db, unanswered).await;
    let (thread, _, r) = leave_an_input_untaken(&app, true).await;
    drop(r);
    eventually("the machine destroyed", || async {
        app.provider.with(|s| s.live.is_empty())
    })
    .await;
    assert!(!row(&app, thread).await.capsule_stale);
}

/// The provider is full while one of the user's threads is paused on a
/// machine with its work saved: that thread is archived early (its
/// capsule verified, its machine destroyed, `cold` for `make_room`), and
/// the waiting thread starts at once rather than after its backoff. Only
/// against the stub provider, whose "full" is scripted per key.
#[tokio::test]
async fn a_full_provider_takes_the_machine_of_a_paused_thread() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        // Long enough that a start within WAIT proves the backoff was cut.
        t.capacity_backoff = Duration::from_secs(60);
        t.capacity_backoff_max = Duration::from_secs(60);
    })
    .await;
    let (_, token) = user(&app, 5).await;
    let paused = app.thread(&token).await;
    app.message(&token, paused, "m-1", "go").await;
    let mut seen = 0;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause(&app, r, true).await;

    let waiting = app.thread(&token).await;
    app.provider.with(|s| s.max_live = Some(1));
    app.message(&token, waiting, "m-2", "go").await;
    app.wait_state(paused, "cold").await;
    assert_eq!(
        app.states(paused).await,
        ["waking", "active", "pausing", "warm", "archiving", "cold"]
    );
    let reason: String = sqlx::query_scalar(
        "SELECT data->>'reason' FROM events WHERE thread_id = $1 AND type = 'thread.state' ORDER BY seq DESC LIMIT 1",
    )
    .bind(paused)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(reason, "make_room");
    // The machine it gave up is the room the waiting thread starts in.
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, waiting);
    assert_eq!(app.state(waiting).await, "active");
}

/// A thread that has never saved its work keeps its paused machine, and
/// the full provider is waited out as before.
#[tokio::test]
async fn a_paused_thread_without_saved_work_keeps_its_machine_for_a_full_provider() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = user(&app, 5).await;
    let paused = app.thread(&token).await;
    app.message(&token, paused, "m-1", "go").await;
    let mut seen = 0;
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    pause(&app, r, false).await;

    let waiting = app.thread(&token).await;
    app.provider.with(|s| s.capacity_keys.push(waiting.to_string()));
    app.message(&token, waiting, "m-2", "go").await;
    eventually("queued after the provider's answer", || async {
        row(&app, waiting).await.waiting_for_slot_at.is_some()
    })
    .await;
    tick_for(&app, Duration::from_millis(300)).await;
    assert_eq!(app.state(paused).await, "warm");
    assert_eq!(app.provider.with(|s| s.live.len()), 1);
}
