//! The `capsules` and `capsule_blobs` tables (data-model.md) and the
//! thread's capsule lock.
//!
//! Begin, commit and the sweep each record what they do in a [`CapsuleTx`]:
//! a short transaction holding the thread's transaction-scoped advisory
//! lock, so their records never interleave for one thread (capsule.md,
//! Storage layout). The capsule service makes no storage call while it
//! holds one: it reads storage first and checks again under the lock. The
//! sweep marks the rows it is about to delete (`deleting_since`), deletes
//! the objects, then the rows; each of those steps bumps the thread's
//! `capsule_sweeps`, which a commit compares to what it read before its
//! storage calls.
//!
//! The rule kept here: a blob row's `unreferenced_since` is null exactly
//! when a retained manifest refers to the blob. Begin stamps the rows it
//! creates, which gives a write in progress a day to commit them; it never
//! moves the stamp of a row that exists, so naming a blob again does not
//! keep it from the sweep.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use nanode_proto::EventData;
use nanode_proto::capsule::Manifest;
use nanode_proto::events::CapsuleWritten;
use sqlx::{Postgres, Row as _, Transaction};
use uuid::Uuid;

use super::events::{NewEvent, append_into};
use super::usage::{held_bytes, lock_thread_owner, record_storage};
use super::{Committed, Store, StoreError, StoreResult};

/// The two keys of a thread's capsule lock. The two-key form of
/// `pg_advisory_xact_lock` is a key space apart from the one-key form the
/// per-user lock uses, so the two never collide. Sixty-four bits of the id
/// (both halves folded together) make a collision between threads
/// unlikely; one would only make two threads wait for each other.
pub(crate) fn capsule_lock_keys(thread_id: Uuid) -> (i32, i32) {
    let folded = thread_id.as_u128() as u64 ^ (thread_id.as_u128() >> 64) as u64;
    ((folded >> 32) as u32 as i32, folded as u32 as i32)
}

/// A thread as the capsule service needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapsuleThreadRow {
    /// The owner.
    pub user_id: Uuid,
    /// The latest committed capsule.
    pub capsule_n: Option<i64>,
    /// Bumped by every sweep step that marks or removes blob rows.
    pub sweeps: i64,
    /// The thread's generation.
    pub generation: i64,
    /// `active`, `pausing` or `waking` with no restore pending: a daemon
    /// may write a capsule.
    pub running: bool,
    /// `deleting`.
    pub deleting: bool,
}

impl CapsuleThreadRow {
    /// Whether a daemon of `generation` may write a capsule now.
    pub fn takes_capsules_from(&self, generation: i64) -> bool {
        self.running && self.generation == generation
    }
}

const THREAD_SQL: &str = "SELECT user_id, capsule_n, capsule_sweeps, generation,
       (state IN ('active', 'pausing') OR (state = 'waking' AND restore_n IS NULL)) AS running,
       state = 'deleting' AS deleting
     FROM threads WHERE id = $1";

fn thread_row(r: &sqlx::postgres::PgRow) -> StoreResult<CapsuleThreadRow> {
    Ok(CapsuleThreadRow {
        user_id: r.try_get("user_id")?,
        capsule_n: r.try_get("capsule_n")?,
        sweeps: r.try_get("capsule_sweeps")?,
        generation: r.try_get("generation")?,
        running: r.try_get("running")?,
        deleting: r.try_get("deleting")?,
    })
}

/// What a commit writes, after the service has checked it against storage.
#[derive(Debug, Clone)]
pub struct CapsuleRecord {
    /// The `n` assigned.
    pub n: i64,
    /// The manifest as stored, with `n` and storage's sizes.
    pub manifest: Manifest,
    /// Every distinct blob it refers to, with its size in storage.
    pub blobs: Vec<(String, u64)>,
    /// Manifests kept per thread.
    pub keep: u32,
}

/// What a commit did.
#[derive(Debug, Clone)]
pub struct CapsuleRecorded {
    /// `capsule.written` and the thread after it.
    pub committed: Committed,
    /// The `n` of manifests no longer retained; their objects can go.
    pub dropped: Vec<i64>,
}

/// A transaction holding a thread's capsule lock.
pub struct CapsuleTx {
    tx: Transaction<'static, Postgres>,
    thread_id: Uuid,
}

