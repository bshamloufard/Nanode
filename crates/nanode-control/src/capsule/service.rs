//! The capsule service over Postgres and a bucket.
//!
//! Begin, commit and the sweep record what they do under the thread's
//! capsule lock ([`Store::capsule_tx`]), in short transactions, and make
//! their storage calls outside them: no pooled connection waits on storage.
//! A commit reads storage first and checks under the lock that no sweep
//! step ran meanwhile (`capsule_sweeps`) and that none of its blobs is being
//! deleted. Verify, restore and delete read without the lock: the blobs
//! they touch belong to a retained manifest, which the sweep never takes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};
use nanode_proto::Secret;
use nanode_proto::capsule::{BlobRef, Manifest, OmittedReason};
use nanode_proto::daemon::{BlobSize, CapsuleBegin, CapsuleBeginResult, CapsuleCommit, MissingBlob, Restore};
use sha2::{Digest as _, Sha256};

use super::{
    CapsuleError, CapsuleLimits, CapsuleThread, Capsules, CommitOutcome, RestorePlan, VerifyOutcome,
};
use crate::objects::sigv4::EMPTY_SHA256;
use crate::objects::{
    ObjectError, ObjectInfo, ObjectStore, REQUESTS_AT_ONCE, blob_key, delete_each, delete_prefix,
    manifest_key, thread_prefix,
};
use crate::store::{CapsuleRecord, Store, StoreError};

/// The real [`Capsules`].
pub(super) struct CapsuleService {
    pub(super) store: Store,
    pub(super) objects: Arc<dyn ObjectStore>,
    pub(super) limits: CapsuleLimits,
}

/// Every blob part of a manifest with the size it claims, in manifest order.
fn parts(manifest: &Manifest) -> Vec<(&BlobRef, u64)> {
    let session = manifest.harness.segments();
    let mut parts: Vec<_> = session.map(|segment| (&segment.blob, segment.bytes)).collect();
    for repo in &manifest.repos {
        parts.push((&repo.bundle.blob, repo.bundle.bytes));
        if let Some(untracked) = &repo.untracked {
            parts.push((&untracked.blob, untracked.bytes));
        }
    }
    if let Some(loose) = &manifest.loose_files {
        parts.push((&loose.blob, loose.bytes));
    }
    if let Some(script) = &manifest.env.setup_script {
        parts.push((&script.blob, script.bytes));
    }
    if let Some(notes) = &manifest.notes {
        parts.push((&notes.blob, notes.bytes));
    }
    parts
}

/// The distinct digests of a manifest's blobs, in order.
fn digests(manifest: &Manifest) -> Vec<String> {
    let set: BTreeSet<String> = manifest
        .blob_refs()
        .into_iter()
        .map(|b| b.digest().as_str().to_owned())
        .collect();
    set.into_iter().collect()
}

/// How many times a commit reads storage again because a sweep step ran
/// while it read.
const COMMIT_ROUNDS: u32 = 3;

/// How many blobs a verify reads back at a time. Fewer than
/// [`REQUESTS_AT_ONCE`]: each may be hundreds of megabytes.
const READS_AT_ONCE: usize = 4;

fn missing_thread() -> CapsuleError {
    CapsuleError::ManifestInvalid("not this thread".into())
}

impl CapsuleService {
    /// The manifest of capsule `n`, with its `n` set.
    async fn stored_manifest(&self, thread: CapsuleThread, n: i64) -> Result<Option<Manifest>, CapsuleError> {
        let manifest = self.store.capsule_manifest(thread.thread_id, n).await?;
        Ok(manifest.map(|mut m| {
            m.n = Some(n);
            m
        }))
    }

    /// What storage has of each blob, in the order of `digests`.
    fn heads(
        &self,
        thread: CapsuleThread,
        digests: Vec<String>,
    ) -> impl Stream<Item = Result<Option<ObjectInfo>, ObjectError>> + Unpin {
        let look_up = move |digest: String| async move {
            let key = blob_key(thread.user_id, thread.thread_id, &digest);
            self.objects.head(&key).await
        };
        Box::pin(
            futures_util::stream::iter(digests)
                .map(look_up)
                .buffered(REQUESTS_AT_ONCE),
        )
    }

