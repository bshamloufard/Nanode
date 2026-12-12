//! Users' model accounts (client-protocol.md, Model accounts and Signing in
//! with ChatGPT; decisions 0031 and 0033).
//!
//! Nanode holds no model key of its own: a call runs on the user's plan,
//! else on the user's own API key, else not at all. A user may have both
//! for a provider at once.
//!
//! - `GET /v1/model-accounts`: each provider the server runs, the ways to
//!   connect it, and the user's plan and key.
//! - `PUT` and `DELETE /v1/model-accounts/{provider}/api-key`: check a key
//!   with the provider, then keep it sealed; or forget it.
//! - `POST /v1/model-accounts/openai/chatgpt` and `…/finish`, and `DELETE
//!   /v1/model-accounts/openai/chatgpt`: OpenAI's sign-in ([`chatgpt`]).
//! - `PUT` and `DELETE /v1/model-accounts/anthropic/claude-plan`: a Claude
//!   plan, for Claude Code threads ([`claude_plan`]; decision 0032).
//!
//! [`credential`] is what the model proxy asks for each call: the ChatGPT
//! plan while it is usable (refreshed first when its access token is about
//! to expire), else the user's key. [`key_credential`] is the key alone,
//! for the call a used-up plan hands over. Credentials are sealed under
//! the secrets' key ring with associated data of their own, never logged,
//! and never leave the control plane but to the provider.

pub mod chatgpt;
pub mod claude_plan;

use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use chrono::{DateTime, Utc};
use nanode_proto::client::{
    ApiKey, ModelAccountKind, ModelAccountList, ModelAccountStatus, Plan, PlanStatus, ProviderAccount,
    PutModelApiKey,
};
use nanode_proto::{ErrorCode, ModelProvider, Secret};
use uuid::Uuid;

use crate::api::{Body, P, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::seams::{ModelCredential, PaidBy, UserCredential};
use crate::secrets::KeyRing;
use crate::store::{ClaudePlanRow, ModelAccountRow, NewModelAccount, SealedSecret};

/// The associated data's prefix for a sealed model-account credential;
/// with the user's id and the provider.
const ACCOUNT_AAD: &[u8] = b"nanode/model_accounts/v1\0";
/// How long a key check or a call to OpenAI's sign-in server may take.
pub(crate) const PROVIDER_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest key read.
const MAX_KEY: usize = 512;

/// What the routes keep between requests.
pub struct ModelAccounts {
    /// For key checks and OpenAI's sign-in server. Follows no redirect.
    pub(crate) http: reqwest::Client,
    /// Each user's key checks of the last minute.
    key_checks: crate::rate::PerMinute,
    /// Each user's ChatGPT sign-ins started in the last minute.
    sign_ins: crate::rate::PerMinute,
    /// Each user's Claude plan tokens put in the last minute.
    plan_puts: crate::rate::PerMinute,
}

impl std::fmt::Debug for ModelAccounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelAccounts").finish_non_exhaustive()
    }
}

impl ModelAccounts {
    /// With the client used for providers.
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            key_checks: crate::rate::PerMinute::default(),
            sign_ins: crate::rate::PerMinute::default(),
            plan_puts: crate::rate::PerMinute::default(),
        }
    }
}

/// The routes, for `api::router`.
pub fn routes() -> Router<Core> {
    Router::new()
        .route("/v1/model-accounts", get(list))
        .route(
            "/v1/model-accounts/{provider}/api-key",
            put(put_api_key).delete(delete_api_key),
        )
        .route(
            "/v1/model-accounts/{provider}/claude-plan",
            put(claude_plan::put).delete(claude_plan::delete),
        )
        .route(
            "/v1/model-accounts/openai/chatgpt",
            post(chatgpt::start).delete(chatgpt::disconnect),
        )
        .route("/v1/model-accounts/openai/chatgpt/finish", post(chatgpt::finish))
}

/// The sweep's part: sign-ins an hour past their expiry.
pub async fn sweep(core: &Core) {
    if let Err(e) = core.store.sweep_chatgpt_sign_ins().await {
        tracing::warn!(error = %e, "sweep: deleting old ChatGPT sign-ins failed");
    }
}

