//! The wake path and the tick against real Postgres and a scripted provider.

mod common;

use std::time::Duration;

use common::{DaemonConn, TestApp, hello, status, turn_started};
use nanode_proto::common::ThreadStateReason;
use nanode_proto::daemon::{ControlToDaemon, DaemonToControl, close};
use serde_json::json;
use uuid::Uuid;

/// The `thread.state` events of a thread, as `state` strings.
async fn states(app: &TestApp, thread: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT data->>'state' FROM events WHERE thread_id = $1 AND type = 'thread.state' ORDER BY seq",
    )
    .bind(thread)
    .fetch_all(&app.db.pool)
    .await
    .unwrap()
}

/// A thread created with a message is answered as starting, not as the
/// `cold` it leaves at once: a client would say "shut down" in between.
#[tokio::test]
async fn a_thread_created_with_a_message_is_answered_waking() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let id = Uuid::new_v4();
    let (code, body) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": id, "message": { "client_msg_id": "c1", "text": "hello" } }),
        )
        .await;
    assert_eq!(code, 201, "{body}");
    assert_eq!(body["state"], "waking", "{body}");
    assert_eq!(states(&app, id).await[0], "waking");
}

#[tokio::test]
async fn a_message_wakes_a_cold_thread_and_the_daemon_makes_it_active() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    assert_eq!(app.state(thread).await, "cold");
    let (_d, w) = app.running_daemon(&token, thread).await;
    assert_eq!(w.thread_id, thread);
    assert_eq!(states(&app, thread).await, vec!["waking", "active"]);
    let sandbox: (String, String, i64) =
        sqlx::query_as("SELECT key, provider_ref, generation FROM sandboxes WHERE thread_id = $1")
            .bind(thread)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(sandbox.0, format!("nanode-{thread}-{}", sandbox.2));
    assert!(sandbox.1.starts_with("m-"));
    assert_eq!(
        w.config.git_proxy_url,
        format!("http://{}/v1/git/github/", app.addr)
    );
}

#[tokio::test]
async fn simultaneous_wakes_make_one_sandbox() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let wakes: Vec<_> = (0..8)
        .map(|_| {
            let core = app.core.clone();
            tokio::spawn(async move { core.wake(thread, ThreadStateReason::UserMessage).await })
        })
        .collect();
    app.message(&token, thread, "m-1", "hi").await;
    for w in wakes {
        w.await.unwrap().unwrap();
    }
    app.provider.boot(1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let keys = app.provider.with(|s| s.create_calls.len());
    assert_eq!(keys, 1, "one sandbox key");
    assert_eq!(app.provider.total_creates(), 1);
    assert_eq!(app.provider.with(|s| s.boots.len()), 1);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM sandboxes WHERE thread_id = $1")
        .bind(thread)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
}

#[tokio::test]
async fn a_transient_provider_failure_is_retried() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    app.provider.with(|s| s.transient = 2);
    app.message(&token, thread, "m-1", "hi").await;
    let boot = app.provider.boot(1).await;
    // Same key each time: create is idempotent on it.
    let calls: Vec<u32> = app.provider.with(|s| s.create_calls.values().copied().collect());
    assert_eq!(calls, vec![3]);
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    d.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    app.wait_state(thread, "active").await;
}

#[tokio::test]
async fn a_wake_that_never_gets_a_daemon_ends_failed_with_sandboxes_destroyed() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.waking_deadline = Duration::from_millis(300);
        t.max_wake_attempts = 2;
    })
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    app.message(&token, thread, "m-1", "hi").await;
    app.provider.boot(1).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.core.tick().await.unwrap();
    // A second generation, and the first machine destroyed before it.
    app.provider.boot(2).await;
    assert_eq!(app.provider.with(|s| s.destroyed.len()), 1);
    assert_eq!(app.state(thread).await, "waking");
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.core.tick().await.unwrap();
    app.wait_state(thread, "failed").await;
    assert!(
        app.provider.with(|s| s.live.is_empty()),
        "every machine destroyed"
    );
    let live: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sandboxes WHERE thread_id = $1 AND destroyed_at IS NULL")
            .bind(thread)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(live, 0);
    assert_eq!(states(&app, thread).await, vec!["waking", "failed"]);
    // The boot token of a failed thread no longer opens a socket; its
    // generation is gone, so the daemon is told to stop.
    let boot = app.provider.boot(2).await;
    assert_eq!(
        DaemonConn::connect(&app, Some(&boot.boot_token)).await.err(),
        Some(close::STALE_GENERATION)
    );
    // The tick does not retry the inputs that were waiting when it failed...
    app.core.tick().await.unwrap();
    assert_eq!(app.state(thread).await, "failed");
    // ...a new message does, by way of cold.
    app.message(&token, thread, "m-2", "again").await;
    app.provider.boot(3).await;
    assert_eq!(
        states(&app, thread).await,
        vec!["waking", "failed", "cold", "waking"]
    );
}

