//! Request limits, in memory (a restart forgets them), answered as 429
//! `rate_limited` with `Retry-After`:
//!
//! - [`PerMinute`]: so many requests a minute to one route per user (the
//!   live views, `install-url`).
//! - [`Buckets`] and [`limit_requests`]: the limit on the HTTP API as a
//!   whole (client-protocol.md, Request limit). A token bucket per user for
//!   requests with a valid token, and per address for the rest. The
//!   address is the peer's, or with `NANODE_TRUSTED_PROXY_HOPS` set, the
//!   one the trusted proxies put in `X-Forwarded-For` ([`client_address`]).

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use nanode_proto::ErrorCode;
use uuid::Uuid;

use crate::core::Core;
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

    /// Forget the user's requests.
    pub fn forget(&self, user: Uuid) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_user
            .remove(&user);
    }

    /// How many users are remembered, and how many requests `user` has in
    /// the window (for tests).
    #[cfg(test)]
    pub(crate) fn held(&self, user: Uuid) -> (usize, usize) {
        let requests = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            requests.by_user.len(),
            requests.by_user.get(&user).map_or(0, VecDeque::len),
        )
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

/// A bucket's tokens as of `at`.
#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn level(&self, now: Instant, rate: f64, burst: f64) -> f64 {
        (self.tokens + now.saturating_duration_since(self.at).as_secs_f64() * rate).min(burst)
    }
}

/// How long between two passes that drop full buckets.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

struct BucketMap<K> {
    buckets: HashMap<K, Bucket>,
    /// Shared by the keys that found the map at its cap.
    overflow: Option<Bucket>,
    swept: Option<Instant>,
}

/// A bucket's size: `rate` tokens a second up to `burst`, and at most
/// `cap` keys with a bucket of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    /// Tokens a second.
    pub rate: u32,
    /// The most tokens a bucket holds.
    pub burst: u32,
    /// The most keys with a bucket of their own.
    pub cap: usize,
}

/// A token bucket per key: `rate` tokens a second up to `burst`, one per
/// request. A key with no bucket has a full one, so a bucket that has
/// filled up again is dropped: the map holds only keys that made a request
/// within the time a bucket takes to fill.
pub struct Buckets<K> {
    inner: Mutex<BucketMap<K>>,
}

impl<K> Default for Buckets<K> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(BucketMap {
                buckets: HashMap::new(),
                overflow: None,
                swept: None,
            }),
        }
    }
}

impl<K> std::fmt::Debug for Buckets<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buckets").finish_non_exhaustive()
    }
}

impl<K: Hash + Eq + Copy> Buckets<K> {
    /// Take a token of `key` at `now`. `Err` with how long until the next
    /// token when the bucket is empty; a refused request takes nothing.
    ///
    /// At most `cap` keys have a bucket of their own. When that many are
    /// held (after dropping the full ones), a key without a bucket shares
    /// one overflow bucket with every other such key: their requests are
    /// still limited, together, until room frees.
    pub fn admit(&self, key: K, limit: Limit, now: Instant) -> Result<(), Duration> {
        let (rate, burst) = (f64::from(limit.rate.max(1)), f64::from(limit.burst.max(1)));
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let map = &mut *guard;
        if map
            .swept
            .is_none_or(|t| now.saturating_duration_since(t) >= SWEEP_EVERY)
        {
            map.buckets.retain(|_, b| b.level(now, rate, burst) < burst);
            if map.overflow.is_some_and(|b| b.level(now, rate, burst) >= burst) {
                map.overflow = None;
            }
            map.swept = Some(now);
        }
        let slot = if map.buckets.contains_key(&key) || map.buckets.len() < limit.cap {
            map.buckets.get(&key).copied()
        } else {
            map.overflow
        };
        let level = slot.map_or(burst, |b| b.level(now, rate, burst));
        if level < 1.0 {
            return Err(Duration::from_secs_f64((1.0 - level) / rate));
        }
        let taken = Bucket {
            tokens: level - 1.0,
            at: now,
        };
        if map.buckets.contains_key(&key) || map.buckets.len() < limit.cap {
            map.buckets.insert(key, taken);
        } else {
            map.overflow = Some(taken);
        }
        Ok(())
    }

    /// Drop `key`'s bucket: it is full again.
    pub fn forget(&self, key: &K) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .buckets
            .remove(key);
    }

    /// How many buckets are held.
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .buckets
            .len()
    }

    /// Whether no bucket is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The request limit's buckets: per user, and per address for requests
/// without a valid token.
#[derive(Debug, Default)]
pub struct RequestLimits {
    /// By the user a valid token names.
    pub users: Buckets<Uuid>,
    /// By address ([`client_address`]).
    pub addresses: Buckets<IpAddr>,
}

/// A token the request limit verified, for the [`crate::api::User`]
/// extractor not to verify it again.
#[derive(Debug, Clone, Copy)]
pub struct Verified(pub crate::auth::AuthUser);

