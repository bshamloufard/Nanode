//! `user_settings`: one row per user, created on first sight.

use nanode_proto::client::{Notify, Settings};
use serde_json::Value;
use uuid::Uuid;

use super::lifecycle::lock_user;
use super::{Store, StoreResult};

/// A `user_settings` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SettingsRow {
    /// The user.
    pub user_id: Uuid,
    /// Seconds.
    pub idle_to_warm_secs: i32,
    /// Seconds.
    pub warm_to_cold_secs: i32,
    /// Threads awake at once.
    pub max_active_threads: i32,
    /// Seconds.
    pub max_turn_secs: i32,
    /// Micro-dollars; 0 is none.
    pub thread_budget_usd_micros: i64,
    /// Micro-dollars; 0 is none.
    pub monthly_budget_usd_micros: i64,
    /// Null: the server's default.
    pub default_model: Option<String>,
    /// `{turn_done, needs_input, artifact}`.
    pub notify: Value,
}

fn unsigned(v: i32) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

impl SettingsRow {
    /// The client protocol's `Settings`, with `server_default_model` where the
    /// user chose none.
    pub fn to_api(&self, server_default_model: &str) -> Settings {
        Settings {
            idle_to_warm_secs: unsigned(self.idle_to_warm_secs),
            warm_to_cold_secs: unsigned(self.warm_to_cold_secs),
            max_active_threads: u32::try_from(self.max_active_threads).unwrap_or(1),
            max_turn_secs: unsigned(self.max_turn_secs),
            thread_budget_usd_micros: self.thread_budget_usd_micros,
            monthly_budget_usd_micros: self.monthly_budget_usd_micros,
            default_model: self
                .default_model
                .clone()
                .unwrap_or_else(|| server_default_model.to_owned()),
            notify: self.notify(),
        }
    }

    /// Which pushes the user wants; all of the defaults when what is stored
    /// does not read.
    pub fn notify(&self) -> Notify {
        serde_json::from_value(self.notify.clone()).unwrap_or_default()
    }
}

const SETTINGS_COLS: &str = "user_id, idle_to_warm_secs, warm_to_cold_secs, max_active_threads, max_turn_secs, \
     thread_budget_usd_micros, monthly_budget_usd_micros, default_model, notify";

fn clamp_i32(v: u64) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

impl Store {
    /// Create the user's settings row if there is none. With
    /// `create_auth_user` it first creates the `auth.users` row, which only a
    /// plain Postgres without Supabase Auth needs (tests, local runs).
    /// `false` when there is no `auth.users` row for the user (the sign-in
    /// user was deleted, with their account).
    pub async fn ensure_user(&self, user_id: Uuid, create_auth_user: bool) -> StoreResult<bool> {
        if create_auth_user {
            sqlx::query("INSERT INTO auth.users (id) VALUES ($1) ON CONFLICT (id) DO NOTHING")
                .bind(user_id)
                .execute(&self.pool)
                .await?;
        }
        let inserted =
            sqlx::query("INSERT INTO user_settings (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING")
                .bind(user_id)
                .execute(&self.pool)
                .await;
        match inserted {
            Ok(_) => Ok(true),
            Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// The user's settings row.
    pub async fn settings(&self, user_id: Uuid) -> StoreResult<Option<SettingsRow>> {
        let sql = format!("SELECT {SETTINGS_COLS} FROM user_settings WHERE user_id = $1");
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Store settings already checked. `default_model` equal to the server's
    /// default is stored as is, so a later change of the server's default does
    /// not move a user who chose it.
    /// `s.default_model` is not stored: `default_model` is, with `None`
    /// meaning the server's default, whatever it is at the time.
    /// Under the user's lock, as the slot gate is: a start that read the old
    /// `max_active_threads` is committed before this returns, and every
    /// later one reads the new.
    pub async fn put_settings(
        &self,
        user_id: Uuid,
        s: &Settings,
        default_model: Option<&str>,
    ) -> StoreResult<SettingsRow> {
        let notify = serde_json::to_value(&s.notify).unwrap_or(Value::Null);
        let sql = format!(
            "INSERT INTO user_settings (user_id, idle_to_warm_secs, warm_to_cold_secs, max_active_threads,
               max_turn_secs, thread_budget_usd_micros, monthly_budget_usd_micros, default_model, notify,
               updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now())
             ON CONFLICT (user_id) DO UPDATE SET
               idle_to_warm_secs = excluded.idle_to_warm_secs,
               warm_to_cold_secs = excluded.warm_to_cold_secs,
               max_active_threads = excluded.max_active_threads,
               max_turn_secs = excluded.max_turn_secs,
               thread_budget_usd_micros = excluded.thread_budget_usd_micros,
               monthly_budget_usd_micros = excluded.monthly_budget_usd_micros,
               default_model = excluded.default_model,
               notify = excluded.notify,
               updated_at = now()
             RETURNING {SETTINGS_COLS}"
        );
        let mut tx = self.pool.begin().await?;
        lock_user(&mut tx, user_id).await?;
        let row = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .bind(clamp_i32(s.idle_to_warm_secs))
            .bind(clamp_i32(s.warm_to_cold_secs))
            .bind(i32::try_from(s.max_active_threads).unwrap_or(i32::MAX))
            .bind(clamp_i32(s.max_turn_secs))
            .bind(s.thread_budget_usd_micros)
            .bind(s.monthly_budget_usd_micros)
            .bind(default_model)
            .bind(notify)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(row)
    }
}
