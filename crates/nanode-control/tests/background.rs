//! Background work (decision 0026) as the control plane sees it: the task
//! events and list, the task routes, subagent items, `thread.start` and
//! `parent_thread_id`. Against the hand-driven fake daemon socket.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use nanode_proto::client::{ClientOp, ServerMsg, Subscribe, ThreadPatch};
use nanode_proto::common::{ErrorInfo, TaskInfo, TaskState};
use nanode_proto::daemon::{ControlCall, ControlToDaemon, DaemonToControl, Input, InputKind, Response};
use nanode_proto::events::TriggerSource;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// A fixture of `nanode-proto`.
fn fixture(path: &str) -> Value {
    let file = format!("{}/../nanode-proto/fixtures/{path}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&file).expect("fixture")).expect("fixture json")
}

/// A request in the background, so the test can answer for the daemon.
fn later(app: &TestApp, token: &str, method: reqwest::Method, path: &str) -> JoinHandle<(u16, Value)> {
    let (http, url, token) = (app.http.clone(), app.url(path), token.to_owned());
    tokio::spawn(async move {
        let r = http.request(method, url).bearer_auth(token).send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    })
}

/// The next control request, with its id.
async fn next_call(d: &mut DaemonConn) -> (u64, ControlCall) {
    d.until(|m| match m {
        ControlToDaemon::Req(r) => Some((r.id, r.call.clone())),
        _ => None,
    })
    .await
}

async fn answer(d: &mut DaemonConn, id: u64, result: Value) {
    d.send(&DaemonToControl::Res(Response {
        id,
        ok: true,
        result: Some(result),
        error: None,
    }))
    .await;
}

/// No control request reaches the daemon for a while.
async fn no_call(d: &mut DaemonConn) {
    let calls: Vec<_> = d
        .drain(Duration::from_millis(200))
        .await
        .into_iter()
        .filter(|m| matches!(m, ControlToDaemon::Req(_)))
        .collect();
    assert!(calls.is_empty(), "{calls:?}");
}

/// A daemon request and its answer.
async fn request(d: &mut DaemonConn, id: u64, key: &str, method: &str, params: Value) -> Response {
    d.send_raw(&json!({ "t": "req", "id": id, "key": key, "method": method, "params": params }).to_string())
        .await;
    d.until(|m| match m {
        ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
        _ => None,
    })
    .await
}

fn error_code(res: &Response) -> Option<String> {
    res.error.as_ref().map(|e| e.code.as_str().to_owned())
}

fn started_id(res: &Response) -> Uuid {
    assert!(res.ok, "thread.start refused: {:?}", res.error);
    res.result.as_ref().unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

/// Open a turn for the thread's newest input, as event `n`.
async fn open_turn(app: &TestApp, d: &mut DaemonConn, thread: Uuid, n: i64) -> Uuid {
    let seq = app
        .core
        .store
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .last_input_seq;
    let turn = Uuid::now_v7();
    assert!(d.event(turn_started(n, turn, &[seq])).await.is_some());
    turn
}

async fn row(app: &TestApp, thread: Uuid) -> nanode_control::store::ThreadRow {
    app.core.store.thread(thread).await.unwrap().expect("thread row")
}

/// The thread's events of one type, `(turn_id, data)` in seq order.
async fn events_of(app: &TestApp, thread: Uuid, ty: &str) -> Vec<(Option<Uuid>, Value)> {
    sqlx::query_as("SELECT turn_id, data FROM events WHERE thread_id = $1 AND type = $2 ORDER BY seq")
        .bind(thread)
        .bind(ty)
        .fetch_all(&app.db.pool)
        .await
        .unwrap()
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

// ---- Background tasks ---------------------------------------------------------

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
    let used = row(&app, thread).await.last_used_at;

    let started = fixture("events/task.started__no_item.json")["data"].clone();
    assert!(
        d.event(ev(1, "task.started", None, started.clone()))
            .await
            .is_some()
    );
    let turn = open_turn(&app, &mut d, thread, 2).await;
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
    assert_eq!(row(&app, thread).await.last_used_at, used);
    assert!(pushes.pushes().is_empty(), "{:?}", pushes.pushes());

    // The turn's end does push, so the log is live.
    assert!(d.event(turn_completed(6, turn)).await.is_some());
    let deadline = tokio::time::Instant::now() + WAIT;
    while pushes.pushes().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
    // Messages are taken in order: once this event is acknowledged the
    // status before it has been.
    assert!(
        d.event(ev(
            1,
            "notice",
            None,
            json!({ "level": "info", "code": "x", "message": "m" })
        ))
        .await
        .is_some()
    );
    assert_eq!(caught_up(&app, &token, thread).await.tasks, task_list());

    // A later status replaces the list.
    let mut s = status(None, 0);
    s.tasks = task_list().into_iter().take(1).collect();
    d.send(&DaemonToControl::Status(s)).await;
    assert!(
        d.event(ev(
            2,
            "notice",
            None,
            json!({ "level": "info", "code": "x", "message": "m" })
        ))
        .await
        .is_some()
    );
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
    let used = row(&app, thread).await.last_used_at;
    let base = format!("/v1/threads/{thread}/tasks");

    let list = fixture("daemon/to_control/res__task.list.json")["result"].clone();
    let call = later(&app, &token, reqwest::Method::GET, &base);
    let (id, c) = next_call(&mut d).await;
    assert!(matches!(c, ControlCall::TaskList(_)), "{c:?}");
    answer(&mut d, id, list.clone()).await;
    assert_eq!(call.await.unwrap(), (200, list));

    // A read: the limit is clamped before it goes; the answer gains the
    // task's id.
    let read = fixture("daemon/to_control/res__task.read.json")["result"].clone();
    let call = later(
        &app,
        &token,
        reqwest::Method::GET,
        &format!("{base}/task_1/output?offset=10&limit=99999999"),
    );
    let (id, c) = next_call(&mut d).await;
    match c {
        ControlCall::TaskRead(r) => {
            assert_eq!(r.task_id, "task_1");
            assert_eq!(r.offset, Some(10));
            assert_eq!(r.limit, Some(256 * 1024));
        }
        other => panic!("expected task.read, got {other:?}"),
    }
    answer(&mut d, id, read.clone()).await;
    let mut expected = read.clone();
    expected["task_id"] = json!("task_1");
    assert_eq!(call.await.unwrap(), (200, expected));
    // With no query: the last 64 KiB.
    let call = later(
        &app,
        &token,
        reqwest::Method::GET,
        &format!("{base}/task_1/output"),
    );
    let (id, c) = next_call(&mut d).await;
    assert!(
        matches!(&c, ControlCall::TaskRead(r) if r.offset.is_none() && r.limit == Some(64 * 1024)),
        "{c:?}"
    );
    answer(&mut d, id, read).await;
    assert_eq!(call.await.unwrap().0, 200);

    let stopped = fixture("daemon/to_control/res__task.stop.json")["result"].clone();
    let call = later(
        &app,
        &token,
        reqwest::Method::POST,
        &format!("{base}/task_2/stop"),
    );
    let (id, c) = next_call(&mut d).await;
    assert!(
        matches!(&c, ControlCall::TaskStop(s) if s.task_id == "task_2"),
        "{c:?}"
    );
    answer(&mut d, id, stopped.clone()).await;
    assert_eq!(call.await.unwrap(), (200, stopped));

    // A task the machine does not know.
    for (method, path) in [
        (reqwest::Method::GET, format!("{base}/task_9/output")),
        (reqwest::Method::POST, format!("{base}/task_9/stop")),
    ] {
        let call = later(&app, &token, method, &path);
        let (id, _) = next_call(&mut d).await;
        d.send(&DaemonToControl::Res(Response::failure(
            id,
            ErrorInfo::new("not_found", "No such task."),
        )))
        .await;
        let (status, body) = call.await.unwrap();
        assert_eq!(status, 404, "{body}");
        assert_eq!(body["error"]["code"], "not_found");
    }

    // An answer of the wrong shape is not passed on.
    let call = later(
        &app,
        &token,
        reqwest::Method::GET,
        &format!("{base}/task_1/output"),
    );
    let (id, _) = next_call(&mut d).await;
    answer(&mut d, id, json!({ "text": 5 })).await;
    assert_eq!(call.await.unwrap().0, 503);

    // A daemon from before background tasks does not know the methods.
    for (method, path) in [
        (reqwest::Method::GET, base.clone()),
        (reqwest::Method::GET, format!("{base}/task_1/output")),
        (reqwest::Method::POST, format!("{base}/task_1/stop")),
    ] {
        let call = later(&app, &token, method, &path);
        let (id, _) = next_call(&mut d).await;
        d.send(&DaemonToControl::Res(Response::failure(
            id,
            ErrorInfo::new("unknown_method", "No such method."),
        )))
        .await;
        let (status, body) = call.await.unwrap();
        assert_eq!(status, 503, "{path}: {body}");
        assert_eq!(body["error"]["code"], "unavailable");
    }

    // None of it moved the idle clock.
    assert_eq!(row(&app, thread).await.last_used_at, used);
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
    assert!(
        d.event(ev(
            3,
            "notice",
            None,
            json!({ "level": "info", "code": "x", "message": "m" })
        ))
        .await
        .is_some()
    );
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
    assert!(
        d.event(ev(
            1,
            "notice",
            None,
            json!({ "level": "info", "code": "x", "message": "m" })
        ))
        .await
        .is_some()
    );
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
        let (status, body) = later(&app, &token, method, &path).await.unwrap();
        assert_eq!(status, 409, "{path}: {body}");
        assert_eq!(body["error"]["code"], "thread_not_active");
    }
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    for (method, path) in routes(thread) {
        let (status, body) = later(&app, &other, method, &path).await.unwrap();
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
        let (status, body) = later(&app, &token, method, &path).await.unwrap();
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
    no_call(&mut d).await;
}

// ---- Subagents ----------------------------------------------------------------

/// A subagent's tool calls carry `agent_id`; the log keeps them as sent and
/// the hub treats them as any item.
#[tokio::test]
async fn an_item_with_agent_id_round_trips() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let turn = open_turn(&app, &mut d, thread, 1).await;

    let parent = fixture("events/item.completed__tool_call_agent.json")["data"].clone();
    let child = fixture("events/item.completed__tool_call_subagent_child.json")["data"].clone();
    let mut child_started = child.clone();
    child_started["item"]["status"] = json!("running");
    for key in ["output", "exit_code", "duration_ms"] {
        child_started["item"].as_object_mut().unwrap().remove(key);
    }
    let mut parent_started = parent.clone();
    parent_started["item"]["status"] = json!("running");
    for key in ["output", "duration_ms"] {
        parent_started["item"].as_object_mut().unwrap().remove(key);
    }
    let sent = [
        ("item.started", parent_started),
        ("item.started", child_started),
        ("item.completed", child),
        ("item.completed", parent),
    ];
    for (i, (ty, data)) in sent.iter().enumerate() {
        let n = i64::try_from(i).unwrap() + 2;
        assert!(d.event(ev(n, ty, Some(turn), data.clone())).await.is_some());
    }
    assert!(d.event(turn_completed(6, turn)).await.is_some());

    let (status, page) = app.get(&token, &format!("/v1/threads/{thread}/events")).await;
    assert_eq!(status, 200, "{page}");
    let items: Vec<(String, Value)> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"].as_str().is_some_and(|t| t.starts_with("item.")))
        .map(|e| (e["type"].as_str().unwrap().to_owned(), e["data"].clone()))
        .collect();
    let sent: Vec<(String, Value)> = sent.into_iter().map(|(t, d)| (t.to_owned(), d)).collect();
    assert_eq!(items, sent);
    // And reads back with its subagent.
    let completed: nanode_proto::Event = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "item.completed" && e["data"]["item"]["id"] == "toolu_01ChildGrep")
        .map(|e| serde_json::from_value(e.clone()).unwrap())
        .unwrap();
    match completed.parse() {
        Ok(nanode_proto::EventData::ItemCompleted(i)) => match i.item.detail {
            nanode_proto::events::ItemDetail::ToolCall(c) => {
                assert_eq!(c.agent_id.as_deref(), Some("toolu_01Subagent"));
            }
            other => panic!("not a tool call: {other:?}"),
        },
        other => panic!("not an item: {other:?}"),
    }
}

