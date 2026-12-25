//! Who holds a sandbox slot, who may take one, and the queue for the next
//! (data-model.md, Thread lifecycle).

use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::common::{ThreadState, ThreadStateReason};
use nanode_proto::events::{Notice, NoticeLevel};
use nanode_proto::{ErrorCode, EventData};
use sqlx::PgConnection;
use uuid::Uuid;

use super::wake::WakeWay;
use super::{Move, cas_state, secs};
use crate::store::events::append_into;
use crate::store::{Commits, Committed, NewEvent, Store, StoreResult, THREAD_COLS};

/// Why a thread was queued instead of moving into `waking`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitWhy {
    /// The user is at `max_active_threads`.
    UserCap,
    /// `NANODE_MAX_SANDBOXES` threads hold a slot across all users.
    GlobalCap,
    /// A slot is free, but a thread queued before this one goes first (or
    /// one waiting for a user's input, when this one only needs a capsule).
    Behind,
    /// The provider had no machine for it, and its next try is not due.
    Backoff,
}

/// What the provider's `Capacity` answer to a wake leads to.
#[derive(Debug)]
pub enum CapacityWait {
    /// Back to sleep and queued; started again by the queue once
    /// `capacity_retry_at` has passed.
    Waiting(Box<Committed>),
    /// A user's input waited through `capacity_wait` of such answers: the
    /// thread is `failed`, any paused machine kept.
    Failed(Box<Committed>),
}

impl Commits for CapacityWait {
    fn committed(&self) -> Option<&Committed> {
        match self {
            Self::Waiting(committed) | Self::Failed(committed) => Some(committed),
        }
    }
}

/// The timings of the provider's backoff after `Capacity`.
#[derive(Debug, Clone, Copy)]
pub struct CapacityTimes {
    /// The first wait; doubles with each answer.
    pub backoff: Duration,
    /// The longest wait.
    pub backoff_max: Duration,
    /// How long a wake with an input waiting keeps trying.
    pub wait: Duration,
}

/// A queued thread, for the promotion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiter {
    /// The thread.
    pub thread_id: Uuid,
    /// Its owner.
    pub user_id: Uuid,
    /// It waits for a user's input, not only to write a capsule.
    pub for_input: bool,
    /// `capsule_stale`.
    pub capsule_stale: bool,
}

/// The key of the lock on all slots, taken after the user's while
/// `NANODE_MAX_SANDBOXES` is set. It is in the one-key space of the user
/// locks, whose key is the first eight bytes of the user's id; no RFC 9562
/// id has those all zero (byte 6 holds the version), so no user shares it.
const ALL_SLOTS_LOCK: i64 = 0;

pub(super) async fn lock_all_slots(conn: &mut PgConnection) -> StoreResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ALL_SLOTS_LOCK)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Thread `t` (an alias) holds a slot: it is `waking`, `active` or
/// `pausing`, or a machine of it may be running, that is a sandbox row
/// neither paused nor destroyed whose create returned, or was asked for
/// within `waking_deadline` (it may have made a machine the row does not
/// name yet; the sweep clears older ones). So a `failed`, `deleting` or
/// `archiving` thread whose machine is still being destroyed, or could not
/// be, keeps its slot until the machine is gone. The one definition of a
/// slot, for both caps.
pub(crate) fn holds_slot(t: &str, waking_deadline: Duration) -> String {
    format!(
        "({t}.state IN ('waking', 'active', 'pausing')
          OR EXISTS (SELECT 1 FROM sandboxes m
                     WHERE m.thread_id = {t}.id AND m.destroyed_at IS NULL AND m.paused_at IS NULL
                       AND (m.provider_ref <> ''
                            OR m.created_at > now() - make_interval(secs => {secs}::float8))))",
        secs = secs(waking_deadline)
    )
}

/// How many slots user `u` (an SQL expression) holds, not counting thread
/// `except` (an SQL expression, or `NULL`).
pub(super) fn held_by(u: &str, except: &str, waking_deadline: Duration) -> String {
    let holds = holds_slot("h", waking_deadline);
    format!(
        "(SELECT count(*) FROM threads h WHERE h.user_id = {u} AND h.id IS DISTINCT FROM {except} AND {holds})"
    )
}

