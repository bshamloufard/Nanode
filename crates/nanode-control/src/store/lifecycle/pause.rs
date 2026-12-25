//! Which threads may be paused or archived, and the moves that begin it.

use std::time::Duration;

use nanode_proto::common::{ThreadState, ThreadStateReason};
use uuid::Uuid;

use super::gate::{STARTABLE, held_by, holds_slot, user_has_room};
use super::{Move, cas_state, secs};
use crate::store::{Committed, Store, StoreResult, THREAD_COLS, ThreadRow};

/// What, besides idleness, makes an `active` thread due to pause.
#[derive(Debug, Clone, Copy)]
pub struct PauseRule {
    /// `NANODE_MAX_SANDBOXES` (0: none, and no fair share).
    pub max_sandboxes: u32,
    /// How long a thread must be idle before it gives its slot to another
    /// user under the service-wide cap.
    pub fair_share_grace: Duration,
    /// The waking deadline, for [`holds_slot`].
    pub waking_deadline: Duration,
}

/// What asks an `active` thread to pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseAsk {
    /// The reaper: only once the thread is due ([`pause_due`]).
    Due,
    /// The reaper gave up on inputs its daemon never took: as soon as it
    /// may pause at all, and the pause ends the thread `failed`.
    GivenUp,
    /// The user (`POST …/pause`): as soon as it may pause at all.
    User,
}

/// The user's `idle_to_warm_secs`, for a query over `threads t`.
pub(super) const IDLE_SECS: &str = "public.user_idle_to_warm_secs(t.user_id)";

/// The user's `warm_to_cold_secs`, for a query over `threads t`.
const WARM_SECS: &str = "public.user_warm_to_cold_secs(t.user_id)";

/// When a `warm` thread is due to be archived, or, with `capsule_stale`
/// set, woken to write a capsule: once warm for the user's
/// `warm_to_cold_secs`, and for a stale one not before `capsule_retry_at`.
pub(super) const WARM_DUE_AT: &str =
    "GREATEST(t.state_since + make_interval(secs => public.user_warm_to_cold_secs(t.user_id)),
      CASE WHEN t.capsule_stale THEN t.capsule_retry_at END)";

/// A `warm` thread of `threads t` that may give its machine up early for
/// another of its user's threads (data-model.md, Thread lifecycle): its
/// saved work can be verified (a capsule, not stale, not held for an
/// incomplete one), it does not wait for a machine itself, and none of its
/// user's threads is `archiving` already, so one machine at a time goes.
const ROOM_GIVER: &str = "t.state = 'warm' AND t.capsule_n IS NOT NULL AND NOT t.capsule_stale
      AND NOT COALESCE(t.capsule_incomplete_n = t.capsule_n, false)
      AND t.waiting_for_slot_at IS NULL
      AND NOT EXISTS (SELECT 1 FROM threads a WHERE a.user_id = t.user_id AND a.state = 'archiving')";

/// A thread whose latest capsule was found incomplete: not archived until
/// a later capsule.
const HELD_INCOMPLETE: &str = "COALESCE(t.capsule_incomplete_n = t.capsule_n, false)";

/// A `warm` thread the reaper has something to do for.
pub(super) const WARM_DUE: &str =
    "(t.capsule_stale OR NOT COALESCE(t.capsule_incomplete_n = t.capsule_n, false))";

/// The longest delay between two capsule attempts of a stale thread.
pub(super) const CAPSULE_RETRY_MAX_SECS: i64 = 24 * 60 * 60;

/// An `active` thread `t` that may pause: no turn open, nothing waiting, no
/// restore pending.
const MAY_PAUSE: &str = "t.state = 'active' AND t.open_turn_id IS NULL
      AND t.last_input_seq <= t.delivered_input_seq AND t.restore_n IS NULL";

/// An `active` thread `t` that is due to pause ([`MAY_PAUSE`]): woken to
/// write a capsule, idle for its user's `idle_to_warm_secs`, or, under the
/// service-wide cap while another user waits for a slot, idle for
/// `fair_share_grace` while its user holds more than their share (the cap
/// divided by the users holding or waiting for a slot, at least 1). Of such
/// a user's threads, only as many as they hold above their share are due,
/// the longest idle first, less those already pausing. An open turn is
/// never interrupted.
fn pause_due(rule: &PauseRule) -> String {
    let idle = "GREATEST(t.last_used_at, t.state_since)";
    let fair = if rule.max_sandboxes == 0 {
        String::new()
    } else {
        let wd = rule.waking_deadline;
        let room = user_has_room(wd);
        let held = held_by("t.user_id", "NULL", wd);
        let holds_u = holds_slot("u", wd);
        format!(
            "OR ({idle} < now() - make_interval(secs => {grace}::float8)
                AND EXISTS (SELECT 1 FROM threads w WHERE w.user_id <> t.user_id AND {STARTABLE} AND {room})
                AND (SELECT count(*) FROM threads y
                     WHERE y.user_id = t.user_id AND y.state = 'active' AND y.open_turn_id IS NULL
                       AND y.last_input_seq <= y.delivered_input_seq AND y.restore_n IS NULL
                       AND (GREATEST(y.last_used_at, y.state_since), y.id) <= ({idle}, t.id))
                    <= {held}
                       - (SELECT count(*) FROM threads p WHERE p.user_id = t.user_id AND p.state = 'pausing')
                       - GREATEST(1, {cap} / GREATEST(1, (SELECT count(DISTINCT u.user_id) FROM threads u
                           WHERE {holds_u}
                              OR (u.waiting_for_slot_at IS NOT NULL AND u.state IN ('cold', 'warm', 'failed'))))))",
            grace = secs(rule.fair_share_grace),
            cap = rule.max_sandboxes,
        )
    };
    format!(
        "{MAY_PAUSE}
         AND (t.woken_for = 'capsule_stale'
              OR {idle} < now() - make_interval(secs => {IDLE_SECS})
              {fair})"
    )
}

