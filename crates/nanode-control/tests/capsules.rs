//! The capsule service against a bucket in memory and real Postgres.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use nanode_control::capsule::{CapsuleError, CapsuleLimits, CapsuleThread, Capsules, VerifyOutcome, service};
use nanode_control::objects::memory::MemoryStore;
use nanode_control::objects::{ObjectStore, blob_key, manifest_key, thread_prefix};
use nanode_control::store::Store;
use nanode_proto::capsule::{MANIFEST_SCHEMA, Manifest, Omitted, OmittedReason, Sha256Hex};
use nanode_proto::daemon::{BlobSize, CapsuleBegin, CapsuleCommit};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

/// A blob: its bytes and digest.
#[derive(Clone)]
struct Blob {
    sha: String,
    data: Vec<u8>,
}

fn blob(content: &str) -> Blob {
    let data = content.as_bytes().to_vec();
    Blob {
        sha: hex::encode(Sha256::digest(&data)),
        data,
    }
}

fn size(b: &Blob) -> u64 {
    b.data.len() as u64
}

/// A manifest whose session log is `blobs[0]` and whose repositories hold
/// the rest, one bundle each.
fn manifest(thread_id: Uuid, last_input_seq: i64, blobs: &[&Blob]) -> Manifest {
    let part = |b: &Blob, format: &str| json!({"blob": format!("sha256:{}", b.sha), "bytes": size(b), "format": format});
    let repos: Vec<_> = blobs[1..]
        .iter()
        .enumerate()
        .map(|(i, b)| {
            json!({
                "path": format!("repo{i}"),
                "pushed": false,
                "bundle": part(b, "git-bundle"),
                "wip_index_commit": "a71b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b",
                "wip_worktree_commit": "0d3c4b5a69788796a5b4c3d2e1f0a9b8c7d6e5f4",
            })
        })
        .collect();
    let distinct: BTreeSet<&str> = blobs.iter().map(|b| b.sha.as_str()).collect();
    let total: u64 = distinct
        .iter()
        .map(|s| blobs.iter().find(|b| b.sha == *s).map(|b| size(b)).unwrap_or(0))
        .sum();
    serde_json::from_value(json!({
        "schema": MANIFEST_SCHEMA,
        "thread_id": thread_id,
        "created_at": "2026-12-03T01:02:03.123Z",
        "at_seq": 5,
        "last_input_seq": last_input_seq,
        "daemon_version": "0.1.0",
        "harness": {"name": "pi", "version": "1.7.0", "session": part(blobs[0], "tar+zstd"), "session_id": "s-1"},
        "repos": repos,
        "env": {"base_image": "nanode-base:2026-12-01", "installed": {"apt": [], "npm_global": [], "pip": [], "steps": []}},
        "omitted": [],
        "total_bytes": total,
    }))
    .expect("test manifest")
}

fn begin_of(blobs: &[&Blob]) -> CapsuleBegin {
    CapsuleBegin {
        blobs: blobs
            .iter()
            .map(|b| BlobSize {
                sha256: Sha256Hex::parse(&b.sha).unwrap(),
                bytes: size(b),
            })
            .collect(),
    }
}

struct Fx {
    db: common::TestDb,
    mem: Arc<MemoryStore>,
    caps: Arc<dyn Capsules>,
    thread: CapsuleThread,
}

impl Fx {
    async fn new(db: common::TestDb, limits: CapsuleLimits) -> Self {
        let store = Store::new(db.pool.clone());
        let mem = Arc::new(MemoryStore::new());
        let caps = service(store.clone(), mem.clone() as Arc<dyn ObjectStore>, limits);
        let mut fx = Self {
            db,
            mem,
            caps,
            thread: CapsuleThread {
                thread_id: Uuid::nil(),
                user_id: Uuid::nil(),
                generation: 0,
            },
        };
        fx.thread = fx.new_thread().await;
        fx
    }

    async fn new_thread(&self) -> CapsuleThread {
        let user_id = Uuid::new_v4();
        let thread_id = Uuid::new_v4();
        sqlx::query("INSERT INTO auth.users (id, email) VALUES ($1, $2)")
            .bind(user_id)
            .bind(format!("{user_id}@example.test"))
            .execute(&self.db.pool)
            .await
            .unwrap();
        // A running thread at generation 0, as a daemon writing a capsule
        // finds it.
        sqlx::query(
            "INSERT INTO threads (id, user_id, title, model, state) VALUES ($1, $2, 't', 'm', 'active')",
        )
        .bind(thread_id)
        .bind(user_id)
        .execute(&self.db.pool)
        .await
        .unwrap();
        CapsuleThread {
            thread_id,
            user_id,
            generation: 0,
        }
    }

    fn key(&self, b: &Blob) -> String {
        blob_key(self.thread.user_id, self.thread.thread_id, &b.sha)
    }

    /// What a daemon does with the URLs: put each blob.
    fn upload(&self, blobs: &[&Blob]) {
        for b in blobs {
            self.mem.insert(&self.key(b), b.data.clone());
        }
    }

