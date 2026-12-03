//! Byte streams for the proxies' answers: an idle-read deadline, and the
//! metering wrapper of the model proxy.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use futures_util::stream::BoxStream;
use tokio::time::{Instant, Sleep};

use super::meter::{BodyKind, MAX_JSON_BODY, Meter};

/// Ends a stream with an error when no chunk arrives for `idle`. There is no
/// total deadline. After an error or the end it yields nothing more.
pub(crate) struct IdleTimeout {
    inner: BoxStream<'static, Result<Bytes, std::io::Error>>,
    idle: Duration,
    sleep: Pin<Box<Sleep>>,
    done: bool,
}

impl IdleTimeout {
    pub(crate) fn new<S, E>(inner: S, idle: Duration) -> Self
    where
        S: Stream<Item = Result<Bytes, E>> + Send + 'static,
        E: std::fmt::Display,
    {
        use futures_util::StreamExt as _;
        Self {
            // The upstream error is described in the log line of whoever
            // reads it; here it becomes a plain I/O error.
            inner: inner
                .map(|r| r.map_err(|e| std::io::Error::other(format!("upstream read failed: {e}"))))
                .boxed(),
            idle,
            sleep: Box::pin(tokio::time::sleep(idle)),
            done: false,
        }
    }
}

impl Stream for IdleTimeout {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                let deadline = Instant::now() + this.idle;
                this.sleep.as_mut().reset(deadline);
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                this.done = true;
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                this.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => match this.sleep.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    this.done = true;
                    Poll::Ready(Some(Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "upstream idle for too long",
                    ))))
                }
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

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
    meter: Meter,
}

impl Metered {
    pub(super) fn new(inner: IdleTimeout, meter: Meter) -> Self {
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
        let meter = std::mem::replace(&mut self.meter, Meter::done());
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(read_to_end(inner, meter));
            }
            Err(_) => drop(meter),
        }
    }
}

/// Read the rest of a JSON answer nobody waits for, for its usage only.
async fn read_to_end(mut body: IdleTimeout, mut meter: Meter) {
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