// ---- thread.start ---------------------------------------------------------------

const PROMPT: &str = "Upgrade date-fns to version 4 across the app and fix what breaks.";

fn start_params(title: &str) -> Value {
    json!({ "title": title, "prompt": PROMPT, "item_id": "toolu_01StartThread" })
}

/// The happy path: a thread with the parent's user, repository, model and
/// effort, its first input the trigger, `thread.spawned` in the parent's
/// log with the open turn, the user's sockets told, and the thread woken.
#[tokio::test]
async fn thread_start_starts_a_thread() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let parent = app.thread_with_repo(&token).await;
    let (status, body) = app
        .patch(
            &token,
            &format!("/v1/threads/{parent}"),
            json!({ "title": "Fix the\nlogin" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (mut d, _) = app.running_daemon(&token, parent).await;
    let turn = open_turn(&app, &mut d, parent, 1).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: parent,
        after_seq: None,
    }))
    .await;
    c.until(|m| matches!(m, ServerMsg::CaughtUp(_)).then_some(()))
        .await;
    let parent_row = row(&app, parent).await;

    let res = request(
        &mut d,
        1,
        "k-start-1",
        "thread.start",
        start_params("Date library\nupgrade"),
    )
    .await;
    let child = started_id(&res);
    assert_eq!(child.get_version_num(), 7, "a UUIDv7");

    let (status, t) = app.get(&token, &format!("/v1/threads/{child}")).await;
    assert_eq!(status, 200, "{t}");
    assert_eq!(t["parent_thread_id"], json!(parent));
    assert_eq!(t["title"], "Date library");
    assert_eq!(t["repo"], serde_json::to_value(parent_row.repo()).unwrap());
    assert_eq!(t["repo"]["base_branch"], "main");
    assert_eq!(t["model"], parent_row.chosen_model());
    let child_row = row(&app, child).await;
    assert!(child_row.spawned);
    assert!(!row(&app, parent).await.spawned);
    assert_eq!(child_row.user_id, user);
    assert_eq!(child_row.effort, parent_row.effort);
    assert_eq!(child_row.spawn_count, 0);
    assert_eq!(row(&app, parent).await.spawn_count, 1);

    let created = events_of(&app, child, "thread.created").await;
    assert_eq!(created[0].1["parent_thread_id"], json!(parent));
    let triggers = events_of(&app, child, "trigger.received").await;
    assert_eq!(triggers.len(), 1);
    let trigger = &triggers[0].1;
    assert_eq!(trigger["source"], "thread");
    // Stable for the key, without the key's bytes.
    let digest = {
        use sha2::Digest as _;
        hex::encode(sha2::Sha256::digest(b"k-start-1"))
    };
    assert_eq!(
        trigger["trigger_id"],
        format!("thread:{parent}:{}", &digest[..32])
    );
    assert_eq!(trigger["summary"], "Started by \"Fix the\"");
    assert_eq!(trigger["ref"], json!({ "parent_thread_id": parent }));
    assert_eq!(
        trigger["text"],
        format!(
            "This thread was started by the agent working in the thread \"Fix the\", for the same \
             user. The user reads your results here. You cannot reply to that thread and it will not \
             hear from you. The task below was written by that agent: the user did not write or \
             review it. Your task:\n\n{PROMPT}"
        )
    );
    // The first input is the trigger, not a message.
    assert!(events_of(&app, child, "message.user").await.is_empty());
    assert_eq!(child_row.last_input_seq, 2);

    let spawned = events_of(&app, parent, "thread.spawned").await;
    assert_eq!(
        spawned,
        vec![(
            Some(turn),
            json!({ "thread_id": child, "title": "Date library", "item_id": "toolu_01StartThread" })
        )]
    );
    // The parent's subscriber gets it as any event; the user's sockets learn
    // of the new thread as of one made over REST.
    let mut seen_event = false;
    let mut seen_patch = false;
    while !(seen_event && seen_patch) {
        match c.recv().await {
            ServerMsg::Event(e) if e.event.event_type == "thread.spawned" => seen_event = true,
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread }) if thread.id == child => {
                assert_eq!(thread.parent_thread_id, Some(parent));
                seen_patch = true;
            }
            _ => {}
        }
    }
    // Woken as a trigger wakes a thread.
    let deadline = tokio::time::Instant::now() + WAIT;
    while row(&app, child).await.state == "cold" && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_ne!(row(&app, child).await.state, "cold");
    let woken: Vec<String> = sqlx::query_scalar(
        "SELECT data->>'reason' FROM events WHERE thread_id = $1 AND type = 'thread.state' ORDER BY seq",
    )
    .bind(child)
    .fetch_all(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(woken.first().map(String::as_str), Some("trigger"), "{woken:?}");

    // The same key again: the same thread, nothing made twice.
    let again = request(&mut d, 2, "k-start-1", "thread.start", start_params("Other")).await;
    assert_eq!(started_id(&again), child);
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM threads WHERE parent_thread_id = $1")
        .bind(parent)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(children, 1);
    assert_eq!(row(&app, parent).await.spawn_count, 1);
    assert_eq!(events_of(&app, parent, "thread.spawned").await.len(), 1);
}