    /// Begin, upload what was asked for, commit.
    async fn write(&self, last_input_seq: i64, blobs: &[&Blob]) -> Result<i64, CapsuleError> {
        let begun = self.caps.begin(self.thread, begin_of(blobs)).await?;
        for m in &begun.missing {
            let b = blobs.iter().find(|b| b.sha == m.sha256.as_str()).unwrap();
            self.upload(&[b]);
        }
        let out = self
            .caps
            .commit(
                self.thread,
                CapsuleCommit {
                    manifest: manifest(self.thread.thread_id, last_input_seq, blobs),
                },
            )
            .await?;
        Ok(out.capsule_n)
    }

    async fn commit(&self, blobs: &[&Blob]) -> Result<i64, CapsuleError> {
        let out = self
            .caps
            .commit(
                self.thread,
                CapsuleCommit {
                    manifest: manifest(self.thread.thread_id, 0, blobs),
                },
            )
            .await?;
        Ok(out.capsule_n)
    }

    async fn retained(&self) -> Vec<i64> {
        sqlx::query_scalar("SELECT n FROM capsules WHERE thread_id = $1 ORDER BY n")
            .bind(self.thread.thread_id)
            .fetch_all(&self.db.pool)
            .await
            .unwrap()
    }

    /// Blobs whose `unreferenced_since` is set.
    async fn stamped(&self) -> BTreeSet<String> {
        sqlx::query_scalar(
            "SELECT sha256 FROM capsule_blobs WHERE thread_id = $1 AND unreferenced_since IS NOT NULL",
        )
        .bind(self.thread.thread_id)
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
        .into_iter()
        .collect()
    }

    async fn backdate(&self, b: &Blob, hours: i32) {
        sqlx::query(
            "UPDATE capsule_blobs SET unreferenced_since = now() - make_interval(hours => $3)
             WHERE thread_id = $1 AND sha256 = $2",
        )
        .bind(self.thread.thread_id)
        .bind(&b.sha)
        .bind(hours)
        .execute(&self.db.pool)
        .await
        .unwrap();
    }

    async fn capsule_n(&self) -> Option<i64> {
        sqlx::query_scalar("SELECT capsule_n FROM threads WHERE id = $1")
            .bind(self.thread.thread_id)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }
}

fn shas(blobs: &[&Blob]) -> BTreeSet<String> {
    blobs.iter().map(|b| b.sha.clone()).collect()
}

#[tokio::test]
async fn begin_offers_urls_only_for_missing_blobs_and_a_shared_capsule_uploads_only_new_ones() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    let (a, b, c) = (blob("a"), blob("bb"), blob("ccc"));
    sqlx::query(
        "UPDATE threads SET capsule_stale = true, capsule_failures = 3, capsule_retry_at = now(),
           delivered_input_seq = 3 WHERE id = $1",
    )
    .bind(fx.thread.thread_id)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    // Storage already holds `a` from an earlier, unfinished write.
    fx.upload(&[&a]);
    let begun = fx
        .caps
        .begin(fx.thread, begin_of(&[&a, &b, &c, &b]))
        .await
        .unwrap();
    let missing: Vec<&str> = begun.missing.iter().map(|m| m.sha256.as_str()).collect();
    assert_eq!(missing, vec![b.sha.as_str(), c.sha.as_str()]);
    for m in &begun.missing {
        let url = m.put_url.expose();
        assert!(url.starts_with("memory://PUT/"), "{url}");
        assert!(url.contains(&blob_key(
            fx.thread.user_id,
            fx.thread.thread_id,
            m.sha256.as_str()
        )));
        assert!(url.contains("expires_in=900"), "{url}");
    }
    fx.upload(&[&b, &c]);
    let out = fx
        .caps
        .commit(
            fx.thread,
            CapsuleCommit {
                manifest: manifest(fx.thread.thread_id, 7, &[&a, &b, &c]),
            },
        )
        .await
        .unwrap();
    assert_eq!(out.capsule_n, 1);
    let [event] = &out.committed.events[..] else {
        panic!("one event: {:?}", out.committed.events)
    };
    assert_eq!(event.event_type, "capsule.written");
    assert_eq!(
        event.data,
        json!({"capsule_n": 1, "at_seq": 5, "bytes": 6, "new_bytes": 6})
    );
    let row = out.committed.thread.as_ref().expect("thread row");
    assert_eq!(row.delivered_input_seq, 7);
    let stale: (bool, i32, bool) = sqlx::query_as(
        "SELECT capsule_stale, capsule_failures, capsule_retry_at IS NOT NULL FROM threads WHERE id = $1",
    )
    .bind(fx.thread.thread_id)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(
        stale,
        (false, 0, false),
        "a committed capsule ends the failing cycle"
    );
    assert_eq!(fx.capsule_n().await, Some(1));

    // The stored manifest carries its n and storage's total.
    let stored = fx
        .mem
        .object(&manifest_key(fx.thread.user_id, fx.thread.thread_id, 1))
        .expect("manifest object");
    let stored: Manifest = serde_json::from_slice(&stored).unwrap();
    assert_eq!((stored.n, stored.total_bytes), (Some(1), 6));

    // A second capsule sharing `a` and `c` asks only for `d`.
    let d = blob("dddd");
    let begun = fx.caps.begin(fx.thread, begin_of(&[&a, &c, &d])).await.unwrap();
    let missing: Vec<&str> = begun.missing.iter().map(|m| m.sha256.as_str()).collect();
    assert_eq!(missing, vec![d.sha.as_str()]);
    fx.upload(&[&d]);
    // An older input mark does not move the thread's back.
    let out = fx
        .caps
        .commit(
            fx.thread,
            CapsuleCommit {
                manifest: manifest(fx.thread.thread_id, 2, &[&a, &c, &d]),
            },
        )
        .await
        .unwrap();
    assert_eq!(out.capsule_n, 2);
    let data = &out.committed.events[0].data;
    assert_eq!((&data["bytes"], &data["new_bytes"]), (&json!(8), &json!(4)));
    assert_eq!(out.committed.thread.as_ref().unwrap().delivered_input_seq, 7);

    // No signed URL reaches an event.
    let data: Vec<String> = sqlx::query_scalar("SELECT data::text FROM events WHERE thread_id = $1")
        .bind(fx.thread.thread_id)
        .fetch_all(&fx.db.pool)
        .await
        .unwrap();
    assert!(data.iter().all(|d| !d.contains("memory://")));
}

