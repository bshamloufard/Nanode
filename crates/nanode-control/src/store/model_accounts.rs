//! Users' model accounts and ChatGPT sign-ins (data-model.md,
//! `model_accounts`, `chatgpt_hosts`, `chatgpt_sign_ins`; decisions 0031
//! to 0033). A user has at most one account per provider and kind: an API
//! key, and a plan beside it (a ChatGPT sign-in for OpenAI, a Claude plan's
//! setup token for Anthropic). Rows hold only sealed credentials; sealing,
//! opening and talking to the providers are [`crate::model_accounts`]'s.

use std::future::Future;

use chrono::{DateTime, Utc};
use nanode_proto::client::PlanStatus;
use uuid::Uuid;

use super::{SealedSecret, Store, StoreResult};

/// A model account as stored.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ModelAccountRow {
    /// `anthropic` or `openai`.
    pub provider: String,
    /// `api_key`, `chatgpt` or `claude_plan`.
    pub kind: String,
    /// What a person recognises it by.
    pub label: String,
    /// The ChatGPT plan, when OpenAI said.
    pub plan: Option<String>,
    /// `ok` or `needs_sign_in`; for a plan also `limited`.
    pub status: String,
    /// When a `limited` plan resets.
    pub resets_at: Option<DateTime<Utc>>,
    /// When it was connected.
    pub connected_at: DateTime<Utc>,
    /// The credential, sealed.
    #[sqlx(flatten)]
    pub sealed: SealedSecret,
    /// ChatGPT: the client id the tokens belong to.
    pub client_id: Option<String>,
    /// ChatGPT: when the access token expires.
    pub access_expires_at: Option<DateTime<Utc>>,
    /// ChatGPT: the earliest time OpenAI lets it be refreshed.
    pub refresh_not_before: Option<DateTime<Utc>>,
}

impl ModelAccountRow {
    /// Its status and reset time as at `now`: a `limited` plan whose
    /// `resets_at` has passed reads as `ok`, with no reset time. A key is
    /// `ok` or `needs_sign_in`.
    pub fn standing(&self, now: DateTime<Utc>) -> (PlanStatus, Option<DateTime<Utc>>) {
        let status = PlanStatus::from(self.status.as_str());
        match (&status, self.resets_at) {
            (PlanStatus::Limited, Some(at)) if at > now => (status, Some(at)),
            (PlanStatus::Limited, _) => (PlanStatus::Ok, None),
            _ => (status, None),
        }
    }

    /// Whether the provider has refused it.
    pub fn refused(&self) -> bool {
        self.status == PlanStatus::NeedsSignIn.as_str()
    }
}

/// A model account to store, replacing the user's account of the same
/// provider and kind.
#[derive(Debug, Clone)]
pub struct NewModelAccount<'a> {
    /// `anthropic` or `openai`.
    pub provider: &'a str,
    /// `api_key`, `chatgpt` or `claude_plan`.
    pub kind: &'a str,
    /// What a person recognises it by.
    pub label: &'a str,
    /// The ChatGPT plan, when OpenAI said.
    pub plan: Option<&'a str>,
    /// The credential, sealed.
    pub sealed: SealedSecret,
    /// ChatGPT: the client id the tokens belong to.
    pub client_id: Option<&'a str>,
    /// ChatGPT: when the access token expires.
    pub access_expires_at: Option<DateTime<Utc>>,
    /// ChatGPT: the earliest time it may be refreshed.
    pub refresh_not_before: Option<DateTime<Utc>>,
}

/// What a refresh under the row's lock decided.
#[derive(Debug, Clone)]
pub enum AccountUpdate {
    /// Nothing to write.
    Keep,
    /// New tokens: the credential and its times.
    Tokens {
        /// The credential, sealed.
        sealed: SealedSecret,
        /// When the new access token expires.
        access_expires_at: DateTime<Utc>,
        /// The earliest time it may be refreshed again.
        refresh_not_before: Option<DateTime<Utc>>,
    },
    /// The provider no longer accepts it.
    NeedsSignIn,
}

