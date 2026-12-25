//! The screen in the control plane: stored artifacts (`artifact.begin`,
//! `artifact.commit`, the download URL, expiry and deletion), the live view
//! and the desktop's control, against real Postgres, the in-memory bucket,
//! the stub provider and an in-test daemon.

mod common;

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use common::*;
use nanode_control::Tunables;
use nanode_proto::client::{ClientOp, ServerMsg, Subscribe, ThreadPatch};
use nanode_proto::common::{ArtifactKind, ControlHolder, DesktopInfo};
use nanode_proto::daemon::{
    ArtifactBegin, ArtifactCommit, ArtifactLink, ControlCall, ControlToDaemon, DaemonCall, DaemonRequest,
    DaemonToControl, Response, Status,
};
use serde_json::{Value, json};
use uuid::Uuid;

/// The engine's own code for "going away".
const GOING_AWAY: u16 = 1001;

fn tune(t: &mut Tunables) {
    t.min_idle_to_warm_secs = 0;
    t.min_warm_to_cold_secs = 0;
    t.capsule_write_timeout = Duration::from_secs(1);
    t.shutdown_wait = Duration::from_millis(200);
    t.artifacts.max_bytes = 1000;
    t.artifacts.thread_max_bytes = 1500;
}

async fn start(db: TestDb) -> TestApp {
    TestApp::start_with(db, tune).await
}

/// Wait until `check` holds.
async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let ok = tokio::time::timeout(WAIT, async {
        loop {
            if check().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(ok.is_ok(), "never happened: {what}");
}

async fn row(app: &TestApp, thread: Uuid) -> nanode_control::store::ThreadRow {
    app.core.store.thread(thread).await.unwrap().expect("thread row")
}

static NEXT_ID: AtomicU64 = AtomicU64::new(100);

/// A daemon request under `key`; waits for its answer.
async fn req(d: &mut DaemonConn, key: &str, call: DaemonCall) -> Response {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    d.send(&DaemonToControl::Req(DaemonRequest {
        id,
        key: key.to_owned(),
        call,
    }))
    .await;
    d.until(|m| match m {
        ControlToDaemon::Res(r) if r.id == id => Some(r.clone()),
        _ => None,
    })
    .await
}

fn begin(kind: ArtifactKind, bytes: u64) -> DaemonCall {
    let mime = match kind {
        ArtifactKind::Screenshot => "image/png",
        ArtifactKind::File | ArtifactKind::Diff => "text/plain",
        _ => "video/mp4",
    };
    begin_as(kind, mime, bytes)
}

fn begin_as(kind: ArtifactKind, mime: &str, bytes: u64) -> DaemonCall {
    DaemonCall::ArtifactBegin(ArtifactBegin {
        kind,
        title: "Demo".to_owned(),
        mime: mime.to_owned(),
        bytes,
        duration_ms: Some(1500),
    })
}

fn video(bytes: u64) -> DaemonCall {
    begin(ArtifactKind::Video, bytes)
}

fn commit(artifact_id: Uuid) -> DaemonCall {
    DaemonCall::ArtifactCommit(ArtifactCommit { artifact_id })
}

#[track_caller]
fn code(r: &Response) -> String {
    assert!(!r.ok, "expected a refusal");
    r.error.as_ref().expect("an error").code.to_string()
}

/// The artifact id and the object key of a successful begin.
#[track_caller]
fn begun(r: &Response) -> (Uuid, String) {
    assert!(r.ok, "artifact.begin refused: {:?}", r.error);
    let result = r.result.as_ref().expect("a result");
    let id = Uuid::parse_str(result["artifact_id"].as_str().expect("artifact_id")).expect("uuid");
    let url = result["put_url"].as_str().expect("put_url");
    let key = url
        .strip_prefix("memory://PUT/")
        .and_then(|k| k.split('?').next())
        .expect("a memory upload URL");
    (id, key.to_owned())
}

/// Begin, upload and commit a video of `bytes` bytes.
async fn stored_video(app: &TestApp, d: &mut DaemonConn, bytes: u64) -> (Uuid, String) {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (id, key) = begun(&req(d, &format!("art-{n}-begin"), video(bytes)).await);
    app.objects.insert(&key, vec![7u8; bytes as usize]);
    let r = req(d, &format!("art-{n}-commit"), commit(id)).await;
    assert!(r.ok, "artifact.commit refused: {:?}", r.error);
    (id, key)
}

async fn stored_bytes(app: &TestApp, thread: Uuid) -> i64 {
    sqlx::query_scalar("SELECT stored_bytes FROM threads WHERE id = $1")
        .bind(thread)
        .fetch_one(&app.db.pool)
        .await
        .unwrap()
}

async fn created_events(app: &TestApp, thread: Uuid) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT data FROM events WHERE thread_id = $1 AND type = 'artifact.created' ORDER BY seq",
    )
    .bind(thread)
    .fetch_all(&app.db.pool)
    .await
    .unwrap()
}

