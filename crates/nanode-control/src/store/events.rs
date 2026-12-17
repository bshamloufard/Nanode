//! The append transaction (data-model.md, Appending an event) and reading
//! the log.

use chrono::{DateTime, Utc};
use nanode_proto::client::EventsPageRequest;
use nanode_proto::daemon::DaemonEvent;
use nanode_proto::events::is_input_type;
use nanode_proto::{Event, EventData};
use serde_json::Value;
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use super::{Committed, Store, StoreError, StoreResult, THREAD_COLS, ThreadRow};

/// Who writes an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The control plane itself.
    Control,
    /// The daemon of boot `boot_id`, as its `n`-th event.
    Daemon {
        /// The daemon process.
        boot_id: Uuid,
        /// Its counter.
        n: i64,
    },
}

/// An event before it has a `seq`.
#[derive(Debug, Clone)]
pub struct NewEvent {
    /// When it happened at its origin.
    pub ts: DateTime<Utc>,
    /// Its type.
    pub event_type: String,
    /// Its turn.
    pub turn_id: Option<Uuid>,
    /// Its data.
    pub data: Value,
    /// Who writes it.
    pub origin: Origin,
}

impl NewEvent {
    /// A control-plane event from typed data, stamped now.
    pub fn control(turn_id: Option<Uuid>, data: &EventData) -> StoreResult<Self> {
        let (event_type, data) = data
            .to_parts()
            .map_err(|e| StoreError::Corrupt(format!("event data: {e}")))?;
        Ok(Self {
            ts: Utc::now(),
            event_type,
            turn_id,
            data,
            origin: Origin::Control,
        })
    }

    /// A daemon event, as received.
    pub fn daemon(boot_id: Uuid, event: DaemonEvent) -> Self {
        Self {
            ts: event.ts,
            origin: Origin::Daemon { boot_id, n: event.n },
            event_type: event.event_type,
            turn_id: event.turn_id,
            data: event.data,
        }
    }
}

/// What appending a daemon event did.
#[derive(Debug)]
// Returned once per call and consumed at once; boxing buys nothing.
#[allow(clippy::large_enum_variant)]
pub enum DaemonAppend {
    /// Appended at this `seq`.
    Appended(Committed),
    /// Its `n` was taken before: a resend. The `seq` it became, if it was
    /// appended rather than dropped.
    Resent(Option<i64>),
    /// Its turn was already closed: `acked_event_n` advanced, nothing appended.
    Dropped,
}

const APPEND_UPDATE: &str = "UPDATE threads SET
      last_seq = last_seq + 1,
      rev = rev + 1,
      last_activity_at = CASE WHEN $2 THEN now() ELSE last_activity_at END,
      last_used_at = CASE WHEN $3 OR ($6 = 'turn.completed' AND open_turn_for_input) THEN now()
                          ELSE last_used_at END,
      woken_for = CASE WHEN $3 THEN NULL ELSE woken_for END,
      last_input_seq = CASE WHEN $3 THEN last_seq + 1 ELSE last_input_seq END,
      acked_event_n = CASE WHEN $4::uuid IS NULL THEN acked_event_n ELSE $5 END,
      last_daemon_output_at = CASE WHEN $4::uuid IS NULL THEN last_daemon_output_at ELSE now() END,
      open_turn_id = CASE WHEN $6 = 'turn.started' THEN $7
                          WHEN $6 = 'turn.completed' THEN NULL ELSE open_turn_id END,
      turn_started_at = CASE WHEN $6 = 'turn.started' THEN now()
                             WHEN $6 = 'turn.completed' THEN NULL ELSE turn_started_at END,
      abort_requested_at = CASE WHEN $6 IN ('turn.started', 'turn.completed') THEN NULL
                                ELSE abort_requested_at END,
      pending_abort = CASE WHEN $6 IN ('turn.started', 'turn.completed') THEN NULL ELSE pending_abort END,
      open_turn_for_input = CASE WHEN $6 IN ('turn.started', 'turn.completed') THEN false
                                 ELSE open_turn_for_input END
    WHERE id = $1 AND ($4::uuid IS NULL OR (daemon_boot_id = $4 AND acked_event_n = $5 - 1))
    RETURNING ";

