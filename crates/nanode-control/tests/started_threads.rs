//! What an agent starts (decision 0026) as the control plane sees it:
//! subagent items, `thread.start` and `parent_thread_id`. Against the
//! hand-driven fake daemon socket.

mod common;

use std::collections::HashMap;
use std::time::Duration;

use common::*;
use nanode_proto::client::{ClientOp, ServerMsg, Subscribe, ThreadPatch};
use nanode_proto::daemon::{ControlToDaemon, DaemonToControl, Input, InputKind, Response};
use nanode_proto::events::TriggerSource;
use serde_json::{Value, json};
use uuid::Uuid;

fn started_id(res: &Response) -> Uuid {
    assert!(res.ok, "thread.start refused: {:?}", res.error);
    res.result.as_ref().unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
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
    let turn = app.open_turn(&mut d, thread, 1).await;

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
    let turn = app.open_turn(&mut d, parent, 1).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: parent,
        after_seq: None,
    }))
    .await;
    c.until(|m| matches!(m, ServerMsg::CaughtUp(_)).then_some(()))
        .await;
    let parent_row = app.row(parent).await;

    let res = d
        .request_json(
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
    let child_row = app.row(child).await;
    assert!(child_row.spawned);
    assert!(!app.row(parent).await.spawned);
    assert_eq!(child_row.user_id, user);
    assert_eq!(child_row.effort, parent_row.effort);
    assert_eq!(child_row.spawn_count, 0);
    assert_eq!(app.row(parent).await.spawn_count, 1);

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
    eventually("the child is woken", async || app.state(child).await != "cold").await;
    let woken: Vec<String> = sqlx::query_scalar(
        "SELECT data->>'reason' FROM events WHERE thread_id = $1 AND type = 'thread.state' ORDER BY seq",
    )
    .bind(child)
    .fetch_all(&app.db.pool)
    .await
    .unwrap();
    assert_eq!(woken.first().map(String::as_str), Some("trigger"), "{woken:?}");

    // The same key again: the same thread, nothing made twice.
    let again = d
        .request_json(2, "k-start-1", "thread.start", start_params("Other"))
        .await;
    assert_eq!(started_id(&again), child);
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM threads WHERE parent_thread_id = $1")
        .bind(parent)
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(children, 1);
    assert_eq!(app.row(parent).await.spawn_count, 1);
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
    app.open_turn(&mut d, parent, 1).await;
    let res = d
        .request_json(1, "k-run", "thread.start", start_params("Child"))
        .await;
    let child = started_id(&res);
    assert_eq!(app.row(child).await.repo, None, "a parent with no repository");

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
    let res = cd
        .request_json(1, "k-nested", "thread.start", start_params("Grandchild"))
        .await;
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
    let (mut cd, _) = DaemonConn::booted(app, &boot).await;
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
    app.open_turn(&mut d, parent, 1).await;
    let child = started_id(
        &d.request_json(1, "k-1", "thread.start", start_params("Child"))
            .await,
    );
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
    let orphan = app.row(child).await;
    assert_eq!(patch.rev, orphan.rev, "the patch is the row as it is");
    assert_eq!(orphan.parent_thread_id, None);
    assert!(orphan.spawned, "kept when the link goes");
    assert!(
        app.core.store.thread(parent).await.unwrap().is_none(),
        "the parent is deleted"
    );

    let res = cd
        .request_json(1, "k-orphan", "thread.start", start_params("Grandchild"))
        .await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");
    assert_eq!(app.row(child).await.spawn_count, 0);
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
    app.open_turn(&mut d, parent, 1).await;
    started_id(&d.request_json(1, "k-1", "thread.start", start_params("A")).await);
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
    assert_eq!(app.row(parent).await.spawn_count, 2);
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
    let turn = app.open_turn(&mut d, parent, 1).await;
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
        assert_eq!(app.row(parent).await.spawn_count, 0);
    }
}

