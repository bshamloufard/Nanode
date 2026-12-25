//! The daemon gateway against real Postgres: tokens, hello and welcome,
//! the n rule, the write allowlist, inputs, requests.

mod common;

use chrono::Utc;
use common::{DaemonConn, Read, TestApp, ev, hello, item, status, turn_completed, turn_started};
use nanode_control::backend::StoreBackend;
use nanode_control::seams::{ModelCall, ModelUsage, ProxyBackend};
use nanode_control::store::{DaemonAppend, NewEvent, Origin, Store};
use nanode_control::tokens::TokenKind;
use nanode_proto::daemon::{ControlToDaemon, DaemonEvent, DaemonToControl, close};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn too_many_events_close_with_4429() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.event_rate = 3;
        t.rate_window = std::time::Duration::from_secs(1);
    })
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    // n = 0 is a resend of nothing: acknowledged, and counted.
    for _ in 0..3 {
        d.send(&ev(0, "turn.started", None, json!({}))).await;
    }
    d.until(|m| matches!(m, ControlToDaemon::EventAck(_)).then_some(()))
        .await;
    // The fourth within the window is one too many.
    d.send(&ev(0, "turn.started", None, json!({}))).await;
    assert_eq!(d.closed().await, close::RATE_LIMITED);
}

#[tokio::test]
async fn a_flood_of_delta_bytes_closes_with_4429() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.delta_byte_rate = 64 * 1024;
        t.rate_window = std::time::Duration::from_secs(1);
    })
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let chunk = "x".repeat(16 * 1024);
    for i in 0..8u64 {
        d.send(&DaemonToControl::Delta(nanode_proto::daemon::DaemonDelta {
            item_id: "it-1".to_owned(),
            kind: nanode_proto::common::DeltaKind::Text,
            offset: i * chunk.len() as u64,
            text: chunk.clone(),
        }))
        .await;
    }
    assert_eq!(d.closed().await, close::RATE_LIMITED);
}

#[tokio::test]
async fn boot_token_is_single_use() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (d, _) = app.running_daemon(&token, thread).await;
    drop(d);
    let boot = app.provider.boot(1).await;
    let again = DaemonConn::connect(&app, Some(&boot.boot_token)).await;
    assert_eq!(again.err(), Some(close::UNAUTHORIZED));
    // No token, or a token of another kind, is refused the same way.
    assert_eq!(
        DaemonConn::connect(&app, None).await.err(),
        Some(close::UNAUTHORIZED)
    );
    let t = app.core.store.thread(thread).await.unwrap().unwrap();
    let (proxy, _) = app
        .core
        .signer
        .mint(TokenKind::Proxy, thread, t.user_id, t.generation, Utc::now());
    assert_eq!(
        DaemonConn::connect(&app, Some(&proxy)).await.err(),
        Some(close::UNAUTHORIZED)
    );
}

#[tokio::test]
async fn tokens_are_refused_while_the_thread_is_not_running() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await; // cold, never woken
    for kind in [TokenKind::Session, TokenKind::Boot] {
        let (t, _) = app.core.signer.mint(kind, thread, user, 0, Utc::now());
        assert_eq!(
            DaemonConn::connect(&app, Some(&t)).await.err(),
            Some(close::NOT_RUNNING)
        );
    }
}

#[tokio::test]
async fn a_token_of_an_older_generation_is_refused() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (_d, _) = app.running_daemon(&token, thread).await;
    let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;
    let (old, _) = app
        .core
        .signer
        .mint(TokenKind::Session, thread, user, generation - 1, Utc::now());
    assert_eq!(
        DaemonConn::connect(&app, Some(&old)).await.err(),
        Some(close::STALE_GENERATION)
    );
}