/// Append one event inside the caller's transaction. Returns `None` when no
/// row was updated: the thread is gone, or (for a daemon event) its `n` is
/// not the next one for the boot.
pub(crate) async fn append(
    conn: &mut PgConnection,
    thread_id: Uuid,
    event: &NewEvent,
) -> StoreResult<Option<(Event, ThreadRow)>> {
    let input = is_input_type(&event.event_type);
    let (boot_id, n) = match event.origin {
        Origin::Control => (None, 0),
        Origin::Daemon { boot_id, n } => (Some(boot_id), n),
    };
    let activity = input || boot_id.is_some();
    let sql = format!("{APPEND_UPDATE}{THREAD_COLS}, now() AS commit_time");
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(thread_id)
        .bind(activity)
        .bind(input)
        .bind(boot_id)
        .bind(n)
        .bind(&event.event_type)
        .bind(event.turn_id)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(None);
    };
    let thread = <ThreadRow as sqlx::FromRow<_>>::from_row(&row)?;
    let commit_time: DateTime<Utc> = row.try_get("commit_time")?;
    let stored = Event {
        thread_id,
        seq: thread.last_seq,
        ts: event.ts.min(commit_time),
        event_type: event.event_type.clone(),
        turn_id: event.turn_id,
        data: event.data.clone(),
    };
    sqlx::query(
        "INSERT INTO events (thread_id, seq, user_id, ts, type, turn_id, data, boot_id, boot_n)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(thread_id)
    .bind(stored.seq)
    .bind(thread.user_id)
    .bind(stored.ts)
    .bind(&stored.event_type)
    .bind(stored.turn_id)
    .bind(&stored.data)
    .bind(boot_id)
    .bind(boot_id.map(|_| n))
    .execute(&mut *conn)
    .await?;
    Ok(Some((stored, thread)))
}

/// Append and record it in `committed`; a missing thread is an error here.
pub(crate) async fn append_into(
    conn: &mut PgConnection,
    thread_id: Uuid,
    event: &NewEvent,
    committed: &mut Committed,
) -> StoreResult<Event> {
    let (stored, thread) = append(conn, thread_id, event)
        .await?
        .ok_or_else(|| StoreError::Corrupt(format!("append to missing thread {thread_id}")))?;
    committed.push(stored.clone(), thread);
    Ok(stored)
}

/// Input `s` of thread `$1` is settled: its fate stands and it is not sent
/// to a daemon again ([`Store::inputs_settled`]). The one definition of
/// which inputs are delivered again; an input that is not settled is owed a
/// turn.
const SETTLED: &str = "EXISTS (
       SELECT 1 FROM events e
       WHERE e.thread_id = $1 AND e.seq > s
         AND ((e.type = 'input.cancelled' AND e.data->'input_seqs' @> jsonb_build_array(s))
           OR (e.type = 'input.consumed' AND e.data->>'input_seq' = s::text AND e.turn_id IS NULL)
           OR (e.turn_id IS NOT NULL
               AND ((e.type = 'input.consumed' AND e.data->>'input_seq' = s::text)
                 OR (e.type = 'turn.started' AND e.data->'input_seqs' @> jsonb_build_array(s)))
               AND EXISTS (
                 SELECT 1 FROM events c
                 WHERE c.thread_id = $1 AND c.type = 'turn.completed'
                   AND c.turn_id = e.turn_id AND c.boot_id IS NOT NULL))))";

/// The thread's inputs owed a turn (not settled), ascending: those among
/// `seqs` when given, otherwise those above `mark`.
pub(crate) async fn owed_inputs(
    conn: &mut PgConnection,
    thread_id: Uuid,
    seqs: Option<&[i64]>,
    mark: i64,
) -> StoreResult<Vec<i64>> {
    let sql = format!(
        "SELECT s FROM (SELECT i.seq AS s FROM events i
                        WHERE i.thread_id = $1 AND i.type IN ('message.user', 'trigger.received')
                          AND (i.seq = ANY($2) OR ($2 IS NULL AND i.seq > $3))) inputs
         WHERE NOT {SETTLED}
         ORDER BY s"
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(thread_id)
        .bind(seqs)
        .bind(mark)
        .fetch_all(&mut *conn)
        .await?)
}

pub(super) fn event_from_row(row: &sqlx::postgres::PgRow) -> StoreResult<Event> {
    Ok(Event {
        thread_id: row.try_get("thread_id")?,
        seq: row.try_get("seq")?,
        ts: row.try_get("ts")?,
        event_type: row.try_get("type")?,
        turn_id: row.try_get("turn_id")?,
        data: row.try_get("data")?,
    })
}

