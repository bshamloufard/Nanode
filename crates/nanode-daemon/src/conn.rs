//! The daemon's connection to the control plane: dial, handshake, keep
//! alive, and reconnect forever (`docs/contracts/daemon-protocol.md`,
//! Connections, Tokens, Boot file, WebSocket framing, Handshake).

use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Bytes, Message};
use url::Url;
use uuid::Uuid;

use nanode_proto::daemon::{ControlToDaemon, SOCKET_PATH, StartKind, close};

use crate::core::Msg;
use crate::files;
use crate::messages::{self, Incoming};
use crate::term::{self, LinkOut, Terminals};
use crate::uplink::{self, Outgoing};

/// Timing of the connection. The contract fixes the defaults.
#[derive(Debug, Clone)]
pub struct Timing {
    /// WebSocket ping period; two unanswered pings mean a dead connection.
    pub ping: Duration,
    /// First reconnect delay.
    pub backoff_min: Duration,
    /// Largest reconnect delay.
    pub backoff_max: Duration,
    /// Deadline for the TCP, TLS and WebSocket handshakes together.
    pub connect_timeout: Duration,
    /// Deadline for `welcome` after `hello`.
    pub welcome_timeout: Duration,
    /// Deadline for one message to go into the socket. While a send waits
    /// nothing is read and no ping is counted, so a network that stalls
    /// without breaking would otherwise hold the connection, and with it
    /// the abort of a run nobody can reach, for as long as TCP retries.
    pub send_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            ping: Duration::from_secs(15),
            backoff_min: Duration::from_millis(250),
            backoff_max: Duration::from_secs(10),
            connect_timeout: Duration::from_secs(20),
            welcome_timeout: Duration::from_secs(30),
            send_timeout: Duration::from_secs(30),
        }
    }
}

/// How long what is still queued when the daemon stops may take to go out.
const LAST_WORDS_TIMEOUT: Duration = Duration::from_secs(5);

/// How the daemon ends.
#[derive(Debug, PartialEq, Eq)]
pub enum Exit {
    /// `SIGTERM` or `SIGINT`.
    Signalled,
    /// Closed with 4410.
    Gone,
}

/// Everything the connection half knows.
pub struct Daemon {
    boot_file: PathBuf,
    home: PathBuf,
    timing: Timing,
    boot_id: Uuid,
    control_url: Option<Url>,
    /// What `$NANODE_HOME/run/control_url` holds.
    saved_control_url: Option<Url>,
    boot_token: Option<String>,
    session_token: Option<String>,
    /// Whether a session-token file existed when this process started.
    had_session_file: bool,
    /// Whether this process has had a `welcome`.
    welcomed: bool,
    /// Raised when the connection is to close for good: the core has
    /// stopped, and what it had to say is queued.
    shutdown: watch::Receiver<bool>,
    /// The daemon's core, which owns everything but the socket.
    core: mpsc::UnboundedSender<Msg>,
    /// The terminals: `term.*` requests and binary frames go to
    /// them directly, and their output comes back on its own channel.
    terms: Terminals,
}

/// How one connection ended.
enum Ended {
    /// Closed by the control plane with this code (`None`: no code).
    Closed(Option<u16>),
    /// Never opened, or broke.
    Failed(String),
    /// The daemon is shutting down.
    Shutdown,
}

/// Which token opened a connection.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Credential {
    Boot,
    Session,
}

impl Daemon {
    /// Reads the boot file (deleting it) and the saved session token.
    pub async fn start(
        boot_file: PathBuf,
        home: PathBuf,
        boot_id: Uuid,
        timing: Timing,
        shutdown: watch::Receiver<bool>,
        core: mpsc::UnboundedSender<Msg>,
        terms: Terminals,
    ) -> Self {
        let boot = files::take_boot_file(&boot_file).await;
        let session_token = files::read_session_token(&home).await;
        let saved_control_url = files::read_control_url(&home).await;
        tracing::info!(%boot_id, has_boot_file = boot.is_some(), has_session_token = session_token.is_some(), has_control_url = saved_control_url.is_some(), "daemon starting");
        Self {
            boot_file,
            home,
            timing,
            boot_id,
            // A boot file's URL is the newest word on where to dial.
            control_url: boot
                .as_ref()
                .map(|b| b.control_url.clone())
                .or_else(|| saved_control_url.clone()),
            saved_control_url,
            boot_token: boot.map(|b| b.boot_token),
            had_session_file: session_token.is_some(),
            session_token,
            welcomed: false,
            shutdown,
            core,
            terms,
        }
    }