#[tokio::test]
async fn commit_refuses_what_capsule_md_says_it_must() {
    let db = need_db!();
    let limits = CapsuleLimits {
        blob_max_bytes: 10,
        capsule_max_bytes: 16,
        ..CapsuleLimits::default()
    };
    let fx = Fx::new(db, limits).await;
    let (a, b, big, nine) = (blob("aaaa"), blob("bbbb"), blob("0123456789x"), blob("999999999"));
    fx.upload(&[&a, &b, &big, &nine]);
    let commit = |m: Manifest| fx.caps.commit(fx.thread, CapsuleCommit { manifest: m });

    // Another thread's manifest.
    let other = fx.new_thread().await;
    let e = commit(manifest(other.thread_id, 0, &[&a])).await.unwrap_err();
    assert!(matches!(e, CapsuleError::ManifestInvalid(_)), "{e:?}");

    // An unknown schema.
    let mut m = manifest(fx.thread.thread_id, 0, &[&a]);
    m.schema = MANIFEST_SCHEMA + 1;
    let e = commit(m).await.unwrap_err();
    assert!(matches!(e, CapsuleError::ManifestInvalid(_)), "{e:?}");

    // A malformed blob reference never becomes a request.
    let mut raw = serde_json::to_value(CapsuleCommit {
        manifest: manifest(fx.thread.thread_id, 0, &[&a]),
    })
    .unwrap();
    raw["manifest"]["harness"]["session"]["blob"] = json!("sha256:ABC");
    assert!(serde_json::from_value::<CapsuleCommit>(raw.clone()).is_err());
    raw["manifest"]["harness"]["session"]["blob"] = json!(a.sha);
    assert!(serde_json::from_value::<CapsuleCommit>(raw).is_err());

    // A blob storage lacks.
    let gone = blob("gone");
    let e = commit(manifest(fx.thread.thread_id, 0, &[&a, &gone]))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, CapsuleError::BlobMissing(s) if *s == gone.sha),
        "{e:?}"
    );

    // A blob whose stored size disagrees with the manifest.
    let mut m = manifest(fx.thread.thread_id, 0, &[&a]);
    m.harness.session.bytes = 5;
    let e = commit(m).await.unwrap_err();
    assert!(matches!(e, CapsuleError::ManifestInvalid(_)), "{e:?}");

    // A blob over the cap, and a capsule over the total.
    let e = commit(manifest(fx.thread.thread_id, 0, &[&big]))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, CapsuleError::BlobTooLarge(s) if *s == big.sha),
        "{e:?}"
    );
    let e = commit(manifest(fx.thread.thread_id, 0, &[&a, &b, &nine]))
        .await
        .unwrap_err();
    assert!(matches!(e, CapsuleError::QuotaExceeded), "{e:?}");

    // Begin refuses the same caps before anything is uploaded.
    let e = fx.caps.begin(fx.thread, begin_of(&[&big])).await.unwrap_err();
    assert!(matches!(e, CapsuleError::BlobTooLarge(_)), "{e:?}");
    let e = fx
        .caps
        .begin(fx.thread, begin_of(&[&a, &b, &nine]))
        .await
        .unwrap_err();
    assert!(matches!(e, CapsuleError::QuotaExceeded), "{e:?}");
    assert_eq!(e.code(), "quota_exceeded");

    // Nothing was committed.
    assert_eq!(fx.capsule_n().await, None);
    assert!(fx.retained().await.is_empty());
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM events WHERE type = 'capsule.written'")
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    assert_eq!(events, 0);

    // A blob that disappears after a commit is asked for again.
    assert_eq!(fx.commit(&[&a, &b]).await.unwrap(), 1);
    fx.mem.remove(&fx.key(&b));
    let e = fx.commit(&[&a, &b]).await.unwrap_err();
    assert!(matches!(&e, CapsuleError::BlobMissing(s) if *s == b.sha), "{e:?}");
    let begun = fx.caps.begin(fx.thread, begin_of(&[&a, &b])).await.unwrap();
    let missing: Vec<&str> = begun.missing.iter().map(|m| m.sha256.as_str()).collect();
    assert_eq!(missing, vec![b.sha.as_str()]);
}

