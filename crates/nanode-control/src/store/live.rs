//! `live_activities`, and what one shows: where each of a user's threads
//! is, read from the log (client-protocol.md, Live Activities).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use nanode_proto::client::{LivePhase, LiveThread};
use nanode_proto::common::{ThreadState, TurnStatus};
use nanode_proto::events::{Item, ItemDetail};
use nanode_proto::{Event, EventData, Secret};
use sqlx::Row as _;
use uuid::Uuid;

use super::events::event_from_row;
use super::{SealedSecret, Store, StoreResult, THREAD_COLS, ThreadRow};

/// A Live Activity that can be told something.
#[derive(Debug, Clone)]
pub struct LiveActivity {
    /// The device that shows it.
    pub device_id: Uuid,
    /// Its push token, lowercase hex.
    pub token: Secret,
    /// The key its news is sealed with, itself sealed.
    pub key: SealedSecret,
    /// `sandbox` or `production`.
    pub environment: String,
    /// The app's bundle id.
    pub bundle_id: String,
    /// When the device put it up.
    pub started_at: DateTime<Utc>,
}

/// What the last look at a user's threads found ([`Store::live_threads`]).
#[derive(Debug, Default)]
pub struct LastLook(HashMap<Uuid, (Mark, Option<LiveThread>)>);

/// Of a thread's row, all that decides what a Live Activity shows of it:
/// the rest is read from its log, which only grows, and grows `last_seq`.
#[derive(Debug, PartialEq, Eq)]
struct Mark {
    last_seq: i64,
    last_read_seq: i64,
    last_input_seq: i64,
    open_turn_id: Option<Uuid>,
    state: String,
    title: String,
}

impl Mark {
    fn of(row: &ThreadRow) -> Self {
        Self {
            last_seq: row.last_seq,
            last_read_seq: row.last_read_seq,
            last_input_seq: row.last_input_seq,
            open_turn_id: row.open_turn_id,
            state: row.state.clone(),
            title: row.title.clone(),
        }
    }
}

/// The most threads read for one user's activity.
const MAX_THREADS: i64 = 20;

const COLS: &str = "thread_id, seq, ts, type, turn_id, data";

/// The main agent's item, and not one of an agent it started.
const MAIN: &str = "data->'item'->>'agent_id' IS NULL";

impl Store {
    /// Keep `activity` as the one its device shows, in place of any other,
    /// and take its token from any other device. Returns `false`, changing
    /// nothing, when `max` other devices of the user show one.
    pub async fn put_live_activity(
        &self,
        user_id: Uuid,
        activity: &LiveActivity,
        max: u32,
    ) -> StoreResult<bool> {
        let mut tx = self.pool.begin().await?;
        // One registration of a user at a time, as for `put_device`.
        sqlx::query("SELECT 1 FROM auth.users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM live_activities WHERE token = $3 AND NOT (user_id = $1 AND device_id = $2)")
            .bind(user_id)
            .bind(activity.device_id)
            .bind(activity.token.expose())
            .execute(&mut *tx)
            .await?;
        let others: i64 =
            sqlx::query_scalar("SELECT count(*) FROM live_activities WHERE user_id = $1 AND device_id <> $2")
                .bind(user_id)
                .bind(activity.device_id)
                .fetch_one(&mut *tx)
                .await?;
        if others >= i64::from(max) {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO live_activities AS a
               (user_id, device_id, token, key_nonce, key_ciphertext, key_version, environment, bundle_id, started_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (user_id, device_id) DO UPDATE SET
               token = excluded.token,
               key_nonce = excluded.key_nonce,
               key_ciphertext = excluded.key_ciphertext,
               key_version = excluded.key_version,
               environment = excluded.environment,
               bundle_id = excluded.bundle_id,
               updates = CASE WHEN a.started_at = excluded.started_at THEN a.updates ELSE 0 END,
               started_at = excluded.started_at,
               updated_at = now()",
        )
        .bind(user_id)
        .bind(activity.device_id)
        .bind(activity.token.expose())
        .bind(&activity.key.nonce)
        .bind(&activity.key.ciphertext)
        .bind(activity.key.key_version)
        .bind(&activity.environment)
        .bind(&activity.bundle_id)
        .bind(activity.started_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Forget the activity of a device; with `token`, only while it is
    /// still that one.
    pub async fn delete_live_activity(
        &self,
        user_id: Uuid,
        device_id: Uuid,
        token: Option<&Secret>,
    ) -> StoreResult<()> {
        sqlx::query(
            "DELETE FROM live_activities
             WHERE user_id = $1 AND device_id = $2 AND ($3::text IS NULL OR token = $3)",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(token.map(Secret::expose))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The user's activities.
    pub async fn live_activities(&self, user_id: Uuid) -> StoreResult<Vec<LiveActivity>> {
        let rows = sqlx::query(
            "SELECT device_id, token, key_nonce, key_ciphertext, key_version, environment, bundle_id, started_at
             FROM live_activities WHERE user_id = $1 ORDER BY device_id",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(LiveActivity {
                    device_id: r.try_get("device_id")?,
                    token: Secret::new(r.try_get::<String, _>("token")?),
                    key: SealedSecret {
                        nonce: r.try_get("key_nonce")?,
                        ciphertext: r.try_get("key_ciphertext")?,
                        key_version: r.try_get("key_version")?,
                    },
                    environment: r.try_get("environment")?,
                    bundle_id: r.try_get("bundle_id")?,
                    started_at: r.try_get("started_at")?,
                })
            })
            .collect()
    }

    /// Everyone who has one.
    pub async fn live_users(&self) -> StoreResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar("SELECT DISTINCT user_id FROM live_activities")
            .fetch_all(&self.pool)
            .await?)
    }

