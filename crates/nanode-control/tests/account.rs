//! Deleting an account (client-protocol.md, Deleting the account;
//! data-model.md, Deleting an account) and the request limit
//! (client-protocol.md, Request limit), against real Postgres.

mod common;

use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use chrono::Utc;
use common::*;
use nanode_control::account::{Carried, carry};
use nanode_control::backend::StoreBackend;
use nanode_control::config::SignInAdminConfig;
use nanode_control::objects::memory::MemoryStore;
use nanode_control::objects::{ByteStream, ListPage, ObjectError, ObjectInfo, ObjectStore};
use nanode_control::seams::{GateError, ProxyBackend};
use nanode_control::secrets::{KEY_BYTES, KeyRing};
use nanode_control::store::{FoundInstallation, FoundLink, FoundRepo};
use nanode_control::tokens::{Claims, TokenKind};
use nanode_proto::Empty;
use nanode_proto::Secret;
use nanode_proto::client::{Auth, ClientOp, Ping, ServerMsg, close};
use nanode_proto::daemon::{ControlToDaemon, DaemonCall, DaemonRequest, DaemonToControl};
use serde_json::{Value, json};
use uuid::Uuid;

// ---- A stand-in for Supabase Auth's admin API --------------------------------

/// Answers `DELETE /auth/v1/admin/users/{id}` with the status set, and
/// records each call's user id and headers. For the ids in `hang` it does
/// not answer for a minute, longer than the service waits.
#[derive(Default)]
struct Admin {
    status: AtomicU16,
    calls: Mutex<Vec<(String, HeaderMap)>>,
    hang: Mutex<Vec<String>>,
}

