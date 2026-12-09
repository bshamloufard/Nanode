//! Threads: creation, messages (the idempotent insert), reads and patches.

use nanode_proto::EventData;
use nanode_proto::common::{MessageMode, RepoRef};
use nanode_proto::events::{MessageUser, ThreadCreated};
use sqlx::PgConnection;
use uuid::Uuid;

use super::events::append_into;
use super::{Committed, NewEvent, Store, StoreError, StoreResult, THREAD_COLS, ThreadRow};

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
    let event = append_into(
        conn,
        thread_id,
        &message_event(client_msg_id, text, mode)?,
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
    .bind(event.seq)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok((inserted == 1).then_some(event.seq))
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
        let repo = match &new.repo {
            Some(r) => Some(serde_json::to_value(r).map_err(|e| StoreError::Corrupt(e.to_string()))?),
            None => None,
        };
        let inserted = sqlx::query(
            "INSERT INTO threads (id, user_id, title, repo, model, effort) VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(new.id)
        .bind(new.user_id)
        .bind(&new.title)
        .bind(repo)
        .bind(&new.model)
        .bind(&new.effort)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 0 {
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
        let created = NewEvent::control(
            None,
            &EventData::ThreadCreated(ThreadCreated {
                title: new.title.clone(),
                repo: new.repo.clone(),
                model: new.model.clone(),
                parent_thread_id: None,
            }),
        )?;
        append_into(&mut tx, new.id, &created, &mut committed).await?;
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
        if let Some(seq) = self.message_seq(user_id, client_msg_id).await? {
            return Ok(MessageOutcome::Repeat { seq });
        }
        let mut tx = self.pool.begin().await?;
        let state: Option<(Uuid, String)> =
            sqlx::query_as("SELECT user_id, state FROM threads WHERE id = $1 FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        match state {
            Some((owner, _)) if owner != user_id => return Ok(MessageOutcome::NotFound),
            None => return Ok(MessageOutcome::NotFound),
            Some((_, state)) if state == "deleting" => return Ok(MessageOutcome::Deleting),
            Some(_) => {}
        }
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
                // A message from the user lets CI wake the thread again.
                super::watches::reset_ci_failures(&mut tx, thread_id).await?;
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

    /// Move `last_daemon_output_at` (activity for the turn limits).
    pub async fn touch_daemon_output(&self, thread_id: Uuid) -> StoreResult<()> {
        sqlx::query("UPDATE threads SET last_daemon_output_at = now() WHERE id = $1")
            .bind(thread_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The newest input's `seq`.
    pub async fn last_input_seq(&self, thread_id: Uuid) -> StoreResult<i64> {
        Ok(
            sqlx::query_scalar("SELECT last_input_seq FROM threads WHERE id = $1")
                .bind(thread_id)
                .fetch_optional(&self.pool)
                .await?
                .unwrap_or(0),
        )
    }
}
