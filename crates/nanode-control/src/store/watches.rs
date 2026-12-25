//! `thread_watches`: the branches a thread cares about (webhooks.md,
//! Watches), and what a CI run on one of them does to the thread.

use chrono::{DateTime, Utc};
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
    /// The count reached 4: a notice was appended and nothing wakes.
    Noticed,
    /// Nothing: the count is past 4 (the notice was given), the branch
    /// moved on, the trigger was appended before, or the thread is
    /// `failed`, being deleted or gone.
    Nothing,
}

/// The repository `$2` as GitHub spells it in the linked set of thread
/// `$1`'s user, else as given: a watch is stored under that spelling, so
/// one repository named in two cases makes one watch.
const LINKED_NAME: &str = "coalesce(
    (SELECT r.full_name FROM github_installation_repos r JOIN threads t ON t.user_id = r.user_id
     WHERE t.id = $1 AND lower(r.full_name) = lower($2) ORDER BY r.installation_id LIMIT 1),
    $2)";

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
/// through `installation_id` (webhooks.md, CI runs). An archived thread is
/// left out. Whether the user may still push is for the caller to ask
/// GitHub.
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
           AND t.state NOT IN ('failed', 'deleting') AND t.archived_at IS NULL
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

impl Store {
    /// Record the branches a push through the git proxy updated, in one
    /// transaction: a `git.pushed` event per branch, as the proxy saw the
    /// update (events.md), and one watch per branch, at the pushed commit;
    /// a deleted branch loses its watch. `answered_at` is when GitHub
    /// answered the push: a watch already set by a push answered later is
    /// left as it is, so records arriving out of order cannot move it back.
    /// Returns the events committed; none when the thread is gone.
    pub async fn record_pushed_branches(
        &self,
        thread_id: Uuid,
        repo_full_name: &str,
        pushed: &[PushedBranch],
        answered_at: DateTime<Utc>,
    ) -> StoreResult<Committed> {
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        for p in pushed {
            let event = NewEvent::control(
                None,
                &EventData::GitPushed(nanode_proto::events::GitPushed {
                    repo: repo_full_name.to_owned(),
                    git_ref: format!("refs/heads/{}", p.branch),
                    old_sha: p.old_sha.clone(),
                    new_sha: p.new_sha.clone(),
                    approval_id: p.approval_id,
                }),
            )?;
            match super::events::append(&mut tx, thread_id, event).await? {
                Some((stored, thread)) => committed.push(stored, thread),
                // The thread is gone: nothing to record.
                None => return Ok(Committed::none()),
            }
        }
        for p in pushed {
            match &p.head_sha {
                Some(sha) => {
                    let sql = format!(
                        "INSERT INTO thread_watches (thread_id, repo_full_name, branch, head_sha, head_at)
                         SELECT $1, {LINKED_NAME}, $3, $4, $5 WHERE EXISTS (SELECT 1 FROM threads WHERE id = $1)
                         ON CONFLICT (thread_id, repo_full_name, branch)
                         DO UPDATE SET head_sha = excluded.head_sha, head_at = excluded.head_at,
                           updated_at = now()
                         WHERE thread_watches.head_at IS NULL OR thread_watches.head_at < excluded.head_at"
                    );
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .bind(thread_id)
                        .bind(repo_full_name)
                        .bind(&p.branch)
                        .bind(sha)
                        .bind(answered_at)
                        .execute(&mut *tx)
                        .await?;
                }
                None => {
                    sqlx::query(
                        "DELETE FROM thread_watches
                         WHERE thread_id = $1 AND lower(repo_full_name) = lower($2) AND branch = $3
                           AND (head_at IS NULL OR head_at < $4)",
                    )
                    .bind(thread_id)
                    .bind(repo_full_name)
                    .bind(&p.branch)
                    .bind(answered_at)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        trim(&mut tx, thread_id).await?;
        tx.commit().await?;
        Ok(committed)
    }

    /// Record the pull request `pr.open` opened for the thread's `branch`,
    /// making the watch if the branch has none yet (pushed before watches were kept).
    pub async fn record_pull_request(
        &self,
        thread_id: Uuid,
        repo_full_name: &str,
        branch: &str,
        number: i64,
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "INSERT INTO thread_watches (thread_id, repo_full_name, branch, pr_number)
             SELECT $1, {LINKED_NAME}, $3, $4 WHERE EXISTS (SELECT 1 FROM threads WHERE id = $1)
             ON CONFLICT (thread_id, repo_full_name, branch)
             DO UPDATE SET pr_number = excluded.pr_number, updated_at = now()"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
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
    /// the watch's failures and append `trigger` (up to three) or `notice`
    /// (the fourth; later ones append nothing); then take the thread off the
    /// delivery's work. The thread must not be `failed`, being deleted or
    /// archived.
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
        let state: Option<(String, bool)> =
            sqlx::query_as("SELECT state, archived_at IS NOT NULL FROM threads WHERE id = $1 FOR UPDATE")
                .bind(watch.thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        let live = state.is_some_and(|(s, archived)| s != "failed" && s != "deleting" && !archived);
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
            // Up to 3 a trigger, the fourth one notice, later ones nothing
            // until the user sends a message.
            let event = match count {
                Some(1..=3) => Some((trigger, CiStep::Triggered)),
                Some(4) => Some((notice, CiStep::Noticed)),
                _ => None,
            };
            if let Some((event, s)) = event {
                append_into(
                    &mut tx,
                    watch.thread_id,
                    NewEvent::control(None, event)?,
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
