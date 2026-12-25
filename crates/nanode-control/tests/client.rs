//! The client socket against real Postgres.

mod common;

use std::time::Duration;

use common::{ClientConn, Read, TestApp, item, turn_started};
use nanode_control::store::NewEvent;
use nanode_proto::EventData;
use nanode_proto::client::{ClientOp, ServerMsg, Subscribe, Thread, ThreadPatch, close};
use nanode_proto::daemon::{DaemonDelta, DaemonToControl};
use nanode_proto::events::{Notice, NoticeLevel};
use serde_json::json;
use uuid::Uuid;

/// Guarantees 1, 2, 7 and 8: concurrent appends get consecutive seqs, and
/// a subscriber that joins while they happen sees every one exactly once,
/// in order, with no gap between replay and live.
#[tokio::test]
async fn subscribing_during_appends_misses_nothing() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let total = 60;
    let writers: Vec<_> = (0..total)
        .map(|i| {
            let (http, url, token) = (
                app.http.clone(),
                app.url(&format!("/v1/threads/{thread}/messages")),
                token.clone(),
            );
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(i * 3)).await;
                let r = http
                    .post(url)
                    .bearer_auth(token)
                    .json(&json!({ "client_msg_id": format!("c-{i}"), "text": "x" }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 202);
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(40)).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(0),
    }))
    .await;
    for w in writers {
        w.await.unwrap();
    }
    let last = app.row(thread).await.last_seq;
    let mut seen = Vec::new();
    let mut caught_up = None;
    let mut baseline_first = None;
    while seen.last().copied().unwrap_or(0) < last {
        match c.recv_skip_patches().await {
            ServerMsg::Baseline(_) => {
                baseline_first.get_or_insert(seen.is_empty());
            }
            ServerMsg::Event(e) => seen.push(e.event.seq),
            ServerMsg::CaughtUp(cu) => caught_up = Some(cu.seq),
            _ => {}
        }
    }
    // When the subscription is served after the last append (a busy
    // machine), the replay holds every event and `caught_up` follows it.
    while caught_up.is_none() {
        match c.recv_skip_patches().await {
            ServerMsg::Event(e) => seen.push(e.event.seq),
            ServerMsg::CaughtUp(cu) => caught_up = Some(cu.seq),
            _ => {}
        }
    }
    assert_eq!(baseline_first, Some(true));
    let expected: Vec<i64> = (1..=last).collect();
    assert_eq!(seen, expected, "every event once, in order");
    let cu = caught_up.expect("caught_up sent");
    assert!(cu >= 1 && cu <= last);
    // Exactly `total` messages (plus thread.created and state changes).
    let messages = app
        .event_types(thread)
        .await
        .into_iter()
        .filter(|(_, t)| t == "message.user")
        .count();
    assert_eq!(messages, total as usize);
}

/// A thread the hub has forgotten: `caught_up` waits until a commit already
/// in the database has been published.
#[tokio::test]
async fn caught_up_waits_for_a_commit_not_yet_published() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    // Nobody watches the thread, so the hub forgets it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (release, gate) = tokio::sync::oneshot::channel::<()>();
    let core = app.core.clone();
    let commit = tokio::spawn(async move {
        core.commit(thread, move |store| async move {
            let notice = EventData::Notice(Notice {
                level: NoticeLevel::Info,
                code: "extension_notify".into(),
                message: "n".to_owned(),
            });
            let committed = store
                .append_control(thread, &[NewEvent::control(None, &notice).unwrap()])
                .await?;
            // In the database, not yet published.
            let _ = gate.await;
            Ok(committed)
        })
        .await
        .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(0),
    }))
    .await;
    let early = tokio::time::timeout(Duration::from_millis(400), async {
        loop {
            if let ServerMsg::CaughtUp(cu) = c.recv_skip_patches().await {
                return cu.seq;
            }
        }
    })
    .await;
    assert!(
        early.is_err(),
        "caught_up at {early:?} before the commit was published"
    );
    release.send(()).unwrap();
    let last = commit.await.unwrap().events[0].seq;
    let mut seen = Vec::new();
    let caught_up = loop {
        match c.recv_skip_patches().await {
            ServerMsg::Event(e) => seen.push(e.event.seq),
            ServerMsg::CaughtUp(cu) => break cu.seq,
            _ => {}
        }
    };
    assert_eq!(caught_up, last);
    assert_eq!(seen, (1..=last).collect::<Vec<_>>());
}

