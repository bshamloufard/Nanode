//! Push notifications (`docs/contracts/client-protocol.md`, "Push
//! notifications").
//!
//! [`crate::Core::publish`] hands every committed batch of events to the
//! [`Pusher`] in [`crate::Core`]. The pusher decides which of them deserve a
//! push, to which of the user's devices, and sends in the background.
//!
//! No device token, provider token, private key or payload is ever logged.

use std::sync::Arc;

use axum::Router;
use nanode_proto::events::Event;
use uuid::Uuid;

use crate::config::Config;
use crate::core::Core;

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

/// The pusher the settings describe: the real sender when `Config::apns` is
/// set, otherwise [`off`].
///
/// Seat (phase 4): the sender. Today this is always [`off`].
pub fn from_config(_config: &Config, _http: &reqwest::Client) -> Arc<dyn Pusher> {
    off()
}

/// The device routes (`PUT` and `DELETE /v1/devices/{device_id}`), merged
/// into the API router.
///
/// Seat (phase 4): the two routes.
pub fn routes() -> Router<Core> {
    Router::new()
}

struct Off;

impl Pusher for Off {
    fn committed(&self, _core: &Core, _user_id: Uuid, _events: &[Event]) {}
}
