//! `devices`: a user's client installs and their APNs tokens. A token
//! belongs to one device of one user at a time (client-protocol.md,
//! `PUT /v1/devices/{device_id}`).

use chrono::{DateTime, Utc};
use nanode_proto::Secret;
use uuid::Uuid;

use super::{Store, StoreResult};

/// A device that can be pushed to.
#[derive(Debug, Clone)]
pub struct PushDevice {
    /// The device.
    pub device_id: Uuid,
    /// Its APNs token, lowercase hex.
    pub apns_token: Secret,
    /// `sandbox` or `production`.
    pub environment: String,
    /// The app's bundle id: the push's topic.
    pub bundle_id: String,
}

#[derive(sqlx::FromRow)]
struct PushDeviceRow {
    device_id: Uuid,
    apns_token: String,
    environment: Option<String>,
    bundle_id: Option<String>,
}

/// Attempts at a registration that races another one for the same token.
const PUT_ATTEMPTS: usize = 3;

impl Store {
    /// Register `token` for `(user_id, device_id)`: take it from any other
    /// device row first, of any user, then upsert this one.
    pub async fn put_device(
        &self,
        user_id: Uuid,
        device_id: Uuid,
        token: &str,
        environment: &str,
        bundle_id: &str,
    ) -> StoreResult<()> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self
                .put_device_once(user_id, device_id, token, environment, bundle_id)
                .await
            {
                // A simultaneous registration of the same token for another
                // device committed between our two statements.
                Err(super::StoreError::Db(e))
                    if attempt < PUT_ATTEMPTS
                        && e.as_database_error().is_some_and(|d| d.is_unique_violation()) => {}
                other => return other,
            }
        }
    }

    async fn put_device_once(
        &self,
        user_id: Uuid,
        device_id: Uuid,
        token: &str,
        environment: &str,
        bundle_id: &str,
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE devices SET apns_token = NULL, updated_at = now()
             WHERE apns_token = $3 AND NOT (user_id = $1 AND device_id = $2)",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(token)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO devices (user_id, device_id, apns_token, environment, bundle_id, updated_at)
             VALUES ($1, $2, $3, $4, $5, now())
             ON CONFLICT (user_id, device_id) DO UPDATE SET
               apns_token = excluded.apns_token,
               environment = excluded.environment,
               bundle_id = excluded.bundle_id,
               updated_at = now(),
               disabled_at = NULL",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(token)
        .bind(environment)
        .bind(bundle_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Forget a device of `user_id`. No effect when there is none.
    pub async fn delete_device(&self, user_id: Uuid, device_id: Uuid) -> StoreResult<()> {
        sqlx::query("DELETE FROM devices WHERE user_id = $1 AND device_id = $2")
            .bind(user_id)
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The user's devices that have a token and are not disabled.
    pub async fn push_devices(&self, user_id: Uuid) -> StoreResult<Vec<PushDevice>> {
        let rows: Vec<PushDeviceRow> = sqlx::query_as(
            "SELECT device_id, apns_token, environment, bundle_id FROM devices
             WHERE user_id = $1 AND apns_token IS NOT NULL AND disabled_at IS NULL
             ORDER BY device_id",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| PushDevice {
                device_id: r.device_id,
                apns_token: Secret::new(r.apns_token),
                environment: r.environment.unwrap_or_else(|| "production".to_owned()),
                bundle_id: r.bundle_id.unwrap_or_default(),
            })
            .collect())
    }

    /// Remove `token` from the device, as APNs asked: only while the device
    /// still holds that token, and, when APNs gave the moment it found the
    /// token invalid, only if the device has not registered since. Returns
    /// whether a row changed.
    pub async fn drop_device_token(
        &self,
        user_id: Uuid,
        device_id: Uuid,
        token: &str,
        invalid_since: Option<DateTime<Utc>>,
    ) -> StoreResult<bool> {
        let done = sqlx::query(
            "UPDATE devices SET apns_token = NULL, updated_at = now()
             WHERE user_id = $1 AND device_id = $2 AND apns_token = $3
               AND ($4::timestamptz IS NULL OR updated_at <= $4)",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(token)
        .bind(invalid_since)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }
}
