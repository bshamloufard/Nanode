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
    /// The row's `updated_at` as read. A dead-token answer removes the
    /// token only while the row still has this value
    /// ([`Store::drop_device_token`]).
    pub updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct PushDeviceRow {
    device_id: Uuid,
    apns_token: String,
    environment: Option<String>,
    bundle_id: Option<String>,
    updated_at: DateTime<Utc>,
}

/// Attempts at a registration that races another one for the same token.
const PUT_ATTEMPTS: usize = 3;

impl Store {
    /// Register `token` for `(user_id, device_id)`: take it from any other
    /// device row first, of any user, then upsert this one. Returns `false`,
    /// changing nothing, when the user already has `max_devices` other
    /// devices with a token; registering a device again is always allowed.
    pub async fn put_device(
        &self,
        user_id: Uuid,
        device_id: Uuid,
        token: &str,
        environment: &str,
        bundle_id: &str,
        max_devices: u32,
    ) -> StoreResult<bool> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self
                .put_device_once(user_id, device_id, token, environment, bundle_id, max_devices)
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
        max_devices: u32,
    ) -> StoreResult<bool> {
        let mut tx = self.pool.begin().await?;
        // One registration of a user at a time, so two new devices at once
        // cannot both pass the count below. `FOR NO KEY UPDATE` does not
        // wait for the `FOR KEY SHARE` the meters take on the same row.
        sqlx::query("SELECT 1 FROM auth.users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE devices SET apns_token = NULL, updated_at = now()
             WHERE apns_token = $3 AND NOT (user_id = $1 AND device_id = $2)",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(token)
        .execute(&mut *tx)
        .await?;
        // Counted after the move above: a token this user registers again
        // under a new device id frees the row it leaves.
        let others: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM devices
             WHERE user_id = $1 AND device_id <> $2
               AND apns_token IS NOT NULL AND disabled_at IS NULL",
        )
        .bind(user_id)
        .bind(device_id)
        .fetch_one(&mut *tx)
        .await?;
        if others >= i64::from(max_devices) {
            return Ok(false);
        }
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
        Ok(true)
    }

    /// Forget a device of `user_id` and the Live Activity it shows. No
    /// effect when there is none.
    pub async fn delete_device(&self, user_id: Uuid, device_id: Uuid) -> StoreResult<()> {
        sqlx::query("DELETE FROM devices WHERE user_id = $1 AND device_id = $2")
            .bind(user_id)
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        self.delete_live_activity(user_id, device_id, None).await
    }

    /// The user's devices that have a token and are not disabled.
    pub async fn push_devices(&self, user_id: Uuid) -> StoreResult<Vec<PushDevice>> {
        let rows: Vec<PushDeviceRow> = sqlx::query_as(
            "SELECT device_id, apns_token, environment, bundle_id, updated_at FROM devices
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
                updated_at: r.updated_at,
            })
            .collect())
    }

    /// Remove the token from `device`, as APNs asked about a push sent to
    /// it: only while the row is exactly as it was read for that send (same
    /// token, environment, bundle id and `updated_at`), so a device that
    /// registered again while the send was in flight keeps its row; and,
    /// when APNs gave the moment it found the token invalid, only if the
    /// row is not newer than that. Returns whether a row changed.
    pub async fn drop_device_token(
        &self,
        user_id: Uuid,
        device: &PushDevice,
        invalid_since: Option<DateTime<Utc>>,
    ) -> StoreResult<bool> {
        let done = sqlx::query(
            "UPDATE devices SET apns_token = NULL, updated_at = now()
             WHERE user_id = $1 AND device_id = $2 AND apns_token = $3
               AND COALESCE(environment, 'production') = $4
               AND COALESCE(bundle_id, '') = $5
               AND updated_at = $6
               AND ($7::timestamptz IS NULL OR updated_at <= $7)",
        )
        .bind(user_id)
        .bind(device.device_id)
        .bind(device.apns_token.expose())
        .bind(&device.environment)
        .bind(&device.bundle_id)
        .bind(device.updated_at)
        .bind(invalid_since)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }
}
