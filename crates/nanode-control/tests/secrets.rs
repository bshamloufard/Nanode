//! The secrets API, the sealing of values, `secrets.list` for a daemon and
//! `secrets.changed` (client-protocol.md and daemon-protocol.md, Secrets).
//! Keys and values are made at run time.

mod common;

use std::time::Duration;

use common::*;
use nanode_control::secrets::{KEY_BYTES, KeyRing};
use nanode_proto::Empty;
use nanode_proto::daemon::{ControlToDaemon, DaemonCall, DaemonRequest, DaemonToControl, Response};
use serde_json::{Value, json};
use uuid::Uuid;

fn random_key() -> [u8; KEY_BYTES] {
    let mut key = [0u8; KEY_BYTES];
    aws_lc_rs::rand::fill(&mut key).unwrap();
    key
}

/// A value made at run time, distinct enough to search for.
fn value() -> String {
    format!("val-{}", Uuid::new_v4().simple())
}

async fn start(db: TestDb, keys: Vec<(i32, [u8; KEY_BYTES])>) -> TestApp {
    TestApp::start_full(
        db,
        |_| {},
        move |c| c.secrets_keys = Some(KeyRing::new(keys).unwrap()),
        None,
    )
    .await
}

async fn put(app: &TestApp, token: &str, name: &str, value: &str) -> (u16, Value) {
    let r = app
        .http
        .put(app.url(&format!("/v1/secrets/{name}")))
        .bearer_auth(token)
        .json(&json!({ "value": value }))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or(Value::Null))
}