#[tokio::test]
async fn more_than_2000_missing_events_get_resync() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let notice = EventData::Notice(Notice {
        level: NoticeLevel::Info,
        code: "extension_notify".into(),
        message: "n".to_owned(),
    });
    let events: Vec<NewEvent> = (0..2001)
        .map(|_| NewEvent::control(None, &notice).unwrap())
        .collect();
    app.core.store.append_control(thread, &events).await.unwrap();
    let last = app.row(thread).await.last_seq;
    assert_eq!(last, 2002);
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(1),
    }))
    .await;
    match c.recv_skip_patches().await {
        ServerMsg::Resync(r) => assert_eq!((r.thread_id, r.last_seq), (thread, last)),
        other => panic!("expected resync, got {other:?}"),
    }
    // Exactly 2000 missing is replayed.
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(2),
    }))
    .await;
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::Baseline(_)));
    let mut n = 0;
    loop {
        match c.recv_skip_patches().await {
            ServerMsg::Event(_) => n += 1,
            ServerMsg::CaughtUp(cu) => {
                assert_eq!(cu.seq, last);
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(n, 2000);
    // Without after_seq nothing is replayed.
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::Baseline(_)));
    match c.recv_skip_patches().await {
        ServerMsg::CaughtUp(cu) => assert_eq!(cu.seq, last),
        other => panic!("expected caught_up, got {other:?}"),
    }
}

/// Guarantees 9 and 10: deltas only for started items, after caught_up,
/// flushed before item.completed and dropped after; the snapshot holds the
/// text so far.
#[tokio::test]
async fn deltas_are_gated_and_caught_up_carries_the_text() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let turn = app.open_turn(&mut d, thread, 1).await;
    let delta = |item: &str, offset: u64, text: &str| {
        DaemonToControl::Delta(DaemonDelta {
            item_id: item.to_owned(),
            kind: "text".into(),
            offset,
            text: text.to_owned(),
        })
    };
    // A delta for an item not started is dropped.
    d.send(&delta("it_1", 0, "early")).await;
    d.event(item(2, "item.started", turn, "it_1", "")).await.unwrap();
    d.send(&delta("it_1", 0, "Hello")).await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::Baseline(_)));
    match c.recv_skip_patches().await {
        ServerMsg::CaughtUp(cu) => {
            assert_eq!(cu.open_items.len(), 1);
            let open = &cu.open_items[0];
            assert_eq!(
                (open.item_id.as_str(), open.text.as_str(), open.text_offset),
                ("it_1", "Hello", 0)
            );
            assert_eq!(open.kind.as_str(), "text");
        }
        other => panic!("expected caught_up, got {other:?}"),
    }
    d.send(&delta("it_1", 5, " world")).await;
    match c.recv_skip_patches().await {
        ServerMsg::Delta(x) => assert_eq!(
            (x.item_id.as_str(), x.offset, x.text.as_str()),
            ("it_1", 5, " world")
        ),
        other => panic!("expected delta, got {other:?}"),
    }
    // A pending delta goes out before item.completed; later ones never.
    d.send(&delta("it_1", 11, "!")).await;
    d.event(item(3, "item.completed", turn, "it_1", "Hello world!"))
        .await
        .unwrap();
    d.send(&delta("it_1", 12, "late")).await;
    let mut order = Vec::new();
    loop {
        match c.recv_skip_patches().await {
            ServerMsg::Delta(x) => order.push(format!("delta:{}", x.text)),
            ServerMsg::Event(e) => {
                order.push(e.event.event_type.clone());
                if e.event.event_type == "item.completed" {
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(order, vec!["delta:!".to_owned(), "item.completed".to_owned()]);
    // Nothing more arrives for the item.
    let more = tokio::time::timeout(Duration::from_millis(300), c.read()).await;
    if let Ok(Read::Msg(ServerMsg::Delta(x))) = more {
        panic!("delta after item.completed: {x:?}");
    }
}

#[tokio::test]
async fn a_client_that_falls_behind_is_closed_with_4408() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.client_queue = 8).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::Baseline(_)));
    assert!(matches!(c.recv_skip_patches().await, ServerMsg::CaughtUp(_)));
    // Far more events in one publish than the socket may have queued.
    let notice = EventData::Notice(Notice {
        level: NoticeLevel::Info,
        code: "extension_notify".into(),
        message: "n".to_owned(),
    });
    let events: Vec<NewEvent> = (0..200)
        .map(|_| NewEvent::control(None, &notice).unwrap())
        .collect();
    app.core
        .commit(thread, move |store| async move {
            store.append_control(thread, &events).await
        })
        .await
        .unwrap();
    assert_eq!(c.closed().await, close::TOO_SLOW);
}

