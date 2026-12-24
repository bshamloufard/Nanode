//! What the system stored: rows of the database and capsules in the fake S3.

use std::time::Duration;

use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::System;

/// An event as the database holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    /// Its `seq`.
    pub seq: i64,
    /// Its type.
    pub event_type: String,
    /// Its turn.
    pub turn_id: Option<Uuid>,
    /// Its data.
    pub data: serde_json::Value,
}

/// The lifecycle columns of a thread's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRow {
    /// `threads.state`.
    pub state: String,
    /// `threads.generation`.
    pub generation: i64,
    /// The latest capsule's number.
    pub capsule_n: Option<i64>,
    /// Whether the latest capsule is behind.
    pub capsule_stale: bool,
}

impl System {
    /// The thread's stored events, in `seq` order (read from the database).
    pub async fn stored_events(&self, thread: Uuid) -> Vec<StoredEvent> {
        sqlx::query_as::<_, (i64, String, Option<Uuid>, serde_json::Value)>(
            "SELECT seq, type, turn_id, data FROM events WHERE thread_id = $1 ORDER BY seq",
        )
        .bind(thread)
        .fetch_all(&self.db.pool)
        .await
        .expect("reading events")
        .into_iter()
        .map(|(seq, event_type, turn_id, data)| StoredEvent {
            seq,
            event_type,
            turn_id,
            data,
        })
        .collect()
    }

    /// Waits until the thread has a stored event `pick` accepts (checked
    /// every 50 ms) and returns it; panics after `limit`.
    pub async fn wait_stored_event(
        &self,
        thread: Uuid,
        limit: Duration,
        what: &str,
        pick: impl Fn(&StoredEvent) -> bool,
    ) -> StoredEvent {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let events = self.stored_events(thread).await;
            if let Some(e) = events.iter().find(|e| pick(e)) {
                return e.clone();
            }
            if tokio::time::Instant::now() >= deadline {
                let types: Vec<String> = events
                    .iter()
                    .map(|e| format!("{} {}", e.seq, e.event_type))
                    .collect();
                panic!("no stored {what} within {limit:?}; events: {types:?}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The thread's row as the database holds it.
    pub async fn thread_row(&self, thread: Uuid) -> Option<ThreadRow> {
        sqlx::query_as::<_, (String, i64, Option<i64>, bool)>(
            "SELECT state, generation, capsule_n, capsule_stale FROM threads WHERE id = $1",
        )
        .bind(thread)
        .fetch_optional(&self.db.pool)
        .await
        .expect("reading the thread")
        .map(|(state, generation, capsule_n, capsule_stale)| ThreadRow {
            state,
            generation,
            capsule_n,
            capsule_stale,
        })
    }

    /// How many rows mention the thread, per table: `threads` by `id`, and
    /// every other table of the `public` schema with a `thread_id` column.
    /// Tables with none are left out.
    pub async fn rows_of(&self, thread: Uuid) -> Vec<(String, i64)> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.columns \
             WHERE table_schema = 'public' AND column_name = 'thread_id' ORDER BY table_name",
        )
        .fetch_all(&self.db.pool)
        .await
        .expect("listing the tables");
        let mut counts = Vec::new();
        let queries =
            std::iter::once(("threads".to_owned(), "id")).chain(tables.into_iter().map(|t| (t, "thread_id")));
        for (table, column) in queries {
            let sql = format!("SELECT count(*) FROM public.{table} WHERE {column} = $1");
            let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(thread)
                .fetch_one(&self.db.pool)
                .await
                .expect("counting rows");
            if n > 0 {
                counts.push((table, n));
            }
        }
        counts
    }

    /// Waits until the thread is in `state` (checked every 50 ms) and
    /// returns its row; panics after `limit`, naming the state it is in.
    pub async fn wait_state(&self, thread: Uuid, state: &str, limit: Duration) -> ThreadRow {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let row = self.thread_row(thread).await;
            if let Some(row) = row.as_ref().filter(|r| r.state == state) {
                return row.clone();
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("thread {thread} not {state} within {limit:?}; it is {row:?}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Checks the thread's latest capsule from both sides: the control
    /// plane recorded every blob of its manifest as verified, and every
    /// blob is in the fake S3 under the thread's prefix with bytes that hash
    /// to its name. Returns the capsule's number; panics otherwise.
    pub async fn assert_latest_capsule_verified(&self, thread: Uuid) -> i64 {
        let row = self.thread_row(thread).await.expect("the thread");
        let n = row
            .capsule_n
            .unwrap_or_else(|| panic!("thread {thread} has no capsule"));
        let (manifest,): (serde_json::Value,) =
            sqlx::query_as("SELECT manifest FROM capsules WHERE thread_id = $1 AND n = $2")
                .bind(thread)
                .bind(n)
                .fetch_one(&self.db.pool)
                .await
                .expect("the latest capsule's manifest");
        let prefix = format!("capsules/{}/{thread}/", self.user.id);
        assert!(
            self.s3.object(&format!("{prefix}manifests/{n}.json")).is_some(),
            "manifest {n} of {thread} is in storage"
        );
        let mut blobs = Vec::new();
        blob_refs(&manifest, &mut blobs);
        assert!(!blobs.is_empty(), "a manifest refers to blobs: {manifest}");
        for digest in blobs {
            let (verified,): (Option<chrono::DateTime<chrono::Utc>>,) =
                sqlx::query_as("SELECT verified_at FROM capsule_blobs WHERE thread_id = $1 AND sha256 = $2")
                    .bind(thread)
                    .bind(&digest)
                    .fetch_one(&self.db.pool)
                    .await
                    .unwrap_or_else(|e| panic!("blob {digest} of {thread} is recorded: {e}"));
            assert!(verified.is_some(), "blob {digest} of {thread} is verified");
            let bytes = self
                .s3
                .object(&format!("{prefix}blobs/{digest}"))
                .unwrap_or_else(|| panic!("blob {digest} of {thread} is in storage"));
            assert_eq!(
                hex::encode(Sha256::digest(&bytes)),
                digest,
                "blob {digest} hashes to its name"
            );
        }
        n
    }

    /// The object keys under the thread's capsule prefix in the fake S3.
    pub fn capsule_keys(&self, thread: Uuid) -> Vec<String> {
        let prefix = format!("capsules/{}/{thread}/", self.user.id);
        self.s3
            .keys()
            .into_iter()
            .filter(|k| k.starts_with(&prefix))
            .collect()
    }
}

/// The digests of every `"blob": "sha256:…"` reference in a manifest.
fn blob_refs(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                match (k.as_str(), v.as_str().and_then(|s| s.strip_prefix("sha256:"))) {
                    ("blob", Some(digest)) => out.push(digest.to_owned()),
                    _ => blob_refs(v, out),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| blob_refs(v, out)),
        _ => {}
    }
}
