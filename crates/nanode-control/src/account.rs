//! Deleting an account: `DELETE /v1/me` (client-protocol.md, Deleting the
//! account) and its steps (data-model.md, Deleting an account), which the
//! reaper carries on (step 9) until they are done.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::http::request::Parts;
use chrono::{DateTime, Utc};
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
    start(&core, auth.user_id).await?;
    Ok(StatusCode::ACCEPTED)
}

/// The request's step, in one transaction (`Store::start_account_deletion`),
/// holding the locks of the user's threads so their events go out in
/// order, then what follows it at once: the user's sockets closed, what
/// this process remembers of them forgotten, each moved thread's deletion
/// and the account's pass started. All of it in its own task, so a caller
/// that hangs up, or the API's timeout, cannot cut it off after the commit.
async fn start(core: &Core, user: Uuid) -> StoreResult<()> {
    let threads = core.store.user_thread_ids(user).await?;
    let c = core.clone();
    tokio::spawn(async move {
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
        tracing::info!(user_id = %user, "account deletion requested");
        for sink in c.hub.user_sockets(user) {
            sink.close(close::ACCOUNT_DELETING);
        }
        c.forget_user(user);
        for (thread_id, _) in moved {
            c.delete_soon(thread_id);
        }
        carry_soon(&c, user);
        StoreResult::Ok(())
    })
    .await
    .map_err(|e| crate::store::StoreError::Corrupt(format!("account deletion task: {e}")))?
}

/// Carry the deletion on in the background now: something moved it on
/// (the request, or its last thread gone). A pass already running for the
/// user runs once more when it ends instead, unless it failed; an account
/// waiting after a failure is left to the tick.
pub(crate) fn carry_soon(core: &Core, user: Uuid) {
    if core.account_passes.begin(user, true, Utc::now()) {
        spawn_pass(core, user);
    }
}

/// Run passes for `user` until no other was asked for meanwhile, and keep
/// the outcome for the tick.
fn spawn_pass(core: &Core, user: Uuid) {
    let core = core.clone();
    tokio::spawn(async move {
        loop {
            let outcome = carry(&core, user).await;
            if let Err(e) = &outcome {
                tracing::warn!(user_id = %user, error = %e, "account deletion failed; the reaper carries it on");
            }
            let again = core.account_passes.end(
                user,
                &outcome,
                Utc::now(),
                (core.tunables.account_retry_first, core.tunables.account_retry_max),
            );
            if !again {
                break;
            }
        }
    });
}

/// The account passes of this process (data-model.md, Deleting an
/// account): at most one per user at a time, and, for a user whose last
/// pass failed, when the tick may try again. Held in memory only: a
/// restart starts from the first wait again.
#[derive(Default)]
pub struct Passes(Mutex<PassState>);

#[derive(Default)]
struct PassState {
    /// Users with a pass running, and whether another was asked for
    /// meanwhile.
    running: HashMap<Uuid, bool>,
    /// Users whose last pass failed: when the tick may try again, and the
    /// wait that led there.
    waiting: HashMap<Uuid, (DateTime<Utc>, Duration)>,
}

impl Passes {
    fn state(&self) -> std::sync::MutexGuard<'_, PassState> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether to start a pass for `user` now: never beside a running one
    /// (`now_asked`, from something that moved the deletion on, asks that
    /// one to run once more), and never before the wait after a failure
    /// has passed.
    fn begin(&self, user: Uuid, now_asked: bool, now: DateTime<Utc>) -> bool {
        let mut s = self.state();
        if let Some(again) = s.running.get_mut(&user) {
            *again |= now_asked;
            return false;
        }
        if s.waiting.get(&user).is_some_and(|(at, _)| *at > now) {
            return false;
        }
        s.running.insert(user, false);
        true
    }

