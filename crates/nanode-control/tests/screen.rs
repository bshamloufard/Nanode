//! The screen in the control plane: the live view and the desktop's control,
//! against real Postgres, the stub provider and an in-test daemon.

mod common;

use std::time::Duration;

use chrono::{DateTime, Utc};
use common::*;
use nanode_proto::client::{ClientOp, ServerMsg, Subscribe, ThreadPatch};
use nanode_proto::common::{ControlHolder, DesktopInfo};
use nanode_proto::daemon::{ControlCall, ControlToDaemon, DaemonToControl, Response, Status};
use reqwest::Method;
use serde_json::{Value, json};
use uuid::Uuid;

async fn start(db: TestDb) -> TestApp {
    TestApp::start_with(db, sleepy).await
}

/// The bridge's path the stand-in daemon answers (`desktop.start`'s
/// `web_path`).
const WEB_PATH: &str = "/web-0123456789abcdef/";

/// Answer the next `desktop.start` with a web port and [`WEB_PATH`].
async fn answer_start(d: &mut DaemonConn, web_port: u16) {
    answer_start_with(
        d,
        json!({ "display": ":1", "web_port": web_port, "web_path": WEB_PATH }),
    )
    .await;
}

/// Answer the next `desktop.start` with `result`.
async fn answer_start_with(d: &mut DaemonConn, result: Value) {
    let id = d
        .until(|m| match m {
            ControlToDaemon::Req(r) if matches!(r.call, ControlCall::DesktopStart(_)) => Some(r.id),
            _ => None,
        })
        .await;
    d.answer(id, result).await;
}

fn live_view_path(thread: Uuid) -> String {
    format!("/v1/threads/{thread}/desktop/live-view")
}

/// Ask for a live view while the daemon answers `desktop.start`.
async fn live_view(app: &TestApp, token: &str, thread: Uuid, d: &mut DaemonConn) -> (u16, Value) {
    let asked = app.later(Method::POST, token, &live_view_path(thread));
    answer_start(d, 6080).await;
    asked.await.unwrap()
}

fn desktop_status(running: bool, control: ControlHolder, mark: i64) -> DaemonToControl {
    let mut s: Status = status(None, mark);
    s.desktop = DesktopInfo { running, control };
    DaemonToControl::Status(s)
}

fn revoked(app: &TestApp) -> Vec<String> {
    app.provider.with(|s| s.revoked.clone())
}

#[tokio::test]
async fn a_live_view_starts_the_desktop_once_signs_a_url_and_is_revoked_when_it_stops() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    sqlx::query("UPDATE threads SET last_used_at = now() - interval '1 hour' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let used = app.row(thread).await.last_used_at;

    let asked = Utc::now();
    let (status, body) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["kind"], "novnc_page");
    assert_eq!(
        body["url"],
        "http://127.0.0.1:9/tok-1/web-0123456789abcdef/vnc.html?autoconnect=true&reconnect=false\
         &path=tok-1%2Fweb-0123456789abcdef%2Fwebsockify"
    );
    let expires: DateTime<Utc> = body["expires_at"].as_str().unwrap().parse().unwrap();
    assert!(expires > asked + chrono::Duration::minutes(14));
    assert!(expires <= Utc::now() + chrono::Duration::hours(1));
    assert_eq!(
        app.provider.with(|s| s.exposed.clone()),
        [("m-1".to_owned(), 6080, "h-1".to_owned())]
    );
    let more = d.drain(Duration::from_millis(300)).await;
    assert!(
        !more.iter().any(|m| matches!(m, ControlToDaemon::Req(_))),
        "desktop.start was asked once: {more:?}"
    );
    assert!(
        app.row(thread).await.last_used_at > used,
        "a live-view request is a use"
    );
    let mentions: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM events WHERE data::text LIKE '%tok-1%')
              + (SELECT count(*) FROM daemon_requests WHERE result::text LIKE '%tok-1%')",
    )
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(mentions, 0, "the URL is stored nowhere");
    let path_mentions: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM events WHERE data::text LIKE '%web-0123456789abcdef%')
              + (SELECT count(*) FROM daemon_requests WHERE result::text LIKE '%web-0123456789abcdef%')",
    )
    .fetch_one(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(path_mentions, 0, "the bridge's path is stored nowhere");

    // The desktop runs, then stops: the URL is revoked.
    d.send(&desktop_status(true, ControlHolder::Agent, 0)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(revoked(&app).is_empty());
    d.send(&desktop_status(false, ControlHolder::Agent, 0)).await;
    eventually("revoked on stop", || async { revoked(&app) == ["h-1"] }).await;
    assert_eq!(app.core.live_views.count(thread), 0);

    // A `desktop.state` event saying it stopped does the same.
    let (status, _) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200);
    d.event(ev(
        1,
        "desktop.state",
        None,
        json!({ "running": false, "control": "agent", "reason": "stopped" }),
    ))
    .await
    .expect("appended");
    eventually("revoked on desktop.state", || async {
        revoked(&app) == ["h-1", "h-2"]
    })
    .await;
}