    /// Connects and reconnects until told to stop or closed with 4410.
    pub async fn run(mut self) -> Exit {
        let mut backoff = Backoff::new(self.timing.backoff_min, self.timing.backoff_max);
        loop {
            if *self.shutdown.borrow() {
                return Exit::Signalled;
            }
            if self.boot_token.is_none() && (self.session_token.is_none() || self.control_url.is_none()) {
                self.reread_boot_file().await;
            }
            let (Some(url), Some((credential, token))) = (self.control_url.clone(), self.credential()) else {
                tracing::info!("no credential or control URL yet; waiting for a boot file");
                if self.pause(backoff.next()).await {
                    return Exit::Signalled;
                }
                continue;
            };

            let start = match (self.welcomed, self.had_session_file) {
                (true, _) => StartKind::Resumed,
                (false, true) => StartKind::Restarted,
                (false, false) => StartKind::Fresh,
            };
            let ended = self.connect_once(&url, &token, start, &mut backoff).await;
            match ended {
                Ended::Shutdown => return Exit::Signalled,
                Ended::Closed(Some(close::STALE_GENERATION)) => {
                    tracing::warn!(
                        "closed with 4410: this sandbox's generation is no longer current; exiting"
                    );
                    return Exit::Gone;
                }
                Ended::Closed(Some(close::REPLACED)) => {
                    // The daemon holds one connection at a time, so a 4409
                    // always closes the one in use (never one it had already
                    // given up on): it reconnects with backoff like after
                    // any other drop. Stopping here would keep the
                    // single-instance lock with nothing left to restart it.
                    tracing::info!("closed with 4409: replaced by a newer connection; reconnecting");
                }
                Ended::Closed(Some(close::UNAUTHORIZED)) => {
                    tracing::warn!(
                        credential = credential.name(),
                        "closed with 4401: credential refused; reading the boot file again"
                    );
                    match credential {
                        Credential::Session => self.session_token = None,
                        Credential::Boot => self.boot_token = None,
                    }
                    self.reread_boot_file().await;
                }
                Ended::Closed(code) => tracing::info!(?code, "connection closed; reconnecting"),
                Ended::Failed(reason) => tracing::info!(%reason, "connection failed; reconnecting"),
            }
            if self.pause(backoff.next()).await {
                return Exit::Signalled;
            }
        }
    }

    /// The session token when there is one, else the boot token.
    fn credential(&self) -> Option<(Credential, String)> {
        self.session_token
            .clone()
            .map(|t| (Credential::Session, t))
            .or_else(|| self.boot_token.clone().map(|t| (Credential::Boot, t)))
    }

    /// Picks up a boot file if the adapter has written one. Its token takes
    /// the place of any token already held.
    async fn reread_boot_file(&mut self) {
        if let Some(boot) = files::take_boot_file(&self.boot_file).await {
            self.control_url = Some(boot.control_url);
            self.boot_token = Some(boot.boot_token);
            // A fresh boot token outranks a session token the control
            // plane may already have refused.
            self.session_token = None;
        }
    }

    /// Sleeps, or returns `true` early when shutdown is asked for.
    async fn pause(&mut self, delay: Duration) -> bool {
        tokio::select! {
            () = tokio::time::sleep(delay) => false,
            _ = self.shutdown.wait_for(|stop| *stop) => true,
        }
    }

