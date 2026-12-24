//! Reading a sandbox's state and moving it to another: one action posted,
//! its answer sorted into what the caller's loop does next, and the wait
//! between two looks, all before one deadline.

use std::time::Duration;

use reqwest::Method;
use tokio::time::Instant;

use super::DaytonaProvider;
use super::http::{self, Failure, jittered, sleep_before};
use super::wire::{WireSandbox, is_transitional};
use crate::ProviderError;

/// One step of a lifecycle loop that posted an action.
pub(super) enum Posted {
    /// Daytona accepted it; this is the sandbox it answered with.
    Accepted(Box<WireSandbox>),
    /// Try again after a wait (409, rate limit, 5xx, timeout), with
    /// Daytona's hint.
    Wait(Option<Duration>),
    /// 400, and the state has moved since: read it again.
    Reread,
    /// 400 (not a quota), with Daytona's message: the state moved under
    /// us, or Daytona will not do it. Only `sort_posted` answers this;
    /// `post_action` turns it into `Reread` or `Fatal`.
    Refused(String),
}

/// The first wait of a loop that looks at a sandbox until its state is the
/// wanted one.
const FIRST_LOOK: Duration = Duration::from_millis(150);

/// The waits between the looks of one such loop: short at first, because a
/// person waits for a machine to wake and many do within a moment, then
/// twice as long each time up to the configured interval.
#[derive(Debug)]
pub(super) struct Pace {
    next: Duration,
    longest: Duration,
}

impl Pace {
    pub(super) fn new(longest: Duration) -> Self {
        Self {
            next: FIRST_LOOK.min(longest),
            longest,
        }
    }

    pub(super) fn step(&mut self) -> Duration {
        let wait = self.next;
        self.next = (wait * 2).min(self.longest);
        wait
    }
}

impl DaytonaProvider {
    /// The pace of a loop that starts now.
    pub(super) fn pace(&self) -> Pace {
        Pace::new(self.config.poll_interval)
    }

    /// One `GET /sandbox/{id}`.
    pub(super) async fn fetch(&self, id: &str, deadline: Instant) -> Result<WireSandbox, Failure> {
        let url = self.api(&["sandbox", id]).map_err(local_failure)?;
        self.http
            .send_json(self.http.request(Method::GET, url), deadline)
            .await
    }

    /// Reads the sandbox, waiting through transient failures until the
    /// deadline. `None` when it is gone (404, or `destroyed`).
    pub(super) async fn read(
        &self,
        id: &str,
        deadline: Instant,
    ) -> Result<Option<WireSandbox>, ProviderError> {
        let mut pace = self.pace();
        loop {
            match self.fetch(id, deadline).await {
                Ok(sb) if sb.state() == "destroyed" => return Ok(None),
                Ok(sb) => return Ok(Some(sb)),
                Err(f) => match f.to_error() {
                    ProviderError::NotFound => return Ok(None),
                    ProviderError::Transient { retry_after } => {
                        self.nap(&mut pace, deadline, retry_after).await?
                    }
                    other => return Err(other),
                },
            }
        }
    }

    /// The sandbox, which must be `started`: nothing here resumes one.
    pub(super) async fn running(&self, id: &str, deadline: Instant) -> Result<WireSandbox, ProviderError> {
        let sb = self.fetch(id, deadline).await.map_err(|f| f.to_error())?;
        match sb.state() {
            "started" => Ok(sb),
            "destroyed" => Err(ProviderError::NotFound),
            other => Err(ProviderError::fatal(format!(
                "sandbox is {other}, not running; this call never resumes a machine"
            ))),
        }
    }

    /// Waits the next step of `pace` (or Daytona's `Retry-After`) before the
    /// deadline, or fails `Transient` when that is not possible.
    pub(super) async fn nap(
        &self,
        pace: &mut Pace,
        deadline: Instant,
        hint: Option<Duration>,
    ) -> Result<(), ProviderError> {
        let wait = hint.unwrap_or_else(|| jittered(pace.step()));
        // `checked_add`: a hint is clamped already, but an overflowing
        // `Instant + Duration` would panic, so it is never assumed.
        let past_deadline = Instant::now().checked_add(wait).is_none_or(|t| t > deadline);
        if past_deadline && hint.is_some() {
            // Daytona asked for more time than is left: hand the hint up.
            return Err(ProviderError::Transient { retry_after: hint });
        }
        if sleep_before(deadline, wait).await {
            Ok(())
        } else {
            Err(ProviderError::Transient { retry_after: hint })
        }
    }