#[tokio::test]
async fn a_fatal_provider_error_fails_the_thread() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    app.provider.with(|s| s.fatal = true);
    app.message(&token, thread, "m-1", "hi").await;
    app.wait_state(thread, "failed").await;
    // One create per attempt, each with its own generation's key.
    assert_eq!(app.provider.with(|s| s.create_calls.len()), 3);
}

#[tokio::test]
async fn no_capacity_leaves_the_thread_waiting_and_the_tick_wakes_it() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    app.provider.with(|s| s.capacity = true);
    app.message(&token, thread, "m-1", "hi").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.wait_state(thread, "cold").await;
    assert_eq!(states(&app, thread).await, vec!["waking", "cold"]);
    app.provider.with(|s| s.capacity = false);
    app.core.tick().await.unwrap();
    app.provider.boot(1).await;
    assert_eq!(app.state(thread).await, "waking");
}

#[tokio::test]
async fn the_user_cap_makes_threads_wait_for_a_slot() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let r = app
        .http
        .patch(app.url("/v1/me/settings"))
        .bearer_auth(&token)
        .json(&json!({ "max_active_threads": 1 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let a = app.thread(&token).await;
    let b = app.thread(&token).await;
    app.message(&token, a, "m-a", "hi").await;
    app.provider.boot(1).await;
    app.message(&token, b, "m-b", "hi").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(app.state(b).await, "cold");
    let (_, t) = app.get(&token, &format!("/v1/threads/{b}")).await;
    assert_eq!(t["waiting_for_slot"], true);
    // A frees its slot (here: it fails); the tick wakes B.
    app.core
        .fail(a, &["waking", "active"], "test".to_owned())
        .await
        .unwrap();
    app.core.tick().await.unwrap();
    app.provider.boot(2).await;
    assert_eq!(app.state(b).await, "waking");
    let (_, t) = app.get(&token, &format!("/v1/threads/{b}")).await;
    assert_eq!(t["waiting_for_slot"], false);
}

#[tokio::test]
async fn a_machine_created_for_a_superseded_wake_is_destroyed() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.waking_deadline = Duration::from_millis(300)).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let gate = app.provider.create_gate.lock().await;
    app.message(&token, thread, "m-1", "hi").await;
    let provider = app.provider.clone();
    let wait_creates = |n: u32| {
        let provider = provider.clone();
        async move {
            tokio::time::timeout(common::WAIT, async {
                while provider.total_creates() < n {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("create called");
        }
    };
    wait_creates(1).await;
    // Attempt one's create is slow; the deadline passes and attempt two
    // starts, while the first machine is still being made.
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.core.tick().await.unwrap();
    wait_creates(2).await;
    let first_live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sandboxes WHERE thread_id = $1 AND generation = 1 AND destroyed_at IS NULL",
    )
    .bind(thread)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(first_live, 1, "a row whose create may still succeed stays live");

    // Both creates return. The superseded one destroys its own machine.
    drop(gate);
    app.provider.boot(1).await;
    // The row is marked after the provider's destroy returns (with the
    // machine's last usage row), so wait for both.
    tokio::time::timeout(common::WAIT, async {
        loop {
            let row_live: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM sandboxes WHERE thread_id = $1 AND generation = 1 AND destroyed_at IS NULL",
            )
            .bind(thread)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
            if app.provider.with(|s| s.live.len()) <= 1 && row_live == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the superseded machine destroyed");
    let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;
    let live_keys: Vec<String> = app.provider.with(|s| {
        s.live
            .values()
            .filter_map(|l| l.get(nanode_sandbox::LABEL_KEY).cloned())
            .collect()
    });
    assert_eq!(live_keys, [nanode_sandbox::sandbox_key(thread, generation)]);
    let rows: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT generation, destroyed_at IS NOT NULL FROM sandboxes WHERE thread_id = $1 ORDER BY generation",
    )
    .bind(thread)
    .fetch_all(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(rows, [(1, true), (generation, false)]);
}

#[tokio::test]
async fn a_slow_wake_does_not_hold_up_the_rest_of_the_tick() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.daemon_lost_after = Duration::from_millis(300)).await;
    let (_, token) = app.user().await;
    // Thread b's daemon goes away.
    let b = app.thread(&token).await;
    let (d, _) = app.running_daemon(&token, b).await;
    drop(d);
    // Thread a has an input waiting and a provider that does not answer.
    let a = app.thread(&token).await;
    let gate = app.provider.create_gate.lock().await;
    app.message(&token, a, "m-1", "hi").await;
    app.wait_state(a, "waking").await;
    sqlx::query("UPDATE threads SET state = 'cold' WHERE id = $1")
        .bind(a)
        .execute(&app.db.pool)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;

    tokio::time::timeout(Duration::from_secs(3), app.core.tick())
        .await
        .expect("the tick waits for no wake")
        .unwrap();
    // B's daemon is lost: re-driven into a new generation (phase 3).
    app.wait_state(b, "waking").await;
    drop(gate);
}

#[tokio::test]
async fn after_a_restart_daemons_get_the_full_interval_to_reconnect() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, w) = app.running_daemon(&token, thread).await;
    let input = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .last_input_seq;
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[input])).await.unwrap();
    let boot_id = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .daemon_boot_id
        .unwrap();
    drop(d);

    // The control plane is down for an hour: everything it last recorded
    // is old.
    sqlx::query("UPDATE sandboxes SET last_seen_at = now() - interval '1 hour' WHERE thread_id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE threads SET state_since = now() - interval '2 hours',
           turn_started_at = now() - interval '30 minutes',
           last_daemon_output_at = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(thread)
    .execute(&app.db.pool)
    .await
    .unwrap();
    let app = app.restart().await;

    // The first tick of the new process neither loses the daemon nor
    // aborts the silent turn.
    app.core.tick().await.unwrap();
    let t = app.core.store.thread(thread).await.unwrap().unwrap();
    assert_eq!(t.state, "active");
    assert_eq!(t.open_turn_id, Some(turn));
    assert!(t.pending_abort.is_none());

    // The daemon reconnects with its session token and carries on.
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .expect("session token accepted after the restart");
    let welcome = d.hello(hello(boot_id, input, 2, Some(turn))).await;
    assert_eq!(welcome.closed_turn_id, None);
    assert!(welcome.abort.is_none());
    d.send(&DaemonToControl::Status(status(Some(turn), input))).await;
    app.core.tick().await.unwrap();
    assert_eq!(app.state(thread).await, "active");
}