#[tokio::test]
async fn session_token_rotates_and_a_revoked_one_bumps_the_generation() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let boot_id = Uuid::new_v4();
    let boots = app.provider.with(|s| s.boots.len());
    app.message(&token, thread, "m-1", "hi").await;
    let boot = app.provider.boot(boots + 1).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    let w1 = d.hello(hello(boot_id, 0, 1, None)).await;
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    app.wait_state(thread, "active").await;
    drop(d);
    let s1 = w1.session_token.expose().to_owned();

    // Reconnect with s1; welcome carries s2, not yet confirmed.
    let mut d = DaemonConn::connect(&app, Some(&s1)).await.expect("s1 accepted");
    let w2 = d.hello(hello(boot_id, 0, 1, None)).await;
    assert_ne!(w2.session_token.expose(), s1);
    drop(d);
    // The daemon died before saving s2: s1 still opens the socket.
    let mut d = DaemonConn::connect(&app, Some(&s1))
        .await
        .expect("unconfirmed rotation keeps s1");
    let w3 = d.hello(hello(boot_id, 0, 1, None)).await;
    // This time the status confirms s3, which revokes s1.
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    // The socket stays up; the confirmation commits once the status is
    // read, on a busy computer later than any fixed wait.
    let confirmed = tokio::time::timeout(common::WAIT, async {
        loop {
            let pending: Option<Uuid> = sqlx::query_scalar(
                "SELECT pending_session_jti FROM sandboxes WHERE thread_id = $1 AND generation = $2",
            )
            .bind(thread)
            .bind(app.core.store.thread(thread).await.unwrap().unwrap().generation)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
            if pending.is_none() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(confirmed.is_ok(), "the status never confirmed s3");
    let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;

    // s1 again: two machines hold the thread's credentials.
    assert_eq!(
        DaemonConn::connect(&app, Some(&s1)).await.err(),
        Some(close::STALE_GENERATION)
    );
    // Every connection of the thread is closed with 4410.
    assert_eq!(d.closed().await, close::STALE_GENERATION);
    let after = app.core.store.thread(thread).await.unwrap().unwrap();
    assert!(after.generation > generation, "generation bumped");
    // s3 belongs to the old generation now.
    let refused = DaemonConn::connect(&app, Some(w3.session_token.expose()))
        .await
        .err();
    assert!(
        matches!(refused, Some(close::STALE_GENERATION | close::NOT_RUNNING)),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_saved_token_stays_valid_when_its_successor_is_lost() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (d, w1) = app.running_daemon(&token, thread).await;
    drop(d);
    let boot_id = Uuid::new_v4();
    let s1 = w1.session_token.expose().to_owned();

    // s1 gets s2; the daemon saves s2 and dies before its status.
    let mut d = DaemonConn::connect(&app, Some(&s1)).await.unwrap();
    let s2 = d
        .hello(hello(boot_id, 0, 1, None))
        .await
        .session_token
        .expose()
        .to_owned();
    drop(d);
    // It connects with s2, gets s3, and dies before saving s3.
    let mut d = DaemonConn::connect(&app, Some(&s2)).await.expect("s2 accepted");
    d.hello(hello(boot_id, 0, 1, None)).await;
    drop(d);
    // s2 is what it holds; it must still open the socket.
    let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;
    let mut d = DaemonConn::connect(&app, Some(&s2))
        .await
        .expect("s2 still valid");
    d.hello(hello(boot_id, 0, 1, None)).await;
    let after = app.core.store.thread(thread).await.unwrap().unwrap();
    assert_eq!(after.generation, generation);
    assert_eq!(after.state, "active");
}

#[tokio::test]
async fn a_newer_connection_replaces_the_older() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d1, w) = app.running_daemon(&token, thread).await;
    let mut d2 = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    d2.hello(hello(Uuid::new_v4(), 1, 1, None)).await;
    assert_eq!(d1.closed().await, close::REPLACED);
}

#[tokio::test]
async fn inputs_above_the_mark_are_delivered_once_per_connection() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let boot_id = Uuid::new_v4();
    let s1 = app.message(&token, thread, "m-1", "first").await;
    let boot = app.provider.boot(1).await;
    let s2 = app.message(&token, thread, "m-2", "second").await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    let w = d.hello(hello(boot_id, 0, 1, None)).await;
    let mut got = Vec::new();
    while got.len() < 2 {
        if let ControlToDaemon::Input(i) = d.recv().await {
            got.push((i.seq, i.text));
        }
    }
    assert_eq!(got, vec![(s1, "first".to_owned()), (s2, "second".to_owned())]);
    d.send(&DaemonToControl::Status(status(None, s2))).await;
    app.wait_state(thread, "active").await;
    // A live message arrives once.
    let s3 = app.message(&token, thread, "m-3", "third").await;
    let live = d
        .until(|m| match m {
            ControlToDaemon::Input(i) => Some(i.seq),
            _ => None,
        })
        .await;
    assert_eq!(live, s3);
    drop(d);
    // Reconnecting with the mark at s2 sends only s3.
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    d.hello(hello(boot_id, s2, 1, None)).await;
    let next = d
        .until(|m| match m {
            ControlToDaemon::Input(i) => Some(i.seq),
            _ => None,
        })
        .await;
    assert_eq!(next, s3);
}

/// As many refused events at once as the pool has connections must not wait
/// for each other's.
#[tokio::test]
async fn a_refused_event_needs_no_second_connection() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect(&app.db.url())
        .await
        .unwrap();
    let event = NewEvent::daemon(
        Uuid::new_v4(),
        DaemonEvent {
            n: 7,
            ts: chrono::Utc::now(),
            event_type: "log".to_owned(),
            turn_id: None,
            data: json!({}),
        },
    );
    let answer = Store::new(pool).append_daemon(thread, event, false, false).await;
    assert!(matches!(answer, Ok(DaemonAppend::Resent(None))), "{answer:?}");
}

