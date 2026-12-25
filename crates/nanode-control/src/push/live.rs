//! Live Activities (`docs/contracts/client-protocol.md`, Live Activities;
//! decision 0036): what the phone's Lock Screen and Dynamic Island say
//! while the app is not running.
//!
//! Each user with an activity has a task of their own ([`Follower`]). An
//! event of theirs wakes it; it lets a moment pass for the others that come
//! with it, reads where all their threads are from the log, and sends each
//! activity the whole of it, if it is not what that activity says already.
//! So nothing is lost when a push is, or when the service restarts: the
//! next one says it all.
//!
//! What the user waits for (a turn's start and end, a question and its
//! answer) goes at once at priority 10. The rest, what an agent is at, goes
//! every few seconds at priority 5, which iOS does not count against the
//! app. While a turn runs, the news is sent again even when nothing changed:
//! every few seconds while the agent works, as iOS moves an activity only
//! when it is told something, else every few minutes. An activity that hears
//! nothing for longer says so.
//!
//! The news is sealed with a key that only the phone and this service hold.

mod news;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::put;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};
use futures_util::future::join_all;
use nanode_proto::Secret;
use nanode_proto::client::{LivePhase, LiveThread, RegisterLiveActivity};
use nanode_proto::events::Event;
use tokio::time::Instant;
use uuid::Uuid;

use super::apns::{Inner, Outcome, Push};
use super::queue::Job;
use super::{MAX_DEVICES, PushKind, check_app, device_id, kind_of, token_in_hex};
use crate::api::{Body, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::secrets::KEY_BYTES;
use crate::store::{LastLook, LiveActivity, StoreResult};
use crate::sync::lock;

/// When activities are told.
#[derive(Debug, Clone)]
pub struct LiveTimings {
    /// How long after an event its news goes, as events come together.
    pub settle: Duration,
    /// The least time between two updates.
    pub gap: Duration,
    /// The same before one the user waits for. A second at least: iOS
    /// orders updates by the second they were sent in.
    pub urgent_gap: Duration,
    /// How often an activity hears something while an agent works: the
    /// mark moves with each update, and never between two.
    pub beat: Duration,
    /// The same while a turn only waits, for the user or a task.
    pub heartbeat: Duration,
    /// How long a thread that ended stays on it.
    pub keep_ended: Duration,
    /// How long one that was told nothing yet is left up with nothing to
    /// show: its thread's first message may still be on its way.
    pub grace: Duration,
}

impl Default for LiveTimings {
    fn default() -> Self {
        Self {
            settle: Duration::from_millis(250),
            gap: Duration::from_secs(5),
            urgent_gap: Duration::from_secs(1),
            beat: Duration::from_secs(5),
            heartbeat: Duration::from_secs(4 * 60),
            keep_ended: Duration::from_secs(30 * 60),
            grace: Duration::from_secs(2 * 60),
        }
    }
}

impl LiveTimings {
    /// How long an activity may go without hearing where this thread is;
    /// `None` when the thread has ended.
    fn silence(&self, thread: &LiveThread) -> Option<Duration> {
        match thread.phase {
            LivePhase::Starting | LivePhase::Working => Some(self.beat),
            LivePhase::Ended => None,
            _ => Some(self.heartbeat),
        }
    }
}

/// After this long without news an activity says that it has none: two
/// heartbeats may be lost before.
const STALE_AFTER: TimeDelta = TimeDelta::minutes(10);

/// iOS ends an activity after eight hours.
const MAX_AGE: TimeDelta = TimeDelta::hours(8);

/// How long Apple keeps an update for a phone that is offline.
const STORE_FOR: Duration = Duration::from_secs(60 * 60);

/// The wait before an activity that could not be told is tried again, after
/// `failures` tries in a row: the beat, so that a passing failure is made up
/// for soon, then twice as long each time, up to the heartbeat.
fn retry_after(failures: u32, timings: &LiveTimings) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    (timings.beat * 2u32.pow(doublings)).min(timings.heartbeat)
}

/// The wait before the database is asked again.
const RETRY_DATABASE: Duration = Duration::from_secs(10);

