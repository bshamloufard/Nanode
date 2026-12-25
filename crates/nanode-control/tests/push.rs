//! Push notifications: the device routes, presence, and the APNs sender
//! against the fake of Apple's service (`nanode_fakes::apns`). Fake-only.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use common::*;
use nanode_control::config::{ApnsConfig, Config};
use nanode_control::push::live::LiveTimings;
use nanode_control::push::{ApnsSettings, Pusher, apns::ApnsSender};
use nanode_control::store::LastLook;
use nanode_control::{Deps, ProviderHandle};
use nanode_fakes::apns::{Answer, ApnsPush, FakeApns, FakeApnsConfig};
use nanode_proto::Secret;
use nanode_proto::client::{LIVE_NEWS_SEAL_CONTEXT, LiveNews, LivePhase, LiveThread};
use nanode_proto::daemon::{ControlToDaemon, DaemonToControl};
use nanode_proto::events::ItemDetail;
use serde_json::{Value, json};
use uuid::Uuid;

const TOPIC: &str = nanode_fakes::apns::DEFAULT_TOPIC;

/// The fake's settings as the control plane's configuration holds them.
fn apns_config(fake: &FakeApns) -> ApnsConfig {
    ApnsConfig {
        team_id: fake.team_id().to_owned(),
        key_id: fake.key_id().to_owned(),
        private_key: Secret::new(fake.private_key_pem()),
        base_url: fake.url().clone(),
        sandbox_base_url: fake.sandbox_url().clone(),
        topics: vec![TOPIC.to_owned()],
    }
}

/// Test timings: one job at a time (so a later push proves an earlier job
/// is done), short retries.
fn fast_settings(fake: &FakeApns) -> ApnsSettings {
    ApnsSettings {
        concurrency: 1,
        request_timeout: Duration::from_secs(5),
        retries: 2,
        retry_backoff: Duration::from_millis(20),
        ..ApnsSettings::from_config(&apns_config(fake))
    }
}

/// The whole service with `push` as its sender, as `TestApp::start` builds
/// it otherwise.
async fn start_with_pusher(
    db: TestDb,
    push: Option<Arc<dyn Pusher>>,
    configure: impl FnOnce(&mut Config),
) -> TestApp {
    let jwks = Jwks::start().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut config = Config::for_tests();
    config.public_base_url = format!("http://{addr}").parse().expect("url");
    config.auth.issuer = jwks.issuer.clone();
    config.auth.jwks_url = jwks.url.clone();
    config.tick_interval = Duration::from_secs(3600);
    config.cron_shared_secret = Some(Secret::new(CRON_SECRET.to_owned()));
    configure(&mut config);
    let provider = StubProvider::new();
    let github = Arc::new(MemGitHub::default());
    let capsules = ScriptedCapsules::new(db.pool.clone());
    let objects = Arc::new(nanode_control::objects::memory::MemoryStore::new());
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let service = nanode_control::build(
        config,
        Deps {
            pool: Some(db.pool.clone()),
            provider: Some(ProviderHandle {
                name: "stub".to_owned(),
                provider: provider.clone(),
            }),
            github: Some(github.clone()),
            http: Some(http.clone()),
            tunables: Some(fast_tunables()),
            capsules: Some(capsules.clone()),
            objects: Some(objects.clone()),
            push,
            ..Deps::default()
        },
    )
    .await
    .expect("build");
    let core = service.core.clone();
    tokio::spawn(async move {
        let _ = service.serve(listener).await;
    });
    TestApp {
        db,
        jwks,
        addr,
        core,
        provider,
        github,
        capsules,
        objects,
        http,
    }
}

struct World {
    app: TestApp,
    apns: FakeApns,
}

impl World {
    /// The service with the sender built by [`fast_settings`].
    async fn start(db: TestDb) -> Self {
        Self::start_tuned(db, |_| {}).await
    }

    async fn start_tuned(db: TestDb, tune: impl FnOnce(&mut ApnsSettings)) -> Self {
        let apns = FakeApns::start(FakeApnsConfig::default())
            .await
            .expect("fake apns");
        let mut settings = fast_settings(&apns);
        tune(&mut settings);
        let sender: Arc<dyn Pusher> = Arc::new(ApnsSender::new(settings).expect("sender"));
        // The configuration too: the device routes read the topics from it.
        let config = apns_config(&apns);
        let app = start_with_pusher(db, Some(sender), move |c| c.apns = Some(config)).await;
        Self { app, apns }
    }

    async fn put_device(&self, token: &str, device: Uuid, body: Value) -> u16 {
        let r = self
            .app
            .http
            .put(self.app.url(&format!("/v1/devices/{device}")))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .expect("request");
        r.status().as_u16()
    }

    /// Register a device; returns its id.
    async fn device(&self, token: &str, apns_token: &str, environment: &str) -> Uuid {
        let device = Uuid::new_v4();
        let status = self
            .put_device(
                token,
                device,
                json!({ "apns_token": apns_token, "environment": environment, "bundle_id": TOPIC }),
            )
            .await;
        assert_eq!(status, 204);
        device
    }

