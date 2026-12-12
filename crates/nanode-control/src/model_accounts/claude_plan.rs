//! A user's Claude plan, for Claude Code threads (decision 0032;
//! client-protocol.md, Model accounts; daemon-protocol.md, Claude plan).
//!
//! - `PUT /v1/model-accounts/anthropic/claude-plan`: keep what `claude
//!   setup-token` printed, sealed. Only its shape is checked: the server
//!   never calls Anthropic with it, since it must not use the token.
//! - `DELETE /v1/model-accounts/anthropic/claude-plan`.
//! - The daemon's `claude_plan.get` and `claude_plan.report`.
//!
//! The token is opened only for a daemon of a `claude_code` thread of the
//! plan's user, and goes nowhere but into its answer: never into a log, an
//! event or an API answer.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use nanode_proto::client::{ClaudePlan, ClaudePlanStatus, PutClaudePlan};
use nanode_proto::daemon::{ClaudePlanGetResult, ClaudePlanReportParams, ClaudePlanReportStatus};
use nanode_proto::{ErrorCode, Harness, ModelProvider, Secret};
use uuid::Uuid;

use crate::api::{Body, P, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::hub::DaemonCmd;
use crate::secrets::KeyRing;
use crate::store::{ClaudePlanRow, ModelAccountRow, SealedSecret, StoreError};

/// The associated data's prefix for a sealed plan token; with the user's id.
const PLAN_AAD: &[u8] = b"nanode/claude_plans/v1\0";
/// What every setup token starts with.
const TOKEN_PREFIX: &str = "sk-ant-oat";
/// The longest token read.
const MAX_TOKEN: usize = 512;

fn plan_aad(user_id: Uuid) -> Vec<u8> {
    crate::secrets::aad_for(PLAN_AAD, user_id, b"")
}

/// Whether `token` has a setup token's shape: `sk-ant-oat…`, 1 to 512
/// bytes, no whitespace. All the server can know of it.
pub fn token_shape_ok(token: &str) -> bool {
    token.len() <= MAX_TOKEN && token.starts_with(TOKEN_PREFIX) && !token.chars().any(char::is_whitespace)
}

/// Whether this server offers Claude Code: it is on and a plan can be
/// sealed.
pub fn offered(core: &Core) -> bool {
    core.config.anthropic.claude_code && core.config.secrets_keys.is_some()
}

/// Whether a new Anthropic thread of the user would run on Claude Code:
/// the server offers it and the plan is connected and not refused.
pub fn usable(core: &Core, plan: Option<&ClaudePlanRow>) -> bool {
    offered(core) && plan.is_some_and(|p| p.standing(Utc::now()).0 != ClaudePlanStatus::NeedsSignIn)
}

/// The page's view of a plan.
pub fn view(plan: &ClaudePlanRow) -> ClaudePlan {
    let (status, resets_at) = plan.standing(Utc::now());
    ClaudePlan {
        connected_at: plan.connected_at,
        status,
        resets_at,
    }
}

/// The program a new thread of `user_id` on `model` runs on (decision
/// 0032, rule 1): Claude Code when the model is Anthropic's and the user's
/// plan is [`usable`], else Pi. Kept for the thread's life.
pub async fn harness_for(core: &Core, user_id: Uuid, model: &str) -> Result<Harness, StoreError> {
    if !offered(core) || core.config.model_provider(model) != Some(ModelProvider::Anthropic) {
        return Ok(Harness::Pi);
    }
    let plan = core.store.claude_plan(user_id).await?;
    Ok(if usable(core, plan.as_ref()) {
        Harness::ClaudeCode
    } else {
        Harness::Pi
    })
}

/// Whether a `claude_code` thread of a user with `accounts` and `plan` can
/// run now: on the plan, or on the user's own Anthropic key. Never the
/// server's key (decision 0032, rule 4).
pub fn claude_code_can_run(core: &Core, accounts: &[ModelAccountRow], plan: Option<&ClaudePlanRow>) -> bool {
    usable(core, plan) || user_key(accounts)
}

/// Whether the user has an Anthropic API key of their own that Anthropic
/// still takes.
pub fn user_key(accounts: &[ModelAccountRow]) -> bool {
    accounts.iter().any(|a| {
        a.provider == ModelProvider::Anthropic.as_str()
            && a.kind == nanode_proto::client::ModelAccountKind::ApiKey.as_str()
            && a.status == "ok"
    })
}

fn seal(ring: &KeyRing, user_id: Uuid, token: &str) -> ApiResult<SealedSecret> {
    ring.seal_with(&plan_aad(user_id), token).map_err(|e| {
        tracing::error!(%user_id, error = %e, "sealing a Claude plan failed");
        ApiError::internal()
    })
}

fn open(ring: &KeyRing, user_id: Uuid, sealed: &SealedSecret) -> Option<Secret> {
    match ring.open_with(&plan_aad(user_id), sealed) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::error!(%user_id, key_version = sealed.key_version, error = %e,
                "a Claude plan does not open with this server's keys");
            None
        }
    }
}