    async fn connect_once(
        &mut self,
        url: &Url,
        token: &str,
        start: StartKind,
        backoff: &mut Backoff,
    ) -> Ended {
        let request = match ws_request(url, token) {
            Ok(request) => request,
            Err(e) => return Ended::Failed(e),
        };
        let connected = tokio::time::timeout(
            self.timing.connect_timeout,
            // Without Nagle's algorithm: it holds a delta back until the one
            // before it is acknowledged.
            tokio_tungstenite::connect_async_with_config(request, None, true),
        );
        let mut ws = tokio::select! {
            r = connected => match r {
                Ok(Ok((ws, _response))) => ws,
                Ok(Err(e)) => return Ended::Failed(format!("connecting: {e}")),
                Err(_) => return Ended::Failed("connecting: timed out".to_owned()),
            },
            _ = self.shutdown.wait_for(|stop| *stop) => return Ended::Shutdown,
        };
        tracing::info!(?start, "connected; sending hello");

        let (state_tx, state_rx) = oneshot::channel();
        if self.core.send(Msg::Hello(state_tx)).is_err() {
            return Ended::Shutdown;
        }
        // A core that is stopping does not answer.
        let state = tokio::select! {
            state = state_rx => state,
            _ = self.shutdown.wait_for(|stop| *stop) => return Ended::Shutdown,
        };
        let Ok(state) = state else {
            return Ended::Shutdown;
        };
        let hello = messages::hello(self.boot_id, start, state);
        if let Err(e) = send_json(&mut ws, &hello, self.timing.send_timeout).await {
            return Ended::Failed(format!("sending hello: {e}"));
        }

        // Until `welcome`, only a close (for example 4401) is of interest.
        let welcome_deadline = tokio::time::sleep(self.timing.welcome_timeout);
        tokio::pin!(welcome_deadline);
        let welcome = loop {
            tokio::select! {
                msg = ws.next() => match msg {
                    Some(Ok(Message::Text(text))) => match messages::read(&text) {
                        Incoming::Welcome(welcome) => break welcome,
                        Incoming::BadWelcome(e) => return Ended::Failed(format!("malformed welcome: {e}")),
                        Incoming::Message(m) => tracing::debug!(t = m.tag(), "message before welcome ignored"),
                        Incoming::Unreadable(t) => tracing::debug!(t = ?t, "unreadable message before welcome ignored"),
                    },
                    Some(Ok(Message::Close(frame))) => return Ended::Closed(frame.map(|f| u16::from(f.code))),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Ended::Failed(format!("reading: {e}")),
                    None => return Ended::Closed(None),
                },
                () = &mut welcome_deadline => return Ended::Failed("no welcome in time".to_owned()),
                _ = self.shutdown.wait_for(|stop| *stop) => {
                    close_quietly(&mut ws).await;
                    return Ended::Shutdown;
                }
            }
        };

        // The URL that answered is kept beside the session token, so a
        // restarted daemon without a boot file knows where to dial.
        if self.saved_control_url.as_ref() != Some(url) {
            if let Err(e) = files::save_control_url(&self.home, url).await {
                return Ended::Failed(format!("saving the control URL: {e}"));
            }
            self.saved_control_url = Some(url.clone());
        }
        // The new session token is saved before anything else happens, and
        // the `status` that follows confirms the save to the control plane.
        if let Err(e) = files::save_session_token(&self.home, welcome.session_token.expose()).await {
            // Without the save, the control plane must not revoke the old
            // token: drop this connection without confirming.
            return Ended::Failed(format!("saving the session token: {e}"));
        }
        self.session_token = Some(welcome.session_token.expose().to_owned());
        self.boot_token = None;
        self.welcomed = true;
        backoff.reset();
        tracing::info!(thread_id = %welcome.thread_id, "welcome; session token saved");
        // Connected: a boot file written meanwhile (as resume does) is not
        // needed, and its token must not sit on disk for its whole life.
        files::discard_boot_file(&self.boot_file).await;

        // The core sends the `status` that confirms the save, then whatever
        // it holds for the control plane.
        let (link, outgoing) = uplink::uplink();
        let connected = Msg::Connected {
            welcome,
            link,
            control_url: url.clone(),
            opened_with: token.to_owned(),
        };
        if self.core.send(connected).is_err() {
            close_quietly(&mut ws).await;
            return Ended::Shutdown;
        }
        // The terminals' attaches last as long as this connection.
        let mut terminals = self.terms.connect();
        let ended = self.serve(&mut ws, outgoing, &mut terminals).await;
        drop(terminals);
        let _ = self.core.send(Msg::Disconnected);
        ended
    }