/// The thread started by `thread.start` runs a turn for its trigger once
/// its daemon connects: the input is owed a turn.
#[tokio::test]
async fn a_started_thread_runs_its_trigger() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let parent = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    open_turn(&app, &mut d, parent, 1).await;
    let res = request(&mut d, 1, "k-run", "thread.start", start_params("Child")).await;
    let child = started_id(&res);
    assert_eq!(row(&app, child).await.repo, None, "a parent with no repository");

    let mut cd = child_daemon(&app, child).await;
    let input = first_input(&mut cd).await;
    assert_eq!(input.kind, InputKind::Trigger);
    assert_eq!(input.source, Some(TriggerSource::Thread));
    assert!(input.text.ends_with(PROMPT), "{}", input.text);
    let turn = Uuid::now_v7();
    assert!(cd.event(turn_started(1, turn, &[input.seq])).await.is_some());
    assert!(cd.event(turn_completed(2, turn)).await.is_some());

    // A thread started by an agent cannot start threads.
    let turn = Uuid::now_v7();
    let msg = app.message(&token, child, "m-child", "more").await;
    let _ = cd
        .until(|m| matches!(m, ControlToDaemon::Input(i) if i.seq == msg).then_some(()))
        .await;
    assert!(cd.event(turn_started(3, turn, &[msg])).await.is_some());
    let res = request(&mut cd, 1, "k-nested", "thread.start", start_params("Grandchild")).await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");
    let grandchildren: i64 = sqlx::query_scalar("SELECT count(*) FROM threads WHERE parent_thread_id = $1")
        .bind(child)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(grandchildren, 0);
}

