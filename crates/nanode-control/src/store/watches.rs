//! `thread_watches`: the branches a thread cares about (webhooks.md,
//! Watches), and what a CI run on one of them does to the thread.

use nanode_proto::EventData;
use sqlx::PgConnection;
use uuid::Uuid;

use super::events::{NewEvent, append_into};
use super::{Committed, Store, StoreResult};
use crate::seams::PushedBranch;

/// The most watches a thread has; making one more deletes the one least
/// recently updated.
pub const MAX_WATCHES: i64 = 20;

/// One watch, as a CI run finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchKey {
    /// The watching thread.
    pub thread_id: Uuid,
    /// `owner/name` as the watch holds it.
    pub repo_full_name: String,
    /// The branch.
    pub branch: String,
    /// The commit the thread pushed last.
    pub head_sha: String,
}

/// What a failing CI run did to one thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiStep {
    /// A trigger was appended (the count is now 1 to 3).
    Triggered,
    /// The count passed 3: a notice was appended and nothing wakes.
    Noticed,
    /// Nothing: the branch moved on, the trigger was appended before, or
    /// the thread is `failed`, being deleted or gone.
    Nothing,
}

/// Keep at most [`MAX_WATCHES`] watches on the thread, dropping the least
/// recently updated.
async fn trim(conn: &mut PgConnection, thread_id: Uuid) -> StoreResult<()> {
    sqlx::query(
        "DELETE FROM thread_watches WHERE thread_id = $1 AND (repo_full_name, branch) IN (
           SELECT repo_full_name, branch FROM thread_watches WHERE thread_id = $1
           ORDER BY updated_at DESC, branch OFFSET $2)",
    )
    .bind(thread_id)
    .bind(MAX_WATCHES)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Set every watch of the thread back to no CI failures in a row: the user
/// sent a message (webhooks.md, CI runs). Called where a message is
/// accepted, in its transaction.
pub(crate) async fn reset_ci_failures(conn: &mut PgConnection, thread_id: Uuid) -> StoreResult<()> {
    sqlx::query("UPDATE thread_watches SET ci_failures = 0 WHERE thread_id = $1 AND ci_failures <> 0")
        .bind(thread_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Delete the watches of a closed pull request.
pub(crate) async fn delete_pull_request_watches(
    conn: &mut PgConnection,
    repo_full_name: &str,
    number: i64,
) -> StoreResult<u64> {
    Ok(
        sqlx::query("DELETE FROM thread_watches WHERE lower(repo_full_name) = lower($1) AND pr_number = $2")
            .bind(repo_full_name)
            .bind(number)
            .execute(&mut *conn)
            .await?
            .rows_affected(),
    )
}

/// The watches a run on `head_sha` of `branch` concerns: the thread pushed
/// exactly that commit, and the thread's user has the repository linked
/// through `installation_id` (webhooks.md, CI runs). Whether the user may
/// still push is for the caller to ask GitHub.
pub(crate) async fn watches_for_run(
    conn: &mut PgConnection,
    repo_full_name: &str,
    branch: &str,
    head_sha: &str,
    installation_id: i64,
) -> StoreResult<Vec<WatchKey>> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT w.thread_id, w.repo_full_name, w.branch, w.head_sha
         FROM thread_watches w
         JOIN threads t ON t.id = w.thread_id
         WHERE lower(w.repo_full_name) = lower($1) AND w.branch = $2 AND w.head_sha = $3
           AND t.state NOT IN ('failed', 'deleting')
           AND EXISTS (
             SELECT 1 FROM github_installation_repos r
             WHERE r.user_id = t.user_id AND r.installation_id = $4
               AND lower(r.full_name) = lower(w.repo_full_name))
         ORDER BY w.thread_id",
    )
    .bind(repo_full_name)
    .bind(branch)
    .bind(head_sha)
    .bind(installation_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(thread_id, repo_full_name, branch, head_sha)| WatchKey {
            thread_id,
            repo_full_name,
            branch,
            head_sha,
        })
        .collect())
}