    /// Carries messages both ways until the connection ends.
    async fn serve(&mut self, ws: &mut Ws, mut outgoing: Outgoing, terminals: &mut term::Link) -> Ended {
        let mut ping = tokio::time::interval_at(Instant::now() + self.timing.ping, self.timing.ping);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut unanswered_pings = 0u32;
        loop {
            tokio::select! {
                msg = ws.next() => match msg {
                    Some(Ok(Message::Text(text))) => match messages::read(&text) {
                        Incoming::Message(m) => match *m {
                            ControlToDaemon::Req(req) if term::handles(&req.call) => terminals.request(req),
                            m => {
                                if self.core.send(Msg::Control(Box::new(m))).is_err() {
                                    close_quietly(ws).await;
                                    return Ended::Shutdown;
                                }
                            }
                        },
                        Incoming::Welcome(_) | Incoming::BadWelcome(_) => {
                            tracing::warn!("a second welcome on one connection ignored");
                        }
                        Incoming::Unreadable(t) => tracing::debug!(t = ?t, "unreadable message ignored"),
                    },
                    Some(Ok(Message::Binary(bytes))) => terminals.input(&bytes),
                    Some(Ok(Message::Pong(_))) => unanswered_pings = 0,
                    Some(Ok(Message::Close(frame))) => return Ended::Closed(frame.map(|f| u16::from(f.code))),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Ended::Failed(format!("reading: {e}")),
                    None => return Ended::Closed(None),
                },
                out = outgoing.recv() => match out {
                    Some(out) => {
                        if let Err(e) = send_json(ws, &out, self.timing.send_timeout).await {
                            return closed_or_failed(ws, format!("sending: {e}")).await;
                        }
                    }
                    None => {
                        close_quietly(ws).await;
                        return Ended::Shutdown;
                    }
                },
                Some(out) = terminals.recv() => match out {
                    LinkOut::Text(msg) => {
                        if let Err(e) = send_json(ws, &msg, self.timing.send_timeout).await {
                            return closed_or_failed(ws, format!("sending: {e}")).await;
                        }
                    }
                    LinkOut::Frame(frame, counted) => {
                        let sent =
                            send(ws, Message::Binary(Bytes::from(frame)), self.timing.send_timeout).await;
                        terminals.sent(counted);
                        if let Err(e) = sent {
                            return closed_or_failed(ws, format!("sending a terminal frame: {e}")).await;
                        }
                    }
                },
                _ = ping.tick() => {
                    if unanswered_pings >= 2 {
                        return Ended::Failed("two pings went unanswered".to_owned());
                    }
                    unanswered_pings += 1;
                    if let Err(e) = send(ws, Message::Ping(Bytes::new()), self.timing.send_timeout).await {
                        return closed_or_failed(ws, format!("sending ping: {e}")).await;
                    }
                }
                _ = self.shutdown.wait_for(|stop| *stop) => {
                    // What the core queued (such as how its tasks ended)
                    // goes out first.
                    outgoing.close();
                    let last_words = async {
                        while let Some(out) = outgoing.recv().await {
                            send_json(ws, &out, LAST_WORDS_TIMEOUT).await?;
                        }
                        Ok::<_, String>(())
                    };
                    let _ = tokio::time::timeout(LAST_WORDS_TIMEOUT, last_words).await;
                    close_quietly(ws).await;
                    return Ended::Shutdown;
                }
            }
        }
    }
}

impl Credential {
    fn name(self) -> &'static str {
        match self {
            Credential::Boot => "boot",
            Credential::Session => "session",
        }
    }
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send_json<T: serde::Serialize>(ws: &mut Ws, message: &T, limit: Duration) -> Result<(), String> {
    let text = serde_json::to_string(message).map_err(|e| e.to_string())?;
    send(ws, Message::text(text), limit).await
}

