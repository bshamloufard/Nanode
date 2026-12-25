//! Restores from a capsule: how one ended, the older capsule it may fall back
//! to, and the notices about capsules that could not be written.

use std::time::Duration;

use nanode_proto::daemon::RestoreDone;
use nanode_proto::events::{Notice, NoticeLevel, ThreadRestored};
use nanode_proto::{ErrorCode, EventData};
use uuid::Uuid;

use super::pause::{CAPSULE_RETRY_MAX_SECS, IDLE_SECS};
use super::wake::{WakeStep, new_generation};
use crate::capsule::{CAPSULE_FAILING, CAPSULE_INCOMPLETE};
use crate::store::events::append_into;
use crate::store::{Committed, NewEvent, Store, StoreResult};

/// What a failed restore leads to.
#[derive(Debug)]
pub enum RestoreFailed {
    /// A new generation that restores the older capsule.
    Retry(Box<WakeStep>),
    /// Nothing older to try: the caller fails the thread.
    Fail,
    /// The thread moved on; nothing to do.
    Stale,
}

/// `active` threads to pause: no turn, nothing waiting, no restore
/// pending, and idle or woken to write a capsule.
/// `state, generation, restore_n, restore_fallback_n, capsule_n`.
type RestoreRow = (String, i64, Option<i64>, Option<i64>, Option<i64>);

/// `state, generation, restore_n, capsule_n, capsule_stale`.
type RestoreDoneRow = (String, i64, Option<i64>, Option<i64>, bool);