    /// Wait until the fake has `n` requests; return them.
    async fn pushes(&self, n: usize) -> Vec<ApnsPush> {
        let deadline = Instant::now() + WAIT;
        loop {
            let pushes = self.apns.pushes();
            if pushes.len() >= n {
                return pushes;
            }
            assert!(Instant::now() < deadline, "expected {n} pushes, have {pushes:#?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn stored_token(&self, device: Uuid) -> Option<String> {
        sqlx::query_scalar("SELECT apns_token FROM devices WHERE device_id = $1")
            .bind(device)
            .fetch_one(&self.app.db.pool)
            .await
            .unwrap()
    }
}

fn tok(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

/// A daemon in a turn: `turn.started` sent as event `n`.
async fn open_turn(app: &TestApp, thread: Uuid, d: &mut DaemonConn, n: i64) -> Uuid {
    let input = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .last_input_seq;
    let turn = Uuid::new_v4();
    d.event(turn_started(n, turn, &[input])).await.unwrap();
    turn
}

/// A daemon request; waits for its answer.
async fn request(d: &mut DaemonConn, id: u64, method: &str, params: Value) -> Value {
    d.send_raw(
        &json!({ "t": "req", "id": id, "key": format!("k-{id}-{}", Uuid::new_v4().simple()),
        "method": method, "params": params })
        .to_string(),
    )
    .await;
    let res = d
        .until(|m| match m {
            ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
            _ => None,
        })
        .await;
    assert!(res.ok, "{method}: {:?}", res.error);
    res.result.unwrap_or(Value::Null)
}

async fn approval(d: &mut DaemonConn, id: u64) {
    request(
        d,
        id,
        "approval.request",
        json!({ "kind": "other", "summary": "May I?", "details": {} }),
    )
    .await;
}

/// The seq of the thread's newest event of `event_type`.
async fn seq_of(app: &TestApp, thread: Uuid, event_type: &str) -> i64 {
    sqlx::query_scalar("SELECT max(seq) FROM events WHERE thread_id = $1 AND type = $2")
        .bind(thread)
        .bind(event_type)
        .fetch_one(&app.db.pool)
        .await
        .unwrap()
}

/// Wait until the client socket has processed everything sent before.
async fn sync(c: &mut ClientConn) {
    let t = Uuid::new_v4().to_string();
    c.send_json(json!({ "op": "ping", "t": t })).await;
    c.until(|m| match m {
        nanode_proto::client::ServerMsg::Pong(p) if p.t.as_ref() == Some(&json!(t)) => Some(()),
        _ => None,
    })
    .await;
}

/// A socket for `device` with `presence` sent.
async fn socket(app: &TestApp, token: &str, device: Uuid, presence: Value) -> ClientConn {
    let mut c = ClientConn::connect(app, Some(token), Some(device)).await;
    c.send_json(presence).await;
    sync(&mut c).await;
    c
}

#[tokio::test]
async fn device_routes_register_move_and_forget_tokens() {
    let db = need_db!();
    let w = World::start(db).await;
    let (a, token_a) = w.app.user().await;
    let (b, token_b) = w.app.user().await;
    let device_a = Uuid::new_v4();
    let body = |t: &str| json!({ "apns_token": t, "environment": "production", "bundle_id": TOPIC });

    // Upsert; the token is kept lowercase; a repeat changes nothing.
    let upper = tok(0xab).to_uppercase();
    assert_eq!(w.put_device(&token_a, device_a, body(&upper)).await, 204);
    assert_eq!(w.put_device(&token_a, device_a, body(&upper)).await, 204);
    let rows: Vec<(Uuid, Uuid, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT user_id, device_id, apns_token, environment FROM devices")
            .fetch_all(&w.app.db.pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [(a, device_a, Some(tok(0xab)), Some("production".to_owned()))]
    );

    // The same token for another user's device moves it there.
    let device_b = Uuid::new_v4();
    assert_eq!(w.put_device(&token_b, device_b, body(&tok(0xab))).await, 204);
    assert_eq!(w.stored_token(device_a).await, None);
    assert_eq!(w.stored_token(device_b).await, Some(tok(0xab)));
    // And back to the first device, with a new environment.
    let back = json!({ "apns_token": tok(0xab), "environment": "sandbox", "bundle_id": TOPIC });
    assert_eq!(w.put_device(&token_a, device_a, back).await, 204);
    assert_eq!(w.stored_token(device_a).await, Some(tok(0xab)));
    assert_eq!(w.stored_token(device_b).await, None);

    // Deleting an unknown device, or another user's, is 204 and changes nothing.
    let (status, _) = w
        .app
        .delete(&token_a, &format!("/v1/devices/{}", Uuid::new_v4()))
        .await;
    assert_eq!(status, 204);
    assert_eq!(w.put_device(&token_b, device_b, body(&tok(0xcd))).await, 204);
    let (status, _) = w.app.delete(&token_a, &format!("/v1/devices/{device_b}")).await;
    assert_eq!(status, 204);
    assert_eq!(w.stored_token(device_b).await, Some(tok(0xcd)));
    // Deleting one's own device removes it.
    let (status, _) = w.app.delete(&token_a, &format!("/v1/devices/{device_a}")).await;
    assert_eq!(status, 204);
    let left: Vec<(Uuid,)> = sqlx::query_as("SELECT user_id FROM devices")
        .fetch_all(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(left, [(b,)]);

    // Refusals.
    for bad in [
        json!({ "apns_token": "not hex", "environment": "production", "bundle_id": TOPIC }),
        json!({ "apns_token": "", "environment": "production", "bundle_id": TOPIC }),
        json!({ "apns_token": tok(1), "environment": "staging", "bundle_id": TOPIC }),
        json!({ "apns_token": tok(1), "environment": "production", "bundle_id": "a b" }),
        json!({ "apns_token": tok(1), "environment": "production" }),
        // A bundle id the service is not configured for.
        json!({ "apns_token": tok(1), "environment": "production", "bundle_id": "com.example.other" }),
    ] {
        assert_eq!(
            w.put_device(&token_a, Uuid::new_v4(), bad.clone()).await,
            400,
            "{bad}"
        );
    }
    let r = w
        .app
        .http
        .put(w.app.url("/v1/devices/not-a-uuid"))
        .bearer_auth(&token_a)
        .json(&body(&tok(1)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    let r = w
        .app
        .http
        .put(w.app.url(&format!("/v1/devices/{}", Uuid::new_v4())))
        .json(&body(&tok(1)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
}

#[tokio::test]
async fn a_user_has_at_most_ten_devices() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user().await;
    let body = |t: &str| json!({ "apns_token": t, "environment": "production", "bundle_id": TOPIC });
    let mut devices = Vec::new();
    for n in 1..=10 {
        devices.push(w.device(&token, &tok(n), "production").await);
    }
    // An eleventh is refused and stored nowhere.
    let eleventh = Uuid::new_v4();
    let r = w
        .app
        .http
        .put(w.app.url(&format!("/v1/devices/{eleventh}")))
        .bearer_auth(&token)
        .json(&body(&tok(11)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    let answer: Value = r.json().await.unwrap();
    assert_eq!(answer["error"]["code"], "invalid_request", "{answer}");
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM devices")
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 10);

    // Registering one of the ten again, even with a new token, is allowed.
    assert_eq!(w.put_device(&token, devices[0], body(&tok(12))).await, 204);
    // A token moved to a new device of the same user frees the row it
    // leaves, so that is allowed too.
    assert_eq!(w.put_device(&token, eleventh, body(&tok(2))).await, 204);
    assert_eq!(w.stored_token(devices[1]).await, None);
    // Another user is not counted against this one.
    let (_, other) = w.app.user().await;
    w.device(&other, &tok(13), "production").await;
    // Removing a device makes room.
    let (status, _) = w.app.delete(&token, &format!("/v1/devices/{}", devices[2])).await;
    assert_eq!(status, 204);
    assert_eq!(w.put_device(&token, Uuid::new_v4(), body(&tok(14))).await, 204);
    assert_eq!(w.put_device(&token, Uuid::new_v4(), body(&tok(15))).await, 400);

    // Ten new devices at once: no more than the cap gets in.
    let (user, token) = w.app.user().await;
    w.device(&token, &tok(20), "production").await;
    let puts = (0..20u8).map(|n| {
        let (w, token) = (&w, token.clone());
        async move { w.put_device(&token, Uuid::new_v4(), body(&tok(21 + n))).await }
    });
    let statuses = futures_util::future::join_all(puts).await;
    assert_eq!(statuses.iter().filter(|s| **s == 204).count(), 9, "{statuses:?}");
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM devices WHERE user_id = $1")
        .bind(user)
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 10);
}

#[tokio::test]
async fn with_push_off_any_bundle_id_is_accepted() {
    let db = need_db!();
    let app = start_with_pusher(db, None, |_| {}).await;
    let (_, token) = app.user().await;
    let r = app
        .http
        .put(app.url(&format!("/v1/devices/{}", Uuid::new_v4())))
        .bearer_auth(&token)
        .json(&json!({ "apns_token": tok(1), "environment": "production", "bundle_id": "com.example.other" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 204);
}

/// Through `from_config`, the path the binary takes: each reason reaches
/// each device once, on its own environment's host, with the contract's
/// payload and headers the fake accepts.
#[tokio::test]
async fn each_reason_pushes_once_to_each_device() {
    let db = need_db!();
    let apns = FakeApns::start(FakeApnsConfig::default())
        .await
        .expect("fake apns");
    let config = apns_config(&apns);
    let app = start_with_pusher(db, None, move |c| c.apns = Some(config)).await;
    let w = World { app, apns };
    let (_, token) = w.app.user().await;
    let phone = w.device(&token, &tok(1), "production").await;
    let dev_phone = w.device(&token, &tok(2), "sandbox").await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    approval(&mut d, 1).await;
    request(
        &mut d,
        2,
        "pr.open",
        json!({ "repo": "acme/web", "head": "nanode/fix", "base": "main", "title": "Fix it", "body": "" }),
    )
    .await;
    request(
        &mut d,
        3,
        "artifact.link",
        json!({ "kind": "preview", "title": "Preview", "url": "https://example.com/app" }),
    )
    .await;
    let done = d.event(turn_completed(2, turn)).await.unwrap();

    let pushes = w.pushes(6).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        w.apns.pushes().len(),
        6,
        "no push for the preview or anything else"
    );
    let pr_seq: i64 = sqlx::query_scalar(
        "SELECT seq FROM events WHERE thread_id = $1 AND type = 'artifact.created' AND data->>'kind' = 'pull_request'",
    )
    .bind(thread)
    .fetch_one(&w.app.db.pool)
    .await
    .unwrap();
    let expected = [
        ("needs_input", seq_of(&w.app, thread, "approval.requested").await),
        ("artifact", pr_seq),
        ("turn_done", done),
    ];
    for (kind, seq) in expected {
        for (device_token, environment) in [(tok(1), "production"), (tok(2), "sandbox")] {
            let matching: Vec<&ApnsPush> = pushes
                .iter()
                .filter(|p| p.device_token == device_token && p.payload.as_ref().unwrap()["kind"] == kind)
                .collect();
            assert_eq!(matching.len(), 1, "{kind} to {environment}: {pushes:#?}");
            let p = matching[0];
            assert!(p.delivered() && p.http2, "{p:?}");
            assert_eq!(p.environment, environment);
            assert_eq!(p.topic.as_deref(), Some(TOPIC));
            assert_eq!(p.push_type.as_deref(), Some("alert"));
            assert_eq!(p.priority.as_deref(), Some("10"));
            assert_eq!(
                p.collapse_id.as_deref(),
                Some(format!("{thread}:{kind}").as_str())
            );
            let payload = p.payload.as_ref().unwrap();
            assert_eq!(payload["thread_id"], thread.to_string());
            assert_eq!(payload["seq"], seq);
            assert_eq!(payload.as_object().unwrap().len(), 4, "{payload}");
            assert_eq!(payload["aps"]["thread-id"], thread.to_string());
        }
    }
    let _ = (phone, dev_phone);
}

#[tokio::test]
async fn a_flag_that_is_off_sends_nothing_for_its_reason() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user().await;
    w.device(&token, &tok(1), "production").await;
    let (status, body) = w
        .app
        .patch(
            &token,
            "/v1/me/settings",
            json!({ "notify": { "turn_done": false } }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    d.event(turn_completed(2, turn)).await.unwrap();
    // The next turn asks for approval: that flag is still on. One job runs
    // at a time, so once it is pushed the turn's job is done. A turn needs
    // an input of its own, so the user writes again first.
    w.app.message(&token, thread, "m-2", "more").await;
    let turn = open_turn(&w.app, thread, &mut d, 3).await;
    approval(&mut d, 1).await;
    let pushes = w.pushes(1).await;
    assert_eq!(pushes.len(), 1, "{pushes:#?}");
    assert_eq!(pushes[0].payload.as_ref().unwrap()["kind"], "needs_input");
    let _ = turn;
}

#[tokio::test]
async fn presence_decides_per_device() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user().await;
    let watching = w.device(&token, &tok(1), "production").await;
    let elsewhere = w.device(&token, &tok(2), "production").await;
    let gone = w.device(&token, &tok(3), "production").await;
    let backgrounded = w.device(&token, &tok(4), "production").await;
    let no_socket = w.device(&token, &tok(5), "production").await;
    let thread = w.app.thread(&token).await;
    let other_thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    let foreground = |t: Uuid| json!({ "op": "presence", "state": "foreground", "thread_id": t });
    let mut watching_socket = socket(&w.app, &token, watching, foreground(thread)).await;
    let _elsewhere = socket(&w.app, &token, elsewhere, foreground(other_thread)).await;
    let gone_socket = socket(&w.app, &token, gone, foreground(thread)).await;
    let _backgrounded = socket(
        &w.app,
        &token,
        backgrounded,
        json!({ "op": "presence", "state": "background" }),
    )
    .await;
    drop(gone_socket);
    let deadline = Instant::now() + WAIT;
    while w
        .app
        .core
        .hub
        .devices_on_screen(w.app.user_of(&token).await, thread)
        != [watching]
    {
        assert!(Instant::now() < deadline, "the closed socket is forgotten");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    d.event(turn_completed(2, turn)).await.unwrap();
    let pushes = w.pushes(4).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut to: Vec<String> = w.apns.pushes().iter().map(|p| p.device_token.clone()).collect();
    to.sort();
    assert_eq!(to, [tok(2), tok(3), tok(4), tok(5)], "{pushes:#?}");
    let _ = (elsewhere, no_socket);

    // Once the app leaves the thread, the device is pushed to again.
    watching_socket
        .send_json(json!({ "op": "presence", "state": "foreground" }))
        .await;
    sync(&mut watching_socket).await;
    approval(&mut d, 1).await;
    let pushes = w.pushes(9).await;
    assert!(
        pushes[4..].iter().any(|p| p.device_token == tok(1)),
        "{pushes:#?}"
    );
}

/// Presence is read per user: another user's socket that names the same
/// device id and has the thread on screen does not stop the push.
#[tokio::test]
async fn presence_is_per_user() {
    let db = need_db!();
    let w = World::start(db).await;
    let (a, token_a) = w.app.user().await;
    let (b, token_b) = w.app.user().await;
    let device = w.device(&token_a, &tok(1), "production").await;
    let thread = w.app.thread(&token_a).await;
    let (mut d, _) = w.app.running_daemon(&token_a, thread).await;

    let _other = socket(
        &w.app,
        &token_b,
        device,
        json!({ "op": "presence", "state": "foreground", "thread_id": thread }),
    )
    .await;
    assert_eq!(w.app.core.hub.devices_on_screen(b, thread), [device]);
    assert!(w.app.core.hub.devices_on_screen(a, thread).is_empty());

    approval(&mut d, 1).await;
    let pushes = w.pushes(1).await;
    assert_eq!(pushes[0].device_token, tok(1));
    assert!(pushes[0].delivered());
}

#[tokio::test]
async fn a_dead_token_is_removed_and_not_tried_again() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user().await;
    let fine = w.device(&token, &tok(9), "production").await;
    // Each answer that says the token is of no use for its row.
    let dead = [
        (410, "Unregistered", "production"),
        (400, "BadDeviceToken", "sandbox"),
        (400, "Unregistered", "production"),
        (400, "DeviceTokenNotForTopic", "production"),
    ];
    let mut dead_devices = Vec::new();
    for (n, (status, reason, environment)) in (1u8..).zip(dead) {
        dead_devices.push(w.device(&token, &tok(n), environment).await);
        w.apns.answer(&tok(n), Answer::error(status, reason));
    }
    // A refusal about the topic is about the service's settings, not the
    // device: its token is kept.
    let topic_refused = w.device(&token, &tok(8), "production").await;
    w.apns.answer(&tok(8), Answer::error(400, "TopicDisallowed"));
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    approval(&mut d, 1).await;
    w.pushes(6).await;
    // The second job starts only after the first is done (one at a time
    // per user). It goes to the two devices that still have a token.
    approval(&mut d, 2).await;
    let pushes = w.pushes(8).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(w.apns.pushes().len(), 8, "{pushes:#?}");
    let mut second: Vec<&str> = pushes[6..].iter().map(|p| p.device_token.as_str()).collect();
    second.sort_unstable();
    let mut expected = [tok(8), tok(9)];
    expected.sort_unstable();
    assert_eq!(second, expected, "{pushes:#?}");
    for device in dead_devices {
        assert_eq!(w.stored_token(device).await, None);
    }
    assert_eq!(w.stored_token(fine).await, Some(tok(9)));
    assert_eq!(w.stored_token(topic_refused).await, Some(tok(8)));
}

/// A dead-token answer about a send removes only the row that send read: a
/// device that registered again (here, to fix its environment) while the
/// send was in flight keeps its token.
#[tokio::test]
async fn a_device_registered_again_during_a_failing_send_keeps_its_token() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user().await;
    let answers = [(400, "BadDeviceToken"), (410, "Unregistered")];
    let mut devices = Vec::new();
    for (n, (status, reason)) in (1u8..).zip(answers) {
        devices.push(w.device(&token, &tok(n), "production").await);
        w.apns.answer_times(&tok(n), Answer::held(status, reason), 1);
    }
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    approval(&mut d, 1).await;
    w.pushes(2).await;
    for (n, device) in (1u8..).zip(&devices) {
        let again = json!({ "apns_token": tok(n), "environment": "sandbox", "bundle_id": TOPIC });
        assert_eq!(w.put_device(&token, *device, again).await, 204);
    }
    w.apns.release_held();
    // The next job of the user starts once the first one, and what it did
    // with the answers, is done.
    approval(&mut d, 2).await;
    let pushes = w.pushes(4).await;
    let mut first: Vec<u16> = pushes[..2].iter().map(|p| p.status).collect();
    first.sort_unstable();
    assert_eq!(first, [400, 410], "{pushes:#?}");
    for (n, device) in (1u8..).zip(devices) {
        assert_eq!(w.stored_token(device).await, Some(tok(n)));
        let resent = pushes[2..]
            .iter()
            .find(|p| p.device_token == tok(n))
            .unwrap_or_else(|| panic!("no second push to device {n}: {pushes:#?}"));
        assert!(
            resent.delivered() && resent.environment == "sandbox",
            "{resent:?}"
        );
    }
}

/// A row whose bundle id is not in `APNS_TOPICS` (registered before the
/// list changed) is not pushed to.
#[tokio::test]
async fn a_device_outside_the_topics_is_not_pushed() {
    let db = need_db!();
    let w = World::start(db).await;
    let (user, token) = w.app.user().await;
    w.device(&token, &tok(1), "production").await;
    sqlx::query(
        "INSERT INTO devices (user_id, device_id, apns_token, environment, bundle_id)
         VALUES ($1, $2, $3, 'production', 'com.example.other')",
    )
    .bind(user)
    .bind(Uuid::new_v4())
    .bind(tok(2))
    .execute(&w.app.db.pool)
    .await
    .unwrap();
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    approval(&mut d, 1).await;
    let pushes = w.pushes(1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.apns.pushes().len(), 1, "{pushes:#?}");
    assert_eq!(pushes[0].device_token, tok(1));
}

/// A device Apple answers 429 for (too many pushes to it) waits for its
/// retries without a send slot: with one slot, another user's push goes
/// out meanwhile, and so does the same push to the user's other device.
#[tokio::test]
async fn a_device_answering_429_holds_up_no_one_else() {
    let db = need_db!();
    let w = World::start_tuned(db, |s| {
        s.concurrency = 1;
        s.retries = 2;
        s.retry_backoff = Duration::from_millis(400);
    })
    .await;
    let (_, token_a) = w.app.user().await;
    let (_, token_b) = w.app.user().await;
    w.device(&token_a, &tok(1), "production").await;
    w.device(&token_a, &tok(2), "production").await;
    w.device(&token_b, &tok(3), "production").await;
    w.apns.answer(&tok(1), Answer::error(429, "TooManyRequests"));
    let thread_a = w.app.thread(&token_a).await;
    let thread_b = w.app.thread(&token_b).await;
    let (mut da, _) = w.app.running_daemon(&token_a, thread_a).await;
    let (mut dbn, _) = w.app.running_daemon(&token_b, thread_b).await;

    approval(&mut da, 1).await;
    w.pushes(2).await;
    approval(&mut dbn, 1).await;
    let pushes = w.pushes(5).await;
    let at = |t: &str| -> Vec<usize> {
        pushes
            .iter()
            .enumerate()
            .filter(|(_, p)| p.device_token == t)
            .map(|(i, _)| i)
            .collect()
    };
    let throttled = at(&tok(1));
    assert_eq!(throttled.len(), 3, "{pushes:#?}");
    assert!(pushes[at(&tok(2))[0]].delivered(), "{pushes:#?}");
    let b = at(&tok(3));
    assert!(pushes[b[0]].delivered(), "{pushes:#?}");
    assert!(
        b[0] < throttled[1],
        "the other user's push waited for the retries: {pushes:#?}"
    );
}

/// One user's flood of pushes (a sandbox opening and closing turns, say)
/// neither delays nor pushes out another user's push, and is itself cut
/// down to what the device would show.
#[tokio::test]
async fn a_user_who_floods_delays_no_one_else() {
    let db = need_db!();
    let w = World::start_tuned(db, |s| {
        s.concurrency = 1;
        s.retries = 2;
        s.retry_backoff = Duration::from_millis(300);
    })
    .await;
    let (_, token_a) = w.app.user().await;
    let (_, token_b) = w.app.user().await;
    // Every push to the flooder's phone is slow: 429, then two retries.
    w.device(&token_a, &tok(1), "production").await;
    w.apns.answer(&tok(1), Answer::error(429, "TooManyRequests"));
    w.device(&token_b, &tok(2), "production").await;
    let thread_a = w.app.thread(&token_a).await;
    let thread_b = w.app.thread(&token_b).await;
    let (mut da, _) = w.app.running_daemon(&token_a, thread_a).await;
    let (mut dbn, _) = w.app.running_daemon(&token_b, thread_b).await;

    for id in 1..=20 {
        approval(&mut da, id).await;
    }
    let started = Instant::now();
    approval(&mut dbn, 1).await;
    loop {
        if w.apns.delivered().iter().any(|p| p.device_token == tok(2)) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the other user's push is stuck behind the flood: {:#?}",
            w.apns.pushes()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // It did not wait behind more than the flooder's first push (three
    // requests); one queue for everyone would put it behind twenty.
    let pushes = w.apns.pushes();
    let b = pushes.iter().position(|p| p.device_token == tok(2)).unwrap();
    let before = pushes[..b].iter().filter(|p| p.device_token == tok(1)).count();
    assert!(
        before <= 3,
        "{before} requests for the flooder went first: {pushes:#?}"
    );
    // Twenty approvals of one thread are at most a few pushes: one in
    // flight, the rest replaced by the newest.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let to_a = w
        .apns
        .pushes()
        .iter()
        .filter(|p| p.device_token == tok(1))
        .count();
    assert!(to_a <= 9, "{to_a} requests for the flooder");
}

/// A user with many devices is sent to a few devices at a time.
#[tokio::test]
async fn many_devices_of_one_user_are_sent_to_a_few_at_a_time() {
    let db = need_db!();
    let w = World::start_tuned(db, |s| {
        s.concurrency = 8;
        s.request_timeout = Duration::from_secs(60);
    })
    .await;
    let (_, token) = w.app.user().await;
    for n in 1..=10 {
        w.device(&token, &tok(n), "production").await;
        w.apns.answer(&tok(n), Answer::Hang);
    }
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    approval(&mut d, 1).await;
    w.pushes(4).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.apns.pushes().len(), 4, "{:#?}", w.apns.pushes());
    nanode_control::app::shutdown(&w.app.core).await;
}

#[tokio::test]
async fn an_expired_provider_token_is_renewed_once() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user().await;
    w.device(&token, &tok(1), "production").await;
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    approval(&mut d, 1).await;
    let first = w.pushes(1).await[0].clone();
    assert!(first.delivered());
    // An hour later, as far as the fake can tell.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    w.apns.expire_tokens_issued_before_now();
    approval(&mut d, 2).await;
    let pushes = w.pushes(3).await;
    assert_eq!(pushes[1].reason.as_deref(), Some("ExpiredProviderToken"));
    assert_eq!(pushes[1].token_iat, first.token_iat, "the cached token was tried");
    assert!(pushes[2].delivered());
    assert!(pushes[2].token_iat > first.token_iat, "a new token was made");

    // A token refused even when new is tried once more, not again.
    w.apns.answer(&tok(1), Answer::error(403, "ExpiredProviderToken"));
    approval(&mut d, 3).await;
    w.pushes(5).await;
    w.apns.clear_answer(&tok(1));
    approval(&mut d, 4).await;
    let pushes = w.pushes(6).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(w.apns.pushes().len(), 6, "{pushes:#?}");
    assert!(pushes[5].delivered());
}

#[tokio::test]
async fn server_errors_are_retried_then_dropped_without_touching_the_thread() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user().await;
    let device = w.device(&token, &tok(1), "production").await;
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    // One failure, then delivered.
    w.apns
        .answer_times(&tok(1), Answer::error(500, "InternalServerError"), 1);
    approval(&mut d, 1).await;
    let pushes = w.pushes(2).await;
    assert_eq!(pushes[0].status, 500);
    assert!(pushes[1].delivered());

    // Always unavailable: the first try and two retries, then dropped.
    w.apns.answer(&tok(1), Answer::error(503, "ServiceUnavailable"));
    let before = w.app.core.store.thread(thread).await.unwrap().unwrap();
    approval(&mut d, 2).await;
    let after_request = w.app.core.store.thread(thread).await.unwrap().unwrap();
    w.pushes(5).await;
    w.apns.answer(&tok(1), Answer::error(429, "TooManyRequests"));
    approval(&mut d, 3).await;
    let pushes = w.pushes(8).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.apns.pushes().len(), 8, "{pushes:#?}");
    assert!(pushes[2..].iter().all(|p| !p.delivered()));

    // The thread holds only what the requests appended; the device keeps
    // its token.
    let after = w.app.core.store.thread(thread).await.unwrap().unwrap();
    assert_eq!(after_request.last_seq, before.last_seq + 1);
    assert_eq!(after.last_seq, after_request.last_seq + 1);
    assert_eq!(after.state, "active");
    assert_eq!(w.stored_token(device).await, Some(tok(1)));
}

#[tokio::test]
async fn a_fake_that_never_answers_slows_no_commit_and_no_shutdown() {
    let db = need_db!();
    let w = World::start_tuned(db, |s| {
        s.concurrency = 8;
        s.request_timeout = Duration::from_secs(60);
    })
    .await;
    let (_, token) = w.app.user().await;
    for n in 1..=3 {
        w.device(&token, &tok(n), "production").await;
        w.apns.answer(&tok(n), Answer::Hang);
    }
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    let started = Instant::now();
    for id in 1..=5 {
        approval(&mut d, id).await;
    }
    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    d.event(turn_completed(2, turn)).await.unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "commits took {took:?}");
    w.pushes(3).await;

    let started = Instant::now();
    nanode_control::app::shutdown(&w.app.core).await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown took {:?}",
        started.elapsed()
    );
    // The sender gave up its requests rather than waiting them out.
    let deadline = Instant::now() + Duration::from_secs(3);
    while w.apns.abandoned() < 3 {
        assert!(Instant::now() < deadline, "abandoned {}", w.apns.abandoned());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A video stored through `artifact.begin`, an upload and `artifact.commit`
/// sends one `artifact` push; a screenshot stored the same way sends none.
#[tokio::test]
async fn a_committed_video_sends_a_push() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user().await;
    w.device(&token, &tok(1), "production").await;
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    for (id, kind, mime) in [(1, "screenshot", "image/png"), (3, "video", "video/mp4")] {
        let begun = request(
            &mut d,
            id,
            "artifact.begin",
            json!({ "kind": kind, "title": "Proof", "mime": mime, "bytes": 4, "duration_ms": 1200 }),
        )
        .await;
        let put_url = begun["put_url"].as_str().expect("put_url");
        let key = put_url
            .strip_prefix("memory://PUT/")
            .and_then(|k| k.split('?').next())
            .expect("a memory upload URL");
        w.app.objects.insert(key, vec![1u8; 4]);
        request(
            &mut d,
            id + 1,
            "artifact.commit",
            json!({ "artifact_id": begun["artifact_id"] }),
        )
        .await;
    }

    let pushes = w.pushes(1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.apns.pushes().len(), 1, "one push, for the video: {pushes:#?}");
    let video_seq: i64 = sqlx::query_scalar(
        "SELECT seq FROM events WHERE thread_id = $1 AND type = 'artifact.created' AND data->>'kind' = 'video'",
    )
    .bind(thread)
    .fetch_one(&w.app.db.pool)
    .await
    .unwrap();
    let payload = pushes[0].payload.as_ref().expect("payload");
    assert_eq!(payload["kind"], "artifact");
    assert_eq!(payload["seq"], video_seq);
    assert_eq!(payload["thread_id"], thread.to_string());
}

// ---- Live Activities --------------------------------------------------------

/// The key of a test's phone. Not a secret: it opens only the fake's pushes.
const LIVE_KEY: [u8; 32] = [7; 32];

/// The next news comes soon, and the same news again never.
fn live_timings(s: &mut ApnsSettings) {
    s.live = LiveTimings {
        settle: Duration::from_millis(20),
        gap: Duration::from_millis(50),
        urgent_gap: Duration::from_millis(20),
        beat: LiveTimings::default().heartbeat,
        ..LiveTimings::default()
    };
}

/// What a phone with [`LIVE_KEY`] reads in a push.
fn opened(push: &ApnsPush) -> LiveNews {
    let sealed = push.payload.as_ref().unwrap()["aps"]["content-state"]["sealed"]
        .as_str()
        .unwrap_or_else(|| panic!("no news in {push:?}"));
    let sealed = BASE64.decode(sealed).unwrap();
    let (nonce, text) = sealed.split_at(NONCE_LEN);
    let mut text = text.to_vec();
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &LIVE_KEY).unwrap());
    let plain = key
        .open_in_place(
            Nonce::try_assume_unique_for_key(nonce).unwrap(),
            Aad::from(LIVE_NEWS_SEAL_CONTEXT),
            &mut text,
        )
        .expect("the phone's key opens it");
    serde_json::from_slice(plain).unwrap()
}

impl World {
    async fn put_activity(&self, token: &str, device: Uuid, body: Value) -> u16 {
        let r = self
            .app
            .http
            .put(self.app.url(&format!("/v1/devices/{device}/activity")))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .expect("request");
        r.status().as_u16()
    }

    /// Have `device` show an activity.
    async fn activity(&self, token: &str, device: Uuid, push_token: &str) {
        let status = self.put_activity(token, device, live_body(push_token)).await;
        assert_eq!(status, 204);
    }

    /// Wait for the news in which the first thread is as `is` wants it, and
    /// return the push and the thread.
    async fn news(&self, is: impl Fn(&LiveThread) -> bool) -> (ApnsPush, LiveThread) {
        let deadline = Instant::now() + WAIT;
        loop {
            for push in self.apns.pushes().into_iter().rev() {
                if push.push_type.as_deref() == Some("liveactivity")
                    && push.payload.as_ref().unwrap()["aps"]["event"] == "update"
                    && let Some(thread) = opened(&push).threads.into_iter().next().filter(&is)
                {
                    return (push, thread);
                }
            }
            assert!(
                Instant::now() < deadline,
                "no such news: {:#?}",
                self.apns.pushes()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait for the first news with a thread in `phase`, and return its push.
    async fn first_news(&self, phase: LivePhase) -> ApnsPush {
        self.news(|t| t.phase == phase).await;
        self.apns
            .pushes()
            .into_iter()
            .find(|p| {
                p.push_type.as_deref() == Some("liveactivity")
                    && opened(p).threads.first().is_some_and(|t| t.phase == phase)
            })
            .expect("it was there")
    }

    async fn activities(&self, user: Uuid) -> usize {
        self.app.core.store.live_activities(user).await.unwrap().len()
    }

    /// Wait until the user has no activity left.
    async fn no_activity(&self, user: Uuid) {
        let deadline = Instant::now() + WAIT;
        while self.activities(user).await > 0 {
            assert!(Instant::now() < deadline, "the activity is still there");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn live_body(push_token: &str) -> Value {
    json!({
        "token": push_token,
        "key": BASE64.encode(LIVE_KEY),
        "environment": "production",
        "bundle_id": TOPIC,
        "started_at": chrono::Utc::now() - chrono::TimeDelta::minutes(1),
    })
}

fn call(
    n: i64,
    event_type: &str,
    turn: Uuid,
    id: &str,
    command: &str,
    output: Option<&str>,
) -> DaemonToControl {
    let mut item = json!({
        "id": id, "title": command, "kind": "tool_call", "tool": "bash", "channel": "shell",
        "input": { "command": command },
        "status": if output.is_some() { "ok" } else { "running" },
    });
    if let Some(text) = output {
        item["output"] = json!({ "text": text, "truncated": false, "total_bytes": text.len() });
    }
    ev(n, event_type, Some(turn), json!({ "item": item }))
}

fn input_of(item: Option<&nanode_proto::events::Item>) -> Option<String> {
    match &item?.detail {
        ItemDetail::ToolCall(call) => call.input["command"].as_str().map(str::to_owned),
        _ => None,
    }
}

#[tokio::test]
async fn a_live_activity_is_told_what_the_agent_is_at() {
    let db = need_db!();
    let w = World::start_tuned(db, live_timings).await;
    let (_, token) = w.app.user().await;
    let phone = w.device(&token, &tok(1), "production").await;
    w.device(&token, &tok(2), "production").await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    w.activity(&token, phone, &tok(9)).await;

    // The message waits for its turn.
    let (_, first) = w.news(|_| true).await;
    assert_eq!((first.thread_id, &first.phase), (thread, &LivePhase::Starting));

    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    let (_, t) = w.news(|t| t.phase == LivePhase::Working).await;
    assert!(t.now.is_none() && t.last.is_none());

    d.event(call(2, "item.started", turn, "c1", "pnpm vitest run", None))
        .await;
    let (push, t) = w
        .news(|t| input_of(t.now.as_ref()).as_deref() == Some("pnpm vitest run"))
        .await;
    assert!(t.last.is_none());
    assert!(push.delivered() && push.http2, "{push:?}");
    assert_eq!(push.device_token, tok(9));
    assert_eq!(push.topic, Some(format!("{TOPIC}.push-type.liveactivity")));
    assert_eq!(push.priority.as_deref(), Some("5"), "no one waits for a step");
    let aps = &push.payload.as_ref().unwrap()["aps"];
    assert!(aps["stale-date"].as_i64() > aps["timestamp"].as_i64());
    assert!(aps.get("alert").is_none());
    // Nothing of the thread is there for Apple to read.
    let seen = push.payload.as_ref().unwrap().to_string();
    assert!(
        !seen.contains("vitest") && !seen.contains(&thread.to_string()),
        "{seen}"
    );

    d.event(call(
        3,
        "item.completed",
        turn,
        "c1",
        "pnpm vitest run",
        Some("241 passed"),
    ))
    .await;
    d.event(call(4, "item.started", turn, "c2", "git push", None))
        .await;
    let (_, t) = w
        .news(|t| input_of(t.now.as_ref()).as_deref() == Some("git push"))
        .await;
    assert_eq!(input_of(t.last.as_ref()).as_deref(), Some("pnpm vitest run"));

    // A question is for the activity on the one phone, and an ordinary push
    // on the other.
    approval(&mut d, 1).await;
    let (push, t) = w.news(|t| t.phase == LivePhase::Asking).await;
    let ask = t.ask.unwrap();
    assert_eq!(ask.summary, "May I?");
    assert_eq!(push.priority.as_deref(), Some("10"));
    assert_eq!(
        push.payload.as_ref().unwrap()["aps"]["alert"]["body"],
        "An approval is waiting for you."
    );
    let before = w.apns.pushes().len();
    let (status, body) = w
        .app
        .post(
            &token,
            &format!("/v1/threads/{thread}/approvals/{}", ask.approval_id),
            json!({ "decision": "approved" }),
        )
        .await;
    assert_eq!(status, 204, "{body}");
    let deadline = Instant::now() + WAIT;
    while !w.apns.pushes()[before..].iter().any(|p| {
        p.push_type.as_deref() == Some("liveactivity") && opened(p).threads[0].phase == LivePhase::Working
    }) {
        assert!(Instant::now() < deadline, "the answer was not told");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    d.event(call(5, "item.completed", turn, "c2", "git push", Some("ok")))
        .await;
    d.event(item(6, "item.completed", turn, "m1", "The flash is gone."))
        .await;
    d.event(turn_completed(7, turn)).await.unwrap();
    let (push, t) = w.news(|t| t.phase == LivePhase::Ended).await;
    assert_eq!(t.said.as_deref(), Some("The flash is gone."));
    assert!(t.until.is_some() && t.end.is_some());
    let aps = &push.payload.as_ref().unwrap()["aps"];
    assert_eq!(aps["alert"]["body"], "A turn has ended.");
    assert!(aps.get("stale-date").is_none(), "an end does not go stale");

    // Each update has its own number, and the numbers rise.
    let numbers: Vec<i64> = w
        .apns
        .pushes()
        .iter()
        .filter(|p| p.push_type.as_deref() == Some("liveactivity"))
        .map(|p| opened(p).n)
        .collect();
    assert!(numbers.windows(2).all(|n| n[0] < n[1]), "{numbers:?}");
    let ordinary: Vec<String> = w
        .apns
        .pushes()
        .iter()
        .filter(|p| p.push_type.as_deref() == Some("alert"))
        .map(|p| p.device_token.clone())
        .collect();
    assert!(
        !ordinary.is_empty() && ordinary.iter().all(|t| *t == tok(2)),
        "{ordinary:?}"
    );
}

/// What the user waits for may be saved while the news is being read, before
/// the word of it has been left. The activity must not say it silently
/// first and alert for it later.
#[tokio::test]
async fn what_happens_while_the_news_is_read_alerts_when_it_is_first_told() {
    let db = need_db!();
    let w = World::start_tuned(db, live_timings).await;
    let (_, token) = w.app.user().await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    w.activity(&token, Uuid::new_v4(), &tok(9)).await;
    w.news(|t| t.phase == LivePhase::Working).await;

    // A step makes it look, and the look is held up at its first read.
    let mut held = hold_activities(&w.app).await;
    d.event(call(2, "item.started", turn, "c1", "git push", None))
        .await;
    a_look_is_held_up(&w.app).await;
    approval(&mut d, 1).await;
    sqlx::query("COMMIT").execute(&mut *held).await.unwrap();
    let push = w.first_news(LivePhase::Asking).await;
    assert_eq!(
        push.payload.unwrap()["aps"]["alert"]["body"],
        "An approval is waiting for you."
    );

    let mut held = hold_activities(&w.app).await;
    d.event(call(3, "item.completed", turn, "c1", "git push", Some("ok")))
        .await;
    a_look_is_held_up(&w.app).await;
    d.event(turn_completed(4, turn)).await.unwrap();
    sqlx::query("COMMIT").execute(&mut *held).await.unwrap();
    let push = w.first_news(LivePhase::Ended).await;
    assert_eq!(push.payload.unwrap()["aps"]["alert"]["body"], "A turn has ended.");
}

/// Let nobody read the activities until the transaction of the connection
/// returned is over.
async fn hold_activities(app: &TestApp) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
    let mut held = app.db.pool.acquire().await.unwrap();
    sqlx::query("BEGIN").execute(&mut *held).await.unwrap();
    sqlx::query("LOCK TABLE live_activities IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    held
}

/// Wait until somebody waits for the activities.
async fn a_look_is_held_up(app: &TestApp) {
    let deadline = Instant::now() + WAIT;
    loop {
        let waits: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks
             WHERE relation = 'live_activities'::regclass AND NOT granted
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
        if waits {
            return;
        }
        assert!(Instant::now() < deadline, "nobody looked");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn steps_that_come_fast_are_told_together() {
    let db = need_db!();
    let w = World::start_tuned(db, |s| {
        live_timings(s);
        s.live.gap = Duration::from_millis(700);
    })
    .await;
    let (_, token) = w.app.user().await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    w.activity(&token, Uuid::new_v4(), &tok(9)).await;
    w.news(|t| t.phase == LivePhase::Working).await;
    let began = Instant::now();
    for i in 0..20 {
        let (id, command) = (format!("c{i}"), format!("step {i}"));
        d.event(call(2 + 2 * i, "item.started", turn, &id, &command, None))
            .await;
        d.event(call(3 + 2 * i, "item.completed", turn, &id, &command, Some("ok")))
            .await;
    }
    w.news(|t| input_of(t.last.as_ref()).as_deref() == Some("step 19"))
        .await;
    let most = 2 + began.elapsed().as_millis() / 700;
    let sent = w.apns.pushes().len() as u128;
    assert!(sent <= most + 1, "{sent} pushes, at most {most} gaps");
}

#[tokio::test]
async fn an_activity_that_is_gone_is_forgotten_and_its_question_pushed() {
    let db = need_db!();
    let w = World::start_tuned(db, live_timings).await;
    let (user, token) = w.app.user().await;
    let phone = w.device(&token, &tok(1), "production").await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    open_turn(&w.app, thread, &mut d, 1).await;
    w.activity(&token, phone, &tok(9)).await;
    w.news(|t| t.phase == LivePhase::Working).await;
    w.apns.answer(&tok(9), Answer::error(410, "Unregistered"));
    approval(&mut d, 1).await;
    w.no_activity(user).await;
    let deadline = Instant::now() + WAIT;
    while !w
        .apns
        .pushes()
        .iter()
        .any(|p| p.device_token == tok(1) && p.payload.as_ref().unwrap()["kind"] == "needs_input")
    {
        assert!(Instant::now() < deadline, "{:#?}", w.apns.pushes());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The device itself is still there.
    assert_eq!(w.stored_token(phone).await, Some(tok(1)));
}

#[tokio::test]
async fn an_activity_with_nothing_to_show_is_taken_down() {
    let db = need_db!();
    let w = World::start_tuned(db, |s| {
        live_timings(s);
        s.live.grace = Duration::from_secs(1);
    })
    .await;
    let (user, token) = w.app.user().await;
    w.activity(&token, Uuid::new_v4(), &tok(9)).await;
    w.no_activity(user).await;
    let pushes = w.pushes(1).await;
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].payload.as_ref().unwrap()["aps"]["event"], "end");
}

#[tokio::test]
async fn an_activity_comes_down_once_the_user_has_seen_the_end() {
    let db = need_db!();
    let w = World::start_tuned(db, |s| {
        live_timings(s);
        s.live.settle = Duration::from_millis(300);
    })
    .await;
    let (user, token) = w.app.user().await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    w.activity(&token, Uuid::new_v4(), &tok(9)).await;
    w.news(|t| t.phase == LivePhase::Working).await;
    // The thread is open in the app, which reads on as it comes.
    let seq = d.event(turn_completed(2, turn)).await.unwrap();
    w.app.core.store.mark_read(user, thread, seq).await.unwrap();
    w.no_activity(user).await;
    let last = w.apns.pushes().pop().unwrap();
    assert_eq!(last.payload.unwrap()["aps"]["event"], "end");
}

#[tokio::test]
async fn an_activity_hears_from_the_service_while_nothing_changes_and_after_a_restart() {
    let db = need_db!();
    let w = World::start_tuned(db, |s| {
        live_timings(s);
        s.live.beat = Duration::from_millis(300);
    })
    .await;
    let (_, token) = w.app.user().await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    open_turn(&w.app, thread, &mut d, 1).await;
    w.activity(&token, Uuid::new_v4(), &tok(9)).await;
    let pushes = w.pushes(4).await;
    assert_eq!(pushes.last().unwrap().priority.as_deref(), Some("5"));

    // A sender that has only the database to go by.
    let again = FakeApns::start(FakeApnsConfig::default())
        .await
        .expect("fake apns");
    let mut settings = fast_settings(&again);
    live_timings(&mut settings);
    ApnsSender::new(settings).expect("sender").started(&w.app.core);
    let after = World {
        app: w.app,
        apns: again,
    };
    let (push, _) = after.news(|t| t.phase == LivePhase::Working).await;
    assert!(opened(&push).n > opened(pushes.last().unwrap()).n);
}

#[tokio::test]
async fn activity_routes_check_what_they_are_given() {
    let db = need_db!();
    let w = World::start_tuned(db, live_timings).await;
    let (user, token) = w.app.user().await;
    let (other, other_token) = w.app.user().await;
    let device = Uuid::new_v4();
    let bad = |key: &str, value: Value| {
        let mut body = live_body(&tok(9));
        body[key] = value;
        body
    };
    for body in [
        bad("token", json!("not hex")),
        bad("token", json!("")),
        bad("key", json!("c2hvcnQ=")),
        bad("key", json!("not base64")),
        bad("environment", json!("staging")),
        bad("bundle_id", json!("com.example.other")),
    ] {
        assert_eq!(w.put_activity(&token, device, body.clone()).await, 400, "{body}");
    }
    assert_eq!(w.put_activity("nonsense", device, live_body(&tok(9))).await, 401);
    assert_eq!(w.activities(user).await, 0);

    // The key is not kept as it came.
    w.activity(&token, device, &tok(9)).await;
    let kept: Vec<u8> = sqlx::query_scalar("SELECT key_ciphertext FROM live_activities WHERE user_id = $1")
        .bind(user)
        .fetch_one(&w.app.db.pool)
        .await
        .unwrap();
    let key = BASE64.encode(LIVE_KEY);
    assert!(!kept.windows(8).any(|w| key.as_bytes().windows(8).any(|k| k == w)));

    // A token belongs to one device, also across users.
    w.activity(&other_token, device, &tok(9)).await;
    assert_eq!((w.activities(user).await, w.activities(other).await), (0, 1));
    // Another user's route says nothing about it.
    for (token, left) in [(&token, 1), (&other_token, 0), (&other_token, 0)] {
        let (status, _) = w
            .app
            .delete(token, &format!("/v1/devices/{device}/activity"))
            .await;
        assert_eq!((status, w.activities(other).await), (204, left));
    }

    // A device that signs out takes its activity with it.
    w.activity(&token, device, &tok(9)).await;
    let (status, _) = w.app.delete(&token, &format!("/v1/devices/{device}")).await;
    assert_eq!((status, w.activities(user).await), (204, 0));

    for n in 0..10 {
        w.activity(&token, Uuid::new_v4(), &tok(20 + n)).await;
    }
    assert_eq!(
        w.put_activity(&token, Uuid::new_v4(), live_body(&tok(40))).await,
        400
    );
}

#[tokio::test]
async fn with_push_off_an_activity_is_refused() {
    let db = need_db!();
    let app = start_with_pusher(db, None, |_| {}).await;
    let (_, token) = app.user().await;
    let r = app
        .http
        .put(app.url(&format!("/v1/devices/{}/activity", Uuid::new_v4())))
        .bearer_auth(&token)
        .json(&live_body(&tok(9)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
}

#[tokio::test]
async fn an_activity_says_what_the_agent_waits_for_and_why_a_turn_failed() {
    let db = need_db!();
    let w = World::start_tuned(db, live_timings).await;
    let (_, token) = w.app.user().await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    let turn = open_turn(&w.app, thread, &mut d, 1).await;
    w.activity(&token, Uuid::new_v4(), &tok(9)).await;
    let task =
        json!({ "task_id": "t1", "title": "the checks", "command": "gh pr checks --watch", "notify": true });
    d.event(ev(2, "task.started", Some(turn), task)).await;
    d.event(item(3, "item.completed", turn, "m1", "I'll wait for the checks."))
        .await;
    let (_, t) = w.news(|t| t.phase == LivePhase::Waiting).await;
    assert_eq!(t.task.as_deref(), Some("the checks"));

    // It ended: the agent is at work again, though it has not said at what.
    let seen = w.apns.pushes().len();
    d.event(ev(
        4,
        "task.ended",
        Some(turn),
        json!({ "task_id": "t1", "status": "exited", "exit_code": 0, "duration_ms": 9 }),
    ))
    .await;
    let pushes = w.pushes(seen + 1).await;
    let t = &opened(pushes.last().unwrap()).threads[0];
    assert_eq!((&t.phase, &t.task), (&LivePhase::Working, &None));

    d.event(ev(
        5,
        "turn.completed",
        Some(turn),
        json!({ "status": "failed", "duration_ms": 5, "error": { "code": "internal", "message": "It broke." } }),
    ))
    .await
    .unwrap();
    let (_, t) = w.news(|t| t.phase == LivePhase::Ended).await;
    assert_eq!(t.end.unwrap().error.unwrap().message, "It broke.");
    assert!(t.said.is_none());

    // The user opened the thread: there is nothing left to tell them.
    let seq = seq_of(&w.app, thread, "turn.completed").await;
    let store = &w.app.core.store;
    let user = w.app.user_of(&token).await;
    let hour_ago = chrono::Utc::now() - chrono::TimeDelta::hours(1);
    let mut look = LastLook::default();
    let first = store.live_threads(user, hour_ago, &mut look).await.unwrap();
    assert_eq!(first.len(), 1);
    // Nothing moved: the same, from the last look.
    let again = store.live_threads(user, hour_ago, &mut look).await.unwrap();
    assert_eq!(again, first);
    // It ended before what is asked for now.
    let now = chrono::Utc::now();
    assert!(store.live_threads(user, now, &mut look).await.unwrap().is_empty());
    store.mark_read(user, thread, seq).await.unwrap();
    assert!(
        store
            .live_threads(user, hour_ago, &mut look)
            .await
            .unwrap()
            .is_empty()
    );
}

/// APNs refuses the activity for good (its topic, say): it is tried again
/// soon once, then less and less often, not at every beat.
#[tokio::test]
async fn a_refused_activity_is_tried_less_and_less_often() {
    let db = need_db!();
    let beat = Duration::from_millis(100);
    let w = World::start_tuned(db, |s| {
        live_timings(s);
        s.live.beat = beat;
    })
    .await;
    let (user, token) = w.app.user().await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;
    open_turn(&w.app, thread, &mut d, 1).await;
    w.apns.answer(&tok(9), Answer::error(403, "TopicDisallowed"));
    let shown = Instant::now();
    w.activity(&token, Uuid::new_v4(), &tok(9)).await;

    // One, two, four and eight beats between them.
    w.pushes(5).await;
    let waited = shown.elapsed();
    assert!(waited >= beat * 15, "five tries within {waited:?}");
    assert_eq!(w.activities(user).await, 1);

    // One with a new token is another activity: it starts over at once.
    w.activity(&token, Uuid::new_v4(), &tok(10)).await;
    w.news(|t| t.phase == LivePhase::Working).await;
}
