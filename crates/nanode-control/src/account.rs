//! Deleting an account: `DELETE /v1/me` (client-protocol.md, Deleting the
//! account) and its steps (data-model.md, Deleting an account), which the
//! reaper carries on (step 9) until they are done.

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::http::request::Parts;
use chrono::Utc;
use nanode_proto::ErrorCode;
use nanode_proto::client::close;
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::objects::ObjectError;
use crate::store::StoreResult;

/// How long a call to Supabase Auth's admin API may take.
const ADMIN_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// How recent a token's `iat` must be for `DELETE /v1/me`.
pub const RECENT_SIGN_IN: Duration = Duration::from_secs(5 * 60);

/// 409 `account_deleting`.
pub(crate) fn account_deleting() -> ApiError {
    ApiError::new(ErrorCode::AccountDeleting, "The account is being deleted.")
}

/// The user a `DELETE /v1/me` is made for. Unlike [`crate::api::User`] it
/// admits a user whose account is being deleted, or was.
pub struct Deleter(AuthUser);

impl axum::extract::FromRequestParts<Core> for Deleter {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, core: &Core) -> Result<Self, ApiError> {
        crate::api::verified_user(parts, core).await.map(Self)
    }
}

/// Whether a token was issued within [`RECENT_SIGN_IN`]. One without `iat`
/// is not.
fn recent(user: &AuthUser) -> bool {
    let window = chrono::Duration::from_std(RECENT_SIGN_IN).unwrap_or_default();
    user.issued_at.is_some_and(|iat| Utc::now() - iat <= window)
}

/// `DELETE /v1/me`: the first step, then 202. Again while the deletion
/// runs, and after it is done (it starts again, on what is left).
pub async fn delete_me(State(core): State<Core>, Deleter(auth): Deleter) -> ApiResult<StatusCode> {
    if !recent(&auth) {
        return Err(ApiError::new(
            ErrorCode::RecentSignInRequired,
            "Sign in again, then delete the account within 5 minutes.",
        ));
    }
    let user = auth.user_id;
    start(&core, user).await?;
    tracing::info!(user_id = %user, "account deletion requested");
    for sink in core.hub.user_sockets(user) {
        sink.close(close::ACCOUNT_DELETING);
    }
    core.forget_user(user);
    carry_soon(&core, user);
    Ok(StatusCode::ACCEPTED)
}

/// The request's step, in one transaction (`Store::start_account_deletion`),
/// holding the locks of the user's threads so their events go out in
/// order. Its own task, so a caller that goes away cannot leave it half
/// published. Each thread moved deletes itself in the background.
async fn start(core: &Core, user: Uuid) -> StoreResult<()> {
    let threads = core.store.user_thread_ids(user).await?;
    let c = core.clone();
    let moved = tokio::spawn(async move {
        // In id order, so two of these cannot wait on each other.
        let mut held = Vec::with_capacity(threads.len());
        for &id in &threads {
            held.push(c.thread_lock(id).lock_owned().await);
        }
        let deadline = c.tunables.archiving_deadline;
        let moved = c.store.start_account_deletion(user, &threads, deadline).await?;
        for (thread_id, committed) in &moved {
            c.publish(*thread_id, committed);
        }
        drop(held);
        StoreResult::Ok(moved)
    })
    .await
    .map_err(|e| crate::store::StoreError::Corrupt(format!("account deletion task: {e}")))??;
    for (thread_id, _) in moved {
        core.delete_soon(thread_id);
    }
    Ok(())
}

/// Carry the deletion on in the background.
pub(crate) fn carry_soon(core: &Core, user: Uuid) {
    let core = core.clone();
    tokio::spawn(async move {
        if let Err(e) = carry(&core, user).await {
            tracing::warn!(user_id = %user, error = %e, "account deletion failed; the reaper carries it on");
        }
    });
}

/// How far a pass of [`carry`] got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carried {
    /// Not being deleted (or no longer).
    NotDeleting,
    /// Threads are still being deleted.
    ThreadsLeft,
    /// Stored objects could not all be deleted yet.
    ObjectsLeft,
    /// The sign-in user could not be deleted yet.
    SignInLeft,
    /// Done: `completed_at` is set.
    Done,
}

