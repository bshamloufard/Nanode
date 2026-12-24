//! The HTTP API and the client socket against real Postgres.

mod common;

use std::time::Duration;

use common::{ClientConn, Read, TestApp, WAIT, item, turn_started};
use nanode_control::store::NewEvent;
use nanode_proto::EventData;
use nanode_proto::client::{ClientOp, SendMessage, ServerMsg, Subscribe, Thread, ThreadPatch, close};
use nanode_proto::daemon::{DaemonDelta, DaemonToControl};
use nanode_proto::events::{Notice, NoticeLevel};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn http_api_basics() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let r = app.http.get(app.url("/healthz")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<serde_json::Value>().await.unwrap()["ok"], true);
    // No token, a bad token.
    assert_eq!(
        app.http
            .get(app.url("/v1/threads"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let (status, body) = app.get("not-a-token", "/v1/threads").await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (401, Some("unauthorized"))
    );
    // Unknown routes and later-phase routes.
    let (status, body) = app.get(&token, "/v1/nothing").await;
    assert_eq!((status, body["error"]["code"].as_str()), (404, Some("not_found")));
    let id = Uuid::new_v4();
    let r = app
        .http
        .put(app.url(&format!("/v1/threads/{id}")))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["error"]["code"],
        "not_found"
    );
    // Deleting a thread that does not exist (phase 3 serves the route).
    let r = app
        .http
        .delete(app.url(&format!("/v1/threads/{id}")))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["error"]["code"],
        "thread_not_found"
    );

    // Create, repeat, title from the message.
    let (status, created) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": id, "message": { "client_msg_id": "c-1", "text": "Fix the login test\nplease" } }),
        )
        .await;
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["title"], "Fix the login test");
    let (status, again) = app
        .post(&token, "/v1/threads", json!({ "id": id, "title": "other" }))
        .await;
    assert_eq!(status, 200);
    assert_eq!(again["title"], "Fix the login test");
    let (_, other) = app.user().await;
    let (status, body) = app.post(&other, "/v1/threads", json!({ "id": id })).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (409, Some("thread_id_taken"))
    );
    let (status, body) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(), "model": "nope" }),
        )
        .await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (400, Some("unknown_model"))
    );
    let (status, body) = app.post(&token, "/v1/threads", json!({ "id": "x" })).await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (400, Some("invalid_request"))
    );
    // A repository gets its default branch.
    let with_repo = app.thread_with_repo(&token).await;
    let (_, t) = app.get(&token, &format!("/v1/threads/{with_repo}")).await;
    assert_eq!(t["repo"]["base_branch"], "main");

    // List, patch, read.
    let (_, list) = app.get(&token, "/v1/threads").await;
    assert_eq!(list["threads"].as_array().unwrap().len(), 2);
    let r = app
        .http
        .patch(app.url(&format!("/v1/threads/{id}")))
        .bearer_auth(&token)
        .json(&json!({ "title": "Renamed", "archived": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let patched: serde_json::Value = r.json().await.unwrap();
    assert_eq!(
        (patched["title"].as_str(), patched["archived"].as_bool()),
        (Some("Renamed"), Some(true))
    );
    let (_, list) = app.get(&token, "/v1/threads").await;
    assert_eq!(list["threads"].as_array().unwrap().len(), 1);
    let (_, list) = app.get(&token, "/v1/threads?include_archived=true").await;
    assert_eq!(list["threads"].as_array().unwrap().len(), 2);
    let r = app
        .http
        .put(app.url(&format!("/v1/threads/{id}/read")))
        .bearer_auth(&token)
        .json(&json!({ "seq": 1000 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let (_, t) = app.get(&token, &format!("/v1/threads/{id}")).await;
    assert_eq!(t["last_read_seq"], t["last_seq"]);

    // Events, both directions.
    let (_, page) = app.get(&token, &format!("/v1/threads/{id}/events")).await;
    let seqs: Vec<i64> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(seqs[0], 1);
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1));
    let (_, page) = app
        .get(&token, &format!("/v1/threads/{id}/events?before_seq=3&limit=1"))
        .await;
    assert_eq!(page["events"][0]["seq"], 2);
    let (status, _) = app
        .get(
            &token,
            &format!("/v1/threads/{id}/events?before_seq=3&after_seq=1"),
        )
        .await;
    assert_eq!(status, 400);
    let (status, usage) = app.get(&token, &format!("/v1/threads/{id}/usage")).await;
    assert_eq!((status, usage["model_calls"].as_i64()), (200, Some(0)));

    // Account.
    let (status, me) = app.get(&token, "/v1/me").await;
    assert_eq!(status, 200);
    assert_eq!(me["user_id"], user.to_string());
    assert_eq!(me["settings"]["max_active_threads"], 5);
    let r = app
        .http
        .patch(app.url("/v1/me/settings"))
        .bearer_auth(&token)
        .json(&json!({ "max_turn_secs": 1 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["error"]["code"],
        "setting_out_of_range"
    );
    let r = app
        .http
        .patch(app.url("/v1/me/settings"))
        .bearer_auth(&token)
        .json(&json!({ "max_turn_secs": 600, "notify": { "artifact": false } }))
        .send()
        .await
        .unwrap();
    let s: serde_json::Value = r.json().await.unwrap();
    assert_eq!(
        (s["max_turn_secs"].as_i64(), s["notify"]["artifact"].as_bool()),
        (Some(600), Some(false))
    );
    assert_eq!(s["notify"]["turn_done"], true);
    let (status, models) = app.get(&token, "/v1/models").await;
    assert_eq!(status, 200);
    assert!(!models["models"].as_array().unwrap().is_empty());

    // Too large a message.
    let big = "x".repeat(128 * 1024 + 1);
    let (status, body) = app
        .post(
            &token,
            &format!("/v1/threads/{id}/messages"),
            json!({ "client_msg_id": "big", "text": big }),
        )
        .await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (413, Some("payload_too_large"))
    );
}

#[tokio::test]
async fn a_repository_needs_an_installation_linked_to_the_user() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, owner) = app.user().await;
    let (_, other) = app.user().await;
    // A's organisation has the App installed, and A has linked it.
    app.github.install("a-org/private", Some(7));
    app.link(&owner, 7).await;
    let create = |token: &str, repo: &str| {
        let (o, n) = repo.split_once('/').unwrap();
        let body = json!({ "id": Uuid::new_v4(), "repo": { "provider": "github", "owner": o, "name": n } });
        let token = token.to_owned();
        let app = &app;
        async move { app.post(&token, "/v1/threads", body).await }
    };
    let (code, body) = create(&owner, "a-org/private").await;
    assert_eq!(code, 201, "{body}");
    // B, any other user, is refused A's repository.
    let (code, body) = create(&other, "a-org/private").await;
    assert_eq!(
        (code, body["error"]["code"].as_str()),
        (400, Some("repo_not_accessible")),
        "{body}"
    );
    // Installed but linked to nobody; not installed at all.
    let (code, body) = create(&other, "b-org/web").await;
    assert_eq!(body["error"]["code"], "repo_not_accessible", "{code} {body}");
    app.github.install("c-org/web", None);
    let (code, body) = create(&owner, "c-org/web").await;
    assert_eq!(body["error"]["code"], "repo_not_accessible", "{code} {body}");
    // B links an installation of their own: still not A's.
    app.link(&other, 8).await;
    let (code, body) = create(&other, "a-org/private").await;
    assert_eq!(body["error"]["code"], "repo_not_accessible", "{code} {body}");
}

#[tokio::test]
async fn marking_a_deleting_thread_read_answers_thread_deleting() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    sqlx::query("UPDATE threads SET state = 'deleting' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let r = app
        .http
        .put(app.url(&format!("/v1/threads/{thread}/read")))
        .bearer_auth(&token)
        .json(&json!({ "seq": 1 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["error"]["code"],
        "thread_deleting"
    );
}

#[tokio::test]
async fn a_new_thread_with_a_used_client_msg_id_is_refused() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let message = json!({ "client_msg_id": "c-1", "text": "first" });
    let (status, body) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(), "message": message }),
        )
        .await;
    assert_eq!(status, 201, "{body}");
    let second = Uuid::new_v4();
    let (status, body) = app
        .post(&token, "/v1/threads", json!({ "id": second, "message": message }))
        .await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (400, Some("invalid_request")),
        "{body}"
    );
    let (status, _) = app.get(&token, &format!("/v1/threads/{second}")).await;
    assert_eq!(status, 404, "no empty thread is left behind");
}

