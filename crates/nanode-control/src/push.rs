//! Push notifications (`docs/contracts/client-protocol.md`, "Push
//! notifications").
//!
//! [`crate::Core::publish`] hands every committed batch of events to the
//! [`Pusher`] in [`crate::Core`]. The pusher decides which of them deserve a
//! push, to which of the user's devices, and sends in the background
//! ([`apns`]).
//!
//! Which events push ([`kind_of`]), read narrowly where the contract leaves
//! room:
//!
//! - `turn.completed` (`turn_done`), except a turn the user aborted: they
//!   know it ended;
//! - `approval.requested` (`needs_input`);
//! - `artifact.created` (`artifact`) of kind `video` or `pull_request` only.
//!
//! The payload holds `thread_id`, `seq` and `kind` beside `aps`, and a fixed
//! alert per kind: never a thread title, message text, file or repository
//! name.
//!
//! No device token, provider token, private key or payload is ever logged.

pub mod apns;
mod queue;

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::put;
use nanode_proto::client::RegisterDevice;
use nanode_proto::events::Event;
use uuid::Uuid;

use crate::api::{Body, User};
use crate::config::Config;
use crate::core::Core;
use crate::error::{ApiError, ApiResult};

pub use apns::{ApnsSettings, SetupError};

/// What the control plane tells the push sender.
pub trait Pusher: Send + Sync {
    /// `events` were committed for a thread of `user_id` and have been
    /// fanned out to its sockets. Called on the commit path, under the
    /// thread's lock: queue what is needed and return at once. Never wait
    /// on the network or the database here.
    fn committed(&self, core: &Core, user_id: Uuid, events: &[Event]);
}

/// A pusher that sends nothing.
pub fn off() -> Arc<dyn Pusher> {
    Arc::new(Off)
}

/// The pusher the settings describe: the APNs sender when `Config::apns` is
/// set, otherwise [`off`]. Says once which it is. Settings that do not
/// work (a key that does not parse) are an error: a service that silently
/// sent no pushes would look healthy.
///
/// `_http` is not used: APNs needs an HTTP/2-only client of its own
/// ([`apns::ApnsSender`] builds one per host).
pub fn from_config(config: &Config, _http: &reqwest::Client) -> Result<Arc<dyn Pusher>, String> {
    let Some(settings) = &config.apns else {
        tracing::info!("push notifications are off: APNS_TEAM_ID is not set");
        return Ok(off());
    };
    match apns::ApnsSender::new(ApnsSettings::from_config(settings)) {
        Ok(sender) => {
            tracing::info!(
                base_url = %settings.base_url,
                sandbox_base_url = %settings.sandbox_base_url,
                "push notifications are on"
            );
            Ok(Arc::new(sender))
        }
        Err(e) => Err(format!("the APNs settings do not work: {e}")),
    }
}

/// The device routes (`PUT` and `DELETE /v1/devices/{device_id}`), merged
/// into the API router.
pub fn routes() -> Router<Core> {
    Router::new().route("/v1/devices/{device_id}", put(put_device).delete(delete_device))
}

struct Off;

impl Pusher for Off {
    fn committed(&self, _core: &Core, _user_id: Uuid, _events: &[Event]) {}
}

/// Why a push is sent: the payload's `kind` and the `notify` flag that
/// governs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushKind {
    /// A turn ended.
    TurnDone,
    /// An approval was requested.
    NeedsInput,
    /// A video or pull request was made.
    Artifact,
}

impl PushKind {
    /// The payload's `kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TurnDone => "turn_done",
            Self::NeedsInput => "needs_input",
            Self::Artifact => "artifact",
        }
    }

    /// Whether the user's `notify` settings want it.
    pub fn wanted(self, notify: &nanode_proto::client::Notify) -> bool {
        match self {
            Self::TurnDone => notify.turn_done,
            Self::NeedsInput => notify.needs_input,
            Self::Artifact => notify.artifact,
        }
    }

    /// The alert shown. Fixed text: nothing of the thread's content.
    fn alert_body(self) -> &'static str {
        match self {
            Self::TurnDone => "A turn has ended.",
            Self::NeedsInput => "An approval is waiting for you.",
            Self::Artifact => "A new pull request or video is ready.",
        }
    }
}

/// The push an event calls for, if any (the module doc says which).
pub fn kind_of(event: &Event) -> Option<PushKind> {
    let data = &event.data;
    match event.event_type.as_str() {
        "turn.completed" => {
            let user_abort = data.get("status").and_then(|s| s.as_str()) == Some("aborted")
                && data.get("aborted_by").and_then(|s| s.as_str()) == Some("user");
            (!user_abort).then_some(PushKind::TurnDone)
        }
        "approval.requested" => Some(PushKind::NeedsInput),
        "artifact.created" => matches!(
            data.get("kind").and_then(|k| k.as_str()),
            Some("video" | "pull_request")
        )
        .then_some(PushKind::Artifact),
        _ => None,
    }
}

