//! The client WebSocket (client-protocol.md, WebSocket): ops the client
//! sends, messages the server sends, both tagged by `op`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::codes::ErrorCode;
use crate::common::{ApprovalDecision, DesktopInfo, MessageMode, TaskInfo, TerminalInfo};
use crate::events::{Delta, Event, OpenItem};
use crate::secret::Secret;

use super::http::Thread;

/// More missing events than this and the server sends `resync` instead of
/// replaying.
pub const MAX_REPLAY_EVENTS: i64 = 2000;
/// The most scrollback a terminal attach replays, in bytes.
pub const MAX_SCROLLBACK_BYTES: usize = 256 * 1024;
/// The most terminal bytes in one input frame; a longer one closes
/// the socket with [`close::TOO_BIG`](super::close::TOO_BIG).
pub const MAX_TERMINAL_INPUT_BYTES: usize = 64 * 1024;
/// The most terminal bytes in one output frame; a longer read arrives as
/// several frames.
pub const MAX_TERMINAL_OUTPUT_BYTES: usize = 64 * 1024;

tagged_union! {
    /// A text frame from the client to the server.
    pub enum ClientOp {
        /// Foreground or background, and the thread on screen.
        "presence" => Presence(Presence),
        /// Open a thread's stream.
        "subscribe" => Subscribe(Subscribe),
        /// Close a thread's stream.
        "unsubscribe" => Unsubscribe(ThreadRef),
        /// Send a message.
        "send" => SendMessage(SendMessage),
        /// Abort the open turn.
        "abort" => Abort(ThreadRef),
        /// Decide an approval.
        "approve" => Approve(Approve),
        /// Open or attach a terminal.
        "term.open" => TermOpen(TermOpen),
        /// Resize an attached terminal.
        "term.resize" => TermResize(TermResize),
        /// Detach from a terminal.
        "term.detach" => TermDetach(TermDetach),
        /// Replace the socket's token.
        "auth" => Auth(Auth),
        /// Ask for a `pong`.
        "ping" => Ping(Ping),
    }
}
internally_tagged!(ClientOp, "op");

tagged_union! {
    /// A text frame from the server to the client.
    pub enum ServerMsg {
        /// The first message on a socket.
        "ready" => Ready(Ready),
        /// The thread as it is when a subscription opens.
        "baseline" => Baseline(Baseline),
        /// A durable event.
        "event" => Event(EventMsg),
        /// Replay is done; the snapshot of open items.
        "caught_up" => CaughtUp(CaughtUp),
        /// Too many events missed; page through the API.
        "resync" => Resync(Resync),
        /// Streamed text.
        "delta" => Delta(Delta),
        /// A thread changed, or is gone.
        "thread.patch" => ThreadPatch(ThreadPatch),
        /// A `send` was stored.
        "ack" => Ack(Ack),
        /// An `auth` was accepted.
        "auth.ok" => AuthOk(AuthOk),
        /// A `term.open` attached.
        "term.attached" => TermAttached(TermAttached),
        /// A terminal channel closed.
        "term.closed" => TermClosed(TermClosed),
        /// An op failed.
        "error" => Error(ErrorMsg),
        /// The answer to `ping`.
        "pong" => Pong(Ping),
    }
}
internally_tagged!(ServerMsg, "op");

string_enum! {
    /// Whether the app is on screen.
    pub enum PresenceState {
        /// On screen.
        Foreground => "foreground",
        /// Not on screen. A socket is `background` until its first `presence`.
        Background => "background",
    }
}

/// `presence`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    /// Foreground or background.
    pub state: PresenceState,
    /// The thread on screen, when `foreground`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<Uuid>,
}

/// `subscribe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscribe {
    /// The thread.
    pub thread_id: Uuid,
    /// The last `seq` the client applied; absent to start from the latest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<i64>,
}

/// An op that names only a thread: `unsubscribe`, `abort`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRef {
    /// The thread.
    pub thread_id: Uuid,
}

/// `send`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessage {
    /// The thread.
    pub thread_id: Uuid,
    /// The sender's idempotency key.
    pub client_msg_id: String,
    /// The message.
    pub text: String,
    /// Default `queue`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<MessageMode>,
}

/// `approve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approve {
    /// The thread.
    pub thread_id: Uuid,
    /// The approval.
    pub approval_id: Uuid,
    /// `approved` or `denied`.
    pub decision: ApprovalDecision,
}

/// `term.open`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermOpen {
    /// The thread.
    pub thread_id: Uuid,
    /// Attach to this terminal (`agent` for the agent's); absent to create a
    /// new user terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
    /// Echoed in `term.attached` or `error`.
    pub req_id: String,
    /// Leave a sleeping thread asleep: refused with `thread_not_active`
    /// unless it is active or already waking. Absent: it wakes the thread.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_wake: bool,
}

/// `term.resize`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermResize {
    /// The channel from `term.attached`.
    pub channel: u16,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

/// `term.detach`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermDetach {
    /// The channel from `term.attached`.
    pub channel: u16,
}

/// `auth`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Auth {
    /// A fresh Supabase access token for the same user.
    pub token: Secret,
}

/// `ping` and `pong`. `t` is echoed exactly; the contract does not give its
/// type, so any JSON value is kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ping {
    /// Echoed in `pong`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<Value>,
}

/// `ready`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    /// The protocol version the server speaks: 1.
    pub protocol: u32,
    /// The signed-in user.
    pub user_id: Uuid,
    /// The device named in the upgrade.
    pub device_id: Uuid,
    /// The server's clock.
    #[serde(with = "crate::time::ts")]
    pub server_time: DateTime<Utc>,
}