#[tokio::test]
async fn negative_numbers_are_out_of_range_not_malformed() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    // A negative page size is clamped like a too large one.
    let (status, page) = app
        .get(&token, &format!("/v1/threads/{thread}/events?limit=-5"))
        .await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["events"].as_array().map(Vec::len), Some(1));
    for patch in [
        json!({ "max_turn_secs": -1 }),
        json!({ "max_active_threads": -1 }),
        json!({ "max_active_threads": 1u64 << 40 }),
        json!({ "idle_to_warm_secs": -600 }),
    ] {
        let r = app
            .http
            .patch(app.url("/v1/me/settings"))
            .bearer_auth(&token)
            .json(&patch)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400, "{patch}");
        assert_eq!(
            r.json::<serde_json::Value>().await.unwrap()["error"]["code"],
            "setting_out_of_range",
            "{patch}"
        );
    }
    // Not a number at all is still malformed.
    let r = app
        .http
        .patch(app.url("/v1/me/settings"))
        .bearer_auth(&token)
        .json(&json!({ "max_turn_secs": "long" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["error"]["code"],
        "invalid_request"
    );
}

#[tokio::test]
async fn a_settings_patch_keeps_following_the_server_default_model() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let r = app
        .http
        .patch(app.url("/v1/me/settings"))
        .bearer_auth(&token)
        .json(&json!({ "max_turn_secs": 600 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let stored: Option<String> =
        sqlx::query_scalar("SELECT default_model FROM user_settings WHERE user_id = $1")
            .bind(user)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(stored, None, "a patch that names no model stores none");
    let model = app.core.config.anthropic.allowed_models[0].clone();
    let r = app
        .http
        .patch(app.url("/v1/me/settings"))
        .bearer_auth(&token)
        .json(&json!({ "default_model": model }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let stored: Option<String> =
        sqlx::query_scalar("SELECT default_model FROM user_settings WHERE user_id = $1")
            .bind(user)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(stored, Some(model));
}

#[tokio::test]
async fn deleting_a_user_removes_their_rows_and_keeps_their_spend() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let user = app.user_of(&token).await;
    let thread = app.thread(&token).await;
    app.message(&token, thread, "c-1", "hello").await;
    app.link(&token, 42).await;
    let pool = &app.db.pool;
    for sql in [
        "INSERT INTO devices (user_id, device_id) VALUES ($1, gen_random_uuid())",
        "INSERT INTO user_secrets (user_id, name, ciphertext, nonce, key_version)
         VALUES ($1, 'GH', decode(repeat('00', 17), 'hex'), decode(repeat('00', 12), 'hex'), 1)",
        "INSERT INTO usage_ledger (user_id, kind, cost_usd_micros) VALUES ($1, 'model', 5)",
    ] {
        sqlx::query(sql).bind(user).execute(pool).await.unwrap();
    }
    // A row for a user who does not exist is refused.
    let orphan = sqlx::query("INSERT INTO devices (user_id, device_id) VALUES ($1, gen_random_uuid())")
        .bind(Uuid::new_v4())
        .execute(pool)
        .await;
    assert!(orphan.is_err(), "a device of no user was stored");

    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    // The thread is kept, `deleting`, for the reaper to destroy its
    // machines and objects first (data-model.md); its rows go with it.
    assert_eq!(app.state(thread).await, "deleting");
    let ok = tokio::time::timeout(WAIT, async {
        while app.core.store.thread(thread).await.unwrap().is_some() {
            app.core.tick().await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(ok.is_ok(), "the reaper never deleted the thread");
    for table in [
        "events",
        "client_messages",
        "devices",
        "live_activities",
        "user_secrets",
        "github_installations",
        "github_links",
        "github_installation_repos",
        "github_link_attempts",
        "usage_ledger",
    ] {
        let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE user_id = $1"
        )))
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(left, 0, "{table} kept rows of a deleted user");
    }
    let kept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM usage_ledger WHERE user_id IS NULL AND cost_usd_micros = 5")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(kept, 1, "spend is kept");
}

/// The interleaving behind a deadlock seen about once in thirty runs: a
/// transaction updates a thread row twice (a state move, then an event
/// append), and the user is deleted in between. The second update must not
/// need the user's row, which the deletion holds while it waits for the
/// thread row.
#[tokio::test]
async fn deleting_a_user_between_two_updates_of_their_thread_does_not_deadlock() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let user = app.user_of(&token).await;
    let thread = app.thread(&token).await;
    let pool = app.db.pool.clone();

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE threads SET rev = rev + 1 WHERE id = $1")
        .bind(thread)
        .execute(&mut *tx)
        .await
        .unwrap();
    let deleting = {
        let pool = pool.clone();
        tokio::spawn(async move {
            sqlx::query("DELETE FROM auth.users WHERE id = $1")
                .bind(user)
                .execute(&pool)
                .await
        })
    };
    // Let the deletion take the user's row and reach the thread's.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!deleting.is_finished());
    sqlx::query("UPDATE threads SET rev = rev + 1 WHERE id = $1")
        .bind(thread)
        .execute(&mut *tx)
        .await
        .expect("the second update of the thread row");
    tx.commit().await.unwrap();
    deleting.await.unwrap().expect("the user's deletion");
    // The thread is kept for the reaper, `deleting` (data-model.md).
    assert_eq!(
        app.state(thread).await,
        "deleting",
        "the thread goes with its user"
    );

    // A thread of no user is still refused.
    let orphan = sqlx::query("INSERT INTO threads (id, user_id, title, model) VALUES ($1, $2, 't', 'm')")
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await;
    assert!(orphan.is_err(), "a thread of no user was stored");
}

#[tokio::test]
async fn messages_are_idempotent_by_client_msg_id() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let first = app.message(&token, thread, "same", "one").await;
    let again = app.message(&token, thread, "same", "one, resent").await;
    assert_eq!(first, again);
    // The socket answers the same seq too.
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::SendMessage(SendMessage {
        thread_id: thread,
        client_msg_id: "same".to_owned(),
        text: "one".to_owned(),
        mode: None,
    }))
    .await;
    let ack = c
        .until(|m| match m {
            ServerMsg::Ack(a) => Some(a.seq),
            _ => None,
        })
        .await;
    assert_eq!(ack, first);
    let messages = app
        .event_types(thread)
        .await
        .into_iter()
        .filter(|(_, t)| t == "message.user")
        .count();
    assert_eq!(messages, 1);
}

#[tokio::test]
async fn another_users_thread_does_not_exist() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, owner) = app.user().await;
    let (_, other) = app.user().await;
    let thread = app.thread(&owner).await;
    for path in [
        format!("/v1/threads/{thread}"),
        format!("/v1/threads/{thread}/events"),
        format!("/v1/threads/{thread}/usage"),
    ] {
        let (status, body) = app.get(&other, &path).await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (404, Some("thread_not_found")),
            "{path}"
        );
    }
    let (status, body) = app
        .post(
            &other,
            &format!("/v1/threads/{thread}/messages"),
            json!({ "client_msg_id": "a", "text": "x" }),
        )
        .await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (404, Some("thread_not_found"))
    );
    let (status, _) = app
        .post(&other, &format!("/v1/threads/{thread}/abort"), json!({}))
        .await;
    assert_eq!(status, 404);
    let mut c = ClientConn::open(&app, &other).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(0),
    }))
    .await;
    match c.recv_skip_patches().await {
        ServerMsg::Error(e) => assert_eq!(e.code.as_str(), "thread_not_found"),
        other => panic!("expected error, got {other:?}"),
    }
}

