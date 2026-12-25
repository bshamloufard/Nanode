//! A scripted capsule service over the `capsules` table, with no storage.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nanode_control::capsule::{
    CapsuleError, CapsuleThread, Capsules, CommitOutcome, RestorePlan, VerifyOutcome,
};
use nanode_control::store::{Committed, StoreError};
use nanode_proto::capsule::Manifest;
use nanode_proto::daemon::{CapsuleBegin, CapsuleBeginResult, CapsuleCommit, Restore};
use sqlx::PgPool;
use uuid::Uuid;

/// The fixture manifest for `thread`, as a daemon would commit it (`n`
/// absent) or as stored (`n` given).
pub fn manifest(thread: Uuid, n: Option<i64>, last_input_seq: i64) -> Manifest {
    let mut m: Manifest = serde_json::from_str(include_str!(
        "../../../nanode-proto/fixtures/capsule/manifest.json"
    ))
    .expect("fixture manifest");
    m.thread_id = thread;
    m.n = n;
    m.last_input_seq = last_input_seq;
    m.consumed_input_seqs = Vec::new();
    m
}

/// What the scripted capsule service will do, and what it was asked.
#[derive(Default)]
pub struct CapsuleScript {
    /// `verify_latest` answers this instead of what the rows say.
    pub verify: Option<VerifyOutcome>,
    /// `verify_latest` fails as storage would.
    pub verify_fails: bool,
    /// `delete_all` fails as storage would.
    pub delete_all_fails: bool,
    /// `restore_plan` fails as storage would.
    pub plan_fails: bool,
    /// `begin` answers that storage lacks every blob named.
    pub begin_missing: bool,
    /// Upload URLs signed so far.
    pub signed: u32,
    /// Calls per method.
    pub calls: BTreeMap<&'static str, u32>,
    /// Threads `delete_all` succeeded for.
    pub deleted: Vec<Uuid>,
    /// The `n` of each restore plan handed out.
    pub plans: Vec<i64>,
}

/// A capsule service over the `capsules` table and no storage: a commit
/// stores the manifest and moves the thread's `capsule_n`; every blob is
/// there and matches unless the script says otherwise.
pub struct ScriptedCapsules {
    pool: PgPool,
    pub script: Mutex<CapsuleScript>,
    /// `verify_latest` waits for this after counting the call: a test holds
    /// it to keep a verification in flight.
    pub verify_gate: tokio::sync::Mutex<()>,
    /// `begin` waits for this after counting the call.
    pub begin_gate: tokio::sync::Mutex<()>,
}

fn db_err(e: sqlx::Error) -> CapsuleError {
    CapsuleError::Store(StoreError::from(e))
}

impl ScriptedCapsules {
    pub fn new(pool: PgPool) -> Arc<Self> {
        Arc::new(Self {
            pool,
            script: Mutex::new(CapsuleScript::default()),
            verify_gate: tokio::sync::Mutex::new(()),
            begin_gate: tokio::sync::Mutex::new(()),
        })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut CapsuleScript) -> T) -> T {
        f(&mut self.script.lock().unwrap())
    }

    fn count(&self, method: &'static str) {
        self.with(|s| *s.calls.entry(method).or_default() += 1);
    }

    pub fn calls(&self, method: &str) -> u32 {
        self.with(|s| s.calls.get(method).copied().unwrap_or(0))
    }

    async fn latest(&self, thread: Uuid, at_or_below: Option<i64>) -> Result<Option<i64>, CapsuleError> {
        sqlx::query_scalar(
            "SELECT max(n) FROM capsules WHERE thread_id = $1 AND ($2::bigint IS NULL OR n <= $2)",
        )
        .bind(thread)
        .bind(at_or_below)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }
}

#[async_trait]
impl Capsules for ScriptedCapsules {
    async fn begin(
        &self,
        _thread: CapsuleThread,
        _request: CapsuleBegin,
    ) -> Result<CapsuleBeginResult, CapsuleError> {
        self.count("begin");
        drop(self.begin_gate.lock().await);
        if self.with(|s| s.begin_missing) {
            return Ok(CapsuleBeginResult {
                missing: self.sign_uploads(_thread, &_request.blobs)?,
            });
        }
        Ok(CapsuleBeginResult { missing: Vec::new() })
    }

