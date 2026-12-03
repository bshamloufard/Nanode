//! `sandboxes`: one row per machine ever created, written before the
//! provider is called (data-model.md, Rules).

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{Store, StoreResult};

/// A `sandboxes` row.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SandboxRow {
    /// Row id.
    pub id: Uuid,
    /// The thread.
    pub thread_id: Uuid,
    /// The generation it serves.
    pub generation: i64,
    /// `nanode-{thread_id}-{generation}`.
    pub key: String,
    /// Provider name.
    pub provider: String,
    /// The provider's id; empty until `create` returned.
    pub provider_ref: String,
    /// `creating`, `running`, `destroyed`.
    pub state: String,
    /// Size class.
    pub size: String,
    /// When the row was written, just before `create`.
    pub created_at: DateTime<Utc>,
    /// When the provider paused it; cleared on resume.
    pub paused_at: Option<DateTime<Utc>>,
    /// When destroyed.
    pub destroyed_at: Option<DateTime<Utc>>,
    /// Last sign of its daemon.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// The boot token's id.
    pub boot_jti: Option<Uuid>,
    /// When the boot token was used.
    pub boot_used_at: Option<DateTime<Utc>>,
    /// The confirmed session token's id.
    pub session_jti: Option<Uuid>,
    /// The session token of the last `welcome`, unconfirmed.
    pub pending_session_jti: Option<Uuid>,
}

const SANDBOX_COLS: &str = "id, thread_id, generation, key, provider, provider_ref, state, size, created_at, \
     paused_at, destroyed_at, \
     last_seen_at, boot_jti, boot_used_at, session_jti, pending_session_jti";

/// How a session token stands against the sandbox row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCheck {
    /// The confirmed token, or the one issued in the last `welcome`.
    Valid,
    /// A token this generation issued before and has revoked: two machines
    /// hold the thread's credentials.
    Revoked,
}

