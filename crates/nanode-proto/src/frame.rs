//! What the two binary terminal frames share: the kind byte and the errors.
//! The frames themselves are [`crate::client::TermFrame`] (16-bit channel)
//! and [`crate::daemon::DaemonFrame`] (32-bit terminal number).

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