#[tokio::test]
async fn a_daemon_gone_for_too_long_closes_the_turn_and_restores_the_thread() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.daemon_lost_after = Duration::from_millis(300)).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let input = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .last_input_seq;
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[input])).await.unwrap();
    d.send_raw(
        &json!({ "t": "req", "id": 1, "key": "ap-1", "method": "approval.request",
            "params": { "kind": "other", "summary": "May I?", "details": {} } })
        .to_string(),
    )
    .await;
    d.until(|m| match m {
        ControlToDaemon::Res(r) if r.id == 1 => Some(()),
        _ => None,
    })
    .await;
    // While connected the daemon is never lost.
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.core.tick().await.unwrap();
    assert_eq!(app.state(thread).await, "active");
    let before = app.core.store.thread(thread).await.unwrap().unwrap().generation;
    drop(d);
    // Unseen for longer than `daemon_lost_after`, and no longer connected:
    // the server sees the close a moment after the test makes it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    app.wait_daemon_gone(thread).await;
    app.core.tick().await.unwrap();
    // Re-driven, not failed (phase 3): a new generation, the old machine
    // destroyed before the new one is made.
    app.wait_state(thread, "waking").await;
    app.provider.boot(2).await;
    let after = app.core.store.thread(thread).await.unwrap().unwrap();
    assert!(after.generation > before);
    assert_eq!(app.provider.with(|s| s.live.len()), 1);
    assert_eq!(app.provider.with(|s| s.destroyed.len()), 1);
    let data: serde_json::Value = sqlx::query_scalar(
        "SELECT data FROM events WHERE thread_id = $1 AND type = 'turn.completed' AND turn_id = $2",
    )
    .bind(thread)
    .bind(turn)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(data["error"]["code"], "daemon_lost");
    // Its open approval was resolved cancelled, by turn_closed.
    let approval: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT decision, resolved_by FROM approvals WHERE thread_id = $1")
            .bind(thread)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(
        approval,
        (Some("cancelled".to_owned()), Some("turn_closed".to_owned()))
    );
}

#[tokio::test]
async fn turn_limits_abort_then_declare_the_daemon_lost() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.turn_idle_limit = Duration::from_millis(200);
        t.abort_grace = Duration::from_millis(300);
    })
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let input = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .last_input_seq;
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[input])).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.core.tick().await.unwrap();
    let abort = d
        .until(|m| match m {
            ControlToDaemon::Abort(a) => Some(a.clone()),
            _ => None,
        })
        .await;
    assert_eq!(abort.reason.as_str(), "no_events");
    // The daemon never closes the turn.
    tokio::time::sleep(Duration::from_millis(400)).await;
    app.core.tick().await.unwrap();
    assert_eq!(d.closed().await, close::STALE_GENERATION);
    // Re-driven into a new generation (phase 3; phase 1 failed it).
    app.wait_state(thread, "waking").await;
}