/// The associated data of an activity's key starts with this.
const KEY_AAD: &[u8] = b"nanode/live_activities/v1\0";

// MARK: Routes

/// `PUT` and `DELETE /v1/devices/{device_id}/activity`.
pub(super) fn routes() -> Router<Core> {
    Router::new().route(
        "/v1/devices/{device_id}/activity",
        put(put_activity).delete(delete_activity),
    )
}

async fn put_activity(
    State(core): State<Core>,
    User(user): User,
    Path(raw): Path<String>,
    Body(body): Body<RegisterLiveActivity>,
) -> ApiResult<StatusCode> {
    let device_id = device_id(&raw)?;
    let token = token_in_hex(&body.token)
        .ok_or_else(|| ApiError::invalid("token must be the activity's push token in hex."))?;
    let is_key = BASE64
        .decode(body.key.expose())
        .is_ok_and(|key| key.len() == KEY_BYTES);
    if !is_key {
        return Err(ApiError::invalid("key must be 32 bytes in base64."));
    }
    if core.config.apns.is_none() {
        return Err(ApiError::invalid(
            "This service sends no pushes, so a Live Activity would never hear from it.",
        ));
    }
    check_app(&core, &body.environment, &body.bundle_id)?;
    let key = core
        .config
        .secrets_keys
        .seal_with(&key_aad(user, device_id), body.key.expose())
        .map_err(|e| {
            tracing::error!(%device_id, error = %e, "sealing a Live Activity's key failed");
            ApiError::internal()
        })?;
    let activity = LiveActivity {
        device_id,
        token,
        key,
        environment: body.environment.as_str().to_owned(),
        bundle_id: body.bundle_id,
        started_at: body.started_at.min(Utc::now()),
    };
    if !core.store.put_live_activity(user, &activity, MAX_DEVICES).await? {
        return Err(ApiError::invalid(format!(
            "At most {MAX_DEVICES} devices can show a Live Activity; remove one first."
        )));
    }
    core.push.follow(&core, user);
    Ok(StatusCode::NO_CONTENT)
}

