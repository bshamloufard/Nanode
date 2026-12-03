//! Push notifications: the device routes, presence, and the APNs sender
//! against the fake of Apple's service (`nanode_fakes::apns`). Fake-only.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use nanode_control::config::{ApnsConfig, Config};
use nanode_control::push::{ApnsSettings, Pusher, apns::ApnsSender};
use nanode_control::{Deps, ProviderHandle};
use nanode_fakes::apns::{Answer, ApnsPush, FakeApns, FakeApnsConfig};
use nanode_proto::Secret;
use nanode_proto::daemon::ControlToDaemon;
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
        let app = start_with_pusher(db, Some(sender), |_| {}).await;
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
    let (a, token_a) = w.app.user();
    let (b, token_b) = w.app.user();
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
    let (_, token) = w.app.user();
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
    let (_, token) = w.app.user();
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
    // at a time, so once it is pushed the turn's job is done.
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
    let (_, token) = w.app.user();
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

#[tokio::test]
async fn a_dead_token_is_removed_and_not_tried_again() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user();
    let unregistered = w.device(&token, &tok(1), "production").await;
    let bad = w.device(&token, &tok(2), "sandbox").await;
    let fine = w.device(&token, &tok(3), "production").await;
    w.apns.answer(&tok(1), Answer::error(410, "Unregistered"));
    w.apns.answer(&tok(2), Answer::error(400, "BadDeviceToken"));
    let thread = w.app.thread(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    approval(&mut d, 1).await;
    w.pushes(3).await;
    // The second job starts only after the first is done (one at a time).
    approval(&mut d, 2).await;
    let pushes = w.pushes(4).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(w.apns.pushes().len(), 4, "{pushes:#?}");
    assert_eq!(pushes[3].device_token, tok(3));
    assert_eq!(w.stored_token(unregistered).await, None);
    assert_eq!(w.stored_token(bad).await, None);
    assert_eq!(w.stored_token(fine).await, Some(tok(3)));
}

#[tokio::test]
async fn an_expired_provider_token_is_renewed_once() {
    let db = need_db!();
    let w = World::start(db).await;
    let (_, token) = w.app.user();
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
    let (_, token) = w.app.user();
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
    let (_, token) = w.app.user();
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