#[tokio::test]
async fn a_resent_event_is_neither_duplicated_nor_reordered() {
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
    let seq1 = d.event(turn_started(1, turn, &[input])).await.expect("appended");
    // Acknowledged after commit (guarantee 13): it is in Postgres now.
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM events WHERE thread_id = $1 AND seq = $2")
        .bind(thread)
        .bind(seq1)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 1);
    // The same n again, on this and on a new connection, is acknowledged
    // with the same seq and appended nowhere.
    assert_eq!(d.event(turn_started(1, turn, &[input])).await, Some(seq1));
    let before = app.event_types(thread).await.len();
    drop(d);
    let boot_id = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .daemon_boot_id
        .unwrap();
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    let w2 = d.hello(hello(boot_id, input, 2, Some(turn))).await;
    assert_eq!(w2.acked_event_n, 1);
    assert_eq!(w2.closed_turn_id, None);
    assert_eq!(d.event(turn_started(1, turn, &[input])).await, Some(seq1));
    assert_eq!(app.event_types(thread).await.len(), before);
    let seq2 = d.event(item(2, "item.started", turn, "it_1", "")).await.unwrap();
    assert_eq!(seq2, seq1 + 1);
    // A gap in n breaks the protocol.
    d.send(&item(4, "item.completed", turn, "it_1", "x")).await;
    assert_eq!(d.closed().await, close::PROTOCOL_VIOLATION);
}

#[tokio::test]
async fn the_write_allowlist_closes_with_4400() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    for (event_type, data) in [
        (
            "message.user",
            json!({ "client_msg_id": "x", "text": "forged", "mode": "queue" }),
        ),
        ("thread.state", json!({ "state": "cold", "reason": "idle" })),
    ] {
        let (mut d, _) = app.running_daemon(&token, thread).await;
        d.send(&ev(1, event_type, None, data)).await;
        assert_eq!(d.closed().await, close::PROTOCOL_VIOLATION, "{event_type}");
        let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;
        app.core.daemon_lost(thread, generation).await.unwrap();
    }
    // A wrong turn_id breaks the protocol too.
    let (mut d, _) = app.running_daemon(&token, thread).await;
    d.send(&item(1, "item.started", Uuid::new_v4(), "it_1", "")).await;
    assert_eq!(d.closed().await, close::PROTOCOL_VIOLATION);
    let forged: i64 =
        sqlx::query_scalar("SELECT count(*) FROM events WHERE thread_id = $1 AND type = 'message.user' AND data->>'text' = 'forged'")
            .bind(thread)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(forged, 0);
}

#[tokio::test]
async fn a_new_boot_id_closes_the_open_turn() {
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
    drop(d);
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    let w2 = d.hello(hello(Uuid::new_v4(), input, 1, None)).await;
    assert_eq!(w2.acked_event_n, 0);
    let row: (String, serde_json::Value) = sqlx::query_as(
        "SELECT type, data FROM events WHERE thread_id = $1 AND turn_id = $2 ORDER BY seq DESC LIMIT 1",
    )
    .bind(thread)
    .bind(turn)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(row.0, "turn.completed");
    assert_eq!(row.1["status"], "failed");
    assert_eq!(row.1["error"]["code"], "daemon_restarted");
    assert!(
        app.core
            .store
            .thread(thread)
            .await
            .unwrap()
            .unwrap()
            .open_turn_id
            .is_none()
    );
    // Once connected again the agent is told its run was interrupted.
    let trigger = d
        .until(|m| match m {
            ControlToDaemon::Input(i) if i.source.as_ref().map(|s| s.as_str()) == Some("recovery") => {
                Some(i.seq)
            }
            _ => None,
        })
        .await;
    assert!(trigger > input);
    // An event of the closed turn is acknowledged and dropped.
    let late = d.event(item(1, "item.started", turn, "it_9", "")).await;
    assert_eq!(late, None);
}

#[tokio::test]
async fn turn_completed_carries_usage_from_the_ledger() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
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
    let backend = StoreBackend::new(app.core.clone());
    backend
        .record_model_call(ModelCall {
            thread_id: thread,
            user_id: user,
            turn_id: Some(turn),
            model: "m".to_owned(),
            usage: ModelUsage {
                input_tokens: 10,
                output_tokens: 20,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            },
            cost_usd_micros: 30,
            status: 200,
            provider_request_id: None,
            started_at: Utc::now(),
            finished_at: Utc::now(),
            estimated: false,
            paid_by: nanode_control::seams::PaidBy::UserKey,
        })
        .await
        .unwrap();
    let seq = d.event(turn_completed(2, turn)).await.unwrap();
    let data: serde_json::Value =
        sqlx::query_scalar("SELECT data FROM events WHERE thread_id = $1 AND seq = $2")
            .bind(thread)
            .bind(seq)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(data["usage"]["input_tokens"], 10);
    assert_eq!(data["usage"]["output_tokens"], 20);
    assert_eq!(data["usage"]["model_calls"], 1);
    assert_eq!(data["usage"]["model_cost_usd_micros"], 30);
}