impl Store {
    /// Append control-plane events in one transaction.
    pub async fn append_control(&self, thread_id: Uuid, events: &[NewEvent]) -> StoreResult<Committed> {
        let mut tx = self.pool.begin().await?;
        let mut committed = Committed::none();
        for event in events {
            append_into(&mut tx, thread_id, event, &mut committed).await?;
        }
        tx.commit().await?;
        Ok(committed)
    }

    /// Append a daemon event, or recognise a resend. `closed_turn` says the
    /// event names a turn already closed: then only `acked_event_n` moves.
    /// `serves_input` says the event opens a turn for an input still owed
    /// one, or takes such an input into the open turn: the open turn then
    /// serves inputs, and only such a turn moves the idle clock when it
    /// ends (data-model.md, Rules).
    pub async fn append_daemon(
        &self,
        thread_id: Uuid,
        event: NewEvent,
        closed_turn: bool,
        serves_input: bool,
    ) -> StoreResult<DaemonAppend> {
        let Origin::Daemon { boot_id, n } = event.origin else {
            return Err(StoreError::Corrupt("daemon append of a control event".into()));
        };
        let mut tx = self.pool.begin().await?;
        if closed_turn {
            let moved = sqlx::query(
                "UPDATE threads SET acked_event_n = $3
                 WHERE id = $1 AND daemon_boot_id = $2 AND acked_event_n = $3 - 1",
            )
            .bind(thread_id)
            .bind(boot_id)
            .bind(n)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            tx.commit().await?;
            return Ok(if moved == 1 {
                DaemonAppend::Dropped
            } else {
                DaemonAppend::Resent(self.seq_of_boot_n(thread_id, boot_id, n).await?)
            });
        }
        match append(&mut tx, thread_id, &event).await? {
            Some((stored, thread)) => {
                if serves_input && thread.open_turn_id.is_some() {
                    sqlx::query("UPDATE threads SET open_turn_for_input = true WHERE id = $1")
                        .bind(thread_id)
                        .execute(&mut *tx)
                        .await?;
                }
                let mut committed = Committed::none();
                committed.push(stored, thread);
                // A turn's pending approvals end with it, in the same
                // transaction, so a resend never finds the turn closed and
                // its approvals still open.
                if event.event_type == "turn.completed"
                    && let Some(turn) = event.turn_id
                {
                    super::approvals::cancel_turn(
                        &mut tx,
                        thread_id,
                        turn,
                        &nanode_proto::common::ResolvedBy::Daemon,
                        &mut committed,
                    )
                    .await?;
                }
                tx.commit().await?;
                Ok(DaemonAppend::Appended(committed))
            }
            None => {
                tx.rollback().await?;
                Ok(DaemonAppend::Resent(
                    self.seq_of_boot_n(thread_id, boot_id, n).await?,
                ))
            }
        }
    }

