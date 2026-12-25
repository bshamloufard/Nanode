//! Background tasks (decision 0026) as the control plane sees them: the task
//! events and list, and the task routes. Against the hand-driven fake daemon
//! socket.

mod common;

use std::sync::Arc;

use common::*;
use nanode_proto::client::{ClientOp, ServerMsg, Subscribe};
use nanode_proto::common::{TaskInfo, TaskState};
use nanode_proto::daemon::{ControlCall, DaemonToControl};
use serde_json::json;
use uuid::Uuid;

/// Wait until everything sent before is taken: messages are taken in order,
/// so once the daemon's event `n` is acknowledged they have been.
async fn synced(d: &mut DaemonConn, n: i64) {
    let notice = json!({ "level": "info", "code": "x", "message": "m" });
    assert!(d.event(ev(n, "notice", None, notice)).await.is_some());
}

/// Subscribe from the start and return `caught_up`.
async fn caught_up(app: &TestApp, token: &str, thread: Uuid) -> nanode_proto::client::CaughtUp {
    let mut c = ClientConn::open(app, token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    c.until(|m| match m {
        ServerMsg::CaughtUp(c) => Some(c.clone()),
        _ => None,
    })
    .await
}

/// `task.started` and `task.ended` are taken with the open turn and with
/// none; they neither move the idle clock nor send a push; one naming a
/// turn that never existed closes the socket as any such event does.
#[tokio::test]
async fn task_events_are_taken_with_or_without_a_turn() {
    let db = need_db!();
    let pushes = Arc::new(PushLog::default());
    let app = TestApp::start_with_push(db, |_| {}, pushes.clone()).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let used = app.row(thread).await.last_used_at;

    let started = fixture("events/task.started__no_item.json")["data"].clone();
    assert!(
        d.event(ev(1, "task.started", None, started.clone()))
            .await
            .is_some()
    );
    let turn = app.open_turn(&mut d, thread, 2).await;
    let with_turn = fixture("events/task.started.json")["data"].clone();
    assert!(
        d.event(ev(3, "task.started", Some(turn), with_turn.clone()))
            .await
            .is_some()
    );
    let ended = fixture("events/task.ended__exited.json")["data"].clone();
    assert!(
        d.event(ev(4, "task.ended", Some(turn), ended.clone()))
            .await
            .is_some()
    );
    let stopped = fixture("events/task.ended__stopped_user.json")["data"].clone();
    assert!(
        d.event(ev(5, "task.ended", None, stopped.clone()))
            .await
            .is_some()
    );

    // Stored as sent, with their turns.
    let tasks: Vec<_> = events_of(&app, thread, "task.started")
        .await
        .into_iter()
        .chain(events_of(&app, thread, "task.ended").await)
        .collect();
    assert_eq!(
        tasks,
        vec![
            (None, started),
            (Some(turn), with_turn),
            (Some(turn), ended),
            (None, stopped)
        ]
    );
    // Not a use of the thread, and nothing to push.
    assert_eq!(app.row(thread).await.last_used_at, used);
    assert!(pushes.pushes().is_empty(), "{:?}", pushes.pushes());

    // The turn's end does push, so the log is live.
    assert!(d.event(turn_completed(6, turn)).await.is_some());
    eventually("the turn's end is pushed", async || !pushes.pushes().is_empty()).await;
    let kinds: Vec<_> = pushes.pushes().into_iter().map(|(_, t, k)| (t, k)).collect();
    assert_eq!(kinds, vec![("turn.completed".to_owned(), "turn_done")]);

    // A turn that never existed.
    d.send(&ev(
        7,
        "task.ended",
        Some(Uuid::now_v7()),
        fixture("events/task.ended__lost.json")["data"].clone(),
    ))
    .await;
    assert_eq!(d.closed().await, 4400);
}

fn task_list() -> Vec<TaskInfo> {
    serde_json::from_value(fixture("daemon/to_control/res__task.list.json")["result"]["tasks"].clone())
        .unwrap()
}

/// `status.tasks` is what `caught_up.tasks` lists, until the machine goes
/// away.
#[tokio::test]
async fn status_tasks_reach_caught_up_and_go_with_the_machine() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    assert!(caught_up(&app, &token, thread).await.tasks.is_empty());

    let mut s = status(None, 0);
    s.tasks = task_list();
    d.send(&DaemonToControl::Status(s)).await;
    synced(&mut d, 1).await;
    assert_eq!(caught_up(&app, &token, thread).await.tasks, task_list());

    // A later status replaces the list.
    let mut s = status(None, 0);
    s.tasks = task_list().into_iter().take(1).collect();
    d.send(&DaemonToControl::Status(s)).await;
    synced(&mut d, 2).await;
    assert_eq!(caught_up(&app, &token, thread).await.tasks.len(), 1);

    // The machine goes away: no task is known to run.
    d.close().await;
    app.wait_daemon_gone(thread).await;
    assert!(caught_up(&app, &token, thread).await.tasks.is_empty());
}