/// Guarantees 1, 2, 7 and 8: concurrent appends get consecutive seqs, and
/// a subscriber that joins while they happen sees every one exactly once,
/// in order, with no gap between replay and live.
#[tokio::test]
async fn subscribing_during_appends_misses_nothing() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let total = 60;
    let writers: Vec<_> = (0..total)
        .map(|i| {
            let (http, url, token) = (
                app.http.clone(),
                app.url(&format!("/v1/threads/{thread}/messages")),
                token.clone(),
            );
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(i * 3)).await;
                let r = http
                    .post(url)
                    .bearer_auth(token)
                    .json(&json!({ "client_msg_id": format!("c-{i}"), "text": "x" }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 202);
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(40)).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(0),
    }))
    .await;
    for w in writers {
        w.await.unwrap();
    }
    let last = app.core.store.thread(thread).await.unwrap().unwrap().last_seq;
    let mut seen = Vec::new();
    let mut caught_up = None;
    let mut baseline_first = None;
    while seen.last().copied().unwrap_or(0) < last {
        match c.recv_skip_patches().await {
            ServerMsg::Baseline(_) => {
                baseline_first.get_or_insert(seen.is_empty());
            }
            ServerMsg::Event(e) => seen.push(e.event.seq),
            ServerMsg::CaughtUp(cu) => caught_up = Some(cu.seq),
            _ => {}
        }
    }
    // When the subscription is served after the last append (a busy
    // machine), the replay holds every event and `caught_up` follows it.
    while caught_up.is_none() {
        match c.recv_skip_patches().await {
            ServerMsg::Event(e) => seen.push(e.event.seq),
            ServerMsg::CaughtUp(cu) => caught_up = Some(cu.seq),
            _ => {}
        }
    }
    assert_eq!(baseline_first, Some(true));
    let expected: Vec<i64> = (1..=last).collect();
    assert_eq!(seen, expected, "every event once, in order");
    let cu = caught_up.expect("caught_up sent");
    assert!(cu >= 1 && cu <= last);
    // Exactly `total` messages (plus thread.created and state changes).
    let messages = app
        .event_types(thread)
        .await
        .into_iter()
        .filter(|(_, t)| t == "message.user")
        .count();
    assert_eq!(messages, total as usize);
}