async fn admin_delete(
    State(admin): State<Arc<Admin>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    headers: HeaderMap,
) -> (StatusCode, axum::Json<Value>) {
    let hang = admin.hang.lock().unwrap().contains(&id);
    admin.calls.lock().unwrap().push((id, headers));
    if hang {
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    let status = StatusCode::from_u16(admin.status.load(Ordering::SeqCst)).unwrap();
    (status, axum::Json(json!({})))
}

impl Admin {
    /// Listening; its `auth_url`.
    async fn start(status: u16) -> (Arc<Self>, String) {
        let admin = Arc::new(Self {
            status: AtomicU16::new(status),
            ..Self::default()
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new()
            .route("/auth/v1/admin/users/{id}", axum::routing::delete(admin_delete))
            .with_state(admin.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (admin, format!("http://{addr}/auth/v1"))
    }

    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn calls_for(&self, user: Uuid) -> usize {
        let id = user.to_string();
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(i, _)| *i == id)
            .count()
    }
}

// ---- A bucket that misbehaves for some keys -------------------------------------

/// The test's bucket, except that a listing of `hang` never answers, and
/// every listing that covers `ghost` names it although deleting it changes
/// nothing: a store whose DELETE answers 404 for a key it keeps listing.
#[derive(Default)]
struct OddStore {
    inner: std::sync::OnceLock<Arc<MemoryStore>>,
    hang: Mutex<Option<String>>,
    ghost: Mutex<Option<String>>,
}

impl OddStore {
    fn mem(&self) -> &MemoryStore {
        self.inner.get().expect("the service's bucket")
    }
}

#[async_trait::async_trait]
impl ObjectStore for OddStore {
    async fn head(&self, key: &str) -> Result<Option<ObjectInfo>, ObjectError> {
        self.mem().head(key).await
    }

    async fn get(&self, key: &str) -> Result<ByteStream, ObjectError> {
        self.mem().get(key).await
    }

    async fn put(&self, key: &str, body: bytes::Bytes, content_type: &str) -> Result<(), ObjectError> {
        self.mem().put(key, body, content_type).await
    }

    async fn delete(&self, key: &str) -> Result<(), ObjectError> {
        if self.ghost.lock().unwrap().as_deref() == Some(key) {
            return Ok(());
        }
        self.mem().delete(key).await
    }

    async fn list(&self, prefix: &str, continuation: Option<String>) -> Result<ListPage, ObjectError> {
        // A real store answers over the network; this lets a timeout around
        // a loop of calls fire.
        tokio::task::yield_now().await;
        if self.hang.lock().unwrap().as_deref() == Some(prefix) {
            std::future::pending::<()>().await;
        }
        let mut page = self.mem().list(prefix, continuation).await?;
        let ghost = self.ghost.lock().unwrap().clone();
        if let Some(ghost) = ghost.filter(|g| g.starts_with(prefix)) {
            page.objects.insert(0, ObjectInfo { key: ghost, bytes: 1 });
        }
        Ok(page)
    }

    fn presign_get(&self, key: &str, ttl: Duration, attachment: Option<&str>) -> Result<String, ObjectError> {
        self.mem().presign_get(key, ttl, attachment)
    }

    fn presign_put(
        &self,
        key: &str,
        bytes: u64,
        content_type: Option<&str>,
        ttl: Duration,
    ) -> Result<String, ObjectError> {
        self.mem().presign_put(key, bytes, content_type, ttl)
    }
}

/// A key shaped like the new secret keys, made at run time.
fn secret_key() -> String {
    format!("sb_secret_{}", Uuid::new_v4().simple())
}

fn random_key() -> [u8; KEY_BYTES] {
    let mut key = [0u8; KEY_BYTES];
    aws_lc_rs::rand::fill(&mut key).unwrap();
    key
}

/// The service with the admin key (when `admin_url`), a secrets key, and
/// `tune`.
async fn start(
    db: TestDb,
    admin_url: Option<(String, String)>,
    tune: impl FnOnce(&mut nanode_control::Tunables),
) -> TestApp {
    TestApp::start_full(db, tune, configure(admin_url), None).await
}

/// Like [`start`], with an [`OddStore`] around the bucket.
async fn start_odd(
    db: TestDb,
    admin_url: Option<(String, String)>,
    tune: impl FnOnce(&mut nanode_control::Tunables),
) -> (TestApp, Arc<OddStore>) {
    let odd = Arc::new(OddStore::default());
    let wrapped = odd.clone();
    let app = TestApp::start_wrapping_objects(db, tune, configure(admin_url), move |mem| {
        let _ = wrapped.inner.set(mem);
        wrapped
    })
    .await;
    (app, odd)
}

fn configure(admin_url: Option<(String, String)>) -> impl FnOnce(&mut nanode_control::config::Config) {
    let ring = KeyRing::new(vec![(1, random_key())]).unwrap();
    move |c| {
        c.secrets_keys = ring;
        c.sign_in_admin = admin_url.map(|(url, key)| SignInAdminConfig {
            auth_url: url.parse().unwrap(),
            secret_key: Secret::new(key),
        });
    }
}

async fn put_secret(app: &TestApp, token: &str, name: &str, value: &str) {
    let r = app
        .http
        .put(app.url(&format!("/v1/secrets/{name}")))
        .bearer_auth(token)
        .json(&json!({ "value": value }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 204, "{:?}", r.text().await);
}

/// A model account, a Claude plan, a ChatGPT host and a pending sign-in for
/// `user`, as stored (decisions 0031 and 0032); the values are dummies.
async fn put_model_rows(app: &TestApp, user: Uuid) {
    for sql in [
        "INSERT INTO model_accounts (user_id, provider, kind, label, ciphertext, nonce, key_version)
         VALUES ($1, 'openai', 'api_key', '…dumy', decode(repeat('00', 17), 'hex'), decode(repeat('00', 12), 'hex'), 1)",
        "INSERT INTO model_accounts (user_id, provider, kind, label, ciphertext, nonce, key_version)
         VALUES ($1, 'anthropic', 'claude_plan', '…dumy', decode(repeat('00', 17), 'hex'), decode(repeat('00', 12), 'hex'), 1)",
        "INSERT INTO chatgpt_hosts (user_id, host_id) VALUES ($1, 'urn:uuid:' || gen_random_uuid())",
        "INSERT INTO chatgpt_sign_ins (state_hash, user_id, verifier_nonce, verifier_ciphertext, key_version,
           oidc_nonce, redirect_uri, client_id, expires_at)
         VALUES (sha256(gen_random_uuid()::text::bytea), $1, decode(repeat('00', 12), 'hex'),
           decode(repeat('00', 17), 'hex'), 1, 'n', 'http://127.0.0.1:1/auth/callback', 'dynamic_agent_client',
           now() + interval '10 minutes')",
        "INSERT INTO live_activities (user_id, device_id, token, key_nonce, key_ciphertext, key_version,
           environment, bundle_id, started_at)
         VALUES ($1, gen_random_uuid(), md5(random()::text), decode(repeat('00', 12), 'hex'),
           decode(repeat('00', 17), 'hex'), 1, 'sandbox', 'com.example.app', now())",
    ] {
        sqlx::query(sql).bind(user).execute(&app.db.pool).await.unwrap();
    }
}

async fn put_device(app: &TestApp, token: &str) -> Uuid {
    let device = Uuid::new_v4();
    let r = app
        .http
        .put(app.url(&format!("/v1/devices/{device}")))
        .bearer_auth(token)
        .json(&json!({ "apns_token": "ab".repeat(32), "environment": "sandbox", "bundle_id": nanode_fakes::apns::DEFAULT_TOPIC }))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    assert!(status == 200 || status == 204, "{status} {:?}", r.text().await);
    device
}

/// Rows the user still has in each of their tables.
async fn rows_of(app: &TestApp, user: Uuid) -> Vec<(&'static str, i64)> {
    let mut out = Vec::new();
    for table in [
        "threads",
        "user_settings",
        "user_secrets",
        "devices",
        "live_activities",
        "github_links",
        "github_installations",
        "github_installation_repos",
        "github_link_attempts",
        "usage_ledger",
        "model_accounts",
        "chatgpt_hosts",
        "chatgpt_sign_ins",
    ] {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE user_id = $1"
        )))
        .bind(user)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
        if n > 0 {
            out.push((table, n));
        }
    }
    out
}

async fn completed(app: &TestApp, user: Uuid) -> Option<Option<chrono::DateTime<Utc>>> {
    sqlx::query_scalar("SELECT completed_at FROM account_deletions WHERE user_id = $1")
        .bind(user)
        .fetch_optional(&app.db.pool)
        .await
        .unwrap()
}