    /// `POST /sandbox/{id}/{action}` on a sandbox last seen in state
    /// `before`, sorted into what the loop does next.
    ///
    /// Daytona answers 400 both when the state moved under us (the action
    /// no longer applies) and when it will not do the action at all. The
    /// sandbox is read once more to tell them apart: if it is still in
    /// `before`, nothing is moving, so posting again would loop until the
    /// deadline; that is `Fatal`, with Daytona's message.
    pub(super) async fn post_action(
        &self,
        id: &str,
        action: &str,
        before: &str,
        deadline: Instant,
    ) -> Result<Posted, ProviderError> {
        let url = self.api(&["sandbox", id, action])?;
        tracing::info!(sandbox = id, action, "daytona lifecycle call");
        let posted = self.sort_posted(
            self.http
                .send_json(self.http.request(Method::POST, url), deadline)
                .await,
        )?;
        let Posted::Refused(message) = posted else {
            return Ok(posted);
        };
        match self.read(id, deadline).await? {
            Some(sb) if sb.state() == before && !is_transitional(before) => {
                tracing::warn!(
                    sandbox = id,
                    action,
                    state = before,
                    "daytona refused a lifecycle call"
                );
                Err(ProviderError::fatal(format!(
                    "Daytona refused to {action} the sandbox in state {before}: {message}"
                )))
            }
            // Moved (or gone): the loop reads it again and carries on.
            _ => Ok(Posted::Reread),
        }
    }

    pub(super) fn sort_posted(&self, result: Result<WireSandbox, Failure>) -> Result<Posted, ProviderError> {
        match result {
            Ok(sb) => Ok(Posted::Accepted(Box::new(sb))),
            Err(f) if f.code() == Some(400) && !http::is_quota_message(&f.message) => {
                Ok(Posted::Refused(f.message))
            }
            // Accepted; the state, read next, says what came of it.
            Err(f) if f.unreadable => Ok(Posted::Wait(None)),
            Err(f) => match f.to_error() {
                ProviderError::Transient { retry_after } => Ok(Posted::Wait(retry_after)),
                other => Err(other),
            },
        }
    }

    /// Polls until the sandbox is `started`, starting it once if it is
    /// found stopped or paused.
    pub(super) async fn wait_started(
        &self,
        id: &str,
        deadline: Instant,
    ) -> Result<WireSandbox, ProviderError> {
        let mut asked_start = false;
        let mut pace = self.pace();
        loop {
            let mut hint = None;
            let sb = self.read(id, deadline).await?.ok_or(ProviderError::NotFound)?;
            match sb.state() {
                "started" => return Ok(sb),
                "error" | "build_failed" => return Err(sandbox_error(&sb)),
                "destroying" => return Err(ProviderError::NotFound),
                state @ ("stopped" | "paused" | "archived") if !asked_start => {
                    match self.post_action(id, "start", state, deadline).await? {
                        Posted::Accepted(_) => asked_start = true,
                        Posted::Wait(h) => hint = h,
                        Posted::Reread | Posted::Refused(_) => {}
                    }
                }
                _ => {}
            }
            self.nap(&mut pace, deadline, hint).await?;
        }
    }

    /// `POST /sandbox/{id}/stop` until the sandbox is `stopped` (or
    /// `archived`): the provider check's stop hook, and a container's
    /// `pause`. Idempotent: a stopped sandbox is left as it is.
    pub(super) async fn stop_until_stopped(&self, id: &str, deadline: Instant) -> Result<(), ProviderError> {
        let mut pace = self.pace();
        loop {
            let mut hint = None;
            let sb = self.read(id, deadline).await?.ok_or(ProviderError::NotFound)?;
            match sb.state() {
                "stopped" | "archived" => return Ok(()),
                state @ ("started" | "paused") => {
                    match self.post_action(id, "stop", state, deadline).await? {
                        Posted::Accepted(_) | Posted::Reread | Posted::Refused(_) => {}
                        Posted::Wait(h) => hint = h,
                    }
                }
                "error" | "build_failed" => return Err(sandbox_error(&sb)),
                "destroying" => return Err(ProviderError::NotFound),
                _ => {}
            }
            self.nap(&mut pace, deadline, hint).await?;
        }
    }
}

fn local_failure(e: ProviderError) -> Failure {
    Failure::local_fatal(e.to_string())
}

pub(super) fn sandbox_error(sb: &WireSandbox) -> ProviderError {
    ProviderError::fatal(format!(
        "sandbox is in state {}: {}",
        sb.state(),
        sb.error_reason.as_deref().unwrap_or("no reason given")
    ))
}
