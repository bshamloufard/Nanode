//! Push notifications: the device routes, presence, and the APNs sender
//! against the fake of Apple's service (`nanode_fakes::apns`). Fake-only.

mod common;

use std::time::{Duration, Instant};

use common::apns::*;
use common::*;
use nanode_fakes::apns::{Answer, ApnsPush, FakeApns, FakeApnsConfig};
use serde_json::{Value, json};
use uuid::Uuid;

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
    let app = TestApp::start(db).await;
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
    let app = TestApp::start_full(db, |_| {}, move |c| c.apns = Some(config), None).await;
    let w = World { app, apns };
    let (_, token) = w.app.user().await;
    let phone = w.device(&token, &tok(1), "production").await;
    let dev_phone = w.device(&token, &tok(2), "sandbox").await;
    let thread = w.app.thread_with_repo(&token).await;
    let (mut d, _) = w.app.running_daemon(&token, thread).await;

    let turn = w.app.open_turn(&mut d, thread, 1).await;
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
    let turn = w.app.open_turn(&mut d, thread, 1).await;
    d.event(turn_completed(2, turn)).await.unwrap();
    // The next turn asks for approval: that flag is still on. One job runs
    // at a time, so once it is pushed the turn's job is done. A turn needs
    // an input of its own, so the user writes again first.
    w.app.message(&token, thread, "m-2", "more").await;
    let turn = w.app.open_turn(&mut d, thread, 3).await;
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
    let user = w.app.user_of(&token).await;
    eventually("the closed socket is forgotten", async || {
        w.app.core.hub.devices_on_screen(user, thread) == [watching]
    })
    .await;

    let turn = w.app.open_turn(&mut d, thread, 1).await;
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
    let before = w.app.row(thread).await;
    approval(&mut d, 2).await;
    let after_request = w.app.row(thread).await;
    w.pushes(5).await;
    w.apns.answer(&tok(1), Answer::error(429, "TooManyRequests"));
    approval(&mut d, 3).await;
    let pushes = w.pushes(8).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.apns.pushes().len(), 8, "{pushes:#?}");
    assert!(pushes[2..].iter().all(|p| !p.delivered()));

    // The thread holds only what the requests appended; the device keeps
    // its token.
    let after = w.app.row(thread).await;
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
    let turn = w.app.open_turn(&mut d, thread, 1).await;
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