/// Sends one message within `limit`. A message cut off by the limit may be
/// partly on the wire: the connection is of no more use.
async fn send(ws: &mut Ws, message: Message, limit: Duration) -> Result<(), String> {
    match tokio::time::timeout(limit, ws.send(message)).await {
        Ok(sent) => sent.map_err(|e| e.to_string()),
        Err(_) => Err(format!("nothing went out for {} s", limit.as_secs_f32())),
    }
}

/// A send failed: the control plane may have closed the connection with a
/// code (4410 among them) that is not read yet. A close frame already
/// received is read and wins; otherwise the send's error.
async fn closed_or_failed(ws: &mut Ws, error: String) -> Ended {
    let read_close = async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(frame))) => return Some(frame.map(|f| u16::from(f.code))),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return None,
            }
        }
    };
    match tokio::time::timeout(Duration::from_millis(500), read_close).await {
        Ok(Some(code)) => Ended::Closed(code),
        _ => Ended::Failed(error),
    }
}

/// Says goodbye, without waiting long for a control plane that is gone.
async fn close_quietly(ws: &mut Ws) {
    let frame = CloseFrame {
        code: CloseCode::Normal,
        reason: "daemon stopping".into(),
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), ws.close(Some(frame))).await;
}

/// `{control_url}/v1/daemon/ws`, with `http` turned into `ws` and `https`
/// into `wss`.
pub fn ws_url(control_url: &Url) -> Result<Url, String> {
    let mut url = control_url.clone();
    let scheme = match url.scheme() {
        "http" => "ws",
        "https" => "wss",
        other => return Err(format!("control URL scheme {other:?} is neither http nor https")),
    };
    url.set_scheme(scheme)
        .map_err(|()| "cannot change the control URL's scheme".to_owned())?;
    let path = format!("{}{SOCKET_PATH}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

/// The upgrade request, with the token as a bearer credential (never in
/// the URL).
fn ws_request(
    control_url: &Url,
    token: &str,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, String> {
    let url = ws_url(control_url)?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("building the request: {e}"))?;
    let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "the token is not a valid header value".to_owned())?;
    value.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, value);
    Ok(request)
}

/// Reconnect delays: doubling from `min` to `max`, each drawn uniformly
/// from its upper half so that many daemons do not reconnect in step.
pub struct Backoff {
    min: Duration,
    max: Duration,
    current: Duration,
}

impl Backoff {
    pub fn new(min: Duration, max: Duration) -> Self {
        Self {
            min,
            max,
            current: min,
        }
    }

    pub fn next(&mut self) -> Duration {
        let ceiling = self.current;
        self.current = (self.current * 2).min(self.max);
        let ceiling_ms = u64::try_from(ceiling.as_millis()).unwrap_or(u64::MAX).max(1);
        Duration::from_millis(rand::random_range(ceiling_ms.div_ceil(2)..=ceiling_ms))
    }

    pub fn reset(&mut self) {
        self.current = self.min;
    }
}

#[cfg(test)]
mod tests {
    use nanode_proto::daemon::DaemonToControl;

    use super::*;

    #[test]
    fn ws_url_maps_scheme_and_path() {
        let u = |s: &str| ws_url(&Url::parse(s).expect("url")).expect("ws url").to_string();
        assert_eq!(u("http://127.0.0.1:8080"), "ws://127.0.0.1:8080/v1/daemon/ws");
        assert_eq!(u("https://cp.example/"), "wss://cp.example/v1/daemon/ws");
        assert_eq!(
            u("https://cp.example/base/?x=1"),
            "wss://cp.example/base/v1/daemon/ws"
        );
        assert!(ws_url(&Url::parse("ftp://x").expect("url")).is_err());
    }

    #[test]
    fn the_token_travels_in_a_header_only() {
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let request = ws_request(&url, "nanode-dummy-t").expect("request");
        assert!(!request.uri().to_string().contains("nanode-dummy-t"));
        assert_eq!(request.headers()[AUTHORIZATION], "Bearer nanode-dummy-t");
    }