    /// The size storage reports for each distinct blob of `manifest`, which
    /// the manifest must agree with. Read without the lock.
    async fn stored_sizes(
        &self,
        thread: CapsuleThread,
        manifest: &Manifest,
    ) -> Result<BTreeMap<String, u64>, CapsuleError> {
        let parts = parts(manifest);
        let mut named = BTreeSet::new();
        let distinct = parts
            .iter()
            .map(|(blob, _)| blob.digest().as_str())
            .filter(|digest| named.insert(*digest))
            .map(str::to_owned)
            .collect();
        let mut heads = self.heads(thread, distinct);
        let mut stored: BTreeMap<String, u64> = BTreeMap::new();
        for (blob, claimed) in parts {
            let digest = blob.digest().as_str().to_owned();
            let size = match stored.get(&digest) {
                Some(&size) => size,
                None => {
                    // The answers come in the order the manifest first names
                    // the blobs, so this one is about `digest`.
                    let Some(info) = heads.next().await.transpose()?.flatten() else {
                        // Whatever the records said, the next begin asks for it.
                        let mut tx = self.store.capsule_tx(thread.thread_id).await?;
                        tx.forget_blob(&digest).await?;
                        tx.commit().await?;
                        return Err(CapsuleError::BlobMissing(digest));
                    };
                    if info.bytes > self.limits.blob_max_bytes {
                        self.discard_wrong_upload(thread, &digest, info.bytes).await?;
                        return Err(CapsuleError::BlobTooLarge(digest));
                    }
                    stored.insert(digest.clone(), info.bytes);
                    info.bytes
                }
            };
            if size != claimed {
                self.discard_wrong_upload(thread, &digest, size).await?;
                return Err(CapsuleError::ManifestInvalid(format!(
                    "blob {digest} is {size} bytes in storage, not {claimed}"
                )));
            }
        }
        Ok(stored)
    }

    /// A blob whose object storage reports at `stored` bytes, which the
    /// manifest disputes: when it is a wrong upload (no commit recorded it,
    /// and its size is not the one its upload URL was signed for), delete
    /// it, so the next `capsule.begin` asks for it again. Otherwise the
    /// manifest is what is wrong, and the object stays.
    async fn discard_wrong_upload(
        &self,
        thread: CapsuleThread,
        sha256: &str,
        stored: u64,
    ) -> Result<(), CapsuleError> {
        let mut tx = self.store.capsule_tx(thread.thread_id).await?;
        let wrong = tx.wrong_upload(sha256, stored).await?;
        tx.commit().await?;
        if wrong {
            self.objects
                .delete(&blob_key(thread.user_id, thread.thread_id, sha256))
                .await?;
        }
        Ok(())
    }