/// Routes the request limit leaves alone: the health check, GitHub's
/// webhook (it has its signature and its size cap) and the cron routes
/// (their secret). What a thread's machine calls is not behind it at all
/// (`app::build`).
fn exempt(path: &str) -> bool {
    path == "/healthz" || path == "/v1/webhooks/github" || path.starts_with("/internal/cron/")
}

/// The address a request is limited by. With `hops` 0 it is the peer's,
/// and `X-Forwarded-For` is never read. With `hops` n it is the nth address
/// from the right of `X-Forwarded-For` (each of the n trusted proxies
/// appended one; anything to the left of them came from the client), or the
/// leftmost when there are fewer than n, all of which a trusted proxy
/// wrote. A missing or unreadable header falls back to the peer.
///
/// An IPv6 address counts by its /64, which one client usually holds
/// whole; an IPv4 address written as IPv6 counts as the IPv4 address.
pub fn client_address(peer: Option<IpAddr>, headers: &HeaderMap, hops: u32) -> IpAddr {
    let peer = peer.unwrap_or(IpAddr::V6(Ipv6Addr::UNSPECIFIED));
    let forwarded = (hops > 0).then(|| forwarded_address(headers, hops)).flatten();
    bucket_of(forwarded.unwrap_or(peer))
}

fn forwarded_address(headers: &HeaderMap, hops: u32) -> Option<IpAddr> {
    let mut entries: Vec<&str> = Vec::new();
    for value in headers.get_all("x-forwarded-for") {
        let value = value.to_str().ok()?;
        entries.extend(value.split(',').map(str::trim));
    }
    let hops = usize::try_from(hops).unwrap_or(usize::MAX);
    // Fewer entries than hops: the leftmost, which a trusted proxy wrote.
    let pick = entries.len().saturating_sub(hops);
    let entry = entries.get(pick)?;
    entry
        .parse::<IpAddr>()
        .ok()
        .or_else(|| entry.parse::<SocketAddr>().ok().map(|a| a.ip()))
}

fn bucket_of(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let s = v6.segments();
                IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        },
    }
}

/// A user's bucket. Users are only those a valid token names, so their map
/// has no cap but the bucket's own drop when full.
pub fn user_limit(t: &crate::tunables::Tunables) -> Limit {
    Limit {
        rate: t.user_requests_per_sec,
        burst: t.user_request_burst,
        cap: usize::MAX,
    }
}

/// An address's bucket.
pub fn address_limit(t: &crate::tunables::Tunables) -> Limit {
    Limit {
        rate: t.address_requests_per_sec,
        burst: t.address_request_burst,
        cap: t.address_buckets_max,
    }
}