#[tokio::test]
async fn n_increases_by_one_and_racing_commits_get_distinct_n() {
    let db = need_db!();
    let fx = Arc::new(Fx::new(db, CapsuleLimits::default()).await);
    let a = blob("a");
    fx.upload(&[&a]);
    assert_eq!(fx.commit(&[&a]).await.unwrap(), 1);
    assert_eq!(fx.commit(&[&a]).await.unwrap(), 2);

    fx.mem.set_latency(Duration::from_millis(5));
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let fx = fx.clone();
        let a = a.clone();
        tasks.push(tokio::spawn(async move { fx.commit(&[&a]).await.unwrap() }));
    }
    let mut ns = Vec::new();
    for t in tasks {
        ns.push(t.await.unwrap());
    }
    ns.sort_unstable();
    assert_eq!(ns, (3..=8).collect::<Vec<_>>());
    assert_eq!(fx.capsule_n().await, Some(8));
    let written: Vec<i64> = sqlx::query_scalar(
        "SELECT (data->>'capsule_n')::bigint FROM events WHERE type = 'capsule.written' ORDER BY seq",
    )
    .fetch_all(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(written, (1..=8).collect::<Vec<_>>());
}

#[tokio::test]
async fn retention_keeps_two_manifests_and_stamps_the_right_blobs() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    let (a, b, c, d) = (blob("a"), blob("b"), blob("c"), blob("d"));
    fx.write(0, &[&a, &b]).await.unwrap();
    fx.write(0, &[&a, &c]).await.unwrap();
    assert_eq!(fx.retained().await, vec![1, 2]);
    assert!(fx.stamped().await.is_empty());

    fx.write(0, &[&a, &d]).await.unwrap();
    assert_eq!(fx.retained().await, vec![2, 3]);
    assert_eq!(fx.stamped().await, shas(&[&b]));
    let (user, thread) = (fx.thread.user_id, fx.thread.thread_id);
    assert!(fx.mem.object(&manifest_key(user, thread, 1)).is_none());
    assert!(fx.mem.object(&manifest_key(user, thread, 2)).is_some());

    // `b` comes back: its stamp is cleared and `c` is stamped.
    fx.write(0, &[&a, &b]).await.unwrap();
    assert_eq!(fx.retained().await, vec![3, 4]);
    assert_eq!(fx.stamped().await, shas(&[&c]));
}

/// A manifest copy whose delete failed is not left behind: the sweep
/// deletes it.
#[tokio::test]
async fn a_manifest_copy_that_could_not_be_deleted_is_swept() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    let (a, b, c, d) = (blob("a"), blob("b"), blob("c"), blob("d"));
    fx.write(0, &[&a, &b]).await.unwrap();
    fx.write(0, &[&a, &c]).await.unwrap();
    fx.mem.fail_deletes(true);
    fx.write(0, &[&a, &d]).await.unwrap();
    let key = manifest_key(fx.thread.user_id, fx.thread.thread_id, 1);
    assert!(fx.mem.object(&key).is_some(), "the delete was meant to fail");
    assert_eq!(fx.retained().await, vec![2, 3]);

    // Storage is still refusing: the sweep keeps it for the next one.
    fx.caps.sweep_blobs().await.unwrap();
    assert!(fx.mem.object(&key).is_some());

    fx.mem.fail_deletes(false);
    fx.caps.sweep_blobs().await.unwrap();
    assert!(
        fx.mem.object(&key).is_none(),
        "the sweep deleted the orphaned copy"
    );
    assert!(
        fx.mem
            .object(&manifest_key(fx.thread.user_id, fx.thread.thread_id, 2))
            .is_some()
    );
    assert!(
        fx.mem
            .object(&manifest_key(fx.thread.user_id, fx.thread.thread_id, 3))
            .is_some()
    );
}

