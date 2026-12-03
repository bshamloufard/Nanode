//! `webhook_deliveries`: each delivery acts once, and what it still has to
//! do after the answer (`work`) survives a restart (webhooks.md).
//!
//! The source is always `github` in version 1.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Store, StoreError, StoreResult};

/// The `source` of GitHub's deliveries.
pub const GITHUB: &str = "github";

/// How many times the scheduler takes up a delivery's work before giving up.
pub const MAX_TRIES: i64 = 10;

/// A completed workflow run, as read from a `workflow_run` delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiRun {
    /// `installation.id`.
    pub installation_id: i64,
    /// `repository.full_name`.
    pub repo_full_name: String,
    /// `workflow_run.head_branch`.
    pub branch: String,
    /// `workflow_run.head_sha`.
    pub head_sha: String,
    /// `workflow_run.id`.
    pub run_id: u64,
    /// `workflow_run.run_attempt`.
    pub run_attempt: u64,
    /// `workflow_run.name`, as sent.
    pub workflow: String,
    /// `workflow_run.html_url`, as sent.
    pub run_url: String,
}

/// A failing run's work left for after the answer (`webhook_deliveries.work`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiWork {
    /// The run.
    pub run: CiRun,
    /// The threads whose watch it concerns and that are not done yet.
    pub threads: Vec<Uuid>,
    /// How many times the tick took it up.
    #[serde(default)]
    pub tries: i64,
}

/// What a verified delivery asks for (webhooks.md, Events handled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryAction {
    /// Nothing.
    Ignore,
    /// `installation` `deleted`.
    InstallationDeleted {
        /// `installation.id`.
        installation_id: i64,
    },
    /// `installation_repositories` `removed`.
    ReposRemoved {
        /// `installation.id`.
        installation_id: i64,
        /// `repositories_removed[].id`.
        repo_ids: Vec<i64>,
    },
    /// `pull_request` `closed`.
    PullRequestClosed {
        /// `repository.full_name`.
        repo_full_name: String,
        /// `number`.
        number: i64,
    },
    /// `workflow_run` `completed` with `success`.
    CiPassed(CiRun),
    /// `workflow_run` `completed` with `failure`, `timed_out` or
    /// `startup_failure`.
    CiFailed(CiRun),
}

/// What recording a delivery did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// The delivery id was known: nothing was done.
    Duplicate,
    /// Done; nothing left for after the answer.
    Done,
    /// A failing run concerns these threads: the work is stored and must be
    /// done after the answer.
    Work(CiWork),
}

/// Insert a delivery's id. False when it was there already: a delivery
/// that arrives again, or two copies arriving together, act once.
pub(crate) async fn insert_delivery(
    conn: &mut PgConnection,
    delivery_id: &str,
    event: &str,
) -> StoreResult<bool> {
    Ok(sqlx::query(
        "INSERT INTO webhook_deliveries (source, delivery_id, event, processed_at) VALUES ($1, $2, $3, now())
         ON CONFLICT (source, delivery_id) DO NOTHING",
    )
    .bind(GITHUB)
    .bind(delivery_id)
    .bind(event)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1)
}

