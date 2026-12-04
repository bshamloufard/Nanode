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

use super::meter::Meter;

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
pub(super) struct Metered {
    inner: IdleTimeout,
    meter: Meter,
}

impl Metered {
    pub(super) fn new(inner: IdleTimeout, meter: Meter) -> Self {
        Self { inner, meter }
    }
}

impl Stream for Metered {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                this.meter.observe(&chunk);
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(other) => {
                if let Some(Err(e)) = &other {
                    tracing::warn!(error = %e, "model answer cut short");
                }
                this.meter.finish();
                Poll::Ready(other)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}