/// A passing run: the watches it concerns go back to no failures.
pub(crate) async fn ci_passed(conn: &mut PgConnection, watches: &[WatchKey]) -> StoreResult<()> {
    for w in watches {
        sqlx::query(
            "UPDATE thread_watches SET ci_failures = 0
             WHERE thread_id = $1 AND repo_full_name = $2 AND branch = $3 AND head_sha = $4",
        )
        .bind(w.thread_id)
        .bind(&w.repo_full_name)
        .bind(&w.branch)
        .bind(&w.head_sha)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

impl Store {
    /// Record the branches a push through the git proxy updated: one watch
    /// per branch, at the pushed commit; a deleted branch loses its watch.
    pub async fn record_pushed_branches(
        &self,
        thread_id: Uuid,
        repo_full_name: &str,
        pushed: &[PushedBranch],
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        for p in pushed {
            match &p.head_sha {
                Some(sha) => {
                    sqlx::query(
                        "INSERT INTO thread_watches (thread_id, repo_full_name, branch, head_sha)
                         SELECT $1, $2, $3, $4 WHERE EXISTS (SELECT 1 FROM threads WHERE id = $1)
                         ON CONFLICT (thread_id, repo_full_name, branch)
                         DO UPDATE SET head_sha = excluded.head_sha, updated_at = now()",
                    )
                    .bind(thread_id)
                    .bind(repo_full_name)
                    .bind(&p.branch)
                    .bind(sha)
                    .execute(&mut *tx)
                    .await?;
                }
                None => {
                    sqlx::query(
                        "DELETE FROM thread_watches WHERE thread_id = $1 AND repo_full_name = $2 AND branch = $3",
                    )
                    .bind(thread_id)
                    .bind(repo_full_name)
                    .bind(&p.branch)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        trim(&mut tx, thread_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Record the pull request `pr.open` opened for the thread's `branch`,
    /// making the watch if the branch has none yet (pushed before phase 6).
    pub async fn record_pull_request(
        &self,
        thread_id: Uuid,
        repo_full_name: &str,
        branch: &str,
        number: i64,
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO thread_watches (thread_id, repo_full_name, branch, pr_number)
             SELECT $1, $2, $3, $4 WHERE EXISTS (SELECT 1 FROM threads WHERE id = $1)
             ON CONFLICT (thread_id, repo_full_name, branch)
             DO UPDATE SET pr_number = excluded.pr_number, updated_at = now()",
        )
        .bind(thread_id)
        .bind(repo_full_name)
        .bind(branch)
        .bind(number)
        .execute(&mut *tx)
        .await?;
        trim(&mut tx, thread_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// A failing CI run on one watch, in one transaction: unless the
    /// trigger was appended before or the branch has moved on, add one to
    /// the watch's failures in a row and append `trigger` (up to three) or
    /// `notice` (from the fourth on); then take the thread off the
    /// delivery's work. The thread must not be `failed` or being deleted.
    pub async fn apply_ci_failure(
        &self,
        watch: &WatchKey,
        trigger_id: &str,
        trigger: &EventData,
        notice: &EventData,
        delivery_id: &str,
    ) -> StoreResult<(CiStep, Committed)> {
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        let state: Option<String> = sqlx::query_scalar("SELECT state FROM threads WHERE id = $1 FOR UPDATE")
            .bind(watch.thread_id)
            .fetch_optional(&mut *tx)
            .await?;
        let live = state.is_some_and(|s| s != "failed" && s != "deleting");
        let seen: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM events WHERE thread_id = $1 AND type = 'trigger.received'
                              AND data->>'trigger_id' = $2)",
        )
        .bind(watch.thread_id)
        .bind(trigger_id)
        .fetch_one(&mut *tx)
        .await?;
        let mut step = CiStep::Nothing;
        if live && !seen {
            let count: Option<i32> = sqlx::query_scalar(
                "UPDATE thread_watches SET ci_failures = ci_failures + 1
                 WHERE thread_id = $1 AND lower(repo_full_name) = lower($2) AND branch = $3 AND head_sha = $4
                 RETURNING ci_failures",
            )
            .bind(watch.thread_id)
            .bind(&watch.repo_full_name)
            .bind(&watch.branch)
            .bind(&watch.head_sha)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(count) = count {
                let (event, s) = if count <= 3 {
                    (trigger, CiStep::Triggered)
                } else {
                    (notice, CiStep::Noticed)
                };
                append_into(
                    &mut tx,
                    watch.thread_id,
                    &NewEvent::control(None, event)?,
                    &mut committed,
                )
                .await?;
                step = s;
            }
        }
        super::webhooks::finish_thread_work(&mut tx, delivery_id, watch.thread_id).await?;
        tx.commit().await?;
        Ok((step, committed))
    }

    /// The thread's watches as `(repo_full_name, branch, pr_number,
    /// head_sha, ci_failures)`, by branch. For tests and support.
    pub async fn thread_watches(
        &self,
        thread_id: Uuid,
    ) -> StoreResult<Vec<(String, String, Option<i64>, Option<String>, i32)>> {
        Ok(sqlx::query_as(
            "SELECT repo_full_name, branch, pr_number, head_sha, ci_failures FROM thread_watches
             WHERE thread_id = $1 ORDER BY branch",
        )
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?)
    }
}
