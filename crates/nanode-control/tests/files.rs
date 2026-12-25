//! `GET /v1/threads/{id}/files` and `/diff`, forwarded to the daemon as
//! `fs.read` and `git.diff`.

mod common;

use std::time::Duration;

use common::*;
use nanode_proto::daemon::ControlCall;
use serde_json::json;

#[tokio::test]
async fn files_and_diff_are_forwarded() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    let file = json!({ "path": "src/main.rs", "bytes": 12, "text": "fn main() {}", "truncated": false });
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/files?path=src/main.rs"),
    );
    let (id, c) = d.next_call().await;
    match c {
        ControlCall::FsRead(r) => {
            assert_eq!(r.path, "src/main.rs");
            assert_eq!(r.max_bytes, None);
        }
        other => panic!("expected fs.read, got {other:?}"),
    }
    d.answer(id, file.clone()).await;
    assert_eq!(call.await.unwrap(), (200, file));

    // A path is passed as given: the daemon confines it. No path is the
    // workspace itself.
    let listing = json!({ "entries": [{ "name": "src", "kind": "directory" }], "truncated": false });
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/files?path=../etc"),
    );
    let (id, c) = d.next_call().await;
    assert!(
        matches!(&c, ControlCall::FsRead(r) if r.path == "../etc"),
        "{c:?}"
    );
    d.refuse(id, "path_not_found", "No such path.").await;
    let (status, body) = call.await.unwrap();
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"]["code"], "path_not_found");

    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/files"),
    );
    let (id, c) = d.next_call().await;
    assert!(matches!(&c, ControlCall::FsRead(r) if r.path.is_empty()), "{c:?}");
    d.answer(id, listing.clone()).await;
    assert_eq!(call.await.unwrap(), (200, listing));

    let diff = json!({ "repos": [{ "path": "web", "base": "abc123", "diff": "+x\n", "truncated": false }] });
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/diff"),
    );
    let (id, c) = d.next_call().await;
    assert!(matches!(c, ControlCall::GitDiff(_)), "{c:?}");
    d.answer(id, diff.clone()).await;
    assert_eq!(call.await.unwrap(), (200, diff));

    // An answer of the wrong shape is not passed on.
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/diff"),
    );
    let (id, _) = d.next_call().await;
    d.answer(id, json!({ "nothing": true })).await;
    assert_eq!(call.await.unwrap().0, 503);
}

#[tokio::test]
async fn refused_when_not_active_or_not_the_callers() {
    let db = need_db!();
    let app = TestApp::start(db).await;
    let (_, token) = app.user().await;
    let (_, other) = app.user().await;
    let cold = app.thread(&token).await;
    for path in ["files?path=a", "diff"] {
        let (status, body) = app.get(&token, &format!("/v1/threads/{cold}/{path}")).await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["error"]["code"], "thread_not_active");
    }
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    for path in ["files?path=a", "diff"] {
        let (status, body) = app.get(&other, &format!("/v1/threads/{thread}/{path}")).await;
        assert_eq!(status, 404, "{body}");
        assert_eq!(body["error"]["code"], "thread_not_found");
    }
    let (status, _) = app
        .get(&token, &format!("/v1/threads/{}/diff", uuid::Uuid::new_v4()))
        .await;
    assert_eq!(status, 404);
    // Nothing reached the daemon.
    d.no_call().await;
}

#[tokio::test]
async fn a_diff_is_waited_for_as_long_as_the_daemon_may_take() {
    // The daemon has 60 seconds for `git.diff` (daemon-protocol.md); the
    // route waits a little longer, and its HTTP limit is longer still.
    let waited = nanode_control::Tunables::default().diff_timeout;
    assert!(waited > Duration::from_secs(60), "{waited:?}");
    assert!(nanode_control::app::DIFF_REQUEST_TIMEOUT > waited);
    assert!(nanode_control::app::API_REQUEST_TIMEOUT < Duration::from_secs(60));

    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.workspace_timeout = Duration::from_millis(300);
        t.diff_timeout = Duration::from_secs(5);
    })
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    // A diff answered after the time `fs.read` is allowed still arrives.
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/diff"),
    );
    let (id, _) = d.next_call().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    d.answer(id, json!({ "repos": [] })).await;
    assert_eq!(call.await.unwrap(), (200, json!({ "repos": [] })));
    // `fs.read` keeps its own, shorter wait.
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/files"),
    );
    let (id, _) = d.next_call().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    d.answer(id, json!({ "path": "", "entries": [] })).await;
    assert_eq!(call.await.unwrap().0, 503);
}

#[tokio::test]
async fn an_unanswered_request_times_out_cleanly() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        t.workspace_timeout = Duration::from_millis(300);
        t.diff_timeout = Duration::from_millis(300);
    })
    .await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let started = std::time::Instant::now();
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/diff"),
    );
    let (id, _) = d.next_call().await;
    let (status, body) = call.await.unwrap();
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["error"]["code"], "unavailable");
    assert!(started.elapsed() < Duration::from_secs(5));
    // A late answer is dropped, and the connection carries on.
    d.answer(id, json!({ "repos": [] })).await;
    let call = app.later(
        reqwest::Method::GET,
        &token,
        &format!("/v1/threads/{thread}/diff"),
    );
    let (id, _) = d.next_call().await;
    d.answer(id, json!({ "repos": [] })).await;
    assert_eq!(call.await.unwrap(), (200, json!({ "repos": [] })));

    // With no daemon connected, unavailable at once.
    d.close().await;
    app.wait_daemon_gone(thread).await;
    let (status, body) = app.get(&token, &format!("/v1/threads/{thread}/diff")).await;
    assert_eq!(status, 503, "{body}");
}