#[tokio::test]
async fn verify_reads_each_good_blob_once_and_catches_bad_ones() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    assert_eq!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::NoCapsule
    );

    let (a, b, c) = (blob("a"), blob("b"), blob("c"));
    fx.write(0, &[&a, &b, &c]).await.unwrap();
    assert_eq!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Verified { capsule_n: 1 }
    );
    assert_eq!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Verified { capsule_n: 1 }
    );
    for x in [&a, &b, &c] {
        assert_eq!(fx.mem.gets(&fx.key(x)), 1);
    }

    // A blob that reads back with other bytes.
    let d = blob("d");
    fx.write(0, &[&a, &b, &d]).await.unwrap();
    assert!(fx.mem.corrupt(&fx.key(&d)));
    assert_eq!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Bad {
            capsule_n: 2,
            sha256: d.sha.clone(),
            why: "mismatch"
        }
    );
    assert_eq!(fx.mem.gets(&fx.key(&a)), 1);

    // A blob deleted behind the service's back.
    let e = blob("e");
    fx.write(0, &[&a, &e]).await.unwrap();
    fx.mem.remove(&fx.key(&e));
    assert_eq!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Bad {
            capsule_n: 3,
            sha256: e.sha.clone(),
            why: "missing"
        }
    );

    // A capsule that says it left something out is incomplete, once its
    // blobs verify. Other reasons to leave things out do not count.
    let f = blob("f");
    let begun = fx.caps.begin(fx.thread, begin_of(&[&a, &f])).await.unwrap();
    assert_eq!(begun.missing.len(), 1);
    fx.upload(&[&f]);
    let mut m = manifest(fx.thread.thread_id, 0, &[&a, &f]);
    for (path, reason) in [
        ("node_modules", OmittedReason::Cache),
        ("data/big.bin", OmittedReason::NotCaptured),
        ("logs", OmittedReason::NotCaptured),
    ] {
        m.omitted.push(Omitted {
            path: path.to_owned(),
            reason,
            bytes: None,
            detail: None,
        });
    }
    fx.caps
        .commit(fx.thread, CapsuleCommit { manifest: m })
        .await
        .unwrap();
    assert_eq!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Incomplete {
            capsule_n: 4,
            paths: vec!["data/big.bin".to_owned(), "logs".to_owned()],
        }
    );
    // A blob that is bad is still reported first.
    fx.mem.remove(&fx.key(&f));
    sqlx::query("UPDATE capsule_blobs SET verified_at = NULL WHERE thread_id = $1")
        .bind(fx.thread.thread_id)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    assert!(matches!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Bad { capsule_n: 4, .. }
    ));

    // A thread naming a capsule with no record is an error, not NoCapsule.
    sqlx::query("UPDATE threads SET capsule_n = 99 WHERE id = $1")
        .bind(fx.thread.thread_id)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let e = fx.caps.verify_latest(fx.thread).await.unwrap_err();
    assert!(matches!(e, CapsuleError::Store(_)), "{e:?}");
}

#[tokio::test]
async fn a_restore_plan_signs_every_blob_and_names_the_fallback() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    let e = fx.caps.restore_plan(fx.thread, None).await.unwrap_err();
    assert!(matches!(e, CapsuleError::NoCapsule), "{e:?}");

    let (a, b, c) = (blob("a"), blob("b"), blob("c"));
    fx.write(0, &[&a, &b]).await.unwrap();
    fx.write(0, &[&a, &c, &c]).await.unwrap();

    let plan = fx.caps.restore_plan(fx.thread, None).await.unwrap();
    assert_eq!(plan.restore.manifest.n, Some(2));
    assert_eq!(plan.fallback_n, Some(1));
    let signed: BTreeSet<String> = plan
        .restore
        .blobs
        .keys()
        .map(|r| r.digest().as_str().to_owned())
        .collect();
    assert_eq!(signed, shas(&[&a, &c]));
    for (r, url) in &plan.restore.blobs {
        let url = url.expose();
        assert!(url.starts_with("memory://GET/"), "{url}");
        assert!(url.contains(&blob_key(
            fx.thread.user_id,
            fx.thread.thread_id,
            r.digest().as_str()
        )));
        assert!(url.contains("expires_in=1800"), "{url}");
    }

    let older = fx.caps.restore_plan(fx.thread, Some(1)).await.unwrap();
    assert_eq!(older.restore.manifest.n, Some(1));
    assert_eq!(older.fallback_n, None);
    let e = fx.caps.restore_plan(fx.thread, Some(7)).await.unwrap_err();
    assert!(matches!(e, CapsuleError::NoCapsule), "{e:?}");
}

#[tokio::test]
async fn the_sweep_takes_only_blobs_unreferenced_for_a_day() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    let (a, b, c, d) = (blob("a"), blob("b"), blob("c"), blob("d"));
    fx.write(0, &[&a, &b]).await.unwrap();
    fx.write(0, &[&a, &c]).await.unwrap();
    fx.write(0, &[&a, &d]).await.unwrap();
    assert_eq!(fx.stamped().await, shas(&[&b]));

    // Unreferenced for less than a day: kept.
    fx.backdate(&b, 23).await;
    assert_eq!(fx.caps.sweep_blobs().await.unwrap(), 0);
    assert!(fx.mem.object(&fx.key(&b)).is_some());

    // A write in progress names a new blob and `b` again, a day after `b`
    // was last referenced. Naming a blob does not reset its clock (a daemon
    // could keep junk for ever so): `b` goes, the new blob is kept.
    fx.backdate(&b, 25).await;
    let e = blob("e");
    let begun = fx.caps.begin(fx.thread, begin_of(&[&a, &b, &e])).await.unwrap();
    assert_eq!(begun.missing.len(), 1);
    fx.upload(&[&e]);
    assert_eq!(fx.caps.sweep_blobs().await.unwrap(), 1);
    assert!(fx.mem.object(&fx.key(&b)).is_none());
    assert!(fx.mem.object(&fx.key(&e)).is_some());

    // That write is abandoned; a day later its blob goes, and nothing
    // referenced.
    fx.backdate(&e, 25).await;
    assert_eq!(fx.caps.sweep_blobs().await.unwrap(), 1);
    assert!(fx.mem.object(&fx.key(&e)).is_none());
    for x in [&a, &c, &d] {
        assert!(fx.mem.object(&fx.key(x)).is_some());
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM capsule_blobs WHERE thread_id = $1")
        .bind(fx.thread.thread_id)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    assert_eq!(rows, 3);
    assert_eq!(fx.caps.sweep_blobs().await.unwrap(), 0);
}

