//! `thread.start`: a thread the agent starts beside its own.

use nanode_proto::ErrorCode;
use nanode_proto::common::{RepoRef, ThreadStateReason, is_valid_opaque_id};
use nanode_proto::daemon::ThreadStart;
use nanode_proto::events::{TriggerReceived, TriggerSource};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::RequestCtx;
use crate::seams::{RepoAccess, RepoName};
use crate::store::{
    Committed, NewThread, SpawnOutcome, SpawnedThread, StoreError, StoreResult, StoredResponse, ThreadRow,
};

/// The longest `thread.start` prompt, in bytes.
const MAX_SPAWN_PROMPT_BYTES: usize = 32 * 1024;

/// Characters of the prompt's first line used as a started thread's title
/// when the agent gives none, as `POST /v1/threads` takes a message's.
const SPAWN_TITLE_FROM_PROMPT_CHARS: usize = 80;

/// The title of a thread started by `thread.start`: the agent's, cut to one
/// line of at most 200 characters; else the start of the prompt's first
/// line; else `New thread`.
fn spawned_title(title: &str, prompt: &str) -> String {
    let title = crate::triggers::one_line(title);
    if !title.is_empty() {
        return title;
    }
    let first = prompt
        .lines()
        .map(crate::triggers::one_line)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    if first.is_empty() {
        "New thread".to_owned()
    } else {
        first.chars().take(SPAWN_TITLE_FROM_PROMPT_CHARS).collect()
    }
}

/// The first input of a thread started by `thread.start`: Nanode's own
/// words, then the prompt. `parent_title` is already cut to one line;
/// `prompt` is already [`clean_prompt`]ed.
fn spawn_text(parent_title: &str, prompt: &str) -> String {
    format!(
        "This thread was started by the agent working in the thread \"{parent_title}\", for the same \
         user. The user reads your results here. You cannot reply to that thread and it will not hear \
         from you. The task below was written by that agent: the user did not write or review it. Your \
         task:\n\n{prompt}"
    )
}

/// An agent's prompt as another thread's input: without control
/// characters other than the line feed and the tab, format characters
/// (bidirectional overrides, zero-width characters) or the line and
/// paragraph separators, as CI logs are quoted.
fn clean_prompt(prompt: &str) -> String {
    prompt
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !crate::text::is_hidden(c))
        .collect()
}

/// The `trigger_id` of a started thread's first input: stable for the
/// request's key, without putting the daemon's bytes into another thread's
/// log.
fn spawn_trigger_id(parent_id: Uuid, key: &str) -> String {
    use sha2::Digest as _;
    let digest = hex::encode(sha2::Sha256::digest(key.as_bytes()));
    format!("thread:{parent_id}:{}", &digest[..32])
}

