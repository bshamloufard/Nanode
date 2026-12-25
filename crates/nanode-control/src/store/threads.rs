//! Threads: creation, messages (the idempotent insert), reads and patches.

use nanode_proto::common::{ErrorInfo, Harness, MessageMode, RepoRef, ThreadState};
use nanode_proto::events::{MessageUser, ThreadCreated, ThreadSpawned, TriggerReceived};
use nanode_proto::{ErrorCode, EventData};
use sqlx::PgConnection;
use uuid::Uuid;

use super::events::append_into;
use super::requests::StoredResponse;
use super::{
    Commits, Committed, NewEvent, Store, StoreError, StoreResult, THREAD_COLS, ThreadRow, not_running,
};

/// A thread to create.
#[derive(Debug, Clone)]
pub struct NewThread {
    /// Chosen by the client.
    pub id: Uuid,
    /// Its owner.
    pub user_id: Uuid,
    /// Title, already chosen.
    pub title: String,
    /// Repository, with `base_branch` filled in.
    pub repo: Option<RepoRef>,
    /// Model, already checked.
    pub model: String,
    /// Effort, already checked against the model; `None` for its default.
    pub effort: Option<String>,
    /// A first message: `client_msg_id`, text, mode.
    pub message: Option<(String, String, MessageMode)>,
    /// The thread it is started from, already checked to be the user's and
    /// to have no parent itself.
    pub parent_thread_id: Option<Uuid>,
    /// Made by `thread.start` (`threads.spawned`).
    pub spawned: bool,
    /// The program that runs its agent, for its life
    /// ([`crate::config::Config::harness`]).
    pub harness: Harness,
}

/// What creating a thread did.
#[derive(Debug)]
pub enum CreateOutcome {
    /// Created; its first events.
    Created(Committed),
    /// The same user already holds the id.
    Existing(ThreadRow),
    /// Another user holds the id.
    Taken,
    /// The message's `client_msg_id` already names a message of another
    /// thread. Nothing was created.
    MessageIdUsed,
    /// The user's account is being deleted. Nothing was created.
    AccountDeleting,
    /// `parent_thread_id` named no thread of the user's when the row was
    /// written (it was deleted since it was checked). Nothing was created.
    ParentNotFound,
}

impl Commits for CreateOutcome {
    fn committed(&self) -> Option<&Committed> {
        match self {
            Self::Created(committed) => Some(committed),
            _ => None,
        }
    }
}

/// What sending a message did.
#[derive(Debug)]
// Returned once per call and consumed at once; boxing buys nothing.
#[allow(clippy::large_enum_variant)]
pub enum MessageOutcome {
    /// Appended at `seq`.
    Appended {
        /// The `message.user` event's `seq`.
        seq: i64,
        /// What was committed.
        committed: Committed,
    },
    /// The same `client_msg_id` was accepted before, at `seq`.
    Repeat {
        /// The original `seq`.
        seq: i64,
    },
    /// No such thread for this user.
    NotFound,
    /// The thread is being deleted.
    Deleting,
}

impl Commits for MessageOutcome {
    fn committed(&self) -> Option<&Committed> {
        match self {
            Self::Appended { committed, .. } => Some(committed),
            Self::Repeat { .. } | Self::NotFound | Self::Deleting => None,
        }
    }
}

fn message_event(client_msg_id: &str, text: &str, mode: &MessageMode) -> StoreResult<NewEvent> {
    NewEvent::control(
        None,
        &EventData::MessageUser(MessageUser {
            client_msg_id: client_msg_id.to_owned(),
            text: text.to_owned(),
            mode: mode.clone(),
        }),
    )
}

