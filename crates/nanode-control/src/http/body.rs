//! Reading a body without letting its sender decide how much memory it
//! takes.

use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt as _};

/// Why a body was not read whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// It is longer than the limit.
    TooLong,
    /// It ended with an error.
    BrokeOff,
}

/// The whole of `body`, when that is at most `limit` bytes.
pub(crate) async fn read_whole<E>(
    body: impl Stream<Item = Result<Bytes, E>>,
    limit: usize,
) -> Result<Bytes, Unread> {
    let mut body = std::pin::pin!(body);
    let mut read = BytesMut::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| Unread::BrokeOff)?;
        if read.len() + chunk.len() > limit {
            return Err(Unread::TooLong);
        }
        read.extend_from_slice(&chunk);
    }
    Ok(read.freeze())
}

/// The first `limit` bytes of `body`, or as many as come before it ends or
/// breaks off. They are in `read` as they come, for a caller that stops
/// waiting.
pub(crate) async fn read_start<E>(
    body: impl Stream<Item = Result<Bytes, E>>,
    limit: usize,
    read: &mut BytesMut,
) {
    let mut body = std::pin::pin!(body);
    while read.len() < limit
        && let Some(Ok(chunk)) = body.next().await
    {
        read.extend_from_slice(&chunk[..chunk.len().min(limit - read.len())]);
    }
}

/// `body` read to its end, or to `max_read` bytes, keeping only its last
/// `keep` bytes: the memory held is about `keep` and one chunk.
pub(crate) async fn read_tail<E>(
    body: impl Stream<Item = Result<Bytes, E>>,
    max_read: usize,
    keep: usize,
) -> Result<Vec<u8>, E> {
    let mut body = std::pin::pin!(body);
    let mut tail = Vec::new();
    let mut read = 0;
    while read < max_read
        && let Some(chunk) = body.next().await
    {
        let chunk = chunk?;
        let chunk = &chunk[..chunk.len().min(max_read - read)];
        read += chunk.len();
        tail.extend_from_slice(chunk);
        if tail.len() > keep {
            tail.drain(..tail.len() - keep);
        }
    }
    Ok(tail)
}