#[tokio::test]
async fn live_views_are_revoked_on_pause_and_on_delete_and_keep_nothing_awake() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 60, 3600).await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mark = d.next_input().await;
    d.send(&desktop_status(false, ControlHolder::Agent, mark)).await;
    eventually("the input is delivered", || async {
        app.row(thread).await.delivered_input_seq == mark
    })
    .await;

    let (status, _) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200);
    // A running desktop, watched, with the user's last request an hour ago:
    // the thread pauses all the same.
    d.send(&desktop_status(true, ControlHolder::Agent, mark)).await;
    sqlx::query(
        "UPDATE threads SET last_used_at = now() - interval '1 hour',
                            state_since = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(thread)
    .execute(&app.db.pool)
    .await
    .unwrap();
    for _ in 0..3 {
        d.send(&desktop_status(true, ControlHolder::Agent, mark)).await;
    }
    app.core.tick().await.unwrap();
    app.wait_state(thread, "pausing").await;
    eventually("revoked on pause", || async { revoked(&app) == ["h-1"] }).await;
    let n = d.write_capsule(thread, true, mark).await;
    assert_eq!(n, Some(1));
    assert_eq!(d.closed().await, GOING_AWAY);
    app.wait_state(thread, "warm").await;
    let (status, body) = app.post(&token, &live_view_path(thread), json!({})).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "thread_not_active");

    // Deleting an active thread revokes its live view too.
    let other = app.thread(&token).await;
    let (mut d2, _) = app.running_daemon(&token, other).await;
    let (status, _) = live_view(&app, &token, other, &mut d2).await;
    assert_eq!(status, 200);
    let (status, _) = app.delete(&token, &format!("/v1/threads/{other}")).await;
    assert_eq!(status, 202);
    eventually("revoked on delete", || async { revoked(&app) == ["h-1", "h-2"] }).await;
}

#[tokio::test]
async fn live_view_refusals() {
    let db = need_db!();
    // More requests than a user may make a minute.
    let app = TestApp::start_with(db, |t| {
        sleepy(t);
        t.live_view_requests_per_minute = 100;
    })
    .await;
    let (_, token) = app.user().await;
    let (_, stranger) = app.user().await;
    let thread = app.thread(&token).await;

    let (status, body) = app.post(&token, &live_view_path(thread), json!({})).await;
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (409, json!("thread_not_active"))
    );
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let (status, body) = app.post(&stranger, &live_view_path(thread), json!({})).await;
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (404, json!("thread_not_found"))
    );

    // The daemon cannot start a desktop.
    let asked = app.later(Method::POST, &token, &live_view_path(thread));
    let id = d
        .until(|m| match m {
            ControlToDaemon::Req(r) if matches!(r.call, ControlCall::DesktopStart(_)) => Some(r.id),
            _ => None,
        })
        .await;
    d.send(&DaemonToControl::Res(Response {
        id,
        ok: false,
        result: None,
        error: Some(nanode_proto::common::ErrorInfo::new(
            nanode_proto::codes::DESKTOP_UNAVAILABLE,
            "no display here",
        )),
    }))
    .await;
    let (status, body) = asked.await.unwrap();
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (409, json!("desktop_unavailable"))
    );

    // A web path that is not one segment of the safe alphabet: `internal`,
    // and nothing is exposed.
    for bad in [
        "/short/",
        "/web-0123456789abcdef",
        "/web-0123456789abcdef/x/",
        "/web-0123456789abc.ef/",
    ] {
        let asked = app.later(Method::POST, &token, &live_view_path(thread));
        answer_start_with(
            &mut d,
            json!({ "display": ":1", "web_port": 6080, "web_path": bad }),
        )
        .await;
        let (status, body) = asked.await.unwrap();
        assert_eq!(
            (status, body["error"]["code"].clone()),
            (500, json!("internal")),
            "{bad}"
        );
    }
    assert!(app.provider.with(|s| s.exposed.is_empty()));

    // A system port, or one the provider reserves for its own agents:
    // `internal`, and the provider is not asked.
    for port in [22, 80, 1023, 2280] {
        let asked = app.later(Method::POST, &token, &live_view_path(thread));
        answer_start(&mut d, port).await;
        let (status, body) = asked.await.unwrap();
        assert_eq!(
            (status, body["error"]["code"].clone()),
            (500, json!("internal")),
            "port {port}"
        );
    }
    assert_eq!(app.provider.with(|s| s.expose_calls), 0);

    // The provider cannot expose the port.
    app.provider.with(|s| s.expose_unsupported = true);
    let (status, body) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (409, json!("desktop_unavailable"))
    );
    assert!(app.provider.with(|s| s.exposed.is_empty()));
}