    async fn commit(
        &self,
        thread: CapsuleThread,
        request: CapsuleCommit,
    ) -> Result<CommitOutcome, CapsuleError> {
        self.count("commit");
        let m = request.manifest;
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        sqlx::query("SELECT 1 FROM threads WHERE id = $1 FOR UPDATE")
            .bind(thread.thread_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        let n: i64 = sqlx::query_scalar("SELECT COALESCE(max(n), 0) + 1 FROM capsules WHERE thread_id = $1")
            .bind(thread.thread_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
        let mut stored = m.clone();
        stored.n = Some(n);
        sqlx::query(
            "INSERT INTO capsules (thread_id, n, manifest, at_seq, bytes) VALUES ($1, $2, $3, $4, 0)",
        )
        .bind(thread.thread_id)
        .bind(n)
        .bind(sqlx::types::Json(&stored))
        .bind(m.at_seq)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "UPDATE threads SET capsule_n = $2, capsule_stale = false, capsule_failures = 0,
               capsule_retry_at = NULL WHERE id = $1",
        )
        .bind(thread.thread_id)
        .bind(n)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(CommitOutcome {
            capsule_n: n,
            committed: Committed::none(),
        })
    }

    async fn verify_latest(&self, thread: CapsuleThread) -> Result<VerifyOutcome, CapsuleError> {
        self.count("verify_latest");
        drop(self.verify_gate.lock().await);
        let (fails, scripted) = self.with(|s| (s.verify_fails, s.verify.clone()));
        if fails {
            return Err(CapsuleError::Storage(
                nanode_control::objects::ObjectError::NotConfigured,
            ));
        }
        if let Some(v) = scripted {
            return Ok(v);
        }
        Ok(match self.latest(thread.thread_id, None).await? {
            Some(capsule_n) => VerifyOutcome::Verified { capsule_n },
            None => VerifyOutcome::NoCapsule,
        })
    }

    async fn restore_plan(&self, thread: CapsuleThread, n: Option<i64>) -> Result<RestorePlan, CapsuleError> {
        self.count("restore_plan");
        if self.with(|s| s.plan_fails) {
            return Err(CapsuleError::Storage(
                nanode_control::objects::ObjectError::NotConfigured,
            ));
        }
        let Some(found) = self.latest(thread.thread_id, n).await? else {
            return Err(CapsuleError::NoCapsule);
        };
        if n.is_some_and(|n| n != found) {
            return Err(CapsuleError::NoCapsule);
        }
        let fallback_n = self.latest(thread.thread_id, Some(found - 1)).await?;
        let stored: sqlx::types::Json<Manifest> =
            sqlx::query_scalar("SELECT manifest FROM capsules WHERE thread_id = $1 AND n = $2")
                .bind(thread.thread_id)
                .bind(found)
                .fetch_one(&self.pool)
                .await
                .map_err(db_err)?;
        self.with(|s| s.plans.push(found));
        Ok(RestorePlan {
            restore: Restore {
                manifest: stored.0,
                blobs: BTreeMap::new(),
            },
            fallback_n,
        })
    }

    fn sign_uploads(
        &self,
        _thread: CapsuleThread,
        blobs: &[nanode_proto::daemon::BlobSize],
    ) -> Result<Vec<nanode_proto::daemon::MissingBlob>, CapsuleError> {
        Ok(blobs
            .iter()
            .map(|b| {
                let n = self.with(|s| {
                    s.signed += 1;
                    s.signed
                });
                nanode_proto::daemon::MissingBlob {
                    sha256: b.sha256.clone(),
                    put_url: nanode_proto::Secret::new(format!(
                        "scripted://PUT/{}?bytes={}&n={n}",
                        b.sha256.as_str(),
                        b.bytes
                    )),
                }
            })
            .collect())
    }

    async fn sweep_blobs(&self) -> Result<u64, CapsuleError> {
        self.count("sweep_blobs");
        Ok(0)
    }

    async fn delete_all(&self, thread: CapsuleThread) -> Result<(), CapsuleError> {
        self.count("delete_all");
        if self.with(|s| s.delete_all_fails) {
            return Err(CapsuleError::Storage(
                nanode_control::objects::ObjectError::NotConfigured,
            ));
        }
        self.with(|s| s.deleted.push(thread.thread_id));
        Ok(())
    }
}