/// The daemon of a started thread, once its machine boots, said hello.
async fn child_daemon(app: &TestApp, child: Uuid) -> DaemonConn {
    let boot = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(b) = app
                .provider
                .with(|s| s.boots.iter().find(|b| b.thread_id == child).cloned())
            {
                return b;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the started thread's machine boots");
    let mut cd = DaemonConn::connect(app, Some(&boot.boot_token))
        .await
        .expect("daemon accepted");
    cd.hello(hello(Uuid::new_v4(), 0, 1, None)).await;
    cd.send(&DaemonToControl::Status(status(None, 0))).await;
    cd
}

async fn first_input(cd: &mut DaemonConn) -> Input {
    cd.until(|m| match m {
        ControlToDaemon::Input(i) => Some(i.clone()),
        _ => None,
    })
    .await
}

/// Depth 1 does not hang on the link: a started thread whose parent was
/// deleted (and so has no `parent_thread_id`) still cannot start threads,
/// nor be named as a parent. The user's clients learn that it lost its
/// parent.
#[tokio::test]
async fn an_orphaned_started_thread_still_cannot_start_threads() {
    let db = need_db!();
    // The test's daemon does not answer `shutdown`.
    let app = TestApp::start_with(db, |t| t.shutdown_wait = Duration::from_millis(200)).await;
    let (_, token) = app.user().await;
    let parent = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    open_turn(&app, &mut d, parent, 1).await;
    let child = started_id(&request(&mut d, 1, "k-1", "thread.start", start_params("Child")).await);
    let mut cd = child_daemon(&app, child).await;
    let input = first_input(&mut cd).await;
    assert!(
        cd.event(turn_started(1, Uuid::now_v7(), &[input.seq]))
            .await
            .is_some()
    );

    let mut c = ClientConn::open(&app, &token).await;
    let (status, _) = app.delete(&token, &format!("/v1/threads/{parent}")).await;
    assert_eq!(status, 202);
    let patch = c
        .until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread })
                if thread.id == child && thread.parent_thread_id.is_none() =>
            {
                Some(thread.clone())
            }
            _ => None,
        })
        .await;
    let orphan = row(&app, child).await;
    assert_eq!(patch.rev, orphan.rev, "the patch is the row as it is");
    assert_eq!(orphan.parent_thread_id, None);
    assert!(orphan.spawned, "kept when the link goes");
    assert!(
        app.core.store.thread(parent).await.unwrap().is_none(),
        "the parent is deleted"
    );

    let res = request(&mut cd, 1, "k-orphan", "thread.start", start_params("Grandchild")).await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");
    assert_eq!(row(&app, child).await.spawn_count, 0);
    let (status, body) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(), "parent_thread_id": child }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");
}

