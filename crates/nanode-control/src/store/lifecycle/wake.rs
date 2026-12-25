//! Into `waking` through the gate, from one attempt to the next, and on to
//! `active` once the daemon has taken over.

use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::common::{ThreadState, ThreadStateReason};
use nanode_proto::events::{Notice, NoticeLevel};
use nanode_proto::{ErrorCode, EventData};
use sqlx::PgConnection;
use uuid::Uuid;

use super::gate::{Candidate, WaitWhy, enqueue, lock_all_slots, reuses_machine, wait_reason};
use super::{Move, cas_state, lock_user, secs};
use crate::store::events::append_into;
use crate::store::{Commits, Committed, NewEvent, Store, StoreError, StoreResult};

/// What an attempt to move a thread into `waking` did.
#[derive(Debug)]
pub enum WakeBegin {
    /// Moved into `waking`, with the generation to drive.
    Woken(WakeStep),
    /// Queued: `waiting_for_slot_at` is set.
    Waiting {
        /// What was committed.
        committed: Committed,
        /// Why it waits.
        why: WaitWhy,
        /// The thread's owner.
        user_id: Uuid,
    },
    /// Already `waking`, `active` or `pausing`.
    Awake,
    /// `archiving` or `deleting` (the step in flight wakes it when it ends),
    /// gone, or its user's account is being deleted.
    NotNow,
}

impl Commits for WakeBegin {
    fn committed(&self) -> Option<&Committed> {
        match self {
            Self::Woken(step) => step.committed(),
            Self::Waiting { committed, .. } => Some(committed),
            Self::Awake | Self::NotNow => None,
        }
    }
}

/// How a generation gets its machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeWay {
    /// A new machine: create it, start the daemon, and restore
    /// `threads.restore_n` when it is set.
    Fresh,
    /// The paused machine of this generation: resume it.
    Resume,
}

/// A generation to drive. For [`WakeWay::Fresh`] its sandbox row was
/// written before any provider call (data-model.md, Rules).
#[derive(Debug)]
pub struct WakeStep {
    /// What was committed.
    pub committed: Committed,
    /// The generation.
    pub generation: i64,
    /// Its `sandboxes` row.
    pub sandbox_id: Uuid,
    /// `nanode-{thread_id}-{generation}`.
    pub key: String,
    /// Attempts so far, this one included.
    pub attempts: i32,
    /// Create or resume.
    pub way: WakeWay,
}

impl Commits for WakeStep {
    fn committed(&self) -> Option<&Committed> {
        Some(&self.committed)
    }
}

/// What a failed resume of a paused machine holding unsaved work leads to.
#[derive(Debug)]
pub enum ResumeRetry {
    /// Back to `warm`; the resume is tried again after `resume_retry_at`.
    Later(Box<Committed>),
    /// The attempts are used up: the caller fails the thread, keeping the
    /// machine.
    Exhausted,
}

impl Commits for ResumeRetry {
    fn committed(&self) -> Option<&Committed> {
        match self {
            Self::Later(committed) => Some(committed),
            Self::Exhausted => None,
        }
    }
}

/// Bump the generation, set the waking deadline, choose the capsule to
/// restore (`restore`, or else the latest) and write the new sandbox row.
/// The thread must be `waking` at generation `from_generation`.
pub(super) async fn new_generation(
    conn: &mut PgConnection,
    thread_id: Uuid,
    from_generation: i64,
    deadline: Duration,
    (provider, size): (&str, &str),
    restore: Option<i64>,
) -> StoreResult<Option<WakeStep>> {
    let sandbox_id = Uuid::now_v7();
    let row: Option<(i64, i32)> = sqlx::query_as(
        "UPDATE threads SET generation = generation + 1, wake_attempts = wake_attempts + 1,
           state_deadline = now() + make_interval(secs => $3), sandbox_id = $4,
           restore_n = COALESCE($5, capsule_n), restore_fallback_n = NULL
         WHERE id = $1 AND state = 'waking' AND generation = $2
         RETURNING generation, wake_attempts",
    )
    .bind(thread_id)
    .bind(from_generation)
    .bind(secs(deadline))
    .bind(sandbox_id)
    .bind(restore)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((generation, attempts)) = row else {
        return Ok(None);
    };
    let key = nanode_sandbox::sandbox_key(thread_id, generation);
    sqlx::query(
        "INSERT INTO sandboxes (id, thread_id, generation, key, provider, state, size)
         VALUES ($1, $2, $3, $4, $5, 'creating', $6)",
    )
    .bind(sandbox_id)
    .bind(thread_id)
    .bind(generation)
    .bind(&key)
    .bind(provider)
    .bind(size)
    .execute(&mut *conn)
    .await?;
    Ok(Some(WakeStep {
        committed: Committed::none(),
        generation,
        sandbox_id,
        key,
        attempts,
        way: WakeWay::Fresh,
    }))
}

