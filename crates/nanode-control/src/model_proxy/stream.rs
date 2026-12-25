//! The answer's byte stream, metered as it passes.

use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::Stream;

use super::meter::CallMeter;
use super::usage::{BodyKind, MAX_JSON_BODY};
use crate::http::idle::IdleTimeout;

/// Passes the answer through while the meter reads a copy; writes the
/// ledger row when the answer ends, fails, or this is dropped.
///
/// Dropped before its end (the client went away), a stream is let go: the
/// connection to the provider closes, so it stops generating, and the meter
/// charges what was seen, estimated where the final usage is missing. A JSON
/// answer carries its usage only at its end, so its body is read to the end
/// in the background, within the idle deadline and [`MAX_JSON_BODY`] bytes,
/// and metered from the provider's own usage.
pub(super) struct Metered {
    /// `None` once the answer ended.
    inner: Option<IdleTimeout>,
    meter: CallMeter,
}

impl Metered {
    pub(super) fn new(inner: IdleTimeout, meter: CallMeter) -> Self {
        Self {
            inner: Some(inner),
            meter,
        }
    }
}

impl Stream for Metered {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let Some(inner) = this.inner.as_mut() else {
            return Poll::Ready(None);
        };
        match Pin::new(inner).poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                this.meter.observe(&chunk);
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(other) => {
                if let Some(Err(e)) = &other {
                    tracing::warn!(error = %e, "model answer cut short");
                }
                this.inner = None;
                this.meter.finish();
                Poll::Ready(other)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for Metered {
    fn drop(&mut self) {
        let Some(inner) = self.inner.take() else {
            return;
        };
        if self.meter.kind() != BodyKind::Json {
            // The meter's own drop writes the row; the provider's
            // connection closes with `inner`.
            return;
        }
        let meter = std::mem::replace(&mut self.meter, CallMeter::done());
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(read_to_end(inner, meter));
            }
            Err(_) => drop(meter),
        }
    }
}

/// Read the rest of a JSON answer nobody waits for, for its usage only.
async fn read_to_end(mut body: IdleTimeout, mut meter: CallMeter) {
    use futures_util::StreamExt as _;
    let mut read = 0usize;
    while let Some(chunk) = body.next().await {
        match chunk {
            Ok(chunk) => {
                read = read.saturating_add(chunk.len());
                meter.observe(&chunk);
                if read > MAX_JSON_BODY {
                    break;
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "model answer cut short while read for its usage");
                break;
            }
        }
    }
    meter.finish();
}
