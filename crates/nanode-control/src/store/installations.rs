//! `github_installations`: which user each GitHub App installation belongs
//! to. A thread may use a repository only when the installation GitHub
//! reports for it is linked here to the thread's user (data-model.md).

use uuid::Uuid;

use super::{Store, StoreResult};

impl Store {
    /// Whether `installation_id` is linked to `user_id`.
    pub async fn installation_linked(&self, user_id: Uuid, installation_id: u64) -> StoreResult<bool> {
        // GitHub's ids fit in a bigint; one that does not names no row.
        let Ok(id) = i64::try_from(installation_id) else {
            return Ok(false);
        };
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM github_installations WHERE installation_id = $1 AND user_id = $2)",
        )
        .bind(id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Link an installation to a user, replacing any earlier link of the
    /// same installation. Only for the linking flow (phase 6), which first
    /// proves the user controls the installation; nothing else may call it.
    pub async fn link_github_installation(
        &self,
        installation_id: u64,
        user_id: Uuid,
        account_login: &str,
    ) -> StoreResult<()> {
        let id = i64::try_from(installation_id).map_err(|_| {
            super::StoreError::Corrupt(format!("installation id {installation_id} too large"))
        })?;
        sqlx::query(
            "INSERT INTO github_installations (installation_id, user_id, account_login) VALUES ($1, $2, $3)
             ON CONFLICT (installation_id) DO UPDATE SET user_id = excluded.user_id,
               account_login = excluded.account_login",
        )
        .bind(id)
        .bind(user_id)
        .bind(account_login)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
