//! A user's GitHub link: `github_links`, `github_installations`,
//! `github_installation_repos` and the linking attempts that lead to them
//! (`github_link_attempts`). A thread may use a repository only when it has
//! a row in `github_installation_repos` for the thread's user (data-model.md;
//! the rest of the check is `crate::github::access`).
//!
//! Rows are written only by the linking flow, all of a user's at once
//! ([`Store::finish_github_link`]), and removed by the user, by the user's
//! deletion, and by GitHub's installation webhooks. Writing and removing a
//! user's link take the same lock ([`lock_link`]).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Store, StoreError, StoreResult};

/// What the linking flow read from GitHub as the user. Kept on the attempt
/// (`found`, with the account in its own columns) until the user's client
/// sends the link code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundLink {
    /// GitHub's id of the account that signed in.
    pub github_user_id: i64,
    /// Its login.
    pub github_login: String,
    /// The App's installations the account reaches, each with the
    /// repositories in it the account can push to.
    pub installations: Vec<FoundInstallation>,
}

/// One installation the user reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundInstallation {
    /// GitHub's installation id.
    pub installation_id: i64,
    /// The login of the account it is installed on.
    pub account: String,
    /// The repositories in it the user can push to.
    pub repos: Vec<FoundRepo>,
}

/// One repository the user can push to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundRepo {
    /// GitHub's repository id.
    pub id: i64,
    /// `owner/name`.
    pub full_name: String,
}

/// The GitHub account a user linked.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GitHubLink {
    /// GitHub's id of the account.
    pub github_user_id: i64,
    /// Its login when linked.
    pub github_login: String,
}

/// A repository in a user's set, and the account whose access counts.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LinkedRepo {
    /// The installation it is linked through.
    pub installation_id: i64,
    /// GitHub's id of the account the user linked.
    pub github_user_id: i64,
    /// Its login when linked.
    pub github_login: String,
}

/// An installation a user reaches, with the repositories linked in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedInstallation {
    /// GitHub's installation id.
    pub installation_id: i64,
    /// The account it is installed on.
    pub account_login: String,
    /// The linked repositories' ids.
    pub repo_ids: Vec<i64>,
}