/// Tick until the user's deletion is completed.
async fn tick_until_done(app: &TestApp, user: Uuid) {
    let ok = tokio::time::timeout(WAIT, async {
        loop {
            app.core.tick().await.unwrap();
            if matches!(completed(app, user).await, Some(Some(_))) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        ok.is_ok(),
        "the deletion never completed; rows left: {:?}",
        rows_of(app, user).await
    );
}

fn token_older_than_five_minutes(app: &TestApp, user: Uuid) -> String {
    app.jwks.token_issued(user, Utc::now().timestamp() - 6 * 60, 3600)
}

// ---- Deleting the account ----------------------------------------------------

#[tokio::test]
async fn deleting_needs_a_token_issued_in_the_last_five_minutes() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let old = token_older_than_five_minutes(&app, user);
    let (s, body) = app.delete(&old, "/v1/me").await;
    assert_eq!(s, 403, "{body}");
    assert_eq!(body["error"]["code"], "recent_sign_in_required");
    assert_eq!(completed(&app, user).await, None, "nothing done");
    assert_eq!(app.state(thread).await, "cold");
    // The same old token still works elsewhere.
    assert_eq!(app.get(&old, "/v1/me").await.0, 200);
    let (s, body) = app.delete(&token, "/v1/me").await;
    assert_eq!(s, 202, "{body}");
}

#[tokio::test]
async fn the_request_removes_secrets_link_and_devices_at_once_and_refuses_the_rest() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    let (other, other_token) = app.user().await;
    put_secret(
        &app,
        &token,
        "API_KEY",
        &format!("val-{}", Uuid::new_v4().simple()),
    )
    .await;
    put_secret(
        &app,
        &other_token,
        "API_KEY",
        &format!("val-{}", Uuid::new_v4().simple()),
    )
    .await;
    put_device(&app, &token).await;
    put_model_rows(&app, user).await;
    let running = app.thread_with_repo(&token).await;
    let cold = app.thread(&token).await;
    let others = app.thread(&other_token).await;
    let (mut daemon, _) = app.running_daemon(&token, running).await;
    let mut socket = ClientConn::open(&app, &token).await;
    let (s, me) = app.get(&token, "/v1/me").await;
    assert_eq!(s, 200);
    assert_eq!(me["limits"]["deletes_sign_in"], false, "no admin key");
    let before = rows_of(&app, other).await;
    let mine = rows_of(&app, user).await;
    for table in [
        "user_secrets",
        "devices",
        "live_activities",
        "github_links",
        "user_settings",
        "model_accounts",
        "chatgpt_hosts",
        "chatgpt_sign_ins",
    ] {
        assert!(mine.iter().any(|(t, _)| *t == table), "{table}: {mine:?}");
    }

    let (s, body) = app.delete(&token, "/v1/me").await;
    assert_eq!(s, 202, "{body}");
    // Done before the answer: secrets, link and devices gone, every thread
    // deleting (or already deleted).
    let rows = rows_of(&app, user).await;
    for table in [
        "user_secrets",
        "devices",
        "live_activities",
        "github_links",
        "github_installations",
        "github_installation_repos",
        "model_accounts",
        "chatgpt_hosts",
        "chatgpt_sign_ins",
    ] {
        assert!(!rows.iter().any(|(t, _)| *t == table), "{table}: {rows:?}");
    }
    for thread in [running, cold] {
        if let Some(t) = app.core.store.thread(thread).await.unwrap() {
            assert_eq!(t.state, "deleting");
        }
    }
    assert_eq!(socket.closed().await, close::ACCOUNT_DELETING);
    // The machine's daemon is told to go.
    let _ = daemon.closed().await;

    // Every other request is 409, sockets are refused with 4403, no thread
    // is made.
    for (s, body) in [
        app.get(&token, "/v1/me").await,
        app.get(&token, "/v1/threads").await,
        app.post(&token, "/v1/threads", json!({ "id": Uuid::new_v4() }))
            .await,
        app.get(&token, "/v1/secrets").await,
    ] {
        assert_eq!(s, 409, "{body}");
        assert_eq!(body["error"]["code"], "account_deleting");
    }
    let mut again = ClientConn::connect(&app, Some(&token), Some(Uuid::new_v4())).await;
    assert_eq!(again.closed().await, close::ACCOUNT_DELETING);
    // DELETE again answers 202.
    assert_eq!(app.delete(&token, "/v1/me").await.0, 202);

    tick_until_done(&app, user).await;
    assert_eq!(rows_of(&app, user).await, vec![], "no row of theirs");
    assert!(app.core.store.thread(running).await.unwrap().is_none());
    assert!(app.core.store.thread(cold).await.unwrap().is_none());
    let live = app.provider.with(|s| s.live.len());
    assert_eq!(live, 0, "no machine");
    // The other user was not touched.
    assert_eq!(rows_of(&app, other).await, before);
    assert_eq!(app.state(others).await, "cold");
    assert_eq!(app.get(&other_token, "/v1/me").await.0, 200);
}

#[tokio::test]
async fn an_old_token_stays_refused_and_a_new_sign_in_starts_an_empty_account() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    app.thread(&token).await;
    app.intervals(&token, 7200, 86_400).await;
    assert_eq!(app.delete(&token, "/v1/me").await.0, 202);
    tick_until_done(&app, user).await;

    // Issued before the deletion finished: refused on every route.
    let (s, body) = app.get(&token, "/v1/me").await;
    assert_eq!(s, 409, "{body}");
    let mut socket = ClientConn::connect(&app, Some(&token), Some(Uuid::new_v4())).await;
    assert_eq!(socket.closed().await, close::ACCOUNT_DELETING);

    // Issued later: an empty account with default settings. This process
    // forgot it had seen the user, so their settings row is made again.
    let fresh = app.jwks.token_issued(user, Utc::now().timestamp() + 2, 3600);
    let (s, me) = app.get(&fresh, "/v1/me").await;
    assert_eq!(s, 200, "{me}");
    assert_eq!(me["settings"]["idle_to_warm_secs"], 300);
    let (s, list) = app.get(&fresh, "/v1/threads").await;
    assert_eq!(s, 200);
    assert_eq!(list["threads"], json!([]));
    // Nothing of the old account is left, its model key included.
    let (s, accounts) = app.get(&fresh, "/v1/model-accounts").await;
    assert_eq!(s, 200);
    assert!(
        accounts["providers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p.get("key").is_none())
    );
    app.connect_key(user, &nanode_proto::ModelProvider::Anthropic, USER_ANTHROPIC_KEY)
        .await;
    app.thread(&fresh).await;

    // Deleting again starts again on what there is.
    assert_eq!(app.delete(&fresh, "/v1/me").await.0, 202);
    assert_eq!(completed(&app, user).await, Some(None));
    tick_until_done(&app, user).await;
    assert_eq!(rows_of(&app, user).await, vec![]);

    // The sweep deletes the row 7 days after it completed (the longest an
    // access token can live), not before.
    let aged = |age: &'static str| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE account_deletions SET completed_at = now() - interval '{age}' WHERE user_id = $1"
        )))
        .bind(user)
        .execute(&app.db.pool)
    };
    app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert!(completed(&app, user).await.is_some(), "kept");
    aged("6 days 23 hours").await.unwrap();
    app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert!(completed(&app, user).await.is_some(), "kept for 7 days");
    aged("7 days 1 hour").await.unwrap();
    app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert_eq!(completed(&app, user).await, None);
}

