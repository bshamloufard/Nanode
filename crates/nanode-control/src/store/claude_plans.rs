//! Users' Claude plans (data-model.md, `claude_plans`; decision 0032). A
//! row holds the plan's setup token sealed; sealing and opening are
//! [`crate::model_accounts::claude_plan`]'s.

use chrono::{DateTime, Utc};
use nanode_proto::client::ClaudePlanStatus;
use uuid::Uuid;

use super::{SealedSecret, Store, StoreResult};

/// A Claude plan as stored.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ClaudePlanRow {
    /// `ok`, `limited` or `needs_sign_in`, as last written.
    pub status: String,
    /// When a `limited` plan resets, when Claude Code said.
    pub resets_at: Option<DateTime<Utc>>,
    /// When it was connected.
    pub connected_at: DateTime<Utc>,
    /// The setup token, sealed.
    #[sqlx(flatten)]
    pub sealed: SealedSecret,
}

impl ClaudePlanRow {
    /// Its status and reset time as at `now`: a `limited` plan whose
    /// `resets_at` has passed reads as `ok`, with no reset time.
    pub fn standing(&self, now: DateTime<Utc>) -> (ClaudePlanStatus, Option<DateTime<Utc>>) {
        let status = ClaudePlanStatus::from(self.status.as_str());
        match (&status, self.resets_at) {
            (ClaudePlanStatus::Limited, Some(at)) if at > now => (status, Some(at)),
            // Reset, or with no reset time to wait for: usable again.
            (ClaudePlanStatus::Limited, _) => (ClaudePlanStatus::Ok, None),
            _ => (status, None),
        }
    }
}

const COLUMNS: &str = "status, resets_at, connected_at, ciphertext, nonce, key_version";

impl Store {
    /// The user's Claude plan.
    pub async fn claude_plan(&self, user_id: Uuid) -> StoreResult<Option<ClaudePlanRow>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM claude_plans WHERE user_id = $1"
        )))
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Store a plan's sealed token, replacing the user's plan: `ok`, with
    /// no reset time. Its `connected_at` is kept to the millisecond, as the
    /// wire writes it, since reports name the plan by it.
    pub async fn put_claude_plan(&self, user_id: Uuid, sealed: &SealedSecret) -> StoreResult<ClaudePlanRow> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO claude_plans (user_id, status, resets_at, connected_at, ciphertext, nonce, key_version)
             VALUES ($1, 'ok', NULL, date_trunc('milliseconds', now()), $2, $3, $4)
             ON CONFLICT (user_id) DO UPDATE SET
               status = 'ok', resets_at = NULL, connected_at = date_trunc('milliseconds', now()), ciphertext = excluded.ciphertext,
               nonce = excluded.nonce, key_version = excluded.key_version, updated_at = now()
             RETURNING {COLUMNS}"
        )))
        .bind(user_id)
        .bind(&sealed.ciphertext)
        .bind(&sealed.nonce)
        .bind(sealed.key_version)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Forget the user's plan. `true` when there was one.
    pub async fn delete_claude_plan(&self, user_id: Uuid) -> StoreResult<bool> {
        let n = sqlx::query("DELETE FROM claude_plans WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(n == 1)
    }

    /// Set the status and reset time of the plan connected at
    /// `connected_at`, as Claude Code reported them. `None` when the user
    /// has no plan, or a newer one.
    pub async fn set_claude_plan_status(
        &self,
        user_id: Uuid,
        connected_at: DateTime<Utc>,
        status: &ClaudePlanStatus,
        resets_at: Option<DateTime<Utc>>,
    ) -> StoreResult<Option<ClaudePlanRow>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE claude_plans SET status = $3, resets_at = $4, updated_at = now()
             WHERE user_id = $1 AND connected_at = $2
             RETURNING {COLUMNS}"
        )))
        .bind(user_id)
        .bind(connected_at)
        .bind(status.as_str())
        .bind(resets_at)
        .fetch_optional(&self.pool)
        .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(status: &str, resets_at: Option<DateTime<Utc>>) -> ClaudePlanRow {
        ClaudePlanRow {
            status: status.to_owned(),
            resets_at,
            connected_at: Utc::now(),
            sealed: SealedSecret {
                ciphertext: vec![0; 17],
                nonce: vec![0; 12],
                key_version: 1,
            },
        }
    }

    #[test]
    fn a_limit_that_has_reset_reads_ok() {
        let now = Utc::now();
        let later = now + chrono::Duration::hours(1);
        let earlier = now - chrono::Duration::seconds(1);
        assert_eq!(
            row("limited", Some(later)).standing(now),
            (ClaudePlanStatus::Limited, Some(later))
        );
        assert_eq!(
            row("limited", Some(earlier)).standing(now),
            (ClaudePlanStatus::Ok, None)
        );
        // No reset time to wait for: as the daemon reads it, usable.
        assert_eq!(row("limited", None).standing(now), (ClaudePlanStatus::Ok, None));
        assert_eq!(
            row("needs_sign_in", Some(later)).standing(now),
            (ClaudePlanStatus::NeedsSignIn, None)
        );
        assert_eq!(row("ok", None).standing(now), (ClaudePlanStatus::Ok, None));
    }
}