#[tokio::test]
async fn a_commit_racing_the_sweep_never_loses_a_referenced_blob() {
    let db = need_db!();
    let fx = Arc::new(Fx::new(db, CapsuleLimits::default()).await);
    let a = blob("a");
    fx.write(0, &[&a]).await.unwrap();
    fx.mem.set_latency(Duration::from_millis(3));

    for round in 0..8 {
        // A blob from an older capsule, unreferenced for a day, then named
        // again by a commit that races the sweep.
        let old = blob(&format!("old-{round}"));
        fx.write(0, &[&a, &old]).await.unwrap();
        fx.write(0, &[&a]).await.unwrap();
        fx.write(0, &[&a]).await.unwrap();
        assert!(fx.stamped().await.contains(&old.sha));
        fx.backdate(&old, 25).await;

        let committing = {
            let (fx, a, old) = (fx.clone(), a.clone(), old.clone());
            tokio::spawn(async move { fx.commit(&[&a, &old]).await })
        };
        let sweeping = {
            let fx = fx.clone();
            tokio::spawn(async move { fx.caps.sweep_blobs().await.unwrap() })
        };
        let committed = committing.await.unwrap();
        sweeping.await.unwrap();
        match committed {
            // Committed first: the sweep left the blob alone.
            Ok(_) => assert!(fx.mem.object(&fx.key(&old)).is_some(), "round {round}"),
            // Swept first: the commit was refused, not recorded.
            Err(CapsuleError::BlobMissing(s)) => assert_eq!(s, old.sha),
            Err(e) => panic!("{e:?}"),
        }
        // Whatever happened, the latest capsule is whole.
        let plan = fx.caps.restore_plan(fx.thread, None).await.unwrap();
        for r in plan.restore.blobs.keys() {
            let key = blob_key(fx.thread.user_id, fx.thread.thread_id, r.digest().as_str());
            assert!(fx.mem.object(&key).is_some(), "round {round}");
        }
    }
}

#[tokio::test]
async fn delete_all_empties_the_thread_prefix_and_nothing_else() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    fx.mem.set_page_size(2);
    let blobs: Vec<Blob> = (0..5).map(|i| blob(&format!("blob {i}"))).collect();
    let refs: Vec<&Blob> = blobs.iter().collect();
    fx.write(0, &refs).await.unwrap();
    let other = fx.new_thread().await;
    let other_key = blob_key(other.user_id, other.thread_id, &blobs[0].sha);
    fx.mem.insert(&other_key, "x");

    fx.caps.delete_all(fx.thread).await.unwrap();
    let prefix = thread_prefix(fx.thread.user_id, fx.thread.thread_id);
    assert!(fx.mem.keys().iter().all(|k| !k.starts_with(&prefix)));
    assert!(fx.mem.object(&other_key).is_some());
    fx.caps.delete_all(fx.thread).await.unwrap();
}

#[tokio::test]
async fn begin_refuses_floods_empty_claims_and_too_much_in_flight() {
    let db = need_db!();
    let limits = CapsuleLimits {
        blob_max_bytes: 10,
        capsule_max_bytes: 16,
        ..CapsuleLimits::default()
    };
    let fx = Fx::new(db, limits).await;

    // More blobs than one capsule can have.
    let many: Vec<Blob> = (0..2049).map(|i| blob(&format!("{i}"))).collect();
    let refs: Vec<&Blob> = many.iter().collect();
    let e = fx.caps.begin(fx.thread, begin_of(&refs)).await.unwrap_err();
    assert!(matches!(e, CapsuleError::QuotaExceeded), "{e:?}");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM capsule_blobs WHERE thread_id = $1")
        .bind(fx.thread.thread_id)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);

    // A claim of 0 bytes is a lie unless the blob is the empty one.
    let mut lie = begin_of(&[&blob("not empty")]);
    lie.blobs[0].bytes = 0;
    let e = fx.caps.begin(fx.thread, lie).await.unwrap_err();
    assert!(matches!(e, CapsuleError::ManifestInvalid(_)), "{e:?}");
    let empty = blob("");
    let begun = fx.caps.begin(fx.thread, begin_of(&[&empty])).await.unwrap();
    assert_eq!(begun.missing.len(), 1);

    // Claims not yet committed count against the capsule cap: a second
    // begin naming other blobs cannot hand out more URLs than one capsule
    // may hold.
    let (x, y) = (blob("xxxxxxxxx"), blob("yyyyyyyyy"));
    fx.caps.begin(fx.thread, begin_of(&[&x])).await.unwrap();
    let e = fx.caps.begin(fx.thread, begin_of(&[&y])).await.unwrap_err();
    assert!(matches!(e, CapsuleError::QuotaExceeded), "{e:?}");
    // Naming `x` again is not counted twice.
    fx.caps.begin(fx.thread, begin_of(&[&x])).await.unwrap();
    // Once `x` is committed, `y` fits.
    fx.upload(&[&x]);
    assert_eq!(fx.commit(&[&x]).await.unwrap(), 1);
    fx.caps.begin(fx.thread, begin_of(&[&y])).await.unwrap();
}

