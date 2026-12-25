//! Where what happens to a user's threads is left for the task that tells
//! their activities.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, SubsecRound as _, Utc};
use nanode_proto::client::LiveThread;
use nanode_proto::events::Event;
use tokio::time::Instant;
use uuid::Uuid;

use super::LiveTimings;
use crate::core::Core;
use crate::push::{PushKind, kind_of};
use crate::sync::lock;

/// What the user is alerted to, once.
#[derive(Debug, Clone)]
pub(super) struct Alert {
    pub(super) thread_id: Uuid,
    pub(super) seq: i64,
    /// When it happened, as the database keeps it.
    pub(super) at: DateTime<Utc>,
    pub(super) kind: PushKind,
    /// Devices that had the thread on screen when it happened.
    pub(super) on_screen: Vec<Uuid>,
}

/// What has happened since a user's activities were last told.
#[derive(Debug, Default)]
pub(super) struct Pending {
    /// When the first of it did; `None` when nothing has.
    pub(super) since: Option<Instant>,
    /// Some of it is waited for.
    pub(super) urgent: bool,
    pub(super) alerts: Vec<Alert>,
}

/// Where a user's events are left for their [`super::Follower`].
#[derive(Debug, Default)]
pub(super) struct Inbox {
    pending: Mutex<Pending>,
    wake: tokio::sync::Notify,
}

impl Inbox {
    pub(super) fn leave(&self, urgent: bool, alerts: Vec<Alert>) {
        let mut pending = lock(&self.pending);
        pending.since.get_or_insert_with(Instant::now);
        pending.urgent |= urgent;
        pending.alerts.extend(alerts);
        drop(pending);
        self.wake.notify_one();
    }

    /// Take the alerts left for what `threads` show already: the question
    /// one waits with, or the turn's end it came to.
    pub(super) fn take_shown(&self, threads: &[LiveThread]) -> Vec<Alert> {
        let is_shown = |alert: &mut Alert| {
            threads
                .iter()
                .any(|t| t.thread_id == alert.thread_id && t.until == Some(alert.at))
        };
        lock(&self.pending).alerts.extract_if(.., is_shown).collect()
    }

    /// Wait until something is due: what was left here, no sooner after
    /// `told_at` than the timings allow, or `look_at`. `None` on shutdown.
    pub(super) async fn due(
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

/// The users with an activity, each with their [`super::Follower`]'s inbox.
#[derive(Debug, Default)]
pub(in crate::push) struct Followers(pub(super) Mutex<HashMap<Uuid, Arc<Inbox>>>);

impl Followers {
    /// Called on the commit path: leaves word and returns.
    pub(in crate::push) fn committed(&self, core: &Core, user_id: Uuid, events: &[Event]) {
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
    pub(super) fn leave_off(&self, user_id: Uuid, inbox: &Inbox) -> bool {
        let mut users = lock(&self.0);
        if lock(&inbox.pending).since.is_some() {
            return false;
        }
        users.remove(&user_id);
        true
    }
}
