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
    let (user, token) = app.user();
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

/// The user's threads that hold a slot.
async fn awake(app: &TestApp, user: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM threads WHERE user_id = $1 AND state IN ('waking', 'active', 'pausing')",
    )
    .bind(user)
    .fetch_one(&app.db.pool)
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
    tokio::time::sleep(Duration::from_millis(400)).await;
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
    app.message(&token, b, "m-b", "go").await;
    eventually("b queued", || async { queued(&app, user).await == [b] }).await;

    // The process that moved A out of its slot died before it started the
    // queue: the move is made here, with nobody told.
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
        t.resume_retry_backoff = Duration::from_millis(400);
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
    let (_, body) = app.get(&token, &format!("/v1/threads/{thread}")).await;
    assert_eq!(body["waiting_for_slot"], true);

    // The first retry is the next chance; the same answer waits for the
    // backoff and posts no second notice.
    app.core.tick().await.unwrap();
    eventually("a second try", || async { app.provider.total_creates() == 2 }).await;
    wait_in(&app, thread, &["cold"]).await;
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app.provider.total_creates(), 2, "not before the backoff");
    assert_eq!(notices(&app, thread, "provider_busy").await, 1);

    app.provider.with(|s| s.capacity = false);
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.core.tick().await.unwrap();
    let mut seen = 0;
    let _r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(app.state(thread).await, "active");
    assert_eq!(notices(&app, thread, "provider_busy").await, 1);
    let (_, body) = app.get(&token, &format!("/v1/threads/{thread}")).await;
    assert_eq!(body["waiting_for_slot"], false);
}

#[tokio::test]
async fn capacity_forever_fails_the_thread_after_the_allowed_attempts_and_spares_the_rest() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tunables(t);
        t.resume_retry_backoff = Duration::from_millis(100);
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
    for (t, id) in [(busy, "m-b"), (u, "m-u"), (v, "m-v")] {
        app.message(&token, t, id, "go").await;
    }
    let mut seen = 0;
    let mut others = Vec::new();
    for _ in 0..2 {
        others.push(run(&app, &next_boot(&app, &mut seen).await).await);
    }
    let creates_of_busy = || {
        let prefix = format!("nanode-{busy}-");
        app.provider.with(|s| {
            s.create_calls
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix))
                .map(|(_, n)| *n)
                .sum::<u32>()
        })
    };
    // A wake queued behind the busy thread may retry it at once; otherwise
    // the tick does, once its backoff has passed.
    let failed = tokio::time::timeout(WAIT, async {
        while app.state(busy).await != "failed" {
            tokio::time::sleep(Duration::from_millis(250)).await;
            app.core.tick().await.unwrap();
        }
    })
    .await;
    assert!(failed.is_ok(), "the busy thread never failed");
    assert_eq!(creates_of_busy(), 3, "one create per allowed attempt");
    assert_eq!(notices(&app, busy, "provider_busy").await, 1);
    for r in &others {
        assert_eq!(app.state(r.thread).await, "active", "the others carry on");
    }
    assert!(others.iter().any(|r| r.thread == u) && others.iter().any(|r| r.thread == v));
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
    app.core.tick().await.unwrap();
    let r = run(&app, &next_boot(&app, &mut seen).await).await;
    assert_eq!(r.thread, thread);
    assert_eq!(app.provider.with(|s| s.resumed.len()), 1);
    assert_eq!(row(&app, thread).await.generation, generation);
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

/// Random interleavings of wakes, activations, pauses, failures, deletes
/// and cap changes: a start happens only below the cap in force, and once
/// everything has settled no thread waits beside a free slot.
#[tokio::test]
async fn random_interleavings_keep_the_cap_and_leave_no_slot_idle() {
    let db = need_db!();
    let app = start(db).await;
    for seed in [0x9e37_79b9_7f4a_7c15_u64, 7, 1234, 0xdead_beef] {
        let mut rng = Rng(seed);
        let (user, token) = user(&app, 2).await;
        let threads: Vec<Uuid> = futures_util::future::join_all((0..8).map(|_| app.thread(&token))).await;
        let mut cap = 2_u32;
        let mut awake_before = awake(&app, user).await;
        // The highest cap of each of the last rounds: a wake sent in one
        // round may start in the next, under the cap it read.
        let mut recent = VecDeque::from([cap; 3]);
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
            // the count passes neither what it was nor a recent cap.
            recent.pop_front();
            recent.push_back(allowed);
            let now = awake(&app, user).await;
            let bound = awake_before.max(i64::from(recent.iter().copied().max().unwrap_or(cap)));
            assert!(
                now <= bound,
                "seed {seed} round {round}: {now} awake, bound {bound}, ops {ops:?}"
            );
            awake_before = now;
        }
        // Settled: no change for a while.
        let settle = Instant::now();
        let mut last = (awake(&app, user).await, queued(&app, user).await);
        loop {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let snapshot = (awake(&app, user).await, queued(&app, user).await);
            if snapshot == last {
                break;
            }
            assert!(settle.elapsed() < WAIT, "seed {seed}: never settled");
            last = snapshot;
        }
        let (startable, cap) = startable_and_cap(&app, user).await;
        let now = awake(&app, user).await;
        assert!(
            startable == 0 || now >= cap,
            "seed {seed}: {startable} queued with {now} awake under a cap of {cap}"
        );
        // A start still in flight at the last round's end may have read a
        // cap that round replaced.
        let bound = awake_before.max(i64::from(recent.iter().copied().max().unwrap_or(2)));
        assert!(now <= bound, "seed {seed}: {now} awake, cap {cap}, bound {bound}");
    }
}