/// The associated data of `user_id`'s `kind` of credential for
/// `provider`. The kind is bound too: a user may hold a ChatGPT sign-in and
/// an OpenAI key at once, and one must not open as the other.
fn account_aad(user_id: Uuid, provider: &ModelProvider, kind: &str) -> Vec<u8> {
    let name = [provider.as_str().as_bytes(), b"\0", kind.as_bytes()].concat();
    crate::secrets::aad_for(ACCOUNT_AAD, user_id, &name)
}

/// Seal a credential for the user's `kind` of account with `provider`.
pub fn seal_credential(
    ring: &KeyRing,
    user_id: Uuid,
    provider: &ModelProvider,
    kind: &ModelAccountKind,
    value: &str,
) -> ApiResult<SealedSecret> {
    ring.seal_with(&account_aad(user_id, provider, kind.as_str()), value)
        .map_err(|e| {
            tracing::error!(%user_id, error = %e, "sealing a model account failed");
            ApiError::internal()
        })
}

/// Open the credential of a stored account.
pub(crate) fn open_credential(
    ring: &KeyRing,
    user_id: Uuid,
    provider: &ModelProvider,
    kind: &str,
    sealed: &SealedSecret,
) -> Option<Secret> {
    match ring.open_with(&account_aad(user_id, provider, kind), sealed) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(%user_id, provider = provider.as_str(), error = %e, "a model account does not open");
            None
        }
    }
}

/// The key ring, or 503 `unavailable`.
pub(crate) fn ring(core: &Core) -> ApiResult<&KeyRing> {
    core.config.secrets_keys.as_ref().ok_or_else(|| {
        ApiError::new(
            ErrorCode::Unavailable,
            "Model accounts are not available on this service: it has no encryption key.",
        )
    })
}

/// A provider the server runs, from a path segment, or 404 `not_found`.
pub(crate) fn provider(core: &Core, name: &str) -> ApiResult<ModelProvider> {
    let p = ModelProvider::from(name);
    if p.is_known() && core.config.providers().contains(&p) {
        Ok(p)
    } else {
        Err(ApiError::new(
            ErrorCode::NotFound,
            "This server runs no such model provider.",
        ))
    }
}

fn provider_name(p: &ModelProvider) -> &str {
    match p {
        ModelProvider::Anthropic => "Anthropic",
        ModelProvider::Openai => "OpenAI",
        ModelProvider::Unknown(s) => s,
    }
}

/// The page's view of one provider: its ways to connect, and of the
/// user's `accounts` (any provider's) and Claude plan, the plan and key it
/// has.
pub(crate) fn provider_account(
    core: &Core,
    provider: &ModelProvider,
    accounts: &[ModelAccountRow],
    claude: Option<&ClaudePlanRow>,
) -> ProviderAccount {
    let mut methods = Vec::new();
    match provider {
        ModelProvider::Openai if core.config.openai.chatgpt_sign_in => {
            methods.push(ModelAccountKind::Chatgpt)
        }
        ModelProvider::Anthropic if claude_plan::offered(core) => methods.push(ModelAccountKind::ClaudePlan),
        _ => {}
    }
    methods.push(ModelAccountKind::ApiKey);
    let now = Utc::now();
    let plan = match provider {
        ModelProvider::Openai => account_of(accounts, provider, &ModelAccountKind::Chatgpt).map(|r| {
            let (status, resets_at) = r.standing(now);
            Plan {
                kind: ModelAccountKind::Chatgpt,
                label: Some(r.label.clone()),
                name: r.plan.clone(),
                connected_at: r.connected_at,
                status,
                resets_at,
            }
        }),
        // Shown while it exists, also when the server stopped offering
        // Claude Code, so the user can see it and remove it.
        ModelProvider::Anthropic => claude.map(claude_plan::view),
        ModelProvider::Unknown(_) => None,
    };
    ProviderAccount {
        provider: provider.clone(),
        name: provider_name(provider).to_owned(),
        methods,
        plan,
        key: account_of(accounts, provider, &ModelAccountKind::ApiKey).map(|r| ApiKey {
            label: r.label.clone(),
            connected_at: r.connected_at,
            status: ModelAccountStatus::from(r.status.as_str()),
        }),
    }
}

