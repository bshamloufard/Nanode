//! Object storage, as the control plane sees it.
//!
//! Capsule blobs and manifests live in an S3-compatible bucket
//! (`docs/contracts/capsule.md`, "Storage layout"). Everything above this
//! module talks to the [`ObjectStore`] trait, so it can be tested against a
//! store in memory, and the storage vendor can change without touching it.
//!
//! Storage credentials stay in this process. A sandbox is only ever given a
//! presigned URL for one key, which is itself a secret: never log one and
//! never put one in an event.

pub mod memory;
pub mod s3;
pub mod sigv4;

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};

/// Why a storage call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ObjectError {
    /// No bucket is configured (`S3_ENDPOINT` and the rest are unset).
    #[error("object storage is not configured")]
    NotConfigured,
    /// The object is not there. `head` reports absence as `Ok(None)`; this
    /// is for `get`.
    #[error("no such object")]
    NotFound,
    /// Storage refused the credentials or the signature.
    #[error("object storage refused the request: {0}")]
    Forbidden(String),
    /// The body is larger than storage accepts.
    #[error("object too large")]
    TooLarge,
    /// A network failure or a 5xx: worth retrying.
    #[error("object storage is unavailable: {0}")]
    Transient(String),
    /// Anything else. The message never contains a credential or a signed
    /// URL.
    #[error("object storage error: {0}")]
    Other(String),
}

/// What storage says about one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectInfo {
    /// The full key.
    pub key: String,
    /// Its size in bytes, as storage reports it.
    pub bytes: u64,
}

/// One page of a listing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListPage {
    /// The objects, in key order.
    pub objects: Vec<ObjectInfo>,
    /// Pass to the next `list` call; `None` on the last page.
    pub next: Option<String>,
}

/// An object's bytes, as they arrive.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, ObjectError>> + Send>>;

/// A bucket. Keys are full object keys (`capsules/{user}/{thread}/…`).
#[async_trait]
pub trait ObjectStore: Send + Sync {
    /// Size of the object, or `None` when it does not exist.
    async fn head(&self, key: &str) -> Result<Option<ObjectInfo>, ObjectError>;

    /// The object's bytes as a stream. Callers hash or forward the chunks;
    /// none holds a whole blob in memory.
    async fn get(&self, key: &str) -> Result<ByteStream, ObjectError>;

    /// Store a small object (a manifest). Blobs are uploaded by the daemon
    /// through [`ObjectStore::presign_put`], never through here.
    async fn put(&self, key: &str, body: Bytes, content_type: &str) -> Result<(), ObjectError>;

    /// Delete the object. Deleting one that does not exist succeeds.
    async fn delete(&self, key: &str) -> Result<(), ObjectError>;

    /// List keys under `prefix`, one page at a time.
    async fn list(&self, prefix: &str, continuation: Option<String>) -> Result<ListPage, ObjectError>;

    /// A URL that lets its bearer GET this one key until `ttl` passes.
    /// With `attachment`, the answer's `Content-Type` is that media type and
    /// its `Content-Disposition` is `attachment`, both signed into the URL
    /// (`response-content-type`, `response-content-disposition`), so a
    /// browser that opens it saves the bytes rather than renders them.
    fn presign_get(&self, key: &str, ttl: Duration, attachment: Option<&str>) -> Result<String, ObjectError>;

    /// A URL that lets its bearer PUT this one key, with a body of exactly
    /// `bytes` bytes (`Content-Length` is signed), until `ttl` passes. With
    /// `content_type`, the upload must be sent with exactly that
    /// `Content-Type` (it is signed too), and storage keeps it as the
    /// object's type.
    fn presign_put(
        &self,
        key: &str,
        bytes: u64,
        content_type: Option<&str>,
        ttl: Duration,
    ) -> Result<String, ObjectError>;
}

/// The key of a capsule blob.
pub fn blob_key(user_id: uuid::Uuid, thread_id: uuid::Uuid, sha256: &str) -> String {
    format!("{}blobs/{sha256}", thread_prefix(user_id, thread_id))
}

/// The key of capsule `n`'s manifest.
pub fn manifest_key(user_id: uuid::Uuid, thread_id: uuid::Uuid, n: i64) -> String {
    format!("{}manifests/{n}.json", thread_prefix(user_id, thread_id))
}

/// The prefix every object of a thread's capsules is under, with its
/// trailing slash.
pub fn thread_prefix(user_id: uuid::Uuid, thread_id: uuid::Uuid) -> String {
    format!("capsules/{user_id}/{thread_id}/")
}

