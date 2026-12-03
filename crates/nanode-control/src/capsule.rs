//! The capsule service: what the control plane does with a thread's
//! capsules (`docs/contracts/capsule.md`).
//!
//! The daemon gateway and the lifecycle engine reach it only through the
//! [`Capsules`] trait, held in [`crate::Core`]. The lifecycle is tested
//! against a scripted implementation of the trait; the real one is tested
//! against a store in memory.
//!
//! Seat (phase 3, storage implementer): the real service, returned by
//! [`service`].

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nanode_proto::daemon::{CapsuleBegin, CapsuleBeginResult, CapsuleCommit, CapsuleCommitResult, Restore};
use uuid::Uuid;

use crate::core::Core;
use crate::objects::{ObjectError, ObjectStore};
use crate::store::{Committed, Store, StoreError};

/// The thread a capsule call is about. Both ids come from the database row
/// behind the caller's token, never from a daemon's message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapsuleThread {
    /// The thread.
    pub thread_id: Uuid,
    /// Its owner, which is part of every storage key.
    pub user_id: Uuid,
}

/// Limits and lifetimes the contracts fix. Tests shorten them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapsuleLimits {
    /// The largest blob (512 MiB).
    pub blob_max_bytes: u64,
    /// The largest capsule, all blobs together (2 GiB).
    pub capsule_max_bytes: u64,
    /// How long an upload URL from `begin` is good for (15 minutes).
    pub put_url_ttl: Duration,
    /// How long a download URL in a restore plan is good for (30 minutes).
    pub get_url_ttl: Duration,
    /// Manifests kept per thread (2).
    pub manifests_kept: u32,
    /// How long a blob no retained manifest refers to is kept (24 hours).
    pub unreferenced_blob_ttl: Duration,
}

impl Default for CapsuleLimits {
    fn default() -> Self {
        Self {
            blob_max_bytes: 512 * 1024 * 1024,
            capsule_max_bytes: 2 * 1024 * 1024 * 1024,
            put_url_ttl: Duration::from_secs(15 * 60),
            get_url_ttl: Duration::from_secs(30 * 60),
            manifests_kept: 2,
            unreferenced_blob_ttl: Duration::from_secs(24 * 60 * 60),
        }
    }
}

/// Why a capsule call failed.
#[derive(Debug, thiserror::Error)]
pub enum CapsuleError {
    /// The manifest fails validation. Daemon code `manifest_invalid`.
    #[error("manifest invalid: {0}")]
    ManifestInvalid(String),
    /// A referenced blob is not in storage. Daemon code `blob_missing`.
    #[error("blob {0} is not in storage")]
    BlobMissing(String),
    /// A blob is over the per-blob cap. Daemon code `blob_too_large`.
    #[error("blob {0} is too large")]
    BlobTooLarge(String),
    /// The capsule is over the total cap. Daemon code `quota_exceeded`.
    #[error("capsule is over the size limit")]
    QuotaExceeded,
    /// The thread has no capsule (or not the one asked for).
    #[error("no such capsule")]
    NoCapsule,
    /// Storage failed. Daemon code `unavailable`; retry later.
    #[error(transparent)]
    Storage(#[from] ObjectError),
    /// The database failed. Daemon code `unavailable`; retry later.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl CapsuleError {
    /// The code a daemon is answered with (daemon-protocol.md, Codes).
    pub fn code(&self) -> &'static str {
        use nanode_proto::codes;
        match self {
            Self::ManifestInvalid(_) | Self::NoCapsule => codes::MANIFEST_INVALID,
            Self::BlobMissing(_) => codes::BLOB_MISSING,
            Self::BlobTooLarge(_) => codes::BLOB_TOO_LARGE,
            Self::QuotaExceeded => codes::QUOTA_EXCEEDED,
            Self::Storage(_) | Self::Store(_) => codes::UNAVAILABLE,
        }
    }
}

/// What a commit did, for the caller to publish.
#[derive(Debug, Clone)]
pub struct CommitOutcome {
    /// The `n` assigned.
    pub capsule_n: i64,
    /// The `capsule.written` event and the thread row after it.
    pub committed: Committed,
}

/// What verifying a thread's latest capsule found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    /// Every blob of capsule `capsule_n` has been read back and matches its
    /// name. The sandbox may be destroyed.
    Verified {
        /// The capsule that was verified.
        capsule_n: i64,
    },
    /// The thread has never committed a capsule. There is nothing to lose
    /// and nothing to restore from.
    NoCapsule,
    /// A blob is missing or does not match. The capsule cannot be trusted;
    /// nothing may be destroyed.
    Bad {
        /// The capsule that failed.
        capsule_n: i64,
        /// The first bad blob's digest.
        sha256: String,
        /// `missing` or `mismatch`.
        why: &'static str,
    },
}

