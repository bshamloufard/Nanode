//! What a phone's Live Activity is told (client-protocol.md, Live
//! Activities). The control plane seals a [`LiveNews`] for one device and
//! sends it through Apple, who cannot read it. It holds facts, as the event
//! log has them, and no words: the phone words them as it words the thread
//! itself.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::ApnsEnvironment;
use crate::Secret;
use crate::events::{ApprovalRequested, Item, TurnCompleted};

/// The additional data a sealed [`LiveNews`] is bound to.
pub const LIVE_NEWS_SEAL_CONTEXT: &[u8] = b"nanode/live/v1";

/// `PUT /v1/devices/{device_id}/activity`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterLiveActivity {
    /// The activity's own push token, in hex. Treated as a credential.
    pub token: Secret,
    /// The AES-256 key the device made for its news, in base64.
    pub key: Secret,
    /// The token's APNs environment.
    pub environment: ApnsEnvironment,
    /// The app's bundle id.
    pub bundle_id: String,
    /// When the device put the activity up.
    #[serde(with = "crate::time::ts")]
    pub started_at: DateTime<Utc>,
}

/// Everything the activity shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveNews {
    /// Counts this activity's updates.
    pub n: i64,
    /// When the control plane wrote this.
    #[serde(with = "crate::time::ts")]
    pub at: DateTime<Utc>,
    /// The one that needs the user first, then the running ones, then the
    /// finished ones. At most three.
    pub threads: Vec<LiveThread>,
    /// How many more there are.
    pub more: u32,
}

string_enum! {
    /// Where a thread on the activity is.
    pub enum LivePhase {
        /// Its machine is being made or woken for an input.
        Starting => "starting",
        /// A turn is open.
        Working => "working",
        /// The turn is open and waits for a background task.
        Waiting => "waiting",
        /// An approval waits for the user: `ask`.
        Asking => "asking",
        /// The turn is over: `end`, or `problem` when it never began.
        Ended => "ended",
    }
}

/// One thread on the activity. Long text in it is cut by the sender.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveThread {
    /// The thread.
    pub thread_id: Uuid,
    /// Its title.
    pub title: String,
    /// Where it is.
    pub phase: LivePhase,
    /// When the turn began, or the input came that starts it.
    #[serde(with = "crate::time::ts")]
    pub since: DateTime<Utc>,
    /// When its clock stopped: the approval was asked for, or it ended.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::time::ts_opt"
    )]
    pub until: Option<DateTime<Utc>>,
    /// The main agent's last finished call in the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Item>,
    /// What it is at now: its open item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<Item>,
    /// The title of the task a waiting turn waits for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The oldest approval that waits for the user. A detail that is not
    /// whole ends as a cut string does, or is null.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<ApprovalRequested>,
    /// How the turn ended, without its usage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<TurnCompleted>,
    /// The agent's last words in a turn that completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    /// Why the thread failed outside a turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The turn's newest pull request, an artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<Uuid>,
    /// The turn's newest video, an artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<Uuid>,
}