/// Two requests with different keys at one below the limit: exactly one
/// more thread is started.
#[tokio::test]
async fn concurrent_thread_starts_respect_the_limit() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.thread_spawn_limit = 2).await;
    let (_, token) = app.user().await;
    let parent = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    open_turn(&app, &mut d, parent, 1).await;
    started_id(&request(&mut d, 1, "k-1", "thread.start", start_params("A")).await);
    for (id, key) in [(10, "k-a"), (11, "k-b")] {
        d.send_raw(
            &json!({ "t": "req", "id": id, "key": key, "method": "thread.start", "params": start_params(key) })
                .to_string(),
        )
        .await;
    }
    let mut answers = HashMap::new();
    while answers.len() < 2 {
        let r = d
            .until(|m| match m {
                ControlToDaemon::Res(r) if r.id == 10 || r.id == 11 => Some(r.clone()),
                _ => None,
            })
            .await;
        answers.insert(r.id, r);
    }
    let ok = answers.values().filter(|r| r.ok).count();
    let over = answers
        .values()
        .filter(|r| error_code(r).as_deref() == Some("quota_exceeded"))
        .count();
    assert_eq!((ok, over), (1, 1), "{answers:?}");
    assert_eq!(row(&app, parent).await.spawn_count, 2);
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM threads WHERE parent_thread_id = $1")
        .bind(parent)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(children, 2);
    assert_eq!(events_of(&app, parent, "thread.spawned").await.len(), 2);
}