/// Give the delivery work to do after the answer; it is not processed
/// until the work is done.
pub(crate) async fn set_delivery_work(
    conn: &mut PgConnection,
    delivery_id: &str,
    work: &Value,
) -> StoreResult<()> {
    sqlx::query(
        "UPDATE webhook_deliveries SET work = $3, processed_at = NULL WHERE source = $1 AND delivery_id = $2",
    )
    .bind(GITHUB)
    .bind(delivery_id)
    .bind(work)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Take a thread off the delivery's `work.threads`; the delivery is
/// processed once none is left.
pub(crate) async fn finish_thread_work(
    conn: &mut PgConnection,
    delivery_id: &str,
    thread_id: Uuid,
) -> StoreResult<()> {
    sqlx::query(
        "UPDATE webhook_deliveries
         SET work = jsonb_set(work, '{threads}', coalesce((
               SELECT jsonb_agg(t) FROM jsonb_array_elements(work->'threads') t
               WHERE t <> to_jsonb($3::text)), '[]'::jsonb))
         WHERE source = $1 AND delivery_id = $2 AND work IS NOT NULL",
    )
    .bind(GITHUB)
    .bind(delivery_id)
    .bind(thread_id.to_string())
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE webhook_deliveries SET processed_at = now()
         WHERE source = $1 AND delivery_id = $2 AND processed_at IS NULL
           AND jsonb_array_length(coalesce(work->'threads', '[]'::jsonb)) = 0",
    )
    .bind(GITHUB)
    .bind(delivery_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

impl Store {
    /// Insert the delivery's id and, in the same transaction, do what it
    /// asks that needs no call to GitHub. A failing run's threads are found
    /// here and stored as the delivery's work.
    pub async fn record_delivery(
        &self,
        delivery_id: &str,
        event: &str,
        action: &DeliveryAction,
    ) -> StoreResult<Recorded> {
        let mut tx = self.pool.begin().await?;
        if !insert_delivery(&mut tx, delivery_id, event).await? {
            return Ok(Recorded::Duplicate);
        }
        let mut recorded = Recorded::Done;
        match action {
            DeliveryAction::Ignore => {}
            DeliveryAction::InstallationDeleted { installation_id } => {
                super::installations::delete_installation(&mut tx, *installation_id).await?;
            }
            DeliveryAction::ReposRemoved {
                installation_id,
                repo_ids,
            } => {
                super::installations::delete_installation_repos(&mut tx, *installation_id, repo_ids).await?;
            }
            DeliveryAction::PullRequestClosed {
                repo_full_name,
                number,
            } => {
                super::watches::delete_pull_request_watches(&mut tx, repo_full_name, *number).await?;
            }
            DeliveryAction::CiPassed(run) => {
                let watches = super::watches::watches_for_run(
                    &mut tx,
                    &run.repo_full_name,
                    &run.branch,
                    &run.head_sha,
                    run.installation_id,
                )
                .await?;
                super::watches::ci_passed(&mut tx, &watches).await?;
            }
            DeliveryAction::CiFailed(run) => {
                let watches = super::watches::watches_for_run(
                    &mut tx,
                    &run.repo_full_name,
                    &run.branch,
                    &run.head_sha,
                    run.installation_id,
                )
                .await?;
                let mut threads: Vec<Uuid> = watches.iter().map(|w| w.thread_id).collect();
                threads.dedup();
                if !threads.is_empty() {
                    let work = CiWork {
                        run: run.clone(),
                        threads,
                        tries: 0,
                    };
                    let value = serde_json::to_value(&work)
                        .map_err(|e| StoreError::Corrupt(format!("delivery work: {e}")))?;
                    set_delivery_work(&mut tx, delivery_id, &value).await?;
                    recorded = Recorded::Work(work);
                }
            }
        }
        tx.commit().await?;
        Ok(recorded)
    }

    /// Take a thread off the delivery's work without acting on it.
    pub async fn finish_delivery_thread(&self, delivery_id: &str, thread_id: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        finish_thread_work(&mut tx, delivery_id, thread_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// When the oldest delivery with work undone was received (or leased).
    pub async fn oldest_pending_delivery(&self) -> StoreResult<Option<DateTime<Utc>>> {
        Ok(sqlx::query_scalar(
            "SELECT min(received_at) FROM webhook_deliveries
             WHERE source = $1 AND work IS NOT NULL AND processed_at IS NULL",
        )
        .bind(GITHUB)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The delivery's work, while it is not processed.
    pub async fn delivery_work(&self, delivery_id: &str) -> StoreResult<Option<Value>> {
        Ok(sqlx::query_scalar(
            "SELECT work FROM webhook_deliveries
             WHERE source = $1 AND delivery_id = $2 AND processed_at IS NULL AND work IS NOT NULL",
        )
        .bind(GITHUB)
        .bind(delivery_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Mark the delivery processed.
    pub async fn finish_delivery(&self, delivery_id: &str) -> StoreResult<()> {
        sqlx::query(
            "UPDATE webhook_deliveries SET processed_at = now()
             WHERE source = $1 AND delivery_id = $2 AND processed_at IS NULL",
        )
        .bind(GITHUB)
        .bind(delivery_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Take up deliveries whose work was left unprocessed for longer than
    /// `age`: each is leased by moving its `received_at` to now (so neither
    /// the next tick nor another process takes it within `age`) and its
    /// `work.tries` is counted. Past [`MAX_TRIES`] the work is given up.
    pub async fn take_stale_deliveries(
        &self,
        age: Duration,
        limit: i64,
    ) -> StoreResult<Vec<(String, Value)>> {
        let secs = i64::try_from(age.as_secs()).unwrap_or(i64::MAX);
        let rows: Vec<(String, Value, bool)> = sqlx::query_as(
            "UPDATE webhook_deliveries d
             SET received_at = now(),
                 work = jsonb_set(d.work, '{tries}', to_jsonb(coalesce((d.work->>'tries')::bigint, 0) + 1)),
                 processed_at = CASE WHEN coalesce((d.work->>'tries')::bigint, 0) + 1 > $4 THEN now() END
             FROM (SELECT source, delivery_id FROM webhook_deliveries
                   WHERE source = $1 AND work IS NOT NULL AND processed_at IS NULL
                     AND received_at < now() - make_interval(secs => $2)
                   ORDER BY received_at LIMIT $3
                   FOR UPDATE SKIP LOCKED) stale
             WHERE d.source = stale.source AND d.delivery_id = stale.delivery_id
             RETURNING d.delivery_id, d.work, d.processed_at IS NULL AS live",
        )
        .bind(GITHUB)
        .bind(secs as f64)
        .bind(limit)
        .bind(MAX_TRIES)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, work, live)| {
                if !live {
                    tracing::warn!(delivery_id = %id, "webhook: work given up after {MAX_TRIES} tries");
                }
                live.then_some((id, work))
            })
            .collect())
    }

    /// Delete deliveries older than seven days (the sweep).
    pub async fn sweep_deliveries(&self) -> StoreResult<u64> {
        Ok(sqlx::query(
            "DELETE FROM webhook_deliveries WHERE received_at < now() - interval '7 days'
               AND (processed_at IS NOT NULL OR work IS NULL)",
        )
        .execute(&self.pool)
        .await?
        .rows_affected())
    }
}
