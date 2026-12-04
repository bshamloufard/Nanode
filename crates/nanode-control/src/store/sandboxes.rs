//! `sandboxes`: one row per machine ever created, written before the
//! provider is called (data-model.md, Rules).

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::usage::lock_owner;
use super::{Store, StoreResult, THREAD_COLS, ThreadRow};
use crate::metering::{billed_spans, span_cost};

/// What happens to a machine when its ledger rows are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// The provider paused it.
    Paused,
    /// The provider resumed it.
    Resumed,
    /// It is gone.
    Destroyed,
    /// The periodic row while it runs.
    Tick,
}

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
    /// Where the ledger's rows for the machine end; `None` while it is not
    /// billed.
    pub metered_at: Option<DateTime<Utc>>,
}

const SANDBOX_COLS: &str = "id, thread_id, generation, key, provider, provider_ref, state, size, created_at, \
     paused_at, destroyed_at, \
     last_seen_at, boot_jti, boot_used_at, session_jti, pending_session_jti, metered_at";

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

    /// Record what `create` returned. The machine is billed from the row's
    /// `created_at`: the provider bills one being created as running.
    pub async fn sandbox_created(&self, id: Uuid, provider: &str, provider_ref: &str) -> StoreResult<()> {
        sqlx::query(
            "UPDATE sandboxes SET provider = $2, provider_ref = $3, state = 'running',
               metered_at = COALESCE(metered_at, created_at)
             WHERE id = $1",
        )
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

    /// Mark the sandbox destroyed; its last ledger row goes with the change.
    pub async fn sandbox_destroyed(&self, id: Uuid) -> StoreResult<()> {
        self.sandbox_change(id, Change::Destroyed, None).await.map(drop)
    }

    /// [`Store::sandbox_destroyed`] at a given time. Returns the thread when
    /// its totals moved.
    pub async fn sandbox_destroyed_at(&self, id: Uuid, at: DateTime<Utc>) -> StoreResult<Option<ThreadRow>> {
        self.sandbox_change(id, Change::Destroyed, Some(at)).await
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

    /// The provider paused the machine; the ledger row for its running time
    /// goes with the change.
    pub async fn sandbox_paused(&self, id: Uuid) -> StoreResult<()> {
        self.sandbox_change(id, Change::Paused, None).await.map(drop)
    }

    /// [`Store::sandbox_paused`] at a given time. Returns the thread when
    /// its totals moved.
    pub async fn sandbox_paused_at(&self, id: Uuid, at: DateTime<Utc>) -> StoreResult<Option<ThreadRow>> {
        self.sandbox_change(id, Change::Paused, Some(at)).await
    }

    /// The provider resumed the machine; the ledger row for its paused time
    /// goes with the change.
    pub async fn sandbox_resumed(&self, id: Uuid) -> StoreResult<()> {
        self.sandbox_change(id, Change::Resumed, None).await.map(drop)
    }

    /// [`Store::sandbox_resumed`] at a given time. Returns the thread when
    /// its totals moved.
    pub async fn sandbox_resumed_at(&self, id: Uuid, at: DateTime<Utc>) -> StoreResult<Option<ThreadRow>> {
        self.sandbox_change(id, Change::Resumed, Some(at)).await
    }

    /// The periodic row of a running machine, up to `at`. Returns the
    /// thread when its totals moved.
    pub async fn sandbox_tick_at(&self, id: Uuid, at: DateTime<Utc>) -> StoreResult<Option<ThreadRow>> {
        self.sandbox_change(id, Change::Tick, Some(at)).await
    }

    /// The periodic row of a running machine, up to `at`, or the
    /// database's clock when `None`. Returns the thread when its totals
    /// moved.
    pub async fn sandbox_tick_to(
        &self,
        id: Uuid,
        at: Option<DateTime<Utc>>,
    ) -> StoreResult<Option<ThreadRow>> {
        self.sandbox_change(id, Change::Tick, at).await
    }

    /// Running, billed machines, with where their ledger rows end.
    pub async fn running_sandboxes(&self) -> StoreResult<Vec<(Uuid, DateTime<Utc>)>> {
        Ok(sqlx::query_as(
            "SELECT id, metered_at FROM sandboxes
             WHERE destroyed_at IS NULL AND paused_at IS NULL AND metered_at IS NOT NULL
             ORDER BY metered_at",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Apply `change` to the sandbox and, in the same transaction, write the
    /// ledger rows for its billed time up to then (`at`, or the database's
    /// clock) and add them to the thread's totals. A change the row already
    /// shows does nothing. Locks in the order the data model requires: the
    /// user's row (which the ledger's foreign key needs), then the thread,
    /// then the sandbox.
    async fn sandbox_change(
        &self,
        id: Uuid,
        change: Change,
        at: Option<DateTime<Utc>>,
    ) -> StoreResult<Option<ThreadRow>> {
        let mut tx = self.pool.begin().await?;
        let owner: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT s.thread_id, t.user_id FROM sandboxes s JOIN threads t ON t.id = s.thread_id WHERE s.id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((thread_id, user_id)) = owner else {
            return Ok(None);
        };
        let user_exists = lock_owner(&mut tx, user_id).await?;
        sqlx::query("SELECT 1 FROM threads WHERE id = $1 FOR NO KEY UPDATE")
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
        let sql = format!("SELECT {SANDBOX_COLS} FROM sandboxes WHERE id = $1 FOR UPDATE");
        let Some(row): Option<SandboxRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        let applies = row.destroyed_at.is_none()
            && match change {
                Change::Paused | Change::Tick => row.paused_at.is_none(),
                Change::Resumed => row.paused_at.is_some(),
                Change::Destroyed => true,
            };
        if !applies {
            return Ok(None);
        }
        let now: DateTime<Utc> = match at {
            Some(at) => at,
            None => sqlx::query_scalar("SELECT now()").fetch_one(&mut *tx).await?,
        };
        // Without a user row the ledger cannot hold the rows (the user is
        // being deleted); the change goes ahead unmetered.
        let (spans, metered_to) = match row.metered_at {
            Some(from) if user_exists => billed_spans(from, row.paused_at, now),
            other => (Vec::new(), other.unwrap_or(now)),
        };
        let rates = self.meter().rates().sandbox(&row.provider, &row.size);
        if rates.is_none() && !spans.is_empty() && row.provider != "local" {
            tracing::warn!(provider = %row.provider, size = %row.size, "sandbox meter: no rate for this machine; charged nothing");
        }
        let rates = rates.unwrap_or_default();
        let (mut secs, mut cost) = (0i64, 0i64);
        for span in &spans {
            let per_hour = rates.of(span.state);
            let charge = span_cost(span.secs, per_hour);
            let meta = serde_json::json!({
                "state": span.state.as_str(),
                "provider": row.provider,
                "size": row.size,
                "usd_micros_per_hour": per_hour,
            });
            let written = sqlx::query(
                "INSERT INTO usage_ledger (user_id, thread_id, kind, seconds, cost_usd_micros, ts,
                   sandbox_id, span_from, meta)
                 VALUES ($1, $2, 'sandbox', $3, $4, $5, $6, $7, $8)
                 ON CONFLICT (sandbox_id, span_from) WHERE sandbox_id IS NOT NULL DO NOTHING",
            )
            .bind(user_id)
            .bind(thread_id)
            .bind(span.secs)
            .bind(charge)
            // Dated by its start: a span belongs to the month it was in.
            .bind(span.from)
            .bind(id)
            .bind(span.from)
            .bind(meta)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if written == 1 {
                secs += span.secs;
                cost += charge;
            }
        }
        let metered = row.metered_at.map(|_| metered_to);
        let sql = match change {
            Change::Paused => "UPDATE sandboxes SET paused_at = $2, metered_at = $3 WHERE id = $1",
            Change::Resumed => "UPDATE sandboxes SET paused_at = NULL, metered_at = $3 WHERE id = $1",
            Change::Destroyed => {
                "UPDATE sandboxes SET state = 'destroyed', destroyed_at = $2, metered_at = $3 WHERE id = $1"
            }
            Change::Tick => "UPDATE sandboxes SET metered_at = $3 WHERE id = $1",
        };
        sqlx::query(sql)
            .bind(id)
            .bind(now)
            .bind(metered)
            .execute(&mut *tx)
            .await?;
        let thread = if secs > 0 || cost > 0 {
            let sql = format!(
                "UPDATE threads SET sandbox_secs = sandbox_secs + $2,
                   sandbox_cost_usd_micros = sandbox_cost_usd_micros + $3, rev = rev + 1
                 WHERE id = $1 RETURNING {THREAD_COLS}"
            );
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(thread_id)
                .bind(secs)
                .bind(cost)
                .fetch_optional(&mut *tx)
                .await?
        } else {
            None
        };
        tx.commit().await?;
        Ok(thread)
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
