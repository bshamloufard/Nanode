//! The binary terminal frames of both sockets: a kind byte, what the bytes
//! belong to (big-endian), and the bytes.
//!
//! ```text
//!                client socket               daemon socket
//! byte 0         kind: 1 = input (towards the terminal), 2 = output (from it)
//! then           channel, u16                terminal number, u32
//! then           raw terminal bytes, possibly none
//! ```
//!
//! [`FrameRef`] is the codec: it borrows the bytes, so relaying a frame copies
//! them once. [`TermFrame`] and [`DaemonFrame`] own theirs.

/// A client-socket frame with borrowed bytes; `to` is the channel from
/// `term.attached`.
pub type TermFrameRef<'a> = FrameRef<'a, u16>;

/// A daemon-socket frame with borrowed bytes; `to` is the terminal number
/// from `term.open`'s result.
pub type DaemonFrameRef<'a> = FrameRef<'a, u32>;

/// A terminal frame whose bytes are borrowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRef<'a, A> {
    /// Input or output.
    pub kind: FrameKind,
    /// The channel or terminal number the bytes belong to.
    pub to: A,
    /// Raw terminal bytes; may be empty.
    pub data: &'a [u8],
}

impl<'a, A: FrameAddress> FrameRef<'a, A> {
    /// Header length: the kind byte and the address.
    pub const HEADER_LEN: usize = 1 + size_of::<A>();

    /// The frame's bytes, in a buffer of exactly their size.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::HEADER_LEN + self.data.len());
        out.push(self.kind as u8);
        self.to.write(&mut out);
        out.extend_from_slice(self.data);
        out
    }

    /// Read a frame, refusing one shorter than its header or of an unknown kind.
    pub fn decode(bytes: &'a [u8]) -> Result<Self, FrameError> {
        let too_short = FrameError::TooShort {
            len: bytes.len(),
            min: Self::HEADER_LEN,
        };
        let Some((&kind, rest)) = bytes.split_first() else {
            return Err(too_short);
        };
        let kind = FrameKind::from_byte(kind)?;
        let (to, data) = A::read(rest).ok_or(too_short)?;
        Ok(Self { kind, to, data })
    }
}

/// What a frame's bytes belong to: a `u16` channel or a `u32` terminal
/// number. Not for other types.
pub trait FrameAddress: Copy {
    /// Append the big-endian form.
    fn write(self, out: &mut Vec<u8>);
    /// Take the big-endian form off the front of `bytes`.
    fn read(bytes: &[u8]) -> Option<(Self, &[u8])>;
}

impl FrameAddress for u16 {
    fn write(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_be_bytes());
    }

    fn read(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (address, rest) = bytes.split_first_chunk()?;
        Some((Self::from_be_bytes(*address), rest))
    }
}

impl FrameAddress for u32 {
    fn write(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_be_bytes());
    }

    fn read(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (address, rest) = bytes.split_first_chunk()?;
        Some((Self::from_be_bytes(*address), rest))
    }
}

/// A frame on the client socket, owning its bytes.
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
    pub const HEADER_LEN: usize = TermFrameRef::HEADER_LEN;

    /// The frame's bytes.
    pub fn encode(&self) -> Vec<u8> {
        TermFrameRef {
            kind: self.kind,
            to: self.channel,
            data: &self.data,
        }
        .encode()
    }

    /// Read a frame, refusing one shorter than its header or of an unknown kind.
    pub fn decode(bytes: &[u8]) -> Result<Self, FrameError> {
        let frame = TermFrameRef::decode(bytes)?;
        Ok(Self {
            kind: frame.kind,
            channel: frame.to,
            data: frame.data.to_vec(),
        })
    }
}

/// A frame on the daemon socket, owning its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonFrame {
    /// Input or output.
    pub kind: FrameKind,
    /// The terminal number.
    pub number: u32,
    /// Raw bytes; may be empty.
    pub data: Vec<u8>,
}

impl DaemonFrame {
    /// Header length.
    pub const HEADER_LEN: usize = DaemonFrameRef::HEADER_LEN;

    /// The frame's bytes.
    pub fn encode(&self) -> Vec<u8> {
        DaemonFrameRef {
            kind: self.kind,
            to: self.number,
            data: &self.data,
        }
        .encode()
    }

    /// Read a frame, refusing one shorter than its header or of an unknown kind.
    pub fn decode(bytes: &[u8]) -> Result<Self, FrameError> {
        let frame = DaemonFrameRef::decode(bytes)?;
        Ok(Self {
            kind: frame.kind,
            number: frame.to,
            data: frame.data.to_vec(),
        })
    }
}

/// Byte 0 of a terminal frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    /// Terminal input: client to server, control plane to daemon.
    Input = 1,
    /// Terminal output: server to client, daemon to control plane.
    Output = 2,
}

impl FrameKind {
    /// Read the kind byte, refusing any other value.
    pub fn from_byte(byte: u8) -> Result<Self, FrameError> {
        match byte {
            1 => Ok(Self::Input),
            2 => Ok(Self::Output),
            other => Err(FrameError::UnknownKind(other)),
        }
    }
}

/// A binary frame that cannot be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// Shorter than the header.
    #[error("terminal frame of {len} bytes is shorter than its {min}-byte header")]
    TooShort {
        /// Bytes received.
        len: usize,
        /// Header length.
        min: usize,
    },
    /// A kind byte other than 1 or 2.
    #[error("unknown terminal frame kind {0}")]
    UnknownKind(u8),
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

    #[test]
    fn daemon_frame_round_trip_and_rejections() {
        let frame = DaemonFrame {
            kind: FrameKind::Input,
            number: 0x0102_0304,
            data: vec![0x1b, b'['],
        };
        let bytes = frame.encode();
        assert_eq!(bytes, [1, 1, 2, 3, 4, 0x1b, b'[']);
        assert_eq!(DaemonFrame::decode(&bytes), Ok(frame));
        assert_eq!(DaemonFrame::decode(&[2, 0, 0, 0, 7]).map(|f| f.data.len()), Ok(0));

        assert_eq!(
            DaemonFrame::decode(&[]),
            Err(FrameError::TooShort { len: 0, min: 5 })
        );
        assert_eq!(
            DaemonFrame::decode(&[2, 0, 0, 1]),
            Err(FrameError::TooShort { len: 4, min: 5 })
        );
        assert_eq!(
            DaemonFrame::decode(&[9, 0, 0, 0, 1]),
            Err(FrameError::UnknownKind(9))
        );
    }

    #[test]
    fn a_borrowed_frame_is_the_owned_one() {
        let frame = DaemonFrameRef {
            kind: FrameKind::Output,
            to: 7,
            data: b"ls",
        };
        let bytes = frame.encode();
        assert_eq!(bytes, [2, 0, 0, 0, 7, b'l', b's']);
        assert_eq!(
            bytes.capacity(),
            bytes.len(),
            "becomes shared bytes without a copy"
        );
        assert_eq!(DaemonFrameRef::decode(&bytes), Ok(frame));
        assert_eq!(&bytes[DaemonFrame::HEADER_LEN..], frame.data);
    }
}