/// Append `message.user` and record its `client_msg_id`. Returns `None`
/// when the id was taken meanwhile; the caller rolls back.
async fn insert_message(
    conn: &mut PgConnection,
    user_id: Uuid,
    thread_id: Uuid,
    message: (&str, &str, &MessageMode),
    committed: &mut Committed,
) -> StoreResult<Option<i64>> {
    let (client_msg_id, text, mode) = message;
    let seq = append_into(
        conn,
        thread_id,
        message_event(client_msg_id, text, mode)?,
        committed,
    )
    .await?;
    let inserted = sqlx::query(
        "INSERT INTO client_messages (user_id, client_msg_id, thread_id, seq) VALUES ($1, $2, $3, $4)
         ON CONFLICT (user_id, client_msg_id) DO NOTHING",
    )
    .bind(user_id)
    .bind(client_msg_id)
    .bind(thread_id)
    .bind(seq)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok((inserted == 1).then_some(seq))
}

/// What [`insert_thread`] did.
enum Inserted {
    /// The id is taken; nothing was written.
    Conflict,
    /// Written with the parent asked for.
    Ok,
    /// Written, but the parent asked for named no thread of the user's (the
    /// `thread_parent_exists` trigger left the link null). The caller rolls
    /// back.
    ParentGone,
}

async fn insert_thread(conn: &mut PgConnection, new: &NewThread) -> StoreResult<Inserted> {
    let repo = match &new.repo {
        Some(r) => Some(serde_json::to_value(r)?),
        None => None,
    };
    let row: Option<Option<Uuid>> = sqlx::query_scalar(
        "INSERT INTO threads (id, user_id, title, repo, model, effort, parent_thread_id, spawned, harness)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (id) DO NOTHING
         RETURNING parent_thread_id",
    )
    .bind(new.id)
    .bind(new.user_id)
    .bind(&new.title)
    .bind(repo)
    .bind(&new.model)
    .bind(&new.effort)
    .bind(new.parent_thread_id)
    .bind(new.spawned)
    .bind(new.harness.as_str())
    .fetch_optional(&mut *conn)
    .await?;
    Ok(match row {
        None => Inserted::Conflict,
        Some(stored) if stored == new.parent_thread_id => Inserted::Ok,
        Some(_) => Inserted::ParentGone,
    })
}

/// The new thread's `thread.created`.
fn created_event(new: &NewThread) -> StoreResult<NewEvent> {
    NewEvent::control(
        None,
        &EventData::ThreadCreated(ThreadCreated {
            title: new.title.clone(),
            repo: new.repo.clone(),
            model: new.model.clone(),
            parent_thread_id: new.parent_thread_id,
        }),
    )
}

/// A thread to start for another thread's `thread.start`
/// (daemon-protocol.md, Starting a thread).
#[derive(Debug, Clone)]
pub struct SpawnedThread {
    /// The new thread; `parent_thread_id` is the calling thread and
    /// `message` is `None`.
    pub new: NewThread,
    /// Its first input, a `trigger.received` with source `thread`.
    pub trigger: TriggerReceived,
    /// The `start_thread` tool call, for `thread.spawned`.
    pub item_id: Option<String>,
    /// The calling daemon connection's generation.
    pub generation: i64,
    /// The most threads the parent may start between two user messages.
    pub limit: i32,
}

/// What [`Store::spawn_thread`] did.
#[derive(Debug)]
pub enum SpawnOutcome {
    /// The thread was made: the stored answer, and what was committed in
    /// the parent's log and in the new thread's.
    Started {
        /// The answer, `{thread_id}`.
        answer: StoredResponse,
        /// `thread.spawned` in the parent's log.
        parent: Box<Committed>,
        /// `thread.created` and the trigger in the new thread's log.
        child: Box<Committed>,
    },
    /// Nothing was made: a refusal now stored for the key, or the answer an
    /// earlier attempt with the same key stored.
    Answered(StoredResponse),
}

impl Commits for SpawnOutcome {
    fn committed(&self) -> Option<&Committed> {
        match self {
            // The caller publishes the new thread's own.
            Self::Started { parent, .. } => Some(parent),
            Self::Answered(_) => None,
        }
    }
}

