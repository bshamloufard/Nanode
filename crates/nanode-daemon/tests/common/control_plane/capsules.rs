//! The capsule store: signed-looking URLs that take and give blobs, and the
//! control plane's requests to write and restore capsules.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use nanode_proto::Secret;
use nanode_proto::capsule::Manifest;
use nanode_proto::daemon::{Restore, RestoreDone};

use super::{Cp, lock};

/// The capsule store: blobs by digest, behind signed-looking URLs on the
/// control plane's own listener, and the committed manifests.
#[derive(Default)]
pub(super) struct Store {
    pub(super) blobs: std::collections::HashMap<String, Vec<u8>>,
    /// Committed, each with its `n` (from 1).
    pub(super) manifests: Vec<Manifest>,
    /// PUTs that stored a blob.
    pub(super) puts: usize,
    /// Every PUT fails with 500.
    pub(super) fail_puts: bool,
    /// Each PUT is answered this late.
    pub(super) put_delay: Duration,
    /// GETs served.
    pub(super) gets: usize,
    /// GETs that have arrived, answered or not.
    pub(super) gets_asked: usize,
}

impl Cp {
    /// While on, every blob upload fails with 500.
    pub fn set_fail_puts(&self, on: bool) {
        lock(&self.inner).store.fail_puts = on;
    }

    /// Each blob upload is answered this late.
    pub fn set_put_delay(&self, delay: Duration) {
        lock(&self.inner).store.put_delay = delay;
    }

    /// While on, blob downloads arrive but are not answered.
    pub fn hold_gets(&self, on: bool) {
        self.answering_gets.send_replace(!on);
    }

    /// Blob downloads that have arrived, answered or not.
    pub fn gets_asked(&self) -> usize {
        lock(&self.inner).store.gets_asked
    }

    /// Blob downloads served.
    pub fn gets(&self) -> usize {
        lock(&self.inner).store.gets
    }

    /// The committed manifests, each with its `n`.
    pub fn manifests(&self) -> Vec<Manifest> {
        lock(&self.inner).store.manifests.clone()
    }

    /// Uploads that stored a blob.
    pub fn puts(&self) -> usize {
        lock(&self.inner).store.puts
    }

    /// A stored blob.
    pub fn blob(&self, digest: &str) -> Option<Vec<u8>> {
        lock(&self.inner).store.blobs.get(digest).cloned()
    }

    /// Replaces a stored blob's bytes (to corrupt it).
    pub fn set_blob(&self, digest: &str, bytes: Vec<u8>) {
        lock(&self.inner).store.blobs.insert(digest.to_owned(), bytes);
    }

    /// `welcome.restore` for committed capsule `n`, with a GET URL per blob.
    pub fn restore_of(&self, n: i64) -> Restore {
        let inner = lock(&self.inner);
        let manifest = inner
            .store
            .manifests
            .iter()
            .find(|m| m.n == Some(n))
            .cloned()
            .expect("a committed capsule");
        let blobs = manifest
            .blob_refs()
            .into_iter()
            .map(|r| {
                (
                    r.clone(),
                    Secret::new(format!("http://{}/store/{}", self.addr, r.digest().as_str())),
                )
            })
            .collect();
        Restore { manifest, blobs }
    }

    /// The `restore.done` messages received.
    pub fn restore_dones(&self) -> Vec<RestoreDone> {
        lock(&self.inner).restore_dones.clone()
    }

    /// Forgets a stored blob (as verification does with a bad one).
    pub fn remove_blob(&self, digest: &str) {
        lock(&self.inner).store.blobs.remove(digest);
    }

    /// Sends `capsule.write` and returns its request id.
    pub fn capsule_write(&self) -> u64 {
        self.capsule_write_for(nanode_proto::daemon::CapsuleWriteReason::Manual)
    }

    /// Sends `capsule.write` with `reason` and returns its request id.
    pub fn capsule_write_for(&self, reason: nanode_proto::daemon::CapsuleWriteReason) -> u64 {
        self.request(nanode_proto::daemon::ControlCall::CapsuleWrite(
            nanode_proto::daemon::CapsuleWrite { reason },
        ))
    }
}

/// A signed PUT URL: stores the body under its digest when the body hashes
/// to it.
pub(super) async fn blob_put(State(cp): State<Cp>, UrlPath(key): UrlPath<String>, body: Bytes) -> Response {
    let (fail, delay) = {
        let inner = lock(&cp.inner);
        (inner.store.fail_puts, inner.store.put_delay)
    };
    tokio::time::sleep(delay).await;
    if fail {
        return (StatusCode::INTERNAL_SERVER_ERROR, "the store is failing").into_response();
    }
    let digest = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&body));
    if digest != key {
        return (StatusCode::BAD_REQUEST, "the body does not hash to the key").into_response();
    }
    let mut inner = lock(&cp.inner);
    inner.store.blobs.insert(key, body.to_vec());
    inner.store.puts += 1;
    StatusCode::OK.into_response()
}

/// A signed GET URL.
pub(super) async fn blob_get(State(cp): State<Cp>, UrlPath(key): UrlPath<String>) -> Response {
    lock(&cp.inner).store.gets_asked += 1;
    // The sender lives as long as `cp`, so this waits for the answer only.
    let _ = cp.answering_gets.subscribe().wait_for(|on| *on).await;
    let mut inner = lock(&cp.inner);
    inner.store.gets += 1;
    match inner.store.blobs.get(&key) {
        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
        None => (StatusCode::NOT_FOUND, "no such blob").into_response(),
    }
}