/// The three routes reach the daemon as `task.list`, `task.read` and
/// `task.stop`, and answer what it answers; they are not a use of the
/// thread.
#[tokio::test]
async fn task_routes_are_forwarded() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let used = app.row(thread).await.last_used_at;
    let base = format!("/v1/threads/{thread}/tasks");

    let list = fixture("daemon/to_control/res__task.list.json")["result"].clone();
    let call = app.later(reqwest::Method::GET, &token, &base);
    let (id, c) = d.next_call().await;
    assert!(matches!(c, ControlCall::TaskList(_)), "{c:?}");
    d.answer(id, list.clone()).await;
    assert_eq!(call.await.unwrap(), (200, list));

    // A read: the limit is clamped before it goes; the answer gains the
    // task's id.
    let read = fixture("daemon/to_control/res__task.read.json")["result"].clone();
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("{base}/task_1/output?offset=10&limit=99999999"),
    );
    let (id, c) = d.next_call().await;
    match c {
        ControlCall::TaskRead(r) => {
            assert_eq!(r.task_id, "task_1");
            assert_eq!(r.offset, Some(10));
            assert_eq!(r.limit, Some(256 * 1024));
        }
        other => panic!("expected task.read, got {other:?}"),
    }
    d.answer(id, read.clone()).await;
    let mut expected = read.clone();
    expected["task_id"] = json!("task_1");
    assert_eq!(call.await.unwrap(), (200, expected));
    // With no query: the last 64 KiB.
    let call = app.later(reqwest::Method::GET, &token, &format!("{base}/task_1/output"));
    let (id, c) = d.next_call().await;
    assert!(
        matches!(&c, ControlCall::TaskRead(r) if r.offset.is_none() && r.limit == Some(64 * 1024)),
        "{c:?}"
    );
    d.answer(id, read).await;
    assert_eq!(call.await.unwrap().0, 200);

    let stopped = fixture("daemon/to_control/res__task.stop.json")["result"].clone();
    let call = app.later(reqwest::Method::POST, &token, &format!("{base}/task_2/stop"));
    let (id, c) = d.next_call().await;
    assert!(
        matches!(&c, ControlCall::TaskStop(s) if s.task_id == "task_2"),
        "{c:?}"
    );
    d.answer(id, stopped.clone()).await;
    assert_eq!(call.await.unwrap(), (200, stopped));

    // A task the machine does not know.
    for (method, path) in [
        (reqwest::Method::GET, format!("{base}/task_9/output")),
        (reqwest::Method::POST, format!("{base}/task_9/stop")),
    ] {
        let call = app.later(method, &token, &path);
        let (id, _) = d.next_call().await;
        d.refuse(id, "not_found", "No such task.").await;
        let (status, body) = call.await.unwrap();
        assert_eq!(status, 404, "{body}");
        assert_eq!(body["error"]["code"], "not_found");
    }

    // An answer of the wrong shape is not passed on.
    let call = app.later(reqwest::Method::GET, &token, &format!("{base}/task_1/output"));
    let (id, _) = d.next_call().await;
    d.answer(id, json!({ "text": 5 })).await;
    assert_eq!(call.await.unwrap().0, 503);

    // A daemon from before background tasks does not know the methods.
    for (method, path) in [
        (reqwest::Method::GET, base.clone()),
        (reqwest::Method::GET, format!("{base}/task_1/output")),
        (reqwest::Method::POST, format!("{base}/task_1/stop")),
    ] {
        let call = app.later(method, &token, &path);
        let (id, _) = d.next_call().await;
        d.refuse(id, "unknown_method", "No such method.").await;
        let (status, body) = call.await.unwrap();
        assert_eq!(status, 503, "{path}: {body}");
        assert_eq!(body["error"]["code"], "unavailable");
    }

    // None of it moved the idle clock.
    assert_eq!(app.row(thread).await.last_used_at, used);
}