async fn names(app: &TestApp, token: &str) -> Vec<String> {
    let (status, body) = app.get(token, "/v1/secrets").await;
    assert_eq!(status, 200, "{body}");
    body["secrets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Ask for `secrets.list` as the daemon does, under `key`.
async fn daemon_list(d: &mut DaemonConn, id: u64, key: &str) -> Response {
    d.send(&DaemonToControl::Req(DaemonRequest {
        id,
        key: key.to_owned(),
        call: DaemonCall::SecretsList(Empty {}),
    }))
    .await;
    d.until(|m| match m {
        ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
        _ => None,
    })
    .await
}

fn listed(res: &Response) -> Vec<(String, String)> {
    assert!(res.ok, "{:?}", res.error);
    let mut out: Vec<(String, String)> = res.result.as_ref().unwrap()["secrets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["name"].as_str().unwrap().to_owned(),
                s["value"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn set_list_overwrite_delete_and_the_row_is_not_the_value() {
    let log = capture_log();
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (user, token) = app.user();
    let (first, second) = (value(), value());

    assert_eq!(put(&app, &token, "NPM_TOKEN", &first).await.0, 204);
    let (status, body) = app.get(&token, "/v1/secrets").await;
    assert_eq!(status, 200);
    assert_eq!(body["secrets"][0]["name"], "NPM_TOKEN");
    assert!(body["secrets"][0]["updated_at"].is_string());
    assert!(!body.to_string().contains(&first), "a list shows no value");

    let (ciphertext, nonce, version): (Vec<u8>, Vec<u8>, i32) =
        sqlx::query_as("SELECT ciphertext, nonce, key_version FROM user_secrets WHERE user_id = $1")
            .bind(user)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(version, 1);
    assert_eq!(nonce.len(), 12);
    assert_eq!(ciphertext.len(), first.len() + 16);
    assert!(
        !ciphertext.windows(first.len()).any(|w| w == first.as_bytes()),
        "the row holds the value"
    );

    // Overwrite: one row, a new nonce, the new value.
    assert_eq!(put(&app, &token, "NPM_TOKEN", &second).await.0, 204);
    let nonces: Vec<Vec<u8>> = sqlx::query_scalar("SELECT nonce FROM user_secrets WHERE user_id = $1")
        .bind(user)
        .fetch_all(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(nonces.len(), 1);
    assert_ne!(nonces[0], nonce, "a nonce is made for each write");
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let res = daemon_list(&mut d, 1, "sl-1").await;
    assert_eq!(listed(&res), [("NPM_TOKEN".to_owned(), second.clone())]);

    assert_eq!(app.delete(&token, "/v1/secrets/NPM_TOKEN").await.0, 204);
    assert!(names(&app, &token).await.is_empty());
    // Deleting what is not there is fine.
    assert_eq!(app.delete(&token, "/v1/secrets/NPM_TOKEN").await.0, 204);
    let res = daemon_list(&mut d, 2, "sl-2").await;
    assert!(listed(&res).is_empty());

    for v in [&first, &second] {
        assert!(!log.contains(v), "a value reached the log");
        assert!(rows_holding(&app.db.pool, v).await.is_empty());
    }
}

#[tokio::test]
async fn names_sizes_and_counts_are_checked() {
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (_, token) = app.user();
    let v = value();
    for bad in ["lower", "1ABC", "A-B", "", &"A".repeat(65)] {
        let (status, body) = put(&app, &token, bad, &v).await;
        // An empty name is no route at all.
        if bad.is_empty() {
            assert!(status == 404 || status == 405, "{status}");
            continue;
        }
        assert_eq!(status, 400, "{bad}: {body}");
        assert_eq!(body["error"]["code"], "invalid_request");
    }
    for reserved in [
        "PATH",
        "HOME",
        "USER",
        "SHELL",
        "TERM",
        "NANODE_X",
        "PI_HOME",
        "LD_PRELOAD",
    ] {
        let (status, body) = put(&app, &token, reserved, &v).await;
        assert_eq!(status, 400, "{reserved}: {body}");
    }
    assert_eq!(put(&app, &token, &"A".repeat(64), &v).await.0, 204);
    assert_eq!(put(&app, &token, "_X9", &v).await.0, 204);

    assert_eq!(put(&app, &token, "BIG", &"x".repeat(64 * 1024)).await.0, 204);
    let (status, body) = put(&app, &token, "BIG", &"x".repeat(64 * 1024 + 1)).await;
    assert_eq!(status, 413, "{body}");
    assert_eq!(body["error"]["code"], "payload_too_large");
    let (status, body) = put(&app, &token, "EMPTY", "").await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = put(&app, &token, "NUL", "a\0b").await;
    assert_eq!(status, 400, "{body}");
    let (status, _) = app
        .http
        .put(app.url("/v1/secrets/NOVALUE"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .map(|r| (r.status().as_u16(), ()))
        .unwrap();
    assert_eq!(status, 400);

    // Up to 100; the 101st is refused; a 100th may still be replaced.
    let have = names(&app, &token).await.len();
    for i in have..100 {
        assert_eq!(put(&app, &token, &format!("S_{i}"), "v").await.0, 204, "{i}");
    }
    let (status, body) = put(&app, &token, "ONE_MORE", "v").await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");
    assert_eq!(put(&app, &token, "S_99", "w").await.0, 204);
    assert_eq!(names(&app, &token).await.len(), 100);

    // Another user's count is their own.
    let (_, other) = app.user();
    assert_eq!(put(&app, &other, "ONE_MORE", "v").await.0, 204);
}

#[tokio::test]
async fn a_users_values_together_hold_at_most_256_kib() {
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (_, token) = app.user();
    let full = "x".repeat(64 * 1024);
    for i in 0..4 {
        assert_eq!(put(&app, &token, &format!("BIG_{i}"), &full).await.0, 204, "{i}");
    }
    // 256 KiB held: one more byte under any new name is refused.
    let (status, body) = put(&app, &token, "ONE_MORE", "v").await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");
    assert!(!names(&app, &token).await.contains(&"ONE_MORE".to_owned()));
    // Replacing a value counts the new size instead of the old.
    assert_eq!(put(&app, &token, "BIG_0", &full).await.0, 204);
    assert_eq!(put(&app, &token, "BIG_0", "small").await.0, 204);
    assert_eq!(put(&app, &token, "ONE_MORE", "v").await.0, 204);
    let (status, _) = put(&app, &token, "BIG_0", &full).await;
    assert_eq!(status, 400, "5 bytes over");
    // Concurrent writes cannot pass the total together.
    let (_, other) = app.user();
    for i in 0..3 {
        assert_eq!(put(&app, &other, &format!("BIG_{i}"), &full).await.0, 204);
    }
    let writes = (0..6).map(|i| {
        let (app, other, full) = (&app, &other, &full);
        async move { put(app, other, &format!("NEW_{i}"), full).await.0 }
    });
    let statuses = futures_util::future::join_all(writes).await;
    assert_eq!(statuses.iter().filter(|s| **s == 204).count(), 1, "{statuses:?}");
}

#[tokio::test]
async fn the_count_holds_under_concurrent_writes() {
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (_, token) = app.user();
    for i in 0..95 {
        assert_eq!(put(&app, &token, &format!("S_{i}"), "v").await.0, 204);
    }
    let writes = (0..20).map(|i| {
        let (app, token) = (&app, &token);
        async move { put(app, token, &format!("NEW_{i}"), "v").await.0 }
    });
    let statuses = futures_util::future::join_all(writes).await;
    assert_eq!(statuses.iter().filter(|s| **s == 204).count(), 5, "{statuses:?}");
    assert_eq!(names(&app, &token).await.len(), 100);
}

#[tokio::test]
async fn with_no_key_the_routes_are_unavailable_and_daemons_get_none() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user();
    let (status, body) = app.get(&token, "/v1/secrets").await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["error"]["code"], "unavailable");
    assert_eq!(put(&app, &token, "NPM_TOKEN", "v").await.0, 503);
    assert_eq!(app.delete(&token, "/v1/secrets/NPM_TOKEN").await.0, 503);
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let res = daemon_list(&mut d, 1, "sl-1").await;
    assert!(listed(&res).is_empty());
    // Without a token, still 401 first.
    let r = app.http.get(app.url("/v1/secrets")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 401);
}

#[tokio::test]
async fn a_row_moved_to_another_user_or_name_does_not_open() {
    let log = capture_log();
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (alice, alice_token) = app.user();
    let (bob, bob_token) = app.user();
    let secret = value();
    // Made at run time, so only the service's log can hold it.
    let moved = format!("MOVED_{}", Uuid::new_v4().simple().to_string().to_uppercase());
    assert_eq!(put(&app, &alice_token, "API_KEY", &secret).await.0, 204);
    // Bob exists (his settings row and auth user).
    assert!(names(&app, &bob_token).await.is_empty());
    sqlx::query(
        "INSERT INTO user_secrets (user_id, name, ciphertext, nonce, key_version)
         SELECT $2, name, ciphertext, nonce, key_version FROM user_secrets WHERE user_id = $1",
    )
    .bind(alice)
    .bind(bob)
    .execute(&app.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO user_secrets (user_id, name, ciphertext, nonce, key_version)
         SELECT user_id, $2, ciphertext, nonce, key_version FROM user_secrets WHERE user_id = $1",
    )
    .bind(alice)
    .bind(&moved)
    .execute(&app.db.pool)
    .await
    .unwrap();

    let bob_thread = app.thread(&bob_token).await;
    let (mut bd, _) = app.running_daemon(&bob_token, bob_thread).await;
    assert!(listed(&daemon_list(&mut bd, 1, "sl-1").await).is_empty());

    let alice_thread = app.thread(&alice_token).await;
    let (mut ad, _) = app.running_daemon(&alice_token, alice_thread).await;
    assert_eq!(
        listed(&daemon_list(&mut ad, 1, "sl-1").await),
        [("API_KEY".to_owned(), secret.clone())]
    );
    // Logged by name, never by value.
    assert!(log.contains(&moved));
    assert!(!log.contains(&secret));
}

#[tokio::test]
async fn at_start_the_secrets_no_key_opens_are_counted_in_the_log() {
    let log = capture_log();
    let db = need_db!();
    let (k1, k2) = (random_key(), random_key());
    let app = start(db, vec![(1, k1)]).await;
    let (user, token) = app.user();
    // Seven, a count no other test of this file leaves unopened.
    for i in 0..7 {
        assert_eq!(put(&app, &token, &format!("S_{i}"), &value()).await.0, 204);
    }
    // Restarted with version 1 replaced by another key under version 2:
    // all seven open with no key, and the names are still listed.
    let TestApp { db, core, .. } = app;
    core.shutdown.cancel();
    let app = start(db, vec![(2, k2)]).await;
    let token = app.jwks.token(user);
    assert_eq!(names(&app, &token).await.len(), 7);
    let said = "7 stored secrets open with no key";
    let seen = tokio::time::timeout(Duration::from_secs(10), async {
        while !log.contains(said) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(seen.is_ok(), "the start did not count them");
}

#[tokio::test]
async fn keys_rotate_and_a_wrong_key_fails_closed() {
    let log = capture_log();
    let db = need_db!();
    let (k1, k2) = (random_key(), random_key());
    let app = start(db, vec![(1, k1)]).await;
    let (user, token) = app.user();
    let (one, two) = (value(), value());
    assert_eq!(put(&app, &token, "ONE", &one).await.0, 204);

    // Restart with version 2 added.
    let TestApp { db, core, .. } = app;
    core.shutdown.cancel();
    let app = start(db, vec![(1, k1), (2, k2)]).await;
    let token = app.jwks.token(user);
    assert_eq!(put(&app, &token, "TWO", &two).await.0, 204);
    let versions: Vec<(String, i32)> =
        sqlx::query_as("SELECT name, key_version FROM user_secrets WHERE user_id = $1 ORDER BY name")
            .bind(user)
            .fetch_all(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(versions, [("ONE".to_owned(), 1), ("TWO".to_owned(), 2)]);
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    assert_eq!(
        listed(&daemon_list(&mut d, 1, "sl-1").await),
        [("ONE".to_owned(), one.clone()), ("TWO".to_owned(), two.clone())]
    );
    // Writing ONE again moves it to version 2.
    assert_eq!(put(&app, &token, "ONE", &one).await.0, 204);
    let version: i32 =
        sqlx::query_scalar("SELECT key_version FROM user_secrets WHERE user_id = $1 AND name = 'ONE'")
            .bind(user)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(version, 2);
    drop(d);

    // A ring whose version 2 is another key opens nothing it sealed, and
    // one without version 2 cannot open the rows at all.
    let TestApp { db, core, .. } = app;
    core.shutdown.cancel();
    let app = start(db, vec![(1, k1), (2, random_key())]).await;
    let token = app.jwks.token(user);
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    assert!(listed(&daemon_list(&mut d, 1, "sl-1").await).is_empty());
    drop(d);
    let TestApp { db, core, .. } = app;
    core.shutdown.cancel();
    let app = start(db, vec![(1, k1)]).await;
    let token = app.jwks.token(user);
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    assert!(listed(&daemon_list(&mut d, 1, "sl-1").await).is_empty());
    // The names are still listed to the user, who can set them again.
    assert_eq!(names(&app, &token).await, ["ONE", "TWO"]);
    for v in [&one, &two] {
        assert!(!log.contains(v));
    }
}

#[tokio::test]
async fn secrets_list_is_the_owners_and_is_never_stored() {
    let log = capture_log();
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (_, alice_token) = app.user();
    let (_, bob_token) = app.user();
    let (a, b) = (value(), value());
    assert_eq!(put(&app, &alice_token, "SHARED_NAME", &a).await.0, 204);
    assert_eq!(put(&app, &bob_token, "SHARED_NAME", &b).await.0, 204);
    let alice_thread = app.thread(&alice_token).await;
    let bob_thread = app.thread(&bob_token).await;
    let (mut ad, _) = app.running_daemon(&alice_token, alice_thread).await;
    let (mut bd, _) = app.running_daemon(&bob_token, bob_thread).await;

    assert_eq!(
        listed(&daemon_list(&mut ad, 1, "sl-same").await),
        [("SHARED_NAME".to_owned(), a.clone())]
    );
    assert_eq!(
        listed(&daemon_list(&mut bd, 1, "sl-same").await),
        [("SHARED_NAME".to_owned(), b.clone())]
    );
    // A repeat under the same key is answered afresh.
    let fresh = value();
    assert_eq!(put(&app, &alice_token, "SHARED_NAME", &fresh).await.0, 204);
    assert_eq!(
        listed(&daemon_list(&mut ad, 2, "sl-same").await),
        [("SHARED_NAME".to_owned(), fresh.clone())]
    );
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM daemon_requests WHERE key = 'sl-same'")
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
    for v in [&a, &b, &fresh] {
        assert!(
            rows_holding(&app.db.pool, v).await.is_empty(),
            "a value is stored"
        );
        assert!(!log.contains(v), "a value reached the log");
    }
}

#[tokio::test]
async fn secrets_changed_reaches_the_users_daemons_only() {
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (_, alice_token) = app.user();
    let (_, bob_token) = app.user();
    let (t1, t2) = (app.thread(&alice_token).await, app.thread(&alice_token).await);
    let bob_thread = app.thread(&bob_token).await;
    let (mut a1, _) = app.running_daemon(&alice_token, t1).await;
    let (mut a2, _) = app.running_daemon(&alice_token, t2).await;
    let (mut bd, _) = app.running_daemon(&bob_token, bob_thread).await;
    let changed = |m: &[ControlToDaemon]| {
        m.iter()
            .filter(|m| matches!(m, ControlToDaemon::SecretsChanged(_)))
            .count()
    };
    let quiet = Duration::from_millis(300);
    a1.drain(quiet).await;
    a2.drain(quiet).await;
    bd.drain(quiet).await;

    assert_eq!(put(&app, &alice_token, "X", "v").await.0, 204);
    assert_eq!(changed(&a1.drain(quiet).await), 1);
    assert_eq!(changed(&a2.drain(quiet).await), 1);
    assert_eq!(changed(&bd.drain(quiet).await), 0);

    // The same value again changes nothing and sends nothing.
    assert_eq!(put(&app, &alice_token, "X", "v").await.0, 204);
    assert_eq!(changed(&a1.drain(quiet).await), 0);
    assert_eq!(changed(&a2.drain(quiet).await), 0);
    assert_eq!(put(&app, &alice_token, "X", "w").await.0, 204);
    assert_eq!(changed(&a1.drain(quiet).await), 1);
    assert_eq!(changed(&a2.drain(quiet).await), 1);

    assert_eq!(app.delete(&alice_token, "/v1/secrets/X").await.0, 204);
    assert_eq!(changed(&a1.drain(quiet).await), 1);
    assert_eq!(changed(&a2.drain(quiet).await), 1);
    assert_eq!(changed(&bd.drain(quiet).await), 0);

    // Nothing changed, nothing sent; a refused write sends nothing either.
    assert_eq!(app.delete(&alice_token, "/v1/secrets/X").await.0, 204);
    assert_eq!(put(&app, &alice_token, "PATH", "v").await.0, 400);
    assert_eq!(changed(&a1.drain(quiet).await), 0);
}

#[tokio::test]
async fn deleting_the_user_removes_the_rows() {
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (user, token) = app.user();
    assert_eq!(put(&app, &token, "A", "v").await.0, 204);
    assert_eq!(put(&app, &token, "B", "v").await.0, 204);
    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(user)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM user_secrets WHERE user_id = $1")
        .bind(user)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn the_table_refuses_rows_that_are_not_sealed_values() {
    let db = need_db!();
    let app = start(db, vec![(1, random_key())]).await;
    let (user, token) = app.user();
    assert!(names(&app, &token).await.is_empty());
    for (name, ciphertext_len, nonce_len, version) in [
        ("lower", 20, 12, 1),
        ("SHORT", 16, 12, 1),
        ("NONCE", 20, 8, 1),
        ("VERSION", 20, 12, 0),
    ] {
        let r = sqlx::query(
            "INSERT INTO user_secrets (user_id, name, ciphertext, nonce, key_version) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(user)
        .bind(name)
        .bind(vec![0u8; ciphertext_len])
        .bind(vec![0u8; nonce_len])
        .bind(version)
        .execute(&app.db.pool)
        .await;
        assert!(r.is_err(), "{name} was taken");
    }
}