/// One pass over the tick's steps, each safe to repeat and to run beside
/// another pass.
pub async fn carry(core: &Core, user: Uuid) -> StoreResult<Carried> {
    if !core.store.account_deleting(user).await? {
        return Ok(Carried::NotDeleting);
    }
    // Sockets the user still has here, when the deletion did not start in
    // this process's `DELETE /v1/me` (a user deleted in the sign-in
    // provider's dashboard, whose trigger records the deletion).
    for sink in core.hub.user_sockets(user) {
        sink.close(close::ACCOUNT_DELETING);
    }
    // 1. Any thread not yet `deleting` (one a writer raced the request
    //    with). Each deletes itself; the reaper's steps 6 and 7 carry on any
    //    that stops.
    for thread_id in core.store.threads_to_delete(user).await? {
        core.delete_thread(thread_id).await?;
    }
    if core.store.has_threads(user).await? {
        return Ok(Carried::ThreadsLeft);
    }
    // 2. Stored objects still under the user's name, then their rows.
    if let Err(e) = delete_objects(core, user).await {
        tracing::warn!(user_id = %user, error = %e, "deleting the account's objects failed; trying later");
        return Ok(Carried::ObjectsLeft);
    }
    if !core.store.delete_user_rows(user).await? {
        return Ok(if core.store.account_deleting(user).await? {
            Carried::ThreadsLeft
        } else {
            Carried::NotDeleting
        });
    }
    // 3. The sign-in user.
    if !delete_sign_in(core, user).await? {
        return Ok(Carried::SignInLeft);
    }
    // 4. Done.
    if core.store.complete_account_deletion(user).await? {
        tracing::info!(user_id = %user, "account deleted");
    }
    core.forget_user(user);
    Ok(Carried::Done)
}

/// Every stored object under the user's prefixes: capsules and artifacts
/// are both keyed `{kind}/{user_id}/{thread_id}/…` (`crate::objects`).
/// With no bucket configured nothing was stored.
async fn delete_objects(core: &Core, user: Uuid) -> Result<(), ObjectError> {
    for prefix in [format!("capsules/{user}/"), format!("artifacts/{user}/")] {
        loop {
            let page = match core.objects.list(&prefix, None).await {
                Ok(page) => page,
                Err(ObjectError::NotConfigured) => return Ok(()),
                Err(e) => return Err(e),
            };
            if page.objects.is_empty() {
                break;
            }
            for object in &page.objects {
                core.objects.delete(&object.key).await?;
            }
        }
    }
    Ok(())
}

/// Step 3. Without the admin key the sign-in user stays, and that is done
/// too. `false` when Supabase Auth did not answer as expected.
async fn delete_sign_in(core: &Core, user: Uuid) -> StoreResult<bool> {
    let Some(admin) = &core.config.sign_in_admin else {
        return Ok(true);
    };
    let url = format!(
        "{}/admin/users/{user}",
        admin.auth_url.as_str().trim_end_matches('/')
    );
    let key = admin.secret_key.expose();
    // The same client as GitHub linking's: no redirects, a non-browser
    // `User-Agent` (Supabase refuses a secret key from a browser).
    let mut request = core
        .github_state
        .http
        .delete(&url)
        .timeout(ADMIN_CALL_TIMEOUT)
        .header("apikey", key);
    // A secret key (`sb_secret_…`) goes in `apikey` alone; the older
    // service-role key, a JWT, also as the bearer token.
    if !key.starts_with("sb_secret_") {
        request = request.bearer_auth(key);
    }
    match request.send().await {
        // 404: already gone.
        Ok(r) if r.status().is_success() || r.status() == StatusCode::NOT_FOUND => {}
        Ok(r) => {
            tracing::warn!(user_id = %user, status = %r.status(), "deleting the sign-in user was refused; trying later");
            return Ok(false);
        }
        Err(e) => {
            // Without the URL; the key is never in an error.
            tracing::warn!(user_id = %user, error = %e.without_url(), "deleting the sign-in user failed; trying later");
            return Ok(false);
        }
    }
    // A plain Postgres stands in for Supabase Auth's own table.
    if core.tunables.create_auth_users {
        core.store.delete_auth_user(user).await?;
    }
    Ok(true)
}

/// The reaper's step 9: carry on every account being deleted.
pub async fn tick(core: &Core) -> StoreResult<()> {
    for user in core.store.accounts_being_deleted().await? {
        if let Err(e) = carry(core, user).await {
            tracing::warn!(user_id = %user, error = %e, "tick: account deletion failed");
        }
    }
    Ok(())
}

/// The sweep's part: rows completed over a day ago.
pub async fn sweep(core: &Core) {
    if let Err(e) = core.store.sweep_account_deletions().await {
        tracing::warn!(error = %e, "sweep: deleting old account deletions failed");
    }
}