fn url_path(thread: Uuid, artifact: Uuid) -> String {
    format!("/v1/threads/{thread}/artifacts/{artifact}/url")
}

// ---- Artifacts ----------------------------------------------------------------

#[tokio::test]
async fn a_video_is_begun_uploaded_and_committed() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    let first = req(&mut d, "cap-7-begin", video(700)).await;
    let (id, key) = begun(&first);
    assert_eq!(key, format!("artifacts/{user}/{thread}/{id}"));
    let put_url = first.result.as_ref().unwrap()["put_url"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(put_url.contains("bytes=700"), "the size is signed in");
    assert!(
        put_url.contains("content_type=video%2Fmp4"),
        "the media type is signed in: {put_url}"
    );
    let stored: String =
        sqlx::query_scalar("SELECT result::text FROM daemon_requests WHERE thread_id = $1 AND key = $2")
            .bind(thread)
            .bind("cap-7-begin")
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert!(
        !stored.contains("memory://") && !stored.contains("put_url"),
        "{stored}"
    );

    // A resend is answered with the same artifact and a fresh URL.
    let again = req(&mut d, "cap-7-begin", video(700)).await;
    assert_eq!(begun(&again), (id, key.clone()));
    assert!(created_events(&app, thread).await.is_empty());

    app.objects.insert(&key, vec![7u8; 700]);
    let done = req(&mut d, "cap-7-commit", commit(id)).await;
    assert!(done.ok, "{:?}", done.error);
    assert_eq!(done.result, None);

    let events = created_events(&app, thread).await;
    assert_eq!(events.len(), 1);
    let e = &events[0];
    assert_eq!(e["artifact_id"], id.to_string());
    assert_eq!(e["kind"], "video");
    assert_eq!(e["title"], "Demo");
    assert_eq!(e["mime"], "video/mp4");
    assert_eq!(e["bytes"], 700);
    assert_eq!(e["duration_ms"], 1500);
    assert_eq!(e["stored"], true);
    assert!(e.get("url").is_none(), "{e}");
    assert!(
        !e.to_string().contains("artifacts/"),
        "no storage path in the event: {e}"
    );
    let expires: DateTime<Utc> = e["expires_at"].as_str().unwrap().parse().unwrap();
    let thirty = Utc::now() + chrono::Duration::days(30);
    assert!((expires - thirty).num_minutes().abs() < 5, "{expires}");
    assert_eq!(stored_bytes(&app, thread).await, 700);
    let (storage_key, url): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT storage_key, url FROM artifacts WHERE id = $1")
            .bind(id)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert_eq!((storage_key, url), (None, None), "nothing of storage in the row");

    // A resend of the commit is answered from the stored answer; a second
    // commit under another key is refused; neither appends.
    assert!(req(&mut d, "cap-7-commit", commit(id)).await.ok);
    assert_eq!(
        code(&req(&mut d, "cap-7-commit-2", commit(id)).await),
        "invalid_request"
    );
    // And a resend of the begin no longer signs an upload.
    assert_eq!(
        code(&req(&mut d, "cap-7-begin", video(700)).await),
        "invalid_request"
    );
    assert_eq!(created_events(&app, thread).await.len(), 1);

    let (status, body) = app.get(&token, &url_path(thread, id)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["url"],
        format!(
            "memory://GET/{key}?response_content_type=video%2Fmp4\
             &response_content_disposition=attachment&expires_in=300"
        ),
        "the download is signed with the artifact's type, as an attachment"
    );
    let until: DateTime<Utc> = body["expires_at"].as_str().unwrap().parse().unwrap();
    assert!(until > Utc::now() && until <= Utc::now() + chrono::Duration::minutes(5));
}

