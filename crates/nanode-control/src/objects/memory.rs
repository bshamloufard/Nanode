//! A bucket in memory, for tests of what sits on [`ObjectStore`].
//!
//! Besides the trait it lets a test act as the daemon (put an object
//! directly, as an upload through a presigned URL would) and break things:
//! corrupt an object, lose one, make puts or deletes fail, slow every call
//! down.
//! Presigned URLs are `memory://{method}/{key}?…&expires_in={secs}`, the
//! query naming what a real URL would sign (`bytes`, `content_type`,
//! `response_content_type`, `response_content_disposition`): nothing
//! fetches them, but a test can see which key each names and what it binds.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;

use super::{ByteStream, ListPage, ObjectError, ObjectInfo, ObjectStore};

/// Size of the chunks [`MemoryStore::get`] streams.
const CHUNK: usize = 64 * 1024;

#[derive(Default)]
struct Inner {
    objects: BTreeMap<String, Bytes>,
    fail_puts: bool,
    fail_deletes: bool,
    fail_heads: bool,
    fail_signing: bool,
    latency: Duration,
    page_size: usize,
    gets: HashMap<String, u32>,
    deletes: Vec<String>,
    waiting: usize,
    most_at_once: usize,
}

/// One call that waits for storage's answer, for [`MemoryStore::most_at_once`].
struct Waiting<'a>(&'a MemoryStore);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.lock().waiting -= 1;
    }
}

/// A bucket in memory. Cheap to share behind an `Arc`.
#[derive(Default)]
pub struct MemoryStore {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryStore")
            .field("objects", &self.lock().objects.len())
            .finish()
    }
}

impl MemoryStore {
    /// An empty bucket that lists 1000 keys a page.
    pub fn new() -> Self {
        let store = Self::default();
        store.lock().page_size = 1000;
        store
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn delay(&self) {
        let (latency, _waiting) = {
            let mut inner = self.lock();
            inner.waiting += 1;
            inner.most_at_once = inner.most_at_once.max(inner.waiting);
            (inner.latency, Waiting(self))
        };
        if !latency.is_zero() {
            tokio::time::sleep(latency).await;
        }
    }

    fn signing(&self) -> Result<(), ObjectError> {
        if self.lock().fail_signing {
            return Err(ObjectError::Other("signing refused by the test".to_owned()));
        }
        Ok(())
    }

    /// Store an object as an upload would.
    pub fn insert(&self, key: &str, body: impl Into<Bytes>) {
        self.lock().objects.insert(key.to_owned(), body.into());
    }

    /// The object's bytes, if it is there.
    pub fn object(&self, key: &str) -> Option<Bytes> {
        self.lock().objects.get(key).cloned()
    }

    /// Every key, in order.
    pub fn keys(&self) -> Vec<String> {
        self.lock().objects.keys().cloned().collect()
    }

    /// Lose an object without going through `delete`.
    pub fn remove(&self, key: &str) {
        self.lock().objects.remove(key);
    }

    /// Flip the first byte of an object, keeping its size: it reads back
    /// with the wrong checksum. False when there is no such object or it is
    /// empty.
    pub fn corrupt(&self, key: &str) -> bool {
        let mut inner = self.lock();
        let Some(body) = inner.objects.get(key) else {
            return false;
        };
        if body.is_empty() {
            return false;
        }
        let mut bytes = body.to_vec();
        bytes[0] ^= 0xff;
        inner.objects.insert(key.to_owned(), Bytes::from(bytes));
        true
    }

    /// Make every `put` fail with a transient error, or stop doing so.
    pub fn fail_puts(&self, fail: bool) {
        self.lock().fail_puts = fail;
    }

    /// Make every `delete` fail with a transient error, or stop doing so.
    pub fn fail_deletes(&self, fail: bool) {
        self.lock().fail_deletes = fail;
    }

    /// Make every `head` fail with a transient error, or stop doing so.
    pub fn fail_heads(&self, fail: bool) {
        self.lock().fail_heads = fail;
    }

    /// Make every presign fail, or stop doing so.
    pub fn fail_signing(&self, fail: bool) {
        self.lock().fail_signing = fail;
    }

    /// Delay every call by `latency`, to widen race windows in tests.
    pub fn set_latency(&self, latency: Duration) {
        self.lock().latency = latency;
    }

    /// How many keys a listing page holds (at least 1).
    pub fn set_page_size(&self, n: usize) {
        self.lock().page_size = n.max(1);
    }

    /// The most calls that waited for their answer together since the last
    /// time this was asked.
    pub fn most_at_once(&self) -> usize {
        std::mem::take(&mut self.lock().most_at_once)
    }

    /// How many times `get` was called for `key`.
    pub fn gets(&self, key: &str) -> u32 {
        self.lock().gets.get(key).copied().unwrap_or(0)
    }

    /// Every key `delete` was called for, in order.
    pub fn deletes(&self) -> Vec<String> {
        self.lock().deletes.clone()
    }
}

#[async_trait]
impl ObjectStore for MemoryStore {
    async fn head(&self, key: &str) -> Result<Option<ObjectInfo>, ObjectError> {
        self.delay().await;
        let inner = self.lock();
        if inner.fail_heads {
            return Err(ObjectError::Transient("head refused by the test".to_owned()));
        }
        Ok(inner.objects.get(key).map(|b| ObjectInfo {
            key: key.to_owned(),
            bytes: b.len() as u64,
        }))
    }