/// A queued thread that may be started now, for a query over `threads w`:
/// asleep, and held back neither by the provider's backoff nor by a resume
/// retry.
pub(super) const STARTABLE: &str =
    "w.waiting_for_slot_at IS NOT NULL AND w.state IN ('cold', 'warm', 'failed')
      AND NOT COALESCE(w.capacity_retry_at > now(), false)
      AND NOT (w.state = 'warm' AND COALESCE(w.resume_retry_at > now(), false))";

/// The thread waits for a user's input (a message or a trigger). Only a
/// reaper-initiated `capsule_stale` wake waits without one.
const FOR_INPUT: &str = "(w.last_input_seq > w.delivered_input_seq)";

/// Waking the sleeping thread `threads w` resumes its own machine: it is
/// `warm`, or `failed` with the paused machine of its generation kept.
const REUSES_MACHINE: &str = "(w.state = 'warm' OR (w.state = 'failed' AND EXISTS (
      SELECT 1 FROM sandboxes p
      WHERE p.thread_id = w.id AND p.generation = w.generation AND p.destroyed_at IS NULL
        AND p.provider_ref <> '' AND p.paused_at IS NOT NULL)))";

/// The thread not counted among those holding a slot when `threads w` asks
/// for one: `w` itself when its wake reuses its machine. A wake that makes
/// a new machine counts one the thread still has (being destroyed, or that
/// could not be), since the two would run side by side. The one definition
/// of it: the gate and the queue's order must agree on who can start, or a
/// thread the gate refuses holds back the ones behind it.
fn uncounted() -> String {
    format!("(CASE WHEN {REUSES_MACHINE} THEN w.id END)")
}

/// How many slots stand against `threads w` at its user's cap.
fn held_against(waking_deadline: Duration) -> String {
    held_by("w.user_id", &uncounted(), waking_deadline)
}

/// `max_active_threads` of the user of `threads w`.
const USER_CAP: &str =
    "COALESCE((SELECT max_active_threads FROM user_settings s WHERE s.user_id = w.user_id), 5)::bigint";

/// The user of `threads w` has a free slot for it.
pub(super) fn user_has_room(waking_deadline: Duration) -> String {
    format!("({} < {USER_CAP})", held_against(waking_deadline))
}

/// The thread waking under the gate, as the gate sees it.
pub(super) struct Candidate {
    pub(super) thread_id: Uuid,
    pub(super) user_id: Uuid,
    pub(super) waiting_since: Option<DateTime<Utc>>,
    pub(super) for_input: bool,
    pub(super) backoff: bool,
}

/// Why `c` must wait, or `None` when it may take a slot. Under the user's
/// lock, and the lock of all slots when `max_sandboxes` is set: the one
/// place slots are counted. The candidate's own machine counts only when
/// the wake makes a new one ([`uncounted`]).
pub(super) async fn wait_reason(
    conn: &mut PgConnection,
    c: &Candidate,
    max_sandboxes: u32,
    waking_deadline: Duration,
) -> StoreResult<Option<WaitWhy>> {
    if c.backoff {
        return Ok(Some(WaitWhy::Backoff));
    }
    let (held, cap) = held_and_cap(conn, c, waking_deadline).await?;
    if held >= cap {
        return Ok(Some(WaitWhy::UserCap));
    }
    let global = max_sandboxes > 0;
    if global {
        let holds = holds_slot("t", waking_deadline);
        let uncounted = uncounted();
        let sql = format!(
            "SELECT count(*) FROM threads t
             WHERE t.id IS DISTINCT FROM (SELECT {uncounted} FROM threads w WHERE w.id = $1) AND {holds}"
        );
        let all: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(c.thread_id)
            .fetch_one(&mut *conn)
            .await?;
        if all >= i64::from(max_sandboxes) {
            return Ok(Some(WaitWhy::GlobalCap));
        }
    }
    // Queue order: a queued thread that could start goes before this one.
    // One waiting for an input goes before one woken for `capsule_stale`
    // whatever their ages, then the oldest. Other users' queues count only
    // under the global cap, and only while their user has room (read
    // without their lock, so only an order, never a count of slots); there
    // the user holding fewer slots goes first, and the order above breaks
    // ties.
    let room = user_has_room(waking_deadline);
    let w_held = held_against(waking_deadline);
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM threads w
           WHERE w.id <> $1 AND {STARTABLE}
             AND (w.user_id = $2 OR ($3 AND {room}))
             AND (w.user_id = $2 OR {w_held} <= $6)
             AND ((w.user_id <> $2 AND {w_held} < $6)
                  OR ({FOR_INPUT} AND NOT $4)
                  OR ({FOR_INPUT} = $4
                      AND (w.waiting_for_slot_at, w.id) < (COALESCE($5, 'infinity'::timestamptz), $1))))"
    );
    let behind: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(c.thread_id)
        .bind(c.user_id)
        .bind(global)
        .bind(c.for_input)
        .bind(c.waiting_since)
        .bind(held)
        .fetch_one(&mut *conn)
        .await?;
    Ok(behind.then_some(WaitWhy::Behind))
}

