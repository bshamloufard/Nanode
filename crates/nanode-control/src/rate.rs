//! A per-user limit on requests a minute, in memory (a restart forgets
//! it), answered as 429 `rate_limited` with `Retry-After`. The same
//! sliding window as the live-view requests' (`desktop`).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use nanode_proto::ErrorCode;
use uuid::Uuid;

use crate::error::ApiError;

const WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Requests {
    /// Each user's requests of the last minute, oldest first; at most the
    /// per-minute limit each.
    by_user: HashMap<Uuid, VecDeque<Instant>>,
    /// When users with no request in the last minute were last forgotten.
    swept: Option<Instant>,
}

/// Each user's requests of the last minute to one route.
#[derive(Default)]
pub struct PerMinute {
    inner: Mutex<Requests>,
}

impl std::fmt::Debug for PerMinute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PerMinute").finish_non_exhaustive()
    }
}

impl PerMinute {
    /// Count a request of `user` at `now`. `Err` with how long until
    /// another is allowed when the user made `per_minute` of them in the
    /// last minute; a refused request is not counted.
    pub fn admit(&self, user: Uuid, per_minute: usize, now: Instant) -> Result<(), Duration> {
        let mut requests = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let recent = |t: &Instant| now.saturating_duration_since(*t) < WINDOW;
        // Users with no request in the last minute are forgotten, once a
        // minute: the map holds the users of the last two minutes at most.
        if requests
            .swept
            .is_none_or(|t| now.saturating_duration_since(t) >= WINDOW)
        {
            requests.by_user.retain(|_, q| q.back().is_some_and(recent));
            requests.swept = Some(now);
        }
        let list = requests.by_user.entry(user).or_default();
        while list.front().is_some_and(|t| !recent(t)) {
            list.pop_front();
        }
        if list.len() >= per_minute {
            let oldest = list.front().copied().unwrap_or(now);
            return Err(WINDOW.saturating_sub(now.saturating_duration_since(oldest)));
        }
        list.push_back(now);
        Ok(())
    }
}

/// 429 `rate_limited`, with `Retry-After` in whole seconds (at least 1).
pub fn rate_limited(wait: Duration, message: &'static str) -> Response {
    let secs = (wait.as_secs() + u64::from(wait.subsec_nanos() > 0)).max(1);
    let mut r = ApiError::new(ErrorCode::RateLimited, message).into_response();
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(secs));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_has_so_many_a_minute() {
        let limit = PerMinute::default();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        for i in 0..6 {
            assert_eq!(limit.admit(a, 6, at(i)), Ok(()));
        }
        assert_eq!(limit.admit(a, 6, at(10)), Err(Duration::from_secs(50)));
        assert_eq!(limit.admit(b, 6, at(10)), Ok(()), "per user");
        assert_eq!(limit.admit(a, 6, at(60)), Ok(()));
        // Users idle for a minute are forgotten.
        assert_eq!(limit.admit(b, 6, at(200)), Ok(()));
        assert_eq!(limit.inner.lock().unwrap().by_user.len(), 1);
    }
}