impl Store {
    /// Start a thread for the daemon request `key` of `parent_id`, in one
    /// transaction: the new thread's row, `thread.created` and first input;
    /// the parent's `spawn_count` and `thread.spawned`; and the stored
    /// answer. The parent's row is locked and checked here, under the
    /// user's lock: it must run at `generation`, have a turn open, have no
    /// parent itself and be under `limit`. When an answer is already stored
    /// for the key, nothing is made and that answer is returned.
    pub async fn spawn_thread(
        &self,
        parent_id: Uuid,
        key: &str,
        spawn: &SpawnedThread,
    ) -> StoreResult<SpawnOutcome> {
        const METHOD: &str = "thread.start";
        let new = &spawn.new;
        let mut tx = self.pool.begin().await?;
        // The user's lock first, then the parent's row, as the slot gate
        // takes them; a deletion of the account starts under the same lock.
        super::lifecycle::lock_user(&mut tx, new.user_id).await?;
        let turn = if super::accounts::account_deleting_in(&mut tx, new.user_id).await? {
            Err(ErrorInfo::new(
                ErrorCode::InvalidRequest,
                "The user's account is being deleted.",
            ))
        } else {
            let row: Option<ParentRow> = sqlx::query_as(
                "SELECT state, generation, open_turn_id, parent_thread_id, spawned, spawn_count
                 FROM threads WHERE id = $1 FOR UPDATE",
            )
            .bind(parent_id)
            .fetch_optional(&mut *tx)
            .await?;
            parent_may_spawn(row, spawn)
        };
        let turn = match turn {
            Ok(turn) => turn,
            Err(error) => {
                let (answer, _) = super::requests::finish(
                    self,
                    tx,
                    parent_id,
                    key,
                    METHOD,
                    error.into(),
                    Committed::none(),
                )
                .await?;
                return Ok(SpawnOutcome::Answered(answer));
            }
        };
        match insert_thread(&mut tx, new).await? {
            Inserted::Ok => {}
            // A fresh UUIDv7 is never taken, and the parent's row is locked
            // here; refuse rather than guess.
            Inserted::Conflict => {
                tx.rollback().await?;
                return Err(StoreError::Corrupt(format!("new thread id {} is taken", new.id)));
            }
            Inserted::ParentGone => {
                tx.rollback().await?;
                return Err(StoreError::Corrupt(format!(
                    "thread {parent_id} could not be linked as a parent"
                )));
            }
        }
        let mut child = Committed::none();
        append_into(&mut tx, new.id, created_event(new)?, &mut child).await?;
        let trigger = NewEvent::control(None, &EventData::TriggerReceived(spawn.trigger.clone()))?;
        append_into(&mut tx, new.id, trigger, &mut child).await?;
        sqlx::query("UPDATE threads SET spawn_count = spawn_count + 1 WHERE id = $1")
            .bind(parent_id)
            .execute(&mut *tx)
            .await?;
        let mut parent = Committed::none();
        let spawned = NewEvent::control(
            Some(turn),
            &EventData::ThreadSpawned(ThreadSpawned {
                thread_id: new.id,
                title: new.title.clone(),
                item_id: spawn.item_id.clone(),
            }),
        )?;
        append_into(&mut tx, parent_id, spawned, &mut parent).await?;
        let answer = StoredResponse::Ok {
            result: Some(serde_json::json!({ "thread_id": new.id })),
        };
        if super::requests::insert(&mut tx, parent_id, key, METHOD, &answer).await? {
            tx.commit().await?;
            return Ok(SpawnOutcome::Started {
                answer,
                parent: Box::new(parent),
                child: Box::new(child),
            });
        }
        // Another attempt with the same key committed first: its thread
        // stands and this one was never made.
        tx.rollback().await?;
        let stored = self
            .stored_request(parent_id, key)
            .await?
            .ok_or_else(|| StoreError::Corrupt("daemon request vanished".into()))?;
        Ok(SpawnOutcome::Answered(stored))
    }
}

/// The parent's `state`, `generation`, `open_turn_id`, `parent_thread_id`,
/// `spawned` and `spawn_count`.
type ParentRow = (String, i64, Option<Uuid>, Option<Uuid>, bool, i32);