/// A thread the hub has forgotten: `caught_up` waits until a commit already
/// in the database has been published.
#[tokio::test]
async fn caught_up_waits_for_a_commit_not_yet_published() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    // Nobody watches the thread, so the hub forgets it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (release, gate) = tokio::sync::oneshot::channel::<()>();
    let core = app.core.clone();
    let commit = tokio::spawn(async move {
        core.commit(thread, move |store| async move {
            let notice = EventData::Notice(Notice {
                level: NoticeLevel::Info,
                code: "extension_notify".into(),
                message: "n".to_owned(),
            });
            let committed = store
                .append_control(thread, &[NewEvent::control(None, &notice).unwrap()])
                .await?;
            // In the database, not yet published.
            let _ = gate.await;
            Ok((committed.events[0].seq, committed))
        })
        .await
        .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(0),
    }))
    .await;
    let early = tokio::time::timeout(Duration::from_millis(400), async {
        loop {
            if let ServerMsg::CaughtUp(cu) = c.recv_skip_patches().await {
                return cu.seq;
            }
        }
    })
    .await;
    assert!(
        early.is_err(),
        "caught_up at {early:?} before the commit was published"
    );
    release.send(()).unwrap();
    let last = commit.await.unwrap();
    let mut seen = Vec::new();
    let caught_up = loop {
        match c.recv_skip_patches().await {
            ServerMsg::Event(e) => seen.push(e.event.seq),
            ServerMsg::CaughtUp(cu) => break cu.seq,
            _ => {}
        }
    };
    assert_eq!(caught_up, last);
    assert_eq!(seen, (1..=last).collect::<Vec<_>>());
}

