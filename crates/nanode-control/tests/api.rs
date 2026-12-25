//! The HTTP API and the request limit (client-protocol.md, Request limit)
//! against real Postgres.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{CRON_SECRET, ClientConn, DaemonConn, TestApp};
use nanode_proto::client::{ClientOp, Ping, SendMessage, ServerMsg, Subscribe, close};
use serde_json::{Value, json};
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
    // Deleting a thread that does not exist.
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
    app.reaped(thread).await;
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

// ---- The request limit ---------------------------------------------------------

#[tokio::test]
async fn over_the_limit_is_429_with_retry_after_and_admitted_after_that_long() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.user_requests_per_sec = 1;
        t.user_request_burst = 3;
    })
    .await;
    let (_, token) = app.user().await;
    let (_, other) = app.user().await;
    for _ in 0..3 {
        assert_eq!(app.get(&token, "/v1/me").await.0, 200);
    }
    let r = app
        .http
        .get(app.url("/v1/me"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 429);
    let wait: u64 = r.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert_eq!(wait, 1);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["error"]["code"], "rate_limited");
    // Another user is not held back.
    assert_eq!(app.get(&other, "/v1/me").await.0, 200);
    // Not limited this way: the health check and the cron routes.
    for _ in 0..5 {
        assert_eq!(app.get(&token, "/healthz").await.0, 200);
        assert_eq!(app.cron("tick", Some(CRON_SECRET)).await.0, 202);
    }
    tokio::time::sleep(Duration::from_secs(wait)).await;
    assert_eq!(app.get(&token, "/v1/me").await.0, 200);
}

#[tokio::test]
async fn messages_on_an_open_socket_draw_from_the_users_limit() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.user_requests_per_sec = 1;
        t.user_request_burst = 3;
    })
    .await;
    let (_, token) = app.user().await;
    // The upgrade is one; two pings make three.
    let mut socket = ClientConn::open(&app, &token).await;
    for n in 0..2 {
        socket.send(&ClientOp::Ping(Ping { t: Some(json!(n)) })).await;
        assert!(matches!(socket.recv().await, ServerMsg::Pong(_)));
    }
    socket.send(&ClientOp::Ping(Ping { t: Some(json!(9)) })).await;
    match socket.recv().await {
        ServerMsg::Error(e) => assert_eq!(e.code.as_str(), "rate_limited"),
        other => panic!("expected rate_limited, got {other:?}"),
    }
    // Answered, not closed: after a second the next one is done.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    socket.send(&ClientOp::Ping(Ping { t: Some(json!(10)) })).await;
    assert!(matches!(socket.recv().await, ServerMsg::Pong(_)));
}

#[tokio::test]
async fn with_no_trusted_proxy_a_forged_forwarded_for_does_not_dodge_the_address_limit() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.address_requests_per_sec = 1;
        t.address_request_burst = 3;
    })
    .await;
    let forged = |n: u32| {
        app.http
            .get(app.url("/v1/me"))
            .header("x-forwarded-for", format!("198.51.100.{n}"))
            .send()
    };
    for n in 0..3 {
        assert_eq!(forged(n).await.unwrap().status().as_u16(), 401);
    }
    let r = forged(3).await.unwrap();
    assert_eq!(r.status().as_u16(), 429);
    assert!(r.headers().contains_key("retry-after"));
    // A wrong token counts by address too.
    let r = app
        .http
        .get(app.url("/v1/me"))
        .bearer_auth("not-a-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 429);
    // What a thread's machine calls is not limited: the daemon's socket.
    for _ in 0..5 {
        assert_eq!(
            DaemonConn::connect(&app, None).await.err(),
            Some(nanode_proto::daemon::close::UNAUTHORIZED)
        );
    }
}

#[tokio::test]
async fn behind_a_trusted_proxy_the_forwarded_address_is_limited() {
    let db = need_db!();
    let app = TestApp::start_full(
        db,
        |t| {
            t.address_requests_per_sec = 1;
            t.address_request_burst = 3;
        },
        |c| c.trusted_proxy_hops = 1,
        None,
    )
    .await;
    let from = |client: &str| {
        app.http
            .get(app.url("/v1/me"))
            .header("x-forwarded-for", format!("203.0.113.1, {client}"))
            .send()
    };
    // Each client its own bucket; the forged entry on the left is not read.
    for n in 0..6 {
        let client = format!("198.51.100.{n}");
        assert_eq!(from(&client).await.unwrap().status().as_u16(), 401);
    }
    for _ in 0..3 {
        assert_eq!(from("192.0.2.1").await.unwrap().status().as_u16(), 401);
    }
    assert_eq!(from("192.0.2.1").await.unwrap().status().as_u16(), 429);
    let counted = AtomicUsize::new(app.core.requests.addresses.len());
    assert!(counted.load(Ordering::SeqCst) >= 7);
}
