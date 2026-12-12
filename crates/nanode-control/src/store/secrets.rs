//! The user's secrets (data-model.md, `user_secrets`). Rows hold only
//! ciphertext; sealing and opening are [`crate::secrets`]'s.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{Store, StoreResult};

/// A value as stored: AES-256-GCM ciphertext with its tag, the nonce, and
/// the version of the key that sealed it.
#[derive(Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SealedSecret {
    /// The ciphertext followed by the 16-byte tag.
    pub ciphertext: Vec<u8>,
    /// The 12-byte nonce made for this write.
    pub nonce: Vec<u8>,
    /// The key it was sealed under.
    pub key_version: i32,
}

impl std::fmt::Debug for SealedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedSecret")
            .field("bytes", &self.ciphertext.len())
            .field("key_version", &self.key_version)
            .finish_non_exhaustive()
    }
}

/// One stored secret.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SecretRow {
    /// Its name.
    pub name: String,
    /// Its sealed value.
    #[sqlx(flatten)]
    pub sealed: SealedSecret,
}

/// What [`Store::put_secret`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutSecretOutcome {
    /// Made or replaced, or already held. `changed` is false when the name
    /// already held this value: it was then written again only if it was
    /// sealed under an older key.
    Stored {
        /// Whether the value differs from what the name held before.
        changed: bool,
    },
    /// The user already has the most secrets allowed, and this is a new
    /// name.
    TooMany,
    /// With this value the user's values together would pass the most
    /// bytes allowed.
    TooLarge,
}

/// The bytes of AES-GCM's tag at the end of each ciphertext: a value is
/// that much shorter than its ciphertext.
const TAG_BYTES: i64 = 16;

impl Store {
    /// The user's secret names and when each was set, by name.
    pub async fn secret_names(&self, user_id: Uuid) -> StoreResult<Vec<(String, DateTime<Utc>)>> {
        Ok(
            sqlx::query_as("SELECT name, updated_at FROM user_secrets WHERE user_id = $1 ORDER BY name")
                .bind(user_id)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// The user's secrets as stored, by name.
    pub async fn sealed_secrets(&self, user_id: Uuid) -> StoreResult<Vec<SecretRow>> {
        Ok(sqlx::query_as(
            "SELECT name, ciphertext, nonce, key_version FROM user_secrets WHERE user_id = $1 ORDER BY name",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Every user's secrets as stored, `limit` at a time, by user and name,
    /// after `after` (a user and name from the last page).
    pub async fn sealed_secrets_page(
        &self,
        after: Option<&(Uuid, String)>,
        limit: i64,
    ) -> StoreResult<Vec<(Uuid, SecretRow)>> {
        /// User, name, ciphertext, nonce, key version.
        type Row = (Uuid, String, Vec<u8>, Vec<u8>, i32);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT user_id, name, ciphertext, nonce, key_version FROM user_secrets
             WHERE $1::uuid IS NULL OR (user_id, name) > ($1, $2)
             ORDER BY user_id, name LIMIT $3",
        )
        .bind(after.map(|a| a.0))
        .bind(after.map(|a| a.1.as_str()))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(user, name, ciphertext, nonce, key_version)| {
                (
                    user,
                    SecretRow {
                        name,
                        sealed: SealedSecret {
                            ciphertext,
                            nonce,
                            key_version,
                        },
                    },
                )
            })
            .collect())
    }

    /// Make or replace a secret. A new name is refused once the user has
    /// `max` secrets, and any value that would bring the user's values
    /// together past `max_bytes` (a replaced value no longer counts). The
    /// user's settings row is locked for the count, so two writes at once
    /// cannot both take the last place.
    ///
    /// `same` says whether the value held under the name is the one being
    /// written; it is asked under that lock, so a concurrent write cannot
    /// come between the comparison and the write.
    pub async fn put_secret(
        &self,
        user_id: Uuid,
        name: &str,
        sealed: &SealedSecret,
        max: i64,
        max_bytes: i64,
        same: impl FnOnce(&SealedSecret) -> bool,
    ) -> StoreResult<PutSecretOutcome> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT 1 FROM user_settings WHERE user_id = $1 FOR NO KEY UPDATE")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        let held: Option<SealedSecret> = sqlx::query_as(
            "SELECT ciphertext, nonce, key_version FROM user_secrets WHERE user_id = $1 AND name = $2",
        )
        .bind(user_id)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?;
        let changed = !held.as_ref().is_some_and(same);
        if !changed && held.as_ref().is_some_and(|h| h.key_version == sealed.key_version) {
            return Ok(PutSecretOutcome::Stored { changed: false });
        }
        let (count, others): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM user_secrets WHERE user_id = $1),
                    (SELECT coalesce(sum(octet_length(ciphertext) - $3), 0)::bigint
                     FROM user_secrets WHERE user_id = $1 AND name <> $2)",
        )
        .bind(user_id)
        .bind(name)
        .bind(TAG_BYTES)
        .fetch_one(&mut *tx)
        .await?;
        if held.is_none() && count >= max {
            return Ok(PutSecretOutcome::TooMany);
        }
        let size = i64::try_from(sealed.ciphertext.len()).unwrap_or(i64::MAX) - TAG_BYTES;
        if others.saturating_add(size) > max_bytes {
            return Ok(PutSecretOutcome::TooLarge);
        }
        sqlx::query(
            "INSERT INTO user_secrets (user_id, name, ciphertext, nonce, key_version, updated_at)
             VALUES ($1, $2, $3, $4, $5, now())
             ON CONFLICT (user_id, name) DO UPDATE SET
               ciphertext = excluded.ciphertext, nonce = excluded.nonce,
               key_version = excluded.key_version, updated_at = excluded.updated_at",
        )
        .bind(user_id)
        .bind(name)
        .bind(&sealed.ciphertext)
        .bind(&sealed.nonce)
        .bind(sealed.key_version)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(PutSecretOutcome::Stored { changed })
    }

    /// Delete a secret. True when one was there.
    pub async fn delete_secret(&self, user_id: Uuid, name: &str) -> StoreResult<bool> {
        Ok(
            sqlx::query("DELETE FROM user_secrets WHERE user_id = $1 AND name = $2")
                .bind(user_id)
                .bind(name)
                .execute(&self.pool)
                .await?
                .rows_affected()
                > 0,
        )
    }

    /// The user's threads whose daemon may be connected (`waking`,
    /// `active`, `pausing`): the ones told when the user's secrets change.
    pub async fn running_threads_of(&self, user_id: Uuid) -> StoreResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM threads WHERE user_id = $1 AND state IN ('waking', 'active', 'pausing')",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The user's threads run by `harness` whose daemon may be connected:
    /// the ones told when the user's Claude plan changes.
    pub async fn running_threads_with(
        &self,
        user_id: Uuid,
        harness: &nanode_proto::Harness,
    ) -> StoreResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM threads
             WHERE user_id = $1 AND harness = $2 AND state IN ('waking', 'active', 'pausing')",
        )
        .bind(user_id)
        .bind(harness.as_str())
        .fetch_all(&self.pool)
        .await?)
    }
}
