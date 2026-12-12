//! The HTTP API (client-protocol.md, HTTP API) and the reaper's cron
//! endpoints (data-model.md, The reaper). The usage routes are in
//! `metering`, the device routes in `push`, the artifact URL in `artifacts`,
//! files and diff in `files`, secrets in `secrets`, GitHub linking in
//! `github::link`, the webhook in `webhooks`, and the desktop routes in
//! `desktop` (mounted by `app` with a longer timeout).

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use nanode_proto::client::{
    CreateThread, DecideApproval, EventsPage, EventsQuery, Health, Limits, ListThreadsQuery, MarkRead, Me,
    MessageAccepted, ModelList, NewMessage, PatchThread, Settings, SettingsPatch, Thread, ThreadList,
};
use nanode_proto::common::{ThreadState, ThreadStateReason};
use nanode_proto::text::cut_to_chars;
use nanode_proto::{ErrorCode, Harness, ModelProvider};
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::model_accounts::RunFor;
use crate::ops;
use crate::seams::{GitHubError, RepoAccess, RepoName};
use crate::store::{CreateOutcome, NewThread, ThreadRow};

/// Characters of the first message used as a thread's title.
const TITLE_FROM_MESSAGE_CHARS: usize = 80;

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

fn title_for(create: &CreateThread) -> String {
    if let Some(title) = create.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return title.to_owned();
    }
    if let Some(message) = &create.message {
        let first = message
            .text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        if !first.is_empty() {
            return cut_to_chars(first, TITLE_FROM_MESSAGE_CHARS).to_owned();
        }
    }
    "New thread".to_owned()
}

/// The longest branch name taken, in bytes.
const MAX_BRANCH_BYTES: usize = 255;

/// Whether `name` can be a branch to start from: git's rules for a ref
/// name (`git check-ref-format`), and never one git could read as an
/// option. A client's `repo.base_branch` and the agent's
/// `thread.start.base_branch` are both checked with it.
pub(crate) fn branch_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_BRANCH_BYTES
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && name != "@"
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("@{")
        && !name.contains("/.")
        && !name
            .chars()
            .any(|c| c.is_ascii_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
}

/// 400 `invalid_request` unless [`branch_name_ok`].
fn check_branch(name: &str) -> ApiResult<()> {
    if branch_name_ok(name) {
        Ok(())
    } else {
        Err(ApiError::invalid("repo.base_branch is not a branch name."))
    }
}

/// `model` when `GET /v1/models` lists it (a thread may run on no other)
/// and the user can run it now (400 `model_account_missing` when not). A
/// Claude Code thread may change only to another of Anthropic's models
/// (400 `invalid_request`; decision 0032).
async fn listed_model(core: &Core, user: Uuid, model: &str, run_for: RunFor<'_>) -> ApiResult<String> {
    let Some(provider) = core.config.model_provider(model) else {
        return Err(ApiError::new(ErrorCode::UnknownModel, "No such model."));
    };
    if run_for == RunFor::Thread(&Harness::ClaudeCode) && provider != ModelProvider::Anthropic {
        return Err(ApiError::invalid(
            "This thread runs Claude Code, which runs only Anthropic's models.",
        ));
    }
    if !crate::model_accounts::can_run_model(core, user, model, run_for).await? {
        return Err(crate::model_accounts::account_missing(model));
    }
    Ok(model.to_owned())
}

/// `effort` when `model` takes it; none leaves the model's default.
fn model_effort(model: &str, effort: Option<&str>) -> ApiResult<Option<String>> {
    match effort {
        None => Ok(None),
        Some(e) if crate::models::accepts_effort(model, e) => Ok(Some(e.to_owned())),
        Some(_) => Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!("{model} does not take that effort."),
        )),
    }
}