/// The request limit, in front of the client-facing routes. A request with
/// a token that verifies (a local check) counts against its user; any
/// other against its address. A refused request is answered before
/// anything else is done for it, the database included.
pub async fn limit_requests(State(core): State<Core>, mut req: Request, next: Next) -> Response {
    if exempt(req.uri().path()) {
        return next.run(req).await;
    }
    let now = Instant::now();
    let t = &core.tunables;
    let verified = match crate::auth::bearer(req.headers()) {
        Some(token) => core.verifier.verify(token).await.ok(),
        None => None,
    };
    let admitted = match verified {
        Some(user) => core.requests.users.admit(user.user_id, user_limit(t), now),
        None => {
            let peer = req
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .map(|c| c.0.ip());
            let address = client_address(peer, req.headers(), core.config.trusted_proxy_hops);
            core.requests.addresses.admit(address, address_limit(t), now)
        }
    };
    if let Err(wait) = admitted {
        return rate_limited(wait, "Too many requests; retry after the time given.");
    }
    if let Some(user) = verified {
        req.extensions_mut().insert(Verified(user));
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const L20: Limit = Limit {
        rate: 20,
        burst: 200,
        cap: usize::MAX,
    };
    const L5: Limit = Limit {
        rate: 5,
        burst: 50,
        cap: usize::MAX,
    };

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

    #[test]
    fn a_bucket_allows_its_burst_then_its_rate() {
        let buckets = Buckets::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let near = |got: Result<(), Duration>, ms: u64| match got {
            Err(wait) => wait.abs_diff(Duration::from_millis(ms)) < Duration::from_micros(100),
            Ok(()) => false,
        };
        let (a, b) = (1u8, 2u8);
        for _ in 0..200 {
            assert_eq!(buckets.admit(a, L20, at(0)), Ok(()));
        }
        // Empty: the next token comes in 1/20 s.
        assert!(near(buckets.admit(a, L20, at(0)), 50));
        assert_eq!(buckets.admit(b, L20, at(0)), Ok(()), "per key");
        assert!(near(buckets.admit(a, L20, at(25)), 25));
        assert_eq!(buckets.admit(a, L20, at(51)), Ok(()));
        // A refused request took nothing: at 51 ms 1.02 tokens were there,
        // so the next whole one comes 48 ms after 52 ms.
        assert!(near(buckets.admit(a, L20, at(52)), 48));
        assert_eq!(buckets.admit(a, L20, at(102)), Ok(()));
        // About twenty a second, held for a second of trying every 5 ms.
        let admitted = (0..200)
            .filter(|i| buckets.admit(a, L20, at(103 + i * 5)).is_ok())
            .count();
        assert!((19..=21).contains(&admitted), "{admitted} in a second");
    }

    #[test]
    fn full_buckets_are_dropped() {
        let buckets = Buckets::default();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        // A thousand keys empty their buckets.
        for key in 0..1000u32 {
            for _ in 0..50 {
                assert_eq!(buckets.admit(key, L5, at(0)), Ok(()));
            }
        }
        assert_eq!(buckets.len(), 1000);
        // Ten seconds fill a bucket of 50 at 5 a second: at 9 none is full.
        assert_eq!(buckets.admit(7, L5, at(9)), Ok(()));
        assert_eq!(buckets.len(), 1000);
        // At 10 all are full but the one used at 9, and are dropped.
        assert_eq!(buckets.admit(8, L5, at(10)), Ok(()));
        assert_eq!(
            buckets.len(),
            2,
            "only the two used within the fill time are kept"
        );
        assert_eq!(buckets.admit(9, L5, at(30)), Ok(()));
        assert_eq!(buckets.len(), 1);
    }

    #[test]
    fn past_the_cap_new_keys_share_one_bucket() {
        let buckets = Buckets::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let capped = Limit {
            rate: 5,
            burst: 50,
            cap: 3,
        };
        for key in 0..3u32 {
            assert_eq!(buckets.admit(key, capped, at(0)), Ok(()));
        }
        // Every key after the third draws from the one overflow bucket.
        for key in 3..53u32 {
            assert_eq!(buckets.admit(key, capped, at(0)), Ok(()), "{key}");
        }
        assert!(
            buckets.admit(1000, capped, at(0)).is_err(),
            "the overflow bucket is empty"
        );
        assert_eq!(buckets.len(), 3, "no bucket past the cap");
        // Keys that have their own are not held back by it.
        assert_eq!(buckets.admit(1, capped, at(0)), Ok(()));
        // Once the held buckets fill again they are dropped, and a new key
        // has a bucket of its own.
        assert_eq!(buckets.admit(2000, capped, at(20_000)), Ok(()));
        assert_eq!(buckets.len(), 1);
    }

    #[test]
    fn a_forgotten_key_starts_full() {
        let buckets = Buckets::default();
        let now = Instant::now();
        for _ in 0..50 {
            assert_eq!(buckets.admit(1u8, L5, now), Ok(()));
        }
        assert!(buckets.admit(1u8, L5, now).is_err());
        buckets.forget(&1u8);
        assert_eq!(buckets.admit(1u8, L5, now), Ok(()));
    }

    fn forwarded(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn with_no_trusted_proxy_the_header_is_never_read() {
        let peer: IpAddr = "203.0.113.9".parse().unwrap();
        let h = forwarded(&["198.51.100.1", "198.51.100.2"]);
        assert_eq!(client_address(Some(peer), &h, 0), peer);
    }

    #[test]
    fn the_nth_address_from_the_right_is_taken() {
        let peer: IpAddr = "10.0.0.1".parse().unwrap();
        let h = forwarded(&["1.1.1.1, 2.2.2.2", "3.3.3.3"]);
        assert_eq!(
            client_address(Some(peer), &h, 1),
            "3.3.3.3".parse::<IpAddr>().unwrap()
        );
        assert_eq!(
            client_address(Some(peer), &h, 2),
            "2.2.2.2".parse::<IpAddr>().unwrap()
        );
        // Fewer entries than hops: every one was written by a trusted
        // proxy; the leftmost is the client.
        assert_eq!(
            client_address(Some(peer), &h, 5),
            "1.1.1.1".parse::<IpAddr>().unwrap()
        );
        // Missing or unreadable: the peer.
        assert_eq!(client_address(Some(peer), &HeaderMap::new(), 1), peer);
        assert_eq!(client_address(Some(peer), &forwarded(&["junk"]), 1), peer);
        assert_eq!(
            client_address(Some(peer), &forwarded(&["192.0.2.7:4711"]), 1),
            "192.0.2.7".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn ipv6_counts_by_its_64_and_mapped_ipv4_as_ipv4() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:bbbb::2".parse().unwrap();
        assert_eq!(
            client_address(Some(a), &HeaderMap::new(), 0),
            client_address(Some(b), &HeaderMap::new(), 0)
        );
        let mapped: IpAddr = "::ffff:192.0.2.1".parse().unwrap();
        assert_eq!(
            client_address(Some(mapped), &HeaderMap::new(), 0),
            "192.0.2.1".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn the_exempt_routes() {
        for path in [
            "/healthz",
            "/v1/webhooks/github",
            "/internal/cron/tick",
            "/internal/cron/sweep",
        ] {
            assert!(exempt(path), "{path}");
        }
        for path in [
            "/v1/me",
            "/v1/github/callback",
            "/v1/ws",
            "/healthz/x",
            "/internal/other",
        ] {
            assert!(!exempt(path), "{path}");
        }
    }
}