    /// Hash one blob as it streams out of storage.
    async fn read_back(&self, key: &str) -> Result<Option<String>, ObjectError> {
        let mut stream = match self.objects.get(key).await {
            Ok(s) => s,
            Err(ObjectError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut hash = Sha256::new();
        while let Some(chunk) = stream.next().await {
            hash.update(chunk?);
        }
        Ok(Some(hex::encode(hash.finalize())))
    }
}

#[async_trait]
impl Capsules for CapsuleService {
    async fn begin(
        &self,
        thread: CapsuleThread,
        request: CapsuleBegin,
    ) -> Result<CapsuleBeginResult, CapsuleError> {
        // Digests are checked when the request is read (`Sha256Hex`).
        if request.blobs.len() > self.limits.begin_max_blobs {
            return Err(CapsuleError::QuotaExceeded);
        }
        let mut sizes: BTreeMap<String, u64> = BTreeMap::new();
        let mut order = Vec::new();
        for blob in &request.blobs {
            let digest = blob.sha256.as_str().to_owned();
            if blob.bytes > self.limits.blob_max_bytes {
                return Err(CapsuleError::BlobTooLarge(digest));
            }
            // One blob may be 0 bytes long: that of no bytes.
            if blob.bytes == 0 && digest != EMPTY_SHA256 {
                return Err(CapsuleError::ManifestInvalid(format!(
                    "blob {digest} is named with 0 bytes"
                )));
            }
            match sizes.get(&digest) {
                Some(&seen) if seen != blob.bytes => {
                    return Err(CapsuleError::ManifestInvalid(format!(
                        "blob {digest} is named with two sizes"
                    )));
                }
                Some(_) => {}
                None => {
                    sizes.insert(digest.clone(), blob.bytes);
                    order.push(blob.sha256.clone());
                }
            }
        }
        let total: u64 = sizes.values().fold(0u64, |a, b| a.saturating_add(*b));
        if total > self.limits.capsule_max_bytes {
            return Err(CapsuleError::QuotaExceeded);
        }

        let names: Vec<String> = sizes.keys().cloned().collect();
        let claims: Vec<(String, u64)> = sizes.iter().map(|(d, b)| (d.clone(), *b)).collect();
        let mut tx = self.store.capsule_tx(thread.thread_id).await?;
        match tx.thread().await? {
            Some(row) if row.user_id == thread.user_id => {
                if !row.takes_capsules_from(thread.generation) {
                    return Err(CapsuleError::NotRunning);
                }
            }
            _ => return Err(missing_thread()),
        }
        let in_flight = tx.note_begin(&claims).await?;
        if in_flight > self.limits.capsule_max_bytes {
            // Dropping the transaction undoes the claims.
            return Err(CapsuleError::QuotaExceeded);
        }
        let held = tx.committed_blobs(&names).await?;
        let deleting = tx.deleting_blobs(&names).await?;
        tx.commit().await?;

        order.retain(|sha| !held.contains(sha.as_str()));
        // One the sweep is deleting is uploaded again whatever storage holds
        // now.
        let asked = order
            .iter()
            .map(|sha| sha.as_str().to_owned())
            .filter(|digest| !deleting.contains(digest.as_str()))
            .collect();
        let mut heads = self.heads(thread, asked);
        let mut missing = Vec::new();
        for sha in order {
            if !deleting.contains(sha.as_str()) && heads.next().await.transpose()?.flatten().is_some() {
                continue;
            }
            let key = blob_key(thread.user_id, thread.thread_id, sha.as_str());
            let put_url =
                self.objects
                    .presign_put(&key, sizes[sha.as_str()], None, self.limits.put_url_ttl)?;
            missing.push(MissingBlob {
                sha256: sha,
                put_url: Secret::new(put_url),
            });
        }
        Ok(CapsuleBeginResult { missing })
    }

    async fn commit(
        &self,
        thread: CapsuleThread,
        request: CapsuleCommit,
    ) -> Result<CommitOutcome, CapsuleError> {
        let manifest = request.manifest;
        if manifest.thread_id != thread.thread_id {
            return Err(CapsuleError::ManifestInvalid(
                "thread_id is not this thread".into(),
            ));
        }
        if !manifest.schema_is_known() {
            return Err(CapsuleError::ManifestInvalid(format!(
                "schema {} is not known",
                manifest.schema
            )));
        }
        if !manifest.schema_agrees() {
            return Err(CapsuleError::ManifestInvalid(format!(
                "schema {} does not go with {} sealed segments",
                manifest.schema,
                manifest.harness.session_sealed.len()
            )));
        }

        // A sweep step between reading storage and taking the lock sends
        // the commit round again; sweeps are hourly, so one more round is
        // all it takes.
        let mut rounds = 0;
        let (n, manifest, recorded) = loop {
            rounds += 1;
            let before = match self.store.capsule_thread(thread.thread_id).await? {
                Some(row) if row.user_id == thread.user_id => {
                    if !row.takes_capsules_from(thread.generation) {
                        return Err(CapsuleError::NotRunning);
                    }
                    row.sweeps
                }
                _ => return Err(missing_thread()),
            };
            let stored = self.stored_sizes(thread, &manifest).await?;
            let total = stored.values().fold(0u64, |a, b| a.saturating_add(*b));
            if total > self.limits.capsule_max_bytes {
                return Err(CapsuleError::QuotaExceeded);
            }

            let mut tx = self.store.capsule_tx(thread.thread_id).await?;
            let row = match tx.thread().await? {
                Some(row) if row.user_id == thread.user_id => row,
                _ => return Err(missing_thread()),
            };
            // A daemon replaced, or a thread paused, archived or being
            // deleted since it asked, records nothing.
            if !row.takes_capsules_from(thread.generation) {
                return Err(CapsuleError::NotRunning);
            }
            if row.sweeps != before {
                drop(tx);
                if rounds < COMMIT_ROUNDS {
                    continue;
                }
                return Err(ObjectError::Transient("blobs are being swept".into()).into());
            }
            let digests: Vec<String> = stored.keys().cloned().collect();
            if let Some(gone) = tx.deleting_blobs(&digests).await?.into_iter().next() {
                return Err(CapsuleError::BlobMissing(gone));
            }
            let n = row.capsule_n.unwrap_or(0) + 1;
            let mut manifest = manifest.clone();
            manifest.n = Some(n);
            manifest.total_bytes = total;
            let recorded = tx
                .record_commit(&CapsuleRecord {
                    n,
                    manifest: manifest.clone(),
                    blobs: stored.into_iter().collect(),
                    keep: self.limits.manifests_kept,
                })
                .await?;
            tx.commit().await?;
            break (n, manifest, recorded);
        };

        // Postgres holds the manifest a restore reads; storage gets a copy
        // under the layout's key. A copy that fails is logged, not fatal:
        // the capsule exists once it is recorded.
        let body =
            serde_json::to_vec(&manifest).map_err(|e| StoreError::Corrupt(format!("manifest: {e}")))?;
        if let Err(e) = self
            .objects
            .put(
                &manifest_key(thread.user_id, thread.thread_id, n),
                Bytes::from(body),
                "application/json",
            )
            .await
        {
            tracing::warn!(thread_id = %thread.thread_id, n, error = %e, "could not store the manifest's copy");
        }
        // Copies no row will name: those of dropped manifests, and this one
        // when a deletion began since the record (it may have listed the
        // thread's objects before the copy landed). Each is noted first, so
        // a delete that fails is retried by the sweep.
        let mut orphans: Vec<String> = recorded
            .dropped
            .iter()
            .map(|old| manifest_key(thread.user_id, thread.thread_id, *old))
            .collect();
        if !matches!(self.store.capsule_thread(thread.thread_id).await?, Some(row) if !row.deleting) {
            orphans.push(manifest_key(thread.user_id, thread.thread_id, n));
        }
        self.delete_orphans(orphans).await?;
        Ok(CommitOutcome {
            capsule_n: n,
            committed: recorded.committed,
        })
    }

    fn sign_uploads(
        &self,
        thread: CapsuleThread,
        blobs: &[BlobSize],
    ) -> Result<Vec<MissingBlob>, CapsuleError> {
        blobs
            .iter()
            .map(|b| {
                let key = blob_key(thread.user_id, thread.thread_id, b.sha256.as_str());
                let put_url = self
                    .objects
                    .presign_put(&key, b.bytes, None, self.limits.put_url_ttl)?;
                Ok(MissingBlob {
                    sha256: b.sha256.clone(),
                    put_url: Secret::new(put_url),
                })
            })
            .collect()
    }

    async fn verify_latest(&self, thread: CapsuleThread) -> Result<VerifyOutcome, CapsuleError> {
        let Some(row) = self.store.capsule_thread(thread.thread_id).await? else {
            return Err(missing_thread());
        };
        let Some(n) = row.capsule_n else {
            return Ok(VerifyOutcome::NoCapsule);
        };
        // A thread that names a capsule whose record is gone must not read as
        // one with nothing to lose.
        let manifest = self.stored_manifest(thread, n).await?.ok_or_else(|| {
            StoreError::Corrupt(format!(
                "thread {} names capsule {n}, which is not stored",
                thread.thread_id
            ))
        })?;
        let digests = digests(&manifest);
        let unverified = self.store.unverified_blobs(thread.thread_id, &digests).await?;
        let reads: Vec<_> = digests
            .into_iter()
            .filter(|digest| unverified.contains(digest))
            .map(|sha256| async move {
                let key = blob_key(thread.user_id, thread.thread_id, &sha256);
                (self.read_back(&key).await, key, sha256)
            })
            .collect();
        let mut reads = futures_util::stream::iter(reads).buffered(READS_AT_ONCE);
        while let Some((found, key, sha256)) = reads.next().await {
            let why = match found? {
                None => "missing",
                Some(actual) if actual != sha256 => "mismatch",
                Some(_) => {
                    self.store.mark_blob_verified(thread.thread_id, &sha256).await?;
                    continue;
                }
            };
            // A bad object goes, and the records forget the blob, so the
            // next `capsule.begin` (a `repair` write) uploads it again.
            if why == "mismatch" {
                self.objects.delete(&key).await?;
            }
            let mut tx = self.store.capsule_tx(thread.thread_id).await?;
            tx.forget_blob(&sha256).await?;
            tx.commit().await?;
            return Ok(VerifyOutcome::Bad {
                capsule_n: n,
                sha256,
                why,
            });
        }
        let paths: Vec<String> = manifest
            .omitted
            .iter()
            .filter(|o| o.reason == OmittedReason::NotCaptured)
            .map(|o| o.path.clone())
            .collect();
        if !paths.is_empty() {
            return Ok(VerifyOutcome::Incomplete { capsule_n: n, paths });
        }
        Ok(VerifyOutcome::Verified { capsule_n: n })
    }

    async fn restore_plan(&self, thread: CapsuleThread, n: Option<i64>) -> Result<RestorePlan, CapsuleError> {
        let n = match n {
            Some(n) => n,
            None => {
                let row = self.store.capsule_thread(thread.thread_id).await?;
                match row {
                    Some(row) if row.user_id == thread.user_id => {
                        row.capsule_n.ok_or(CapsuleError::NoCapsule)?
                    }
                    _ => return Err(CapsuleError::NoCapsule),
                }
            }
        };
        let manifest = self
            .stored_manifest(thread, n)
            .await?
            .ok_or(CapsuleError::NoCapsule)?;
        let mut blobs = BTreeMap::new();
        for blob in manifest.blob_refs() {
            if blobs.contains_key(blob) {
                continue;
            }
            let key = blob_key(thread.user_id, thread.thread_id, blob.digest().as_str());
            let url = self.objects.presign_get(&key, self.limits.get_url_ttl, None)?;
            blobs.insert(blob.clone(), Secret::new(url));
        }
        let fallback_n = self.store.capsule_before(thread.thread_id, n).await?;
        Ok(RestorePlan {
            restore: Restore { manifest, blobs },
            fallback_n,
        })
    }

    async fn sweep_blobs(&self) -> Result<u64, CapsuleError> {
        // Objects whose delete failed before.
        let orphans = self.store.orphans(ORPHANS_PER_SWEEP).await?;
        if let Err(e) = self.delete_noted(orphans).await {
            tracing::warn!(error = %e, "sweep: forgetting deleted objects failed");
        }
        let ttl = self.limits.unreferenced_blob_ttl;
        let threads = self.store.threads_with_old_blobs(ttl).await?;
        let mut deleted = 0u64;
        for (thread_id, user_id) in threads {
            let swept: Result<u64, CapsuleError> = async {
                // Mark under the lock (a commit since may have taken some
                // back, and a commit from now on refuses a marked one),
                // delete outside it, then drop the rows.
                let mut tx = self.store.capsule_tx(thread_id).await?;
                let old = tx.mark_old_blobs(ttl).await?;
                tx.commit().await?;
                let keys: Vec<String> = old.iter().map(|d| blob_key(user_id, thread_id, d)).collect();
                let deleted = delete_each(self.objects.as_ref(), &keys).await;
                let mut gone = Vec::new();
                for (sha256, deleted) in old.into_iter().zip(deleted) {
                    match deleted {
                        Ok(()) => gone.push(sha256),
                        Err(e) => {
                            tracing::warn!(%thread_id, %sha256, error = %e, "could not delete an unreferenced blob");
                        }
                    }
                }
                let mut tx = self.store.capsule_tx(thread_id).await?;
                let n = tx.delete_blob_rows(&gone).await?;
                tx.commit().await?;
                Ok(n)
            }
            .await;
            match swept {
                Ok(n) => deleted += n,
                Err(e) => tracing::warn!(%thread_id, error = %e, "blob sweep of a thread failed"),
            }
        }
        Ok(deleted)
    }

    async fn delete_all(&self, thread: CapsuleThread) -> Result<(), CapsuleError> {
        let prefix = thread_prefix(thread.user_id, thread.thread_id);
        let left = delete_prefix(self.objects.as_ref(), &prefix).await?;
        if left > 0 {
            return Err(
                ObjectError::Other(format!("{left} objects remain under the thread's prefix")).into(),
            );
        }
        // The storage meter's last row for the thread. A failure loses only
        // the span since its previous row, so it does not hold up the
        // deletion.
        if let Err(e) = self.store.storage_cleared(thread.thread_id).await {
            tracing::warn!(thread_id = %thread.thread_id, error = %e, "storage meter: recording the deletion failed");
        }
        Ok(())
    }
}

/// How many noted orphans one sweep tries to delete.
const ORPHANS_PER_SWEEP: i64 = 1000;

impl CapsuleService {
    /// Note `keys` as orphans, then delete them (data-model.md,
    /// `capsule_orphans`). A failed delete stays noted for the sweep.
    async fn delete_orphans(&self, keys: Vec<String>) -> Result<(), CapsuleError> {
        if keys.is_empty() {
            return Ok(());
        }
        self.store.note_orphans(&keys).await?;
        self.delete_noted(keys).await
    }

    /// Delete noted orphans; forget those that are gone.
    async fn delete_noted(&self, keys: Vec<String>) -> Result<(), CapsuleError> {
        let deleted = delete_each(self.objects.as_ref(), &keys).await;
        let mut gone = Vec::new();
        for (key, deleted) in keys.into_iter().zip(deleted) {
            match deleted {
                Ok(()) => gone.push(key),
                Err(e) => {
                    tracing::warn!(%key, error = %e, "could not delete an object no row names; the sweep tries again")
                }
            }
        }
        if !gone.is_empty() {
            self.store.forget_orphans(&gone).await?;
        }
        Ok(())
    }
}