    /// A pass for `user` ended with `outcome`. A failure (objects or the
    /// sign-in user left, or an error) waits `first`, then twice the last
    /// wait, up to `max`; anything else forgets the waits. `true` when
    /// another pass was asked for meanwhile and this one did not fail: the
    /// caller runs it, and the user stays running.
    fn end(
        &self,
        user: Uuid,
        outcome: &StoreResult<Carried>,
        now: DateTime<Utc>,
        (first, max): (Duration, Duration),
    ) -> bool {
        let mut s = self.state();
        let failed = !matches!(
            outcome,
            Ok(Carried::NotDeleting | Carried::ThreadsLeft | Carried::Done)
        );
        if failed {
            let wait = next_wait(s.waiting.get(&user).map(|(_, w)| *w), first, max);
            let at = now + chrono::Duration::from_std(wait).unwrap_or_else(|_| chrono::Duration::hours(1));
            s.waiting.insert(user, (at, wait));
        } else {
            s.waiting.remove(&user);
        }
        if !failed && s.running.get(&user).copied().unwrap_or(false) {
            s.running.insert(user, false);
            return true;
        }
        s.running.remove(&user);
        false
    }

    /// The users whose next try is still ahead (which the tick does not
    /// count as work), and the soonest of those tries. Forgets users no
    /// longer in `deleting` when given.
    fn waiting(&self, now: DateTime<Utc>, deleting: Option<&[Uuid]>) -> (Vec<Uuid>, Option<DateTime<Utc>>) {
        let mut s = self.state();
        if let Some(deleting) = deleting {
            s.waiting.retain(|user, _| deleting.contains(user));
        }
        let ahead: Vec<(Uuid, DateTime<Utc>)> = s
            .waiting
            .iter()
            .filter(|(user, (at, _))| *at > now && !s.running.contains_key(*user))
            .map(|(user, (at, _))| (*user, *at))
            .collect();
        let soonest = ahead.iter().map(|(_, at)| *at).min();
        (ahead.into_iter().map(|(user, _)| user).collect(), soonest)
    }
}

/// The wait after a failed pass: `first`, then twice the last, at most
/// `max`.
fn next_wait(last: Option<Duration>, first: Duration, max: Duration) -> Duration {
    last.map_or(first, |w| w.saturating_mul(2)).min(max)
}

/// For the reaper's first query: the accounts waiting for their next try,
/// which are not work that keeps the service awake, and when the soonest
/// try is due.
pub(crate) fn waiting(core: &Core) -> (Vec<Uuid>, Option<DateTime<Utc>>) {
    core.account_passes.waiting(Utc::now(), None)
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
    match delete_objects(core, user).await {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!(user_id = %user, "storage still lists objects it says are deleted; trying later");
            return Ok(Carried::ObjectsLeft);
        }
        Err(e) => {
            tracing::warn!(user_id = %user, error = %e, "deleting the account's objects failed; trying later");
            return Ok(Carried::ObjectsLeft);
        }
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
    // 4. What was written meanwhile, then done.
    if core.store.complete_account_deletion(user).await? {
        tracing::info!(user_id = %user, "account deleted");
    } else if core.store.account_deleting(user).await? {
        // A thread appeared; the next pass deletes it.
        return Ok(Carried::ThreadsLeft);
    }
    core.forget_user(user);
    Ok(Carried::Done)
}

