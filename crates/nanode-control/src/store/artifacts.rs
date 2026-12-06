//! Artifacts whose bytes are in Nanode's storage (data-model.md,
//! `artifacts`; daemon-protocol.md, `artifact.begin` and `artifact.commit`).
//!
//! A row is written `pending` by begin and committed by commit. Every
//! function here is keyed by the thread behind the daemon's connection (and
//! its generation) or by the user after an ownership check; an artifact id
//! alone never finds a row. The object's key is derived from the row
//! ([`crate::objects::artifact_key`]) and never stored in it, since the
//! owner can read these rows.

use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::common::{ArtifactKind, ErrorInfo};
use nanode_proto::events::ArtifactCreated;
use nanode_proto::{ErrorCode, EventData};
use sqlx::{PgConnection, Row as _};
use uuid::Uuid;

use super::capsules::to_i64;
use super::events::{NewEvent, append_into};
use super::requests::finish;
use super::usage::{held_bytes, lock_thread_owner, record_storage};
use super::{Committed, Store, StoreResult, StoredResponse, THREAD_COLS, ThreadRow};
use crate::objects::artifact_key;

/// What `artifact.begin` records.
#[derive(Debug, Clone)]
pub struct NewStoredArtifact {
    /// What it is.
    pub kind: ArtifactKind,
    /// What the UI shows.
    pub title: String,
    /// Its media type.
    pub mime: String,
    /// Its exact size.
    pub bytes: u64,
    /// For a video.
    pub duration_ms: Option<u64>,
}

/// A stored artifact's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactRow {
    /// The artifact.
    pub id: Uuid,
    /// Its thread.
    pub thread_id: Uuid,
    /// Its owner.
    pub user_id: Uuid,
    /// Its kind, as stored.
    pub kind: String,
    /// Its media type, as begin named it.
    pub mime: Option<String>,
    /// Its size: what begin named, and what commit found in storage.
    pub bytes: Option<i64>,
    /// Its bytes are (or are to be) in Nanode's storage.
    pub stored: bool,
    /// Begun and not committed.
    pub pending: bool,
    /// When its bytes expire.
    pub expires_at: Option<DateTime<Utc>>,
    /// When the sweep deleted its bytes.
    pub bytes_deleted_at: Option<DateTime<Utc>>,
    /// When begin recorded it.
    pub created_at: DateTime<Utc>,
}

impl ArtifactRow {
    /// The key of its bytes.
    pub fn key(&self) -> String {
        artifact_key(self.user_id, self.thread_id, self.id)
    }

    /// Committed, its bytes in storage and not expired at `now`.
    pub fn downloadable(&self, now: DateTime<Utc>) -> bool {
        self.stored
            && !self.pending
            && self.bytes_deleted_at.is_none()
            && self.expires_at.is_none_or(|e| e > now)
    }
}

const ROW_COLS: &str =
    "id, thread_id, user_id, kind, mime, bytes, stored, pending, expires_at, bytes_deleted_at, created_at";

fn artifact_row(r: &sqlx::postgres::PgRow) -> StoreResult<ArtifactRow> {
    Ok(ArtifactRow {
        id: r.try_get("id")?,
        thread_id: r.try_get("thread_id")?,
        user_id: r.try_get("user_id")?,
        kind: r.try_get("kind")?,
        mime: r.try_get("mime")?,
        bytes: r.try_get("bytes")?,
        stored: r.try_get("stored")?,
        pending: r.try_get("pending")?,
        expires_at: r.try_get("expires_at")?,
        bytes_deleted_at: r.try_get("bytes_deleted_at")?,
        created_at: r.try_get("created_at")?,
    })
}