#[tokio::test]
async fn while_deleting_no_machine_gets_a_secret_or_a_credential_or_wakes() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    put_secret(
        &app,
        &token,
        "API_KEY",
        &format!("val-{}", Uuid::new_v4().simple()),
    )
    .await;
    let thread = app.thread_with_repo(&token).await;
    let cold = app.thread(&token).await;
    let (mut daemon, _) = app.running_daemon(&token, thread).await;
    let generation = app.core.store.thread(thread).await.unwrap().unwrap().generation;
    // The row alone, as when a secret or a link was written beside the
    // request: the rows are there, the thread still runs.
    sqlx::query("INSERT INTO account_deletions (user_id) VALUES ($1)")
        .bind(user)
        .execute(&app.db.pool)
        .await
        .unwrap();

    daemon
        .send(&DaemonToControl::Req(DaemonRequest {
            id: 1,
            key: "k-1".to_owned(),
            call: DaemonCall::SecretsList(Empty {}),
        }))
        .await;
    let res = daemon
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == 1 => Some(r.clone()),
            _ => None,
        })
        .await;
    assert!(res.ok, "{:?}", res.error);
    assert_eq!(res.result.unwrap()["secrets"], json!([]), "no secret");

    let backend = StoreBackend::new(app.core.clone());
    for kind in [TokenKind::Git, TokenKind::Proxy] {
        let claims = Claims {
            kind,
            thread_id: thread,
            user_id: user,
            generation,
            jti: Uuid::new_v4(),
            exp: Utc::now().timestamp() + 60,
        };
        assert_eq!(
            backend.authorize(&claims).await.err(),
            Some(GateError::ThreadNotRunning),
            "no model call and no git credential"
        );
    }
    // A message to the cold thread is refused, and nothing wakes it.
    let (s, _) = app
        .post(
            &token,
            &format!("/v1/threads/{cold}/messages"),
            json!({ "client_msg_id": "m-1", "text": "hi" }),
        )
        .await;
    assert_eq!(s, 409);
    app.core
        .wake(cold, nanode_proto::common::ThreadStateReason::UserMessage)
        .await
        .unwrap();
    assert_eq!(app.state(cold).await, "cold", "not woken");
}

