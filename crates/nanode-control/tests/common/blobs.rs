//! Blobs made up by a test, and capsules made of them.

use std::collections::BTreeSet;
use std::sync::Arc;

use nanode_control::capsule::{CapsuleError, CapsuleThread, Capsules};
use nanode_control::objects::blob_key;
use nanode_control::objects::memory::MemoryStore;
use nanode_proto::capsule::{MANIFEST_SCHEMA, Manifest, Sha256Hex};
use nanode_proto::daemon::{BlobSize, CapsuleBegin, CapsuleCommit};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

/// A blob: its bytes and digest.
#[derive(Clone)]
pub struct Blob {
    pub sha: String,
    pub data: Vec<u8>,
}

impl Blob {
    pub fn size(&self) -> u64 {
        self.data.len() as u64
    }
}

pub fn blob(content: &str) -> Blob {
    let data = content.as_bytes().to_vec();
    Blob {
        sha: hex::encode(Sha256::digest(&data)),
        data,
    }
}

/// A manifest whose session log is `blobs[0]` and whose repositories hold
/// the rest, one bundle each.
pub fn manifest_of(thread_id: Uuid, last_input_seq: i64, blobs: &[&Blob]) -> Manifest {
    let part = |b: &Blob, format: &str| json!({"blob": format!("sha256:{}", b.sha), "bytes": b.size(), "format": format});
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
        .map(|s| blobs.iter().find(|b| b.sha == *s).map(|b| b.size()).unwrap_or(0))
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

/// What a daemon asks before it uploads `blobs`.
pub fn begin_of(blobs: &[&Blob]) -> CapsuleBegin {
    CapsuleBegin {
        blobs: blobs
            .iter()
            .map(|b| BlobSize {
                sha256: Sha256Hex::parse(&b.sha).unwrap(),
                bytes: b.size(),
            })
            .collect(),
    }
}

/// Write a capsule of `blobs` as a daemon does: begin, upload what was asked
/// for, commit. Returns its number.
pub async fn write_capsule(
    caps: &Arc<dyn Capsules>,
    mem: &MemoryStore,
    thread: CapsuleThread,
    last_input_seq: i64,
    blobs: &[&Blob],
) -> Result<i64, CapsuleError> {
    let begun = caps.begin(thread, begin_of(blobs)).await?;
    for m in &begun.missing {
        let b = blobs.iter().find(|b| b.sha == m.sha256.as_str()).unwrap();
        mem.insert(
            &blob_key(thread.user_id, thread.thread_id, &b.sha),
            b.data.clone(),
        );
    }
    let manifest = manifest_of(thread.thread_id, last_input_seq, blobs);
    let out = caps.commit(thread, CapsuleCommit { manifest }).await?;
    Ok(out.capsule_n)
}