/// The user's account of `provider` and `kind` among `accounts`.
fn account_of<'a>(
    accounts: &'a [ModelAccountRow],
    provider: &ModelProvider,
    kind: &ModelAccountKind,
) -> Option<&'a ModelAccountRow> {
    accounts
        .iter()
        .find(|a| a.provider == provider.as_str() && a.kind == kind.as_str())
}

/// Whether a user with `accounts` can run `provider`'s models on Pi now:
/// they have a ChatGPT plan or an API key of their own for it that the
/// provider has not refused. A `limited` plan counts: it comes back when it
/// resets, and the model proxy says so until then. There is no server key
/// (decision 0033), and without a key ring nothing stored can be opened.
/// The model proxy decides the same way ([`credential`]).
pub fn can_run(core: &Core, accounts: &[ModelAccountRow], provider: &ModelProvider) -> bool {
    core.config.secrets_keys.is_some()
        && accounts
            .iter()
            .any(|a| a.provider == provider.as_str() && !a.refused())
}

/// Whether a new thread on `provider`'s model can run now: as [`can_run`]
/// says, or for Anthropic on the user's Claude plan, which makes it a
/// Claude Code thread ([`claude_plan::harness_for`]).
pub fn can_start(
    core: &Core,
    accounts: &[ModelAccountRow],
    plan: Option<&ClaudePlanRow>,
    provider: &ModelProvider,
) -> bool {
    can_run(core, accounts, provider)
        || (*provider == ModelProvider::Anthropic && claude_plan::usable(core, plan))
}

/// Who asks whether a model can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFor<'a> {
    /// A thread being created ([`can_start`]).
    NewThread,
    /// A thread that exists, run by this harness.
    Thread(&'a nanode_proto::Harness),
}

/// Whether `user_id` can run `model` now (an allowed model whose provider
/// [`can_start`], or for an existing thread, its harness can run). A
/// `claude_code` thread runs Anthropic's models only, on the plan or the
/// user's own key.
pub async fn can_run_model(core: &Core, user_id: Uuid, model: &str, run_for: RunFor<'_>) -> ApiResult<bool> {
    let Some(provider) = core.config.model_provider(model) else {
        return Ok(false);
    };
    let accounts = core.store.model_accounts(user_id).await?;
    Ok(match run_for {
        RunFor::Thread(nanode_proto::Harness::ClaudeCode) => {
            provider == ModelProvider::Anthropic && {
                let plan = core.store.claude_plan(user_id).await?;
                claude_plan::claude_code_can_run(core, &accounts, plan.as_ref())
            }
        }
        RunFor::Thread(_) => can_run(core, &accounts, &provider),
        RunFor::NewThread => {
            let plan = core.store.claude_plan(user_id).await?;
            can_start(core, &accounts, plan.as_ref(), &provider)
        }
    })
}

/// The model of a thread made with none: the user's default model, else
/// the server's, else the first in `GET /v1/models`'s order, whichever the
/// user can run first. `None` when the user can run no model.
pub async fn default_model(core: &Core, user_id: Uuid) -> Result<Option<String>, crate::store::StoreError> {
    let chosen = core.store.settings(user_id).await?.and_then(|s| s.default_model);
    let accounts = core.store.model_accounts(user_id).await?;
    let plan = core.store.claude_plan(user_id).await?;
    let runnable = |m: &str| {
        core.config
            .model_provider(m)
            .is_some_and(|p| can_start(core, &accounts, plan.as_ref(), &p))
    };
    let listed = crate::models::list(core.config.models(), |p| {
        can_start(core, &accounts, plan.as_ref(), p)
    });
    Ok(chosen
        .into_iter()
        .chain([core.config.default_model.clone()])
        .chain(listed.into_iter().map(|m| m.id))
        .find(|m| runnable(m)))
}

/// 400 `model_account_missing` for `model`.
pub fn account_missing(model: &str) -> ApiError {
    ApiError::new(
        ErrorCode::ModelAccountMissing,
        format!("Connect an account for {model}'s provider in Settings to use it."),
    )
}