/// The key of a stored artifact's bytes.
pub fn artifact_key(user_id: uuid::Uuid, thread_id: uuid::Uuid, artifact_id: uuid::Uuid) -> String {
    format!("{}{artifact_id}", artifact_prefix(user_id, thread_id))
}

/// The prefix every artifact object of a thread is under, with its
/// trailing slash.
pub fn artifact_prefix(user_id: uuid::Uuid, thread_id: uuid::Uuid) -> String {
    format!("artifacts/{user_id}/{thread_id}/")
}

/// A store for a service with no bucket configured: every call fails with
/// [`ObjectError::NotConfigured`].
pub fn unconfigured() -> Arc<dyn ObjectStore> {
    Arc::new(Unconfigured)
}

/// The store the settings describe: the S3 client when `Config::s3` is set,
/// otherwise [`unconfigured`].
pub fn from_config(
    config: &crate::config::Config,
    http: &reqwest::Client,
) -> Result<Arc<dyn ObjectStore>, ObjectError> {
    match &config.s3 {
        None => Ok(unconfigured()),
        Some(s3) => Ok(Arc::new(s3::S3Store::new(s3, http.clone())?)),
    }
}

/// How many requests about small things (is it there, delete it) one caller
/// has on the way at a time. Each answer is a round trip, and a thread may
/// have many objects; the bound keeps one caller from taking every connection
/// to the bucket.
pub(crate) const REQUESTS_AT_ONCE: usize = 8;

/// Delete `keys`, a few at a time: what came of each, in their order.
pub(crate) async fn delete_each(objects: &dyn ObjectStore, keys: &[String]) -> Vec<Result<(), ObjectError>> {
    let deletes: Vec<_> = keys.iter().map(|key| objects.delete(key)).collect();
    futures_util::stream::iter(deletes)
        .buffered(REQUESTS_AT_ONCE)
        .collect()
        .await
}

/// Delete every object under `prefix`, then list it again: how many are
/// there still, written since or never gone.
pub(crate) async fn delete_prefix(objects: &dyn ObjectStore, prefix: &str) -> Result<usize, ObjectError> {
    let mut next = None;
    loop {
        let page = objects.list(prefix, next).await?;
        let keys: Vec<String> = page.objects.into_iter().map(|object| object.key).collect();
        delete_each(objects, &keys)
            .await
            .into_iter()
            .collect::<Result<(), _>>()?;
        next = page.next;
        if next.is_none() {
            break;
        }
    }
    Ok(objects.list(prefix, None).await?.objects.len())
}

struct Unconfigured;

#[async_trait]
impl ObjectStore for Unconfigured {
    async fn head(&self, _key: &str) -> Result<Option<ObjectInfo>, ObjectError> {
        Err(ObjectError::NotConfigured)
    }
    async fn get(&self, _key: &str) -> Result<ByteStream, ObjectError> {
        Err(ObjectError::NotConfigured)
    }
    async fn put(&self, _key: &str, _body: Bytes, _content_type: &str) -> Result<(), ObjectError> {
        Err(ObjectError::NotConfigured)
    }
    async fn delete(&self, _key: &str) -> Result<(), ObjectError> {
        Err(ObjectError::NotConfigured)
    }
    async fn list(&self, _prefix: &str, _continuation: Option<String>) -> Result<ListPage, ObjectError> {
        Err(ObjectError::NotConfigured)
    }
    fn presign_get(
        &self,
        _key: &str,
        _ttl: Duration,
        _attachment: Option<&str>,
    ) -> Result<String, ObjectError> {
        Err(ObjectError::NotConfigured)
    }
    fn presign_put(
        &self,
        _key: &str,
        _bytes: u64,
        _content_type: Option<&str>,
        _ttl: Duration,
    ) -> Result<String, ObjectError> {
        Err(ObjectError::NotConfigured)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_follow_the_storage_layout() {
        let user = uuid::Uuid::from_u128(1);
        let thread = uuid::Uuid::from_u128(2);
        assert_eq!(
            blob_key(user, thread, "ab12"),
            format!("capsules/{user}/{thread}/blobs/ab12")
        );
        assert_eq!(
            manifest_key(user, thread, 7),
            format!("capsules/{user}/{thread}/manifests/7.json")
        );
        assert!(blob_key(user, thread, "ab12").starts_with(&thread_prefix(user, thread)));
    }

    #[tokio::test]
    async fn an_unconfigured_store_refuses_everything() {
        let store = unconfigured();
        assert_eq!(store.head("k").await, Err(ObjectError::NotConfigured));
        assert_eq!(
            store.presign_put("k", 1, None, Duration::from_secs(1)),
            Err(ObjectError::NotConfigured)
        );
    }
}