/// The model of a thread created without one ([`crate::model_accounts::default_model`]),
/// or 400 `model_account_missing` when the user can run none.
async fn user_default_model(core: &Core, user: Uuid) -> ApiResult<String> {
    match crate::model_accounts::default_model(core, user).await? {
        Some(m) => Ok(m),
        None => Err(crate::model_accounts::account_missing(&core.config.default_model)),
    }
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

async fn create_thread(
    State(core): State<Core>,
    User(user): User,
    Body(create): Body<CreateThread>,
) -> ApiResult<Response> {
    // A repeat of the same id answers with what exists, before any check;
    // another user's id is refused before GitHub is asked anything.
    if let Some(existing) = core.store.thread(create.id).await? {
        if existing.user_id != user {
            return Err(thread_id_taken());
        }
        return Ok((StatusCode::OK, Json(existing.to_api())).into_response());
    }
    if let Some(m) = &create.message {
        ops::check_message(&m.client_msg_id, &m.text)?;
    }
    let model = match &create.model {
        Some(m) => listed_model(&core, user, m, RunFor::NewThread).await?,
        None => user_default_model(&core, user).await?,
    };
    let harness = crate::model_accounts::claude_plan::harness_for(&core, user, &model).await?;
    let effort = model_effort(&model, create.effort.as_deref())?;
    // A parent is one of the user's threads that has none itself and was
    // not started by an agent (daemon-protocol.md, Starting a thread:
    // depth 1).
    if let Some(parent) = create.parent_thread_id
        && let parent = visible_thread(&core, user, parent).await?
        && (parent.spawned || parent.parent_thread_id.is_some())
    {
        return Err(ApiError::invalid(
            "parent_thread_id names a thread that was itself started from another.",
        ));
    }
    let repo = match create.repo.clone() {
        None => None,
        Some(mut repo) => {
            if let Some(branch) = &repo.base_branch {
                check_branch(branch)?;
            }
            let name = RepoName {
                owner: repo.owner.clone(),
                name: repo.name.clone(),
            };
            // The App being installed on the repository is not enough: the
            // user must have linked it and still be able to push to it.
            match crate::github::access::repo_access(&core, user, &name).await? {
                RepoAccess::Allowed { .. } => {}
                RepoAccess::Refused => return Err(repo_refused()),
                RepoAccess::GitHubFailed => {
                    return Err(github_failure(&GitHubError::Upstream { status: None }));
                }
            }
            if repo.base_branch.is_none() {
                repo.base_branch = Some(
                    core.github
                        .default_branch(&name)
                        .await
                        .map_err(|e| github_failure(&e))?,
                );
            }
            Some(repo)
        }
    };
    let new = NewThread {
        id: create.id,
        user_id: user,
        title: title_for(&create),
        repo,
        model,
        effort,
        message: create
            .message
            .as_ref()
            .map(|m: &NewMessage| (m.client_msg_id.clone(), m.text.clone(), m.mode_or_default())),
        parent_thread_id: create.parent_thread_id,
        spawned: false,
        harness,
    };
    let has_message = new.message.is_some();
    let thread_id = new.id;
    let outcome = core
        .commit(thread_id, move |store| async move {
            let outcome = store.create_thread(&new).await?;
            let committed = match &outcome {
                CreateOutcome::Created(c) => c.clone(),
                _ => Default::default(),
            };
            Ok((outcome, committed))
        })
        .await?;
    match outcome {
        CreateOutcome::Created(committed) => {
            let mut thread = committed.thread.ok_or_else(ApiError::internal)?;
            // A thread with a message starts now, and the answer says so: a
            // thread answered as `cold` reads as shut down until it wakes.
            if has_message {
                match core.start(thread.id, ThreadStateReason::UserMessage).await {
                    Ok(()) => {
                        if let Some(started) = core.store.thread(thread.id).await? {
                            thread = started;
                        }
                    }
                    // The thread exists: the reaper wakes it for its message.
                    Err(e) => {
                        tracing::warn!(thread_id = %thread.id, error = %e, "starting a new thread failed")
                    }
                }
            }
            Ok((StatusCode::CREATED, Json(thread.to_api())).into_response())
        }
        CreateOutcome::Existing(thread) => Ok((StatusCode::OK, Json(thread.to_api())).into_response()),
        CreateOutcome::Taken => Err(thread_id_taken()),
        CreateOutcome::MessageIdUsed => Err(ApiError::invalid(
            "message.client_msg_id is already used by a message of another thread.",
        )),
        CreateOutcome::AccountDeleting => Err(crate::account::account_deleting()),
        // The parent went between the check above and the insert.
        CreateOutcome::ParentNotFound => Err(ApiError::thread_not_found()),
    }
}

fn thread_id_taken() -> ApiError {
    ApiError::new(ErrorCode::ThreadIdTaken, "Another thread already has this id.")
}

async fn list_threads(
    State(core): State<Core>,
    User(user): User,
    Q(q): Q<ListThreadsQuery>,
) -> ApiResult<Json<ThreadList>> {
    let rows = core
        .store
        .list_threads(user, q.include_archived.unwrap_or(false))
        .await?;
    Ok(Json(ThreadList {
        threads: rows.iter().map(ThreadRow::to_api).collect(),
    }))
}

/// The user's thread, hiding one being deleted.
pub(crate) async fn visible_thread(core: &Core, user: Uuid, id: Uuid) -> ApiResult<ThreadRow> {
    core.store
        .user_thread(user, id)
        .await?
        .filter(|t| t.state() != ThreadState::Deleting)
        .ok_or_else(ApiError::thread_not_found)
}

async fn get_thread(State(core): State<Core>, User(user): User, P(id): P<Uuid>) -> ApiResult<Json<Thread>> {
    Ok(Json(visible_thread(&core, user, id).await?.to_api()))
}

/// `DELETE /v1/threads/{id}`: 202 once the thread is `deleting` (also when
/// it already was); the reaper carries the deletion on. 404 once it is gone.
async fn delete_thread(State(core): State<Core>, User(user): User, P(id): P<Uuid>) -> ApiResult<StatusCode> {
    let thread = core
        .store
        .user_thread(user, id)
        .await?
        .ok_or_else(ApiError::thread_not_found)?;
    if thread.state() != ThreadState::Deleting {
        core.delete_thread(id).await?;
    }
    Ok(StatusCode::ACCEPTED)
}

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
async fn cron_tick(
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
async fn cron_sweep(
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

async fn patch_thread(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
    Body(patch): Body<PatchThread>,
) -> ApiResult<Json<Thread>> {
    let current = ops::writable_thread(&core, user, id).await?;
    let title = patch.title.as_deref().map(str::trim);
    if title.is_some_and(str::is_empty) {
        return Err(ApiError::invalid("title must not be empty."));
    }
    // Model and effort are set together, from the thread's next turn: a
    // model alone runs at its default effort, an effort alone keeps the
    // model (client-protocol.md, Changing the model).
    let settings = match (&patch.model, &patch.effort) {
        (None, None) => None,
        (model, effort) => {
            let model = match model {
                Some(m) => listed_model(&core, user, m, RunFor::Thread(&current.harness())).await?,
                None => current.chosen_model().to_owned(),
            };
            let effort = model_effort(&model, effort.as_deref())?;
            Some((model, effort))
        }
    };
    // Seat (phase 3): archiving also lets the reaper archive the sandbox.
    let thread = core
        .store
        .patch_thread(
            user,
            id,
            title,
            patch.archived,
            settings.as_ref().map(|(m, e)| (m.as_str(), e.as_deref())),
        )
        .await?
        .ok_or_else(ApiError::thread_not_found)?;
    core.hub.thread_patch(&thread.to_api(), user);
    Ok(Json(thread.to_api()))
}

async fn mark_read(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
    Body(read): Body<MarkRead>,
) -> ApiResult<StatusCode> {
    ops::writable_thread(&core, user, id).await?;
    let thread = core
        .store
        .mark_read(user, id, read.seq)
        .await?
        .ok_or_else(ApiError::thread_not_found)?;
    core.hub.thread_patch(&thread.to_api(), user);
    Ok(StatusCode::NO_CONTENT)
}

/// [`EventsQuery`] with a signed `limit`, so a negative one is clamped like
/// a too large one instead of failing to parse.
#[derive(serde::Deserialize)]
struct RawEventsQuery {
    after_seq: Option<i64>,
    before_seq: Option<i64>,
    limit: Option<i64>,
}

impl RawEventsQuery {
    fn into_query(self) -> EventsQuery {
        EventsQuery {
            after_seq: self.after_seq,
            before_seq: self.before_seq,
            limit: self.limit.map(|l| u32::try_from(l.max(1)).unwrap_or(u32::MAX)),
        }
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

async fn events(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
    Q(q): Q<RawEventsQuery>,
) -> ApiResult<Json<EventsPage>> {
    let page = q
        .into_query()
        .resolve()
        .map_err(|_| ApiError::invalid("Give after_seq or before_seq, not both."))?;
    let thread = visible_thread(&core, user, id).await?;
    let events = core.store.events_page(id, page).await?;
    Ok(Json(EventsPage {
        events,
        last_seq: thread.last_seq,
    }))
}

async fn send_message(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
    Body(m): Body<NewMessage>,
) -> ApiResult<(StatusCode, Json<MessageAccepted>)> {
    let mode = m.mode_or_default();
    let seq = ops::send_message(&core, user, id, &m.client_msg_id, &m.text, mode).await?;
    Ok((StatusCode::ACCEPTED, Json(MessageAccepted { seq })))
}

async fn abort(State(core): State<Core>, User(user): User, P(id): P<Uuid>) -> ApiResult<StatusCode> {
    ops::abort(&core, user, id).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn pause(State(core): State<Core>, User(user): User, P(id): P<Uuid>) -> ApiResult<StatusCode> {
    ops::pause(&core, user, id).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn wake(State(core): State<Core>, User(user): User, P(id): P<Uuid>) -> ApiResult<StatusCode> {
    ops::wake(&core, user, id).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn decide(
    State(core): State<Core>,
    User(user): User,
    P((id, approval_id)): P<(Uuid, String)>,
    Body(d): Body<DecideApproval>,
) -> ApiResult<StatusCode> {
    let approval_id = Uuid::parse_str(&approval_id)
        .map_err(|_| ApiError::new(ErrorCode::ApprovalNotFound, "No such approval."))?;
    ops::decide(&core, user, id, approval_id, d.decision).await?;
    Ok(StatusCode::NO_CONTENT)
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

async fn me(State(core): State<Core>, User(user): User) -> ApiResult<Json<Me>> {
    Ok(Json(Me {
        user_id: user,
        settings: settings_of(&core, user).await?,
        limits: limits(&core),
    }))
}

async fn patch_settings(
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
        listed_model(&core, user, model, RunFor::NewThread).await?;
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
            core.hub.thread_patch(&thread.to_api(), user);
        }
    }
    if patch.max_active_threads.is_some() {
        // A raised cap starts queued threads at once.
        core.slot_freed(user);
    }
    Ok(Json(saved.to_api(&core.config.default_model)))
}

async fn models(State(core): State<Core>, User(user): User) -> ApiResult<Json<ModelList>> {
    let accounts = core.store.model_accounts(user).await?;
    let plan = core.store.claude_plan(user).await?;
    Ok(Json(ModelList {
        models: crate::models::list(core.config.models(), |p| {
            crate::model_accounts::can_start(&core, &accounts, plan.as_ref(), p)
        }),
    }))
}
