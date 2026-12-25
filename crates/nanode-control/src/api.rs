//! The HTTP API (client-protocol.md, HTTP API) and the reaper's cron
//! endpoints (data-model.md, The reaper). The usage routes are in
//! `metering`, the device routes in `push`, the artifact URL in `artifacts`,
//! files and diff in `files`, secrets in `secrets`, GitHub linking in
//! `github::link`, the webhook in `webhooks`, and the desktop routes in
//! `desktop` (mounted by `app` with a longer timeout).

mod cron;
mod settings;
mod threads;

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use nanode_proto::ErrorCode;
use nanode_proto::client::Health;
use nanode_proto::common::ThreadState;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use self::cron::{cron_sweep, cron_tick};
use self::settings::{me, models, patch_settings};
use self::threads::{
    abort, create_thread, decide, delete_thread, events, get_thread, list_threads, mark_read, patch_thread,
    pause, send_message, wake,
};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::seams::GitHubError;
use crate::store::ThreadRow;

pub(crate) use self::threads::branch_name_ok;

/// The user a request is made for, from its bearer token. A user the
/// operator does not let in is refused with 403 `not_allowed` before
/// anything is stored for them; a user whose account is being deleted with
/// 409 `account_deleting`.
#[derive(Debug, Clone, Copy)]
pub struct User(pub Uuid);

impl FromRequestParts<Core> for User {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, core: &Core) -> Result<Self, ApiError> {
        let auth = verified_user(parts, core).await?;
        let user = auth.user_id;
        // Before `ensure_user`, which would make a settings row again.
        if core.store.account_deletion(user).await?.refuses(auth.issued_at) {
            return Err(crate::account::account_deleting());
        }
        if !core.ensure_user(user).await? {
            return Err(ApiError::unauthorized());
        }
        Ok(Self(user))
    }
}

/// The user a valid bearer token names, verified by the request limit
/// already or here.
pub(crate) async fn verified_user(parts: &Parts, core: &Core) -> Result<crate::auth::AuthUser, ApiError> {
    if let Some(crate::rate::Verified(user)) = parts.extensions.get() {
        return Ok(*user);
    }
    let token = crate::auth::bearer(&parts.headers).ok_or_else(ApiError::unauthorized)?;
    core.verifier.verify(token).await.map_err(|e| {
        tracing::debug!(error = %e, "access token refused");
        if e == crate::auth::AuthError::NotAllowed {
            ApiError::not_allowed()
        } else {
            ApiError::unauthorized()
        }
    })
}

/// A JSON body; a malformed one is 400 `invalid_request`.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(v)| Self(v))
            .map_err(|e: JsonRejection| {
                if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    ApiError::new(ErrorCode::PayloadTooLarge, "The body is too large.")
                } else {
                    ApiError::invalid(e.body_text())
                }
            })
    }
}

/// A query string; a malformed one is 400 `invalid_request`.
pub struct Q<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Q<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        axum::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(v)| Self(v))
            .map_err(|e: QueryRejection| ApiError::invalid(e.body_text()))
    }
}

/// Path parameters; an id that is not a UUID names nothing, so 404.
pub struct P<T>(pub T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for P<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(v)| Self(v))
            .map_err(|_: PathRejection| ApiError::thread_not_found())
    }
}

/// The routes of the HTTP API, without the sockets and the proxies.
pub fn router() -> Router<Core> {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/threads", post(create_thread).get(list_threads))
        .route(
            "/v1/threads/{id}",
            get(get_thread).patch(patch_thread).delete(delete_thread),
        )
        .route("/v1/threads/{id}/read", put(mark_read))
        .route("/v1/threads/{id}/events", get(events))
        .route("/v1/threads/{id}/messages", post(send_message))
        .route("/v1/threads/{id}/abort", post(abort))
        .route("/v1/threads/{id}/pause", post(pause))
        .route("/v1/threads/{id}/wake", post(wake))
        .route("/v1/threads/{id}/approvals/{approval_id}", post(decide))
        .route("/v1/me", get(me).delete(crate::account::delete_me))
        .route("/v1/me/settings", axum::routing::patch(patch_settings))
        .route("/v1/models", get(models))
        .route("/internal/cron/tick", post(cron_tick))
        .route("/internal/cron/sweep", post(cron_sweep))
        .merge(crate::metering::routes())
        .merge(crate::push::routes())
        .merge(crate::artifacts::routes())
        .merge(crate::secrets::routes())
        .merge(crate::model_accounts::routes())
        .merge(crate::files::routes())
        // Phase 6, GitHub: linking, the repository list, webhooks.
        .merge(crate::github::link::routes())
        .merge(crate::webhooks::routes())
}

/// 404 `not_found` for any route not served, and for a method a route does
/// not serve.
pub async fn not_found() -> ApiError {
    ApiError::route_not_found()
}

async fn healthz() -> Json<Health> {
    Json(Health {
        ok: true,
        version: env!("CARGO_PKG_VERSION").to_owned(),
    })
}

pub(crate) fn github_failure(e: &GitHubError) -> ApiError {
    match e {
        GitHubError::NotAccessible | GitHubError::NotConfigured => ApiError::new(
            ErrorCode::RepoNotAccessible,
            "The repository is not in any of your GitHub App installations.",
        ),
        GitHubError::Rejected { .. } | GitHubError::Upstream { .. } => {
            ApiError::new(ErrorCode::GithubError, "GitHub did not answer as expected.")
        }
    }
}

/// 400 `repo_not_accessible` for a repository the check at use refuses.
pub(crate) fn repo_refused() -> ApiError {
    ApiError::new(
        ErrorCode::RepoNotAccessible,
        "The repository is not one you have linked, or your GitHub account can no longer push to it.",
    )
}

/// The user's thread, hiding one being deleted.
pub(crate) async fn visible_thread(core: &Core, user: Uuid, id: Uuid) -> ApiResult<ThreadRow> {
    core.store
        .user_thread(user, id)
        .await?
        .filter(|t| t.state() != ThreadState::Deleting)
        .ok_or_else(ApiError::thread_not_found)
}