/// Connections of this test database that have sat in an open
/// transaction, between statements, for longer than a statement takes:
/// they wait on something else.
async fn in_transaction(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = current_database() AND state LIKE 'idle in transaction%'
           AND state_change < clock_timestamp() - interval '80 milliseconds'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Run `work` with slow storage and check, while it waits on storage, that
/// no database transaction is held open.
async fn holds_no_transaction<F>(fx: &Arc<Fx>, what: &str, work: F)
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    fx.mem.set_latency(Duration::from_millis(150));
    let task = tokio::spawn(work);
    let mut seen = 0;
    while !task.is_finished() {
        seen = seen.max(in_transaction(&fx.db.pool).await);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.await.unwrap();
    fx.mem.set_latency(Duration::ZERO);
    assert_eq!(seen, 0, "{what} held a transaction open across a storage call");
}

/// A capsule of many blobs waits for a few round trips to storage, not for
/// one per blob, and what is wrong with it is still the first thing in the
/// manifest's order.
#[tokio::test]
async fn storage_is_asked_about_several_blobs_at_a_time() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    let blobs: Vec<Blob> = (0..20).map(|i| blob(&format!("blob {i}"))).collect();
    let all: Vec<&Blob> = blobs.iter().collect();
    fx.mem.set_latency(Duration::from_millis(20));

    let begun = fx.caps.begin(fx.thread, begin_of(&all)).await.unwrap();
    let asked_for: Vec<&str> = begun.missing.iter().map(|m| m.sha256.as_str()).collect();
    let expected: Vec<&str> = blobs.iter().map(|b| b.sha.as_str()).collect();
    assert_eq!(asked_for, expected);
    assert_eq!(fx.mem.most_at_once(), 8);

    fx.upload(&all);
    fx.mem.remove(&fx.key(&blobs[12]));
    fx.mem.remove(&fx.key(&blobs[3]));
    match fx.commit(&all).await {
        Err(CapsuleError::BlobMissing(digest)) => assert_eq!(digest, blobs[3].sha),
        other => panic!("{other:?}"),
    }
    fx.upload(&[&blobs[3], &blobs[12]]);
    assert_eq!(fx.commit(&all).await.unwrap(), 1);

    // Reading them back, and deleting them, takes several at a time too.
    fx.mem.most_at_once();
    let started = std::time::Instant::now();
    fx.caps.verify_latest(fx.thread).await.unwrap();
    println!("20 blobs read back in {:?}", started.elapsed());
    assert_eq!(fx.mem.most_at_once(), 4);
    let started = std::time::Instant::now();
    fx.caps.delete_all(fx.thread).await.unwrap();
    println!("21 objects deleted in {:?}", started.elapsed());
    assert_eq!(fx.mem.most_at_once(), 8);
}

#[tokio::test]
async fn no_storage_call_runs_inside_a_database_transaction() {
    let db = need_db!();
    let fx = Arc::new(Fx::new(db, CapsuleLimits::default()).await);
    let (a, b, c) = (blob("a"), blob("b"), blob("c"));

    let f = fx.clone();
    let (a2, b2) = (a.clone(), b.clone());
    holds_no_transaction(&fx, "begin", async move {
        f.caps.begin(f.thread, begin_of(&[&a2, &b2])).await.unwrap();
    })
    .await;
    fx.upload(&[&a, &b]);
    let f = fx.clone();
    let (a2, b2) = (a.clone(), b.clone());
    holds_no_transaction(&fx, "commit", async move {
        f.commit(&[&a2, &b2]).await.unwrap();
    })
    .await;

    // Three more capsules leave `b` unreferenced; a day later it is swept.
    fx.write(0, &[&a, &c]).await.unwrap();
    fx.write(0, &[&a]).await.unwrap();
    fx.backdate(&b, 25).await;
    let f = fx.clone();
    holds_no_transaction(&fx, "the sweep", async move {
        assert_eq!(f.caps.sweep_blobs().await.unwrap(), 1);
    })
    .await;
    assert!(fx.mem.object(&fx.key(&b)).is_none());
}