async fn list(State(core): State<Core>, User(user_id): User) -> ApiResult<Response> {
    let rows = core.store.model_accounts(user_id).await?;
    let plan = core.store.claude_plan(user_id).await?;
    let providers = core
        .config
        .providers()
        .iter()
        .map(|p| provider_account(&core, p, &rows, plan.as_ref()))
        .collect();
    Ok(axum::Json(ModelAccountList { providers }).into_response())
}

async fn put_api_key(
    State(core): State<Core>,
    User(user_id): User,
    P(name): P<String>,
    Body(body): Body<PutModelApiKey>,
) -> ApiResult<Response> {
    let provider = provider(&core, &name)?;
    let ring = ring(&core)?;
    let key = body.key.expose();
    if key.is_empty() || key.len() > MAX_KEY || key.chars().any(char::is_whitespace) {
        return Err(ApiError::invalid(
            "`key` must be 1 to 512 bytes with no whitespace.",
        ));
    }
    if let Err(wait) = core.model_accounts.key_checks.admit(
        user_id,
        core.tunables.model_key_checks_per_minute,
        std::time::Instant::now(),
    ) {
        return Ok(crate::rate::rate_limited(
            wait,
            "Too many keys tried; wait a minute.",
        ));
    }
    check_key(&core, &provider, key).await?;
    let sealed = seal_credential(ring, user_id, &provider, &ModelAccountKind::ApiKey, key)?;
    let label = key_label(key);
    core.store
        .put_model_account(
            user_id,
            &NewModelAccount {
                provider: provider.as_str(),
                kind: ModelAccountKind::ApiKey.as_str(),
                label: &label,
                plan: None,
                sealed,
                client_id: None,
                access_expires_at: None,
                refresh_not_before: None,
            },
        )
        .await?;
    tracing::info!(%user_id, provider = provider.as_str(), "model account connected with a key");
    if provider == ModelProvider::Anthropic {
        // A Claude Code thread falls back to this key when its plan is
        // used up: its daemon asks `claude_plan.get` again.
        claude_plan::tell_daemons(&core, user_id).await;
    }
    answer_account(&core, user_id, &provider).await
}

/// The provider's [`ProviderAccount`] as the user's rows now stand.
pub(crate) async fn answer_account(
    core: &Core,
    user_id: Uuid,
    provider: &ModelProvider,
) -> ApiResult<Response> {
    let accounts = core.store.model_accounts(user_id).await?;
    let claude = if *provider == ModelProvider::Anthropic {
        core.store.claude_plan(user_id).await?
    } else {
        None
    };
    Ok(axum::Json(provider_account(core, provider, &accounts, claude.as_ref())).into_response())
}

/// What a person recognises a key by: its first characters and last four,
/// or for a short key only the last four.
fn key_label(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    if chars.len() >= 24 {
        let head: String = chars[..12].iter().collect();
        format!("{head}…{tail}")
    } else {
        format!("…{tail}")
    }
}

/// Ask the provider whether it takes `key`: one model-list call.
async fn check_key(core: &Core, provider: &ModelProvider, key: &str) -> ApiResult<()> {
    let http = &core.model_accounts.http;
    let request = match provider {
        ModelProvider::Anthropic => {
            let base = core.config.anthropic.base_url.as_str().trim_end_matches('/');
            http.get(format!("{base}/v1/models"))
                .query(&[("limit", "1")])
                .header("x-api-key", key)
                .header("anthropic-version", &core.config.anthropic.version_default)
        }
        ModelProvider::Openai => {
            let base = core.config.openai.base_url.as_str().trim_end_matches('/');
            http.get(format!("{base}/models")).bearer_auth(key)
        }
        ModelProvider::Unknown(_) => return Err(ApiError::route_not_found()),
    };
    let unreachable = || {
        ApiError::new(
            ErrorCode::ModelError,
            format!(
                "{} could not be reached to check the key. Try again.",
                provider_name(provider)
            ),
        )
    };
    let response = request.timeout(PROVIDER_TIMEOUT).send().await.map_err(|e| {
        tracing::warn!(provider = provider.as_str(), error = %e.without_url(), "checking a model key failed");
        unreachable()
    })?;
    match response.status() {
        s if s.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(ApiError::new(
            ErrorCode::InvalidApiKey,
            format!("{} did not accept this key.", provider_name(provider)),
        )),
        s => {
            tracing::warn!(
                provider = provider.as_str(),
                status = s.as_u16(),
                "a model key check had no answer"
            );
            Err(unreachable())
        }
    }
}