#[tokio::test]
async fn with_the_admin_key_the_sign_in_user_goes_last() {
    let db = need_db!();
    let (admin, url) = Admin::start(200).await;
    let key = secret_key();
    let app = start(db, Some((url, key.clone())), |_| {}).await;
    let (user, token) = app.user().await;
    let (s, me) = app.get(&token, "/v1/me").await;
    assert_eq!(s, 200);
    assert_eq!(me["limits"]["deletes_sign_in"], true);
    app.thread(&token).await;
    assert_eq!(app.delete(&token, "/v1/me").await.0, 202);
    tick_until_done(&app, user).await;
    let calls = admin.calls.lock().unwrap().clone();
    assert!(!calls.is_empty());
    let (id, headers) = &calls[0];
    assert_eq!(id, &user.to_string());
    assert_eq!(headers["apikey"], key.as_str());
    assert!(
        !headers.contains_key("authorization"),
        "a secret key goes in apikey alone"
    );
    // The local stand-in for Supabase Auth's table lost the user too.
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM auth.users WHERE id = $1")
        .bind(user)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

/// M4: a user deleted in the sign-in provider's dashboard (here a plain
/// `DELETE FROM auth.users`) is deleted as an account. The trigger records
/// the deletion and moves their threads to `deleting` without deleting
/// them, so the reaper still destroys the machines and objects before the
/// rows go.
#[tokio::test]
async fn a_user_deleted_in_the_dashboard_is_deleted_as_an_account() {
    let db = need_db!();
    // The test's daemon does not answer `shutdown`.
    let app = start(db, None, |t| t.shutdown_wait = Duration::from_millis(200)).await;
    let (user, token) = app.user().await;
    let (other, other_token) = app.user().await;
    put_secret(
        &app,
        &token,
        "API_KEY",
        &format!("val-{}", Uuid::new_v4().simple()),
    )
    .await;
    let running = app.thread_with_repo(&token).await;
    let cold = app.thread(&token).await;
    let others = app.thread(&other_token).await;
    let (mut daemon, _) = app.running_daemon(&token, running).await;
    let generation = app.core.store.thread(running).await.unwrap().unwrap().generation;
    let mut socket = ClientConn::open(&app, &token).await;
    app.objects
        .insert(&format!("capsules/{user}/{cold}/blobs/b1"), "y");
    app.objects.insert(&format!("artifacts/{user}/{running}/a1"), "x");
    let before = rows_of(&app, other).await;

    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(user)
        .execute(&app.db.pool)
        .await
        .unwrap();

    // At once: the deletion is recorded, and every thread is kept,
    // `deleting`, with a new generation and its `thread.state` event.
    assert_eq!(
        completed(&app, user).await,
        Some(None),
        "the deletion is recorded"
    );
    for thread in [running, cold] {
        let t = app
            .core
            .store
            .thread(thread)
            .await
            .unwrap()
            .expect("the thread is kept for the reaper");
        assert_eq!(t.state, "deleting");
        let (seq, kind, data): (i64, String, Value) = sqlx::query_as(
            "SELECT seq, type, data FROM events WHERE thread_id = $1 ORDER BY seq DESC LIMIT 1",
        )
        .bind(thread)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
        assert_eq!(seq, t.last_seq);
        assert_eq!(kind, "thread.state");
        assert_eq!(data, json!({ "state": "deleting", "reason": "deleted" }));
    }
    let moved = app.core.store.thread(running).await.unwrap().unwrap();
    assert!(
        moved.generation > generation,
        "no daemon token of the old generation is accepted"
    );
    // The user's token is refused from now on, and their socket closed.
    let (s, body) = app.get(&token, "/v1/me").await;
    assert_eq!(s, 409, "{body}");

    tick_until_done(&app, user).await;
    assert_eq!(socket.closed().await, close::ACCOUNT_DELETING);
    let _ = daemon.closed().await;
    assert_eq!(rows_of(&app, user).await, vec![], "no row of theirs");
    for thread in [running, cold] {
        assert!(app.core.store.thread(thread).await.unwrap().is_none());
    }
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM events WHERE user_id = $1")
        .bind(user)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(events, 0);
    assert!(app.objects.keys().iter().all(|k| !k.contains(&user.to_string())));
    let live = app.provider.with(|s| s.live.len());
    assert_eq!(live, 0, "no machine");
    // The other user was not touched.
    assert_eq!(rows_of(&app, other).await, before);
    assert_eq!(app.state(others).await, "cold");
    assert_eq!(app.get(&other_token, "/v1/me").await.0, 200);
}

/// Every step stopped short (the service went away, or a step failed) is
/// carried on by a later tick.
#[tokio::test]
async fn a_deletion_interrupted_after_each_step_is_carried_on_by_a_later_tick() {
    let db = need_db!();
    let (admin, url) = Admin::start(503).await;
    let app = start(db, Some((url, secret_key())), |t| {
        // A `deleting` thread no task is deleting is the reaper's soon.
        t.archiving_deadline = Duration::from_millis(50);
        // And an account whose pass failed is tried again soon.
        t.account_retry_first = Duration::from_millis(50);
        t.account_retry_max = Duration::from_millis(50);
    })
    .await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    put_secret(&app, &token, "API_KEY", "val-1").await;

    // 1. The request's step, and nothing after it: no task deletes the
    //    thread.
    let moved = app
        .core
        .store
        .start_account_deletion(user, &[thread], Duration::from_millis(50))
        .await
        .unwrap();
    assert_eq!(moved.len(), 1);
    // And a thread a writer raced the request with: not `deleting`.
    let straggler = Uuid::new_v4();
    sqlx::query("INSERT INTO threads (id, user_id, title, model) VALUES ($1, $2, 'late', 'm')")
        .bind(straggler)
        .bind(user)
        .execute(&app.db.pool)
        .await
        .unwrap();
    // Objects left under the user's name, which deleting fails on first.
    app.objects
        .insert(&format!("artifacts/{user}/{}/a1", Uuid::new_v4()), "x");
    app.objects
        .insert(&format!("capsules/{user}/{}/blobs/b1", Uuid::new_v4()), "y");
    app.objects.fail_deletes(true);
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The tick moves the straggler and deletes the overdue thread.
    let ok = tokio::time::timeout(WAIT, async {
        loop {
            app.core.tick().await.unwrap();
            if !app.core.store.has_threads(user).await.unwrap() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    })
    .await;
    assert!(ok.is_ok(), "threads left");

    // 2. The objects cannot be deleted yet: the rows stay.
    assert_eq!(carry(&app.core, user).await.unwrap(), Carried::ObjectsLeft);
    assert!(
        rows_of(&app, user)
            .await
            .iter()
            .any(|(t, _)| *t == "user_settings")
    );
    app.objects.fail_deletes(false);

    // 3. The sign-in user cannot be deleted yet: the rows are gone, the
    //    deletion is not completed.
    assert_eq!(carry(&app.core, user).await.unwrap(), Carried::SignInLeft);
    assert!(app.objects.keys().iter().all(|k| !k.contains(&user.to_string())));
    assert_eq!(rows_of(&app, user).await, vec![]);
    assert_eq!(completed(&app, user).await, Some(None));
    let mut socket = ClientConn::connect(&app, Some(&token), Some(Uuid::new_v4())).await;
    assert_eq!(socket.closed().await, close::ACCOUNT_DELETING, "still refused");

    // 4. Already gone at the provider (404) counts as done.
    admin.status.store(404, Ordering::SeqCst);
    tick_until_done(&app, user).await;
    // Done is done: the tick does not call again.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let calls = admin.calls();
    app.core.tick().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(admin.calls(), calls);
    assert_eq!(carry(&app.core, user).await.unwrap(), Carried::NotDeleting);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_ticks_at_once_do_no_harm() {
    let db = need_db!();
    let (admin, url) = Admin::start(200).await;
    let app = start(db, Some((url, secret_key())), |_| {}).await;
    let (user, token) = app.user().await;
    let (other, other_token) = app.user().await;
    for _ in 0..3 {
        app.thread(&token).await;
    }
    let kept = app.thread(&other_token).await;
    put_secret(&app, &other_token, "API_KEY", "val-2").await;
    let before = rows_of(&app, other).await;
    assert_eq!(app.delete(&token, "/v1/me").await.0, 202);
    let ok = tokio::time::timeout(WAIT, async {
        loop {
            let (a, b) = tokio::join!(app.core.tick(), app.core.tick());
            a.unwrap();
            b.unwrap();
            if matches!(completed(&app, user).await, Some(Some(_))) {
                return;
            }
        }
    })
    .await;
    assert!(ok.is_ok(), "never completed");
    assert_eq!(rows_of(&app, user).await, vec![]);
    assert!(admin.calls() >= 1);
    assert_eq!(rows_of(&app, other).await, before);
    assert_eq!(app.state(kept).await, "cold");
}

/// Record an account deletion as the request's step does, for a user with
/// no thread, without starting its passes; `ago` back in time, so the tick
/// takes the oldest first.
async fn deletion_requested(app: &TestApp, user: Uuid, ago_secs: i32) {
    sqlx::query(
        "INSERT INTO account_deletions (user_id, requested_at)
         VALUES ($1, now() - make_interval(secs => $2))",
    )
    .bind(user)
    .bind(f64::from(ago_secs))
    .execute(&app.db.pool)
    .await
    .unwrap();
}

/// Wait until the user's deletion is completed, without ticking.
async fn wait_done(app: &TestApp, user: Uuid) {
    let ok = tokio::time::timeout(WAIT, async {
        while !matches!(completed(app, user).await, Some(Some(_))) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        ok.is_ok(),
        "never completed; rows left: {:?}",
        rows_of(app, user).await
    );
}

/// A1: the tick starts each account's pass in the background. A listing
/// of one user's objects that never answers holds up neither the tick nor
/// another user's deletion.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hanging_store_holds_up_neither_the_tick_nor_another_users_deletion() {
    let db = need_db!();
    let (app, odd) = start_odd(db, None, |_| {}).await;
    let (stuck, stuck_token) = app.user().await;
    let (other, other_token) = app.user().await;
    for token in [&stuck_token, &other_token] {
        assert_eq!(app.get(token, "/v1/me").await.0, 200);
    }
    *odd.hang.lock().unwrap() = Some(format!("capsules/{stuck}/"));
    // The stuck one was asked for first, so the tick reaches it first.
    deletion_requested(&app, stuck, 60).await;
    deletion_requested(&app, other, 30).await;

    let ticked = tokio::time::timeout(Duration::from_secs(2), app.core.tick()).await;
    assert!(ticked.is_ok(), "the tick waited for the store");
    ticked.unwrap().unwrap();
    wait_done(&app, other).await;
    assert_eq!(completed(&app, stuck).await, Some(None), "still hanging");
    // The next tick does not start a second pass beside the hanging one.
    let ticked = tokio::time::timeout(Duration::from_secs(2), app.core.tick()).await;
    assert!(ticked.is_ok(), "the second tick waited for the store");
}

/// A1: the same for a sign-in provider that does not answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hanging_sign_in_provider_holds_up_neither_the_tick_nor_another_users_deletion() {
    let db = need_db!();
    let (admin, url) = Admin::start(200).await;
    let app = start(db, Some((url, secret_key())), |_| {}).await;
    let (stuck, stuck_token) = app.user().await;
    let (other, other_token) = app.user().await;
    for token in [&stuck_token, &other_token] {
        assert_eq!(app.get(token, "/v1/me").await.0, 200);
    }
    admin.hang.lock().unwrap().push(stuck.to_string());
    deletion_requested(&app, stuck, 60).await;
    deletion_requested(&app, other, 30).await;

    let ticked = tokio::time::timeout(Duration::from_secs(2), app.core.tick()).await;
    assert!(ticked.is_ok(), "the tick waited for the sign-in provider");
    ticked.unwrap().unwrap();
    wait_done(&app, other).await;
    assert_eq!(completed(&app, stuck).await, Some(None), "still waiting");
    // One pass per user at a time: ticks meanwhile do not call again.
    for _ in 0..3 {
        let ticked = tokio::time::timeout(Duration::from_secs(2), app.core.tick()).await;
        assert!(ticked.is_ok(), "a later tick waited for the sign-in provider");
    }
    assert_eq!(admin.calls_for(stuck), 1);
}

/// A1: a refused admin key is tried again no sooner than a minute later,
/// and an account waiting for its next try is not work that keeps the
/// service awake.
#[tokio::test]
async fn a_refused_admin_key_is_not_tried_again_every_tick() {
    let db = need_db!();
    let (admin, url) = Admin::start(401).await;
    let app = start(db, Some((url, secret_key())), |_| {}).await;
    let (user, token) = app.user().await;
    assert_eq!(app.delete(&token, "/v1/me").await.0, 202);
    let ok = tokio::time::timeout(WAIT, async {
        while admin.calls() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(ok.is_ok(), "the request's pass never reached the sign-in user");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut due = None;
    for _ in 0..5 {
        due = Some(app.core.tick().await.unwrap());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(admin.calls(), 1, "not tried again within the minute");
    assert_eq!(completed(&app, user).await, Some(None));
    let due = due.unwrap();
    assert_eq!(due.due, 0, "a waiting account keeps nothing awake");
    let next = due.next_at.expect("the timer wakes for the next try");
    let wait = (next - Utc::now()).num_seconds();
    assert!((30..=60).contains(&wait), "next try in {wait} s");
}

/// A1: a store that keeps listing an object whose delete answers 404 ends
/// the pass (the next pass lists again) instead of holding it for ever.
#[tokio::test]
async fn a_listing_that_keeps_naming_an_undeletable_object_ends_the_pass() {
    let db = need_db!();
    let (app, odd) = start_odd(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    assert_eq!(app.get(&token, "/v1/me").await.0, 200);
    let thread = Uuid::new_v4();
    app.objects.insert(&format!("artifacts/{user}/{thread}/a1"), "x");
    *odd.ghost.lock().unwrap() = Some(format!("artifacts/{user}/{thread}/a0"));
    deletion_requested(&app, user, 0).await;

    let pass = tokio::time::timeout(WAIT, carry(&app.core, user)).await;
    assert!(pass.is_ok(), "the pass never ended");
    assert_eq!(pass.unwrap().unwrap(), Carried::ObjectsLeft);
    assert!(app.objects.keys().is_empty(), "what could be deleted was");
    assert!(
        rows_of(&app, user)
            .await
            .iter()
            .any(|(t, _)| *t == "user_settings"),
        "the rows wait for the objects"
    );
    // Once the store stops naming it, the deletion completes.
    *odd.ghost.lock().unwrap() = None;
    // (A pass the reaper's timer started may have got there first.)
    let last = carry(&app.core, user).await.unwrap();
    assert!(matches!(last, Carried::Done | Carried::NotDeleting), "{last:?}");
    wait_done(&app, user).await;
    assert_eq!(rows_of(&app, user).await, vec![]);
}

/// Stop at the objects any pass the reaper's timer starts for `user` (one
/// is stored that cannot be deleted), so that a test's own calls are the
/// only steps that touch the user's rows.
fn hold_passes_at_the_objects(app: &TestApp, user: Uuid) {
    app.objects.insert(&format!("capsules/{user}/held"), "x");
    app.objects.fail_deletes(true);
}

/// Rows a request from another device writes once step 2 has run, as
/// one that passed its check before the deletion began would.
async fn write_late_rows(app: &TestApp, user: Uuid) {
    let store = &app.core.store;
    assert!(store.ensure_user(user, false).await.unwrap(), "settings");
    sqlx::query(
        "INSERT INTO user_secrets (user_id, name, ciphertext, nonce, key_version)
         VALUES ($1, 'LATE', decode(repeat('00', 17), 'hex'), decode(repeat('00', 12), 'hex'), 1)",
    )
    .bind(user)
    .execute(&app.db.pool)
    .await
    .unwrap();
    let device = Uuid::new_v4();
    let apns = "cd".repeat(32);
    assert!(
        store
            .put_device(
                user,
                device,
                &apns,
                "sandbox",
                nanode_fakes::apns::DEFAULT_TOPIC,
                10
            )
            .await
            .unwrap()
    );
    store
        .replace_github_link(
            user,
            &FoundLink {
                github_user_id: 4242,
                github_login: "late-login".to_owned(),
                installations: vec![FoundInstallation {
                    installation_id: 4243,
                    account: "late-org".to_owned(),
                    repos: vec![FoundRepo {
                        id: 4244,
                        full_name: "late-org/late".to_owned(),
                    }],
                }],
            },
        )
        .await
        .unwrap();
    store
        .start_link_attempt(
            &Uuid::new_v4().into_bytes(),
            user,
            Utc::now() + chrono::Duration::minutes(10),
        )
        .await
        .unwrap();
    put_model_rows(app, user).await;
    let rows = rows_of(app, user).await;
    for table in [
        "model_accounts",
        "chatgpt_hosts",
        "chatgpt_sign_ins",
        "user_settings",
        "user_secrets",
        "devices",
        "live_activities",
        "github_links",
        "github_installations",
        "github_installation_repos",
        "github_link_attempts",
    ] {
        assert!(rows.iter().any(|(t, _)| *t == table), "{table}: {rows:?}");
    }
}

/// A2: without the admin key nothing cascades, so the last step deletes
/// again, under the user's lock, what a request that raced the deletion
/// wrote after step 2.
#[tokio::test]
async fn rows_written_while_the_deletion_ran_do_not_outlive_it() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    assert_eq!(app.get(&token, "/v1/me").await.0, 200);
    hold_passes_at_the_objects(&app, user);
    let store = &app.core.store;
    store
        .start_account_deletion(user, &[], Duration::from_secs(60))
        .await
        .unwrap();
    assert!(store.delete_user_rows(user).await.unwrap(), "step 2");
    assert_eq!(rows_of(&app, user).await, vec![]);

    write_late_rows(&app, user).await;
    assert!(store.complete_account_deletion(user).await.unwrap());
    assert_eq!(rows_of(&app, user).await, vec![], "nothing outlives it");
    assert!(matches!(completed(&app, user).await, Some(Some(_))));
}

/// A2: a GitHub link being written when the last step runs lands before
/// it (and is deleted) rather than after it. Here a transaction does what
/// the link code's use does: it takes the attempt's row, then the link's
/// lock, then writes the link.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_being_written_cannot_land_after_the_last_step() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    assert_eq!(app.get(&token, "/v1/me").await.0, 200);
    hold_passes_at_the_objects(&app, user);
    let store = app.core.store.clone();
    store
        .start_account_deletion(user, &[], Duration::from_secs(60))
        .await
        .unwrap();
    assert!(store.delete_user_rows(user).await.unwrap(), "step 2");
    let state = Uuid::new_v4().into_bytes();
    let code = Uuid::new_v4().into_bytes();
    store
        .start_link_attempt(&state, user, Utc::now() + chrono::Duration::minutes(10))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE github_link_attempts SET code_hash = $2, github_user_id = 4242,
           github_login = 'late-login', found = '[]' WHERE state_hash = $1",
    )
    .bind(&state[..])
    .bind(&code[..])
    .execute(&app.db.pool)
    .await
    .unwrap();

    let mut linking = app.db.pool.begin().await.unwrap();
    sqlx::query("UPDATE github_link_attempts SET code_hash = NULL WHERE code_hash = $1 AND user_id = $2")
        .bind(&code[..])
        .bind(user)
        .execute(&mut *linking)
        .await
        .unwrap();
    // `lock_link`'s key, as `store/installations.rs` takes it.
    sqlx::query("SELECT pg_advisory_xact_lock(26472, hashtext($1::text))")
        .bind(user)
        .execute(&mut *linking)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO github_links (user_id, github_user_id, github_login) VALUES ($1, 4242, 'late-login')",
    )
    .bind(user)
    .execute(&mut *linking)
    .await
    .unwrap();

    let last = tokio::spawn(async move { store.complete_account_deletion(user).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!last.is_finished(), "the last step waits for the link");
    linking.commit().await.unwrap();
    assert!(last.await.unwrap().unwrap());
    assert_eq!(rows_of(&app, user).await, vec![], "the link did not outlive it");
}

/// A3: the request's sockets are closed, and the rest of the deletion
/// starts, also when the caller hangs up before the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sockets_are_closed_when_the_caller_hangs_up_before_the_answer() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut socket = ClientConn::open(&app, &token).await;
    // The request's step waits for the thread's row.
    let mut holding = app.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM threads WHERE id = $1 FOR UPDATE")
        .bind(thread)
        .execute(&mut *holding)
        .await
        .unwrap();
    let hung_up = app
        .http
        .delete(app.url("/v1/me"))
        .bearer_auth(&token)
        .timeout(Duration::from_millis(300))
        .send()
        .await;
    assert!(hung_up.is_err(), "answered while the row was held");
    // Give the server time to see the connection go.
    tokio::time::sleep(Duration::from_millis(300)).await;
    holding.rollback().await.unwrap();

    assert_eq!(socket.closed().await, close::ACCOUNT_DELETING);
    // The rest went on without a tick.
    wait_done(&app, user).await;
    assert!(app.core.store.thread(thread).await.unwrap().is_none());
}

/// A3: a socket's `auth` op is refused with 4403 while the account is
/// being deleted, and with a token a finished deletion refuses.
#[tokio::test]
async fn the_auth_op_is_refused_while_the_account_is_being_deleted() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    let mut socket = ClientConn::open(&app, &token).await;
    // Let the tick the opening started find nothing, so no pass of the
    // deletion below closes the socket before the `auth` op does.
    tokio::time::sleep(Duration::from_millis(200)).await;
    // A socket the request's closing missed.
    deletion_requested(&app, user, 0).await;
    socket
        .send(&ClientOp::Auth(Auth {
            token: Secret::new(app.jwks.token(user)),
        }))
        .await;
    assert_eq!(socket.closed().await, close::ACCOUNT_DELETING);

    // Completed: a token issued before then is refused, one issued after
    // is not.
    sqlx::query("UPDATE account_deletions SET completed_at = now() WHERE user_id = $1")
        .bind(user)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let fresh = app.jwks.token_issued(user, Utc::now().timestamp() + 2, 3600);
    let mut socket = ClientConn::open(&app, &fresh).await;
    let old = app.jwks.token_issued(user, Utc::now().timestamp() - 60, 3600);
    socket
        .send(&ClientOp::Auth(Auth {
            token: Secret::new(fresh.clone()),
        }))
        .await;
    let ok = socket
        .until(|m| matches!(m, ServerMsg::AuthOk(_)).then_some(()))
        .await;
    assert_eq!(ok, ());
    socket
        .send(&ClientOp::Auth(Auth {
            token: Secret::new(old),
        }))
        .await;
    assert_eq!(socket.closed().await, close::ACCOUNT_DELETING);
}

/// A daemon that reconnects while its account is being deleted is
/// refused, though its thread has not moved yet.
#[tokio::test]
async fn a_daemon_that_reconnects_while_its_account_is_being_deleted_is_refused() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (daemon, welcome) = app.running_daemon(&token, thread).await;
    drop(daemon);
    deletion_requested(&app, user, 0).await;
    assert_eq!(app.state(thread).await, "active", "not moved yet");
    let refused = DaemonConn::connect(&app, Some(welcome.session_token.expose())).await;
    assert_eq!(refused.err(), Some(nanode_proto::daemon::close::NOT_RUNNING));
}

/// A client socket whose first check passed before the deletion began,
/// and which registers after the deletion closed the user's sockets, is
/// closed by the check after it registers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_socket_that_registers_while_the_deletion_starts_is_closed() {
    let db = need_db!();
    let app = start(db, None, |_| {}).await;
    let (user, token) = app.bare_user();
    // The socket's first sight of the user writes the sign-in user's
    // stand-in row; holding that write keeps the socket between its first
    // check and its registration.
    let mut holding = app.db.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO auth.users (id) VALUES ($1)")
        .bind(user)
        .execute(&mut *holding)
        .await
        .unwrap();
    let mut socket = ClientConn::connect(&app, Some(&token), Some(Uuid::new_v4())).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(app.delete(&token, "/v1/me").await.0, 202);
    wait_done(&app, user).await;
    holding.commit().await.unwrap();
    assert_eq!(socket.closed().await, close::ACCOUNT_DELETING);
}

// ---- The request limit ---------------------------------------------------------

#[tokio::test]
async fn over_the_limit_is_429_with_retry_after_and_admitted_after_that_long() {
    let db = need_db!();
    let app = start(db, None, |t| {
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
    let app = start(db, None, |t| {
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
    let app = start(db, None, |t| {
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
