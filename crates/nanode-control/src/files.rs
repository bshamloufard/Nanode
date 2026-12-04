//! `GET /v1/threads/{id}/files` and `GET /v1/threads/{id}/diff`
//! (client-protocol.md; daemon-protocol.md, Files and diffs): forwarded to
//! the thread's daemon as `fs.read` and `git.diff`. Only for an `active`
//! thread of the caller. The daemon confines `path` to the workspace; it
//! is passed as given.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use nanode_proto::Empty;
use nanode_proto::ErrorCode;
use nanode_proto::client::{DiffResult, FilesResult};
use nanode_proto::common::ThreadState;
use nanode_proto::daemon::{ControlCall, FsRead, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

use crate::api::{P, Q, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};

/// The files route, for `api::router`.
pub fn routes() -> Router<Core> {
    Router::new().route("/v1/threads/{id}/files", get(files))
}

/// The diff route, mounted by `app` with
/// [`crate::app::DIFF_REQUEST_TIMEOUT`]: `git.diff` may take the daemon 60
/// seconds, longer than the API's limit.
pub fn diff_routes() -> Router<Core> {
    Router::new().route("/v1/threads/{id}/diff", get(diff))
}

/// The query of `GET …/files`. A missing `path` is the workspace itself.
#[derive(Debug, Deserialize)]
struct FilesParams {
    #[serde(default)]
    path: String,
}

async fn files(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
    Q(params): Q<FilesParams>,
) -> ApiResult<Json<Value>> {
    let call = ControlCall::FsRead(FsRead {
        path: params.path,
        max_bytes: None,
    });
    let wait = core.tunables.workspace_timeout;
    ask::<FilesResult>(&core, user, id, call, wait).await.map(Json)
}

async fn diff(State(core): State<Core>, User(user): User, P(id): P<Uuid>) -> ApiResult<Json<Value>> {
    let wait = core.tunables.diff_timeout;
    ask::<DiffResult>(&core, user, id, ControlCall::GitDiff(Empty {}), wait)
        .await
        .map(Json)
}

/// Ask the daemon of the caller's active thread, waiting up to `wait`, and
/// answer its result as it gave it, once it has the shape `T`.
async fn ask<T: DeserializeOwned>(
    core: &Core,
    user: Uuid,
    id: Uuid,
    call: ControlCall,
    wait: std::time::Duration,
) -> ApiResult<Value> {
    let thread = crate::api::visible_thread(core, user, id).await?;
    if thread.state() != ThreadState::Active {
        return Err(ApiError::new(
            ErrorCode::ThreadNotActive,
            "The thread is not active.",
        ));
    }
    let method = call.tag().to_owned();
    let answer = core
        .ask_daemon(id, thread.generation, call, wait)
        .await
        .ok_or_else(|| ApiError::new(ErrorCode::Unavailable, "The thread's machine did not answer."))?;
    answer_of::<T>(id, &method, answer)
}

fn answer_of<T: DeserializeOwned>(id: Uuid, method: &str, answer: Response) -> ApiResult<Value> {
    if !answer.ok {
        let error = answer
            .error
            .unwrap_or_else(|| nanode_proto::common::ErrorInfo::new(ErrorCode::Internal, "No error given."));
        return Err(match error.code {
            ErrorCode::PathNotFound | ErrorCode::InvalidRequest => ApiError::new(error.code, error.message),
            ErrorCode::ThreadNotRunning => {
                ApiError::new(ErrorCode::ThreadNotActive, "The thread is not active.")
            }
            code => {
                tracing::info!(thread_id = %id, method, code = code.as_str(), "daemon refused");
                ApiError::new(ErrorCode::Unavailable, "The thread's machine could not answer.")
            }
        });
    }
    let result = answer.result.unwrap_or(Value::Null);
    if serde_json::from_value::<T>(result.clone()).is_err() {
        tracing::warn!(thread_id = %id, method, "daemon answered a malformed result");
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            "The thread's machine answered something unreadable.",
        ));
    }
    Ok(result)
}