#[tokio::test]
async fn an_abort_reaches_the_daemon_now_or_in_the_next_welcome() {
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
    let (code, _) = app
        .post(&token, &format!("/v1/threads/{thread}/abort"), json!({}))
        .await;
    assert_eq!(code, 202);
    let abort = d
        .until(|m| match m {
            ControlToDaemon::Abort(a) => Some(a.clone()),
            _ => None,
        })
        .await;
    assert_eq!(abort.reason.as_str(), "user");
    assert_eq!(abort.through_input_seq, input);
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
    // Away when asked: the abort comes in welcome.
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    let w2 = d.hello(hello(boot_id, input, 2, Some(turn))).await;
    assert_eq!(w2.abort.map(|a| a.through_input_seq), Some(input));
    // The daemon ends the turn; nothing is pending any more.
    d.send(&DaemonToControl::Status(status(Some(turn), input))).await;
    d.event(ev(
        2,
        "turn.completed",
        Some(turn),
        json!({ "status": "aborted", "aborted_by": "user", "duration_ms": 1 }),
    ))
    .await
    .unwrap();
    let t = app.core.store.thread(thread).await.unwrap().unwrap();
    assert!(t.pending_abort.is_none() && t.open_turn_id.is_none());
}

#[tokio::test]
async fn an_abort_that_arrives_after_its_turn_ended_touches_no_later_turn() {
    let db = need_db!();
    let app = TestApp::start(db).await;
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
    let x = Uuid::new_v4();
    d.event(turn_started(1, x, &[input])).await.unwrap();
    // The abort reads the thread with turn X open ...
    let read = app.core.store.thread(thread).await.unwrap().unwrap();
    // ... X ends before the abort is stored.
    d.event(turn_completed(2, x)).await.unwrap();
    nanode_control::ops::send_abort(&app.core, &read, nanode_proto::common::AbortReason::User)
        .await
        .unwrap();
    let t = app.core.store.thread(thread).await.unwrap().unwrap();
    assert!(t.pending_abort.is_none(), "{:?}", t.pending_abort);
    assert!(t.abort_requested_at.is_none());

    // A stale abort left on the row from before never reaches a new turn.
    sqlx::query(
        "UPDATE threads SET pending_abort = '{\"reason\":\"user\",\"through_input_seq\":1}',
         abort_requested_at = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(thread)
    .execute(&app.db.pool)
    .await
    .unwrap();
    let seq = app.message(&token, thread, "m-2", "again").await;
    let y = Uuid::new_v4();
    d.event(turn_started(3, y, &[seq])).await.unwrap();
    let t = app.core.store.thread(thread).await.unwrap().unwrap();
    assert_eq!(t.open_turn_id, Some(y));
    assert!(t.pending_abort.is_none() && t.abort_requested_at.is_none());
    app.core.tick().await.unwrap();
    assert_eq!(app.state(thread).await, "active");
}

#[tokio::test]
async fn the_abort_clock_starts_when_the_abort_reaches_the_daemon() {
    let db = need_db!();
    let grace = std::time::Duration::from_millis(300);
    let app = TestApp::start_with(db, |t| t.abort_grace = grace).await;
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
    while app.core.hub.daemon(thread).is_some() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    // Asked while the daemon is away: no clock yet, and the grace passing
    // does not make the daemon lost.
    let (code, _) = app
        .post(&token, &format!("/v1/threads/{thread}/abort"), json!({}))
        .await;
    assert_eq!(code, 202);
    let t = app.core.store.thread(thread).await.unwrap().unwrap();
    assert!(t.pending_abort.is_some() && t.abort_requested_at.is_none());
    tokio::time::sleep(grace * 2).await;
    app.core.tick().await.unwrap();
    assert_eq!(app.state(thread).await, "active");

    // The welcome delivers it and starts the clock.
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    let w2 = d.hello(hello(boot_id, input, 2, Some(turn))).await;
    assert!(w2.abort.is_some());
    let t = app.core.store.thread(thread).await.unwrap().unwrap();
    assert!(t.abort_requested_at.is_some());
    // A turn still open a grace after delivery means the daemon is lost:
    // the turn is closed and the thread re-driven into a new generation.
    tokio::time::sleep(grace * 2).await;
    app.core.tick().await.unwrap();
    let after = app.core.store.thread(thread).await.unwrap().unwrap();
    assert_eq!(after.state, "waking");
    assert!(after.open_turn_id.is_none());
    assert!(after.generation > t.generation);
}

#[tokio::test]
async fn turn_completed_and_the_cancel_of_its_approvals_commit_together() {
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
    let boot_id = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .daemon_boot_id
        .unwrap();

    // Resolving an approval fails while `fail_once` has a row.
    for sql in [
        "CREATE TABLE fail_once (x int)",
        "CREATE FUNCTION fail_approval_update() RETURNS trigger AS $$
         BEGIN IF EXISTS (SELECT 1 FROM fail_once) THEN RAISE EXCEPTION 'injected'; END IF;
         RETURN NEW; END $$ LANGUAGE plpgsql",
        "CREATE TRIGGER fail_approval BEFORE UPDATE ON approvals
         FOR EACH ROW EXECUTE FUNCTION fail_approval_update()",
        "INSERT INTO fail_once VALUES (1)",
    ] {
        sqlx::query(sql).execute(&app.db.pool).await.unwrap();
    }
    d.send(&turn_completed(2, turn)).await;
    assert_eq!(d.closed().await, 1011);
    sqlx::query("DELETE FROM fail_once")
        .execute(&app.db.pool)
        .await
        .unwrap();

    // The daemon resends; the turn ends and its approval is cancelled.
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    d.hello(hello(boot_id, input, 2, Some(turn))).await;
    d.event(turn_completed(2, turn)).await.unwrap();
    let decision: Option<String> = sqlx::query_scalar("SELECT decision FROM approvals WHERE thread_id = $1")
        .bind(thread)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(decision.as_deref(), Some("cancelled"));
    let completed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM events WHERE thread_id = $1 AND type = 'turn.completed'")
            .bind(thread)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(completed, 1);
}

#[tokio::test]
async fn an_event_after_the_generation_moved_on_is_refused() {
    let db = need_db!();
    let app = TestApp::start(db).await;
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
    // The thread is replaced (failed, re-driven) before this connection has
    // handled its close.
    sqlx::query("UPDATE threads SET generation = generation + 1, state = 'failed' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    d.send(&turn_started(1, Uuid::new_v4(), &[input])).await;
    assert_eq!(d.closed().await, close::STALE_GENERATION);
    let t = app.core.store.thread(thread).await.unwrap().unwrap();
    assert_eq!(t.open_turn_id, None);
    let types = app.event_types(thread).await;
    assert!(types.iter().all(|(_, ty)| ty != "turn.started"), "{types:?}");
}

#[tokio::test]
async fn an_old_daemon_of_a_failed_thread_is_told_its_generation_is_stale() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (d, welcome) = app.running_daemon(&token, thread).await;
    drop(d);
    sqlx::query("UPDATE threads SET generation = generation + 1, state = 'failed' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    // 4410 tells the daemon to stop; 4403 would have it retry forever.
    let refused = DaemonConn::connect(&app, Some(welcome.session_token.expose()))
        .await
        .err();
    assert_eq!(refused, Some(close::STALE_GENERATION));
}

/// L2: a daemon that reconnects gets a fresh pair in `welcome`, each good
/// for 15 minutes from then.
#[tokio::test]
async fn a_reconnecting_daemon_gets_fresh_tokens_of_fifteen_minutes() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let boot_id = Uuid::new_v4();
    let boots = app.provider.with(|s| s.boots.len());
    app.message(&token, thread, "m-1", "hi").await;
    let boot = app.provider.boot(boots + 1).await;
    let mut d = DaemonConn::connect(&app, Some(&boot.boot_token)).await.unwrap();
    let w1 = d.hello(hello(boot_id, 0, 1, None)).await;
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    app.wait_state(thread, "active").await;
    drop(d);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    let mut d = DaemonConn::connect(&app, Some(w1.session_token.expose()))
        .await
        .expect("the session token opens the socket again");
    let w2 = d.hello(hello(boot_id, 0, 1, None)).await;
    for (old, new, kind) in [
        (&w1.proxy_token, &w2.proxy_token, TokenKind::Proxy),
        (&w1.git_token, &w2.git_token, TokenKind::Git),
    ] {
        assert_ne!(old.expose(), new.expose(), "{kind:?}: a fresh token");
        let now = Utc::now();
        let claims = app
            .core
            .signer
            .verify(new.expose(), kind, now)
            .expect("a valid token");
        let left = claims.expires_at() - now;
        assert!(
            left <= chrono::Duration::minutes(15) && left > chrono::Duration::minutes(14),
            "{kind:?} lives {left}"
        );
    }
}

#[tokio::test]
async fn the_daemon_gets_fresh_proxy_and_git_tokens_on_a_timer() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.token_refresh_interval = std::time::Duration::from_millis(200);
    })
    .await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;
    let mut seen = Vec::new();
    while seen.len() < 2 {
        let tokens = d
            .until(|m| match m {
                ControlToDaemon::Token(t) => Some(t.clone()),
                _ => None,
            })
            .await;
        for (secret, kind) in [
            (&tokens.proxy_token, TokenKind::Proxy),
            (&tokens.git_token, TokenKind::Git),
        ] {
            let claims = app
                .core
                .signer
                .verify(secret.expose(), kind, Utc::now())
                .expect("a valid token");
            assert_eq!(
                (claims.thread_id, claims.user_id, claims.generation),
                (thread, user, generation)
            );
        }
        seen.push(tokens.proxy_token.expose().to_owned());
    }
    assert_ne!(seen[0], seen[1], "each refresh mints new tokens");
}