#[tokio::test]
async fn client_socket_close_codes_and_ops() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (user, token) = app.user().await;
    let (_, other) = app.user().await;
    // No token: 4401. No device: 4400.
    let mut c = ClientConn::connect(&app, None, Some(Uuid::new_v4())).await;
    assert_eq!(c.closed().await, close::UNAUTHORIZED);
    let mut c = ClientConn::connect(&app, Some(&token), None).await;
    assert_eq!(c.closed().await, close::BAD_REQUEST);
    // An expired token: 4401.
    let expired = app.jwks.token_for(Uuid::new_v4(), -120);
    let mut c = ClientConn::connect(&app, Some(&expired), Some(Uuid::new_v4())).await;
    assert_eq!(c.closed().await, close::UNAUTHORIZED);
    // The same device twice: the first is replaced.
    let device = Uuid::new_v4();
    let mut first = ClientConn::connect(&app, Some(&token), Some(device)).await;
    assert!(matches!(first.recv().await, ServerMsg::Ready(_)));
    let mut second = ClientConn::connect(&app, Some(&token), Some(device)).await;
    assert!(matches!(second.recv().await, ServerMsg::Ready(_)));
    assert_eq!(first.closed().await, close::REPLACED);
    // ping, term.*, unknown ops, bad ops.
    second
        .send_json(json!({ "op": "ping", "t": { "k": [1, 2] } }))
        .await;
    match second.recv_skip_patches().await {
        ServerMsg::Pong(p) => assert_eq!(p.t, Some(json!({ "k": [1, 2] }))),
        other => panic!("expected pong, got {other:?}"),
    }
    second.send_json(json!({ "op": "some.future.op" })).await;
    second
        .send_json(
            json!({ "op": "term.open", "thread_id": Uuid::new_v4(), "cols": 80, "rows": 24, "req_id": "r1" }),
        )
        .await;
    match second.recv_skip_patches().await {
        ServerMsg::Error(e) => assert_eq!(e.reference.as_deref(), Some("r1")),
        other => panic!("expected error, got {other:?}"),
    }
    second
        .send_json(json!({ "op": "subscribe", "thread_id": 7 }))
        .await;
    match second.recv_skip_patches().await {
        ServerMsg::Error(e) => assert_eq!(e.code.as_str(), "invalid_request"),
        other => panic!("expected error, got {other:?}"),
    }
    // auth with a fresh token of the same user is fine.
    let fresh = app.jwks.token_for(user, 7200);
    second.send_json(json!({ "op": "auth", "token": fresh })).await;
    assert!(matches!(second.recv_skip_patches().await, ServerMsg::AuthOk(_)));
    // auth as someone else closes with 4401.
    second.send_json(json!({ "op": "auth", "token": other })).await;
    assert_eq!(second.closed().await, close::UNAUTHORIZED);
}

#[tokio::test]
async fn thread_patches_reach_every_socket_of_the_user() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let mut c = ClientConn::open(&app, &token).await;
    let thread = app.thread(&token).await;
    let patched = c
        .until(|m| match m {
            ServerMsg::ThreadPatch(p) => serde_json::to_value(p).ok(),
            _ => None,
        })
        .await;
    assert_eq!(patched["thread"]["id"], thread.to_string());
}

