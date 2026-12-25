//! The user's own page: `GET /v1/me`, its settings, and the models to choose
//! from.

use axum::Json;
use axum::extract::State;
use nanode_proto::client::{Limits, Me, ModelList, Settings, SettingsPatch};
use nanode_proto::{ErrorCode, Harness};
use uuid::Uuid;

use super::{Body, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};

/// `model` when `GET /v1/models` lists it (a thread may run on no other)
/// and the user can run it now (400 `model_account_missing` when not). A
/// thread's new model must run in the thread's harness (400
/// `invalid_request`; decision 0032).
pub(super) async fn listed_model(
    core: &Core,
    user: Uuid,
    model: &str,
    thread: Option<&Harness>,
) -> ApiResult<String> {
    let Some(provider) = core.config.model_provider(model) else {
        return Err(ApiError::new(ErrorCode::UnknownModel, "No such model."));
    };
    if let Some(harness) = thread
        && *harness != core.config.harness(model)
    {
        return Err(ApiError::invalid(match harness {
            Harness::ClaudeCode => "This thread runs Claude Code, which runs only Anthropic's models.",
            _ => "This thread runs Pi, which does not run Anthropic's models.",
        }));
    }
    let accounts = core.store.model_accounts(user).await?;
    if !crate::model_accounts::can_run(&accounts, &provider) {
        return Err(crate::model_accounts::account_missing(model));
    }
    Ok(model.to_owned())
}

/// The model of a thread created without one ([`crate::model_accounts::default_model`]),
/// or 400 `model_account_missing` when the user can run none.
pub(super) async fn user_default_model(core: &Core, user: Uuid) -> ApiResult<String> {
    match crate::model_accounts::default_model(core, user).await? {
        Some(m) => Ok(m),
        None => Err(crate::model_accounts::account_missing(&core.config.default_model)),
    }
}

/// The largest `idle_to_warm_secs` (client-protocol.md, settings).
const MAX_IDLE_TO_WARM_SECS: u64 = 86_400;

/// The largest `warm_to_cold_secs`.
const MAX_WARM_TO_COLD_SECS: u64 = 2_592_000;

/// The settings patch fields the protocol types as unsigned. A negative or
/// too large integer there is `setting_out_of_range`, not a parse failure.
const UNSIGNED_SETTINGS: [(&str, u64); 4] = [
    ("idle_to_warm_secs", u64::MAX),
    ("warm_to_cold_secs", u64::MAX),
    ("max_active_threads", u32::MAX as u64),
    ("max_turn_secs", u64::MAX),
];

fn settings_patch(raw: serde_json::Value) -> ApiResult<SettingsPatch> {
    for (field, max) in UNSIGNED_SETTINGS {
        let Some(n) = raw.get(field).and_then(serde_json::Value::as_number) else {
            continue;
        };
        let fits = n.as_u64().is_some_and(|v| v <= max);
        if !fits && (n.is_i64() || n.is_u64()) {
            return Err(ApiError::new(
                ErrorCode::SettingOutOfRange,
                "A setting is out of its range.",
            ));
        }
    }
    serde_json::from_value(raw).map_err(|e| ApiError::invalid(e.to_string()))
}

fn limits(core: &Core) -> Limits {
    Limits {
        max_active_threads: core.config.max_active_threads_limit,
        deletes_sign_in: core.config.sign_in_admin.is_some(),
    }
}

async fn settings_of(core: &Core, user: Uuid) -> ApiResult<Settings> {
    let row = core.store.settings(user).await?.ok_or_else(ApiError::internal)?;
    Ok(row.to_api(&core.config.default_model))
}

pub(super) async fn me(State(core): State<Core>, User(user): User) -> ApiResult<Json<Me>> {
    Ok(Json(Me {
        user_id: user,
        settings: settings_of(&core, user).await?,
        limits: limits(&core),
    }))
}

pub(super) async fn patch_settings(
    State(core): State<Core>,
    User(user): User,
    Body(raw): Body<serde_json::Value>,
) -> ApiResult<Json<Settings>> {
    let patch = settings_patch(raw)?;
    // The two intervals' lower bounds are tunables (tests shorten them); the
    // rest is the contract's.
    let within = |v: Option<u64>, lo: u64, hi: u64| v.is_none_or(|v| v >= lo && v <= hi);
    let t = &core.tunables;
    let mut rest = patch.clone();
    rest.idle_to_warm_secs = None;
    rest.warm_to_cold_secs = None;
    let intervals_ok = within(
        patch.idle_to_warm_secs,
        t.min_idle_to_warm_secs,
        MAX_IDLE_TO_WARM_SECS,
    ) && within(
        patch.warm_to_cold_secs,
        t.min_warm_to_cold_secs,
        MAX_WARM_TO_COLD_SECS,
    );
    if !intervals_ok {
        return Err(ApiError::new(
            ErrorCode::SettingOutOfRange,
            "A setting is out of its range.",
        ));
    }
    rest.check_ranges(&limits(&core))
        .map_err(|code| ApiError::new(code, "A setting is out of its range."))?;
    if let Some(model) = &patch.default_model {
        listed_model(&core, user, model, None).await?;
    }
    let row = core.store.settings(user).await?.ok_or_else(ApiError::internal)?;
    let mut settings = row.to_api(&core.config.default_model);
    patch.apply(&mut settings);
    // A user who never chose a model keeps following the server default.
    let model = patch.default_model.as_deref().or(row.default_model.as_deref());
    let saved = core.store.put_settings(user, &settings, model).await?;
    if (saved.idle_to_warm_secs, saved.warm_to_cold_secs) != (row.idle_to_warm_secs, row.warm_to_cold_secs) {
        // The times a client shows (`pauses_at`, `shuts_down_at`) moved.
        for thread in core.store.sleep_times_changed(user).await? {
            core.hub.thread_patch(&thread);
        }
    }
    if patch.max_active_threads.is_some() {
        // A raised cap starts queued threads at once.
        core.slot_freed(user);
    }
    Ok(Json(saved.to_api(&core.config.default_model)))
}

pub(super) async fn models(State(core): State<Core>, User(user): User) -> ApiResult<Json<ModelList>> {
    let accounts = core.store.model_accounts(user).await?;
    Ok(Json(ModelList {
        models: crate::models::list(core.config.models(), |p| {
            crate::model_accounts::can_run(&accounts, p)
        }),
    }))
}