#[tokio::test]
async fn an_input_keeps_its_first_outcome() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let first = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .last_input_seq;
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[first])).await.unwrap();
    let a = app.message(&token, thread, "m-a", "a").await;
    let b = app.message(&token, thread, "m-b", "b").await;
    let consumed = |n, seq| ev(n, "input.consumed", Some(turn), json!({ "input_seq": seq }));

    // The first outcome is kept; a repeat is acknowledged without a seq.
    assert!(d.event(consumed(2, a)).await.is_some());
    assert_eq!(d.event(consumed(3, a)).await, None);
    // An input that already started a turn has its outcome too.
    assert_eq!(d.event(consumed(4, first)).await, None);
    // A cancel keeps only the inputs that have no outcome yet.
    let cancelled = ev(
        5,
        "input.cancelled",
        None,
        json!({ "input_seqs": [a, b], "reason": "user" }),
    );
    let seq = d.event(cancelled).await.expect("b is new");
    let data: serde_json::Value =
        sqlx::query_scalar("SELECT data FROM events WHERE thread_id = $1 AND seq = $2")
            .bind(thread)
            .bind(seq)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(data["input_seqs"], json!([b]));
    let fates: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM events WHERE thread_id = $1 AND type IN ('input.consumed', 'input.cancelled')",
    )
    .bind(thread)
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(fates, 2);

    // input.consumed without a turn_id, for an input consumed in a turn
    // that has since closed, is taken.
    let c = app.message(&token, thread, "m-c", "c").await;
    d.event(turn_completed(6, turn)).await.unwrap();
    assert!(
        d.event(ev(7, "input.consumed", None, json!({ "input_seq": c })))
            .await
            .is_some()
    );
}