/// `baseline`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    /// The thread.
    pub thread_id: Uuid,
    /// As it is now.
    pub thread: Thread,
}

/// `event`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventMsg {
    /// The envelope from events.md.
    pub event: Event,
}

/// `event` for sending a borrowed event: writes what [`ServerMsg::Event`]
/// writes, without a copy of the event to own.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct EventMsgRef<'a> {
    op: &'static str,
    event: &'a Event,
}

impl<'a> EventMsgRef<'a> {
    /// The message for `event`.
    pub fn new(event: &'a Event) -> Self {
        Self { op: "event", event }
    }
}

/// `caught_up`: the snapshot taken at `seq`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaughtUp {
    /// The thread.
    pub thread_id: Uuid,
    /// The last event sent.
    pub seq: i64,
    /// One per started, uncompleted item, per delta kind.
    pub open_items: Vec<OpenItem>,
    /// The open terminals.
    pub terminals: Vec<TerminalInfo>,
    /// The background tasks, as the daemon last reported them. Absent reads
    /// as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskInfo>,
    /// The desktop.
    pub desktop: DesktopInfo,
}

/// `resync`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resync {
    /// The thread.
    pub thread_id: Uuid,
    /// Its newest `seq`.
    pub last_seq: i64,
}

/// `thread.patch`: the whole thread, or a deleted thread's tombstone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ThreadPatch {
    /// The whole thread; apply only if its `rev` is higher than the one held.
    Full {
        /// The thread.
        thread: Box<Thread>,
    },
    /// The thread's rows are gone. Sent once.
    Deleted {
        /// The thread.
        thread_id: Uuid,
        /// Its last `rev`.
        rev: i64,
        /// Always true.
        deleted: bool,
    },
}

/// `ack`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    /// The message's key.
    pub client_msg_id: String,
    /// The thread.
    pub thread_id: Uuid,
    /// The `seq` of its `message.user` event.
    pub seq: i64,
}

/// `auth.ok`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthOk {
    /// The user.
    pub user_id: Uuid,
    /// When the new token expires.
    #[serde(with = "crate::time::ts")]
    pub expires_at: DateTime<Utc>,
}

/// `term.attached`. Sent before any output frame for its channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermAttached {
    /// From `term.open`.
    pub req_id: String,
    /// The thread.
    pub thread_id: Uuid,
    /// The terminal.
    pub terminal_id: String,
    /// The channel for binary frames; never reused on a socket, from 1.
    pub channel: u16,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

/// `term.closed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermClosed {
    /// The channel.
    pub channel: u16,
    /// The terminal process's exit code, when it exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// `error`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorMsg {
    /// From client-protocol.md, Codes.
    pub code: ErrorCode,
    /// For people.
    pub message: String,
    /// The `client_msg_id`, `req_id`, `approval_id` or `thread_id` of the op
    /// it answers.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_payloads_are_not_printed() {
        let op: ClientOp =
            serde_json::from_value(json!({"op": "future.op", "token": "sk-ant-fake-in-unknown"})).unwrap();
        let msg: ServerMsg =
            serde_json::from_value(json!({"op": "future.msg", "url": "https://x.example/?sig=nanode-dummy"}))
                .unwrap();
        for printed in [format!("{op:?}"), format!("{msg:?}")] {
            assert!(printed.contains("future."), "{printed}");
            assert!(
                !printed.contains("sk-ant-fake") && !printed.contains("nanode-dummy"),
                "{printed}"
            );
        }
    }

    #[test]
    fn unknown_op_round_trips() {
        let raw = json!({"op": "typing", "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01", "on": true});
        let op: ClientOp = serde_json::from_value(raw.clone()).unwrap();
        assert!(matches!(&op, ClientOp::Unknown { tag, .. } if tag == "typing"));
        assert_eq!(serde_json::to_value(&op).unwrap(), raw);
    }

    #[test]
    fn a_borrowed_event_is_written_as_the_owned_message() {
        let event: Event = serde_json::from_value(json!({
            "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01", "seq": 7,
            "ts": "2026-12-03T01:02:03.123Z", "type": "plan.updated", "data": {"n": 1}
        }))
        .unwrap();
        let borrowed = serde_json::to_string(&EventMsgRef::new(&event)).unwrap();
        let owned = serde_json::to_string(&ServerMsg::Event(EventMsg { event })).unwrap();
        assert_eq!(borrowed, owned);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let raw = json!({"op": "ack", "client_msg_id": "m1", "seq": 4, "future": [1, 2],
                         "thread_id": "0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01"});
        let msg: ServerMsg = serde_json::from_value(raw).unwrap();
        let ServerMsg::Ack(ack) = &msg else {
            panic!("not an ack: {msg:?}")
        };
        assert_eq!(ack.seq, 4);
        assert!(serde_json::to_value(&msg).unwrap().get("future").is_none());
    }

    #[test]
    fn missing_tag_is_an_error() {
        assert!(serde_json::from_value::<ClientOp>(json!({"thread_id": "x"})).is_err());
        assert!(serde_json::from_value::<ClientOp>(json!({"op": 3})).is_err());
    }

    #[test]
    fn a_known_op_with_a_wrong_payload_is_an_error() {
        assert!(serde_json::from_value::<ClientOp>(json!({"op": "subscribe"})).is_err());
    }

    #[test]
    fn auth_token_is_redacted() {
        let op = ClientOp::Auth(Auth {
            token: Secret::new("nanode-dummy-access-token"),
        });
        let debug = format!("{op:?}");
        assert!(!debug.contains("nanode-dummy-access-token"), "{debug}");
        assert!(debug.contains("[redacted]"));
    }
}