#[tokio::test]
async fn begin_and_commit_refusals() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    // Over the artifact cap, and kinds that are not stored.
    assert_eq!(code(&req(&mut d, "b-1", video(1001)).await), "quota_exceeded");
    // A media type the kind does not allow.
    for (key, kind, mime) in [
        ("m-1", ArtifactKind::File, "text/html"),
        ("m-2", ArtifactKind::Screenshot, "image/svg+xml"),
        ("m-3", ArtifactKind::Video, "video/webm"),
    ] {
        assert_eq!(
            code(&req(&mut d, key, begin_as(kind, mime, 1)).await),
            "invalid_request",
            "{mime}"
        );
    }
    assert_eq!(
        code(&req(&mut d, "b-2", begin(ArtifactKind::PullRequest, 1)).await),
        "invalid_request"
    );
    // A refusal is stored for its key.
    assert_eq!(code(&req(&mut d, "b-1", video(10)).await), "quota_exceeded");

    // Over the thread's cap, pending artifacts counted.
    let (big, big_key) = begun(&req(&mut d, "b-3", video(800)).await);
    assert_eq!(code(&req(&mut d, "b-4", video(800)).await), "quota_exceeded");
    let (small, small_key) = begun(&req(&mut d, "b-5", video(700)).await);

    // No bytes uploaded, then the wrong size.
    assert_eq!(code(&req(&mut d, "c-1", commit(big)).await), "artifact_not_found");
    app.objects.insert(&big_key, vec![1u8; 799]);
    assert_eq!(code(&req(&mut d, "c-2", commit(big)).await), "artifact_not_found");
    assert!(
        app.objects.object(&big_key).is_none(),
        "the mis-sized upload is gone"
    );
    // The artifact still waits for a correct upload.
    app.objects.insert(&big_key, vec![1u8; 800]);
    assert!(req(&mut d, "c-3", commit(big)).await.ok);
    assert_eq!(code(&req(&mut d, "c-4", commit(big)).await), "invalid_request");

    // An unknown id, and another thread's.
    assert_eq!(
        code(&req(&mut d, "c-5", commit(Uuid::now_v7())).await),
        "artifact_not_found"
    );
    let other = app.thread(&token).await;
    let (mut d2, _) = app.running_daemon(&token, other).await;
    let (theirs, theirs_key) = begun(&req(&mut d2, "b-1", video(10)).await);
    app.objects.insert(&theirs_key, vec![1u8; 10]);
    assert_eq!(
        code(&req(&mut d, "c-6", commit(theirs)).await),
        "artifact_not_found"
    );
    assert!(created_events(&app, other).await.is_empty());
    assert!(req(&mut d2, "c-1", commit(theirs)).await.ok, "its own daemon can");

    // A connection whose generation is no longer the thread's.
    app.objects.insert(&small_key, vec![1u8; 700]);
    sqlx::query("UPDATE threads SET generation = generation + 1 WHERE id = $1")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(code(&req(&mut d, "b-6", video(1)).await), "thread_not_running");
    assert_eq!(
        code(&req(&mut d, "c-7", commit(small)).await),
        "thread_not_running"
    );
    assert_eq!(created_events(&app, thread).await.len(), 1);
    assert_eq!(stored_bytes(&app, thread).await, 800);
}

/// A storage fault is `internal` (the daemon protocol's code for a fault
/// on the answering side, retried with the same key), and is not stored for
/// the key: the retry succeeds once storage is back.
#[tokio::test]
async fn a_storage_fault_answers_internal() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;

    app.objects.fail_signing(true);
    assert_eq!(code(&req(&mut d, "f-1", video(10)).await), "internal");
    app.objects.fail_signing(false);
    let (id, key) = begun(&req(&mut d, "f-1", video(10)).await);
    app.objects.insert(&key, vec![1u8; 10]);

    app.objects.fail_heads(true);
    assert_eq!(code(&req(&mut d, "f-2", commit(id)).await), "internal");
    app.objects.fail_heads(false);
    let done = req(&mut d, "f-2", commit(id)).await;
    assert!(done.ok, "{:?}", done.error);
}

/// The lifetime a memory upload URL was signed for, in seconds.
fn put_url_secs(r: &Response) -> u64 {
    let url = r.result.as_ref().expect("a result")["put_url"]
        .as_str()
        .expect("put_url");
    url.split("expires_in=")
        .nth(1)
        .expect("expires_in")
        .parse()
        .expect("secs")
}