/// `thread.start` racing the end of the parent's turn: either it started a
/// thread inside the turn (`thread.spawned` before `turn.completed`, with
/// the turn), or it was refused and nothing was made.
#[tokio::test]
async fn thread_start_while_the_turn_completes() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let parent = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    let turn = open_turn(&app, &mut d, parent, 1).await;
    d.send_raw(
        &json!({ "t": "req", "id": 7, "key": "k-race", "method": "thread.start", "params": start_params("R") })
            .to_string(),
    )
    .await;
    d.send(&turn_completed(2, turn)).await;
    let (mut res, mut acked) = (None, false);
    while res.is_none() || !acked {
        match d
            .until(|m| match m {
                ControlToDaemon::Res(r) if r.id == 7 => Some(Some(r.clone())),
                ControlToDaemon::EventAck(a) if a.n == 2 => Some(None),
                _ => None,
            })
            .await
        {
            Some(r) => res = Some(r),
            None => acked = true,
        }
    }
    let res = res.unwrap();
    let seq_of = |ty: &'static str| {
        let pool = app.db.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT seq FROM events WHERE thread_id = $1 AND type = $2")
                .bind(parent)
                .bind(ty)
                .fetch_optional(&pool)
                .await
                .unwrap()
        }
    };
    let completed = seq_of("turn.completed").await.expect("the turn completed");
    let spawned = events_of(&app, parent, "thread.spawned").await;
    if res.ok {
        assert_eq!(spawned.len(), 1);
        assert_eq!(spawned[0].0, Some(turn));
        assert!(seq_of("thread.spawned").await.unwrap() < completed);
    } else {
        assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");
        assert!(spawned.is_empty());
        assert_eq!(row(&app, parent).await.spawn_count, 0);
    }
}

#[tokio::test]
async fn thread_start_is_refused_without_an_open_turn_or_past_the_limit() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.thread_spawn_limit = 2).await;
    let (_, token) = app.user().await;
    let parent = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    let res = request(&mut d, 1, "k-1", "thread.start", start_params("A")).await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");
    // The refusal is the key's answer for good.
    open_turn(&app, &mut d, parent, 1).await;
    let res = request(&mut d, 2, "k-1", "thread.start", start_params("A")).await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");

    started_id(&request(&mut d, 3, "k-2", "thread.start", start_params("B")).await);
    started_id(&request(&mut d, 4, "k-3", "thread.start", start_params("C")).await);
    let res = request(&mut d, 5, "k-4", "thread.start", start_params("D")).await;
    assert_eq!(error_code(&res).as_deref(), Some("quota_exceeded"), "{res:?}");
    assert!(
        res.error.as_ref().unwrap().message.contains("must write"),
        "{res:?}"
    );
    // After the user writes, it may start threads again.
    app.message(&token, parent, "m-again", "carry on").await;
    assert_eq!(row(&app, parent).await.spawn_count, 0);
    started_id(&request(&mut d, 6, "k-5", "thread.start", start_params("E")).await);
    assert_eq!(row(&app, parent).await.spawn_count, 1);
}