#[tokio::test]
async fn more_than_2000_missing_events_get_resync() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let notice = EventData::Notice(Notice {
        level: NoticeLevel::Info,
        code: "extension_notify".into(),
        message: "n".to_owned(),
    });
    let events: Vec<NewEvent> = (0..2001)
        .map(|_| NewEvent::control(None, &notice).unwrap())
        .collect();
    app.core.store.append_control(thread, &events).await.unwrap();
    let last = app.core.store.thread(thread).await.unwrap().unwrap().last_seq;
    assert_eq!(last, 2002);
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(1),
    }))
    .await;
    match c.recv_skip_patches().await {
        ServerMsg::Resync(r) => assert_eq!((r.thread_id, r.last_seq), (thread, last)),
        other => panic!("expected resync, got {other:?}"),
    }
    // Exactly 2000 missing is replayed.
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(2),
    }))
    .await;
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::Baseline(_)));
    let mut n = 0;
    loop {
        match c.recv_skip_patches().await {
            ServerMsg::Event(_) => n += 1,
            ServerMsg::CaughtUp(cu) => {
                assert_eq!(cu.seq, last);
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(n, 2000);
    // Without after_seq nothing is replayed.
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::Baseline(_)));
    match c.recv_skip_patches().await {
        ServerMsg::CaughtUp(cu) => assert_eq!(cu.seq, last),
        other => panic!("expected caught_up, got {other:?}"),
    }
}