    /// Count one more update to the activity and return its number; `None`
    /// when the device shows another one by now.
    pub async fn count_live_update(
        &self,
        user_id: Uuid,
        activity: &LiveActivity,
    ) -> StoreResult<Option<i64>> {
        Ok(sqlx::query_scalar(
            "UPDATE live_activities SET updates = updates + 1, updated_at = now()
             WHERE user_id = $1 AND device_id = $2 AND token = $3 RETURNING updates",
        )
        .bind(user_id)
        .bind(activity.device_id)
        .bind(activity.token.expose())
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The user's threads that are at something, and those that ended after
    /// `ended_after` and were not read since. Whole texts; in no order. The
    /// log is read only of threads that have moved since `last`.
    pub async fn live_threads(
        &self,
        user_id: Uuid,
        ended_after: DateTime<Utc>,
        last: &mut LastLook,
    ) -> StoreResult<Vec<LiveThread>> {
        let sql = format!(
            "SELECT {THREAD_COLS} FROM threads
             WHERE user_id = $1 AND state <> 'deleting' AND archived_at IS NULL
               AND (open_turn_id IS NOT NULL OR last_input_seq > delivered_input_seq
                    OR last_activity_at > $2 OR (state = 'failed' AND state_since > $2))
             ORDER BY last_activity_at DESC, id LIMIT $3"
        );
        let rows: Vec<ThreadRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .bind(ended_after)
            .bind(MAX_THREADS)
            .fetch_all(&self.pool)
            .await?;
        let mut look = HashMap::new();
        for row in &rows {
            let mark = Mark::of(row);
            let known = last.0.remove(&row.id).filter(|(then, _)| *then == mark);
            let thread = match (known, row.open_turn_id) {
                (Some((_, thread)), _) => thread.filter(|t| is_shown(t, ended_after)),
                (None, Some(turn)) => self.live_turn(row, turn).await?,
                (None, None) => self.live_between_turns(row, ended_after).await?,
            };
            look.insert(row.id, (mark, thread));
        }
        *last = LastLook(look);
        Ok(last.0.values().filter_map(|(_, thread)| thread.clone()).collect())
    }

    /// The newest event that `rule` picks from the thread's, `$2` and `$3`
    /// in it being `turn` and `seq`.
    async fn newest(
        &self,
        thread_id: Uuid,
        rule: &str,
        turn: Option<Uuid>,
        seq: i64,
    ) -> StoreResult<Option<Event>> {
        let sql = format!(
            "SELECT {COLS} FROM events
             WHERE thread_id = $1 AND ($2::uuid IS NULL OR turn_id = $2) AND seq > $3 AND {rule}
             ORDER BY seq DESC LIMIT 1"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(thread_id)
            .bind(turn)
            .bind(seq)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(event_from_row).transpose()
    }

    /// A thread with its turn open.
    async fn live_turn(&self, row: &ThreadRow, turn: Uuid) -> StoreResult<Option<LiveThread>> {
        let Some(began) = self
            .newest(row.id, "type = 'turn.started'", Some(turn), 0)
            .await?
        else {
            return Ok(None);
        };
        let mut thread = live_thread(row, LivePhase::Working, began.ts);
        thread.last = self.last_call(row.id, turn, began.seq).await?;

        let asked = sqlx::query(
            "SELECT e.thread_id, e.seq, e.ts, e.type, e.turn_id, e.data
             FROM approvals a JOIN events e ON e.thread_id = a.thread_id AND e.seq = a.requested_seq
             WHERE a.thread_id = $1 AND a.decision IS NULL ORDER BY e.seq LIMIT 1",
        )
        .bind(row.id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(event) = asked.as_ref().map(event_from_row).transpose()?
            && let Ok(EventData::ApprovalRequested(ask)) = event.parse()
        {
            thread.phase = LivePhase::Asking;
            thread.until = Some(event.ts);
            thread.ask = Some(ask);
            return Ok(Some(thread));
        }

        // Looked for among the newest only: a call still open is one of the
        // last the main agent made.
        let sql = format!(
            "SELECT {COLS} FROM (
               SELECT {COLS} FROM events
               WHERE thread_id = $1 AND turn_id = $2 AND seq > $3 AND type = 'item.started' AND {MAIN}
               ORDER BY seq DESC LIMIT 10) s
             WHERE NOT EXISTS (
               SELECT 1 FROM events c
               WHERE c.thread_id = $1 AND c.seq > s.seq AND c.turn_id = $2 AND c.type = 'item.completed'
                 AND c.data->'item'->>'id' = s.data->'item'->>'id')
             ORDER BY seq DESC LIMIT 1"
        );
        let open = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(row.id)
            .bind(turn)
            .bind(began.seq)
            .fetch_optional(&self.pool)
            .await?;
        thread.now = open
            .as_ref()
            .map(event_from_row)
            .transpose()?
            .and_then(|e| item(&e));
        if thread.now.is_none()
            && let Some(task) = self.awaited_task(row.id, turn, began.seq).await?
        {
            thread.phase = LivePhase::Waiting;
            thread.task = Some(task);
        }
        Ok(Some(thread))
    }

    /// The task an open turn with no open item waits for: the agent has
    /// said its piece, nothing has come to it since, and a task it wants to
    /// hear of still runs. The phone's thread screen reads the same
    /// (`ThreadMapper.turnWait`).
    async fn awaited_task(&self, thread_id: Uuid, turn: Uuid, after: i64) -> StoreResult<Option<String>> {
        let newest = self
            .newest(
                thread_id,
                "type IN ('item.started', 'item.completed', 'input.consumed')",
                Some(turn),
                after,
            )
            .await?;
        let Some(newest) = newest else { return Ok(None) };
        let spoke = newest.event_type == "item.completed"
            && matches!(item(&newest), Some(i) if matches!(i.detail, ItemDetail::AgentMessage(_)));
        if !spoke {
            return Ok(None);
        }
        // The oldest that runs; nothing when one has ended since, as the
        // agent is about to hear of that.
        Ok(sqlx::query_scalar(
            "WITH tasks AS (
               SELECT s.seq, s.data->>'title' AS title,
                      (SELECT e.seq FROM events e
                       WHERE e.thread_id = $1 AND e.seq > s.seq AND e.type = 'task.ended'
                         AND e.data->>'task_id' = s.data->>'task_id' LIMIT 1) AS ended
               FROM events s
               WHERE s.thread_id = $1 AND s.type = 'task.started' AND s.data->'notify' = 'true'::jsonb)
             SELECT COALESCE(title, '') FROM tasks
             WHERE ended IS NULL AND NOT EXISTS (SELECT 1 FROM tasks WHERE ended > $2)
             ORDER BY seq LIMIT 1",
        )
        .bind(thread_id)
        .bind(newest.seq)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The main agent's last finished call in the turn that began at
    /// `after`.
    async fn last_call(&self, thread_id: Uuid, turn: Uuid, after: i64) -> StoreResult<Option<Item>> {
        let rule = format!("type = 'item.completed' AND data->'item'->>'kind' = 'tool_call' AND {MAIN}");
        Ok(self
            .newest(thread_id, &rule, Some(turn), after)
            .await?
            .and_then(|e| item(&e)))
    }

    /// A thread with no turn open: one that is started for an input, or
    /// what its last turn came to.
    async fn live_between_turns(
        &self,
        row: &ThreadRow,
        ended_after: DateTime<Utc>,
    ) -> StoreResult<Option<LiveThread>> {
        let failed = row.state() == ThreadState::Failed;
        let input = self
            .newest(
                row.id,
                "type IN ('message.user', 'trigger.received')",
                None,
                row.last_input_seq - 1,
            )
            .await?;
        if let Some(input) = input
            && !self.owed_inputs(row.id, &[input.seq]).await?.is_empty()
        {
            if !failed {
                return Ok(Some(live_thread(row, LivePhase::Starting, input.ts)));
            }
            let end = self
                .newest(
                    row.id,
                    "type = 'thread.state' AND data->>'state' = 'failed'",
                    None,
                    input.seq,
                )
                .await?
                .filter(|e| e.ts > ended_after && e.seq > row.last_read_seq);
            return Ok(end.map(|e| LiveThread {
                until: Some(e.ts),
                problem: e.data.get("detail").and_then(|d| d.as_str()).map(str::to_owned),
                ..live_thread(row, LivePhase::Ended, input.ts)
            }));
        }

        let end = self
            .newest(row.id, "type = 'turn.completed'", None, row.last_read_seq)
            .await?
            .filter(|e| e.ts > ended_after);
        let Some(ended) = end else { return Ok(None) };
        let (Some(turn), Ok(EventData::TurnCompleted(end))) = (ended.turn_id, ended.parse()) else {
            return Ok(None);
        };
        let Some(began) = self
            .newest(row.id, "type = 'turn.started'", Some(turn), 0)
            .await?
        else {
            return Ok(None);
        };
        let mut thread = live_thread(row, LivePhase::Ended, began.ts);
        thread.until = Some(ended.ts);
        thread.last = self.last_call(row.id, turn, began.seq).await?;
        if end.status == TurnStatus::Completed {
            let rule =
                format!("type = 'item.completed' AND data->'item'->>'kind' = 'agent_message' AND {MAIN}");
            let said = self.newest(row.id, &rule, Some(turn), began.seq).await?;
            thread.said = said.and_then(|e| match item(&e)?.detail {
                ItemDetail::AgentMessage(text) => Some(text.text),
                _ => None,
            });
            // One may be ready only after the turn: a video is cut first.
            let made = "type = 'artifact.created' AND data->>'kind' =";
            for (kind, slot) in [
                ("pull_request", &mut thread.pull_request),
                ("video", &mut thread.video),
            ] {
                let artifact = self
                    .newest(row.id, &format!("{made} '{kind}'"), None, began.seq)
                    .await?;
                *slot = artifact.and_then(|e| match e.parse() {
                    Ok(EventData::ArtifactCreated(a)) => Some(a.artifact_id),
                    _ => None,
                });
            }
        }
        thread.end = Some(end);
        Ok(Some(thread))
    }
}

/// Whether a thread still belongs on an activity that keeps those that
/// ended after `ended_after`.
fn is_shown(thread: &LiveThread, ended_after: DateTime<Utc>) -> bool {
    thread.phase != LivePhase::Ended || thread.until.is_some_and(|until| until > ended_after)
}

fn live_thread(row: &ThreadRow, phase: LivePhase, since: DateTime<Utc>) -> LiveThread {
    LiveThread {
        thread_id: row.id,
        title: row.title.clone(),
        phase,
        since,
        until: None,
        last: None,
        now: None,
        task: None,
        ask: None,
        end: None,
        said: None,
        problem: None,
        pull_request: None,
        video: None,
    }
}

/// The item an `item.started` or `item.completed` is about.
fn item(event: &Event) -> Option<Item> {
    match event.parse() {
        Ok(EventData::ItemStarted(e) | EventData::ItemCompleted(e)) => Some(e.item),
        _ => None,
    }
}
