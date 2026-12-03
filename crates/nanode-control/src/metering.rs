//! Meters and the usage endpoints (`docs/contracts/data-model.md`, "Usage").
//!
//! Three meters write to `usage_ledger`: `model` (the proxy's backend, since
//! phase 1), `sandbox` and `storage`. Money is integer micro-dollars
//! everywhere; nothing here uses floating point for a stored amount.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use uuid::Uuid;

use crate::api::{P, User, visible_thread};
use crate::core::Core;
use crate::error::ApiResult;
use crate::store::{DueThreads, StoreResult};

/// The usage routes, merged into the API router.
///
/// Seat (phase 4): `GET /v1/usage`.
pub fn routes() -> Router<Core> {
    Router::new().route("/v1/threads/{id}/usage", get(thread_usage))
}

async fn thread_usage(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
) -> ApiResult<Json<nanode_proto::common::Usage>> {
    Ok(Json(visible_thread(&core, user, id).await?.usage()))
}

/// The meter's share of a reaper tick: the periodic `sandbox` rows for
/// machines that are running. `due` is what the tick's first query found;
/// when it shows nothing running this makes no query.
///
/// Seat (phase 4): today it does nothing.
pub async fn tick(_core: &Core, _due: &DueThreads) -> StoreResult<()> {
    Ok(())
}