/// `caught_up` at `seq` agrees with the task events up to `seq`, before
/// any `status` reports them.
#[tokio::test]
async fn caught_up_tasks_follow_the_task_events() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let ts_of = |ty: &'static str| {
        let pool = app.db.pool.clone();
        async move {
            sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
                "SELECT ts FROM events WHERE thread_id = $1 AND type = $2",
            )
            .bind(thread)
            .bind(ty)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let close = |a: chrono::DateTime<chrono::Utc>, b: chrono::DateTime<chrono::Utc>| {
        (a - b).num_milliseconds().abs() <= 1
    };

    let long = "é".repeat(400);
    assert!(
        d.event(ev(
            1,
            "task.started",
            None,
            json!({ "task_id": "t-new", "title": long, "command": "npm run dev", "notify": true }),
        ))
        .await
        .is_some()
    );
    let tasks = caught_up(&app, &token, thread).await.tasks;
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let t = &tasks[0];
    assert_eq!(
        (t.task_id.as_str(), &t.state, t.notify, t.command.as_str()),
        ("t-new", &TaskState::Running, true, "npm run dev")
    );
    assert_eq!(t.title, "é".repeat(256), "cut to 512 bytes");
    assert!(close(t.started_at, ts_of("task.started").await), "{t:?}");
    assert_eq!(t.ended_at, None);

    assert!(
        d.event(ev(
            2,
            "task.ended",
            None,
            json!({ "task_id": "t-new", "status": "exited", "exit_code": 3, "duration_ms": 10 }),
        ))
        .await
        .is_some()
    );
    let tasks = caught_up(&app, &token, thread).await.tasks;
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let t = &tasks[0];
    assert_eq!((&t.state, t.exit_code), (&TaskState::Exited, Some(3)));
    let ended_ts = ts_of("task.ended").await;
    assert!(t.ended_at.is_some_and(|e| close(e, ended_ts)), "{t:?}");

    // A `status` still replaces the whole list.
    let mut s = status(None, 0);
    s.tasks = task_list();
    d.send(&DaemonToControl::Status(s)).await;
    synced(&mut d, 3).await;
    assert_eq!(caught_up(&app, &token, thread).await.tasks, task_list());
}

/// What a daemon reports is capped: 8 running tasks, the 32 latest ended
/// ones, and each title and command cut to 512 bytes.
#[tokio::test]
async fn status_tasks_are_capped() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let base = chrono::Utc::now() - chrono::Duration::hours(1);
    let mut s = status(None, 0);
    s.tasks = (0..50)
        .map(|i| {
            let running = i < 10;
            TaskInfo {
                task_id: format!("t-{i}"),
                title: "é".repeat(600),
                command: "x".repeat(1000),
                state: if running {
                    TaskState::Running
                } else {
                    TaskState::Exited
                },
                exit_code: (!running).then_some(0),
                notify: false,
                started_at: base + chrono::Duration::seconds(i),
                ended_at: (!running).then_some(base + chrono::Duration::seconds(i + 1)),
                output_bytes: 0,
            }
        })
        .collect();
    d.send(&DaemonToControl::Status(s)).await;
    synced(&mut d, 1).await;
    let tasks = caught_up(&app, &token, thread).await.tasks;
    let ids: Vec<String> = tasks.iter().map(|t| t.task_id.clone()).collect();
    let expected: Vec<String> = (0..8).chain(18..50).map(|i| format!("t-{i}")).collect();
    assert_eq!(ids, expected);
    assert!(
        tasks
            .iter()
            .all(|t| t.title.len() == 512 && t.command.len() == 512)
    );
}

#[tokio::test]
async fn task_routes_are_refused_before_the_daemon() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let (_, other) = app.user().await;
    let cold = app.thread(&token).await;
    let routes = |t: Uuid| {
        [
            (reqwest::Method::GET, format!("/v1/threads/{t}/tasks")),
            (
                reqwest::Method::GET,
                format!("/v1/threads/{t}/tasks/task_1/output"),
            ),
            (
                reqwest::Method::POST,
                format!("/v1/threads/{t}/tasks/task_1/stop"),
            ),
        ]
    };
    for (method, path) in routes(cold) {
        let (status, body) = app.later(method, &token, &path).await.unwrap();
        assert_eq!(status, 409, "{path}: {body}");
        assert_eq!(body["error"]["code"], "thread_not_active");
    }
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    for (method, path) in routes(thread) {
        let (status, body) = app.later(method, &other, &path).await.unwrap();
        assert_eq!(status, 404, "{path}: {body}");
        assert_eq!(body["error"]["code"], "thread_not_found");
    }
    // A task id that cannot be one names no task.
    let long = "t".repeat(65);
    for (method, path) in [
        (
            reqwest::Method::GET,
            format!("/v1/threads/{thread}/tasks/{long}/output"),
        ),
        (
            reqwest::Method::POST,
            format!("/v1/threads/{thread}/tasks/{long}/stop"),
        ),
        (
            reqwest::Method::GET,
            format!("/v1/threads/{thread}/tasks/a%01b/output"),
        ),
        (
            reqwest::Method::POST,
            format!("/v1/threads/{thread}/tasks/%C3%A9/stop"),
        ),
    ] {
        let (status, body) = app.later(method, &token, &path).await.unwrap();
        assert_eq!(status, 404, "{path}: {body}");
        assert_eq!(body["error"]["code"], "not_found");
    }
    let (status, body) = app
        .get(
            &token,
            &format!("/v1/threads/{thread}/tasks/task_1/output?offset=-1"),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    d.no_call().await;
}
