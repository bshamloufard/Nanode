//! The socket every live command opens (client-protocol.md, WebSocket):
//! making it, keeping its token fresh, and what each close means for the
//! next attempt.

use std::time::Duration;

use anyhow::{Context as _, bail};
use futures_util::{SinkExt as _, StreamExt as _};
use nanode_proto::client::{Auth, ClientOp, close};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

use crate::api::Api;
use crate::session::REFRESH_MARGIN;

/// A client socket.
pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The first reconnect delay; it doubles up to [`BACKOFF_MAX`].
pub const BACKOFF_START: Duration = Duration::from_millis(500);
/// The longest reconnect delay.
pub const BACKOFF_MAX: Duration = Duration::from_secs(15);
/// With nothing at all from the server for this long (it pings every 20
/// seconds), the connection is taken as dead.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(45);
/// Connection attempts before giving up, while none has ever succeeded.
const FIRST_CONNECT_ATTEMPTS: u32 = 6;

/// The close code of a socket that just went away.
pub const LOST: u16 = 1006;

/// When to connect again, and when to give up.
#[derive(Debug)]
pub struct Reconnect {
    /// Whose connection takes this one's place on [`close::REPLACED`].
    replaced_by: &'static str,
    /// Attempts since a connection last opened.
    failures: u32,
    /// Refusals of the session (4401), one after another.
    refusals: u32,
    connected_once: bool,
}

impl Reconnect {
    /// `replaced_by` names what replaces a connection of this command.
    pub fn new(replaced_by: &'static str) -> Self {
        Self {
            replaced_by,
            failures: 0,
            refusals: 0,
            connected_once: false,
        }
    }

    /// A connection opened (`ready` came). When it is not the first, how
    /// many attempts it took.
    pub fn opened(&mut self) -> Option<u32> {
        let attempts = self.connected_once.then_some(self.failures + 1);
        self.connected_once = true;
        self.failures = 0;
        attempts
    }

    /// The connection closed with `code`, or none was made ([`LOST`]):
    /// returns when it is time to connect again, or the reason not to.
    pub async fn closed(&mut self, api: &Api, code: u16) -> anyhow::Result<()> {
        if !self.connected_once && self.failures + 1 >= FIRST_CONNECT_ATTEMPTS {
            bail!("cannot connect to the control plane (last close code {code})");
        }
        match code {
            close::REPLACED => bail!("replaced by {} (4409)", self.replaced_by),
            close::BAD_REQUEST => bail!("the control plane refused the connection request (4400)"),
            close::ACCOUNT_DELETING => {
                let _ = api.sessions().lock().await.logout().await;
                bail!(
                    "closed with 4403: the account is being deleted, or this account may not use \
                     this control plane (NANODE_ALLOWED_USERS); signed out"
                )
            }
            close::UNAUTHORIZED => {
                self.refusals += 1;
                if self.refusals > 2 {
                    bail!("the control plane keeps refusing the session (4401): run `nanode login`");
                }
                // Refresh, then reconnect at once.
                api.sessions().lock().await.refresh().await?;
                return Ok(());
            }
            close::TOO_MANY_CONNECTIONS => self.failures = self.failures.max(5),
            _ => {}
        }
        self.refusals = 0;
        let delay = backoff(self.failures);
        self.failures = self.failures.saturating_add(1);
        tracing::debug!(code, ?delay, "reconnecting");
        tokio::time::sleep(delay).await;
        Ok(())
    }
}

/// The delay before reconnect attempt `n` (from 0): exponential from
/// [`BACKOFF_START`], capped at [`BACKOFF_MAX`], then cut by a random part
/// of up to a half so clients do not reconnect in step.
pub fn backoff(n: u32) -> Duration {
    let full = BACKOFF_START
        .saturating_mul(1u32.checked_shl(n.min(16)).unwrap_or(u32::MAX))
        .min(BACKOFF_MAX);
    let jitter = (Uuid::new_v4().as_u128() % 1000) as u32;
    full.mul_f64(1.0 - f64::from(jitter) / 2000.0)
}