    async fn get(&self, key: &str) -> Result<ByteStream, ObjectError> {
        self.delay().await;
        let body = {
            let mut inner = self.lock();
            *inner.gets.entry(key.to_owned()).or_default() += 1;
            inner.objects.get(key).cloned().ok_or(ObjectError::NotFound)?
        };
        let chunks: Vec<Result<Bytes, ObjectError>> = (0..body.len())
            .step_by(CHUNK)
            .map(|at| Ok(body.slice(at..(at + CHUNK).min(body.len()))))
            .collect();
        Ok(Box::pin(futures_util::stream::iter(chunks)))
    }

    async fn put(&self, key: &str, body: Bytes, _content_type: &str) -> Result<(), ObjectError> {
        self.delay().await;
        let mut inner = self.lock();
        if inner.fail_puts {
            return Err(ObjectError::Transient("put refused by the test".to_owned()));
        }
        inner.objects.insert(key.to_owned(), body);
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), ObjectError> {
        self.delay().await;
        let mut inner = self.lock();
        inner.deletes.push(key.to_owned());
        if inner.fail_deletes {
            return Err(ObjectError::Transient("delete refused by the test".to_owned()));
        }
        inner.objects.remove(key);
        Ok(())
    }

    async fn list(&self, prefix: &str, continuation: Option<String>) -> Result<ListPage, ObjectError> {
        self.delay().await;
        let inner = self.lock();
        let after = continuation.unwrap_or_default();
        let mut matching = inner
            .objects
            .iter()
            .filter(|(k, _)| k.starts_with(prefix) && k.as_str() > after.as_str());
        let objects: Vec<ObjectInfo> = matching
            .by_ref()
            .take(inner.page_size)
            .map(|(k, b)| ObjectInfo {
                key: k.clone(),
                bytes: b.len() as u64,
            })
            .collect();
        let next = match (matching.next(), objects.last()) {
            (Some(_), Some(last)) => Some(last.key.clone()),
            _ => None,
        };
        Ok(ListPage { objects, next })
    }

    fn presign_get(&self, key: &str, ttl: Duration, attachment: Option<&str>) -> Result<String, ObjectError> {
        self.signing()?;
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Some(content_type) = attachment {
            query
                .append_pair("response_content_type", content_type)
                .append_pair("response_content_disposition", "attachment");
        }
        query.append_pair("expires_in", &ttl.as_secs().to_string());
        Ok(format!("memory://GET/{key}?{}", query.finish()))
    }

    fn presign_put(
        &self,
        key: &str,
        bytes: u64,
        content_type: Option<&str>,
        ttl: Duration,
    ) -> Result<String, ObjectError> {
        self.signing()?;
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("bytes", &bytes.to_string());
        if let Some(content_type) = content_type {
            query.append_pair("content_type", content_type);
        }
        query.append_pair("expires_in", &ttl.as_secs().to_string());
        Ok(format!("memory://PUT/{key}?{}", query.finish()))
    }
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt as _;

    use super::*;

    #[tokio::test]
    async fn lists_in_pages_and_streams_in_chunks() {
        let store = MemoryStore::new();
        store.set_page_size(2);
        for k in ["p/a", "p/b", "p/c", "q/a"] {
            store.insert(k, vec![1u8; 3]);
        }
        let first = store.list("p/", None).await.unwrap();
        assert_eq!(first.objects.len(), 2);
        let second = store.list("p/", first.next).await.unwrap();
        assert_eq!(second.objects.len(), 1);
        assert_eq!(second.next, None);

        store.insert("big", vec![7u8; CHUNK * 2 + 1]);
        let chunks: Vec<_> = store.get("big").await.unwrap().collect().await;
        assert_eq!(chunks.len(), 3);
        assert_eq!(store.gets("big"), 1);
        assert!(store.corrupt("big"));
        assert_eq!(store.object("big").unwrap()[0], !7u8);
        assert_eq!(store.get("nope").await.err(), Some(ObjectError::NotFound));
        store.fail_puts(true);
        assert!(store.put("x", Bytes::new(), "text/plain").await.is_err());
    }
}