/// Queue the thread (it keeps its place if it was queued already) and, when
/// the service-wide cap is the reason, post `provider_busy` once per wait.
pub(super) async fn enqueue(
    conn: &mut PgConnection,
    thread_id: Uuid,
    why: WaitWhy,
    committed: &mut Committed,
) -> StoreResult<()> {
    let sql = format!(
        "UPDATE threads SET waiting_for_slot_at = COALESCE(waiting_for_slot_at, clock_timestamp()),
           rev = rev + CASE WHEN waiting_for_slot_at IS NULL THEN 1 ELSE 0 END
         WHERE id = $1 RETURNING {THREAD_COLS}"
    );
    committed.thread = Some(
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_one(&mut *conn)
            .await?,
    );
    if why == WaitWhy::GlobalCap {
        busy_notice(conn, thread_id, BUSY_SERVICE, committed).await?;
    }
    Ok(())
}

/// `provider_busy` when the provider answered `Capacity`.
const BUSY_PROVIDER: &str =
    "The sandbox provider has no machine free. The thread waits, and starts as soon as one is.";

/// `provider_busy` when the service runs as many machines as it allows.
const BUSY_SERVICE: &str = "The service is running as many sandboxes as it allows. The thread waits, and starts as soon as one is free.";

/// Post `provider_busy` with `message` unless the thread has for its
/// current wait.
async fn busy_notice(
    conn: &mut PgConnection,
    thread_id: Uuid,
    message: &str,
    committed: &mut Committed,
) -> StoreResult<()> {
    let first = sqlx::query("UPDATE threads SET busy_noticed = true WHERE id = $1 AND NOT busy_noticed")
        .bind(thread_id)
        .execute(&mut *conn)
        .await?
        .rows_affected()
        == 1;
    if first {
        let notice = NewEvent::control(
            None,
            &EventData::Notice(Notice {
                level: NoticeLevel::Info,
                code: ErrorCode::ProviderBusy,
                message: message.to_owned(),
            }),
        )?;
        append_into(conn, thread_id, notice, committed).await?;
    }
    Ok(())
}

/// How many slots stand against the candidate at its user's cap
/// ([`held_against`]), and that cap. Under the user's lock.
async fn held_and_cap(
    conn: &mut PgConnection,
    c: &Candidate,
    waking_deadline: Duration,
) -> StoreResult<(i64, i64)> {
    let held = held_against(waking_deadline);
    let sql = format!("SELECT {held}, {USER_CAP} FROM threads w WHERE w.id = $1");
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(c.thread_id)
        .fetch_one(&mut *conn)
        .await?)
}

/// Whether waking the sleeping thread resumes its own machine
/// ([`REUSES_MACHINE`]).
pub(super) async fn reuses_machine(conn: &mut PgConnection, thread_id: Uuid) -> StoreResult<bool> {
    let sql = format!("SELECT {REUSES_MACHINE} FROM threads w WHERE w.id = $1");
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_one(&mut *conn)
        .await?)
}