/// Events that move only a thread's log share its patches (client-protocol.md,
/// The thread list): fewer patches than events, each newer than the one
/// before, and the last says where the thread is.
#[tokio::test]
async fn a_run_of_events_shares_thread_patches_and_the_last_is_current() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.delta_flush_interval = Duration::from_millis(500)).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut daemon, _) = app.running_daemon(&token, thread).await;
    let turn = Uuid::new_v4();
    let input = app.row(thread).await.last_input_seq;
    daemon.event(turn_started(1, turn, &[input])).await.unwrap();
    let mut c = ClientConn::open(&app, &token).await;
    for n in 2..=41 {
        daemon
            .event(item(n, "item.started", turn, &format!("it-{n}"), ""))
            .await
            .unwrap();
    }
    let stored = app.row(thread).await;
    let mut revs = Vec::new();
    let last = c
        .until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread }) => {
                revs.push(thread.rev);
                (thread.last_seq == stored.last_seq).then(|| thread.clone())
            }
            _ => None,
        })
        .await;
    // As written: a message's times have milliseconds, a row's microseconds.
    let written = |thread: &Thread| serde_json::to_value(thread).unwrap();
    assert_eq!(written(&last), written(&stored.to_api()));
    assert!(revs.is_sorted_by(|a, b| a < b), "{revs:?}");
    assert!(revs.len() < 40, "{} patches for 40 events", revs.len());
}

/// A patch that waits is dropped when a newer one, or the thread's end,
/// goes before it.
#[tokio::test]
async fn a_patch_that_waits_never_follows_a_newer_one_or_the_threads_end() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| t.delta_flush_interval = Duration::from_secs(3600)).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let mut old = app.row(thread).await;
    old.rev += 100;
    let hub = &app.core.hub;
    let mut c = ClientConn::open(&app, &token).await;
    // The first flush goes at once; the ones below are this test's.
    hub.thread_patch_soon(&old);
    // The thread's own patches, of its wake, are far below these revisions.
    let mut sent = async |rev: i64| {
        c.until(|m| match m {
            ServerMsg::ThreadPatch(ThreadPatch::Full { thread }) => {
                Some(thread.rev).filter(|rev| *rev >= 100)
            }
            ServerMsg::ThreadPatch(ThreadPatch::Deleted { rev, .. }) => Some(-rev),
            _ => None,
        })
        .await
            == rev
    };
    assert!(sent(old.rev).await);

    let mut newer = old.clone();
    old.rev += 1;
    newer.rev += 2;
    hub.thread_patch_soon(&old);
    hub.thread_patch(&newer);
    hub.flush();
    assert!(sent(newer.rev).await);

    newer.rev += 1;
    hub.thread_patch_soon(&newer);
    hub.thread_deleted(thread, user, newer.rev + 1);
    hub.flush();
    assert!(sent(-(newer.rev + 1)).await);
    // Whatever is sent next is the next thing the socket hears.
    newer.rev += 10;
    hub.thread_patch(&newer);
    assert!(sent(newer.rev).await);
}

/// `ready` is a socket's first message even while the user's threads change
/// (client-protocol.md, Opening, step 1): a socket is registered for
/// `thread.patch` only once `ready` is queued.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ready_comes_first_while_threads_change() {
    let db = need_db!();
    let app = std::sync::Arc::new(TestApp::start(db).await);
    let (_, token) = app.user().await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut storm = Vec::new();
    for _ in 0..3 {
        let (app, token, stop) = (app.clone(), token.clone(), stop.clone());
        storm.push(tokio::spawn(async move {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                app.thread(&token).await;
            }
        }));
    }
    for _ in 0..150 {
        let mut c = ClientConn::connect(&app, Some(&token), Some(Uuid::new_v4())).await;
        match c.recv().await {
            ServerMsg::Ready(_) => {}
            other => panic!("the first message is not ready: {other:?}"),
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for task in storm {
        task.await.expect("the thread storm");
    }
}

#[tokio::test]
async fn shutdown_closes_client_sockets_with_1012() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let mut c = ClientConn::open(&app, &token).await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    nanode_control::app::shutdown(&app.core).await;
    assert_eq!(c.closed().await, close::SERVER_RESTART);
    assert_eq!(d.closed().await, 1012);
}