/// Lock the thread's row and say whether a daemon of `generation` may
/// store artifacts: the thread is at that generation and running (as for
/// capsules: `active`, `pausing`, or `waking` with no restore pending).
async fn running_at(conn: &mut PgConnection, thread_id: Uuid, generation: i64) -> StoreResult<bool> {
    let running: Option<bool> = sqlx::query_scalar(
        "SELECT generation = $2
                AND (state IN ('active', 'pausing') OR (state = 'waking' AND restore_n IS NULL))
         FROM threads WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(thread_id)
    .bind(generation)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(running.unwrap_or(false))
}

fn refusal(code: ErrorCode, message: &str) -> StoredResponse {
    StoredResponse::Err {
        error: ErrorInfo::new(code, message),
    }
}

/// The refusal of a request from a daemon whose thread is not running at
/// its generation.
fn not_running() -> StoredResponse {
    refusal(
        ErrorCode::ThreadNotRunning,
        "The thread is not running at this connection's generation.",
    )
}

impl Store {
    /// `artifact.begin`: under the thread's row lock, check the thread runs
    /// at `generation` and the thread's artifacts stay within `thread_cap`
    /// bytes, record the artifact `pending`, and store `{artifact_id}` (or
    /// the refusal) for the key. Returns what is stored for the key, which
    /// is an earlier answer if another request stored one first.
    pub async fn begin_artifact(
        &self,
        thread_id: Uuid,
        generation: i64,
        key: &str,
        new: &NewStoredArtifact,
        thread_cap: u64,
    ) -> StoreResult<StoredResponse> {
        let mut tx = self.pool.begin().await?;
        let response = if !running_at(&mut tx, thread_id, generation).await? {
            not_running()
        } else {
            // Pending and committed bytes not yet deleted or expired.
            let held: i64 = sqlx::query_scalar(
                "SELECT COALESCE(sum(bytes), 0)::bigint FROM artifacts
                 WHERE thread_id = $1 AND stored AND bytes_deleted_at IS NULL
                   AND (expires_at IS NULL OR expires_at > now())",
            )
            .bind(thread_id)
            .fetch_one(&mut *tx)
            .await?;
            let wanted = u64::try_from(held).unwrap_or(0).saturating_add(new.bytes);
            if wanted > thread_cap {
                refusal(
                    ErrorCode::QuotaExceeded,
                    "The thread's stored artifacts would be over their limit.",
                )
            } else {
                let id = Uuid::now_v7();
                sqlx::query(
                    "INSERT INTO artifacts (id, thread_id, user_id, kind, title, mime, bytes, duration_ms,
                                            stored, pending)
                     SELECT $1, id, user_id, $3, $4, $5, $6, $7, true, true FROM threads WHERE id = $2",
                )
                .bind(id)
                .bind(thread_id)
                .bind(new.kind.as_str())
                .bind(&new.title)
                .bind(&new.mime)
                .bind(to_i64(new.bytes)?)
                .bind(new.duration_ms.map(to_i64).transpose()?)
                .execute(&mut *tx)
                .await?;
                StoredResponse::Ok {
                    result: Some(serde_json::json!({ "artifact_id": id })),
                }
            }
        };
        Ok(finish(
            self,
            tx,
            thread_id,
            key,
            "artifact.begin",
            response,
            Committed::none(),
        )
        .await?
        .0)
    }

    /// `artifact.commit`, once the caller has found the object in storage
    /// at the artifact's size: under the owner's and the thread's locks,
    /// check the thread runs at `generation` and the artifact is the
    /// thread's and pending, append `artifact.created` (`expires_at`
    /// `video_ttl` ahead for a video), count its bytes as stored, and store
    /// the answer (or the refusal) for the key.
    pub async fn commit_artifact(
        &self,
        thread_id: Uuid,
        generation: i64,
        key: &str,
        artifact_id: Uuid,
        video_ttl: Duration,
    ) -> StoreResult<(StoredResponse, Committed)> {
        const METHOD: &str = "artifact.commit";
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        // The storage meter writes a ledger row below: the user's row is
        // taken before any of the thread's.
        let metered = lock_thread_owner(&mut tx, thread_id).await?;
        if !running_at(&mut tx, thread_id, generation).await? {
            return finish(self, tx, thread_id, key, METHOD, not_running(), committed).await;
        }
        let row = sqlx::query(
            "SELECT kind, title, mime, bytes, duration_ms, pending, stored,
                    CASE WHEN kind = 'video' THEN now() + make_interval(secs => $3) END AS expires_at
             FROM artifacts WHERE id = $1 AND thread_id = $2 FOR UPDATE",
        )
        .bind(artifact_id)
        .bind(thread_id)
        .bind(video_ttl.as_secs_f64())
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row.filter(|r| r.try_get::<bool, _>("stored").unwrap_or(false)) else {
            let response = refusal(ErrorCode::ArtifactNotFound, "No such artifact in this thread.");
            return finish(self, tx, thread_id, key, METHOD, response, committed).await;
        };
        if !row.try_get::<bool, _>("pending")? {
            let response = refusal(ErrorCode::InvalidRequest, "The artifact is already committed.");
            return finish(self, tx, thread_id, key, METHOD, response, committed).await;
        }
        let kind: String = row.try_get("kind")?;
        let bytes: Option<i64> = row.try_get("bytes")?;
        let duration_ms: Option<i64> = row.try_get("duration_ms")?;
        let expires_at: Option<DateTime<Utc>> = row.try_get("expires_at")?;
        let event = NewEvent::control(
            None,
            &EventData::ArtifactCreated(ArtifactCreated {
                artifact_id,
                kind: ArtifactKind::from(kind.as_str()),
                title: row.try_get("title")?,
                mime: row.try_get("mime")?,
                bytes: bytes.and_then(|b| u64::try_from(b).ok()),
                duration_ms: duration_ms.and_then(|d| u64::try_from(d).ok()),
                url: None,
                stored: true,
                expires_at,
            }),
        )?;
        let stored = append_into(&mut tx, thread_id, &event, &mut committed).await?;
        sqlx::query("UPDATE artifacts SET pending = false, seq = $2, expires_at = $3 WHERE id = $1")
            .bind(artifact_id)
            .bind(stored.seq)
            .bind(expires_at)
            .execute(&mut *tx)
            .await?;
        if metered {
            let held = held_bytes(&mut tx, thread_id).await?;
            if let Some(thread) = record_storage(&mut tx, thread_id, held, None).await? {
                committed.thread = Some(thread);
            }
        }
        let response = StoredResponse::Ok { result: None };
        finish(self, tx, thread_id, key, METHOD, response, committed).await
    }

    /// The artifact `artifact_id` of the thread, stored or linked.
    pub async fn thread_artifact(
        &self,
        thread_id: Uuid,
        artifact_id: Uuid,
    ) -> StoreResult<Option<ArtifactRow>> {
        let sql = format!("SELECT {ROW_COLS} FROM artifacts WHERE id = $1 AND thread_id = $2");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(artifact_id)
            .bind(thread_id)
            .fetch_optional(&self.pool)
            .await?
            .as_ref()
            .map(artifact_row)
            .transpose()
    }

    /// The artifact `artifact_id` of the user's thread `thread_id`.
    pub async fn user_artifact(
        &self,
        user_id: Uuid,
        thread_id: Uuid,
        artifact_id: Uuid,
    ) -> StoreResult<Option<ArtifactRow>> {
        let sql =
            format!("SELECT {ROW_COLS} FROM artifacts WHERE id = $1 AND thread_id = $2 AND user_id = $3");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(artifact_id)
            .bind(thread_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?
            .as_ref()
            .map(artifact_row)
            .transpose()
    }

    /// Mark up to `limit` stored artifacts past `expires_at` as having no
    /// bytes, and note their objects for deletion (`capsule_orphans`), in
    /// one transaction. Returns them; the caller deletes the objects.
    pub async fn expire_artifacts(&self, limit: i64) -> StoreResult<Vec<ArtifactRow>> {
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "UPDATE artifacts SET bytes_deleted_at = now()
             WHERE id IN (SELECT id FROM artifacts
                          WHERE stored AND NOT pending AND bytes_deleted_at IS NULL AND expires_at < now()
                          ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED)
             RETURNING {ROW_COLS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(limit)
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(artifact_row)
            .collect::<StoreResult<Vec<_>>>()?;
        note_keys(&mut tx, &rows).await?;
        // Their threads are counted again; noted with the change, so a
        // recount that fails or never runs is not forgotten.
        let threads: Vec<Uuid> = rows.iter().map(|r| r.thread_id).collect();
        sqlx::query(
            "INSERT INTO storage_recounts (thread_id) SELECT DISTINCT unnest($1::uuid[]) ON CONFLICT DO NOTHING",
        )
        .bind(&threads)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// Up to `limit` threads whose stored bytes are to be counted again
    /// ([`Store::recount_storage`]), oldest first.
    pub async fn recounts_owed(&self, limit: i64) -> StoreResult<Vec<Uuid>> {
        Ok(
            sqlx::query_scalar("SELECT thread_id FROM storage_recounts ORDER BY since LIMIT $1")
                .bind(limit)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// A thread being deleted: none of its artifacts' bytes count any more.
    /// Done before the deletion writes the storage meter's last row (zero
    /// bytes) for the thread, so nothing that counts its bytes afterwards
    /// finds an artifact still counted.
    pub async fn artifacts_deleting(&self, thread_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE artifacts SET bytes_deleted_at = now()
             WHERE thread_id = $1 AND stored AND bytes_deleted_at IS NULL",
        )
        .bind(thread_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Delete up to `limit` artifacts begun more than `ttl` ago and never
    /// committed, and note their objects for deletion, in one transaction.
    /// A commit after this finds no row. Returns them; the caller deletes
    /// the objects.
    pub async fn drop_stale_artifacts(&self, ttl: Duration, limit: i64) -> StoreResult<Vec<ArtifactRow>> {
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "DELETE FROM artifacts
             WHERE id IN (SELECT id FROM artifacts
                          WHERE pending AND created_at < now() - make_interval(secs => $1)
                          ORDER BY created_at LIMIT $2 FOR UPDATE SKIP LOCKED)
             RETURNING {ROW_COLS}"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ttl.as_secs_f64())
            .bind(limit)
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(artifact_row)
            .collect::<StoreResult<Vec<_>>>()?;
        note_keys(&mut tx, &rows).await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// Count the thread's stored bytes again (after artifact bytes were
    /// deleted): the storage meter's row when they changed, and the
    /// thread's note in `storage_recounts` removed, in one transaction.
    /// Nothing is counted for a thread being deleted: its deletion writes
    /// its last row. Returns the thread when it changed.
    pub async fn recount_storage(&self, thread_id: Uuid) -> StoreResult<Option<ThreadRow>> {
        let mut tx = self.pool.begin().await?;
        let metered = lock_thread_owner(&mut tx, thread_id).await?;
        let deleting: Option<bool> =
            sqlx::query_scalar("SELECT state = 'deleting' FROM threads WHERE id = $1 FOR NO KEY UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        sqlx::query("DELETE FROM storage_recounts WHERE thread_id = $1")
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
        let thread = if metered && deleting == Some(false) {
            let held = held_bytes(&mut tx, thread_id).await?;
            record_storage(&mut tx, thread_id, held, None).await?
        } else {
            None
        };
        tx.commit().await?;
        Ok(thread)
    }

    /// A user used their `active` thread's machine (a live view, the
    /// desktop, a terminal): the idle clock starts again. With no turn open
    /// that moves `pauses_at`, so `rev` too, and the row is returned for a
    /// `thread.patch`; `None` otherwise. Nothing is done for a thread that
    /// is not the user's or not `active`.
    pub async fn touch_used(&self, user_id: Uuid, thread_id: Uuid) -> StoreResult<Option<ThreadRow>> {
        let sql = format!(
            "UPDATE threads SET last_used_at = now(),
               rev = rev + CASE WHEN open_turn_id IS NULL THEN 1 ELSE 0 END
             WHERE id = $1 AND user_id = $2 AND state = 'active'
             RETURNING {THREAD_COLS}"
        );
        let row: Option<ThreadRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.filter(|t| t.open_turn_id.is_none()))
    }
}

async fn note_keys(conn: &mut PgConnection, rows: &[ArtifactRow]) -> StoreResult<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let keys: Vec<String> = rows.iter().map(ArtifactRow::key).collect();
    sqlx::query("INSERT INTO capsule_orphans (key) SELECT unnest($1::text[]) ON CONFLICT DO NOTHING")
        .bind(&keys)
        .execute(&mut *conn)
        .await?;
    Ok(())
}