/// The next text frame, or the close code.
pub async fn next_text(ws: &mut Ws) -> Result<Utf8Bytes, u16> {
    loop {
        let next = tokio::time::timeout(SILENCE_LIMIT, ws.next())
            .await
            .map_err(|_| LOST)?;
        match next {
            Some(Ok(Message::Text(text))) => return Ok(text),
            Some(Ok(Message::Close(frame))) => return Err(frame.map_or(1005, |f| u16::from(f.code))),
            // Pings are answered by the socket library; binary frames carry
            // terminals, which are read where one is open.
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Err(LOST),
        }
    }
}

/// Waits for `ready`, the first message on a socket, and returns it; or the
/// close code that refuses us.
pub async fn ready(ws: &mut Ws) -> anyhow::Result<Result<Value, u16>> {
    loop {
        let text = match next_text(ws).await {
            Ok(text) => text,
            Err(code) => return Ok(Err(code)),
        };
        let Ok(first) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if first["op"] != "ready" {
            bail!("the control plane did not start with ready: {first}");
        }
        return Ok(Ok(first));
    }
}

/// The socket's URL for `device_id`, from `NANODE_URL`.
fn ws_url(base: &url::Url, device_id: Uuid) -> anyhow::Result<String> {
    let mut url = base.clone();
    let scheme = match url.scheme() {
        "https" => "wss",
        "http" => "ws",
        other => bail!("NANODE_URL has an unknown scheme {other:?}"),
    };
    url.set_scheme(scheme)
        .map_err(|()| anyhow::anyhow!("cannot make a WebSocket URL from NANODE_URL"))?;
    url.set_path("/v1/ws");
    url.set_query(Some(&format!("device_id={device_id}")));
    Ok(url.to_string())
}

/// Opens the client socket as `device_id` with the current access token.
/// `None` when the connection could not be made (the caller backs off and
/// tries again); an error only when there is no session.
pub async fn connect(api: &Api, device_id: Uuid) -> anyhow::Result<Option<Ws>> {
    let token = api.sessions().lock().await.access_token().await?;
    let mut request = ws_url(api.base(), device_id)?.into_client_request()?;
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", token.expose())
            .parse()
            .context("the access token is not a valid header")?,
    );
    match tokio_tungstenite::connect_async(request).await {
        Ok((ws, _)) => Ok(Some(ws)),
        Err(e) => {
            tracing::debug!(error = %e, "could not connect");
            Ok(None)
        }
    }
}

/// How long until the socket's token should be replaced: a minute before
/// it expires, or halfway for a short-lived one.
pub async fn refresh_delay(api: &Api) -> Duration {
    let sessions = api.sessions().lock().await;
    let left =
        Duration::from_secs(u64::try_from(sessions.current().map_or(0, |s| s.expires_in())).unwrap_or(0));
    left.saturating_sub(REFRESH_MARGIN).max(left / 2)
}

/// Refreshes the session and gives the socket the new token (`auth`).
pub async fn send_fresh_token(api: &Api, ws: &mut Ws) -> anyhow::Result<()> {
    let token = {
        let mut sessions = api.sessions().lock().await;
        sessions.refresh().await?;
        sessions.access_token().await?
    };
    send(ws, &ClientOp::Auth(Auth { token })).await;
    Ok(())
}

/// Sends one op; a failed send shows up as the socket closing on the next
/// read.
pub async fn send(ws: &mut Ws, op: &ClientOp) {
    match serde_json::to_string(op) {
        Ok(text) => {
            // A failed send shows up as the socket closing on the next read.
            let _ = ws.send(Message::text(text)).await;
        }
        Err(e) => tracing::warn!(error = %e, "could not encode an op"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_starts_at_half_a_second_and_is_capped() {
        for _ in 0..50 {
            let first = backoff(0);
            assert!(
                first >= Duration::from_millis(250) && first <= BACKOFF_START,
                "{first:?}"
            );
            let late = backoff(30);
            assert!(late >= BACKOFF_MAX / 2 && late <= BACKOFF_MAX, "{late:?}");
        }
        assert!(backoff(3) <= Duration::from_secs(4));
    }
}