/// Only Anthropic has a plan; any other provider is 404.
fn anthropic_only(core: &Core, name: &str) -> ApiResult<()> {
    if super::provider(core, name)? == ModelProvider::Anthropic {
        Ok(())
    } else {
        Err(ApiError::new(
            ErrorCode::NotFound,
            "Only Anthropic has a plan for Claude Code.",
        ))
    }
}

/// Send `claude_plan.changed` to the daemon of each of the user's running
/// Claude Code threads. A failure is logged: the write it follows has been
/// made.
pub async fn tell_daemons(core: &Core, user_id: Uuid) {
    match core
        .store
        .running_threads_with(user_id, &Harness::ClaudeCode)
        .await
    {
        Ok(threads) => {
            for thread_id in threads {
                core.hub.to_daemon(thread_id, DaemonCmd::ClaudePlanChanged);
            }
        }
        Err(e) => tracing::warn!(%user_id, error = %e, "telling daemons that the Claude plan changed failed"),
    }
}

/// `PUT /v1/model-accounts/{provider}/claude-plan`.
pub(super) async fn put(
    State(core): State<Core>,
    User(user_id): User,
    P(name): P<String>,
    Body(body): Body<PutClaudePlan>,
) -> ApiResult<Response> {
    anthropic_only(&core, &name)?;
    if !core.config.anthropic.claude_code {
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            "This service does not run Claude Code.",
        ));
    }
    let ring = super::ring(&core)?;
    let token = body.token.expose();
    if !token_shape_ok(token) {
        return Err(ApiError::invalid(
            "`token` must be what `claude setup-token` printed: it starts sk-ant-oat, has no whitespace and is at most 512 bytes.",
        ));
    }
    if let Err(wait) = core.model_accounts.plan_puts.admit(
        user_id,
        core.tunables.model_key_checks_per_minute,
        std::time::Instant::now(),
    ) {
        return Ok(crate::rate::rate_limited(
            wait,
            "Too many tokens tried; wait a minute.",
        ));
    }
    let sealed = seal(ring, user_id, token)?;
    let plan = core.store.put_claude_plan(user_id, &sealed).await?;
    tracing::info!(%user_id, "Claude plan connected");
    tell_daemons(&core, user_id).await;
    let account = core
        .store
        .model_account(user_id, ModelProvider::Anthropic.as_str())
        .await?;
    Ok(axum::Json(super::provider_account(
        &core,
        &ModelProvider::Anthropic,
        account.as_ref(),
        Some(&plan),
    ))
    .into_response())
}