#[tokio::test]
async fn capsule_calls_act_only_for_the_current_generation_of_a_running_thread() {
    let db = need_db!();
    let fx = Arc::new(Fx::new(db, CapsuleLimits::default()).await);
    let a = blob("a");
    fx.upload(&[&a]);
    let set = |sql: &'static str| {
        let fx = fx.clone();
        async move {
            sqlx::query(sql)
                .bind(fx.thread.thread_id)
                .execute(&fx.db.pool)
                .await
                .unwrap();
        }
    };
    let refused = |e: CapsuleError| assert!(matches!(e, CapsuleError::NotRunning), "{e:?}");

    // A replaced generation.
    set("UPDATE threads SET generation = 1 WHERE id = $1").await;
    refused(fx.caps.begin(fx.thread, begin_of(&[&a])).await.unwrap_err());
    refused(fx.commit(&[&a]).await.unwrap_err());
    set("UPDATE threads SET generation = 0 WHERE id = $1").await;

    // Waking with a restore pending, `warm`, `deleting`: refused.
    for sql in [
        "UPDATE threads SET state = 'waking', restore_n = 1 WHERE id = $1",
        "UPDATE threads SET state = 'warm', restore_n = NULL WHERE id = $1",
        "UPDATE threads SET state = 'deleting' WHERE id = $1",
    ] {
        set(sql).await;
        refused(fx.caps.begin(fx.thread, begin_of(&[&a])).await.unwrap_err());
        refused(fx.commit(&[&a]).await.unwrap_err());
    }
    assert_eq!(fx.capsule_n().await, None);
    assert!(fx.mem.keys().iter().all(|k| !k.contains("/manifests/")));

    // `waking` once restored, `active` and `pausing`: accepted.
    for (sql, n) in [
        ("UPDATE threads SET state = 'waking' WHERE id = $1", 1),
        ("UPDATE threads SET state = 'active' WHERE id = $1", 2),
        ("UPDATE threads SET state = 'pausing' WHERE id = $1", 3),
    ] {
        set(sql).await;
        fx.caps.begin(fx.thread, begin_of(&[&a])).await.unwrap();
        assert_eq!(fx.commit(&[&a]).await.unwrap(), n);
    }

    // A commit still reading storage when the thread starts deleting
    // leaves no manifest behind.
    fx.mem.set_latency(Duration::from_millis(100));
    let committing = {
        let (fx, a) = (fx.clone(), a.clone());
        tokio::spawn(async move { fx.commit(&[&a]).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    set("UPDATE threads SET state = 'deleting' WHERE id = $1").await;
    refused(committing.await.unwrap().unwrap_err());
    fx.mem.set_latency(Duration::ZERO);
    let user = fx.thread.user_id;
    let thread = fx.thread.thread_id;
    assert!(fx.mem.object(&manifest_key(user, thread, 4)).is_none());
}

/// The digests `begin` hands an upload URL for.
async fn asked_for(fx: &Fx, blobs: &[&Blob]) -> Vec<String> {
    let begun = fx.caps.begin(fx.thread, begin_of(blobs)).await.unwrap();
    begun
        .missing
        .iter()
        .map(|m| m.sha256.as_str().to_owned())
        .collect()
}

#[tokio::test]
async fn a_bad_blob_is_forgotten_so_the_next_write_uploads_it_again() {
    let db = need_db!();
    let fx = Fx::new(db, CapsuleLimits::default()).await;
    let (a, d, e) = (blob("a"), blob("d"), blob("e"));

    // Verification finds a blob that reads back wrong: it is deleted and
    // forgotten, and the next begin asks for it.
    fx.write(0, &[&a, &d]).await.unwrap();
    assert!(fx.mem.corrupt(&fx.key(&d)));
    assert!(matches!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Bad { why: "mismatch", .. }
    ));
    assert!(fx.mem.object(&fx.key(&d)).is_none());
    assert_eq!(asked_for(&fx, &[&a, &d]).await, vec![d.sha.clone()]);
    fx.upload(&[&d]);
    assert_eq!(fx.commit(&[&a, &d]).await.unwrap(), 2);
    assert_eq!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Verified { capsule_n: 2 }
    );

    // One that is missing: forgotten too.
    fx.write(0, &[&a, &e]).await.unwrap();
    fx.mem.remove(&fx.key(&e));
    assert!(matches!(
        fx.caps.verify_latest(fx.thread).await.unwrap(),
        VerifyOutcome::Bad { why: "missing", .. }
    ));
    assert_eq!(asked_for(&fx, &[&a, &e]).await, vec![e.sha.clone()]);

    // An upload of the wrong size, not yet committed: the commit refuses
    // it and deletes it, and the next begin asks for it again.
    let f = blob("ffff");
    assert_eq!(asked_for(&fx, &[&a, &f]).await, vec![f.sha.clone()]);
    fx.mem.insert(&fx.key(&f), "ff");
    let e2 = fx.commit(&[&a, &f]).await.unwrap_err();
    assert!(matches!(e2, CapsuleError::ManifestInvalid(_)), "{e2:?}");
    assert!(fx.mem.object(&fx.key(&f)).is_none());
    assert_eq!(asked_for(&fx, &[&a, &f]).await, vec![f.sha.clone()]);

    // A manifest that misstates the size of a committed blob does not
    // cost that blob.
    let mut m = manifest(fx.thread.thread_id, 0, &[&a]);
    m.harness.session.bytes = 9;
    let e3 = fx
        .caps
        .commit(fx.thread, CapsuleCommit { manifest: m })
        .await
        .unwrap_err();
    assert!(matches!(e3, CapsuleError::ManifestInvalid(_)), "{e3:?}");
    assert!(fx.mem.object(&fx.key(&a)).is_some());
}
