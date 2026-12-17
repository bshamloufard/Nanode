//! `account_deletions` and the user's own rows (data-model.md, "Deleting an
//! account").

use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::common::{ThreadState, ThreadStateReason};
use sqlx::PgConnection;
use uuid::Uuid;

use super::installations::lock_link;
use super::lifecycle::{ANY_STATE, Move, cas_state, lock_user};
use super::{Committed, Store, StoreResult};

/// The user's rows the request deletes at once, in an order no foreign key
/// objects to. The tick deletes them again, with `user_settings`, for any
/// that appeared since.
const FIRST_ROWS: [&str; 10] = [
    "DELETE FROM user_secrets WHERE user_id = $1",
    "DELETE FROM model_accounts WHERE user_id = $1",
    "DELETE FROM chatgpt_sign_ins WHERE user_id = $1",
    "DELETE FROM chatgpt_hosts WHERE user_id = $1",
    "DELETE FROM github_installation_repos WHERE user_id = $1",
    "DELETE FROM github_installations WHERE user_id = $1",
    "DELETE FROM github_links WHERE user_id = $1",
    "DELETE FROM github_link_attempts WHERE user_id = $1",
    "DELETE FROM devices WHERE user_id = $1",
    "DELETE FROM live_activities WHERE user_id = $1",
];

/// What the tick's step 2 also does once no thread is left, and the last
/// step again.
const LATER_ROWS: [&str; 2] = [
    "DELETE FROM user_settings WHERE user_id = $1",
    "UPDATE usage_ledger SET user_id = NULL WHERE user_id = $1",
];

/// Where a user's account deletion stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountDeletion {
    /// No row.
    None,
    /// Being deleted: a row without `completed_at`.
    Running,
    /// Deleted at this time; the row is kept until the sweep.
    Completed(DateTime<Utc>),
}

impl AccountDeletion {
    /// Whether a token issued at `issued_at` is refused: always while the
    /// deletion runs, and when not issued later than a completed one.
    pub fn refuses(&self, issued_at: Option<DateTime<Utc>>) -> bool {
        match self {
            Self::None => false,
            Self::Running => true,
            Self::Completed(at) => issued_at.is_none_or(|iat| iat <= *at),
        }
    }
}

/// Whether the user's account is being deleted (a row without
/// `completed_at`), inside a transaction that holds the user's lock.
pub(super) async fn account_deleting_in(conn: &mut PgConnection, user_id: Uuid) -> StoreResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM account_deletions WHERE user_id = $1 AND completed_at IS NULL)",
    )
    .bind(user_id)
    .fetch_one(&mut *conn)
    .await?)
}

impl Store {
    /// Whether the user's account is being deleted (not yet completed).
    pub async fn account_deleting(&self, user_id: Uuid) -> StoreResult<bool> {
        let mut conn = self.pool.acquire().await?;
        account_deleting_in(&mut conn, user_id).await
    }

    /// Where the user's account deletion stands.
    pub async fn account_deletion(&self, user_id: Uuid) -> StoreResult<AccountDeletion> {
        let row: Option<Option<DateTime<Utc>>> =
            sqlx::query_scalar("SELECT completed_at FROM account_deletions WHERE user_id = $1")
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(match row {
            None => AccountDeletion::None,
            Some(None) => AccountDeletion::Running,
            Some(Some(at)) => AccountDeletion::Completed(at),
        })
    }