/// `DELETE /v1/model-accounts/{provider}/claude-plan`: 204 whether or not
/// there was one. Works without a key ring.
pub(super) async fn delete(
    State(core): State<Core>,
    User(user_id): User,
    P(name): P<String>,
) -> ApiResult<Response> {
    anthropic_only(&core, &name)?;
    if core.store.delete_claude_plan(user_id).await? {
        tracing::info!(%user_id, "Claude plan disconnected");
        tell_daemons(&core, user_id).await;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The daemon's `claude_plan.get` for `thread_id` of `user_id`: the token
/// only to a `claude_code` thread of the plan's user, while the server
/// offers Claude Code and the plan is not refused; `user_key` either way.
/// A server that stopped offering it gives no token: its existing threads
/// go on on the user's own key, or wait.
pub async fn for_daemon(
    core: &Core,
    user_id: Uuid,
    thread_id: Uuid,
) -> Result<ClaudePlanGetResult, StoreError> {
    let thread = core.store.thread(thread_id).await?;
    let claude_code = thread.is_some_and(|t| t.user_id == user_id && t.harness() == Harness::ClaudeCode);
    let accounts = core.store.model_accounts(user_id).await?;
    let mut answer = ClaudePlanGetResult {
        token: None,
        resets_at: None,
        connected_at: None,
        user_key: user_key(&accounts),
    };
    if !claude_code || !offered(core) {
        return Ok(answer);
    }
    let Some(ring) = core.config.secrets_keys.as_ref() else {
        return Ok(answer);
    };
    let Some(plan) = core.store.claude_plan(user_id).await? else {
        return Ok(answer);
    };
    let (status, resets_at) = plan.standing(Utc::now());
    if status == ClaudePlanStatus::NeedsSignIn {
        return Ok(answer);
    }
    answer.token = open(ring, user_id, &plan.sealed);
    answer.resets_at = resets_at;
    answer.connected_at = answer.token.as_ref().map(|_| plan.connected_at);
    Ok(answer)
}

/// The longest a plan stays `limited` on one report: Claude plans' windows
/// are at most weekly, so a later reset time is a misread one.
const MAX_LIMITED: chrono::Duration = chrono::Duration::days(8);

/// The daemon's `claude_plan.report`: `limited` with its reset time,
/// `refused` as `needs_sign_in`, `ok` clears both. Only from a
/// `claude_code` thread of the user, and `limited` only with a reset time
/// to come (kept to [`MAX_LIMITED`] ahead); `false` for any other. A report
/// about a plan since replaced (`connected_at` not the plan's) is taken and
/// changes nothing: the new token has not been tried.
pub async fn report(
    core: &Core,
    user_id: Uuid,
    thread_id: Uuid,
    params: &ClaudePlanReportParams,
) -> Result<bool, StoreError> {
    let thread = core.store.thread(thread_id).await?;
    if !thread.is_some_and(|t| t.user_id == user_id && t.harness() == Harness::ClaudeCode) {
        return Ok(false);
    }
    let now = Utc::now();
    let (status, resets_at): (ClaudePlanStatus, Option<DateTime<Utc>>) = match &params.status {
        ClaudePlanReportStatus::Limited => match params.resets_at {
            Some(at) if at > now => (ClaudePlanStatus::Limited, Some(at.min(now + MAX_LIMITED))),
            _ => return Ok(false),
        },
        ClaudePlanReportStatus::Refused => (ClaudePlanStatus::NeedsSignIn, None),
        ClaudePlanReportStatus::Ok => (ClaudePlanStatus::Ok, None),
        ClaudePlanReportStatus::Unknown(_) => return Ok(false),
    };
    let before = core.store.claude_plan(user_id).await?;
    let Some(after) = core
        .store
        .set_claude_plan_status(user_id, params.connected_at, &status, resets_at)
        .await?
    else {
        return Ok(true);
    };
    tracing::info!(%user_id, %thread_id, status = status.as_str(), "Claude plan reported");
    // The other Claude Code threads learn of a change at once rather than
    // each finding the limit, or the refusal, for itself.
    let moved = before.is_none_or(|b| b.status != after.status || b.resets_at != after.resets_at);
    if moved {
        tell_daemons(core, user_id).await;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_setup_tokens_shape_is_taken() {
        assert!(token_shape_ok("sk-ant-oat01-nanode-dummy"));
        assert!(token_shape_ok(&format!(
            "sk-ant-oat{}",
            "a".repeat(MAX_TOKEN - 10)
        )));
        for bad in [
            String::new(),
            "sk-ant-api03-nanode-dummy".to_owned(),
            "sk-ant-oat01 nanode-dummy".to_owned(),
            "sk-ant-oat01-nanode-dummy\n".to_owned(),
            " sk-ant-oat01-nanode-dummy".to_owned(),
            format!("sk-ant-oat{}", "a".repeat(MAX_TOKEN - 9)),
        ] {
            assert!(!token_shape_ok(&bad), "{bad:?}");
        }
    }
}