#[tokio::test]
async fn thread_start_is_refused_without_an_open_turn_or_past_the_limit() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.thread_spawn_limit = 2).await;
    let (_, token) = app.user().await;
    let parent = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    let res = d.request_json(1, "k-1", "thread.start", start_params("A")).await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");
    // The refusal is the key's answer for good.
    app.open_turn(&mut d, parent, 1).await;
    let res = d.request_json(2, "k-1", "thread.start", start_params("A")).await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");

    started_id(&d.request_json(3, "k-2", "thread.start", start_params("B")).await);
    started_id(&d.request_json(4, "k-3", "thread.start", start_params("C")).await);
    let res = d.request_json(5, "k-4", "thread.start", start_params("D")).await;
    assert_eq!(error_code(&res).as_deref(), Some("quota_exceeded"), "{res:?}");
    assert!(
        res.error.as_ref().unwrap().message.contains("must write"),
        "{res:?}"
    );
    // After the user writes, it may start threads again.
    app.message(&token, parent, "m-again", "carry on").await;
    assert_eq!(app.row(parent).await.spawn_count, 0);
    started_id(&d.request_json(6, "k-5", "thread.start", start_params("E")).await);
    assert_eq!(app.row(parent).await.spawn_count, 1);
}

#[tokio::test]
async fn thread_start_checks_its_params_and_the_repository() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let parent = app.thread_with_repo(&token).await;
    let (mut d, _) = app.running_daemon(&token, parent).await;
    app.open_turn(&mut d, parent, 1).await;

    // Another base branch.
    let res = d
        .request_json(
            1,
            "k-branch",
            "thread.start",
            json!({ "title": "On a branch", "prompt": PROMPT, "base_branch": "release/2.0" }),
        )
        .await;
    let child = started_id(&res);
    let repo = app.row(child).await.repo().unwrap();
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
        let res = d.request_json(2, key, "thread.start", params).await;
        assert_eq!(
            error_code(&res).as_deref(),
            Some("invalid_request"),
            "{key}: {res:?}"
        );
    }
    // Exactly 32 KiB is taken; a title is made from the prompt when empty.
    let res = d
        .request_json(
            3,
            "k-max",
            "thread.start",
            json!({ "title": " ", "prompt": format!("First line\n{}", "y".repeat(32 * 1024 - 11)) }),
        )
        .await;
    assert_eq!(app.row(started_id(&res)).await.title, "First line");

    // What another thread's agent wrote reaches this one without hidden
    // characters; line feeds and tabs stay.
    let res = d.request_json(5,
        "k-clean",
        "thread.start",
        json!({ "title": "Bad\u{202e}name\u{200b}", "prompt": "Do\u{202e} this\u{200b}\r\n\tnow\u{1b}[0m" }),
    )
    .await;
    let clean = started_id(&res);
    assert_eq!(app.row(clean).await.title, "Badname");
    let text = events_of(&app, clean, "trigger.received").await[0].1["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.ends_with("Your task:\n\nDo this\n\tnow[0m"), "{text:?}");

    // The user can no longer use the repository.
    let none: &[&str] = &[];
    app.link_repos(&token, &[(DEFAULT_INSTALLATION, none)]).await;
    let res = d
        .request_json(4, "k-unlinked", "thread.start", start_params("Gone"))
        .await;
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
    app.open_turn(&mut d, parent, 1).await;
    let res = d
        .request_json(
            1,
            "k-1",
            "thread.start",
            json!({ "title": "t", "prompt": PROMPT, "base_branch": "main" }),
        )
        .await;
    assert_eq!(error_code(&res).as_deref(), Some("invalid_request"), "{res:?}");
    let child = started_id(&d.request_json(2, "k-2", "thread.start", start_params("t")).await);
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
    app.open_turn(&mut d, parent, 1).await;
    let child = started_id(&d.request_json(1, "k-1", "thread.start", start_params("t")).await);
    let child = app.row(child).await;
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
    app.open_turn(&mut d, parent, 1).await;
    let child = started_id(&d.request_json(1, "k-1", "thread.start", start_params("t")).await);
    eventually("the child waits for a slot", async || {
        app.row(child).await.waiting_for_slot_at.is_some()
    })
    .await;
    assert_eq!(app.state(child).await, "cold");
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
    assert_eq!(app.row(parent).await.spawn_count, 0);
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
    let user = app.row(parent).await.user_id;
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
    let before = app.row(child).await;
    let rev = before.rev;
    let (status, _) = app.delete(&token, &format!("/v1/threads/{parent}")).await;
    assert_eq!(status, 202);
    eventually("the parent is deleted", async || {
        app.core.store.thread(parent).await.unwrap().is_none()
    })
    .await;
    let orphan = app.row(child).await;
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