#[tokio::test]
async fn a_desktop_that_stops_while_its_live_view_is_made_has_it_revoked() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    for (n, how) in ["status", "desktop.state"].into_iter().enumerate() {
        // The daemon starts the desktop; while the provider exposes its
        // port, the desktop stops.
        let gate = app.provider.expose_gate.lock().await;
        let asked = app.later(Method::POST, &token, &live_view_path(thread));
        answer_start(&mut d, 6080).await;
        let calls = n as u32 + 1;
        eventually("the port is being exposed", || async {
            app.provider.with(|s| s.expose_calls) == calls
        })
        .await;
        if how == "status" {
            d.send(&desktop_status(true, ControlHolder::Agent, 0)).await;
            d.send(&desktop_status(false, ControlHolder::Agent, 0)).await;
            // A later status shows the first two were taken in.
            d.send(&desktop_status(false, ControlHolder::Agent, 0)).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        } else {
            d.event(ev(
                n as i64,
                "desktop.state",
                None,
                json!({ "running": false, "control": "agent", "reason": "failed: exited" }),
            ))
            .await
            .expect("appended");
        }
        drop(gate);

        let (status, body) = asked.await.unwrap();
        assert_eq!(
            (status, body["error"]["code"].clone()),
            (409, json!("desktop_unavailable")),
            "{how}: {body}"
        );
        let handle = format!("h-{calls}");
        eventually("the exposed port is revoked", || async {
            revoked(&app).contains(&handle)
        })
        .await;
        assert_eq!(app.core.live_views.count(thread), 0, "{how}");
    }

    // A desktop that keeps running: the live view is made.
    let (status, body) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(app.core.live_views.count(thread), 1);
}

#[tokio::test]
async fn a_thread_keeps_two_live_views_and_a_third_revokes_the_oldest() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    for _ in 0..2 {
        let (status, body) = live_view(&app, &token, thread, &mut d).await;
        assert_eq!(status, 200, "{body}");
    }
    assert_eq!(app.core.live_views.count(thread), 2);
    assert!(revoked(&app).is_empty());

    let (status, body) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200, "{body}");
    eventually("the oldest is revoked at the provider", || async {
        revoked(&app) == ["h-1"]
    })
    .await;
    assert_eq!(app.core.live_views.count(thread), 2);
}

#[tokio::test]
async fn live_view_requests_are_limited_per_user() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (_, other) = app.user().await;
    let thread = app.thread(&token).await;
    let second = app.thread(&token).await;
    let others = app.thread(&other).await;

    // Six a minute, whatever their answer and over all the user's threads.
    for n in 0..6 {
        let on = if n % 2 == 0 { thread } else { second };
        let (status, body) = app.post(&token, &live_view_path(on), json!({})).await;
        assert_eq!(
            (status, body["error"]["code"].clone()),
            (409, json!("thread_not_active"))
        );
    }
    let r = app
        .http
        .post(app.url(&live_view_path(thread)))
        .bearer_auth(&token)
        .send()
        .await
        .expect("request");
    assert_eq!(r.status().as_u16(), 429);
    let wait: u64 = r.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=60).contains(&wait), "retry-after {wait}");
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["error"]["code"], "rate_limited");

    // Another user is not held up.
    let (status, body) = app.post(&other, &live_view_path(others), json!({})).await;
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (409, json!("thread_not_active"))
    );
}

#[tokio::test]
async fn a_live_view_nobody_waits_for_is_still_remembered_and_then_revoked() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    // The provider has made the URL but not yet answered when the client
    // goes away.
    let gate = app.provider.expose_gate.lock().await;
    let asked = app.later(Method::POST, &token, &live_view_path(thread));
    answer_start(&mut d, 6080).await;
    eventually("the port is being exposed", || async {
        app.provider.with(|s| s.expose_calls) == 1
    })
    .await;
    asked.abort();
    let _ = asked.await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(gate);

    // The exposure ran to its end and, with nobody to hand it to, was
    // revoked: no URL is left that nothing here knows of.
    eventually("the undelivered view is revoked", || async {
        revoked(&app) == ["h-1"]
    })
    .await;
    assert_eq!(app.core.live_views.count(thread), 0);
}

