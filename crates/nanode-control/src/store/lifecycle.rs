//! Lifecycle moves (data-model.md, Thread lifecycle). Every move is a
//! compare-and-swap on `(id, state)`.
//!
//! The slot gate is [`Store::begin_wake`], the only move that makes a
//! thread start holding a slot: it takes the user's transaction-scoped
//! advisory lock (and, under `NANODE_MAX_SANDBOXES`, the lock of all
//! slots), counts the threads that hold a slot ([`holds_slot`]: `waking`,
//! `active` or `pausing`, or with a machine that may be running), and
//! either moves the thread into `waking` or queues it
//! (`waiting_for_slot_at`). Every other move into `waking` starts from
//! `waking`, `active` or `pausing`, so it keeps the slot the thread already
//! holds.

use std::time::Duration;

use chrono::{DateTime, Utc};
use nanode_proto::common::{CancelReason, ErrorInfo, ResolvedBy, ThreadState, ThreadStateReason, TurnStatus};
use nanode_proto::daemon::RestoreDone;
use nanode_proto::events::{
    InputCancelled, Notice, NoticeLevel, ThreadRestored, ThreadStateChanged, TurnCompleted,
};
use nanode_proto::{ErrorCode, EventData};
use sqlx::PgConnection;
use uuid::Uuid;

use super::approvals::cancel_turn;
use super::events::append_into;
use super::{
    Committed, LedgerTotals, NewEvent, Store, StoreError, StoreResult, THREAD_COLS, ThreadRow, user_lock_key,
};
use crate::capsule::{CAPSULE_FAILING, CAPSULE_INCOMPLETE};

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

/// What a failed resume of a paused machine holding unsaved work leads to.
#[derive(Debug)]
pub enum ResumeRetry {
    /// Back to `warm`; the resume is tried again after `resume_retry_at`.
    Later(Box<Committed>),
    /// The attempts are used up: the caller fails the thread, keeping the
    /// machine.
    Exhausted,
}

/// What the reaper's first query found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DueThreads {
    /// Threads some step of the tick may act on now, and accounts being
    /// deleted that are not waiting for their next try.
    pub due: i64,
    /// Threads `waking`, `active`, `pausing`, `archiving` or `deleting`.
    pub busy: i64,
    /// When the next `warm` thread ages past its `warm_to_cold_secs`; the
    /// tick makes it sooner for later work it knows of (a webhook's, an
    /// account deletion's next try).
    pub next_at: Option<DateTime<Utc>>,
}

/// One compare-and-swap move.
#[derive(Debug, Clone)]
pub struct Move<'a> {
    /// The states it may start from.
    pub from: &'a [&'a str],
    /// The state it ends in.
    pub to: ThreadState,
    /// `thread.state.reason`.
    pub reason: ThreadStateReason,
    /// `thread.state.detail`.
    pub detail: Option<String>,
    /// The new state's deadline; `None` clears it.
    pub deadline: Option<Duration>,
    /// Bump the generation, so no token of the current machine is accepted
    /// again.
    pub bump_generation: bool,
}

impl<'a> Move<'a> {
    /// A move with no detail, deadline or generation bump.
    pub fn new(from: &'a [&'a str], to: ThreadState, reason: ThreadStateReason) -> Self {
        Self {
            from,
            to,
            reason,
            detail: None,
            deadline: None,
            bump_generation: false,
        }
    }

    /// With a deadline.
    #[must_use]
    pub fn deadline(mut self, deadline: Duration) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Bumping the generation.
    #[must_use]
    pub fn bump(mut self) -> Self {
        self.bump_generation = true;
        self
    }

    /// With a detail for people.
    #[must_use]
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// Every state, for a move that may start anywhere.
pub const ANY_STATE: &[&str] = &[
    "cold",
    "waking",
    "active",
    "pausing",
    "warm",
    "archiving",
    "failed",
];

fn state_event(
    state: ThreadState,
    reason: ThreadStateReason,
    detail: Option<String>,
) -> StoreResult<NewEvent> {
    NewEvent::control(
        None,
        &EventData::ThreadState(ThreadStateChanged {
            state,
            reason,
            detail,
        }),
    )
}

