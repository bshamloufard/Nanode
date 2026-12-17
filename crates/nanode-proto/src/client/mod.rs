//! The client protocol (`docs/contracts/client-protocol.md`): HTTP bodies,
//! WebSocket ops and messages, terminal frames, close codes and the push
//! payload.

mod http;
mod live;
mod ws;

pub use http::*;
pub use live::*;
pub use ws::*;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::frame::{FrameError, FrameKind};

/// WebSocket close codes of the client socket (client-protocol.md, Closing).
pub mod close {
    /// Normal.
    pub const NORMAL: u16 = 1000;
    /// Normal (going away).
    pub const GOING_AWAY: u16 = 1001;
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

/// A binary frame on the client socket: terminal bytes on a channel from
/// `term.attached`.
///
/// ```text
/// byte 0      kind: 1 = input (client to server), 2 = output (server to client)
/// bytes 1-2   channel, u16 big-endian
/// bytes 3-    raw terminal bytes
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermFrame {
    /// Input or output.
    pub kind: FrameKind,
    /// The channel.
    pub channel: u16,
    /// Raw terminal bytes; may be empty.
    pub data: Vec<u8>,
}

impl TermFrame {
    /// Header length.
    pub const HEADER_LEN: usize = 3;

    /// The frame's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::HEADER_LEN + self.data.len());
        out.push(self.kind as u8);
        out.extend_from_slice(&self.channel.to_be_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    /// Read a frame, refusing one shorter than its header or of an unknown kind.
    pub fn decode(bytes: &[u8]) -> Result<Self, FrameError> {
        let (&kind, rest) = bytes.split_first().ok_or(FrameError::TooShort {
            len: 0,
            min: Self::HEADER_LEN,
        })?;
        let kind = FrameKind::from_byte(kind)?;
        let (channel, data) = rest.split_first_chunk::<2>().ok_or(FrameError::TooShort {
            len: bytes.len(),
            min: Self::HEADER_LEN,
        })?;
        Ok(Self {
            kind,
            channel: u16::from_be_bytes(*channel),
            data: data.to_vec(),
        })
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn term_frame_round_trip() {
        let frame = TermFrame {
            kind: FrameKind::Output,
            channel: 0x0102,
            data: b"ls\r\n".to_vec(),
        };
        let bytes = frame.encode();
        assert_eq!(bytes, [2, 1, 2, b'l', b's', b'\r', b'\n']);
        assert_eq!(TermFrame::decode(&bytes), Ok(frame));

        let empty = TermFrame {
            kind: FrameKind::Input,
            channel: 1,
            data: vec![],
        };
        assert_eq!(TermFrame::decode(&empty.encode()), Ok(empty));
    }

    #[test]
    fn term_frame_rejections() {
        assert_eq!(
            TermFrame::decode(&[]),
            Err(FrameError::TooShort { len: 0, min: 3 })
        );
        assert_eq!(
            TermFrame::decode(&[1, 0]),
            Err(FrameError::TooShort { len: 2, min: 3 })
        );
        assert_eq!(TermFrame::decode(&[0, 0, 1]), Err(FrameError::UnknownKind(0)));
        assert_eq!(TermFrame::decode(&[3, 0, 1, 9]), Err(FrameError::UnknownKind(3)));
    }
}