/// 204 whether or not there is one.
async fn delete_activity(
    State(core): State<Core>,
    User(user): User,
    Path(raw): Path<String>,
) -> ApiResult<StatusCode> {
    let device = device_id(&raw)?;
    core.store.delete_live_activity(user, device, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn key_aad(user_id: Uuid, device_id: Uuid) -> Vec<u8> {
    crate::secrets::aad_for(KEY_AAD, user_id, device_id.as_bytes())
}

// MARK: What there is to tell

/// What the user is alerted to, once.
#[derive(Debug, Clone)]
struct Alert {
    thread_id: Uuid,
    seq: i64,
    /// When it happened, as the database keeps it.
    at: DateTime<Utc>,
    kind: PushKind,
    /// Devices that had the thread on screen when it happened.
    on_screen: Vec<Uuid>,
}

/// What has happened since a user's activities were last told.
#[derive(Debug, Default)]
struct Pending {
    /// When the first of it did; `None` when nothing has.
    since: Option<Instant>,
    /// Some of it is waited for.
    urgent: bool,
    alerts: Vec<Alert>,
}

/// Where a user's events are left for their [`Follower`].
#[derive(Debug, Default)]
struct Inbox {
    pending: Mutex<Pending>,
    wake: tokio::sync::Notify,
}

impl Inbox {
    fn leave(&self, urgent: bool, alerts: Vec<Alert>) {
        let mut pending = lock(&self.pending);
        pending.since.get_or_insert_with(Instant::now);
        pending.urgent |= urgent;
        pending.alerts.extend(alerts);
        drop(pending);
        self.wake.notify_one();
    }

    /// Take the alerts left for what `threads` show already: the question
    /// one waits with, or the turn's end it came to.
    fn take_shown(&self, threads: &[LiveThread]) -> Vec<Alert> {
        let is_shown = |alert: &mut Alert| {
            threads
                .iter()
                .any(|t| t.thread_id == alert.thread_id && t.until == Some(alert.at))
        };
        lock(&self.pending).alerts.extract_if(.., is_shown).collect()
    }

    /// Wait until something is due: what was left here, no sooner after
    /// `told_at` than the timings allow, or `look_at`. `None` on shutdown.
    async fn due(
        &self,
        core: &Core,
        timings: &LiveTimings,
        told_at: Option<Instant>,
        look_at: Option<Instant>,
    ) -> Option<Pending> {
        loop {
            let at = {
                let mut pending = lock(&self.pending);
                let news_at = pending.since.map(|since| {
                    let gap = if pending.urgent {
                        timings.urgent_gap
                    } else {
                        timings.gap
                    };
                    let settled = since + timings.settle;
                    told_at.map_or(settled, |told| settled.max(told + gap))
                });
                let at = [news_at, look_at].into_iter().flatten().min();
                if at.is_some_and(|at| at <= Instant::now()) {
                    return Some(std::mem::take(&mut *pending));
                }
                at
            };
            tokio::select! {
                biased;
                () = core.shutdown.cancelled() => return None,
                () = self.wake.notified() => {}
                () = tokio::time::sleep_until(at.unwrap_or_else(Instant::now)), if at.is_some() => {}
            }
        }
    }
}

/// The users with an activity, each with their [`Follower`]'s inbox.
#[derive(Debug, Default)]
pub(super) struct Followers(Mutex<HashMap<Uuid, Arc<Inbox>>>);

impl Followers {
    /// Called on the commit path: leaves word and returns.
    pub(super) fn committed(&self, core: &Core, user_id: Uuid, events: &[Event]) {
        let Some(inbox) = lock(&self.0).get(&user_id).cloned() else {
            return;
        };
        let urgent = events.iter().any(|e| {
            matches!(
                e.event_type.as_str(),
                "turn.started" | "turn.completed" | "approval.requested" | "approval.resolved"
            )
        });
        let alerts = events
            .iter()
            .filter_map(|e| Some((e, kind_of(e).filter(|k| k.is_on_activity())?)))
            .map(|(e, kind)| Alert {
                thread_id: e.thread_id,
                seq: e.seq,
                at: e.ts.trunc_subsecs(6),
                kind,
                on_screen: core.hub.devices_on_screen(user_id, e.thread_id),
            })
            .collect();
        inbox.leave(urgent, alerts);
    }

    /// Take `user_id` off, unless something was left for them meanwhile.
    fn leave_off(&self, user_id: Uuid, inbox: &Inbox) -> bool {
        let mut users = lock(&self.0);
        if lock(&inbox.pending).since.is_some() {
            return false;
        }
        users.remove(&user_id);
        true
    }
}

/// Follow `user_id`, whose activity is new or has a new token, and tell it
/// where things are.
pub(super) fn follow(inner: &Arc<Inner>, core: &Core, user_id: Uuid) {
    let mut users = lock(&inner.live.0);
    let inbox = users.entry(user_id).or_insert_with(|| {
        let follower = Follower {
            inner: inner.clone(),
            core: core.clone(),
            user_id,
            inbox: Arc::default(),
            told: HashMap::new(),
            untold: HashMap::new(),
            looked: LastLook::default(),
        };
        let inbox = follower.inbox.clone();
        tokio::spawn(follower.run());
        inbox
    });
    inbox.leave(true, Vec::new());
}

/// Follow everyone whose activity outlived the last run of the service.
pub(super) fn resume(inner: Arc<Inner>, core: Core) {
    tokio::spawn(async move {
        loop {
            match core.store.live_users().await {
                Ok(users) => {
                    for user_id in users {
                        follow(&inner, &core, user_id);
                    }
                    return;
                }
                Err(e) => tracing::warn!(error = %e, "Live Activities unreadable; trying again"),
            }
            tokio::select! {
                () = core.shutdown.cancelled() => return,
                () = tokio::time::sleep(RETRY_DATABASE) => {}
            }
        }
    });
}

// MARK: Telling it

/// Keeps one user's activities up to date until they have none.
struct Follower {
    inner: Arc<Inner>,
    core: Core,
    user_id: Uuid,
    inbox: Arc<Inbox>,
    /// What each device was told last.
    told: HashMap<Uuid, Told>,
    /// The devices whose last news did not arrive.
    untold: HashMap<Uuid, Untold>,
    /// Where the threads were at the last look.
    looked: LastLook,
}

/// What came of looking whether an activity has news to hear.
enum Telling {
    /// It hears nothing: it knows, it is gone, or it is not time to try again.
    Nothing,
    Told(Told),
    Failed(Untold),
}

struct Told {
    /// Of the activity that was told.
    token: Secret,
    threads: Vec<LiveThread>,
    at: Instant,
}

/// Of an activity that APNs refused, or could not be reached for.
struct Untold {
    token: Secret,
    /// What it would have been told.
    threads: Vec<LiveThread>,
    /// Tries in a row that failed.
    failures: u32,
    at: Instant,
    retry_at: Instant,
}

/// Where the user would see that a turn began, asks something or is over.
fn phases(threads: &[LiveThread]) -> Vec<(Uuid, LivePhase)> {
    threads.iter().map(|t| (t.thread_id, t.phase.clone())).collect()
}

impl Follower {
    async fn run(mut self) {
        let mut look_at = None;
        let timings = self.inner.settings.live.clone();
        loop {
            let told = self.told.values().map(|t| t.at);
            let told_at = told.chain(self.untold.values().map(|u| u.at)).max();
            let Some(mut pending) = self.inbox.due(&self.core, &timings, told_at, look_at).await else {
                return;
            };
            // Read before the wait for the next: what comes meanwhile is
            // left in the inbox.
            look_at = match self.tell_all(&mut pending.alerts, &timings).await {
                Ok(Some(at)) => Some(at),
                Ok(None) if self.inner.live.leave_off(self.user_id, &self.inbox) => return,
                Ok(None) => None,
                Err(e) => {
                    tracing::warn!(user_id = %self.user_id, error = %e, "Live Activity not told: the database failed");
                    self.inbox.leave(pending.urgent, pending.alerts);
                    tokio::time::sleep(RETRY_DATABASE).await;
                    None
                }
            };
        }
    }

    /// Tell every activity of the user what has changed for it. Returns
    /// when to look again though nothing happens; `None` when no activity
    /// is left. What is alerted to with this news is added to `alerts`.
    async fn tell_all(
        &mut self,
        alerts: &mut Vec<Alert>,
        timings: &LiveTimings,
    ) -> StoreResult<Option<Instant>> {
        let now = Utc::now();
        let mut activities = self.core.store.live_activities(self.user_id).await?;
        for old in activities.extract_if(.., |a| now - a.started_at >= MAX_AGE) {
            self.forget(&old).await?;
        }
        let is_shown = |device: &Uuid| activities.iter().any(|a| a.device_id == *device);
        self.told.retain(|device, _| is_shown(device));
        self.untold.retain(|device, _| is_shown(device));
        if activities.is_empty() {
            return Ok(None);
        }
        let keep_ended = TimeDelta::from_std(timings.keep_ended).unwrap_or(TimeDelta::MAX);
        let threads = self
            .core
            .store
            .live_threads(self.user_id, now - keep_ended, &mut self.looked)
            .await?;
        self.catch_up(&threads, alerts).await;
        let wanted: Vec<&Alert> = if alerts.is_empty() {
            Vec::new()
        } else {
            let Some(settings) = self.core.store.settings(self.user_id).await? else {
                return Ok(None);
            };
            let notify = settings.notify();
            alerts.iter().filter(|a| a.kind.wanted(&notify)).collect()
        };

        let this = &*self;
        let tellings = join_all(activities.iter().map(|activity| async {
            let alert = wanted
                .iter()
                .filter(|a| !a.on_screen.contains(&activity.device_id))
                // Of several, the one that still waits for the user.
                .max_by_key(|a| (a.kind == PushKind::NeedsInput, a.seq));
            this.tell(activity, &threads, alert.copied(), timings).await
        }))
        .await;
        for (activity, telling) in activities.iter().zip(tellings) {
            match telling? {
                Telling::Nothing => {}
                Telling::Told(told) => {
                    self.untold.remove(&activity.device_id);
                    self.told.insert(activity.device_id, told);
                }
                Telling::Failed(untold) => {
                    self.untold.insert(activity.device_id, untold);
                }
            }
        }
        let retries: Option<Vec<Instant>> = activities
            .iter()
            .map(|a| Some(self.untold.get(&a.device_id)?.retry_at).filter(|at| *at > Instant::now()))
            .collect();
        if let Some(retry_at) = retries.and_then(|retries| retries.into_iter().min()) {
            // Nobody hears anything before the next try.
            return Ok(Some(retry_at));
        }

        let mut waits: Vec<Duration> = threads
            .iter()
            .map(|t| match (timings.silence(t), t.until) {
                (Some(silence), _) => silence,
                (None, Some(until)) => (until + keep_ended - now).to_std().unwrap_or_default(),
                (None, None) => timings.heartbeat,
            })
            .collect();
        if activities.iter().any(|a| !self.told.contains_key(&a.device_id)) {
            waits.push(timings.grace);
        }
        // The rounding of a time read from the database must not make it
        // look a moment too soon, again and again.
        let wait = waits.into_iter().min().unwrap_or(timings.heartbeat) + Duration::from_millis(50);
        Ok(Some(Instant::now() + wait))
    }

    /// Add to `alerts` what happened while `threads` were read and shows in
    /// them. Its alert goes with the first news of it: without this the
    /// activity would say it silently, and once more to alert.
    async fn catch_up(&self, threads: &[LiveThread], alerts: &mut Vec<Alert>) {
        for thread in threads.iter().filter(|t| t.until.is_some()) {
            // An event can be read a moment before the word of it is left in
            // the inbox. Both happen under the thread's lock.
            drop(self.core.thread_lock(thread.thread_id).lock_owned().await);
        }
        alerts.extend(self.inbox.take_shown(threads));
    }

    /// Tell one activity where the threads are, if that is news to it.
    async fn tell(
        &self,
        activity: &LiveActivity,
        threads: &[LiveThread],
        alert: Option<&Alert>,
        timings: &LiveTimings,
    ) -> StoreResult<Telling> {
        let now = Utc::now();
        let threads = news::arrange(threads, activity.started_at);
        let told = self.told.get(&activity.device_id);
        if threads.is_empty() {
            // The user has seen how it ended, or it is gone.
            let age = (now - activity.started_at).to_std().unwrap_or_default();
            if told.is_some() || age >= timings.grace {
                self.post(activity, 5, &news::farewell(now)).await;
                self.forget(activity).await?;
            }
            return Ok(Telling::Nothing);
        }
        let silence = threads.iter().filter_map(|t| timings.silence(t)).min();
        let runs = silence.is_some();
        let is_known = told.is_some_and(|told| {
            told.token.expose() == activity.token.expose()
                && told.threads == threads
                && silence.is_none_or(|silence| told.at.elapsed() < silence)
        });
        if is_known && alert.is_none() {
            return Ok(Telling::Nothing);
        }
        // Another token is another activity, which starts over.
        let untold = self
            .untold
            .get(&activity.device_id)
            .filter(|untold| untold.token.expose() == activity.token.expose());
        let is_backing_off = untold.is_some_and(|untold| {
            Instant::now() < untold.retry_at && phases(&untold.threads) == phases(&threads)
        });
        if is_backing_off && alert.is_none() {
            return Ok(Telling::Nothing);
        }
        // Where the user is asked, or a turn is over, they wait for it.
        let is_waited_for =
            alert.is_some() || told.is_none_or(|told| phases(&told.threads) != phases(&threads));

        let Some(n) = self.core.store.count_live_update(self.user_id, activity).await? else {
            return Ok(Telling::Nothing);
        };
        let Some(body) = self.write(activity, &threads, n, now, runs, alert) else {
            return Ok(Telling::Nothing);
        };
        let priority = if is_waited_for { 10 } else { 5 };
        let outcome = self.post(activity, priority, &body).await;
        let is_gone = matches!(outcome, Outcome::DeadToken(_));
        match outcome {
            Outcome::Delivered => {
                tracing::debug!(device_id = %activity.device_id, n, "Live Activity told");
                return Ok(Telling::Told(Told {
                    token: activity.token.clone(),
                    threads,
                    at: Instant::now(),
                }));
            }
            Outcome::DeadToken(_) => {
                tracing::info!(device_id = %activity.device_id, "the Live Activity is gone, says APNs; removed it");
                self.forget(activity).await?;
            }
            Outcome::Retry(why) => {
                tracing::warn!(%why, device_id = %activity.device_id, "Live Activity not told, after retries");
            }
            Outcome::Refused(status, reason) => {
                tracing::warn!(status, %reason, device_id = %activity.device_id, "Live Activity not told: refused");
            }
        }
        if let Some(alert) = alert {
            self.alert_the_old_way(activity.device_id, alert).await?;
        }
        if is_gone {
            return Ok(Telling::Nothing);
        }
        let failures = untold.map_or(0, |untold| untold.failures) + 1;
        let at = Instant::now();
        Ok(Telling::Failed(Untold {
            token: activity.token.clone(),
            threads,
            failures,
            at,
            retry_at: at + retry_after(failures, timings),
        }))
    }

    /// The payload, sealed; `None` (and logged) when it cannot be.
    fn write(
        &self,
        activity: &LiveActivity,
        threads: &[LiveThread],
        n: i64,
        now: DateTime<Utc>,
        runs: bool,
        alert: Option<&Alert>,
    ) -> Option<serde_json::Value> {
        let device_id = activity.device_id;
        let opened = self
            .core
            .config
            .secrets_keys
            .open_with(&key_aad(self.user_id, device_id), &activity.key);
        let key = match opened {
            Ok(key) => BASE64.decode(key.expose()).unwrap_or_default(),
            Err(e) => {
                tracing::warn!(%device_id, error = %e, "a Live Activity's key does not open");
                return None;
            }
        };
        let sealed = <[u8; KEY_BYTES]>::try_from(key.as_slice())
            .ok()
            .and_then(|key| news::seal(&key, news::write(threads, n, now).ok()?));
        let Some(sealed) = sealed else {
            tracing::error!(%device_id, "a Live Activity's news could not be sealed");
            return None;
        };
        let stale_at = runs.then(|| now + STALE_AFTER);
        Some(news::payload(&sealed, now, stale_at, alert.map(|a| a.kind)))
    }

    /// One push, tried again when that is worth it.
    async fn post(&self, activity: &LiveActivity, priority: u8, body: &serde_json::Value) -> Outcome {
        if !self.inner.settings.topics.contains(&activity.bundle_id) {
            return Outcome::Refused(0, "its bundle id is not in APNS_TOPICS".to_owned());
        }
        let topic = format!("{}.push-type.liveactivity", activity.bundle_id);
        let body = body.to_string();
        let push = Push {
            token: &activity.token,
            environment: &activity.environment,
            topic: &topic,
            push_type: "liveactivity",
            priority,
            collapse_id: None,
            store_for: STORE_FOR,
            body: &body,
        };
        let mut retries = 0;
        loop {
            match self.inner.post(&push).await {
                Outcome::Retry(_) if retries < self.inner.settings.retries => {
                    tokio::time::sleep(self.inner.backoff(retries)).await;
                    retries += 1;
                }
                outcome => return outcome,
            }
        }
    }

    async fn forget(&self, activity: &LiveActivity) -> StoreResult<()> {
        self.core
            .store
            .delete_live_activity(self.user_id, activity.device_id, Some(&activity.token))
            .await
    }

    /// The activity could not say it, so an ordinary push does.
    async fn alert_the_old_way(&self, device_id: Uuid, alert: &Alert) -> StoreResult<()> {
        let devices = self.core.store.push_devices(self.user_id).await?;
        let Some(device) = devices.into_iter().find(|d| d.device_id == device_id) else {
            return Ok(());
        };
        let job = Job {
            user_id: self.user_id,
            thread_id: alert.thread_id,
            seq: alert.seq,
            kind: alert.kind,
            skip: Vec::new(),
        };
        self.inner.send_to(&self.core, &job, device).await;
        Ok(())
    }
}