pub(super) async fn lock_user(conn: &mut PgConnection, user_id: Uuid) -> StoreResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(user_lock_key(user_id))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The key of the lock on all slots, taken after the user's while
/// `NANODE_MAX_SANDBOXES` is set. It is in the one-key space of the user
/// locks, whose key is the first eight bytes of the user's id; no RFC 9562
/// id has those all zero (byte 6 holds the version), so no user shares it.
const ALL_SLOTS_LOCK: i64 = 0;

async fn lock_all_slots(conn: &mut PgConnection) -> StoreResult<()> {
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
fn held_by(u: &str, except: &str, waking_deadline: Duration) -> String {
    let holds = holds_slot("h", waking_deadline);
    format!(
        "(SELECT count(*) FROM threads h WHERE h.user_id = {u} AND h.id IS DISTINCT FROM {except} AND {holds})"
    )
}

/// A queued thread that may be started now, for a query over `threads w`:
/// asleep, and held back neither by the provider's backoff nor by a resume
/// retry.
const STARTABLE: &str = "w.waiting_for_slot_at IS NOT NULL AND w.state IN ('cold', 'warm', 'failed')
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
fn user_has_room(waking_deadline: Duration) -> String {
    format!("({} < {USER_CAP})", held_against(waking_deadline))
}

/// The thread waking under the gate, as the gate sees it.
struct Candidate {
    thread_id: Uuid,
    user_id: Uuid,
    waiting_since: Option<DateTime<Utc>>,
    for_input: bool,
    backoff: bool,
}

/// Why `c` must wait, or `None` when it may take a slot. Under the user's
/// lock, and the lock of all slots when `max_sandboxes` is set: the one
/// place slots are counted. The candidate's own machine counts only when
/// the wake makes a new one ([`uncounted`]).
async fn wait_reason(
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
async fn enqueue(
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
        append_into(conn, thread_id, &notice, committed).await?;
    }
    Ok(())
}

fn secs(d: Duration) -> f64 {
    d.as_secs_f64()
}

/// Bump the generation, set the waking deadline, choose the capsule to
/// restore (`restore`, or else the latest) and write the new sandbox row.
/// The thread must be `waking` at generation `from_generation`.
async fn new_generation(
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

/// Make `m` (compare-and-swap) and append `thread.state`. `false` when the
/// thread was not in one of `m.from`.
pub(super) async fn cas_state(
    conn: &mut PgConnection,
    thread_id: Uuid,
    m: &Move<'_>,
    committed: &mut Committed,
) -> StoreResult<bool> {
    let from: Vec<String> = m.from.iter().map(|s| (*s).to_owned()).collect();
    let moved = sqlx::query(
        "UPDATE threads SET state = $3, state_since = now(),
           state_deadline = CASE WHEN $5::float8 IS NULL THEN NULL
                                 ELSE now() + make_interval(secs => $5::float8) END,
           generation = generation + CASE WHEN $4 THEN 1 ELSE 0 END,
           wake_attempts = CASE WHEN $3 IN ('active', 'cold', 'warm', 'pausing', 'archiving', 'deleting')
                                THEN 0 ELSE wake_attempts END,
           woken_for = CASE WHEN $3 = 'waking' THEN $6 ELSE woken_for END,
           resume_failures = CASE WHEN $3 IN ('active', 'cold', 'deleting') THEN 0 ELSE resume_failures END,
           resume_retry_at = CASE WHEN $3 IN ('active', 'cold', 'deleting') THEN NULL ELSE resume_retry_at END,
           restore_n = CASE WHEN $3 IN ('cold', 'failed', 'deleting', 'warm') THEN NULL ELSE restore_n END,
           restore_fallback_n = CASE WHEN $3 IN ('cold', 'failed', 'deleting', 'warm') THEN NULL
                                     ELSE restore_fallback_n END,
           waiting_for_slot_at = CASE WHEN $3 IN ('waking', 'active', 'pausing', 'failed', 'deleting') THEN NULL
                                      ELSE waiting_for_slot_at END,
           capacity_failures = CASE WHEN $3 IN ('active', 'failed', 'deleting') THEN 0 ELSE capacity_failures END,
           capacity_retry_at = CASE WHEN $3 IN ('active', 'failed', 'deleting') THEN NULL
                                    ELSE capacity_retry_at END,
           capacity_since = CASE WHEN $3 IN ('active', 'failed', 'deleting') THEN NULL ELSE capacity_since END,
           busy_noticed = CASE WHEN $3 IN ('active', 'failed', 'deleting') THEN false ELSE busy_noticed END,
           rev = rev + 1
         WHERE id = $1 AND state = ANY($2)",
    )
    .bind(thread_id)
    .bind(&from)
    .bind(m.to.as_str())
    .bind(m.bump_generation)
    .bind(m.deadline.map(secs))
    .bind(m.reason.as_str())
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if moved == 0 {
        return Ok(false);
    }
    append_into(
        conn,
        thread_id,
        &state_event(m.to.clone(), m.reason.clone(), m.detail.clone())?,
        committed,
    )
    .await?;
    Ok(true)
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

/// The user's `idle_to_warm_secs`, for a query over `threads t`.
const IDLE_SECS: &str = "public.user_idle_to_warm_secs(t.user_id)";
/// The user's `warm_to_cold_secs`, for a query over `threads t`.
const WARM_SECS: &str = "public.user_warm_to_cold_secs(t.user_id)";

/// When a `warm` thread is due to be archived, or, with `capsule_stale`
/// set, woken to write a capsule: once warm for the user's
/// `warm_to_cold_secs`, and for a stale one not before `capsule_retry_at`.
const WARM_DUE_AT: &str =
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
const WARM_DUE: &str = "(t.capsule_stale OR NOT COALESCE(t.capsule_incomplete_n = t.capsule_n, false))";

/// The longest delay between two capsule attempts of a stale thread.
const CAPSULE_RETRY_MAX_SECS: i64 = 24 * 60 * 60;

/// A `failed` thread wakes only for an input newer than its failure: the
/// inputs that were waiting when it failed would make a thread that cannot
/// start loop.
const FAILED_WAKES: &str = "t.state = 'failed' AND t.last_input_seq > t.delivered_input_seq
      AND t.last_input_seq > COALESCE(
      (SELECT max(seq) FROM events e WHERE e.thread_id = t.id AND e.type = 'thread.state'), 0)";

/// Whether waking the sleeping thread resumes its own machine
/// ([`REUSES_MACHINE`]).
async fn reuses_machine(conn: &mut PgConnection, thread_id: Uuid) -> StoreResult<bool> {
    let sql = format!("SELECT {REUSES_MACHINE} FROM threads w WHERE w.id = $1");
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_one(&mut *conn)
        .await?)
}

/// `active` threads to pause: no turn, nothing waiting, no restore
/// pending, and idle or woken to write a capsule.
/// `state, generation, restore_n, restore_fallback_n, capsule_n`.
type RestoreRow = (String, i64, Option<i64>, Option<i64>, Option<i64>);

/// `state, generation, restore_n, capsule_n, capsule_stale`.
type RestoreDoneRow = (String, i64, Option<i64>, Option<i64>, bool);

/// An `active` thread `t` that may pause: no turn open, nothing waiting, no
/// restore pending.
const MAY_PAUSE: &str = "t.state = 'active' AND t.open_turn_id IS NULL
      AND t.last_input_seq <= t.delivered_input_seq AND t.restore_n IS NULL";

/// An `active` thread `t` whose daemon has left an input untaken for `$1`
/// seconds: no turn that serves an input is open, an input waits above the
/// daemon's mark, and neither an input nor the end of a turn that served one
/// has moved the idle clock since.
const UNANSWERED: &str = "t.state = 'active' AND NOT (t.open_turn_id IS NOT NULL AND t.open_turn_for_input)
      AND t.last_input_seq > t.delivered_input_seq
      AND GREATEST(t.last_used_at, t.state_since) < now() - make_interval(secs => $1)";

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

/// What [`Store::delete_thread_row`] deleted.
#[derive(Debug)]
pub struct DeletedThread {
    /// The thread's last `rev`.
    pub rev: i64,
    /// Its owner.
    pub user_id: Uuid,
    /// The threads that were started from it, now with no parent.
    pub children: Vec<ThreadRow>,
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
        if super::accounts::account_deleting_in(&mut tx, user_id).await? {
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

    /// Make `m` for a thread at `generation` (any generation when `None`).
    /// `None` when the thread was not in `m.from` at that generation.
    pub async fn transition(
        &self,
        thread_id: Uuid,
        generation: Option<i64>,
        m: &Move<'_>,
    ) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let current: Option<(String, i64)> =
            sqlx::query_as("SELECT state, generation FROM threads WHERE id = $1 FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((state, at)) = current else {
            return Ok(None);
        };
        if !m.from.contains(&state.as_str()) || generation.is_some_and(|g| g != at) {
            return Ok(None);
        }
        let mut committed = Committed::none();
        cas_state(&mut tx, thread_id, m, &mut committed).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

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
        append_into(&mut tx, thread_id, &notice, &mut committed).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// Move to `failed` from any of `from`, bumping the generation so no
    /// token of the old sandboxes is accepted again. The caller destroys
    /// the sandboxes.
    pub async fn fail_thread(
        &self,
        thread_id: Uuid,
        from: &[&str],
        detail: Option<String>,
    ) -> StoreResult<Option<Committed>> {
        let mut m = Move::new(from, ThreadState::Failed, ThreadStateReason::Error).bump();
        m.detail = detail;
        self.transition(thread_id, None, &m).await
    }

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

    /// Any state but `deleting` → `deleting`, bumping the generation so no
    /// daemon token is accepted again. `None` when already `deleting` or
    /// gone.
    pub async fn begin_delete(&self, thread_id: Uuid, deadline: Duration) -> StoreResult<Option<Committed>> {
        self.transition(
            thread_id,
            None,
            &Move::new(ANY_STATE, ThreadState::Deleting, ThreadStateReason::Deleted)
                .deadline(deadline)
                .bump(),
        )
        .await
    }

    /// Delete a `deleting` thread's row. Every row that refers to it goes
    /// with it (the foreign keys cascade), except its `usage_ledger` rows,
    /// whose `thread_id` becomes null, and the threads started from it,
    /// which lose their `parent_thread_id` (and nothing else) in the same
    /// transaction. Returns the last `rev`, the owner and those threads as
    /// they are now, or `None` when there was no such `deleting` thread.
    pub async fn delete_thread_row(&self, thread_id: Uuid) -> StoreResult<Option<DeletedThread>> {
        let mut tx = self.pool.begin().await?;
        // The row first: from here no thread can be linked to it (linking
        // takes a key-share lock on it), so every child is found below.
        let found: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM threads WHERE id = $1 AND state = 'deleting' FOR UPDATE")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        if found.is_none() {
            tx.rollback().await?;
            return Ok(None);
        }
        let sql = format!(
            "UPDATE threads SET parent_thread_id = NULL, rev = rev + 1
             WHERE parent_thread_id = $1 RETURNING {THREAD_COLS}"
        );
        let children: Vec<ThreadRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_all(&mut *tx)
            .await?;
        let (rev, user_id): (i64, Uuid) =
            sqlx::query_as("DELETE FROM threads WHERE id = $1 RETURNING rev, user_id")
                .bind(thread_id)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(Some(DeletedThread {
            rev,
            user_id,
            children,
        }))
    }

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
            append_into(&mut tx, thread_id, &notice, &mut committed).await?;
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
            append_into(&mut tx, thread_id, &notice, &mut committed).await?;
        }
        tx.commit().await?;
        Ok(committed)
    }

    /// Take the re-drive of a thread in `state` past its deadline: the
    /// deadline moves on and the attempt is counted, so a concurrent tick
    /// does not drive it too. The attempts so far, this one included, or
    /// `None` when another caller took it or the thread moved.
    pub async fn claim_redrive(
        &self,
        thread_id: Uuid,
        state: &str,
        deadline: Duration,
    ) -> StoreResult<Option<i32>> {
        Ok(sqlx::query_scalar(
            "UPDATE threads SET state_deadline = now() + make_interval(secs => $3),
               wake_attempts = wake_attempts + 1
             WHERE id = $1 AND state = $2 AND state_deadline < now()
             RETURNING wake_attempts",
        )
        .bind(thread_id)
        .bind(state)
        .bind(secs(deadline))
        .fetch_optional(&self.pool)
        .await?)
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
        append_into(&mut tx, thread_id, &restored, &mut committed).await?;
        if stale || latest.is_some_and(|l| restore_n < l) {
            let notice = NewEvent::control(
                None,
                &EventData::Notice(Notice {
                    level: NoticeLevel::Warning,
                    code: ErrorCode::RestoredOlderCapsule,
                    message: "The thread was restored from an older capsule; later work was lost.".to_owned(),
                }),
            )?;
            append_into(&mut tx, thread_id, &notice, &mut committed).await?;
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

    /// The reaper's first query: whether any step of the tick has
    /// anything to do, whether any thread is awake or in a transition, and
    /// when the next `warm` thread ages. A queued thread is always due, so
    /// the in-process timer keeps running while anything waits.
    pub async fn due_threads(&self) -> StoreResult<DueThreads> {
        self.due_threads_besides(&[]).await
    }

    /// [`Store::due_threads`], not counting the deletions of the accounts
    /// in `waiting` (each waiting for its next try after a failed pass).
    pub async fn due_threads_besides(&self, waiting: &[Uuid]) -> StoreResult<DueThreads> {
        let sql = format!(
            "SELECT count(*) FILTER (WHERE
                      t.state IN ('waking', 'active', 'pausing', 'archiving', 'deleting')
                   OR (t.state IN ('warm', 'cold') AND t.last_input_seq > t.delivered_input_seq)
                   OR ({FAILED_WAKES})
                   OR (t.state = 'warm' AND {WARM_DUE} AND {WARM_DUE_AT} < now())
                   OR t.waiting_for_slot_at IS NOT NULL)
                      + (SELECT count(*) FROM account_deletions
                         WHERE completed_at IS NULL AND user_id <> ALL($1)),
                    count(*) FILTER (WHERE
                      t.state IN ('waking', 'active', 'pausing', 'archiving', 'deleting')),
                    min({WARM_DUE_AT}) FILTER (WHERE t.state = 'warm' AND {WARM_DUE})
             FROM threads t
             WHERE t.state <> 'cold' OR t.last_input_seq > t.delivered_input_seq
                OR t.waiting_for_slot_at IS NOT NULL"
        );
        let (due, busy, next_at): (i64, i64, Option<DateTime<Utc>>) =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(waiting)
                .fetch_one(&self.pool)
                .await?;
        Ok(DueThreads { due, busy, next_at })
    }

    /// `active` threads the reaper starts pausing ([`pause_due`]).
    pub async fn threads_to_pause(&self, rule: &PauseRule) -> StoreResult<Vec<ThreadRow>> {
        let due = pause_due(rule);
        let sql = format!("SELECT {THREAD_COLS} FROM threads t WHERE {due}");
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// `active` threads whose daemon has left an input untaken: no turn
    /// serving inputs is open, an input waits above the daemon's mark, and
    /// nothing has moved the idle clock for `limit` (an input, or the end of
    /// a turn that served one). Whether the daemon is connected is the
    /// caller's to check.
    pub async fn unanswered_inputs(&self, limit: Duration) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads t
             WHERE {UNANSWERED}"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(secs(limit))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Give up on the inputs the daemon of `generation` has left untaken
    /// for `limit` (see [`Store::unanswered_inputs`]): the inputs it owes a
    /// turn get an outcome (`input.cancelled`, reason `no_events`, written
    /// by the control plane), the mark passes them so they wake nothing, a
    /// turn open that serves no input is closed, and a `notice` says so.
    /// The caller then stops the thread (pause, then `failed`). Returns what
    /// was committed and the newest input's `seq`; `None` when the thread no
    /// longer qualifies.
    pub async fn give_up_inputs(
        &self,
        thread_id: Uuid,
        generation: i64,
        limit: Duration,
    ) -> StoreResult<Option<(Committed, i64)>> {
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "SELECT t.open_turn_id, t.delivered_input_seq, t.last_input_seq FROM threads t
             WHERE t.id = $2 AND t.generation = $3 AND {UNANSWERED}
             FOR UPDATE OF t"
        );
        let row: Option<(Option<Uuid>, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(secs(limit))
            .bind(thread_id)
            .bind(generation)
            .fetch_optional(&mut *tx)
            .await?;
        let Some((open, mark, last)) = row else {
            return Ok(None);
        };
        let mut committed = Committed::none();
        if let Some(turn) = open {
            let error = ErrorInfo::new(
                ErrorCode::Unavailable,
                "The sandbox did not take the thread's messages.",
            );
            close_turn_in(&mut tx, thread_id, turn, error, false, &mut committed).await?;
        }
        let owed = super::events::owed_inputs(&mut tx, thread_id, None, mark).await?;
        if !owed.is_empty() {
            let cancelled = NewEvent::control(
                None,
                &EventData::InputCancelled(InputCancelled {
                    input_seqs: owed,
                    reason: CancelReason::NoEvents,
                }),
            )?;
            append_into(&mut tx, thread_id, &cancelled, &mut committed).await?;
        }
        let notice = NewEvent::control(
            None,
            &EventData::Notice(Notice {
                level: NoticeLevel::Error,
                code: ErrorCode::Unavailable,
                message: "The sandbox did not take the thread's messages, so they were cancelled and the \
                          thread was stopped. A new message starts it again."
                    .to_owned(),
            }),
        )?;
        append_into(&mut tx, thread_id, &notice, &mut committed).await?;
        sqlx::query("UPDATE threads SET delivered_input_seq = last_input_seq WHERE id = $1")
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some((committed, last)))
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

    /// Transitional threads (and `deleting` ones) past their deadline.
    pub async fn overdue(&self) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads
             WHERE state IN ('waking', 'pausing', 'archiving', 'deleting')
               AND COALESCE(state_deadline, state_since) < now()"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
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

    /// Close the open turn `turn_id` on the daemon's behalf (events.md,
    /// guarantee 5): `turn.completed` with `status: failed` and `code`, its
    /// usage from the ledger, then its open approvals resolved `cancelled`
    /// by `turn_closed`. Marks the turn as owed a recovery trigger. `None`
    /// when `turn_id` is no longer the open turn.
    pub async fn close_turn(
        &self,
        thread_id: Uuid,
        turn_id: Uuid,
        error: ErrorInfo,
    ) -> StoreResult<Option<Committed>> {
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        if !close_turn_in(&mut tx, thread_id, turn_id, error, true, &mut committed).await? {
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(committed))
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

    /// Store an abort of `turn`, for the next `welcome`, if that turn is
    /// still open. `delivered`: it reached a connected daemon, which starts
    /// the abort clock.
    pub async fn set_pending_abort(
        &self,
        thread_id: Uuid,
        turn: Uuid,
        abort: &nanode_proto::daemon::Abort,
        delivered: bool,
    ) -> StoreResult<()> {
        let value = serde_json::to_value(abort).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        sqlx::query(
            "UPDATE threads SET pending_abort = $3,
               abort_requested_at = CASE WHEN $4 THEN COALESCE(abort_requested_at, now())
                                         ELSE abort_requested_at END
             WHERE id = $1 AND open_turn_id = $2",
        )
        .bind(thread_id)
        .bind(turn)
        .bind(value)
        .bind(delivered)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A `welcome` carried the pending abort: its clock starts now, unless
    /// it already runs.
    pub async fn abort_delivered(&self, thread_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "UPDATE threads SET abort_requested_at = COALESCE(abort_requested_at, now())
             WHERE id = $1 AND pending_abort IS NOT NULL AND open_turn_id IS NOT NULL",
        )
        .bind(thread_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The daemon confirmed a `welcome` that carried the pending abort.
    pub async fn clear_pending_abort(&self, thread_id: Uuid) -> StoreResult<()> {
        sqlx::query("UPDATE threads SET pending_abort = NULL WHERE id = $1 AND pending_abort IS NOT NULL")
            .bind(thread_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Take the turn owed a recovery trigger, clearing it, so the trigger is
    /// appended at most once.
    pub async fn take_recovery_turn(&self, thread_id: Uuid) -> StoreResult<Option<Uuid>> {
        Ok(sqlx::query_scalar(
            "UPDATE threads t SET recovery_turn_id = NULL
             FROM (SELECT id, recovery_turn_id FROM threads WHERE id = $1 FOR UPDATE) old
             WHERE t.id = old.id AND old.recovery_turn_id IS NOT NULL
             RETURNING old.recovery_turn_id",
        )
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Threads in `state`, for the tick.
    pub async fn threads_in_state(&self, state: &str) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads WHERE state = $1 ORDER BY waiting_for_slot_at NULLS LAST, state_since"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(state)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Threads with an open turn, for the turn limits.
    pub async fn threads_with_open_turn(&self) -> StoreResult<Vec<(ThreadRow, i32)>> {
        let sql = format!(
            "SELECT {THREAD_COLS}, COALESCE((SELECT max_turn_secs FROM user_settings s WHERE s.user_id = threads.user_id), 7200)
               AS max_turn_secs
             FROM threads WHERE open_turn_id IS NOT NULL"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|r| {
                use sqlx::Row;
                Ok((
                    <ThreadRow as sqlx::FromRow<_>>::from_row(r)?,
                    r.try_get::<i32, _>("max_turn_secs")?,
                ))
            })
            .collect()
    }

    /// Threads the reaper wakes: `warm` and `cold` threads with inputs
    /// waiting, and `failed` threads with an input newer than the failure
    /// (a new message retries; the inputs that were waiting when the thread
    /// failed do not by themselves, or a thread that cannot start would
    /// loop). Not queued ones: [`Store::waiting_to_start`] has those, in
    /// order.
    pub async fn threads_to_wake(&self) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads t
             WHERE t.waiting_for_slot_at IS NULL
               AND ((t.state IN ('cold', 'warm') AND t.last_input_seq > t.delivered_input_seq)
                    OR ({FAILED_WAKES}))
             ORDER BY t.state_since"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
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

    /// `active` threads whose current sandbox has not been seen for
    /// `after` (or never, and the thread has been active that long).
    pub async fn unseen_active(&self, after: Duration) -> StoreResult<Vec<ThreadRow>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads t
             WHERE t.state = 'active'
               AND t.state_since < now() - make_interval(secs => $1)
               AND COALESCE((SELECT s.last_seen_at FROM sandboxes s
                              WHERE s.thread_id = t.id AND s.generation = t.generation), t.state_since)
                   < now() - make_interval(secs => $1)"
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(secs(after))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Delete `daemon_requests` rows older than `ttl`. Returns how many rows
    /// went. (Artifacts past `expires_at` keep their rows; the sweep
    /// deletes their bytes: [`Store::expire_artifacts`].)
    pub async fn delete_expired(&self, ttl: Duration) -> StoreResult<u64> {
        Ok(
            sqlx::query("DELETE FROM daemon_requests WHERE created_at < now() - make_interval(secs => $1)")
                .bind(secs(ttl))
                .execute(&self.pool)
                .await?
                .rows_affected(),
        )
    }
}

/// Close the open turn `turn_id` in `conn`: `turn.completed` with `status:
/// failed`, its usage from the ledger, then its open approvals resolved
/// `cancelled` by `turn_closed`. `recovery`: the turn is owed a recovery
/// trigger. `false` when `turn_id` is not the open turn.
async fn close_turn_in(
    conn: &mut PgConnection,
    thread_id: Uuid,
    turn_id: Uuid,
    error: ErrorInfo,
    recovery: bool,
    committed: &mut Committed,
) -> StoreResult<bool> {
    let row: Option<(Option<Uuid>, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT open_turn_id, turn_started_at FROM threads WHERE id = $1 FOR UPDATE")
            .bind(thread_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((Some(open), started)) = row else {
        return Ok(false);
    };
    if open != turn_id {
        return Ok(false);
    }
    let totals: LedgerTotals = sqlx::query_as(
        "SELECT COALESCE(sum(input_tokens), 0)::bigint AS input_tokens,
                COALESCE(sum(output_tokens), 0)::bigint AS output_tokens,
                COALESCE(sum(cache_read_tokens), 0)::bigint AS cache_read_tokens,
                COALESCE(sum(cache_write_tokens), 0)::bigint AS cache_write_tokens,
                count(*)::bigint AS model_calls,
                COALESCE(sum(cost_usd_micros), 0)::bigint AS cost_usd_micros
         FROM usage_ledger WHERE thread_id = $1 AND turn_id = $2 AND kind = 'model'",
    )
    .bind(thread_id)
    .bind(turn_id)
    .fetch_one(&mut *conn)
    .await?;
    let duration_ms = started
        .map(|s| u64::try_from((Utc::now() - s).num_milliseconds()).unwrap_or(0))
        .unwrap_or(0);
    let completed = NewEvent::control(
        Some(turn_id),
        &EventData::TurnCompleted(TurnCompleted {
            status: TurnStatus::Failed,
            error: Some(error),
            aborted_by: None,
            usage: Some(totals.to_turn_usage()),
            harness_usage: None,
            duration_ms,
        }),
    )?;
    append_into(conn, thread_id, &completed, committed).await?;
    cancel_turn(conn, thread_id, turn_id, &ResolvedBy::TurnClosed, committed).await?;
    if recovery {
        sqlx::query("UPDATE threads SET recovery_turn_id = $2 WHERE id = $1")
            .bind(thread_id)
            .bind(turn_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(true)
}