#[tokio::test]
async fn a_daemon_that_disconnects_leaves_no_desktop_running_in_caught_up() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    // A subscriber keeps the thread in the hub.
    let _subscriber = subscriber(&app, &token, thread).await;
    d.send(&desktop_status(true, ControlHolder::User, 0)).await;
    eventually("the desktop runs", || async {
        app.core.hub.desktop(thread).running
    })
    .await;

    drop(d);
    eventually("the daemon is gone", || async {
        app.core.hub.daemon(thread).is_none()
    })
    .await;
    assert_eq!(
        caught_up_desktop(&app, &token, thread).await,
        DesktopInfo {
            running: false,
            control: ControlHolder::Agent,
        }
    );
}

/// The next `desktop.control` the daemon is asked, answered `done`.
async fn answer_control(d: &mut DaemonConn) -> ControlHolder {
    let (id, holder) = d
        .until(|m| match m {
            ControlToDaemon::Req(r) => match &r.call {
                ControlCall::DesktopControl(p) => Some((r.id, p.holder.clone())),
                _ => None,
            },
            _ => None,
        })
        .await;
    d.send(&DaemonToControl::Res(Response::done(id))).await;
    holder
}

/// A client that has caught up with the thread.
async fn subscriber(app: &TestApp, token: &str, thread: Uuid) -> ClientConn {
    let mut c = ClientConn::open(app, token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(0),
    }))
    .await;
    c.until(|m| matches!(m, ServerMsg::CaughtUp(_)).then_some(()))
        .await;
    c
}

/// The desktop as a client that subscribes now is told of it.
async fn caught_up_desktop(app: &TestApp, token: &str, thread: Uuid) -> DesktopInfo {
    let mut c = ClientConn::open(app, token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    c.until(|m| match m {
        ServerMsg::CaughtUp(cu) => Some(cu.desktop.clone()),
        _ => None,
    })
    .await
}

/// Take control as the user while the daemon answers.
async fn take_control(app: &TestApp, token: &str, thread: Uuid, d: &mut DaemonConn) {
    let path = format!("/v1/threads/{thread}/desktop/control");
    let body = json!({ "holder": "user" });
    let request = app.http.post(app.url(&path)).bearer_auth(token).json(&body);
    let asked = tokio::spawn(fetch(request));
    assert_eq!(answer_control(d).await, ControlHolder::User);
    assert_eq!(asked.await.unwrap().0, 204);
}

#[tokio::test]
async fn control_goes_back_to_the_agent_when_the_last_live_view_ends() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        sleepy(t);
        t.live_view_ttl = Duration::from_secs(2);
    })
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    // Two views; the user takes control. The first expiring leaves one
    // open: nothing is asked. The last expiring hands control back, once.
    let (status, _) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200);
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let (status, _) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200);
    take_control(&app, &token, thread, &mut d).await;
    let early = d.drain(Duration::from_millis(1300)).await;
    assert!(
        !early.iter().any(|m| matches!(m, ControlToDaemon::Req(_))),
        "asked while a view was open: {early:?}"
    );
    assert_eq!(app.core.live_views.count(thread), 1);
    assert_eq!(answer_control(&mut d).await, ControlHolder::Agent);
    assert_eq!(app.core.live_views.count(thread), 0);
    let more = d.drain(Duration::from_millis(500)).await;
    assert!(
        !more.iter().any(|m| matches!(m, ControlToDaemon::Req(_))),
        "asked again: {more:?}"
    );
    assert!(revoked(&app).is_empty(), "an expired URL is not revoked");

    // A view that is revoked (its thread's desktop stopped) does the same.
    let (status, _) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200);
    take_control(&app, &token, thread, &mut d).await;
    d.send(&desktop_status(true, ControlHolder::User, 0)).await;
    d.send(&desktop_status(false, ControlHolder::Agent, 0)).await;
    assert_eq!(answer_control(&mut d).await, ControlHolder::Agent);
    eventually("revoked", || async { revoked(&app) == ["h-3"] }).await;
    let more = d.drain(Duration::from_millis(2500)).await;
    assert!(
        !more.iter().any(|m| matches!(m, ControlToDaemon::Req(_))),
        "asked again at its expiry: {more:?}"
    );
}