/// The APNs payload for a push about `seq` of `thread_id`.
pub fn payload(thread_id: Uuid, seq: i64, kind: PushKind) -> serde_json::Value {
    serde_json::json!({
        "aps": {
            "alert": { "title": "Nanode", "body": kind.alert_body() },
            "sound": "default",
            "thread-id": thread_id.to_string(),
        },
        "thread_id": thread_id.to_string(),
        "seq": seq,
        "kind": kind.as_str(),
    })
}

/// The longest device token accepted. Apple says to assume no size; tokens
/// are 32 bytes (64 hex characters) today.
const MAX_TOKEN_CHARS: usize = 512;

/// The longest bundle id accepted (Apple's limit is 155 characters).
const MAX_BUNDLE_ID_CHARS: usize = 155;

/// The most devices with a token one user may have. Each push of a user is
/// one request per device, so this bounds what one user costs the sender.
pub const MAX_DEVICES: u32 = 10;

fn device_id(raw: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(raw).map_err(|_| ApiError::invalid("device_id must be a UUID."))
}

/// `PUT /v1/devices/{device_id}`.
async fn put_device(
    State(core): State<Core>,
    User(user): User,
    Path(raw): Path<String>,
    Body(body): Body<RegisterDevice>,
) -> ApiResult<StatusCode> {
    let device = device_id(&raw)?;
    let token = body.apns_token.expose().trim();
    if token.is_empty() || token.len() > MAX_TOKEN_CHARS || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::invalid("apns_token must be the device token in hex."));
    }
    let token = token.to_ascii_lowercase();
    let environment = body.environment.as_str();
    if !body.environment.is_known() {
        return Err(ApiError::invalid("environment must be sandbox or production."));
    }
    let bundle = body.bundle_id.as_str();
    if !is_bundle_id(bundle) {
        return Err(ApiError::invalid("bundle_id is not a bundle id."));
    }
    // The topic is the operator's: a provider token is good for every app
    // of the team, so a client must not pick another one.
    if let Some(apns) = &core.config.apns
        && !apns.topics.iter().any(|t| t == bundle)
    {
        return Err(ApiError::invalid(
            "bundle_id is not an app this service sends pushes to.",
        ));
    }
    let registered = core
        .store
        .put_device(user, device, &token, environment, bundle, MAX_DEVICES)
        .await?;
    if !registered {
        return Err(ApiError::invalid(format!(
            "At most {MAX_DEVICES} devices can be registered; remove one first."
        )));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Whether `s` looks like a bundle id: letters, digits, dots and dashes,
/// at most Apple's 155 characters. Neither a path nor a header can be made
/// of one.
pub fn is_bundle_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_BUNDLE_ID_CHARS
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// `DELETE /v1/devices/{device_id}`: 204 whether or not it exists.
async fn delete_device(
    State(core): State<Core>,
    User(user): User,
    Path(raw): Path<String>,
) -> ApiResult<StatusCode> {
    let device = device_id(&raw)?;
    core.store.delete_device(user, device).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    fn event(event_type: &str, data: serde_json::Value) -> Event {
        Event {
            thread_id: Uuid::nil(),
            seq: 7,
            ts: Utc::now(),
            event_type: event_type.to_owned(),
            turn_id: None,
            data,
        }
    }

    #[test]
    fn only_the_contracts_events_push() {
        let cases = [
            (
                "turn.completed",
                json!({"status": "completed"}),
                Some(PushKind::TurnDone),
            ),
            (
                "turn.completed",
                json!({"status": "failed"}),
                Some(PushKind::TurnDone),
            ),
            (
                "turn.completed",
                json!({"status": "aborted", "aborted_by": "max_turn"}),
                Some(PushKind::TurnDone),
            ),
            (
                "turn.completed",
                json!({"status": "aborted", "aborted_by": "user"}),
                None,
            ),
            (
                "approval.requested",
                json!({"kind": "other"}),
                Some(PushKind::NeedsInput),
            ),
            (
                "artifact.created",
                json!({"kind": "pull_request"}),
                Some(PushKind::Artifact),
            ),
            (
                "artifact.created",
                json!({"kind": "video"}),
                Some(PushKind::Artifact),
            ),
            ("artifact.created", json!({"kind": "preview"}), None),
            ("artifact.created", json!({"kind": "screenshot"}), None),
            ("approval.resolved", json!({}), None),
            ("item.completed", json!({}), None),
            ("message.user", json!({"text": "hi"}), None),
        ];
        for (t, data, want) in cases {
            assert_eq!(kind_of(&event(t, data.clone())), want, "{t} {data}");
        }
    }

    #[test]
    fn the_payload_holds_only_what_the_contract_allows() {
        let thread = Uuid::new_v4();
        let p = payload(thread, 42, PushKind::NeedsInput);
        let keys: Vec<&String> = p.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 4, "{p}");
        assert_eq!(p["thread_id"], thread.to_string());
        assert_eq!(p["seq"], 42);
        assert_eq!(p["kind"], "needs_input");
        assert_eq!(p["aps"]["thread-id"], thread.to_string());
        assert!(p.to_string().len() < 4096);
    }
}