    /// The request's step, in one transaction under the user's lock: the
    /// row (a completed one starts again; a running one is left as it is),
    /// the user's secrets, GitHub link and devices, and every thread of
    /// `threads` (those the caller holds the locks of) that is the user's
    /// and not `deleting` moved to `deleting`. Returns what each move
    /// committed. A thread created since the caller listed them is left to
    /// the tick.
    pub async fn start_account_deletion(
        &self,
        user_id: Uuid,
        threads: &[Uuid],
        deadline: Duration,
    ) -> StoreResult<Vec<(Uuid, Committed)>> {
        let mut tx = self.pool.begin().await?;
        lock_user(&mut tx, user_id).await?;
        sqlx::query(
            "INSERT INTO account_deletions (user_id) VALUES ($1)
             ON CONFLICT (user_id) DO UPDATE SET requested_at = now(), completed_at = NULL
             WHERE account_deletions.completed_at IS NOT NULL",
        )
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        for sql in FIRST_ROWS {
            sqlx::query(sql).bind(user_id).execute(&mut *tx).await?;
        }
        let mut moved = Vec::new();
        let m = Move::new(ANY_STATE, ThreadState::Deleting, ThreadStateReason::Deleted)
            .deadline(deadline)
            .bump();
        for &thread_id in threads {
            let mine: Option<Uuid> =
                sqlx::query_scalar("SELECT user_id FROM threads WHERE id = $1 FOR UPDATE")
                    .bind(thread_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if mine != Some(user_id) {
                continue;
            }
            let mut committed = Committed::none();
            if cas_state(&mut tx, thread_id, &m, &mut committed).await? {
                moved.push((thread_id, committed));
            }
        }
        tx.commit().await?;
        Ok(moved)
    }

    /// Accounts being deleted, the oldest request first.
    pub async fn accounts_being_deleted(&self) -> StoreResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(
            "SELECT user_id FROM account_deletions WHERE completed_at IS NULL ORDER BY requested_at",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// The user's thread ids.
    pub async fn user_thread_ids(&self, user_id: Uuid) -> StoreResult<Vec<Uuid>> {
        Ok(
            sqlx::query_scalar("SELECT id FROM threads WHERE user_id = $1 ORDER BY id")
                .bind(user_id)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// The user's threads that are not yet `deleting`.
    pub async fn threads_to_delete(&self, user_id: Uuid) -> StoreResult<Vec<Uuid>> {
        Ok(
            sqlx::query_scalar("SELECT id FROM threads WHERE user_id = $1 AND state <> 'deleting'")
                .bind(user_id)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Whether the user has a thread left.
    pub async fn has_threads(&self, user_id: Uuid) -> StoreResult<bool> {
        Ok(
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM threads WHERE user_id = $1)")
                .bind(user_id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The tick's step 2, its rows: when the user has no thread left and the
    /// deletion still runs, delete their settings and anything the request
    /// deletes that has appeared since, in one transaction, and keep their
    /// usage rows without their id. `false` when a thread is left, or the
    /// deletion is not running (a pass beside this one completed it, and
    /// the user may have started again). Under the user's lock, which
    /// creating a thread takes too.
    pub async fn delete_user_rows(&self, user_id: Uuid) -> StoreResult<bool> {
        let mut tx = self.pool.begin().await?;
        lock_user(&mut tx, user_id).await?;
        let threads: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM threads WHERE user_id = $1)")
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;
        if threads || !account_deleting_in(&mut tx, user_id).await? {
            tx.rollback().await?;
            return Ok(false);
        }
        for sql in FIRST_ROWS.iter().chain(&LATER_ROWS) {
            sqlx::query(*sql).bind(user_id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Delete the user's `auth.users` row, standing in for Supabase Auth's
    /// own deletion where there is none (`Tunables::create_auth_users`).
    pub async fn delete_auth_user(&self, user_id: Uuid) -> StoreResult<()> {
        sqlx::query("DELETE FROM auth.users WHERE id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The last step, in one transaction under the user's lock: delete once
    /// more every row the request and step 2 delete (a write from another
    /// device that passed its check before the deletion began can land
    /// after them, and without the sign-in provider's admin key nothing
    /// cascades it away), then set `completed_at`. `false`, changing
    /// nothing, when it was not running or a thread is left.
    ///
    /// A GitHub link is written by a transaction that takes its attempt's
    /// row, then [`lock_link`], then writes. Deleting the attempts first
    /// waits for such a transaction that holds its attempt (or makes a
    /// later one find its attempt gone), and taking the link's lock then
    /// waits for one already writing, so the link lands before the deletes
    /// below and not after them.
    pub async fn complete_account_deletion(&self, user_id: Uuid) -> StoreResult<bool> {
        let mut tx = self.pool.begin().await?;
        lock_user(&mut tx, user_id).await?;
        let threads: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM threads WHERE user_id = $1)")
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;
        if threads || !account_deleting_in(&mut tx, user_id).await? {
            tx.rollback().await?;
            return Ok(false);
        }
        sqlx::query("DELETE FROM github_link_attempts WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        lock_link(&mut tx, user_id).await?;
        for sql in FIRST_ROWS.iter().chain(&LATER_ROWS) {
            sqlx::query(*sql).bind(user_id).execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE account_deletions SET completed_at = now() WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Delete rows completed over 7 days ago (the sweep): the longest life
    /// Supabase lets a project give its access tokens, so a token issued
    /// before the deletion finished is dead by the time its row goes.
    pub async fn sweep_account_deletions(&self) -> StoreResult<u64> {
        Ok(
            sqlx::query("DELETE FROM account_deletions WHERE completed_at < now() - interval '7 days'")
                .execute(&self.pool)
                .await?
                .rows_affected(),
        )
    }
}