#[tokio::test]
async fn pr_open_with_one_key_opens_one_pull_request() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread_with_repo(&token).await;
    let (mut d, w) = app.running_daemon(&token, thread).await;
    let req = json!({ "t": "req", "id": 1, "key": "pr-1", "method": "pr.open",
        "params": { "repo": "ACME/web", "head": "nanode/fix", "base": "main", "title": "Fix it", "body": "" } });
    d.send_raw(&req.to_string()).await;
    let first = d
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == 1 => Some(r.clone()),
            _ => None,
        })
        .await;
    assert!(first.ok, "{:?}", first.error);
    let mut again = req.clone();
    again["id"] = json!(2);
    d.send_raw(&again.to_string()).await;
    let second = d
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == 2 => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(first.result, second.result);
    // And after a reconnect.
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
    let mut d = DaemonConn::connect(&app, Some(w.session_token.expose()))
        .await
        .unwrap();
    d.hello(hello(boot_id, 100, 1, None)).await;
    again["id"] = json!(1);
    d.send_raw(&again.to_string()).await;
    let third = d
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == 1 => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(first.result, third.result);
    assert_eq!(app.github.open_calls(), 1);
    let created: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT data FROM events WHERE thread_id = $1 AND type = 'artifact.created' ORDER BY seq",
    )
    .bind(thread)
    .fetch_all(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["kind"], "pull_request");
    assert_eq!(created[0]["url"], first.result.as_ref().unwrap()["url"]);

    // Another repository is refused.
    d.send_raw(
        &json!({ "t": "req", "id": 5, "key": "pr-2", "method": "pr.open",
            "params": { "repo": "other/web", "head": "h", "base": "main", "title": "t", "body": "" } })
        .to_string(),
    )
    .await;
    let refused = d
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == 5 => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(refused.error.unwrap().code.as_str(), "repo_not_attached");

    // A link removed after the thread was made stops pr.open.
    sqlx::query("DELETE FROM github_installations")
        .execute(&app.db.pool)
        .await
        .unwrap();
    d.send_raw(
        &json!({ "t": "req", "id": 6, "key": "pr-3", "method": "pr.open",
            "params": { "repo": "acme/web", "head": "nanode/other", "base": "main", "title": "t", "body": "" } })
        .to_string(),
    )
    .await;
    let refused = d
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == 6 => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(refused.error.unwrap().code.as_str(), "repo_not_accessible");
    assert_eq!(app.github.open_calls(), 1);
}

#[tokio::test]
async fn artifact_link_takes_https_and_never_makes_a_pull_request() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let cases = [
        (
            "pull_request",
            "https://github.com/acme/web/pull/12",
            Some("invalid_request"),
        ),
        ("preview", "http://example.com/", Some("invalid_request")),
        ("preview", "javascript:alert(1)", Some("invalid_request")),
        ("preview", "https://example.com/app", None),
    ];
    for (i, (kind, url, refused)) in cases.into_iter().enumerate() {
        let id = i as u64 + 1;
        d.send_raw(
            &json!({ "t": "req", "id": id, "key": format!("l-{id}"), "method": "artifact.link",
                "params": { "kind": kind, "title": "Link", "url": url } })
            .to_string(),
        )
        .await;
        let res = d
            .until(|m| match m {
                ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
                _ => None,
            })
            .await;
        assert_eq!(
            res.error.as_ref().map(|e| e.code.as_str().to_owned()).as_deref(),
            refused,
            "{kind} {url}"
        );
    }
    let kinds: Vec<String> = sqlx::query_scalar("SELECT kind FROM artifacts WHERE thread_id = $1")
        .bind(thread)
        .fetch_all(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(kinds, ["preview"]);
}

