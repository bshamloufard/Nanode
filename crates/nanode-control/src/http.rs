//! What every caller of a vendor shares: the HTTP client, reading a body
//! within a limit, and giving up on one that stopped coming.

use std::time::Duration;

pub(crate) mod body;
pub(crate) mod idle;

/// How long a connection to a vendor may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How often an HTTP/2 connection with a call on it is pinged. A model may
/// think for minutes without a byte: the pings keep a NAT or load balancer
/// from dropping the connection, and find one that is gone long before
/// [`crate::model_proxy::IDLE_TIMEOUT`].
const HTTP2_PING_EVERY: Duration = Duration::from_secs(20);
/// How long a ping may go unanswered before the connection is given up.
const HTTP2_PING_TIMEOUT: Duration = Duration::from_secs(20);

/// The HTTP client the proxies and the GitHub client should be given: no
/// redirects followed, a 10-second connect deadline, no total deadline.
pub fn upstream_client() -> reqwest::Result<reqwest::Client> {
    upstream_client_builder().build()
}

/// The builder behind [`upstream_client`], for callers that add to it
/// (tests turn off the system proxy).
pub fn upstream_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .http2_keep_alive_interval(HTTP2_PING_EVERY)
        .http2_keep_alive_timeout(HTTP2_PING_TIMEOUT)
        .user_agent("nanode-control")
}