impl std::fmt::Debug for CapsuleTx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapsuleTx")
            .field("thread_id", &self.thread_id)
            .finish_non_exhaustive()
    }
}

pub(super) fn to_i64(n: u64) -> StoreResult<i64> {
    i64::try_from(n).map_err(|_| StoreError::Corrupt(format!("size {n} does not fit a bigint")))
}

impl Store {
    /// Begin a transaction and take the thread's capsule lock in it.
    pub async fn capsule_tx(&self, thread_id: Uuid) -> StoreResult<CapsuleTx> {
        let mut tx = self.pool.begin().await?;
        let (k1, k2) = capsule_lock_keys(thread_id);
        sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
            .bind(k1)
            .bind(k2)
            .execute(&mut *tx)
            .await?;
        Ok(CapsuleTx { tx, thread_id })
    }

    /// Record storage keys to delete, so that a delete that fails is
    /// retried by the sweep.
    pub async fn note_orphans(&self, keys: &[String]) -> StoreResult<()> {
        sqlx::query("INSERT INTO capsule_orphans (key) SELECT unnest($1::text[]) ON CONFLICT DO NOTHING")
            .bind(keys)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Forget storage keys whose objects were deleted.
    pub async fn forget_orphans(&self, keys: &[String]) -> StoreResult<()> {
        sqlx::query("DELETE FROM capsule_orphans WHERE key = ANY($1)")
            .bind(keys)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Storage keys whose delete has not succeeded yet, oldest first.
    pub async fn orphans(&self, limit: i64) -> StoreResult<Vec<String>> {
        Ok(
            sqlx::query_scalar("SELECT key FROM capsule_orphans ORDER BY since LIMIT $1")
                .bind(limit)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// The thread's owner and latest capsule, when the thread exists.
    pub async fn capsule_thread(&self, thread_id: Uuid) -> StoreResult<Option<CapsuleThreadRow>> {
        let row = sqlx::query(THREAD_SQL)
            .bind(thread_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(thread_row).transpose()
    }

    /// Stored manifest `n` of the thread.
    pub async fn capsule_manifest(&self, thread_id: Uuid, n: i64) -> StoreResult<Option<Manifest>> {
        let value: Option<serde_json::Value> =
            sqlx::query_scalar("SELECT manifest FROM capsules WHERE thread_id = $1 AND n = $2")
                .bind(thread_id)
                .bind(n)
                .fetch_optional(&self.pool)
                .await?;
        value.map(parse_manifest).transpose()
    }

    /// The newest retained capsule older than `n`.
    pub async fn capsule_before(&self, thread_id: Uuid, n: i64) -> StoreResult<Option<i64>> {
        Ok(
            sqlx::query_scalar("SELECT max(n) FROM capsules WHERE thread_id = $1 AND n < $2")
                .bind(thread_id)
                .bind(n)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Of `digests`, those whose checksum has not been verified.
    pub async fn unverified_blobs(
        &self,
        thread_id: Uuid,
        digests: &[String],
    ) -> StoreResult<BTreeSet<String>> {
        let verified: Vec<String> = sqlx::query_scalar(
            "SELECT sha256 FROM capsule_blobs
             WHERE thread_id = $1 AND sha256 = ANY($2) AND verified_at IS NOT NULL",
        )
        .bind(thread_id)
        .bind(digests)
        .fetch_all(&self.pool)
        .await?;
        Ok(digests
            .iter()
            .filter(|d| !verified.contains(d))
            .cloned()
            .collect())
    }

    /// Record that a blob read back with its name's checksum.
    pub async fn mark_blob_verified(&self, thread_id: Uuid, sha256: &str) -> StoreResult<()> {
        sqlx::query("UPDATE capsule_blobs SET verified_at = now() WHERE thread_id = $1 AND sha256 = $2")
            .bind(thread_id)
            .bind(sha256)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Threads (with their owners) holding a blob unreferenced for longer
    /// than `ttl`, or one an earlier sweep failed to delete.
    pub async fn threads_with_old_blobs(&self, ttl: Duration) -> StoreResult<Vec<(Uuid, Uuid)>> {
        let rows = sqlx::query(
            "SELECT DISTINCT b.thread_id, t.user_id
             FROM capsule_blobs b JOIN threads t ON t.id = b.thread_id
             WHERE b.unreferenced_since < now() - make_interval(secs => $1)
                OR b.deleting_since IS NOT NULL",
        )
        .bind(ttl.as_secs_f64())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| Ok((r.try_get("thread_id")?, r.try_get("user_id")?)))
            .collect()
    }
}

fn parse_manifest(value: serde_json::Value) -> StoreResult<Manifest> {
    serde_json::from_value(value).map_err(|e| StoreError::Corrupt(format!("stored manifest: {e}")))
}

impl CapsuleTx {
    /// The thread, read under the lock.
    pub async fn thread(&mut self) -> StoreResult<Option<CapsuleThreadRow>> {
        let row = sqlx::query(THREAD_SQL)
            .bind(self.thread_id)
            .fetch_optional(&mut *self.tx)
            .await?;
        row.as_ref().map(thread_row).transpose()
    }

    /// Of `digests`, the ones a commit has recorded a stored size for
    /// (storage held them then) and the sweep is not deleting.
    pub async fn committed_blobs(&mut self, digests: &[String]) -> StoreResult<BTreeSet<String>> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT sha256 FROM capsule_blobs
             WHERE thread_id = $1 AND sha256 = ANY($2) AND bytes IS NOT NULL
               AND deleting_since IS NULL",
        )
        .bind(self.thread_id)
        .bind(digests)
        .fetch_all(&mut *self.tx)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// Of `digests`, the ones the sweep has marked for deletion.
    pub async fn deleting_blobs(&mut self, digests: &[String]) -> StoreResult<BTreeSet<String>> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT sha256 FROM capsule_blobs
             WHERE thread_id = $1 AND sha256 = ANY($2) AND deleting_since IS NOT NULL",
        )
        .bind(self.thread_id)
        .bind(digests)
        .fetch_all(&mut *self.tx)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// `capsule.begin`: a row, stamped now, for every named blob that has
    /// none, and the claimed size on every row no commit has recorded a
    /// size for. Returns the bytes claimed and not yet committed across the
    /// thread, which the caller holds to the capsule cap. An existing row's
    /// stamp is left alone.
    pub async fn note_begin(&mut self, claims: &[(String, u64)]) -> StoreResult<u64> {
        let digests: Vec<&str> = claims.iter().map(|(d, _)| d.as_str()).collect();
        let sizes: Vec<i64> = claims
            .iter()
            .map(|(_, n)| to_i64(*n))
            .collect::<StoreResult<_>>()?;
        sqlx::query(
            "INSERT INTO capsule_blobs (thread_id, sha256, claimed_bytes, unreferenced_since)
             SELECT $1, d, b, now() FROM unnest($2::text[], $3::bigint[]) AS t(d, b)
             ON CONFLICT (thread_id, sha256) DO UPDATE
               SET claimed_bytes = GREATEST(COALESCE(capsule_blobs.claimed_bytes, 0), EXCLUDED.claimed_bytes)
             WHERE capsule_blobs.bytes IS NULL",
        )
        .bind(self.thread_id)
        .bind(&digests)
        .bind(&sizes)
        .execute(&mut *self.tx)
        .await?;
        let in_flight: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(claimed_bytes), 0)::bigint FROM capsule_blobs
             WHERE thread_id = $1 AND bytes IS NULL",
        )
        .bind(self.thread_id)
        .fetch_one(&mut *self.tx)
        .await?;
        Ok(u64::try_from(in_flight).unwrap_or(0))
    }

    /// A blob the records said was stored is not: forget its size so the
    /// next `capsule.begin` asks for it again.
    pub async fn forget_blob(&mut self, sha256: &str) -> StoreResult<()> {
        sqlx::query(
            "UPDATE capsule_blobs SET bytes = NULL, verified_at = NULL
             WHERE thread_id = $1 AND sha256 = $2",
        )
        .bind(self.thread_id)
        .bind(sha256)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    /// Whether the object under the blob's key is a wrong upload: no
    /// commit has recorded the blob (no retained capsule needs it), and
    /// storage's size `stored` is not the size `capsule.begin` was told,
    /// which the upload URL was signed for.
    pub async fn wrong_upload(&mut self, sha256: &str, stored: u64) -> StoreResult<bool> {
        let row: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT bytes, claimed_bytes FROM capsule_blobs WHERE thread_id = $1 AND sha256 = $2",
        )
        .bind(self.thread_id)
        .bind(sha256)
        .fetch_optional(&mut *self.tx)
        .await?;
        Ok(matches!(row, Some((None, Some(claimed))) if u64::try_from(claimed).ok() != Some(stored)))
    }

    /// `capsule.commit`, once checked: the `capsules` row, the blob rows,
    /// the thread (`capsule_n`, `capsule_stale`, the input mark),
    /// `capsule.written`, and retention.
    pub async fn record_commit(&mut self, record: &CapsuleRecord) -> StoreResult<CapsuleRecorded> {
        let thread_id = self.thread_id;
        let digests: Vec<String> = record.blobs.iter().map(|(d, _)| d.clone()).collect();
        let sizes: Vec<i64> = record
            .blobs
            .iter()
            .map(|(_, n)| to_i64(*n))
            .collect::<StoreResult<_>>()?;
        // The storage meter writes a ledger row below: the user's row is
        // taken before any of the thread's.
        let metered = lock_thread_owner(&mut self.tx, thread_id).await?;

        // Bytes uploaded for this capsule: blobs no earlier commit recorded.
        let known: HashMap<String, Option<i64>> =
            sqlx::query("SELECT sha256, bytes FROM capsule_blobs WHERE thread_id = $1 AND sha256 = ANY($2)")
                .bind(thread_id)
                .bind(&digests)
                .fetch_all(&mut *self.tx)
                .await?
                .iter()
                .map(|r| Ok((r.try_get("sha256")?, r.try_get("bytes")?)))
                .collect::<StoreResult<_>>()?;
        let new_bytes: u64 = record
            .blobs
            .iter()
            .filter(|(d, _)| known.get(d).copied().flatten().is_none())
            .map(|(_, n)| *n)
            .sum();

        let manifest = serde_json::to_value(&record.manifest)
            .map_err(|e| StoreError::Corrupt(format!("manifest: {e}")))?;
        sqlx::query(
            "INSERT INTO capsules (thread_id, n, manifest, at_seq, bytes) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(thread_id)
        .bind(record.n)
        .bind(&manifest)
        .bind(record.manifest.at_seq)
        .bind(to_i64(record.manifest.total_bytes)?)
        .execute(&mut *self.tx)
        .await?;
        sqlx::query(
            "INSERT INTO capsule_blobs (thread_id, sha256, bytes, unreferenced_since)
             SELECT $1, d, b, NULL FROM unnest($2::text[], $3::bigint[]) AS t(d, b)
             ON CONFLICT (thread_id, sha256)
             DO UPDATE SET bytes = EXCLUDED.bytes, unreferenced_since = NULL",
        )
        .bind(thread_id)
        .bind(&digests)
        .bind(&sizes)
        .execute(&mut *self.tx)
        .await?;
        // The input mark only moves forward here: a status sent after the
        // capture may already have moved it further.
        sqlx::query(
            "UPDATE threads SET capsule_n = $2, capsule_stale = false,
               capsule_failures = 0, capsule_retry_at = NULL,
               delivered_input_seq = GREATEST(delivered_input_seq, $3)
             WHERE id = $1",
        )
        .bind(thread_id)
        .bind(record.n)
        .bind(record.manifest.last_input_seq)
        .execute(&mut *self.tx)
        .await?;
        let event = NewEvent::control(
            None,
            &EventData::CapsuleWritten(CapsuleWritten {
                capsule_n: record.n,
                at_seq: record.manifest.at_seq,
                bytes: record.manifest.total_bytes,
                new_bytes,
            }),
        )?;
        let mut committed = Committed::none();
        append_into(&mut self.tx, thread_id, &event, &mut committed).await?;
        if metered {
            let bytes = held_bytes(&mut self.tx, thread_id).await?;
            if let Some(thread) = record_storage(&mut self.tx, thread_id, bytes, None).await? {
                committed.thread = Some(thread);
            }
        }

        let dropped = self.retain(record.keep).await?;
        Ok(CapsuleRecorded { committed, dropped })
    }

    /// Keep the newest `keep` manifests; stamp blobs no retained manifest
    /// refers to and clear the stamp on blobs one does.
    async fn retain(&mut self, keep: u32) -> StoreResult<Vec<i64>> {
        let thread_id = self.thread_id;
        let dropped: Vec<i64> = sqlx::query_scalar(
            "DELETE FROM capsules WHERE thread_id = $1 AND n NOT IN (
               SELECT n FROM capsules WHERE thread_id = $1 ORDER BY n DESC LIMIT $2)
             RETURNING n",
        )
        .bind(thread_id)
        .bind(i64::from(keep.max(1)))
        .fetch_all(&mut *self.tx)
        .await?;
        let retained: Vec<serde_json::Value> =
            sqlx::query_scalar("SELECT manifest FROM capsules WHERE thread_id = $1")
                .bind(thread_id)
                .fetch_all(&mut *self.tx)
                .await?;
        let mut referenced = BTreeSet::new();
        for value in retained {
            let manifest = parse_manifest(value)?;
            for blob in manifest.blob_refs() {
                referenced.insert(blob.digest().as_str().to_owned());
            }
        }
        let referenced: Vec<String> = referenced.into_iter().collect();
        sqlx::query(
            "UPDATE capsule_blobs SET unreferenced_since = now()
             WHERE thread_id = $1 AND unreferenced_since IS NULL AND NOT (sha256 = ANY($2))",
        )
        .bind(thread_id)
        .bind(&referenced)
        .execute(&mut *self.tx)
        .await?;
        sqlx::query(
            "UPDATE capsule_blobs SET unreferenced_since = NULL
             WHERE thread_id = $1 AND unreferenced_since IS NOT NULL AND sha256 = ANY($2)",
        )
        .bind(thread_id)
        .bind(&referenced)
        .execute(&mut *self.tx)
        .await?;
        Ok(dropped)
    }

    /// Mark for deletion the blobs unreferenced for longer than `ttl`,
    /// read under the lock, and return them with those an earlier sweep
    /// marked and could not delete.
    pub async fn mark_old_blobs(&mut self, ttl: Duration) -> StoreResult<Vec<String>> {
        let mut marked: Vec<String> = sqlx::query_scalar(
            "UPDATE capsule_blobs SET deleting_since = COALESCE(deleting_since, now())
             WHERE thread_id = $1
               AND (unreferenced_since < now() - make_interval(secs => $2)
                    OR deleting_since IS NOT NULL)
             RETURNING sha256",
        )
        .bind(self.thread_id)
        .bind(ttl.as_secs_f64())
        .fetch_all(&mut *self.tx)
        .await?;
        marked.sort();
        if !marked.is_empty() {
            self.bump_sweeps().await?;
        }
        Ok(marked)
    }

    /// Delete the rows of marked blobs whose objects are gone, and write the
    /// storage meter's row for what the thread holds now.
    pub async fn delete_blob_rows(&mut self, digests: &[String]) -> StoreResult<u64> {
        let metered = lock_thread_owner(&mut self.tx, self.thread_id).await?;
        let n = sqlx::query(
            "DELETE FROM capsule_blobs
             WHERE thread_id = $1 AND sha256 = ANY($2) AND deleting_since IS NOT NULL",
        )
        .bind(self.thread_id)
        .bind(digests)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        if n > 0 {
            self.bump_sweeps().await?;
            if metered {
                let bytes = held_bytes(&mut self.tx, self.thread_id).await?;
                record_storage(&mut self.tx, self.thread_id, bytes, None).await?;
            }
        }
        Ok(n)
    }

    async fn bump_sweeps(&mut self) -> StoreResult<()> {
        sqlx::query("UPDATE threads SET capsule_sweeps = capsule_sweeps + 1 WHERE id = $1")
            .bind(self.thread_id)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    /// Commit, releasing the lock.
    pub async fn commit(self) -> StoreResult<()> {
        self.tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_keys_fold_the_whole_id() {
        let a = Uuid::from_u128(0x0000_0000_0000_0001_0000_0000_0000_0000);
        let b = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_0001);
        assert_eq!(capsule_lock_keys(a), (0, 1));
        assert_eq!(capsule_lock_keys(b), (0, 1));
        let c = Uuid::from_u128(0xffff_ffff_0000_0000_0000_0000_0000_0000);
        assert_eq!(capsule_lock_keys(c), (-1, 0));
    }
}