#[tokio::test]
async fn approvals_go_from_daemon_to_user_and_back() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    d.send_raw(
        &json!({ "t": "req", "id": 1, "key": "ap-1", "method": "approval.request",
            "params": { "kind": "deploy", "summary": "Deploy to staging", "details": {} } })
        .to_string(),
    )
    .await;
    let res = d
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == 1 => Some(r.clone()),
            _ => None,
        })
        .await;
    let approval_id = res.result.unwrap()["approval_id"].as_str().unwrap().to_owned();
    let (code, body) = app
        .post(
            &token,
            &format!("/v1/threads/{thread}/approvals/{approval_id}"),
            json!({ "decision": "approved" }),
        )
        .await;
    assert_eq!(code, 204, "{body}");
    let resolved = d
        .until(|m| match m {
            ControlToDaemon::ApprovalResolved(r) => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(resolved.approval_id.to_string(), approval_id);
    assert_eq!(resolved.decision.as_str(), "approved");
    // The same decision again is fine; another one conflicts.
    let path = format!("/v1/threads/{thread}/approvals/{approval_id}");
    assert_eq!(
        app.post(&token, &path, json!({ "decision": "approved" })).await.0,
        204
    );
    let (code, body) = app.post(&token, &path, json!({ "decision": "denied" })).await;
    assert_eq!(
        (code, body["error"]["code"].as_str()),
        (409, Some("approval_already_resolved"))
    );
    // Cancelling an unknown approval, the secrets (an empty list: the test
    // app has no key), and a method of a later phase.
    d.send_raw(
        &json!({ "t": "req", "id": 2, "key": "c-1", "method": "approval.cancel",
            "params": { "approval_id": Uuid::new_v4() } })
        .to_string(),
    )
    .await;
    d.send_raw(
        &json!({ "t": "req", "id": 3, "key": "s-1", "method": "secrets.list", "params": {} }).to_string(),
    )
    .await;
    d.send_raw(
        &json!({ "t": "req", "id": 4, "key": "b-1", "method": "pr.open", "params": { "repo": 5 } })
            .to_string(),
    )
    .await;
    let mut codes = std::collections::BTreeMap::new();
    while codes.len() < 3 {
        if let ControlToDaemon::Res(r) = d.recv().await {
            codes.insert(r.id, r.error.map(|e| e.code.as_str().to_owned()));
        }
    }
    assert_eq!(codes[&2].as_deref(), Some("approval_not_found"));
    assert_eq!(codes[&3], None);
    assert_eq!(codes[&4].as_deref(), Some("invalid_request"));
    // The socket survived all of it.
    d.send(&DaemonToControl::Status(status(None, 0))).await;
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_millis(200), d.read()).await,
        Err(_) | Ok(Read::Msg(_))
    ));
}

/// The model the thread runs on now, as the model proxy reads it, and the
/// change waiting, once `check` holds of them (status messages land in
/// the background).
async fn models_once(
    app: &TestApp,
    thread: Uuid,
    check: impl Fn(&nanode_control::store::ThreadRow) -> bool,
) -> nanode_control::store::ThreadRow {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let row = app.core.store.thread(thread).await.unwrap().unwrap();
        if check(&row) {
            return row;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the thread's model never settled: {row:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Client-protocol.md, Changing the model: a change made during a turn
/// waits until no turn is open and no input is owed one, so the proxy
/// never sees a turn change model; the daemon is told before the first
/// input after it.
#[tokio::test]
async fn a_model_change_waits_for_the_thread_to_be_idle() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, welcome) = app.running_daemon(&token, thread).await;
    assert_eq!(welcome.config.model, "claude-opus-5-5");
    let first = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .last_input_seq;
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[first])).await.unwrap();
    d.send(&DaemonToControl::Status(status(Some(turn), first))).await;

    // Refused: a model the server does not list, an effort it does not take.
    let path = format!("/v1/threads/{thread}");
    let (code, body) = app
        .patch(&token, &path, json!({ "model": "claude-opus-4-1" }))
        .await;
    assert_eq!(
        (code, body["error"]["code"].as_str()),
        (400, Some("unknown_model"))
    );
    let (code, body) = app
        .patch(
            &token,
            &path,
            json!({ "model": "claude-sonnet-5-5", "effort": "extreme" }),
        )
        .await;
    assert_eq!(
        (code, body["error"]["code"].as_str()),
        (400, Some("invalid_request"))
    );

    // Asked during the turn: the client sees it at once, the proxy does not.
    let (code, body) = app
        .patch(
            &token,
            &path,
            json!({ "model": "claude-sonnet-5-5", "effort": "low" }),
        )
        .await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(
        (body["model"].as_str(), body["effort"].as_str()),
        (Some("claude-sonnet-5-5"), Some("low"))
    );
    let row = models_once(&app, thread, |t| t.next_model.is_some()).await;
    assert_eq!(
        (row.model.as_str(), row.effort.as_deref()),
        ("claude-opus-5-5", None)
    );

    // A message queued into the running turn runs in it: no `config`.
    let queued = app.message(&token, thread, "m-queued", "also this").await;
    let got = d
        .until(|m| match m {
            ControlToDaemon::Config(c) => panic!("config during a turn: {c:?}"),
            ControlToDaemon::Input(i) => Some(i.seq),
            _ => None,
        })
        .await;
    assert_eq!(got, queued);

    // The turn ends while that message is still owed one: not idle yet.
    d.event(turn_completed(2, turn)).await.unwrap();
    let row = app.core.store.thread(thread).await.unwrap().unwrap();
    assert_eq!(row.model, "claude-opus-5-5");
    assert_eq!(row.next_model.as_deref(), Some("claude-sonnet-5-5"));

    // Its turn ends with nothing owed: the change takes effect.
    let second = Uuid::new_v4();
    d.event(turn_started(3, second, &[queued])).await.unwrap();
    d.send(&DaemonToControl::Status(status(Some(second), queued)))
        .await;
    d.event(turn_completed(4, second)).await.unwrap();
    d.send(&DaemonToControl::Status(status(None, queued))).await;
    let row = models_once(&app, thread, |t| t.next_model.is_none()).await;
    assert_eq!(
        (row.model.as_str(), row.effort.as_deref()),
        ("claude-sonnet-5-5", Some("low"))
    );

    // The daemon hears of it just before the next input, once.
    let next = app.message(&token, thread, "m-next", "now on sonnet").await;
    let mut seen = Vec::new();
    while seen.len() < 2 {
        match d.recv().await {
            ControlToDaemon::Config(c) => seen.push(format!("config {}", c.model)),
            ControlToDaemon::Input(i) => seen.push(format!("input {}", i.seq)),
            _ => {}
        }
    }
    assert_eq!(
        seen,
        vec!["config claude-sonnet-5-5".to_owned(), format!("input {next}")]
    );

    // On an idle thread (the daemon took the input, no turn opened yet in
    // this test's script: the mark says so) a change of effort alone keeps
    // the model and applies in the same write.
    d.send(&DaemonToControl::Status(status(None, next))).await;
    models_once(&app, thread, |t| t.delivered_input_seq == next).await;
    let (code, body) = app.patch(&token, &path, json!({ "effort": "max" })).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(
        (body["model"].as_str(), body["effort"].as_str()),
        (Some("claude-sonnet-5-5"), Some("max"))
    );
    let row = app.core.store.thread(thread).await.unwrap().unwrap();
    assert_eq!(
        (row.model.as_str(), row.effort.as_deref(), row.next_model),
        ("claude-sonnet-5-5", Some("max"), None)
    );
    // Another input: the daemon already has this model, so no `config`.
    let last = app.message(&token, thread, "m-last", "same model").await;
    let got = d
        .until(|m| match m {
            ControlToDaemon::Config(c) => panic!("config for an unchanged model: {c:?}"),
            ControlToDaemon::Input(i) => Some(i.seq),
            _ => None,
        })
        .await;
    assert_eq!(got, last);
}