    /// A control plane whose network stalls after `welcome`: it reads
    /// nothing more and closes nothing.
    async fn stalled_control_plane() -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("a connection");
            let mut ws = tokio_tungstenite::accept_async(stream).await.expect("handshake");
            ws.next().await.expect("hello").expect("hello");
            let welcome = serde_json::json!({
                "t": "welcome",
                "protocol": 1,
                "thread_id": Uuid::new_v4(),
                "session_token": "nanode-dummy-session",
                "proxy_token": "nanode-dummy-proxy",
                "git_token": "nanode-dummy-git",
                "acked_event_n": 0,
                "resolved_approvals": [],
                "config": {
                    "model": "nanode-test-model",
                    "models": [],
                    "limits": {},
                    "git_user": {"name": "Nanode Test", "email": "agent@nanode.test"},
                    "git_proxy_url": "http://127.0.0.1:1/",
                },
            });
            ws.send(Message::text(welcome.to_string()))
                .await
                .expect("welcome");
            std::future::pending::<()>().await;
        });
        addr
    }

    #[tokio::test]
    async fn a_connection_that_takes_nothing_more_is_given_up() {
        let addr = stalled_control_plane().await;
        let home = tempfile::tempdir().expect("tmp");
        std::fs::create_dir(home.path().join("run")).expect("run");
        let boot_file = home.path().join("boot.json");
        let boot = serde_json::json!({
            "control_url": format!("http://{addr}"),
            "boot_token": "nanode-dummy-boot",
            "thread_id": Uuid::new_v4(),
        });
        std::fs::write(&boot_file, boot.to_string()).expect("boot file");
        let terms = Terminals::new(
            crate::users::Runner::new(None),
            home.path(),
            home.path().to_path_buf(),
            std::sync::Arc::new(Vec::new),
            Duration::from_secs(1),
        );
        let (_stop, shutdown) = watch::channel(false);
        let (core, mut to_core) = mpsc::unbounded_channel();
        let daemon = Daemon::start(
            boot_file,
            home.path().to_path_buf(),
            Uuid::new_v4(),
            Timing {
                send_timeout: Duration::from_millis(500),
                ..Timing::default()
            },
            shutdown,
            core,
            terms,
        )
        .await;

        let given_up = async {
            let mut _link = None;
            while let Some(msg) = to_core.recv().await {
                match msg {
                    Msg::Hello(reply) => {
                        let _ = reply.send(hello_state());
                    }
                    Msg::Connected { link, .. } => {
                        // Far more than the sockets' buffers take.
                        for n in 0..64 {
                            let _ = link.send(large_event(n));
                        }
                        _link = Some(link);
                    }
                    Msg::Disconnected => return,
                    _ => {}
                }
            }
        };
        tokio::select! {
            exit = daemon.run() => panic!("the daemon ended: {exit:?}"),
            r = tokio::time::timeout(Duration::from_secs(20), given_up) => {
                assert!(r.is_ok(), "the send never gave up");
            }
        }
    }

    fn hello_state() -> crate::messages::HelloState {
        crate::messages::HelloState {
            harness: nanode_proto::Harness::Pi,
            harness_version: String::new(),
            last_input_seq: 0,
            next_event_n: 1,
            turn_id: None,
            open_approvals: Vec::new(),
            capabilities: Vec::new(),
        }
    }

    /// An event of about a megabyte.
    fn large_event(n: i64) -> DaemonToControl {
        DaemonToControl::Event(nanode_proto::daemon::DaemonEvent {
            n,
            turn_id: None,
            event_type: "notice".to_owned(),
            ts: chrono::Utc::now(),
            data: serde_json::json!({ "message": "x".repeat(1024 * 1024) }),
        })
    }

    #[test]
    fn backoff_doubles_to_its_ceiling_with_jitter() {
        let mut b = Backoff::new(Duration::from_millis(250), Duration::from_secs(10));
        let first = b.next();
        assert!((Duration::from_millis(125)..=Duration::from_millis(250)).contains(&first));
        for _ in 0..20 {
            let d = b.next();
            assert!(d <= Duration::from_secs(10));
        }
        let late = b.next();
        assert!(late >= Duration::from_secs(5), "{late:?}");
        b.reset();
        assert!(b.next() <= Duration::from_millis(250));
    }
}