#[tokio::test]
async fn control_reaches_the_daemon_and_the_state_reaches_clients() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mut c = subscriber(&app, &token, thread).await;

    // With no live view open, the user cannot take control; the daemon is
    // not asked.
    let path = format!("/v1/threads/{thread}/desktop/control");
    let (status, body) = app.post(&token, &path, json!({ "holder": "user" })).await;
    assert_eq!(
        (status, body["error"]["code"].clone()),
        (409, json!("desktop_unavailable"))
    );
    let more = d.drain(Duration::from_millis(200)).await;
    assert!(
        !more.iter().any(|m| matches!(m, ControlToDaemon::Req(_))),
        "the daemon was asked: {more:?}"
    );

    let (status, body) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200, "{body}");
    take_control(&app, &token, thread, &mut d).await;

    // The daemon reports the change; subscribers see it, and a late one
    // catches up with it.
    let seq = d
        .event(ev(
            1,
            "desktop.state",
            None,
            json!({ "running": true, "control": "user", "reason": "user took control" }),
        ))
        .await
        .expect("appended");
    let got = c
        .until(|m| match m {
            ServerMsg::Event(e) if e.event.seq == seq => Some(e.event.event_type.clone()),
            _ => None,
        })
        .await;
    assert_eq!(got, "desktop.state");
    assert_eq!(
        caught_up_desktop(&app, &token, thread).await,
        DesktopInfo {
            running: true,
            control: ControlHolder::User,
        }
    );

    let (status, _) = app.post(&token, &path, json!({ "holder": "nobody" })).await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn a_keepalive_moves_the_idle_clock_only_while_the_user_drives_the_desktop() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    app.intervals(&token, 300, 3600).await;
    let keepalive = |thread: Uuid| format!("/v1/threads/{thread}/desktop/keepalive");
    let refusal = |(status, body): (u16, Value)| (status, body["error"]["code"].clone());

    // A thread that is not running.
    let cold = app.thread(&token).await;
    assert_eq!(
        refusal(app.post(&token, &keepalive(cold), json!({})).await),
        (409, json!("thread_not_active"))
    );

    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let mark = d.next_input().await;
    d.send(&desktop_status(false, ControlHolder::Agent, mark)).await;
    let mut c = ClientConn::open(&app, &token).await;

    // No live view open, then one the user only watches: watching is not
    // use.
    assert_eq!(
        refusal(app.post(&token, &keepalive(thread), json!({})).await),
        (409, json!("desktop_unavailable"))
    );
    let (status, _) = live_view(&app, &token, thread, &mut d).await;
    assert_eq!(status, 200);
    d.send(&desktop_status(true, ControlHolder::Agent, mark)).await;
    eventually("the desktop runs", || async {
        app.core.hub.desktop(thread).running
    })
    .await;
    assert_eq!(
        refusal(app.post(&token, &keepalive(thread), json!({})).await),
        (409, json!("desktop_unavailable"))
    );

    // The user drives it: each keepalive moves the idle clock, and clients
    // are sent the new `pauses_at`.
    take_control(&app, &token, thread, &mut d).await;
    d.send(&desktop_status(true, ControlHolder::User, mark)).await;
    eventually("the user holds control", || async {
        app.core.hub.desktop(thread).control == ControlHolder::User
    })
    .await;
    sqlx::query("UPDATE threads SET last_used_at = now() - interval '1 hour' WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let before = app.row(thread).await;
    let (status, body) = app.post(&token, &keepalive(thread), json!({})).await;
    assert_eq!(status, 204, "{body}");
    let after = app.row(thread).await;
    assert!(after.last_used_at > before.last_used_at + chrono::Duration::minutes(59));
    assert!(after.rev > before.rev);
    let pauses_at = after.to_api().pauses_at.expect("an idle thread pauses");
    assert_eq!(pauses_at, after.last_used_at + chrono::Duration::seconds(300));
    let sent = c
        .until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread: t })
                if t.id == thread && t.rev == after.rev =>
            {
                Some(t.pauses_at)
            }
            _ => None,
        })
        .await;
    // To the millisecond, as the wire carries it.
    assert_eq!(
        sent.map(|t| t.timestamp_millis()),
        Some(pauses_at.timestamp_millis())
    );

    // Six a minute: the client sends one about every minute.
    let mut statuses = Vec::new();
    for _ in 0..3 {
        statuses.push(app.post(&token, &keepalive(thread), json!({})).await.0);
    }
    assert_eq!(statuses, [204, 204, 429]);
}