/// An event that the thread's row alone decides on is appended in one
/// statement, which changes nothing when the row does not admit it: another
/// generation or boot, a turn that is not open, an `n` that is not the next.
#[tokio::test]
async fn an_append_on_the_row_alone_checks_everything_the_row_says() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut daemon, _) = app.running_daemon(&token, thread).await;
    let turn = Uuid::new_v4();
    let store = &app.core.store;
    let input = store.thread(thread).await.unwrap().unwrap().last_input_seq;
    daemon.event(turn_started(1, turn, &[input])).await.unwrap();
    let before = store.thread(thread).await.unwrap().unwrap();
    let boot = before.daemon_boot_id.unwrap();
    let event = |boot_id: Uuid, n: i64, turn: Uuid| NewEvent {
        ts: chrono::Utc::now(),
        event_type: "item.started".to_owned(),
        turn_id: Some(turn),
        data: json!({ "item": { "id": "it", "kind": "agent_message", "title": "", "text": "" } }),
        origin: Origin::Daemon { boot_id, n },
    };
    let refused = [
        (before.generation + 1, event(boot, 2, turn)),
        (before.generation, event(Uuid::new_v4(), 2, turn)),
        (before.generation, event(boot, 1, turn)),
        (before.generation, event(boot, 3, turn)),
        (before.generation, event(boot, 2, Uuid::new_v4())),
    ];
    for (generation, event) in refused {
        let what = format!("{generation} {:?} {:?}", event.origin, event.turn_id);
        let answer = store
            .append_in_open_turn(thread, generation, event)
            .await
            .unwrap();
        assert!(answer.is_err(), "{what}");
    }
    assert_eq!(store.thread(thread).await.unwrap().unwrap(), before);

    let answer = store
        .append_in_open_turn(thread, before.generation, event(boot, 2, turn))
        .await
        .unwrap();
    let committed = answer.expect("the row admits it");
    let after = store.thread(thread).await.unwrap().unwrap();
    assert_eq!(committed.events[0].seq, before.last_seq + 1);
    assert_eq!((after.last_seq, after.acked_event_n), (before.last_seq + 1, 2));
    assert_eq!(committed.thread, Some(after));

    // Asleep, the thread admits no daemon.
    sqlx::query("UPDATE threads SET state = 'cold' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let answer = store
        .append_in_open_turn(thread, before.generation, event(boot, 3, turn))
        .await
        .unwrap();
    assert!(answer.is_err());
}