async fn begun_ago(app: &TestApp, artifact: Uuid, secs: i64) {
    sqlx::query("UPDATE artifacts SET created_at = now() - make_interval(secs => $2) WHERE id = $1")
        .bind(artifact)
        .bind(secs as f64)
        .execute(&app.db.pool)
        .await
        .unwrap();
}

/// An upload URL never outlives its artifact's pending window: after the
/// sweep drops the row, no URL handed out for it still works. A repeat of
/// the begin too close to the end of the window is refused.
#[tokio::test]
async fn an_upload_url_ends_before_its_pending_artifact_is_dropped() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let limits = app.core.tunables.artifacts.clone();
    let pending = limits.pending_ttl.as_secs() as i64;

    let first = req(&mut d, "w-1", video(10)).await;
    let (id, _) = begun(&first);
    assert_eq!(
        put_url_secs(&first),
        limits.put_url_ttl.as_secs(),
        "the usual 15 minutes"
    );

    // Ten minutes of the window left: the URL ends before them.
    begun_ago(&app, id, pending - 600).await;
    let again = req(&mut d, "w-1", video(10)).await;
    assert_eq!(begun(&again).0, id);
    let secs = put_url_secs(&again);
    assert!((60..600).contains(&secs), "{secs}");

    // Less than a minute (once the margin is taken): refused.
    begun_ago(&app, id, pending - 30).await;
    assert_eq!(code(&req(&mut d, "w-1", video(10)).await), "invalid_request");
    begun_ago(&app, id, pending + 30).await;
    assert_eq!(code(&req(&mut d, "w-1", video(10)).await), "invalid_request");
}