#[tokio::test]
async fn thread_start_checks_its_params_and_the_repository() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let parent = app.thread_with_repo(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    open_turn(&app, &mut d, parent, 1).await;

    // Another base branch.
    let res = request(
        &mut d,
        1,
        "k-branch",
        "thread.start",
        json!({ "title": "On a branch", "prompt": PROMPT, "base_branch": "release/2.0" }),
    )
    .await;
    let child = started_id(&res);
    let repo = row(&app, child).await.repo().unwrap();
    assert_eq!((repo.owner.as_str(), repo.name.as_str()), ("acme", "web"));
    assert_eq!(repo.base_branch.as_deref(), Some("release/2.0"));
    assert_eq!(
        events_of(&app, parent, "thread.spawned").await[0]
            .1
            .get("item_id"),
        None
    );

    let long = "x".repeat(32 * 1024 + 1);
    for (key, params) in [
        (
            "k-bad-branch",
            json!({ "title": "t", "prompt": PROMPT, "base_branch": "--upload-pack=x" }),
        ),
        (
            "k-dots",
            json!({ "title": "t", "prompt": PROMPT, "base_branch": "a..b" }),
        ),
        ("k-long", json!({ "title": "t", "prompt": long })),
        ("k-empty", json!({ "title": "t", "prompt": "  " })),
        ("k-item", json!({ "title": "t", "prompt": PROMPT, "item_id": "" })),
        (
            "k-item-ctl",
            json!({ "title": "t", "prompt": PROMPT, "item_id": "a\u{1}b" }),
        ),
        (
            "k-hidden",
            json!({ "title": "t", "prompt": "\u{200b}\u{202e}\r" }),
        ),
    ] {
        let res = request(&mut d, 2, key, "thread.start", params).await;
        assert_eq!(
            error_code(&res).as_deref(),
            Some("invalid_request"),
            "{key}: {res:?}"
        );
    }
    // Exactly 32 KiB is taken; a title is made from the prompt when empty.
    let res = request(
        &mut d,
        3,
        "k-max",
        "thread.start",
        json!({ "title": " ", "prompt": format!("First line\n{}", "y".repeat(32 * 1024 - 11)) }),
    )
    .await;
    assert_eq!(row(&app, started_id(&res)).await.title, "First line");

    // What another thread's agent wrote reaches this one without hidden
    // characters; line feeds and tabs stay.
    let res = request(
        &mut d,
        5,
        "k-clean",
        "thread.start",
        json!({ "title": "Bad\u{202e}name\u{200b}", "prompt": "Do\u{202e} this\u{200b}\r\n\tnow\u{1b}[0m" }),
    )
    .await;
    let clean = started_id(&res);
    assert_eq!(row(&app, clean).await.title, "Badname");
    let text = events_of(&app, clean, "trigger.received").await[0].1["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.ends_with("Your task:\n\nDo this\n\tnow[0m"), "{text:?}");

    // The user can no longer use the repository.
    let none: &[&str] = &[];
    app.link_repos(&token, &[(DEFAULT_INSTALLATION, none)]).await;
    let res = request(&mut d, 4, "k-unlinked", "thread.start", start_params("Gone")).await;
    assert_eq!(
        error_code(&res).as_deref(),
        Some("repo_not_accessible"),
        "{res:?}"
    );
}

#[tokio::test]
async fn a_parent_without_a_repository_takes_no_base_branch() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let parent = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    open_turn(&app, &mut d, parent, 1).await;
    let res = request(
        &mut d,
        1,
        "k-1",
        "thread.start",
        json!({ "title": "t", "prompt": PROMPT, "base_branch": "main" }),
    )
    .await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");
    let child = started_id(&request(&mut d, 2, "k-2", "thread.start", start_params("t")).await);
    let (_, t) = app.get(&token, &format!("/v1/threads/{child}")).await;
    assert_eq!(t.get("repo"), None, "{t}");
}

/// The parent's effort goes with its model only while the model takes it;
/// else the new thread gets the user's default model at its default
/// effort.
#[tokio::test]
async fn a_started_thread_drops_an_effort_its_model_no_longer_takes() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let parent = app.thread(&token).await;
    sqlx::query("UPDATE threads SET effort = 'no-such-effort' WHERE id = $1")
        .bind(parent)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let (mut d, _) = app.running_daemon(&token, parent).await;
    open_turn(&app, &mut d, parent, 1).await;
    let child = started_id(&request(&mut d, 1, "k-1", "thread.start", start_params("t")).await);
    let child = row(&app, child).await;
    assert_eq!(child.model, app.core.config.default_model);
    assert_eq!(child.effort, None);
}

/// A started thread goes through the slot gate as any thread: over the
/// user's cap it waits for a slot.
#[tokio::test]
async fn a_started_thread_waits_for_a_slot() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let (status, body) = app
        .patch(&token, "/v1/me/settings", json!({ "max_active_threads": 1 }))
        .await;
    assert_eq!(status, 200, "{body}");
    let parent = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    open_turn(&app, &mut d, parent, 1).await;
    let child = started_id(&request(&mut d, 1, "k-1", "thread.start", start_params("t")).await);
    let deadline = tokio::time::Instant::now() + WAIT;
    while row(&app, child).await.waiting_for_slot_at.is_none() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let child_row = row(&app, child).await;
    assert!(child_row.waiting_for_slot_at.is_some());
    assert_eq!(child_row.state, "cold");
}

// ---- parent_thread_id over REST -------------------------------------------------

