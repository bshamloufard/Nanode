//! Stored artifacts in the control plane (`artifact.begin`,
//! `artifact.commit`, the download URL, expiry and deletion), against real
//! Postgres, the in-memory bucket, the stub provider and an in-test daemon.

mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use common::*;
use nanode_proto::common::ArtifactKind;
use nanode_proto::daemon::{ArtifactBegin, ArtifactCommit, ArtifactLink, DaemonCall, Response};
use serde_json::Value;
use uuid::Uuid;

async fn start(db: TestDb) -> TestApp {
    TestApp::start_with(db, |t| {
        sleepy(t);
        t.artifacts.max_bytes = 1000;
        t.artifacts.thread_max_bytes = 1500;
    })
    .await
}

static NEXT_ID: AtomicU64 = AtomicU64::new(100);

/// A daemon request under `key`; waits for its answer.
async fn req(d: &mut DaemonConn, key: &str, call: DaemonCall) -> Response {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    d.request(id, key, call).await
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