/// The parent's open turn when it may start a thread now, else the
/// refusal: it must run at the connection's generation, and
/// [`may_start_thread`].
fn parent_may_spawn(row: Option<ParentRow>, spawn: &SpawnedThread) -> Result<Uuid, ErrorInfo> {
    let Some((state, generation, open_turn, parent, spawned, count)) = row else {
        return Err(ErrorInfo::new(ErrorCode::ThreadNotRunning, "No such thread."));
    };
    if generation != spawn.generation || !ThreadState::from(state.as_str()).admits_daemon() {
        return Err(not_running());
    }
    may_start_thread(open_turn, spawned || parent.is_some(), count, spawn.limit)
}

/// The open turn of a thread whose agent may start another, else the refusal:
/// it must have a turn open, not have been started by an agent itself
/// (`started`: `spawned` stays when the parent is deleted and the link goes),
/// and have started fewer than `limit` since the user last wrote.
pub(crate) fn may_start_thread(
    open_turn: Option<Uuid>,
    started: bool,
    count: i32,
    limit: i32,
) -> Result<Uuid, ErrorInfo> {
    let Some(turn) = open_turn else {
        return Err(ErrorInfo::new(
            ErrorCode::InvalidRequest,
            "A thread can be started only while a turn is open.",
        ));
    };
    if started {
        return Err(ErrorInfo::new(
            ErrorCode::InvalidRequest,
            "A thread started by an agent cannot start threads.",
        ));
    }
    if count >= limit {
        return Err(ErrorInfo::new(
            ErrorCode::QuotaExceeded,
            format!(
                "This thread has started {limit} threads since the user last wrote to it. The user must \
                 write to it before it can start more."
            ),
        ));
    }
    Ok(turn)
}