/// Guarantees 9 and 10: deltas only for started items, after caught_up,
/// flushed before item.completed and dropped after; the snapshot holds the
/// text so far.
#[tokio::test]
async fn deltas_are_gated_and_caught_up_carries_the_text() {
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
    let turn = Uuid::new_v4();
    d.event(turn_started(1, turn, &[input])).await.unwrap();
    let delta = |item: &str, offset: u64, text: &str| {
        DaemonToControl::Delta(DaemonDelta {
            item_id: item.to_owned(),
            kind: "text".into(),
            offset,
            text: text.to_owned(),
        })
    };
    // A delta for an item not started is dropped.
    d.send(&delta("it_1", 0, "early")).await;
    d.event(item(2, "item.started", turn, "it_1", "")).await.unwrap();
    d.send(&delta("it_1", 0, "Hello")).await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::Baseline(_)));
    match c.recv_skip_patches().await {
        ServerMsg::CaughtUp(cu) => {
            assert_eq!(cu.open_items.len(), 1);
            let open = &cu.open_items[0];
            assert_eq!(
                (open.item_id.as_str(), open.text.as_str(), open.text_offset),
                ("it_1", "Hello", 0)
            );
            assert_eq!(open.kind.as_str(), "text");
        }
        other => panic!("expected caught_up, got {other:?}"),
    }
    d.send(&delta("it_1", 5, " world")).await;
    match c.recv_skip_patches().await {
        ServerMsg::Delta(x) => assert_eq!(
            (x.item_id.as_str(), x.offset, x.text.as_str()),
            ("it_1", 5, " world")
        ),
        other => panic!("expected delta, got {other:?}"),
    }
    // A pending delta goes out before item.completed; later ones never.
    d.send(&delta("it_1", 11, "!")).await;
    d.event(item(3, "item.completed", turn, "it_1", "Hello world!"))
        .await
        .unwrap();
    d.send(&delta("it_1", 12, "late")).await;
    let mut order = Vec::new();
    loop {
        match c.recv_skip_patches().await {
            ServerMsg::Delta(x) => order.push(format!("delta:{}", x.text)),
            ServerMsg::Event(e) => {
                order.push(e.event.event_type.clone());
                if e.event.event_type == "item.completed" {
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(order, vec!["delta:!".to_owned(), "item.completed".to_owned()]);
    // Nothing more arrives for the item.
    let more = tokio::time::timeout(Duration::from_millis(300), c.read()).await;
    if let Ok(Read::Msg(ServerMsg::Delta(x))) = more {
        panic!("delta after item.completed: {x:?}");
    }
}

#[tokio::test]
async fn a_client_that_falls_behind_is_closed_with_4408() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.client_queue = 8).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::Baseline(_)));
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::CaughtUp(_)));
    // Far more events in one publish than the socket may have queued.
    let notice = EventData::Notice(Notice {
        level: NoticeLevel::Info,
        code: "extension_notify".into(),
        message: "n".to_owned(),
    });
    let events: Vec<NewEvent> = (0..200)
        .map(|_| NewEvent::control(None, &notice).unwrap())
        .collect();
    app.core
        .commit_events(thread, move |store| async move {
            store.append_control(thread, &events).await
        })
        .await
        .unwrap();
    assert_eq!(c.closed().await, close::TOO_SLOW);
}

#[tokio::test]
async fn client_socket_close_codes_and_ops() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let (_, other) = app.user().await;
    // No token: 4401. No device: 4400.
    let mut c = ClientConn::connect(&app, None, Some(Uuid::new_v4())).await;
    assert_eq!(c.closed().await, close::UNAUTHORIZED);
    let mut c = ClientConn::connect(&app, Some(&token), None).await;
    assert_eq!(c.closed().await, close::BAD_REQUEST);
    // An expired token: 4401.
    let expired = app.jwks.token_for(Uuid::new_v4(), -120);
    let mut c = ClientConn::connect(&app, Some(&expired), Some(Uuid::new_v4())).await;
    assert_eq!(c.closed().await, close::UNAUTHORIZED);
    // The same device twice: the first is replaced.
    let device = Uuid::new_v4();
    let mut first = ClientConn::connect(&app, Some(&token), Some(device)).await;
    assert!(matches!(first.recv().await, ServerMsg::Ready(_)));
    let mut second = ClientConn::connect(&app, Some(&token), Some(device)).await;
    assert!(matches!(second.recv().await, ServerMsg::Ready(_)));
    assert_eq!(first.closed().await, close::REPLACED);
    // ping, term.*, unknown ops, bad ops.
    second
        .send_json(json!({ "op": "ping", "t": { "k": [1, 2] } }))
        .await;
    match second.recv_skip_patches().await {
        ServerMsg::Pong(p) => assert_eq!(p.t, Some(json!({ "k": [1, 2] }))),
        other => panic!("expected pong, got {other:?}"),
    }
    second.send_json(json!({ "op": "some.future.op" })).await;
    second
        .send_json(
            json!({ "op": "term.open", "thread_id": Uuid::new_v4(), "cols": 80, "rows": 24, "req_id": "r1" }),
        )
        .await;
    match second.recv_skip_patches().await {
        ServerMsg::Error(e) => assert_eq!(e.reference.as_deref(), Some("r1")),
        other => panic!("expected error, got {other:?}"),
    }
    second
        .send_json(json!({ "op": "subscribe", "thread_id": 7 }))
        .await;
    match second.recv_skip_patches().await {
        ServerMsg::Error(e) => assert_eq!(e.code.as_str(), "invalid_request"),
        other => panic!("expected error, got {other:?}"),
    }
    // auth with a fresh token of the same user is fine.
    let fresh = app.jwks.token_for(user, 7200);
    second.send_json(json!({ "op": "auth", "token": fresh })).await;
    assert!(matches!(second.recv_skip_patches().await, ServerMsg::AuthOk(_)));
    // auth as someone else closes with 4401.
    second.send_json(json!({ "op": "auth", "token": other })).await;
    assert_eq!(second.closed().await, close::UNAUTHORIZED);
}