impl Store {
    /// The slot gate. Move a sleeping thread into `waking` under the user's
    /// lock (and the lock of all slots when `max_sandboxes`, the global cap,
    /// is not 0), or queue it: when the user is at `max_active_threads`,
    /// `max_sandboxes` threads hold a slot, an older queued thread should go
    /// first, or the provider's backoff has not passed. From `cold` (and
    /// `failed`, by way of `cold`) a new generation is made; from `warm` the
    /// paused machine is resumed when its row says it is there.
    pub async fn begin_wake(
        &self,
        thread_id: Uuid,
        reason: ThreadStateReason,
        deadline: Duration,
        (provider, size): (&str, &str),
        max_sandboxes: u32,
    ) -> StoreResult<WakeBegin> {
        let Some(user_id): Option<Uuid> = sqlx::query_scalar("SELECT user_id FROM threads WHERE id = $1")
            .bind(thread_id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(WakeBegin::NotNow);
        };
        let mut tx = self.pool.begin().await?;
        lock_user(&mut tx, user_id).await?;
        // Nothing of a user whose account is being deleted wakes.
        if crate::store::accounts::account_deleting_in(&mut tx, user_id).await? {
            return Ok(WakeBegin::NotNow);
        }
        if max_sandboxes > 0 {
            lock_all_slots(&mut tx).await?;
        }
        type GateRow = (String, i64, bool, Option<DateTime<Utc>>, bool, bool);
        let row: Option<GateRow> = sqlx::query_as(
            "SELECT state, generation, COALESCE(resume_retry_at > now(), false), waiting_for_slot_at,
                    last_input_seq > delivered_input_seq, COALESCE(capacity_retry_at > now(), false)
             FROM threads WHERE id = $1 FOR UPDATE",
        )
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((state, generation, resume_later, waiting_since, for_input, backoff)) = row else {
            return Ok(WakeBegin::NotNow);
        };
        let mut committed = Committed::none();
        let from = match ThreadState::from(state.as_str()) {
            ThreadState::Cold => "cold",
            // A failed resume is tried again only after its delay.
            ThreadState::Warm if resume_later => return Ok(WakeBegin::NotNow),
            ThreadState::Warm => "warm",
            // A machine kept when its resumes failed is resumed again.
            ThreadState::Failed if reuses_machine(&mut tx, thread_id).await? => {
                sqlx::query("UPDATE threads SET resume_failures = 0, resume_retry_at = NULL WHERE id = $1")
                    .bind(thread_id)
                    .execute(&mut *tx)
                    .await?;
                "failed"
            }
            ThreadState::Failed => {
                cas_state(
                    &mut tx,
                    thread_id,
                    &Move::new(&["failed"], ThreadState::Cold, reason.clone()),
                    &mut committed,
                )
                .await?;
                "cold"
            }
            ThreadState::Waking | ThreadState::Active | ThreadState::Pausing => return Ok(WakeBegin::Awake),
            _ => return Ok(WakeBegin::NotNow),
        };
        let candidate = Candidate {
            thread_id,
            user_id,
            waiting_since,
            for_input,
            backoff,
        };
        if let Some(why) = wait_reason(&mut tx, &candidate, max_sandboxes, deadline).await? {
            enqueue(&mut tx, thread_id, why, &mut committed).await?;
            tx.commit().await?;
            return Ok(WakeBegin::Waiting {
                committed,
                why,
                user_id,
            });
        }
        // The move clears `waiting_for_slot_at` in the same statement, so
        // the thread's patch leaves the queue with it.
        let from_states = [from];
        let waking = Move::new(&from_states, ThreadState::Waking, reason).deadline(deadline);
        if !cas_state(&mut tx, thread_id, &waking, &mut committed).await? {
            return Err(StoreError::Corrupt("thread moved under its row lock".into()));
        }
        sqlx::query("UPDATE threads SET wake_attempts = 0 WHERE id = $1")
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
        if from == "warm" || from == "failed" {
            // The paused machine of this generation, if the row says it is
            // still there; otherwise restore into a new one.
            let paused: Option<(Uuid, String)> = sqlx::query_as(
                "SELECT id, key FROM sandboxes
                 WHERE thread_id = $1 AND generation = $2 AND destroyed_at IS NULL AND provider_ref <> ''",
            )
            .bind(thread_id)
            .bind(generation)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((sandbox_id, key)) = paused {
                sqlx::query("UPDATE threads SET wake_attempts = 1, restore_n = NULL WHERE id = $1")
                    .bind(thread_id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                return Ok(WakeBegin::Woken(WakeStep {
                    committed,
                    generation,
                    sandbox_id,
                    key,
                    attempts: 1,
                    way: WakeWay::Resume,
                }));
            }
        }
        let Some(mut step) =
            new_generation(&mut tx, thread_id, generation, deadline, (provider, size), None).await?
        else {
            return Err(StoreError::Corrupt("waking thread lost its row".into()));
        };
        tx.commit().await?;
        step.committed = committed;
        Ok(WakeBegin::Woken(step))
    }

    /// Start another attempt of a `waking` thread at `generation`: a new
    /// generation and sandbox row, the deadline moved, restoring the latest
    /// capsule. `None` when the thread moved meanwhile.
    pub async fn redrive_waking(
        &self,
        thread_id: Uuid,
        generation: i64,
        deadline: Duration,
        provider: &str,
        size: &str,
    ) -> StoreResult<Option<WakeStep>> {
        let mut tx = self.pool.begin().await?;
        let Some(step) =
            new_generation(&mut tx, thread_id, generation, deadline, (provider, size), None).await?
        else {
            return Ok(None);
        };
        tx.commit().await?;
        Ok(Some(step))
    }

    /// Re-drive a thread whose daemon is lost: from one of `from` into
    /// `waking` with a new generation that restores the latest capsule
    /// (data-model.md, Rules). The thread was already counted as awake, so
    /// no slot is taken. `None` when it was not in `from` or no longer at
    /// `generation`, the one the caller saw lost.
    pub async fn redrive_lost(
        &self,
        thread_id: Uuid,
        generation: i64,
        from: &[&str],
        detail: String,
        deadline: Duration,
        (provider, size): (&str, &str),
    ) -> StoreResult<Option<WakeStep>> {
        let mut tx = self.pool.begin().await?;
        let current: Option<i64> =
            sqlx::query_scalar("SELECT generation FROM threads WHERE id = $1 FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        if current != Some(generation) {
            return Ok(None);
        }
        let mut committed = Committed::none();
        let waking = Move::new(from, ThreadState::Waking, ThreadStateReason::Error)
            .deadline(deadline)
            .detail(detail);
        if !cas_state(&mut tx, thread_id, &waking, &mut committed).await? {
            return Ok(None);
        }
        let Some(mut step) =
            new_generation(&mut tx, thread_id, generation, deadline, (provider, size), None).await?
        else {
            return Err(StoreError::Corrupt("waking thread lost its row".into()));
        };
        tx.commit().await?;
        step.committed = committed;
        Ok(Some(step))
    }

    /// `waking` at `generation` → `active`, once no restore is pending.
    pub async fn activate(&self, thread_id: Uuid, generation: i64) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT generation FROM threads WHERE id = $1 AND state = 'waking' AND restore_n IS NULL
             FOR UPDATE",
        )
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current != Some(generation) {
            return Ok(None);
        }
        let mut committed = Committed::none();
        let m = Move::new(
            &["waking"],
            ThreadState::Active,
            ThreadStateReason::from("daemon_connected"),
        );
        cas_state(&mut tx, thread_id, &m, &mut committed).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// The resume of the paused machine at `generation`, which holds work no
    /// capsule has, failed (not `NotFound`): back to `warm` with the next
    /// resume put off by `backoff`, doubled for each earlier failure, or
    /// [`ResumeRetry::Exhausted`] once `max` resumes have failed. `None`
    /// when the thread is no longer `waking` at `generation`.
    pub async fn resume_failed(
        &self,
        thread_id: Uuid,
        generation: i64,
        max: i32,
        backoff: Duration,
        detail: String,
    ) -> StoreResult<Option<ResumeRetry>> {
        let mut tx = self.pool.begin().await?;
        let row: Option<(String, i64, i32)> =
            sqlx::query_as("SELECT state, generation, resume_failures FROM threads WHERE id = $1 FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((state, at, failures)) = row else {
            return Ok(None);
        };
        if state != "waking" || at != generation {
            return Ok(None);
        }
        if failures + 1 >= max {
            return Ok(Some(ResumeRetry::Exhausted));
        }
        let mut committed = Committed::none();
        let warm = Move::new(&["waking"], ThreadState::Warm, ThreadStateReason::Error).detail(detail);
        cas_state(&mut tx, thread_id, &warm, &mut committed).await?;
        sqlx::query(
            "UPDATE threads SET resume_failures = resume_failures + 1,
               resume_retry_at = now() + make_interval(secs => $2 * power(2, LEAST(resume_failures, 20)))
             WHERE id = $1",
        )
        .bind(thread_id)
        .bind(secs(backoff))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(ResumeRetry::Later(Box::new(committed))))
    }

    /// `waking` at `generation` → `failed` without bumping the generation
    /// or touching the paused machine, which holds work no capsule has: the
    /// sweep leaves it, and a later wake resumes it. A `notice` says so.
    pub async fn fail_keeping_machine(
        &self,
        thread_id: Uuid,
        generation: i64,
        detail: String,
    ) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let at: Option<i64> = sqlx::query_scalar(
            "SELECT generation FROM threads WHERE id = $1 AND state = 'waking' FOR UPDATE",
        )
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
        if at != Some(generation) {
            return Ok(None);
        }
        let mut committed = Committed::none();
        let failed = Move::new(&["waking"], ThreadState::Failed, ThreadStateReason::Error).detail(detail);
        cas_state(&mut tx, thread_id, &failed, &mut committed).await?;
        let notice = NewEvent::control(
            None,
            &EventData::Notice(Notice {
                level: NoticeLevel::Error,
                code: ErrorCode::Unavailable,
                message:
                    "The thread's machine could not be resumed. It is kept, with the work not yet saved; \
                          a new message tries again."
                        .to_owned(),
            }),
        )?;
        append_into(&mut tx, thread_id, notice, &mut committed).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// Bump the generation without changing state: every token of the
    /// current sandbox is refused from now on (two machines held the
    /// thread's credentials, or the daemon is treated as lost).
    pub async fn bump_generation(&self, thread_id: Uuid, generation: i64) -> StoreResult<bool> {
        Ok(
            sqlx::query("UPDATE threads SET generation = generation + 1 WHERE id = $1 AND generation = $2")
                .bind(thread_id)
                .bind(generation)
                .execute(&self.pool)
                .await?
                .rows_affected()
                == 1,
        )
    }

    /// Record a new daemon boot: `daemon_boot_id` and `acked_event_n = 0`.
    pub async fn set_daemon_boot(&self, thread_id: Uuid, boot_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE threads SET daemon_boot_id = $2, acked_event_n = 0
             WHERE id = $1 AND daemon_boot_id IS DISTINCT FROM $2",
        )
        .bind(thread_id)
        .bind(boot_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
