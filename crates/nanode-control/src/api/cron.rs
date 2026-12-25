//! The endpoints a scheduler calls, behind the shared secret.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use sha2::{Digest as _, Sha256};

use crate::core::Core;
use crate::error::{ApiError, ApiResult};

/// Whether two byte strings are equal, in time that does not depend on
/// where they differ: their SHA-256 digests are compared whole.
fn same_secret(given: &[u8], expected: &[u8]) -> bool {
    let (a, b) = (Sha256::digest(given), Sha256::digest(expected));
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The cron endpoints take `Authorization: Bearer <CRON_SHARED_SECRET>`.
/// With no secret configured they refuse everything.
fn cron_authorized(core: &Core, headers: &HeaderMap) -> ApiResult<()> {
    let expected = core
        .config
        .cron_shared_secret
        .as_ref()
        .ok_or_else(ApiError::unauthorized)?;
    let given = crate::auth::bearer(headers).ok_or_else(ApiError::unauthorized)?;
    if same_secret(given.as_bytes(), expected.expose().as_bytes()) {
        Ok(())
    } else {
        Err(ApiError::unauthorized())
    }
}

/// `POST /internal/cron/tick`: start one reaper pass and answer 202 at
/// once, so that neither the request's time limit nor a caller that hangs
/// up cuts it short (data-model.md, The reaper). The tick is safe to run
/// beside another.
pub(super) async fn cron_tick(
    State(core): State<Core>,
    headers: HeaderMap,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    cron_authorized(&core, &headers)?;
    tokio::spawn(async move {
        if let Err(e) = core.tick().await {
            tracing::warn!(error = %e, "cron tick failed");
        }
    });
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({ "started": true }))))
}

/// `POST /internal/cron/sweep`: start the sweep and answer 202 at once;
/// `started` is false when a sweep already runs in this process, which is
/// then not started again.
pub(super) async fn cron_sweep(
    State(core): State<Core>,
    headers: HeaderMap,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    cron_authorized(&core, &headers)?;
    let started = core.sweep_soon();
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({ "started": started })),
    ))
}