/// Deleting a thread destroys its machine before it deletes its artifact
/// objects, so an upload URL the machine still holds cannot put an object
/// back after the deletion.
#[tokio::test]
async fn deleting_a_thread_destroys_its_machine_before_its_artifact_objects() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let (_, key) = stored_video(&app, &mut d, 30).await;

    let gate = app.provider.destroy_gate.lock().await;
    let (status, body) = app.delete(&token, &format!("/v1/threads/{thread}")).await;
    assert_eq!(status, 202, "{body}");
    eventually("the machine is being destroyed", || async {
        app.provider.with(|s| s.destroy_calls) > 0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let prefix = format!("artifacts/{user}/{thread}/");
    assert!(
        !app.objects.deletes().iter().any(|k| k.starts_with(&prefix)),
        "no artifact object is deleted while the machine may still run"
    );
    assert!(app.objects.object(&key).is_some());
    drop(gate);
    eventually("the thread is gone", || async {
        app.core.store.thread(thread).await.unwrap().is_none()
    })
    .await;
    assert!(app.objects.object(&key).is_none());
}

#[tokio::test]
async fn the_url_is_for_the_owner_of_a_stored_artifact_until_it_expires() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let (_, stranger) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let (id, _) = stored_video(&app, &mut d, 100).await;
    let (pending, _) = begun(&req(&mut d, "p-1", video(5)).await);
    let linked = req(
        &mut d,
        "l-1",
        DaemonCall::ArtifactLink(ArtifactLink {
            kind: ArtifactKind::Preview,
            title: "Preview".to_owned(),
            url: "https://example.com/app".to_owned(),
        }),
    )
    .await;
    let linked = Uuid::parse_str(linked.result.unwrap()["artifact_id"].as_str().unwrap()).unwrap();

    assert_eq!(app.get(&token, &url_path(thread, id)).await.0, 200);
    let not_found = |(status, body): (u16, Value)| {
        assert_eq!(status, 404, "{body}");
        assert_eq!(body["error"]["code"], "artifact_not_found", "{body}");
    };
    not_found(app.get(&stranger, &url_path(thread, id)).await);
    not_found(app.get(&token, &url_path(thread, Uuid::now_v7())).await);
    not_found(app.get(&token, &url_path(thread, pending)).await);
    not_found(app.get(&token, &url_path(thread, linked)).await);
    not_found(app.get(&token, &url_path(Uuid::now_v7(), id)).await);

    sqlx::query("UPDATE artifacts SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(id)
        .execute(&app.db.pool)
        .await
        .unwrap();
    not_found(app.get(&token, &url_path(thread, id)).await);
}

#[tokio::test]
async fn the_sweep_deletes_expired_bytes_once_and_drops_abandoned_uploads() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let (old, old_key) = stored_video(&app, &mut d, 700).await;
    let (shot, shot_key) = begun(&req(&mut d, "s-1", begin(ArtifactKind::Screenshot, 100)).await);
    app.objects.insert(&shot_key, vec![2u8; 100]);
    assert!(req(&mut d, "s-2", commit(shot)).await.ok);
    assert_eq!(stored_bytes(&app, thread).await, 800);
    let screenshot = &created_events(&app, thread).await[1];
    assert!(
        screenshot.get("expires_at").is_none(),
        "only videos expire: {screenshot}"
    );

    sqlx::query("UPDATE artifacts SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(old)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let report = app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert_eq!(report.artifacts_expired, 1);
    assert!(
        app.objects.object(&old_key).is_none(),
        "the expired bytes are gone"
    );
    assert!(app.objects.object(&shot_key).is_some());
    let deleted: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT bytes_deleted_at FROM artifacts WHERE id = $1")
            .bind(old)
            .fetch_one(&app.db.pool)
            .await
            .unwrap();
    assert!(deleted.is_some(), "the row says so");
    assert_eq!(stored_bytes(&app, thread).await, 100);
    let deletes = app.objects.deletes().len();
    let report = app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert_eq!(report.artifacts_expired, 0);
    assert_eq!(app.objects.deletes().len(), deletes, "nothing deleted twice");

    // Begun and uploaded, never committed: dropped after `pending_ttl`.
    let (lost, lost_key) = begun(&req(&mut d, "a-1", video(10)).await);
    app.objects.insert(&lost_key, vec![3u8; 10]);
    assert_eq!(
        app.core
            .sweep()
            .await
            .unwrap()
            .expect("no other sweep runs")
            .artifacts_abandoned,
        0
    );
    sqlx::query("UPDATE artifacts SET created_at = now() - interval '2 hours' WHERE id = $1")
        .bind(lost)
        .execute(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(
        app.core
            .sweep()
            .await
            .unwrap()
            .expect("no other sweep runs")
            .artifacts_abandoned,
        1
    );
    assert!(app.objects.object(&lost_key).is_none());
    assert_eq!(
        code(&req(&mut d, "a-2", commit(lost)).await),
        "artifact_not_found"
    );
    let orphans: i64 = sqlx::query_scalar("SELECT count(*) FROM capsule_orphans")
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(orphans, 0, "every noted object was deleted");
}

#[tokio::test]
async fn deleting_a_thread_leaves_no_artifact_object() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    stored_video(&app, &mut d, 300).await;
    let (_, pending_key) = begun(&req(&mut d, "p-1", video(10)).await);
    app.objects.insert(&pending_key, vec![1u8; 10]);
    let elsewhere = format!("artifacts/{user}/{}/{}", Uuid::new_v4(), Uuid::new_v4());
    app.objects.insert(&elsewhere, vec![1u8; 3]);

    let (status, body) = app.delete(&token, &format!("/v1/threads/{thread}")).await;
    assert_eq!(status, 202, "{body}");
    eventually("the thread is gone", || async {
        app.core.store.thread(thread).await.unwrap().is_none()
    })
    .await;
    let prefix = format!("artifacts/{user}/{thread}/");
    let left: Vec<String> = app
        .objects
        .keys()
        .into_iter()
        .filter(|k| k.starts_with(&prefix))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(
        app.objects.object(&elsewhere).is_some(),
        "another thread's object stays"
    );
}

async fn storage_rows(app: &TestApp, user: Uuid) -> Vec<i64> {
    sqlx::query_scalar("SELECT bytes FROM usage_ledger WHERE user_id = $1 AND kind = 'storage' ORDER BY ts")
        .bind(user)
        .fetch_all(&app.db.pool)
        .await
        .unwrap()
}

/// While a thread is deleted its artifacts stop counting before the
/// meter's last row is written, and the sweep does not count the thread's
/// bytes again: the meter's last row for it says it holds nothing.
#[tokio::test]
async fn the_storage_meter_during_a_deletion() {
    let db = need_db!();
    let app = start(db).await;
    let (user, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let (old, _) = stored_video(&app, &mut d, 100).await;
    stored_video(&app, &mut d, 200).await;
    assert_eq!(stored_bytes(&app, thread).await, 300);

    // The deletion stops at the artifact objects, which cannot go yet.
    app.objects.fail_deletes(true);
    let (status, _) = app.delete(&token, &format!("/v1/threads/{thread}")).await;
    assert_eq!(status, 202);
    eventually("the deletion reached the artifact objects", || async {
        !app.objects.deletes().is_empty()
    })
    .await;
    let marked: Vec<Option<DateTime<Utc>>> =
        sqlx::query_scalar("SELECT bytes_deleted_at FROM artifacts WHERE thread_id = $1")
            .bind(thread)
            .fetch_all(&app.db.pool)
            .await
            .unwrap();
    assert_eq!(marked.len(), 2);
    assert!(marked.iter().all(Option::is_some), "{marked:?}");

    // One of them expires meanwhile: the sweep writes nothing for the
    // thread being deleted.
    sqlx::query("UPDATE artifacts SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(old)
        .execute(&app.db.pool)
        .await
        .unwrap();
    let rows = storage_rows(&app, user).await;
    app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert_eq!(
        storage_rows(&app, user).await,
        rows,
        "no meter row from the sweep"
    );
    assert!(
        app.core.store.recount_storage(thread).await.unwrap().is_none(),
        "a deleting thread is not counted again"
    );

    app.objects.fail_deletes(false);
    app.core.carry_delete(thread).await.unwrap();
    assert!(app.core.store.thread(thread).await.unwrap().is_none());
    // The meter's zero row is the capsule service's (this test's stands in
    // for it and writes none); nothing else wrote one during the deletion.
    assert_eq!(storage_rows(&app, user).await, rows);
}

/// A thread whose stored bytes are to be counted again after an expiry is
/// recorded in the database with the expiry, so a recount that failed (or
/// never ran, the process having stopped) is done by a later sweep.
#[tokio::test]
async fn a_recount_owed_is_done_by_a_later_sweep() {
    let db = need_db!();
    let app = start(db).await;
    let (_, token) = app.user().await;
    let thread = app.thread(&token).await;
    let (mut d, _) = app.running_daemon(&token, thread).await;
    let (old, _) = stored_video(&app, &mut d, 100).await;
    stored_video(&app, &mut d, 200).await;
    // As a sweep leaves it when it expired the bytes and stopped before
    // its recount.
    sqlx::query("UPDATE artifacts SET bytes_deleted_at = now() WHERE id = $1")
        .bind(old)
        .execute(&app.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO storage_recounts (thread_id) VALUES ($1)")
        .bind(thread)
        .execute(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(stored_bytes(&app, thread).await, 300);

    app.core.sweep().await.unwrap().expect("no other sweep runs");
    assert_eq!(stored_bytes(&app, thread).await, 200);
    let owed: i64 = sqlx::query_scalar("SELECT count(*) FROM storage_recounts")
        .fetch_one(&app.db.pool)
        .await
        .unwrap();
    assert_eq!(owed, 0);
}

// ---- Live view and control -----------------------------------------------------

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
    d.send(&DaemonToControl::Res(Response {
        id,
        ok: true,
        result: Some(result),
        error: None,
    }))
    .await;
}

fn live_view_path(thread: Uuid) -> String {
    format!("/v1/threads/{thread}/desktop/live-view")
}

/// Ask for a live view while the daemon answers `desktop.start`.
async fn live_view(app: &TestApp, token: &str, thread: Uuid, d: &mut DaemonConn) -> (u16, Value) {
    let asked = {
        let (http, url, token) = (
            app.http.clone(),
            app.url(&live_view_path(thread)),
            token.to_owned(),
        );
        tokio::spawn(async move {
            let r = http.post(url).bearer_auth(token).send().await.expect("request");
            let status = r.status().as_u16();
            (status, r.json::<Value>().await.unwrap_or(Value::Null))
        })
    };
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

async fn next_input(d: &mut DaemonConn) -> i64 {
    d.until(|m| match m {
        ControlToDaemon::Input(i) => Some(i.seq),
        _ => None,
    })
    .await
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
    let used = row(&app, thread).await.last_used_at;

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
        row(&app, thread).await.last_used_at > used,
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
    let mark = next_input(&mut d).await;
    d.send(&desktop_status(false, ControlHolder::Agent, mark)).await;
    eventually("the input is delivered", || async {
        row(&app, thread).await.delivered_input_seq == mark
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
        tune(t);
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
    let asked = {
        let (http, url, token) = (app.http.clone(), app.url(&live_view_path(thread)), token.clone());
        tokio::spawn(async move {
            let r = http.post(url).bearer_auth(token).send().await.expect("request");
            (
                r.status().as_u16(),
                r.json::<Value>().await.unwrap_or(Value::Null),
            )
        })
    };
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
        let asked = {
            let (http, url, token) = (app.http.clone(), app.url(&live_view_path(thread)), token.clone());
            tokio::spawn(async move {
                let r = http.post(url).bearer_auth(token).send().await.expect("request");
                (
                    r.status().as_u16(),
                    r.json::<Value>().await.unwrap_or(Value::Null),
                )
            })
        };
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
        let asked = {
            let (http, url, token) = (app.http.clone(), app.url(&live_view_path(thread)), token.clone());
            tokio::spawn(async move {
                let r = http.post(url).bearer_auth(token).send().await.expect("request");
                (
                    r.status().as_u16(),
                    r.json::<Value>().await.unwrap_or(Value::Null),
                )
            })
        };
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

/// Ask for a live view in the background; the daemon's side is the
/// caller's.
fn ask_live_view(app: &TestApp, token: &str, thread: Uuid) -> tokio::task::JoinHandle<(u16, Value)> {
    let (http, url, token) = (
        app.http.clone(),
        app.url(&live_view_path(thread)),
        token.to_owned(),
    );
    tokio::spawn(async move {
        let r = http.post(url).bearer_auth(token).send().await.expect("request");
        let status = r.status().as_u16();
        (status, r.json::<Value>().await.unwrap_or(Value::Null))
    })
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
        let asked = ask_live_view(&app, &token, thread);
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
    let asked = ask_live_view(&app, &token, thread);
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
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(0),
    }))
    .await;
    c.until(|m| matches!(m, ServerMsg::CaughtUp(_)).then_some(()))
        .await;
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
    let mut late = ClientConn::open(&app, &token).await;
    late.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    let desktop = late
        .until(|m| match m {
            ServerMsg::CaughtUp(cu) => Some(cu.desktop.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        desktop,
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

/// Take control as the user while the daemon answers.
async fn take_control(app: &TestApp, token: &str, thread: Uuid, d: &mut DaemonConn) {
    let path = format!("/v1/threads/{thread}/desktop/control");
    let asked = {
        let (http, url, token) = (app.http.clone(), app.url(&path), token.to_owned());
        tokio::spawn(async move {
            let r = http
                .post(url)
                .bearer_auth(token)
                .json(&json!({ "holder": "user" }))
                .send()
                .await
                .expect("request");
            r.status().as_u16()
        })
    };
    assert_eq!(answer_control(d).await, ControlHolder::User);
    assert_eq!(asked.await.unwrap(), 204);
}

#[tokio::test]
async fn control_goes_back_to_the_agent_when_the_last_live_view_ends() {
    let db = need_db!();
    let app = TestApp::start_with(db, |t| {
        tune(t);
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
    let mut c = ClientConn::open(&app, &token).await;
    c.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: Some(0),
    }))
    .await;
    c.until(|m| matches!(m, ServerMsg::CaughtUp(_)).then_some(()))
        .await;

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
    let asked = {
        let (http, url, token) = (app.http.clone(), app.url(&path), token.clone());
        tokio::spawn(async move {
            let r = http
                .post(url)
                .bearer_auth(token)
                .json(&json!({ "holder": "user" }))
                .send()
                .await
                .expect("request");
            r.status().as_u16()
        })
    };
    let (id, holder) = d
        .until(|m| match m {
            ControlToDaemon::Req(r) => match &r.call {
                ControlCall::DesktopControl(p) => Some((r.id, p.holder.clone())),
                _ => None,
            },
            _ => None,
        })
        .await;
    assert_eq!(holder, ControlHolder::User);
    d.send(&DaemonToControl::Res(Response::done(id))).await;
    assert_eq!(asked.await.unwrap(), 204);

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
    let mut late = ClientConn::open(&app, &token).await;
    late.send(&ClientOp::Subscribe(Subscribe {
        thread_id: thread,
        after_seq: None,
    }))
    .await;
    let desktop = late
        .until(|m| match m {
            ServerMsg::CaughtUp(cu) => Some(cu.desktop.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        desktop,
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
    let mark = next_input(&mut d).await;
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
    let before = row(&app, thread).await;
    let (status, body) = app.post(&token, &keepalive(thread), json!({})).await;
    assert_eq!(status, 204, "{body}");
    let after = row(&app, thread).await;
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