impl Store {
    /// The provider answered `Capacity` to the wake of `generation`. The
    /// streak of such answers is timed from its first (`capacity_since`)
    /// and ends when the thread is next `active`. When a user's input waits
    /// and the streak has lasted `times.wait`, the thread fails
    /// ([`CapacityWait::Failed`]), keeping any paused machine. Otherwise it
    /// gives its slot back and is queued at the back, with a `notice`
    /// (`provider_busy`) the first time in this wait: a fresh machine's
    /// thread goes back to `cold` (bumping the generation), a paused one to
    /// `warm` with its machine kept. It may start again after
    /// `times.backoff`, doubling with each answer up to `times.backoff_max`
    /// (`capacity_retry_at`). A wake with no input waiting never fails this
    /// way. `None` when the thread is no longer `waking` at `generation`.
    pub async fn capacity_wait(
        &self,
        thread_id: Uuid,
        generation: i64,
        way: WakeWay,
        times: CapacityTimes,
    ) -> StoreResult<Option<CapacityWait>> {
        let mut tx = self.pool.begin().await?;
        let row: Option<(String, i64, bool, bool)> = sqlx::query_as(
            "SELECT state, generation, last_input_seq > delivered_input_seq,
                    COALESCE(capacity_since <= now() - make_interval(secs => $2), false)
             FROM threads WHERE id = $1 FOR UPDATE",
        )
        .bind(thread_id)
        .bind(secs(times.wait))
        .fetch_optional(&mut *tx)
        .await?;
        let Some((state, at, for_input, waited_out)) = row else {
            return Ok(None);
        };
        if state != "waking" || at != generation {
            return Ok(None);
        }
        let mut committed = Committed::none();
        if for_input && waited_out {
            let detail = "The sandbox provider had no machine free for an hour. A new message tries again.";
            let m = Move::new(&["waking"], ThreadState::Failed, ThreadStateReason::Capacity).detail(detail);
            // A fresh machine's generation is retired; a paused machine
            // keeps its generation, so the next wake resumes it.
            let m = if way == WakeWay::Fresh { m.bump() } else { m };
            cas_state(&mut tx, thread_id, &m, &mut committed).await?;
            tx.commit().await?;
            return Ok(Some(CapacityWait::Failed(Box::new(committed))));
        }
        // Queued at the back. In the statement, `capacity_failures` is the
        // count before this answer.
        sqlx::query(
            "UPDATE threads SET capacity_failures = capacity_failures + 1,
               capacity_since = COALESCE(capacity_since, now()),
               capacity_retry_at = now() + make_interval(secs => LEAST($2 * power(2, LEAST(capacity_failures, 20)), $3)),
               waiting_for_slot_at = clock_timestamp()
             WHERE id = $1",
        )
        .bind(thread_id)
        .bind(secs(times.backoff))
        .bind(secs(times.backoff_max))
        .execute(&mut *tx)
        .await?;
        let m = match way {
            WakeWay::Fresh => Move::new(&["waking"], ThreadState::Cold, ThreadStateReason::Capacity).bump(),
            WakeWay::Resume => Move::new(&["waking"], ThreadState::Warm, ThreadStateReason::Capacity),
        }
        .detail("The sandbox provider has no machine free.");
        cas_state(&mut tx, thread_id, &m, &mut committed).await?;
        busy_notice(&mut tx, thread_id, BUSY_PROVIDER, &mut committed).await?;
        tx.commit().await?;
        Ok(Some(CapacityWait::Waiting(Box::new(committed))))
    }

    /// A machine was destroyed, so the provider has room again: threads
    /// waiting out a `Capacity` backoff are startable now rather than at
    /// `capacity_retry_at`. The run of answers (`capacity_since`) goes on.
    pub async fn provider_room_freed(&self) -> StoreResult<()> {
        sqlx::query(
            "UPDATE threads SET capacity_retry_at = NULL
             WHERE waiting_for_slot_at IS NOT NULL AND capacity_retry_at > now()",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The queue of `user` (of every user when `None`), in the order the
    /// threads start: those waiting for a user's input before those woken
    /// for `capsule_stale`, each oldest `waiting_for_slot_at` first. With
    /// `fair` (the waking deadline, under the service-wide cap), the threads
    /// of the user holding the fewest slots come first, and that order
    /// breaks ties. Only threads that may start now; whether a slot is free
    /// is the gate's business.
    pub async fn waiting_to_start(
        &self,
        user: Option<Uuid>,
        fair: Option<Duration>,
    ) -> StoreResult<Vec<Waiter>> {
        // A bare `0` would name a column of the select list.
        let held = fair.map_or_else(|| "(0)::bigint".to_owned(), held_against);
        let sql = format!(
            "SELECT w.id, w.user_id, {FOR_INPUT}, w.capsule_stale FROM threads w
             WHERE {STARTABLE} AND ($1::uuid IS NULL OR w.user_id = $1)
             ORDER BY {held}, {FOR_INPUT} DESC, w.waiting_for_slot_at, w.id"
        );
        let rows: Vec<(Uuid, Uuid, bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(thread_id, user_id, for_input, capsule_stale)| Waiter {
                thread_id,
                user_id,
                for_input,
                capsule_stale,
            })
            .collect())
    }
}
