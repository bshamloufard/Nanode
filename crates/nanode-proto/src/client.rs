//! The client protocol (`docs/contracts/client-protocol.md`): HTTP bodies,
//! WebSocket ops and messages, terminal frames, close codes and the push
//! payload.

mod http;
mod live;
mod ws;

pub use http::*;
pub use live::*;
pub use ws::*;

pub use crate::frame::{TermFrame, TermFrameRef};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// WebSocket close codes of the client socket (client-protocol.md, Closing).
pub mod close {
    /// Normal.
    pub const NORMAL: u16 = 1000;
    /// Normal (going away).
    pub const GOING_AWAY: u16 = 1001;
    /// A frame over its limit: fix the client, reconnect.
    pub const TOO_BIG: u16 = 1009;
    /// Server restarting: reconnect with backoff.
    pub const SERVER_RESTART: u16 = 1012;
    /// Missing or malformed `device_id`: fix the request.
    pub const BAD_REQUEST: u16 = 4400;
    /// Token missing, invalid or expired: refresh, then reconnect.
    pub const UNAUTHORIZED: u16 = 4401;
    /// The account is being deleted: sign out, do not reconnect.
    pub const ACCOUNT_DELETING: u16 = 4403;
    /// The user may not use this service (not in `NANODE_ALLOWED_USERS`, or
    /// an anonymous sign-in): sign out, do not reconnect. The same code as
    /// [`ACCOUNT_DELETING`].
    pub const NOT_ALLOWED: u16 = 4403;
    /// Client too slow: reconnect and resubscribe.
    pub const TOO_SLOW: u16 = 4408;
    /// Replaced by a newer socket from the same device: do not reconnect.
    pub const REPLACED: u16 = 4409;
    /// Too many connections for this user: back off.
    pub const TOO_MANY_CONNECTIONS: u16 = 4429;
}

string_enum! {
    /// Why a push was sent.
    pub enum PushKind {
        /// A turn ended.
        TurnDone => "turn_done",
        /// An approval was requested.
        NeedsInput => "needs_input",
        /// A video or pull-request artifact was created.
        Artifact => "artifact",
    }
}

/// The Nanode fields of an APNs push (client-protocol.md, Push
/// notifications), so the app can open the thread and resume from its own
/// last `seq`. Where they sit in the APNs payload (beside `aps`) is this
/// crate's reading; the contract does not say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushPayload {
    /// The thread.
    pub thread_id: Uuid,
    /// The event the push is about.
    pub seq: i64,
    /// Why it was sent.
    pub kind: PushKind,
}