/// Delete the watches of the user's threads (every user's, when `user` is
/// `None`) on repositories the thread's user no longer has in their set,
/// among `names` (lower-case `owner/name`; every repository when `None`).
pub(crate) async fn delete_unlinked_watches(
    conn: &mut PgConnection,
    user: Option<Uuid>,
    names: Option<&[String]>,
) -> StoreResult<u64> {
    Ok(sqlx::query(
        "DELETE FROM thread_watches w USING threads t
         WHERE w.thread_id = t.id
           AND ($1::uuid IS NULL OR t.user_id = $1)
           AND ($2::text[] IS NULL OR lower(w.repo_full_name) = ANY($2))
           AND NOT EXISTS (
             SELECT 1 FROM github_installation_repos r
             WHERE r.user_id = t.user_id AND lower(r.full_name) = lower(w.repo_full_name))",
    )
    .bind(user)
    .bind(names)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// Hold, until the transaction ends, the lock under which a user's link is
/// written or removed, so those run one at a time. An account deletion's
/// last step takes it too (`store/accounts.rs`).
pub(super) async fn lock_link(conn: &mut PgConnection, user_id: Uuid) -> StoreResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(26472, hashtext($1::text))")
        .bind(user_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Write `found` as the user's whole link, replacing what was there, and
/// drop the watches of repositories no longer in the set. One user's
/// replacements run one at a time.
async fn replace_link(conn: &mut PgConnection, user_id: Uuid, found: &FoundLink) -> StoreResult<()> {
    lock_link(conn, user_id).await?;
    // Removing the installations removes their repositories (foreign key).
    sqlx::query("DELETE FROM github_installations WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO github_links (user_id, github_user_id, github_login) VALUES ($1, $2, $3)
         ON CONFLICT (user_id) DO UPDATE SET github_user_id = excluded.github_user_id,
           github_login = excluded.github_login, linked_at = now()",
    )
    .bind(user_id)
    .bind(found.github_user_id)
    .bind(&found.github_login)
    .execute(&mut *conn)
    .await?;
    let ids: Vec<i64> = found.installations.iter().map(|i| i.installation_id).collect();
    let accounts: Vec<String> = found.installations.iter().map(|i| i.account.clone()).collect();
    sqlx::query(
        "INSERT INTO github_installations (installation_id, user_id, account_login)
         SELECT i, $2, a FROM unnest($1::bigint[], $3::text[]) AS x(i, a)
         ON CONFLICT DO NOTHING",
    )
    .bind(&ids)
    .bind(user_id)
    .bind(&accounts)
    .execute(&mut *conn)
    .await?;
    let mut repo_inst = Vec::new();
    let mut repo_ids = Vec::new();
    let mut repo_names = Vec::new();
    for inst in &found.installations {
        for repo in &inst.repos {
            repo_inst.push(inst.installation_id);
            repo_ids.push(repo.id);
            repo_names.push(repo.full_name.clone());
        }
    }
    sqlx::query(
        "INSERT INTO github_installation_repos (user_id, installation_id, repo_id, full_name)
         SELECT $1, i, r, n FROM unnest($2::bigint[], $3::bigint[], $4::text[]) AS x(i, r, n)
         ON CONFLICT DO NOTHING",
    )
    .bind(user_id)
    .bind(&repo_inst)
    .bind(&repo_ids)
    .bind(&repo_names)
    .execute(&mut *conn)
    .await?;
    delete_unlinked_watches(conn, Some(user_id), None).await?;
    Ok(())
}

/// Delete an installation's rows for every user, and the watches of
/// repositories that leaves unlinked (webhooks.md, `installation`
/// `deleted`).
pub(crate) async fn delete_installation(conn: &mut PgConnection, installation_id: i64) -> StoreResult<()> {
    let names: Vec<String> = sqlx::query_scalar(
        "DELETE FROM github_installation_repos WHERE installation_id = $1 RETURNING lower(full_name)",
    )
    .bind(installation_id)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM github_installations WHERE installation_id = $1")
        .bind(installation_id)
        .execute(&mut *conn)
        .await?;
    delete_unlinked_watches(conn, None, Some(&names)).await?;
    Ok(())
}

/// Delete repositories from an installation for every user, with the
/// watches that leaves unlinked (webhooks.md, `installation_repositories`
/// `removed`).
pub(crate) async fn delete_installation_repos(
    conn: &mut PgConnection,
    installation_id: i64,
    repo_ids: &[i64],
) -> StoreResult<()> {
    let names: Vec<String> = sqlx::query_scalar(
        "DELETE FROM github_installation_repos WHERE installation_id = $1 AND repo_id = ANY($2)
         RETURNING lower(full_name)",
    )
    .bind(installation_id)
    .bind(repo_ids)
    .fetch_all(&mut *conn)
    .await?;
    delete_unlinked_watches(conn, None, Some(&names)).await?;
    Ok(())
}

impl Store {
    /// Remember a linking attempt: the `state` it sent to GitHub (as its
    /// SHA-256), whose it is, and until when it may come back.
    pub async fn start_link_attempt(
        &self,
        state_hash: &[u8],
        user_id: Uuid,
        expires_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        sqlx::query("INSERT INTO github_link_attempts (state_hash, user_id, expires_at) VALUES ($1, $2, $3)")
            .bind(state_hash)
            .bind(user_id)
            .bind(expires_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Use up a `state`: the user it was made for, if the state is known,
    /// unexpired and unused. One statement, so two callbacks with the same
    /// state cannot both have it.
    pub async fn use_link_state(&self, state_hash: &[u8]) -> StoreResult<Option<Uuid>> {
        Ok(sqlx::query_scalar(
            "UPDATE github_link_attempts SET used_at = now()
             WHERE state_hash = $1 AND used_at IS NULL AND expires_at > now()
             RETURNING user_id",
        )
        .bind(state_hash)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Keep what GitHub said on the used attempt, with the link code the
    /// page shows (as its SHA-256), until `expires_at`.
    pub async fn record_link_found(
        &self,
        state_hash: &[u8],
        code_hash: &[u8],
        found: &FoundLink,
        expires_at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        let installations = serde_json::to_value(&found.installations)
            .map_err(|e| StoreError::Corrupt(format!("found installations: {e}")))?;
        let n = sqlx::query(
            "UPDATE github_link_attempts
             SET code_hash = $2, github_user_id = $3, github_login = $4, found = $5, expires_at = $6
             WHERE state_hash = $1 AND used_at IS NOT NULL AND found IS NULL",
        )
        .bind(state_hash)
        .bind(code_hash)
        .bind(found.github_user_id)
        .bind(&found.github_login)
        .bind(installations)
        .bind(expires_at)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n == 1)
    }

    /// Use up a link code sent by `user_id` and, in the same transaction,
    /// replace that user's link with what the attempt found. `false` when
    /// the code is unknown, expired, already used, or not from an attempt
    /// of this user; in that last case the code is left as it was.
    pub async fn finish_github_link(&self, user_id: Uuid, code_hash: &[u8]) -> StoreResult<bool> {
        type Found = (Option<i64>, Option<String>, Option<serde_json::Value>);
        let mut tx = self.pool.begin().await?;
        // The row lock makes a second, concurrent use wait and then find
        // the code gone.
        let row: Option<Found> = sqlx::query_as(
            "UPDATE github_link_attempts SET code_hash = NULL
             WHERE code_hash = $1 AND user_id = $2 AND expires_at > now() AND found IS NOT NULL
             RETURNING github_user_id, github_login, found",
        )
        .bind(code_hash)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((Some(github_user_id), Some(github_login), Some(found))) = row else {
            return Ok(false);
        };
        let installations: Vec<FoundInstallation> = serde_json::from_value(found)
            .map_err(|e| StoreError::Corrupt(format!("found installations: {e}")))?;
        let found = FoundLink {
            github_user_id,
            github_login,
            installations,
        };
        replace_link(&mut tx, user_id, &found).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Write `found` as the user's link, as a finished linking does. For
    /// the linking flow and for tests that link without a browser.
    pub async fn replace_github_link(&self, user_id: Uuid, found: &FoundLink) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        replace_link(&mut tx, user_id, found).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Forget the user's GitHub account and repositories, and the watches
    /// of the user's threads (`DELETE /v1/github/link`).
    /// Waits for a link being written for the user, so the unlink comes
    /// after it rather than between its statements.
    pub async fn delete_github_link(&self, user_id: Uuid) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        lock_link(&mut tx, user_id).await?;
        sqlx::query("DELETE FROM github_installations WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM github_links WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        delete_unlinked_watches(&mut tx, Some(user_id), None).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The GitHub account the user linked.
    pub async fn github_link(&self, user_id: Uuid) -> StoreResult<Option<GitHubLink>> {
        Ok(
            sqlx::query_as("SELECT github_user_id, github_login FROM github_links WHERE user_id = $1")
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// The user's row for `owner/name`, compared without regard to case;
    /// `None` too for a user with no account linked.
    pub async fn linked_repo(&self, user_id: Uuid, full_name: &str) -> StoreResult<Option<LinkedRepo>> {
        Ok(sqlx::query_as(
            "SELECT r.installation_id, l.github_user_id, l.github_login
             FROM github_links l JOIN github_installation_repos r ON r.user_id = l.user_id
             WHERE l.user_id = $1 AND lower(r.full_name) = lower($2)
             ORDER BY r.installation_id LIMIT 1",
        )
        .bind(user_id)
        .bind(full_name)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The installations the user reaches, with the repositories linked in
    /// each, by installation id.
    pub async fn linked_installations(&self, user_id: Uuid) -> StoreResult<Vec<LinkedInstallation>> {
        let rows: Vec<(i64, String, Vec<i64>)> = sqlx::query_as(
            "SELECT i.installation_id, i.account_login,
                    coalesce(array_agg(r.repo_id ORDER BY r.repo_id) FILTER (WHERE r.repo_id IS NOT NULL), '{}')
             FROM github_installations i
             LEFT JOIN github_installation_repos r
               ON r.user_id = i.user_id AND r.installation_id = i.installation_id
             WHERE i.user_id = $1
             GROUP BY i.installation_id, i.account_login
             ORDER BY i.installation_id",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(installation_id, account_login, repo_ids)| LinkedInstallation {
                installation_id,
                account_login,
                repo_ids,
            })
            .collect())
    }

    /// Delete linking attempts an hour past their expiry (the sweep).
    pub async fn sweep_link_attempts(&self) -> StoreResult<u64> {
        Ok(
            sqlx::query("DELETE FROM github_link_attempts WHERE expires_at < now() - interval '1 hour'")
                .execute(&self.pool)
                .await?
                .rows_affected(),
        )
    }
}