impl Store {
    /// `active` → `pausing`: for [`PauseAsk::Due`] if the thread is due
    /// ([`pause_due`]), otherwise as soon as it may pause at all
    /// ([`MAY_PAUSE`]). Clears `woken_for`. Returns the reason with what was
    /// committed.
    pub async fn begin_pause(
        &self,
        thread_id: Uuid,
        deadline: Duration,
        rule: &PauseRule,
        ask: PauseAsk,
    ) -> StoreResult<Option<(ThreadStateReason, Committed)>> {
        let mut tx = self.pool.begin().await?;
        let due = match ask {
            PauseAsk::Due => pause_due(rule),
            PauseAsk::GivenUp | PauseAsk::User => MAY_PAUSE.to_owned(),
        };
        let sql = format!("SELECT t.woken_for FROM threads t WHERE t.id = $1 AND {due} FOR UPDATE OF t");
        let row: Option<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(woken_for) = row else {
            return Ok(None);
        };
        let reason = match ask {
            PauseAsk::GivenUp => ThreadStateReason::Error,
            PauseAsk::User => ThreadStateReason::UserPause,
            PauseAsk::Due if woken_for.as_deref() == Some("capsule_stale") => ThreadStateReason::CapsuleStale,
            PauseAsk::Due => ThreadStateReason::Idle,
        };
        let mut committed = Committed::none();
        let m = Move::new(&["active"], ThreadState::Pausing, reason.clone()).deadline(deadline);
        cas_state(&mut tx, thread_id, &m, &mut committed).await?;
        sqlx::query("UPDATE threads SET woken_for = NULL WHERE id = $1")
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some((reason, committed)))
    }

    /// `warm` → `archiving`, if the thread has been warm for the user's
    /// `warm_to_cold_secs` and its latest capsule is not stale.
    pub async fn begin_archive(&self, thread_id: Uuid, deadline: Duration) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "SELECT t.id FROM threads t
             WHERE t.id = $1 AND t.state = 'warm' AND NOT t.capsule_stale AND NOT {HELD_INCOMPLETE}
               AND t.state_since < now() - make_interval(secs => {WARM_SECS})
             FOR UPDATE"
        );
        let found: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_optional(&mut *tx)
            .await?;
        if found.is_none() {
            return Ok(None);
        }
        let mut committed = Committed::none();
        let m = Move::new(&["warm"], ThreadState::Archiving, ThreadStateReason::Aged).deadline(deadline);
        cas_state(&mut tx, thread_id, &m, &mut committed).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// The provider is full and a thread of `user_id` waits for a machine:
    /// the user's least recently used `warm` thread that may give its
    /// machine up for it ([`ROOM_GIVER`]), or `None`.
    pub async fn room_giver(&self, user_id: Uuid) -> StoreResult<Option<Uuid>> {
        let sql = format!(
            "SELECT t.id FROM threads t WHERE t.user_id = $1 AND {ROOM_GIVER}
             ORDER BY GREATEST(t.last_used_at, t.state_since), t.id LIMIT 1"
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// `warm → archiving` (`make_room`) for [`Store::room_giver`]'s thread,
    /// if it still qualifies. `None` when it no longer does.
    pub async fn begin_archive_for_room(
        &self,
        thread_id: Uuid,
        deadline: Duration,
    ) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let sql = format!("SELECT t.id FROM threads t WHERE t.id = $1 AND {ROOM_GIVER} FOR UPDATE");
        let found: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_optional(&mut *tx)
            .await?;
        if found.is_none() {
            return Ok(None);
        }
        let mut committed = Committed::none();
        let m = Move::new(&["warm"], ThreadState::Archiving, ThreadStateReason::MakeRoom)
            .deadline(deadline)
            .detail("Shut down to free a machine for another thread.");
        cas_state(&mut tx, thread_id, &m, &mut committed).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// `active` threads the reaper starts pausing ([`pause_due`]).
    pub async fn threads_to_pause(&self, rule: &PauseRule) -> StoreResult<Vec<ThreadRow>> {
        let due = pause_due(rule);
        let sql = format!("SELECT {THREAD_COLS} FROM threads t WHERE {due}");
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// `warm` threads older than the user's `warm_to_cold_secs` (and, when
    /// stale, past `capsule_retry_at`).
    pub async fn aged_warm(&self) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads t
             WHERE t.state = 'warm' AND {WARM_DUE} AND {WARM_DUE_AT} < now()"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }
}