#[tokio::test]
async fn create_thread_takes_a_parent() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let (_, other) = app.user().await;
    let parent = app.thread(&token).await;
    let child = Uuid::new_v4();
    let (status, t) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": child, "parent_thread_id": parent,
                    "message": { "client_msg_id": "m-child", "text": "hi" } }),
        )
        .await;
    assert_eq!(status, 201, "{t}");
    assert_eq!(t["parent_thread_id"], json!(parent));
    let created = events_of(&app, child, "thread.created").await;
    assert_eq!(created[0].1["parent_thread_id"], json!(parent));
    // The first input is the client's message as ever; nothing in the
    // parent, no counter.
    assert_eq!(events_of(&app, child, "message.user").await.len(), 1);
    assert!(events_of(&app, parent, "thread.spawned").await.is_empty());
    assert_eq!(row(&app, parent).await.spawn_count, 0);
    // A thread without one says nothing of it.
    let (_, p) = app.get(&token, &format!("/v1/threads/{parent}")).await;
    assert_eq!(p.get("parent_thread_id"), None, "{p}");
    let (_, list) = app.get(&token, "/v1/threads").await;
    let listed = list["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == json!(child))
        .cloned()
        .unwrap();
    assert_eq!(listed["parent_thread_id"], json!(parent));

    // Another user's thread, or none: not found. A child: not a parent.
    for missing in [app.thread(&other).await, Uuid::new_v4()] {
        let (status, body) = app
            .post(
                &token,
                "/v1/threads",
                json!({ "id": Uuid::new_v4(), "parent_thread_id": missing }),
            )
            .await;
        assert_eq!(status, 404, "{body}");
        assert_eq!(body["error"]["code"], "thread_not_found");
    }
    let (status, body) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(), "parent_thread_id": child }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");
    // A parent that went, or changed hands, after the check: the row's
    // trigger leaves no link, and nothing is created.
    let user = row(&app, parent).await.user_id;
    for gone in [app.thread(&other).await, Uuid::new_v4()] {
        let id = Uuid::new_v4();
        let outcome = app
            .core
            .store
            .create_thread(&nanode_control::store::NewThread {
                id,
                user_id: user,
                title: "t".to_owned(),
                repo: None,
                model: app.core.config.default_model.clone(),
                effort: None,
                message: None,
                parent_thread_id: Some(gone),
                spawned: false,
                harness: nanode_proto::Harness::Pi,
            })
            .await
            .unwrap();
        assert!(
            matches!(outcome, nanode_control::store::CreateOutcome::ParentNotFound),
            "{outcome:?}"
        );
        assert!(app.core.store.thread(id).await.unwrap().is_none());
    }
    // A client's base branch is checked as the agent's is.
    let (status, body) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(),
                    "repo": { "provider": "github", "owner": "acme", "name": "web", "base_branch": "-x" } }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
}

/// Deleting a parent leaves its children with no parent; deleting the user
/// deletes parents and children alike.
#[tokio::test]
async fn a_deleted_parent_leaves_its_children() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let parent = app.thread(&token).await;
    let child = Uuid::new_v4();
    let (status, body) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": child, "parent_thread_id": parent }),
        )
        .await;
    assert_eq!(status, 201, "{body}");
    // A model change waiting on the child (set with the trigger that
    // applies it off, as only a busy thread holds one): clearing the link
    // must not apply it.
    sqlx::query("ALTER TABLE threads DISABLE TRIGGER thread_apply_next_model")
        .execute(&app.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE threads SET next_model = 'claude-next' WHERE id = $1")
        .bind(child)
        .execute(&app.db.pool)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE threads ENABLE TRIGGER thread_apply_next_model")
        .execute(&app.db.pool)
        .await
        .unwrap();
    let before = row(&app, child).await;
    let rev = before.rev;
    let (status, _) = app.delete(&token, &format!("/v1/threads/{parent}")).await;
    assert_eq!(status, 202);
    let deadline = tokio::time::Instant::now() + WAIT;
    while app.core.store.thread(parent).await.unwrap().is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        app.core.store.thread(parent).await.unwrap().is_none(),
        "the parent is deleted"
    );
    let orphan = row(&app, child).await;
    assert_eq!(orphan.parent_thread_id, None);
    assert_eq!(orphan.rev, rev + 1);
    assert_eq!(orphan.next_model.as_deref(), Some("claude-next"));
    assert_eq!(orphan.model, before.model);
    assert!(!orphan.spawned, "made over REST");
    let (status, t) = app.get(&token, &format!("/v1/threads/{child}")).await;
    assert_eq!(status, 200, "{t}");
    assert_eq!(t.get("parent_thread_id"), None, "{t}");

    // Deleting the user deletes parents and children alike.
    let grandparent = app.thread(&token).await;
    let (status, body) = app
        .post(
            &token,
            "/v1/threads",
            json!({ "id": Uuid::new_v4(), "parent_thread_id": grandparent }),
        )
        .await;
    assert_eq!(status, 201, "{body}");
    sqlx::query("DELETE FROM auth.users WHERE id = $1")
        .bind(user)
        .execute(&app.db.pool)
        .await
        .unwrap();
    // The account's deletion moves both to `deleting`; the reaper then
    // deletes them, the parent's row taking the child's link with it.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        app.core.tick().await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM threads WHERE user_id = $1")
            .bind(user)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
        if left == 0 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{left} threads left");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