impl Store {
    /// The thread, whoever owns it.
    pub async fn thread(&self, id: Uuid) -> StoreResult<Option<ThreadRow>> {
        let sql = format!("SELECT {THREAD_COLS} FROM threads WHERE id = $1");
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The thread, if this user owns it.
    pub async fn user_thread(&self, user_id: Uuid, id: Uuid) -> StoreResult<Option<ThreadRow>> {
        Ok(self.thread(id).await?.filter(|t| t.user_id == user_id))
    }

    /// The user's threads, newest activity first; `deleting` ones hidden.
    pub async fn list_threads(&self, user_id: Uuid, include_archived: bool) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads
             WHERE user_id = $1 AND state <> 'deleting' AND ($2 OR archived_at IS NULL)
             ORDER BY last_activity_at DESC, id"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .bind(include_archived)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Create a thread with `thread.created` and, when given, its first
    /// message, in one transaction. Idempotent on the id.
    pub async fn create_thread(&self, new: &NewThread) -> StoreResult<CreateOutcome> {
        let mut tx = self.pool.begin().await?;
        // The user's lock, which starting an account's deletion takes too.
        super::lifecycle::lock_user(&mut tx, new.user_id).await?;
        if super::accounts::account_deleting_in(&mut tx, new.user_id).await? {
            tx.rollback().await?;
            return Ok(CreateOutcome::AccountDeleting);
        }
        let inserted = insert_thread(&mut tx, new).await?;
        if let Inserted::ParentGone = inserted {
            tx.rollback().await?;
            return Ok(CreateOutcome::ParentNotFound);
        }
        if let Inserted::Conflict = inserted {
            tx.rollback().await?;
            return Ok(match self.thread(new.id).await? {
                Some(t) if t.user_id == new.user_id => CreateOutcome::Existing(t),
                Some(_) => CreateOutcome::Taken,
                // Deleted between the insert and the read: report it taken
                // rather than invent a thread.
                None => CreateOutcome::Taken,
            });
        }
        let mut committed = Committed::none();
        append_into(&mut tx, new.id, created_event(new)?, &mut committed).await?;
        if let Some((id, text, mode)) = &new.message
            && insert_message(&mut tx, new.user_id, new.id, (id, text, mode), &mut committed)
                .await?
                .is_none()
        {
            // The client reused a client_msg_id of another thread. A thread
            // without the message it was created for would look empty.
            tx.rollback().await?;
            return Ok(CreateOutcome::MessageIdUsed);
        }
        tx.commit().await?;
        Ok(CreateOutcome::Created(committed))
    }

    /// Accept a message: the idempotent insert of data-model.md.
    pub async fn append_message(
        &self,
        user_id: Uuid,
        thread_id: Uuid,
        client_msg_id: &str,
        text: &str,
        mode: &MessageMode,
    ) -> StoreResult<MessageOutcome> {
        let mut tx = self.pool.begin().await?;
        // A repeat is answered as before whatever became of the thread, so
        // its `seq` is looked for first, and again when the thread is gone.
        let thread: Option<(Option<i64>, Uuid, String, i32)> = sqlx::query_as(
            "SELECT (SELECT seq FROM client_messages WHERE user_id = $2 AND client_msg_id = $3),
                    user_id, state, spawn_count
             FROM threads WHERE id = $1 FOR UPDATE",
        )
        .bind(thread_id)
        .bind(user_id)
        .bind(client_msg_id)
        .fetch_optional(&mut *tx)
        .await?;
        let spawn_count = match thread {
            Some((Some(seq), ..)) => return Ok(MessageOutcome::Repeat { seq }),
            Some((_, owner, ..)) if owner != user_id => return Ok(MessageOutcome::NotFound),
            Some((_, _, state, _)) if state == "deleting" => return Ok(MessageOutcome::Deleting),
            Some((.., spawn_count)) => spawn_count,
            None => {
                tx.rollback().await?;
                return Ok(match self.message_seq(user_id, client_msg_id).await? {
                    Some(seq) => MessageOutcome::Repeat { seq },
                    None => MessageOutcome::NotFound,
                });
            }
        };
        let mut committed = Committed::none();
        match insert_message(
            &mut tx,
            user_id,
            thread_id,
            (client_msg_id, text, mode),
            &mut committed,
        )
        .await?
        {
            Some(seq) => {
                // A message from the user lets CI wake the thread again,
                // and its agent start threads again (daemon-protocol.md,
                // Quotas).
                super::watches::reset_ci_failures(&mut tx, thread_id).await?;
                if spawn_count != 0 {
                    sqlx::query("UPDATE threads SET spawn_count = 0 WHERE id = $1")
                        .bind(thread_id)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
                Ok(MessageOutcome::Appended { seq, committed })
            }
            None => {
                tx.rollback().await?;
                let seq = self
                    .message_seq(user_id, client_msg_id)
                    .await?
                    .ok_or_else(|| StoreError::Corrupt("client message vanished".into()))?;
                Ok(MessageOutcome::Repeat { seq })
            }
        }
    }

    async fn message_seq(&self, user_id: Uuid, client_msg_id: &str) -> StoreResult<Option<i64>> {
        Ok(
            sqlx::query_scalar("SELECT seq FROM client_messages WHERE user_id = $1 AND client_msg_id = $2")
                .bind(user_id)
                .bind(client_msg_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Set the title or the archived flag. `None` when the thread is not
    /// the user's.
    pub async fn patch_thread(
        &self,
        user_id: Uuid,
        id: Uuid,
        title: Option<&str>,
        archived: Option<bool>,
        settings: Option<(&str, Option<&str>)>,
    ) -> StoreResult<Option<ThreadRow>> {
        // A new model and effort wait in `next_*`; the row's trigger moves
        // them into `model` and `effort` in this same write when the thread
        // is idle (data-model.md, Model changes).
        let (model, effort) = settings.map_or((None, None), |(m, e)| (Some(m), e));
        let sql = format!(
            "UPDATE threads SET
               title = COALESCE($3, title),
               archived_at = CASE WHEN $4::boolean IS NULL THEN archived_at
                                  WHEN $4 THEN COALESCE(archived_at, now()) ELSE NULL END,
               next_model = COALESCE($5, next_model),
               next_effort = CASE WHEN $5::text IS NULL THEN next_effort ELSE $6 END,
               rev = rev + CASE WHEN ($3::text IS NOT NULL AND $3 <> title)
                                  OR ($4::boolean IS NOT NULL AND $4 <> (archived_at IS NOT NULL))
                                  OR ($5::text IS NOT NULL
                                      AND ($5, $6::text) IS DISTINCT FROM
                                          (COALESCE(next_model, model),
                                           CASE WHEN next_model IS NULL THEN effort ELSE next_effort END))
                                THEN 1 ELSE 0 END
             WHERE id = $1 AND user_id = $2
             RETURNING {THREAD_COLS}"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(user_id)
            .bind(title)
            .bind(archived)
            .bind(model)
            .bind(effort)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The model a thread runs on now (`threads.model`), for telling its
    /// daemon before an input (daemon-protocol.md, Model changes).
    pub async fn thread_model(&self, id: Uuid) -> StoreResult<Option<String>> {
        Ok(sqlx::query_scalar("SELECT model FROM threads WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Move `last_read_seq` up to `seq`, capped at `last_seq`. `None` when the
    /// thread is not the user's.
    pub async fn mark_read(&self, user_id: Uuid, id: Uuid, seq: i64) -> StoreResult<Option<ThreadRow>> {
        let sql = format!(
            "UPDATE threads SET
               rev = rev + CASE WHEN LEAST(GREATEST(last_read_seq, $3), last_seq) <> last_read_seq
                                THEN 1 ELSE 0 END,
               last_read_seq = LEAST(GREATEST(last_read_seq, $3), last_seq)
             WHERE id = $1 AND user_id = $2
             RETURNING {THREAD_COLS}"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(user_id)
            .bind(seq)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The user changed `idle_to_warm_secs` or `warm_to_cold_secs`: bump
    /// `rev` on their threads whose `pauses_at` or `shuts_down_at` moved
    /// with it, and return them.
    pub async fn sleep_times_changed(&self, user_id: Uuid) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "UPDATE threads SET rev = rev + 1
             WHERE user_id = $1 AND ((state = 'active' AND open_turn_id IS NULL) OR state = 'warm')
             RETURNING {THREAD_COLS}"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Mirror the daemon's input mark. It only moves forward, and never past
    /// the newest input: a daemon cannot hold its thread awake by reporting
    /// a lower mark (only a restore, which the control plane records itself,
    /// sets it lower). Not part of the client's `Thread`, so `rev` does not
    /// move.
    pub async fn set_delivered_input_seq(
        &self,
        thread_id: Uuid,
        generation: i64,
        mark: i64,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE threads SET delivered_input_seq = LEAST($3, last_input_seq)
             WHERE id = $1 AND generation = $2 AND delivered_input_seq < LEAST($3, last_input_seq)",
        )
        .bind(thread_id)
        .bind(generation)
        .bind(mark)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A user used their `active` thread's machine (a live view, the
    /// desktop, a terminal): the idle clock starts again. With no turn open
    /// that moves `pauses_at`, so `rev` too, and the row is returned for a
    /// `thread.patch`; `None` otherwise. Nothing is done for a thread that
    /// is not the user's or not `active`.
    pub async fn touch_used(&self, user_id: Uuid, thread_id: Uuid) -> StoreResult<Option<ThreadRow>> {
        let sql = format!(
            "UPDATE threads SET last_used_at = now(),
               rev = rev + CASE WHEN open_turn_id IS NULL THEN 1 ELSE 0 END
             WHERE id = $1 AND user_id = $2 AND state = 'active'
             RETURNING {THREAD_COLS}"
        );
        let row: Option<ThreadRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.filter(|t| t.open_turn_id.is_none()))
    }

    /// Move `last_daemon_output_at` (activity for the turn limits).
    pub async fn touch_daemon_output(&self, thread_id: Uuid) -> StoreResult<()> {
        sqlx::query("UPDATE threads SET last_daemon_output_at = now() WHERE id = $1")
            .bind(thread_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