impl Store {
    /// A capsule attempt failed: a pause went ahead without a fresh
    /// capsule, or the latest capsule did not verify. Set `capsule_stale`,
    /// count the failure, and put the next attempt off by the user's
    /// `idle_to_warm_secs` doubled for each earlier failure, up to a day.
    /// The first failure since the last committed capsule posts a `notice`
    /// (`capsule_failing`). `capsule_stale` is not part of the client's
    /// `Thread`.
    pub async fn capsule_failed(&self, thread_id: Uuid) -> StoreResult<Committed> {
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "UPDATE threads t SET capsule_stale = true, capsule_failures = capsule_failures + 1,
               capsule_retry_at = now() + make_interval(secs => LEAST($2::float8,
                 {IDLE_SECS} * power(2, LEAST(capsule_failures, 30))))
             WHERE id = $1 RETURNING capsule_failures"
        );
        let failures: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .bind(CAPSULE_RETRY_MAX_SECS as f64)
            .fetch_optional(&mut *tx)
            .await?;
        let mut committed = Committed::none();
        if failures == Some(1) {
            let notice = NewEvent::control(
                None,
                &EventData::Notice(Notice {
                    level: NoticeLevel::Warning,
                    code: ErrorCode::from(CAPSULE_FAILING),
                    message: "The thread's work could not be saved. Its machine is kept, and saving is \
                              tried again later."
                        .to_owned(),
                }),
            )?;
            append_into(&mut tx, thread_id, notice, &mut committed).await?;
        }
        tx.commit().await?;
        Ok(committed)
    }

    /// Verification found capsule `n` incomplete (`paths` not captured):
    /// hold the thread from archiving until a later capsule, and post a
    /// `notice` (`capsule_incomplete`) the first time for `n`. Nothing when
    /// `n` is no longer the latest.
    pub async fn capsule_incomplete(
        &self,
        thread_id: Uuid,
        n: i64,
        paths: &[String],
    ) -> StoreResult<Committed> {
        let mut tx = self.pool.begin().await?;
        let marked = sqlx::query(
            "UPDATE threads SET capsule_incomplete_n = $2
             WHERE id = $1 AND capsule_n = $2 AND capsule_incomplete_n IS DISTINCT FROM $2",
        )
        .bind(thread_id)
        .bind(n)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let mut committed = Committed::none();
        if marked == 1 {
            const NAMED: usize = 3;
            let mut named = paths.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
            if paths.len() > NAMED {
                named.push_str(&format!(" and {} more", paths.len() - NAMED));
            }
            let notice = NewEvent::control(
                None,
                &EventData::Notice(Notice {
                    level: NoticeLevel::Warning,
                    code: ErrorCode::from(CAPSULE_INCOMPLETE),
                    message: format!(
                        "The thread's latest capsule could not carry {named}. Its machine is kept until a \
                         complete capsule is saved."
                    ),
                }),
            )?;
            append_into(&mut tx, thread_id, notice, &mut committed).await?;
        }
        tx.commit().await?;
        Ok(committed)
    }

    /// The daemon restored its capsule: clear the pending restore and
    /// `capsule_stale`, mirror the input mark, append `thread.restored`, and
    /// a `notice` (`restored_older_capsule`) when the restored capsule is
    /// older than the thread's latest work. The same result again, once
    /// recorded for `generation`, changes nothing. `None` when `generation`
    /// is not waking with that restore pending or done.
    pub async fn restore_done(
        &self,
        thread_id: Uuid,
        generation: i64,
        done: &RestoreDone,
    ) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let row: Option<RestoreDoneRow> = sqlx::query_as(
            "SELECT state, generation, restore_n, capsule_n, capsule_stale FROM threads
             WHERE id = $1 FOR UPDATE",
        )
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((state, at, pending, latest, stale)) = row else {
            return Ok(None);
        };
        if at != generation {
            return Ok(None);
        }
        let Some(restore_n) = pending else {
            // Restored already at this generation: the only way a pending
            // restore clears without a new generation or leaving the
            // running states.
            if !matches!(state.as_str(), "waking" | "active" | "pausing") {
                return Ok(None);
            }
            let last: Option<i64> = sqlx::query_scalar(
                "SELECT (data->>'capsule_n')::bigint FROM events
                 WHERE thread_id = $1 AND type = 'thread.restored' ORDER BY seq DESC LIMIT 1",
            )
            .bind(thread_id)
            .fetch_optional(&mut *tx)
            .await?;
            return Ok((last == Some(done.capsule_n)).then(Committed::none));
        };
        if state != "waking" || done.capsule_n != restore_n {
            return Ok(None);
        }
        let at_seq: i64 = sqlx::query_scalar("SELECT at_seq FROM capsules WHERE thread_id = $1 AND n = $2")
            .bind(thread_id)
            .bind(restore_n)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(0);
        sqlx::query(
            "UPDATE threads SET restore_n = NULL, restore_fallback_n = NULL, capsule_stale = false,
               capsule_failures = 0, capsule_retry_at = NULL, delivered_input_seq = $2
             WHERE id = $1",
        )
        .bind(thread_id)
        .bind(done.last_input_seq)
        .execute(&mut *tx)
        .await?;
        let mut committed = Committed::none();
        let restored = NewEvent::control(
            None,
            &EventData::ThreadRestored(ThreadRestored {
                capsule_n: restore_n,
                at_seq,
            }),
        )?;
        append_into(&mut tx, thread_id, restored, &mut committed).await?;
        if stale || latest.is_some_and(|l| restore_n < l) {
            let notice = NewEvent::control(
                None,
                &EventData::Notice(Notice {
                    level: NoticeLevel::Warning,
                    code: ErrorCode::RestoredOlderCapsule,
                    message: "The thread was restored from an older capsule; later work was lost.".to_owned(),
                }),
            )?;
            append_into(&mut tx, thread_id, notice, &mut committed).await?;
        }
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// Record the older capsule the restore plan named, for when the
    /// pending restore fails.
    pub async fn set_restore_fallback(
        &self,
        thread_id: Uuid,
        generation: i64,
        fallback: Option<i64>,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE threads SET restore_fallback_n = $3
             WHERE id = $1 AND generation = $2 AND restore_n IS NOT NULL",
        )
        .bind(thread_id)
        .bind(generation)
        .bind(fallback)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The pending restore has nothing to restore (the capsule service
    /// knows no capsule): the machine starts fresh.
    pub async fn drop_restore(&self, thread_id: Uuid, generation: i64) -> StoreResult<()> {
        sqlx::query(
            "UPDATE threads SET restore_n = NULL, restore_fallback_n = NULL
             WHERE id = $1 AND generation = $2",
        )
        .bind(thread_id)
        .bind(generation)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The daemon of `generation` could not restore: a new generation that
    /// restores the older capsule the plan named, unless the failed one was
    /// already older than the latest.
    pub async fn restore_failed(
        &self,
        thread_id: Uuid,
        generation: i64,
        deadline: Duration,
        provider: &str,
        size: &str,
    ) -> StoreResult<RestoreFailed> {
        let mut tx = self.pool.begin().await?;
        let row: Option<RestoreRow> = sqlx::query_as(
            "SELECT state, generation, restore_n, restore_fallback_n, capsule_n FROM threads
             WHERE id = $1 FOR UPDATE",
        )
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((state, at, Some(failed), fallback, latest)) = row else {
            return Ok(RestoreFailed::Stale);
        };
        if state != "waking" || at != generation {
            return Ok(RestoreFailed::Stale);
        }
        let already_older = latest.is_some_and(|l| failed < l);
        let Some(older) = fallback.filter(|f| *f < failed && !already_older) else {
            return Ok(RestoreFailed::Fail);
        };
        let Some(step) = new_generation(
            &mut tx,
            thread_id,
            generation,
            deadline,
            (provider, size),
            Some(older),
        )
        .await?
        else {
            return Ok(RestoreFailed::Stale);
        };
        tx.commit().await?;
        Ok(RestoreFailed::Retry(Box::new(step)))
    }
}