impl Store {
    /// The sandbox of a thread's generation.
    pub async fn sandbox(&self, thread_id: Uuid, generation: i64) -> StoreResult<Option<SandboxRow>> {
        let sql = format!("SELECT {SANDBOX_COLS} FROM sandboxes WHERE thread_id = $1 AND generation = $2");
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .bind(generation)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Every sandbox of the thread not yet destroyed, oldest first.
    pub async fn live_sandboxes(&self, thread_id: Uuid) -> StoreResult<Vec<SandboxRow>> {
        let sql = format!(
            "SELECT {SANDBOX_COLS} FROM sandboxes WHERE thread_id = $1 AND destroyed_at IS NULL ORDER BY generation"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Record what `create` returned.
    pub async fn sandbox_created(&self, id: Uuid, provider: &str, provider_ref: &str) -> StoreResult<()> {
        sqlx::query("UPDATE sandboxes SET provider = $2, provider_ref = $3, state = 'running' WHERE id = $1")
            .bind(id)
            .bind(provider)
            .bind(provider_ref)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Record the boot token about to be delivered; the previous one is
    /// refused from now on.
    pub async fn sandbox_boot_token(&self, id: Uuid, jti: Uuid) -> StoreResult<()> {
        sqlx::query("UPDATE sandboxes SET boot_jti = $2, boot_used_at = NULL WHERE id = $1")
            .bind(id)
            .bind(jti)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Mark the sandbox destroyed.
    pub async fn sandbox_destroyed(&self, id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE sandboxes SET state = 'destroyed', destroyed_at = COALESCE(destroyed_at, now()) WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Use a boot token: true exactly once per token, for the current
    /// generation's sandbox.
    /// Whether the boot token `jti` of `generation` is still unused. The
    /// welcome spends it with [`Store::use_boot_token`] once it has all it
    /// needs, so a failure before that leaves it usable.
    pub async fn boot_token_unused(&self, thread_id: Uuid, generation: i64, jti: Uuid) -> StoreResult<bool> {
        Ok(sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM sandboxes
                            WHERE thread_id = $1 AND generation = $2 AND boot_jti = $3
                              AND boot_used_at IS NULL AND destroyed_at IS NULL)",
        )
        .bind(thread_id)
        .bind(generation)
        .bind(jti)
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn use_boot_token(&self, thread_id: Uuid, generation: i64, jti: Uuid) -> StoreResult<bool> {
        let used = sqlx::query(
            "UPDATE sandboxes SET boot_used_at = now(), last_seen_at = now()
             WHERE thread_id = $1 AND generation = $2 AND boot_jti = $3 AND boot_used_at IS NULL
               AND destroyed_at IS NULL",
        )
        .bind(thread_id)
        .bind(generation)
        .bind(jti)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(used == 1)
    }

    /// How a session token stands. A daemon that connects with the pending
    /// token has saved it, so that token becomes the current one here,
    /// before the `welcome` issues the next: it stays valid if the daemon
    /// dies before saving that one.
    pub async fn check_session(
        &self,
        thread_id: Uuid,
        generation: i64,
        jti: Uuid,
    ) -> StoreResult<SessionCheck> {
        let row: Option<Option<Uuid>> = sqlx::query_scalar(
            "UPDATE sandboxes
             SET session_jti = CASE WHEN pending_session_jti = $3 THEN $3 ELSE session_jti END,
                 pending_session_jti = CASE WHEN pending_session_jti = $3 THEN NULL
                                            ELSE pending_session_jti END
             WHERE thread_id = $1 AND generation = $2 AND destroyed_at IS NULL
             RETURNING session_jti",
        )
        .bind(thread_id)
        .bind(generation)
        .bind(jti)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some(current) if current == Some(jti) => SessionCheck::Valid,
            _ => SessionCheck::Revoked,
        })
    }

    /// Record the session token issued in a `welcome`. It replaces any
    /// earlier unconfirmed one, which no daemon has used to connect (one
    /// that did was made current by `check_session`).
    pub async fn session_issued(&self, thread_id: Uuid, generation: i64, jti: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE sandboxes SET pending_session_jti = $3, last_seen_at = now()
             WHERE thread_id = $1 AND generation = $2",
        )
        .bind(thread_id)
        .bind(generation)
        .bind(jti)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The daemon's first `status` confirmed it saved token `jti`: it becomes
    /// the only valid session token, revoking the one used to connect.
    pub async fn session_confirmed(&self, thread_id: Uuid, generation: i64, jti: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE sandboxes SET session_jti = $3, pending_session_jti = NULL, last_seen_at = now()
             WHERE thread_id = $1 AND generation = $2 AND pending_session_jti = $3",
        )
        .bind(thread_id)
        .bind(generation)
        .bind(jti)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The sandbox with this row id.
    pub async fn sandbox_by_id(&self, id: Uuid) -> StoreResult<Option<SandboxRow>> {
        let sql = format!("SELECT {SANDBOX_COLS} FROM sandboxes WHERE id = $1");
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The sandbox with this key, with its thread's state and generation.
    pub async fn sandbox_by_key(&self, key: &str) -> StoreResult<Option<(SandboxRow, String, i64)>> {
        let sql = format!("SELECT {SANDBOX_COLS} FROM sandboxes WHERE key = $1");
        let Some(row): Option<SandboxRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(key)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let thread: Option<(String, i64)> =
            sqlx::query_as("SELECT state, generation FROM threads WHERE id = $1")
                .bind(row.thread_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(thread.map(|(state, generation)| (row, state, generation)))
    }

    /// Live rows whose `create` never returned, written more than `older`
    /// ago, and not the current generation of a `waking` thread.
    pub async fn unconfirmed_sandboxes(&self, older: std::time::Duration) -> StoreResult<Vec<SandboxRow>> {
        let cols = SANDBOX_COLS
            .split(", ")
            .map(|c| format!("s.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {cols} FROM sandboxes s JOIN threads t ON t.id = s.thread_id
             WHERE s.destroyed_at IS NULL AND s.provider_ref = ''
               AND s.created_at < now() - make_interval(secs => $1)
               AND NOT (t.state = 'waking' AND t.generation = s.generation)"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(older.as_secs_f64())
            .fetch_all(&self.pool)
            .await?)
    }

    /// The provider paused the machine.
    pub async fn sandbox_paused(&self, id: Uuid) -> StoreResult<()> {
        sqlx::query("UPDATE sandboxes SET paused_at = COALESCE(paused_at, now()) WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The provider resumed the machine.
    pub async fn sandbox_resumed(&self, id: Uuid) -> StoreResult<()> {
        sqlx::query("UPDATE sandboxes SET paused_at = NULL WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The daemon showed a sign of life.
    pub async fn sandbox_seen(&self, thread_id: Uuid, generation: i64) -> StoreResult<()> {
        sqlx::query("UPDATE sandboxes SET last_seen_at = now() WHERE thread_id = $1 AND generation = $2")
            .bind(thread_id)
            .bind(generation)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