/// A ChatGPT sign-in waiting for its finish, as [`Store::use_chatgpt_sign_in`]
/// hands it back.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ChatgptSignInRow {
    /// The PKCE verifier, sealed.
    #[sqlx(flatten)]
    pub sealed: SealedSecret,
    /// The OIDC nonce the ID token must carry.
    pub oidc_nonce: String,
    /// The redirect URI the authorization request named.
    pub redirect_uri: String,
    /// The client id the authorization request named.
    pub client_id: String,
}

const COLUMNS: &str = "provider, kind, label, plan, status, resets_at, connected_at, ciphertext, nonce, \
                       key_version, client_id, access_expires_at, refresh_not_before";

impl Store {
    /// The user's model accounts.
    pub async fn model_accounts(&self, user_id: Uuid) -> StoreResult<Vec<ModelAccountRow>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM model_accounts WHERE user_id = $1 ORDER BY provider, kind"
        )))
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The user's account of one provider and kind.
    pub async fn model_account(
        &self,
        user_id: Uuid,
        provider: &str,
        kind: &str,
    ) -> StoreResult<Option<ModelAccountRow>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM model_accounts WHERE user_id = $1 AND provider = $2 AND kind = $3"
        )))
        .bind(user_id)
        .bind(provider)
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Store an account, replacing the user's account of the same provider
    /// and kind: `ok`, not `limited`. The user's other kind is left alone.
    /// `connected_at` is kept to the millisecond, as the wire writes it,
    /// since Claude Code's reports name a plan by it.
    pub async fn put_model_account(
        &self,
        user_id: Uuid,
        a: &NewModelAccount<'_>,
    ) -> StoreResult<ModelAccountRow> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO model_accounts
               (user_id, provider, kind, label, plan, status, resets_at, connected_at, ciphertext, nonce,
                key_version, client_id, access_expires_at, refresh_not_before, updated_at)
             VALUES ($1, $2, $3, $4, $5, 'ok', NULL, date_trunc('milliseconds', now()), $6, $7, $8, $9, $10, $11, now())
             ON CONFLICT (user_id, provider, kind) DO UPDATE SET
               label = excluded.label, plan = excluded.plan, status = 'ok', resets_at = NULL,
               connected_at = date_trunc('milliseconds', now()), ciphertext = excluded.ciphertext, nonce = excluded.nonce,
               key_version = excluded.key_version, client_id = excluded.client_id,
               access_expires_at = excluded.access_expires_at,
               refresh_not_before = excluded.refresh_not_before, updated_at = now()
             RETURNING {COLUMNS}"
        )))
        .bind(user_id)
        .bind(a.provider)
        .bind(a.kind)
        .bind(a.label)
        .bind(a.plan)
        .bind(&a.sealed.ciphertext)
        .bind(&a.sealed.nonce)
        .bind(a.sealed.key_version)
        .bind(a.client_id)
        .bind(a.access_expires_at)
        .bind(a.refresh_not_before)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Forget the user's account of a provider and kind, handing back what
    /// it was.
    pub async fn delete_model_account(
        &self,
        user_id: Uuid,
        provider: &str,
        kind: &str,
    ) -> StoreResult<Option<ModelAccountRow>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "DELETE FROM model_accounts WHERE user_id = $1 AND provider = $2 AND kind = $3 RETURNING {COLUMNS}"
        )))
        .bind(user_id)
        .bind(provider)
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// What Claude Code reported of the user's Claude plan connected at
    /// `connected_at`. `None` when it has been replaced or is gone.
    pub async fn claude_plan_reported(
        &self,
        user_id: Uuid,
        connected_at: DateTime<Utc>,
        status: &PlanStatus,
        resets_at: Option<DateTime<Utc>>,
    ) -> StoreResult<Option<ModelAccountRow>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE model_accounts SET status = $3, resets_at = $4, updated_at = now()
             WHERE user_id = $1 AND provider = 'anthropic' AND kind = 'claude_plan' AND connected_at = $2
             RETURNING {COLUMNS}"
        )))
        .bind(user_id)
        .bind(connected_at)
        .bind(status.as_str())
        .bind(resets_at)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The provider refused the credential sealed with `nonce`: mark the
    /// account `needs_sign_in`, unless it has been replaced since (a new
    /// write has a new nonce). `true` when it was marked.
    pub async fn model_account_refused(
        &self,
        user_id: Uuid,
        provider: &str,
        nonce: &[u8],
    ) -> StoreResult<bool> {
        let n = sqlx::query(
            "UPDATE model_accounts SET status = 'needs_sign_in', resets_at = NULL, updated_at = now()
             WHERE user_id = $1 AND provider = $2 AND nonce = $3 AND status <> 'needs_sign_in'",
        )
        .bind(user_id)
        .bind(provider)
        .bind(nonce)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n == 1)
    }

    /// OpenAI found the ChatGPT plan whose tokens are sealed with `nonce`
    /// used up: mark it `limited` until `resets_at`, unless it has been
    /// replaced or refreshed since, or refused. A later reset already
    /// recorded is kept: two calls can find the plan used up with different
    /// windows (the 5-hour one and the weekly one), and the plan is not
    /// usable until both have passed. `true` when it was marked.
    pub async fn model_plan_limited(
        &self,
        user_id: Uuid,
        provider: &str,
        nonce: &[u8],
        resets_at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        let n = sqlx::query(
            "UPDATE model_accounts SET status = 'limited', updated_at = now(),
                 resets_at = CASE WHEN status = 'limited' AND resets_at > $4 THEN resets_at ELSE $4 END
             WHERE user_id = $1 AND provider = $2 AND nonce = $3 AND kind = 'chatgpt'
               AND status <> 'needs_sign_in'",
        )
        .bind(user_id)
        .bind(provider)
        .bind(nonce)
        .bind(resets_at)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n == 1)
    }

    /// The provider refused the ChatGPT access token sealed with `nonce`:
    /// treat it as expired, so the next call refreshes it, unless it has
    /// been refreshed or replaced since. A refresh that fails then is what
    /// marks the account `needs_sign_in`. `true` when it was marked.
    ///
    /// Any status but `needs_sign_in` qualifies: a `limited` row keeps that
    /// status after its reset passes (only `standing` reads it as usable
    /// again), and its token can lapse like any other.
    pub async fn model_account_token_expired(
        &self,
        user_id: Uuid,
        provider: &str,
        nonce: &[u8],
    ) -> StoreResult<bool> {
        let n = sqlx::query(
            "UPDATE model_accounts SET access_expires_at = now(), refresh_not_before = NULL, updated_at = now()
             WHERE user_id = $1 AND provider = $2 AND nonce = $3 AND status <> 'needs_sign_in' AND kind = 'chatgpt'",
        )
        .bind(user_id)
        .bind(provider)
        .bind(nonce)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n == 1)
    }

    /// Run `f` on the user's account of `provider` and `kind` while
    /// holding its row (`SELECT … FOR UPDATE`), and write what it decides,
    /// so that only one refresh of the account runs at a time: a second
    /// caller waits for the first and then reads what the first wrote.
    /// `None` when the user has no such account.
    pub async fn with_model_account_locked<T, F, Fut>(
        &self,
        user_id: Uuid,
        provider: &str,
        kind: &str,
        f: F,
    ) -> StoreResult<Option<T>>
    where
        F: FnOnce(ModelAccountRow) -> Fut,
        Fut: Future<Output = (AccountUpdate, T)>,
    {
        let mut tx = self.pool.begin().await?;
        let row: Option<ModelAccountRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM model_accounts WHERE user_id = $1 AND provider = $2 AND kind = $3 FOR UPDATE"
        )))
        .bind(user_id)
        .bind(provider)
        .bind(kind)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let (update, out) = f(row).await;
        match update {
            AccountUpdate::Keep => {}
            AccountUpdate::Tokens {
                sealed,
                access_expires_at,
                refresh_not_before,
            } => {
                // The status is left as it is: a plan refreshed while
                // `limited` stays so until it resets.
                sqlx::query(
                    "UPDATE model_accounts SET ciphertext = $3, nonce = $4, key_version = $5,
                       access_expires_at = $6, refresh_not_before = $7, updated_at = now()
                     WHERE user_id = $1 AND provider = $2 AND kind = $8",
                )
                .bind(user_id)
                .bind(provider)
                .bind(&sealed.ciphertext)
                .bind(&sealed.nonce)
                .bind(sealed.key_version)
                .bind(access_expires_at)
                .bind(refresh_not_before)
                .bind(kind)
                .execute(&mut *tx)
                .await?;
            }
            AccountUpdate::NeedsSignIn => {
                sqlx::query(
                    "UPDATE model_accounts SET status = 'needs_sign_in', resets_at = NULL, updated_at = now()
                     WHERE user_id = $1 AND provider = $2 AND kind = $3",
                )
                .bind(user_id)
                .bind(provider)
                .bind(kind)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(Some(out))
    }

    /// The user's ChatGPT host id and the client id OpenAI issued to it, if
    /// any. The host id is made the first time it is asked for, and kept.
    pub async fn chatgpt_host(&self, user_id: Uuid) -> StoreResult<(String, Option<String>)> {
        let made = format!("urn:uuid:{}", Uuid::new_v4());
        sqlx::query(
            "INSERT INTO chatgpt_hosts (user_id, host_id) VALUES ($1, $2) ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(&made)
        .execute(&self.pool)
        .await?;
        Ok(
            sqlx::query_as("SELECT host_id, client_id FROM chatgpt_hosts WHERE user_id = $1")
                .bind(user_id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Keep the client id OpenAI issued to the user's host, for the next
    /// sign-in.
    pub async fn set_chatgpt_client_id(&self, user_id: Uuid, client_id: &str) -> StoreResult<()> {
        sqlx::query("UPDATE chatgpt_hosts SET client_id = $2 WHERE user_id = $1")
            .bind(user_id)
            .bind(client_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Remember a ChatGPT sign-in: its `state` (as SHA-256), its sealed
    /// verifier, nonce, redirect URI and client id, until `expires_at`.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_chatgpt_sign_in(
        &self,
        state_hash: &[u8],
        user_id: Uuid,
        verifier: &SealedSecret,
        oidc_nonce: &str,
        redirect_uri: &str,
        client_id: &str,
        expires_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO chatgpt_sign_ins
               (state_hash, user_id, verifier_ciphertext, verifier_nonce, key_version, oidc_nonce,
                redirect_uri, client_id, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(state_hash)
        .bind(user_id)
        .bind(&verifier.ciphertext)
        .bind(&verifier.nonce)
        .bind(verifier.key_version)
        .bind(oidc_nonce)
        .bind(redirect_uri)
        .bind(client_id)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Use up a sign-in's `state` for `user_id`: what was kept for it, if
    /// the state is this user's, unexpired and unused. One statement, so
    /// two finishes with the same state cannot both have it, and another
    /// user's finish leaves it as it was.
    pub async fn use_chatgpt_sign_in(
        &self,
        state_hash: &[u8],
        user_id: Uuid,
    ) -> StoreResult<Option<ChatgptSignInRow>> {
        Ok(sqlx::query_as(
            "UPDATE chatgpt_sign_ins SET used_at = now()
             WHERE state_hash = $1 AND user_id = $2 AND used_at IS NULL AND expires_at > now()
             RETURNING verifier_ciphertext AS ciphertext, verifier_nonce AS nonce, key_version,
                       oidc_nonce, redirect_uri, client_id",
        )
        .bind(state_hash)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Delete sign-ins an hour past their expiry (the sweep).
    pub async fn sweep_chatgpt_sign_ins(&self) -> StoreResult<u64> {
        Ok(
            sqlx::query("DELETE FROM chatgpt_sign_ins WHERE expires_at < now() - interval '1 hour'")
                .execute(&self.pool)
                .await?
                .rows_affected(),
        )
    }
}