#[tokio::test]
async fn thread_patches_reach_every_socket_of_the_user() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let mut c = ClientConn::open(&app, &token).await;
    let thread = app.thread(&token).await;
    let patched = c
        .until(|m| match m {
            ServerMsg::ThreadPatch(p) => serde_json::to_value(p).ok(),
            _ => None,
        })
        .await;
    assert_eq!(patched["thread"]["id"], thread.to_string());
}

/// Events that move only a thread's log share its patches (client-protocol.md,
/// The thread list): fewer patches than events, each newer than the one
/// before, and the last says where the thread is.
#[tokio::test]
async fn a_run_of_events_shares_thread_patches_and_the_last_is_current() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.delta_flush_interval = Duration::from_millis(500)).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut daemon, _) = app.running_daemon(&token, thread).await;
    let turn = Uuid::new_v4();
    let input = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .last_input_seq;
    daemon.event(turn_started(1, turn, &[input])).await.unwrap();
    let mut c = ClientConn::open(&app, &token).await;
    for n in 2..=41 {
        daemon
            .event(item(n, "item.started", turn, &format!("it-{n}"), ""))
            .await
            .unwrap();
    }
    let stored = app.core.store.thread(thread).await.unwrap().unwrap();
    let mut revs = Vec::new();
    let last = c
        .until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread }) => {
                revs.push(thread.rev);
                (thread.last_seq == stored.last_seq).then(|| thread.clone())
            }
            _ => None,
        })
        .await;
    // As written: a message's times have milliseconds, a row's microseconds.
    let written = |thread: &Thread| serde_json::to_value(thread).unwrap();
    assert_eq!(written(&last), written(&stored.to_api()));
    assert!(revs.is_sorted_by(|a, b| a < b), "{revs:?}");
    assert!(revs.len() < 40, "{} patches for 40 events", revs.len());
}

/// A patch that waits is dropped when a newer one, or the thread's end,
/// goes before it.
#[tokio::test]
async fn a_patch_that_waits_never_follows_a_newer_one_or_the_threads_end() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.delta_flush_interval = Duration::from_secs(3600)).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut old = app.core.store.thread(thread).await.unwrap().unwrap();
    old.rev += 100;
    let hub = &app.core.hub;
    let mut c = ClientConn::open(&app, &token).await;
    // The first flush goes at once; the ones below are this test's.
    hub.thread_patch_soon(&old);
    // The thread's own patches, of its wake, are far below these revisions.
    let mut sent = async |rev: i64| {
        c.until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread }) => {
                Some(thread.rev).filter(|rev| *rev >= 100)
            }
            ServerMsg::ThreadPatch(ThreadPatch::Deleted { rev, .. }) => Some(-rev),
            _ => None,
        })
        .await
            == rev
    };
    assert!(sent(old.rev).await);

    let mut newer = old.clone();
    old.rev += 1;
    newer.rev += 2;
    hub.thread_patch_soon(&old);
    hub.thread_patch(&newer);
    hub.flush();
    assert!(sent(newer.rev).await);

    newer.rev += 1;
    hub.thread_patch_soon(&newer);
    hub.thread_deleted(thread, user, newer.rev + 1);
    hub.flush();
    assert!(sent(-(newer.rev + 1)).await);
    // Whatever is sent next is the next thing the socket hears.
    newer.rev += 10;
    hub.thread_patch(&newer);
    assert!(sent(newer.rev).await);
}

/// `ready` is a socket's first message even while the user's threads change
/// (client-protocol.md, Opening, step 1): a socket is registered for
/// `thread.patch` only once `ready` is queued.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ready_comes_first_while_threads_change() {
    let db = need_db!();
    let app = std::sync::Arc::new(TestApp::start(db).await);
    let (_, token) = app.user().await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut storm = Vec::new();
    for _ in 0..3 {
        let (app, token, stop) = (app.clone(), token.clone(), stop.clone());
        storm.push(tokio::spawn(async move {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                app.thread(&token).await;
            }
        }));
    }
    for _ in 0..150 {
        let mut c = ClientConn::connect(&app, Some(&token), Some(Uuid::new_v4())).await;
        match c.recv().await {
            ServerMsg::Ready(_) => {}
            other => panic!("the first message is not ready: {other:?}"),
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for task in storm {
        task.await.expect("the thread storm");
    }
}

#[tokio::test]
async fn shutdown_closes_client_sockets_with_1012() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let mut c = ClientConn::open(&app, &token).await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    nanode_control::app::shutdown(&app.core).await;
    assert_eq!(c.closed().await, close::SERVER_RESTART);
    assert_eq!(d.closed().await, 1012);
}