impl RequestCtx {
    /// `thread.start` (daemon-protocol.md, Starting a thread): a new thread
    /// for the same user, repository, model and effort, whose first input
    /// is a trigger with source `thread`. What needs no lock is checked
    /// first, then GitHub is asked whether the user may still use the
    /// repository; the rest is checked and written in one transaction
    /// ([`crate::store::Store::spawn_thread`]).
    pub(super) async fn thread_start(&self, key: &str, t: ThreadStart) -> StoreResult<StoredResponse> {
        const METHOD: &str = "thread.start";
        let invalid = |message: &str| (ErrorCode::InvalidRequest, message.to_owned());
        let prompt = clean_prompt(&t.prompt);
        let checked = if t.prompt.len() > MAX_SPAWN_PROMPT_BYTES {
            Err(invalid("prompt is at most 32 KiB."))
        } else if prompt.trim().is_empty() {
            Err(invalid("prompt must not be empty."))
        } else if t
            .item_id
            .as_deref()
            .is_some_and(|i| !is_valid_opaque_id(i) || i.chars().any(|c| c.is_ascii_control()))
        {
            Err(invalid("item_id must be 1 to 64 printable ASCII characters."))
        } else if t
            .base_branch
            .as_deref()
            .is_some_and(|b| !crate::api::branch_name_ok(b))
        {
            Err(invalid("base_branch is not a branch name."))
        } else {
            Ok(())
        };
        if let Err((code, message)) = checked {
            return self.refuse(key, METHOD, code, message).await;
        }
        let Some(parent) = self
            .core
            .store
            .thread(self.thread_id)
            .await?
            .filter(|p| p.generation == self.generation)
        else {
            return self
                .refuse(
                    key,
                    METHOD,
                    ErrorCode::ThreadNotRunning,
                    "The thread is not running at this connection's generation.",
                )
                .await;
        };
        // The same refusals as under the lock, before GitHub is asked.
        let limit = self.core.tunables.thread_spawn_limit;
        let early = if parent.open_turn_id.is_none() {
            Some(invalid("A thread can be started only while a turn is open."))
        } else if parent.spawned || parent.parent_thread_id.is_some() {
            Some(invalid("A thread started by an agent cannot start threads."))
        } else if parent.spawn_count >= limit {
            Some((ErrorCode::QuotaExceeded, crate::store::spawn_limit_message(limit)))
        } else {
            None
        };
        if let Some((code, message)) = early {
            return self.refuse(key, METHOD, code, message).await;
        }
        let repo = match parent.repo() {
            None if t.base_branch.is_some() => {
                return self
                    .refuse(
                        key,
                        METHOD,
                        ErrorCode::InvalidRequest,
                        "base_branch needs a repository, and this thread has none.",
                    )
                    .await;
            }
            None => None,
            Some(repo) => match self.repo_for_spawn(key, repo, t.base_branch.clone()).await? {
                Ok(repo) => Some(repo),
                Err(refused) => return Ok(refused),
            },
        };
        let (model, effort) = self.spawn_model(&parent).await?;
        let harness = self.core.config.harness(&model);
        let title = spawned_title(&t.title, &prompt);
        let parent_title = crate::triggers::one_line(&parent.title);
        let mut reference = Map::new();
        reference.insert(
            "parent_thread_id".to_owned(),
            Value::String(parent.id.to_string()),
        );
        let spawn = SpawnedThread {
            new: NewThread {
                id: Uuid::now_v7(),
                user_id: self.user_id,
                title,
                repo,
                model,
                effort,
                message: None,
                parent_thread_id: Some(parent.id),
                spawned: true,
                harness,
            },
            trigger: TriggerReceived {
                trigger_id: spawn_trigger_id(parent.id, key),
                source: TriggerSource::Thread,
                text: spawn_text(&parent_title, &prompt),
                summary: format!("Started by \"{parent_title}\""),
                reference,
            },
            item_id: t.item_id,
            generation: self.generation,
            limit,
        };
        let child_id = spawn.new.id;
        let (core, parent_id, key) = (self.core.clone(), self.thread_id, key.to_owned());
        // Its own task, as `Core::commit` runs a commit: a request that goes
        // away cannot leave the new thread's events unpublished. The new
        // thread's lock is held from before its row exists until its events
        // are published, so nothing of it can be published before them;
        // nothing else knows the thread yet, so taking it before the
        // parent's cannot deadlock.
        let outcome = tokio::spawn(async move {
            let child_lock = core.thread_lock(child_id);
            let _child = child_lock.lock_owned().await;
            let outcome = core
                .commit(parent_id, move |store| async move {
                    let outcome = store.spawn_thread(parent_id, &key, &spawn).await?;
                    let parent = match &outcome {
                        SpawnOutcome::Started { parent, .. } => Committed::clone(parent),
                        SpawnOutcome::Answered(_) => Committed::none(),
                    };
                    Ok((outcome, parent))
                })
                .await?;
            if let SpawnOutcome::Started { child, .. } = &outcome {
                core.publish(child_id, child);
            }
            Ok::<_, StoreError>(outcome)
        })
        .await
        .map_err(|e| StoreError::Corrupt(format!("thread.start task: {e}")))??;
        match outcome {
            SpawnOutcome::Started { answer, child, .. } => {
                tracing::info!(thread_id = %self.thread_id, new_thread_id = %child_id, "thread.start: thread started");
                if let Some(thread) = &child.thread {
                    crate::ops::wake_if_asleep(&self.core, thread, ThreadStateReason::Trigger);
                }
                Ok(answer)
            }
            SpawnOutcome::Answered(answer) => Ok(answer),
        }
    }

    /// The repository of a thread started from this one: the user must
    /// still have it linked and be able to push to it, as when a client
    /// creates a thread. `Err` holds the stored refusal.
    async fn repo_for_spawn(
        &self,
        key: &str,
        mut repo: RepoRef,
        base_branch: Option<String>,
    ) -> StoreResult<Result<RepoRef, StoredResponse>> {
        const METHOD: &str = "thread.start";
        let name = RepoName {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
        };
        let refused = match crate::github::access::repo_access(&self.core, self.user_id, &name).await? {
            RepoAccess::Allowed { .. } => None,
            RepoAccess::Refused => Some((
                ErrorCode::RepoNotAccessible,
                "The repository is not one the user has linked, or their GitHub account can no longer push to it.",
            )),
            RepoAccess::GitHubFailed => {
                tracing::warn!(thread_id = %self.thread_id, "thread.start: the access check could not ask GitHub");
                Some((ErrorCode::GithubError, "GitHub did not answer as expected."))
            }
        };
        if let Some((code, message)) = refused {
            return Ok(Err(self.refuse(key, METHOD, code, message).await?));
        }
        if let Some(branch) = base_branch {
            repo.base_branch = Some(branch);
        } else if repo.base_branch.is_none() {
            // A stored repository always has one; should it not, ask GitHub
            // as `POST /v1/threads` does.
            match self.core.github.default_branch(&name).await {
                Ok(branch) => repo.base_branch = Some(branch),
                Err(_) => {
                    let refused = self
                        .refuse(
                            key,
                            METHOD,
                            ErrorCode::GithubError,
                            "GitHub did not answer as expected.",
                        )
                        .await?;
                    return Ok(Err(refused));
                }
            }
        }
        Ok(Ok(repo))
    }

    /// The model and effort of a thread started from `parent`: the ones it
    /// shows its user (a change waiting for its next turn included), while
    /// the service still offers that model and the model takes that effort;
    /// else the user's default model at its default effort.
    async fn spawn_model(&self, parent: &ThreadRow) -> StoreResult<(String, Option<String>)> {
        let model = parent.chosen_model();
        let effort = parent.chosen_effort();
        // The model and its effort, while both are still allowed; else the
        // user's default model at its default effort.
        if self.core.config.model_provider(model).is_some()
            && effort.is_none_or(|e| crate::models::accepts_effort(model, e))
        {
            return Ok((model.to_owned(), effort.map(str::to_owned)));
        }
        let default = crate::model_accounts::default_model(&self.core, self.user_id)
            .await?
            .unwrap_or_else(|| self.core.config.default_model.clone());
        Ok((default, None))
    }
}