/// Every stored object under the user's prefixes: capsules and artifacts
/// are both keyed `{kind}/{user_id}/{thread_id}/…` (`crate::objects`).
/// With no bucket configured nothing was stored. `false` when a page of
/// the listing named only keys this pass had deleted already (a lagging
/// listing, or a key whose delete answers 404 but which the store keeps
/// listing): the pass ends there, and the next lists again.
async fn delete_objects(core: &Core, user: Uuid) -> Result<bool, ObjectError> {
    for prefix in [format!("capsules/{user}/"), format!("artifacts/{user}/")] {
        let mut deleted = HashSet::new();
        loop {
            let page = match core.objects.list(&prefix, None).await {
                Ok(page) => page,
                Err(ObjectError::NotConfigured) => return Ok(true),
                Err(e) => return Err(e),
            };
            if page.objects.is_empty() {
                break;
            }
            let mut new = false;
            for object in page.objects {
                if deleted.insert(object.key.clone()) {
                    core.objects.delete(&object.key).await?;
                    new = true;
                }
            }
            if !new {
                return Ok(false);
            }
        }
    }
    Ok(true)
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

/// The reaper's step 9: start a pass in the background for every account
/// being deleted that has none running and is not waiting after a failure.
/// It does not wait for them, so a slow store or sign-in provider holds up
/// neither the tick nor another user's deletion.
pub async fn tick(core: &Core) -> StoreResult<()> {
    let accounts = core.store.accounts_being_deleted().await?;
    let now = Utc::now();
    core.account_passes.waiting(now, Some(&accounts));
    for user in accounts {
        if core.account_passes.begin(user, false, now) {
            spawn_pass(core, user);
        }
    }
    Ok(())
}

/// The sweep's part: rows completed over 7 days ago.
pub async fn sweep(core: &Core) {
    if let Err(e) = core.store.sweep_account_deletions().await {
        tracing::warn!(error = %e, "sweep: deleting old account deletions failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);
    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn a_failed_pass_waits_a_minute_then_twice_as_long_up_to_an_hour() {
        let mut waits = Vec::new();
        let mut last = None;
        for _ in 0..8 {
            let w = next_wait(last, MINUTE, HOUR);
            waits.push(w.as_secs() / 60);
            last = Some(w);
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
    }

    #[test]
    fn one_pass_per_user_and_the_tick_waits_after_a_failure() {
        let passes = Passes::default();
        let (user, other) = (Uuid::new_v4(), Uuid::new_v4());
        let t0 = Utc::now();
        let limits = (MINUTE, HOUR);
        assert!(passes.begin(user, false, t0));
        assert!(!passes.begin(user, false, t0), "one at a time");
        assert!(passes.begin(other, false, t0), "another user's is not held up");
        // A failure: the tick waits a minute; the user is not counted as work.
        assert!(!passes.end(user, &Ok(Carried::SignInLeft), t0, limits));
        let (waiting, soonest) = passes.waiting(t0, None);
        assert_eq!(waiting, vec![user]);
        assert_eq!(soonest, Some(t0 + chrono::Duration::minutes(1)));
        let soon = t0 + chrono::Duration::seconds(59);
        assert!(!passes.begin(user, false, soon));
        assert!(!passes.begin(user, true, soon), "not even when asked");
        let t1 = t0 + chrono::Duration::minutes(1);
        assert!(passes.begin(user, false, t1));
        // Asked for while running, but this one failed: the wait wins.
        assert!(!passes.begin(user, true, t1));
        assert!(!passes.end(user, &Ok(Carried::ObjectsLeft), t1, limits));
        let (_, soonest) = passes.waiting(t1, None);
        assert_eq!(soonest, Some(t1 + chrono::Duration::minutes(2)), "doubled");
        let later = t1 + chrono::Duration::minutes(3);
        assert!(passes.waiting(later, None).0.is_empty());
        assert!(passes.begin(user, false, later));
        // Asked for while running: one more pass when it ends.
        assert!(!passes.begin(user, true, later));
        assert!(passes.end(user, &Ok(Carried::ThreadsLeft), later, limits));
        assert!(!passes.end(user, &Ok(Carried::Done), later, limits));
        assert!(
            passes.waiting(later, None).0.is_empty(),
            "success forgets the waits"
        );
        // An account no longer being deleted is forgotten.
        assert!(!passes.end(other, &Ok(Carried::SignInLeft), t0, limits));
        passes.waiting(t0, Some(&[]));
        assert!(passes.waiting(t0, None).0.is_empty());
    }
}