/// H1: a valid token is not enough. Only the users the operator lists (by
/// id, or by email without regard to case) get in; anyone else gets 403
/// `not_allowed` on every route and 4403 on the socket, and nothing is
/// stored for them. An anonymous sign-in is refused even when listed, and
/// also by `*`.
#[tokio::test]
async fn only_the_listed_users_may_use_the_service() {
    use nanode_control::auth::AllowedUsers;
    let db = need_db!();
    let listed_id = Uuid::new_v4();
    let allowed = AllowedUsers::parse(&format!("Owner@Example.test, {listed_id}")).unwrap();
    let app = TestApp::start_full(db, |_| {}, |c| c.auth.allowed_users = allowed, None).await;
    let by_id = app
        .jwks
        .token_with(listed_id, json!({"email": "", "is_anonymous": false}));
    let by_email_user = Uuid::new_v4();
    let by_email = app.jwks.token_with(
        by_email_user,
        json!({"email": "owner@EXAMPLE.test", "is_anonymous": false}),
    );
    let stranger = Uuid::new_v4();
    let unlisted = app.jwks.token_with(
        stranger,
        json!({"email": "someone@example.test", "is_anonymous": false}),
    );
    let anonymous = app
        .jwks
        .token_with(listed_id, json!({"email": "", "is_anonymous": true}));

    for token in [&by_id, &by_email] {
        let (status, body) = app.get(token, "/v1/me").await;
        assert_eq!(status, 200, "{body}");
    }
    for token in [&unlisted, &anonymous] {
        for (status, body) in [
            app.get(token, "/v1/me").await,
            app.get(token, "/v1/threads").await,
            app.post(token, "/v1/threads", json!({})).await,
            app.delete(token, "/v1/me").await,
        ] {
            assert_eq!(
                (status, body["error"]["code"].as_str()),
                (403, Some("not_allowed")),
                "{body}"
            );
        }
        let mut socket = ClientConn::connect(&app, Some(token), Some(Uuid::new_v4())).await;
        assert_eq!(socket.closed().await, close::NOT_ALLOWED);
    }
    // Nothing was stored for the stranger: no settings, and `DELETE
    // /v1/me` (which has its own extractor) wrote no account deletion.
    for table in ["user_settings", "account_deletions"] {
        let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select count(*) from {table} where user_id = $1"
        )))
        .bind(stranger)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
        assert_eq!(rows, 0, "{table}");
    }
    // The request limit never gave them a bucket of their own.
    assert_eq!(app.core.requests.users.len(), 2, "the two listed users only");

    // `*` lets in anyone who can sign in, but never an anonymous sign-in.
    let db = need_db!();
    let app = TestApp::start(db).await;
    let anyone = app.jwks.token_with(
        Uuid::new_v4(),
        json!({"email": "anyone@example.test", "is_anonymous": false}),
    );
    assert_eq!(app.get(&anyone, "/v1/me").await.0, 200);
    let anonymous = app.jwks.token_with(Uuid::new_v4(), json!({"is_anonymous": true}));
    let (status, body) = app.get(&anonymous, "/v1/me").await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (403, Some("not_allowed"))
    );
}

/// H1: the request limit counts a user who may not use the service by
/// address, as it counts a request without a valid token, so a list of
/// strangers' tokens does not buy anyone a bucket of their own.
#[tokio::test]
async fn a_user_who_is_not_allowed_draws_on_the_address_limit() {
    use nanode_control::auth::AllowedUsers;
    let db = need_db!();
    let allowed = AllowedUsers::parse("owner@example.test").unwrap();
    let app = TestApp::start_full(
        db,
        |t| {
            t.address_requests_per_sec = 1;
            t.address_request_burst = 3;
        },
        |c| c.auth.allowed_users = allowed,
        None,
    )
    .await;
    for _ in 0..3 {
        let stranger = app.jwks.token_with(
            Uuid::new_v4(),
            json!({"email": "someone@example.test", "is_anonymous": false}),
        );
        assert_eq!(app.get(&stranger, "/v1/me").await.0, 403);
    }
    let stranger = app.jwks.token_with(Uuid::new_v4(), json!({"is_anonymous": true}));
    let (status, body) = app.get(&stranger, "/v1/me").await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (429, Some("rate_limited"))
    );
    // The same bucket as a request without a token.
    assert_eq!(app.get("not-a-token", "/v1/me").await.0, 429);
    assert_eq!(app.core.requests.users.len(), 0);
    // A listed user has their own.
    let owner = app.jwks.token_with(
        Uuid::new_v4(),
        json!({"email": "owner@example.test", "is_anonymous": false}),
    );
    assert_eq!(app.get(&owner, "/v1/me").await.0, 200);
}
