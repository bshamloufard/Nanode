//! The thread routes: create, list, read, change and delete, and what a client
//! asks of one.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use nanode_proto::ErrorCode;
use nanode_proto::client::{
    CreateThread, DecideApproval, EventsPage, EventsQuery, ListThreadsQuery, MarkRead, MessageAccepted,
    NewMessage, PatchThread, Thread, ThreadList,
};
use nanode_proto::common::{ThreadState, ThreadStateReason};
use nanode_proto::text::cut_to_chars;
use uuid::Uuid;

use super::settings::{listed_model, user_default_model};
use super::{Body, P, Q, User, github_failure, repo_refused, visible_thread};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::ops;
use crate::seams::{GitHubError, RepoAccess, RepoName};
use crate::store::{CreateOutcome, NewThread, ThreadRow};

/// Characters of the first message used as a thread's title.
const TITLE_FROM_MESSAGE_CHARS: usize = 80;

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

pub(super) async fn create_thread(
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
        Some(m) => listed_model(&core, user, m, None).await?,
        None => user_default_model(&core, user).await?,
    };
    let harness = core.config.harness(&model);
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

pub(super) async fn list_threads(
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

pub(super) async fn get_thread(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
) -> ApiResult<Json<Thread>> {
    Ok(Json(visible_thread(&core, user, id).await?.to_api()))
}

/// `DELETE /v1/threads/{id}`: 202 once the thread is `deleting` (also when
/// it already was); the reaper carries the deletion on. 404 once it is gone.
pub(super) async fn delete_thread(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
) -> ApiResult<StatusCode> {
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

pub(super) async fn patch_thread(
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
                Some(m) => listed_model(&core, user, m, Some(&current.harness())).await?,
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
    core.hub.thread_patch(&thread);
    Ok(Json(thread.to_api()))
}

pub(super) async fn mark_read(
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
    core.hub.thread_patch(&thread);
    Ok(StatusCode::NO_CONTENT)
}

/// [`EventsQuery`] with a signed `limit`, so a negative one is clamped like
/// a too large one instead of failing to parse.
#[derive(serde::Deserialize)]
pub(super) struct RawEventsQuery {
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

pub(super) async fn events(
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

pub(super) async fn send_message(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
    Body(m): Body<NewMessage>,
) -> ApiResult<(StatusCode, Json<MessageAccepted>)> {
    let mode = m.mode_or_default();
    let seq = ops::send_message(&core, user, id, &m.client_msg_id, &m.text, mode).await?;
    Ok((StatusCode::ACCEPTED, Json(MessageAccepted { seq })))
}

pub(super) async fn abort(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
) -> ApiResult<StatusCode> {
    ops::abort(&core, user, id).await?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn pause(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
) -> ApiResult<StatusCode> {
    ops::pause(&core, user, id).await?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn wake(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
) -> ApiResult<StatusCode> {
    ops::wake(&core, user, id).await?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn decide(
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