    /// Which of the inputs `seqs` already have an outcome in the log: an
    /// `input.consumed` naming them, or an `input.cancelled` or
    /// `turn.started` listing them.
    pub async fn inputs_with_outcome(&self, thread_id: Uuid, seqs: &[i64]) -> StoreResult<Vec<i64>> {
        Ok(sqlx::query_scalar(
            "SELECT s FROM unnest($2::bigint[]) AS s
             WHERE EXISTS (
               SELECT 1 FROM events e
               WHERE e.thread_id = $1 AND e.seq > s
                 AND ((e.type = 'input.consumed' AND e.data->>'input_seq' = s::text)
                   OR (e.type IN ('input.cancelled', 'turn.started')
                       AND e.data->'input_seqs' @> jsonb_build_array(s))))",
        )
        .bind(thread_id)
        .bind(seqs)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Those of `seqs` whose fate stands, and which are not to be sent to a
    /// daemon again: cancelled, handled without a turn, or taken into a
    /// turn that the daemon itself completed. An input whose turn the
    /// control plane closed (its daemon was lost) runs again (events.md,
    /// guarantee 12).
    pub async fn inputs_settled(&self, thread_id: Uuid, seqs: &[i64]) -> StoreResult<Vec<i64>> {
        let sql = format!("SELECT s FROM unnest($2::bigint[]) AS s WHERE {SETTLED}");
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .bind(seqs)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Those of `seqs` that are inputs of the thread still owed a turn: not
    /// settled ([`Store::inputs_settled`]), so either never answered or to
    /// be delivered again after a loss or a restore.
    pub async fn owed_inputs(&self, thread_id: Uuid, seqs: &[i64]) -> StoreResult<Vec<i64>> {
        owed_inputs(&mut *self.pool.acquire().await?, thread_id, Some(seqs), 0).await
    }

    /// The thread's inputs above `mark` still owed a turn, ascending.
    pub async fn owed_inputs_above(&self, thread_id: Uuid, mark: i64) -> StoreResult<Vec<i64>> {
        owed_inputs(&mut *self.pool.acquire().await?, thread_id, None, mark).await
    }

    /// The `seq` a daemon event became, if it was appended.
    pub async fn seq_of_boot_n(&self, thread_id: Uuid, boot_id: Uuid, n: i64) -> StoreResult<Option<i64>> {
        Ok(
            sqlx::query_scalar(
                "SELECT seq FROM events WHERE thread_id = $1 AND boot_id = $2 AND boot_n = $3",
            )
            .bind(thread_id)
            .bind(boot_id)
            .bind(n)
            .fetch_optional(&self.pool)
            .await?,
        )
    }

    /// A page of events, ascending.
    pub async fn events_page(&self, thread_id: Uuid, page: EventsPageRequest) -> StoreResult<Vec<Event>> {
        let rows = match page {
            EventsPageRequest::After { after, limit } => {
                sqlx::query(
                    "SELECT thread_id, seq, ts, type, turn_id, data FROM events
                     WHERE thread_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
                )
                .bind(thread_id)
                .bind(after)
                .bind(i64::from(limit))
                .fetch_all(&self.pool)
                .await?
            }
            EventsPageRequest::Before { before, limit } => {
                sqlx::query(
                    "SELECT * FROM (SELECT thread_id, seq, ts, type, turn_id, data FROM events
                       WHERE thread_id = $1 AND seq < $2 ORDER BY seq DESC LIMIT $3) page
                     ORDER BY seq",
                )
                .bind(thread_id)
                .bind(before)
                .bind(i64::from(limit))
                .fetch_all(&self.pool)
                .await?
            }
        };
        rows.iter().map(event_from_row).collect()
    }

    /// Events with `after < seq <= through`, ascending.
    pub async fn events_between(&self, thread_id: Uuid, after: i64, through: i64) -> StoreResult<Vec<Event>> {
        let rows = sqlx::query(
            "SELECT thread_id, seq, ts, type, turn_id, data FROM events
             WHERE thread_id = $1 AND seq > $2 AND seq <= $3 ORDER BY seq",
        )
        .bind(thread_id)
        .bind(after)
        .bind(through)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(event_from_row).collect()
    }

    /// Input events above `after`, ascending.
    pub async fn inputs_after(&self, thread_id: Uuid, after: i64) -> StoreResult<Vec<Event>> {
        let rows = sqlx::query(
            "SELECT thread_id, seq, ts, type, turn_id, data FROM events
             WHERE thread_id = $1 AND seq > $2 AND type IN ('message.user', 'trigger.received')
             ORDER BY seq",
        )
        .bind(thread_id)
        .bind(after)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(event_from_row).collect()
    }

    /// Whether a turn id appears anywhere in the thread's log.
    pub async fn turn_in_log(&self, thread_id: Uuid, turn_id: Uuid) -> StoreResult<bool> {
        Ok(
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM events WHERE thread_id = $1 AND turn_id = $2)")
                .bind(thread_id)
                .bind(turn_id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Ids of the items of `turn_id` that have started and not completed.
    pub async fn open_items(&self, thread_id: Uuid, turn_id: Uuid) -> StoreResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT item_id FROM (
               SELECT data->'item'->>'id' AS item_id,
                      bool_or(type = 'item.completed') AS done
               FROM events
               WHERE thread_id = $1 AND turn_id = $2 AND type IN ('item.started', 'item.completed')
               GROUP BY 1) items
             WHERE NOT done AND item_id IS NOT NULL",
        )
        .bind(thread_id)
        .bind(turn_id)
        .fetch_all(&self.pool)
        .await?)
    }
}