/// What a fresh machine needs to restore a capsule.
#[derive(Debug, Clone)]
pub struct RestorePlan {
    /// `welcome.restore`: the stored manifest, with `n`, and a signed GET
    /// URL per blob.
    pub restore: Restore,
    /// The capsule to try if this one fails to restore: the next older
    /// retained manifest, if there is one.
    pub fallback_n: Option<i64>,
}

/// The capsule service.
#[async_trait]
pub trait Capsules: Send + Sync {
    /// `capsule.begin`: record the blobs and say which ones storage lacks,
    /// with an upload URL for each.
    async fn begin(
        &self,
        thread: CapsuleThread,
        request: CapsuleBegin,
    ) -> Result<CapsuleBeginResult, CapsuleError>;

    /// `capsule.commit`: validate, assign `n`, store the manifest, move the
    /// thread's `capsule_n`, clear `capsule_stale`, mirror the input mark
    /// and append `capsule.written`, in one transaction under the thread's
    /// advisory lock.
    ///
    /// Call it through [`commit_and_publish`], which holds the thread's
    /// in-process lock so the event reaches subscribers in `seq` order.
    async fn commit(
        &self,
        thread: CapsuleThread,
        request: CapsuleCommit,
    ) -> Result<CommitOutcome, CapsuleError>;

    /// Read back every not-yet-verified blob of the thread's latest capsule
    /// and compare its SHA-256 with its name ("Verify before destroy").
    async fn verify_latest(&self, thread: CapsuleThread) -> Result<VerifyOutcome, CapsuleError>;

    /// The plan to restore capsule `n`, or the latest when `n` is `None`.
    /// [`CapsuleError::NoCapsule`] when there is none.
    async fn restore_plan(&self, thread: CapsuleThread, n: Option<i64>) -> Result<RestorePlan, CapsuleError>;

    /// Delete blobs that no retained manifest has referred to for
    /// [`CapsuleLimits::unreferenced_blob_ttl`], and their rows. Returns how
    /// many were deleted. Safe to run concurrently with commits and with
    /// itself.
    async fn sweep_blobs(&self) -> Result<u64, CapsuleError>;

    /// Delete every object under the thread's prefix (thread deletion,
    /// step 2). Succeeds when there is nothing left; safe to repeat.
    async fn delete_all(&self, thread: CapsuleThread) -> Result<(), CapsuleError>;
}

/// Commit a capsule and fan out `capsule.written` and the thread patch.
pub async fn commit_and_publish(
    core: &Core,
    thread: CapsuleThread,
    request: CapsuleCommit,
) -> Result<CapsuleCommitResult, CapsuleError> {
    let capsules = core.capsules.clone();
    let outcome = core
        .commit(thread.thread_id, move |_store| async move {
            match capsules.commit(thread, request).await {
                Ok(outcome) => Ok((Ok(outcome.capsule_n), outcome.committed)),
                Err(e) => Ok((Err(e), Committed::none())),
            }
        })
        .await?;
    outcome.map(|capsule_n| CapsuleCommitResult { capsule_n })
}

/// The real service over this database and bucket.
///
/// Seat (phase 3, storage implementer): return the real implementation.
pub fn service(store: Store, objects: Arc<dyn ObjectStore>, limits: CapsuleLimits) -> Arc<dyn Capsules> {
    let _ = (store, objects, limits);
    Arc::new(NotBuilt)
}

/// Placeholder until the real service is joined: every call fails as if
/// storage were not configured.
struct NotBuilt;

#[async_trait]
impl Capsules for NotBuilt {
    async fn begin(
        &self,
        _thread: CapsuleThread,
        _request: CapsuleBegin,
    ) -> Result<CapsuleBeginResult, CapsuleError> {
        Err(ObjectError::NotConfigured.into())
    }
    async fn commit(
        &self,
        _thread: CapsuleThread,
        _request: CapsuleCommit,
    ) -> Result<CommitOutcome, CapsuleError> {
        Err(ObjectError::NotConfigured.into())
    }
    async fn verify_latest(&self, _thread: CapsuleThread) -> Result<VerifyOutcome, CapsuleError> {
        Err(ObjectError::NotConfigured.into())
    }
    async fn restore_plan(
        &self,
        _thread: CapsuleThread,
        _n: Option<i64>,
    ) -> Result<RestorePlan, CapsuleError> {
        Err(ObjectError::NotConfigured.into())
    }
    async fn sweep_blobs(&self) -> Result<u64, CapsuleError> {
        Err(ObjectError::NotConfigured.into())
    }
    async fn delete_all(&self, _thread: CapsuleThread) -> Result<(), CapsuleError> {
        Err(ObjectError::NotConfigured.into())
    }
}