/// `DELETE /v1/model-accounts/{provider}/api-key`: 204 whether or not
/// there was one. The user's plan stays. Works without a key ring.
async fn delete_api_key(
    State(core): State<Core>,
    User(user_id): User,
    P(name): P<String>,
) -> ApiResult<Response> {
    let provider = provider(&core, &name)?;
    if core
        .store
        .delete_model_account(user_id, provider.as_str(), ModelAccountKind::ApiKey.as_str())
        .await?
        .is_some()
    {
        tracing::info!(%user_id, provider = provider.as_str(), "model key disconnected");
        if provider == ModelProvider::Anthropic {
            claude_plan::tell_daemons(&core, user_id).await;
        }
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The credential the model proxy adds to a call of `user_id`'s to
/// `provider` (decision 0033): for OpenAI the ChatGPT plan while it is
/// connected, accepted and not used up (its access token refreshed first
/// when less than five minutes are left), else the user's own API key,
/// which also goes on while the plan cannot be refreshed or opened.
/// [`UserCredential::Limited`] when the plan is used up and there is no key
/// to go on with. There is no server key.
pub async fn credential(
    core: &Core,
    user_id: Uuid,
    provider: &ModelProvider,
) -> Result<UserCredential, CredentialError> {
    let Some(ring) = core.config.secrets_keys.as_ref() else {
        // No account can have been stored without a key ring.
        return Ok(UserCredential::None);
    };
    let accounts = core.store.model_accounts(user_id).await?;
    let mut limited: Option<DateTime<Utc>> = None;
    let mut refused = false;
    let mut plan_error: Option<CredentialError> = None;
    if *provider == ModelProvider::Openai
        && let Some(plan) = account_of(&accounts, provider, &ModelAccountKind::Chatgpt)
    {
        match plan.standing(Utc::now()) {
            (PlanStatus::Limited, at) => limited = at,
            (PlanStatus::NeedsSignIn, _) => refused = true,
            _ => match plan_credential(core, user_id, plan.clone()).await {
                Ok(UserCredential::Usable(c)) => return Ok(UserCredential::Usable(c)),
                Ok(UserCredential::Limited { resets_at }) => limited = Some(resets_at),
                Ok(UserCredential::Refused) => refused = true,
                Ok(UserCredential::None) => {}
                // The plan cannot be used just now (OpenAI's sign-in server
                // is down, or the server lacks the key it was sealed with):
                // a working key of the user's goes on meanwhile. With none,
                // the error stands, since the plan may work at the retry.
                Err(e @ (CredentialError::Refresh | CredentialError::Unreadable)) => {
                    tracing::warn!(%user_id, error = %e, "model proxy: the ChatGPT plan cannot be used now; trying the user's key");
                    plan_error = Some(e);
                }
                Err(e) => return Err(e),
            },
        }
    }
    match key_of(
        ring,
        user_id,
        provider,
        account_of(&accounts, provider, &ModelAccountKind::ApiKey),
    )? {
        UserCredential::Usable(c) => return Ok(UserCredential::Usable(c)),
        UserCredential::Refused => refused = true,
        UserCredential::None | UserCredential::Limited { .. } => {}
    }
    if let Some(e) = plan_error {
        return Err(e);
    }
    Ok(match limited {
        Some(resets_at) => UserCredential::Limited { resets_at },
        None if refused => UserCredential::Refused,
        None => UserCredential::None,
    })
}

/// The user's own API key for `provider` alone: what a call goes on with
/// when the plan it ran on is used up.
pub async fn key_credential(
    core: &Core,
    user_id: Uuid,
    provider: &ModelProvider,
) -> Result<UserCredential, CredentialError> {
    let Some(ring) = core.config.secrets_keys.as_ref() else {
        return Ok(UserCredential::None);
    };
    let row = core
        .store
        .model_account(user_id, provider.as_str(), ModelAccountKind::ApiKey.as_str())
        .await?;
    key_of(ring, user_id, provider, row.as_ref())
}

/// A stored key as a call's credential.
fn key_of(
    ring: &KeyRing,
    user_id: Uuid,
    provider: &ModelProvider,
    row: Option<&ModelAccountRow>,
) -> Result<UserCredential, CredentialError> {
    let Some(row) = row else {
        return Ok(UserCredential::None);
    };
    if row.refused() {
        return Ok(UserCredential::Refused);
    }
    let secret = opened(ring, user_id, provider, row)?;
    Ok(UserCredential::Usable(ModelCredential {
        secret,
        paid_by: PaidBy::UserKey,
        stored: Some(row.sealed.nonce.clone()),
    }))
}

/// A stored account's credential, or [`CredentialError::Unreadable`].
fn opened(
    ring: &KeyRing,
    user_id: Uuid,
    provider: &ModelProvider,
    row: &ModelAccountRow,
) -> Result<Secret, CredentialError> {
    open_credential(ring, user_id, provider, &row.kind, &row.sealed).ok_or_else(|| {
        // The server's key ring lacks the key it was sealed with: the
        // operator's to fix (SECRETS_ENCRYPTION_KEYS), not the user's. The
        // account is left as it is, so it works again once the key is back.
        tracing::error!(%user_id, provider = provider.as_str(), kind = %row.kind,
            key_version = row.sealed.key_version, "a model account does not open with this server's keys");
        CredentialError::Unreadable
    })
}

/// A ChatGPT plan's credential: its access token, refreshed first when
/// it is about to expire.
async fn plan_credential(
    core: &Core,
    user_id: Uuid,
    row: ModelAccountRow,
) -> Result<UserCredential, CredentialError> {
    let ring = core
        .config
        .secrets_keys
        .as_ref()
        .ok_or(CredentialError::Refresh)?;
    let secret = opened(ring, user_id, &ModelProvider::Openai, &row)?;
    // Detached: a refresh rotates the refresh token, so once it starts it
    // must reach its commit even if the call that asked for it goes away;
    // dropped halfway, the new token would be lost and the old one spent.
    let core = core.clone();
    tokio::spawn(async move {
        let ring = core
            .config
            .secrets_keys
            .as_ref()
            .ok_or(CredentialError::Refresh)?;
        chatgpt::usable_token(&core, ring, user_id, row, secret).await
    })
    .await
    .unwrap_or(Err(CredentialError::Refresh))
}

/// Why [`credential`] has no answer.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    /// The database failed.
    #[error(transparent)]
    Store(#[from] crate::store::StoreError),
    /// OpenAI's sign-in server did not answer a refresh that was needed.
    #[error("refreshing the ChatGPT sign-in failed")]
    Refresh,
    /// The account was sealed with a key this server no longer has.
    #[error("the model account does not open with this server's keys")]
    Unreadable,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_opens_only_as_the_kind_it_was_sealed_as() {
        let config = crate::config::Config::for_tests();
        let ring = config.secrets_keys.as_ref().unwrap();
        let user = Uuid::new_v4();
        let openai = ModelProvider::Openai;
        let sealed =
            seal_credential(ring, user, &openai, &ModelAccountKind::ApiKey, "sk-proj-dummy").unwrap();
        assert_eq!(
            open_credential(ring, user, &openai, "api_key", &sealed)
                .unwrap()
                .expose(),
            "sk-proj-dummy"
        );
        assert!(open_credential(ring, user, &openai, "chatgpt", &sealed).is_none());
        assert!(open_credential(ring, user, &ModelProvider::Anthropic, "api_key", &sealed).is_none());
        assert!(open_credential(ring, Uuid::new_v4(), &openai, "api_key", &sealed).is_none());
    }

    #[test]
    fn labels_show_only_the_ends_of_a_key() {
        assert_eq!(
            key_label("sk-ant-api03-abcdefghijklmnopqrstuvwxyz-a1b2"),
            "sk-ant-api03…a1b2"
        );
        assert_eq!(key_label("short-key-1234"), "…1234");
        assert_eq!(key_label("abc"), "…abc");
    }
}
