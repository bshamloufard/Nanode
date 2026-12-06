//! The desktop endpoints (client-protocol.md, "Live view" and the desktop
//! endpoints): a live view of the thread's desktop through the sandbox
//! provider's signed URL, and who holds its keyboard and mouse.
//!
//! The control plane never carries pixels: it asks the daemon to start the
//! desktop (`desktop.start`), asks the provider to expose the desktop's web
//! port (`expose_port`), and hands the URL to the client. The URL is a
//! credential: it is never stored, put in an event or logged. The provider's
//! handles are remembered here, in memory, until the URL is revoked:
//! when the desktop stops (the daemon's status or a `desktop.state` event
//! says so) and when the thread leaves `active` ([`Core::publish`]).
//!
//! The idle clock (decision 0017, rule 4: only inputs keep a machine
//! running): a live-view or control request is a user's request, and moves
//! `last_used_at` once, as data-model.md lists for a live-view request.
//! Nothing that happens through the URL afterwards does, and neither does a
//! running desktop; a user who only watches gets the thread's idle time
//! from their last request, then the thread pauses and the URL is revoked.
//! A user who drives the desktop is using it (decision 0018, rule 4): while
//! they hold control, the client sends a keepalive about once a minute, and
//! each moves `last_used_at`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response as HttpResponse};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use nanode_proto::client::{DesktopControl, LiveView, LiveViewKind as ClientKind};
use nanode_proto::common::{ControlHolder, ThreadState};
use nanode_proto::daemon::{ControlCall, DesktopControlParams, DesktopStart, Response};
use nanode_proto::{ErrorCode, Secret};
use nanode_sandbox::{ExposedPort, LiveViewKind, ProviderError, SandboxRef};
use url::Url;
use uuid::Uuid;

use crate::api::{Body, P, User};
use crate::core::Core;
use crate::error::{ApiError, ApiResult};
use crate::ops::writable_thread;

/// Keepalives a user may send a minute, across their threads. A client
/// sends one about every minute for a desktop the user drives.
const KEEPALIVES_PER_MINUTE: usize = 6;

/// The longest a live-view URL may live (client-protocol.md: one hour).
pub const LIVE_VIEW_MAX_TTL: Duration = Duration::from_secs(60 * 60);

/// Live views one thread may have at once; a new one revokes the oldest.
pub const LIVE_VIEWS_PER_THREAD: usize = 2;

/// One exposed port, held until it is revoked or expires.
struct Held {
    generation: i64,
    sandbox: SandboxRef,
    exposed: ExposedPort,
}

/// What [`LiveViews`] guards.
#[derive(Default)]
struct Views {
    held: HashMap<Uuid, Vec<Held>>,
    /// Live-view requests in flight, by request: their thread, and whether
    /// the thread's live views were revoked since the request began.
    asking: HashMap<u64, (Uuid, bool)>,
    next_ask: u64,
}

/// The live views handed out and not yet revoked, by thread. In memory:
/// a restart forgets them, and they then end at their expiry.
///
/// A request watches its thread from before it asks for the desktop until
/// it remembers the exposed port: a revocation in between (the desktop
/// stopped, the thread left `active`) is one the request missed, and
/// [`LiveViews::remember`] refuses the port so that it is revoked too.
#[derive(Default)]
pub struct LiveViews {
    inner: Mutex<Views>,
    /// Each user's live-view requests of the last minute.
    requests: crate::rate::PerMinute,
    /// Each user's keepalives of the last minute.
    keepalives: crate::rate::PerMinute,
}

/// One live-view request watching its thread; dropping it ends the watch.
struct Watching {
    core: Core,
    id: u64,
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.core.live_views.lock().asking.remove(&self.id);
    }
}

impl LiveViews {
    fn lock(&self) -> std::sync::MutexGuard<'_, Views> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Count a live-view request of `user` at `now`. `Err` with how long
    /// until another is allowed when the user made `per_minute` of them in
    /// the last minute; a refused request is not counted.
    fn admit(&self, user: Uuid, per_minute: usize, now: Instant) -> Result<(), Duration> {
        self.requests.admit(user, per_minute, now)
    }

    /// Hold `held` for the thread, unless its live views were revoked since
    /// `watch` began: then it is handed back, to be revoked. Otherwise the
    /// views it pushes out are handed back: the thread keeps at most
    /// [`LIVE_VIEWS_PER_THREAD`], the newest.
    fn remember(&self, watch: &Watching, thread_id: Uuid, held: Held) -> Result<Vec<Held>, Box<Held>> {
        let now = Utc::now();
        let mut views = self.lock();
        if views.asking.get(&watch.id).is_none_or(|(_, revoked)| *revoked) {
            return Err(Box::new(held));
        }
        let list = views.held.entry(thread_id).or_default();
        list.retain(|h| h.exposed.expires_at > now);
        list.push(held);
        let over = list.len().saturating_sub(LIVE_VIEWS_PER_THREAD);
        Ok(list.drain(..over).collect())
    }

    /// Every live view of the thread, forgotten; requests in flight for it
    /// will not remember theirs.
    fn take(&self, thread_id: Uuid) -> Vec<Held> {
        let mut views = self.lock();
        for (thread, revoked) in views.asking.values_mut() {
            if *thread == thread_id {
                *revoked = true;
            }
        }
        views.held.remove(&thread_id).unwrap_or_default()
    }

    /// The view with `handle`, forgotten, and whether it was the thread's
    /// last.
    fn take_one(&self, thread_id: Uuid, handle: &str) -> Option<(Held, bool)> {
        let mut views = self.lock();
        let list = views.held.get_mut(&thread_id)?;
        let i = list.iter().position(|h| h.exposed.handle == handle)?;
        let held = list.swap_remove(i);
        let last = list.is_empty();
        if last {
            views.held.remove(&thread_id);
        }
        Some((held, last))
    }

    /// Whether the thread has a live view that has not expired.
    fn has_open(&self, thread_id: Uuid) -> bool {
        let now = Utc::now();
        self.lock()
            .held
            .get(&thread_id)
            .is_some_and(|list| list.iter().any(|h| h.exposed.expires_at > now))
    }

    /// How many are held for the thread (for tests).
    pub fn count(&self, thread_id: Uuid) -> usize {
        self.lock().held.get(&thread_id).map_or(0, Vec::len)
    }
}

impl Core {
    /// Watch the thread for revocations while a live view is being made.
    fn watch_live_views(&self, thread_id: Uuid) -> Watching {
        let mut views = self.live_views.lock();
        views.next_ask += 1;
        let id = views.next_ask;
        views.asking.insert(id, (thread_id, false));
        Watching {
            core: self.clone(),
            id,
        }
    }

    /// Revoke every live view of the thread, in the background.
    pub fn revoke_live_views(&self, thread_id: Uuid, why: &'static str) {
        let held = self.live_views.take(thread_id);
        if let Some(generation) = held.iter().map(|h| h.generation).max() {
            self.live_views_ended(thread_id, generation);
        }
        self.revoke_in_background(thread_id, held, why);
    }

    /// Forget and revoke one view; control goes back to the agent if it was
    /// the thread's last.
    async fn revoke_one(&self, thread_id: Uuid, handle: &str, why: &'static str) {
        if let Some((held, last)) = self.live_views.take_one(thread_id, handle) {
            if last {
                self.live_views_ended(thread_id, held.generation);
            }
            self.revoke_held(thread_id, held, why).await;
        }
    }

    /// Forget a view when it expires; control goes back to the agent if it
    /// was the thread's last. Its URL stops working on its own.
    fn forget_at_expiry(&self, thread_id: Uuid, handle: String, expires_at: DateTime<Utc>) {
        let core = self.clone();
        tokio::spawn(async move {
            let left = (expires_at - Utc::now()).to_std().unwrap_or_default();
            tokio::time::sleep(left).await;
            if let Some((held, true)) = core.live_views.take_one(thread_id, &handle) {
                core.live_views_ended(thread_id, held.generation);
            }
        });
    }

    /// The thread's last live view ended (it expired or was revoked): nobody
    /// watches the desktop, so its keyboard and mouse go back to the agent.
    /// Asked once, in the background, of the daemon connected for
    /// `generation`; with none connected nothing is owed. The daemon
    /// reports the change in `desktop.state`, and ignores the request when
    /// the agent holds control already (as after a desktop stopped).
    fn live_views_ended(&self, thread_id: Uuid, generation: i64) {
        if self
            .hub
            .daemon(thread_id)
            .is_none_or(|l| l.generation != generation)
        {
            return;
        }
        let core = self.clone();
        tokio::spawn(async move {
            let call = ControlCall::DesktopControl(DesktopControlParams {
                holder: ControlHolder::Agent,
            });
            let answer = core
                .ask_daemon(thread_id, generation, call, core.tunables.desktop_timeout)
                .await;
            match answer {
                Some(a) if a.ok => tracing::info!(%thread_id, "control handed back to the agent"),
                Some(a) => {
                    tracing::info!(%thread_id, error = ?a.error.map(|e| e.code), "the daemon refused to hand control back")
                }
                None => tracing::info!(%thread_id, "the daemon did not answer handing control back"),
            }
        });
    }

    /// Revoke `held`, in the background.
    fn revoke_in_background(&self, thread_id: Uuid, held: Vec<Held>, why: &'static str) {
        if held.is_empty() {
            return;
        }
        let core = self.clone();
        tokio::spawn(async move {
            for h in held {
                core.revoke_held(thread_id, h, why).await;
            }
        });
    }

    async fn revoke_held(&self, thread_id: Uuid, held: Held, why: &'static str) {
        if held.exposed.expires_at <= Utc::now() {
            return;
        }
        let provider = self.provider.provider.clone();
        let result = self
            .with_retries(|| {
                let (provider, sandbox, exposed) =
                    (provider.clone(), held.sandbox.clone(), held.exposed.clone());
                async move { provider.revoke_port(&sandbox, &exposed).await }
            })
            .await;
        match result {
            Ok(()) | Err(ProviderError::NotFound) => {
                tracing::info!(%thread_id, generation = held.generation, why, "live view revoked");
            }
            Err(e) => {
                tracing::warn!(%thread_id, generation = held.generation, error = %e, "revoking a live view failed; it ends at its expiry");
            }
        }
    }
}

/// The desktop routes. They wait for the daemon's `desktop.start` (up to
/// the daemon protocol's 60 seconds), so `app` mounts them outside the API's
/// shorter timeout.
pub fn routes() -> Router<Core> {
    Router::new()
        .route("/v1/threads/{id}/desktop/live-view", post(live_view))
        .route("/v1/threads/{id}/desktop/control", post(control))
        .route("/v1/threads/{id}/desktop/keepalive", post(keepalive))
}

fn not_active() -> ApiError {
    ApiError::new(ErrorCode::ThreadNotActive, "The thread is not active.")
}

fn unavailable_desktop(message: &str) -> ApiError {
    ApiError::new(ErrorCode::DesktopUnavailable, message)
}

fn no_answer() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "The thread's machine did not answer; retry later.",
    )
}

/// The daemon's refusal as the client's error: `desktop_unavailable` as
/// is, anything else as `unavailable`.
fn daemon_refused(answer: &Response) -> ApiError {
    match &answer.error {
        Some(e) if e.code == ErrorCode::DesktopUnavailable => unavailable_desktop(&e.message),
        Some(e) => {
            tracing::info!(code = %e.code, "the daemon refused a desktop request");
            no_answer()
        }
        None => no_answer(),
    }
}

/// The path the desktop's bridge serves under (`desktop.start`'s
/// `web_path`): `/`, or `/` and one random segment and `/`. It is a
/// credential, like the URL it becomes part of: never logged, and redacted
/// in `Debug`.
#[derive(Clone)]
struct WebPath(Secret);

impl std::fmt::Debug for WebPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebPath(<redacted>)")
    }
}

impl WebPath {
    /// The path a daemon answered: empty (a daemon that has none) is `/`;
    /// otherwise exactly `/`, 16 to 128 characters of `[A-Za-z0-9_-]`, `/`.
    fn parse(raw: &str) -> Option<Self> {
        if raw.is_empty() || raw == "/" {
            return Some(Self(Secret::new("/")));
        }
        let segment = raw.strip_prefix('/')?.strip_suffix('/')?;
        let ok = (16..=128).contains(&segment.len())
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        ok.then(|| Self(Secret::new(raw)))
    }

    /// The path, starting and ending with `/`.
    fn as_str(&self) -> &str {
        self.0.expose()
    }
}

/// What the client's URL is built from in `desktop.start`'s answer, read
/// into a type of its own so the path is never held in one that prints it.
#[derive(serde::Deserialize)]
struct Started {
    web_port: u16,
    #[serde(default)]
    web_path: Option<Secret>,
}

/// The URL the client opens, from the exposed port's URL and the bridge's
/// path. For a noVNC page: `{exposed}{web_path}vnc.html`, told to connect
/// at once to the bridge's `websockify` under the same path. For RFB over
/// WebSocket: `{exposed}{web_path}websockify`, over `ws` or `wss`. The
/// exposed URL's query (a provider's token) is kept.
fn client_url(kind: LiveViewKind, exposed: &Url, web_path: &WebPath) -> Option<(Url, ClientKind)> {
    let mut base = exposed.clone();
    let path = format!("{}{}", base.path().trim_end_matches('/'), web_path.as_str());
    base.set_path(&path);
    let query = base.query().map(str::to_owned);
    match kind {
        LiveViewKind::NoVncPage => {
            let mut url = base.join("vnc.html").ok()?;
            url.set_query(query.as_deref());
            let path = format!("{}websockify", base.path().trim_start_matches('/'));
            url.query_pairs_mut()
                .append_pair("autoconnect", "true")
                .append_pair("reconnect", "false")
                .append_pair("path", &path);
            Some((url, ClientKind::NovncPage))
        }
        LiveViewKind::VncWebSocket => {
            let mut url = base.join("websockify").ok()?;
            url.set_query(query.as_deref());
            let scheme = match url.scheme() {
                "https" | "wss" => "wss",
                _ => "ws",
            };
            url.set_scheme(scheme).ok()?;
            Some((url, ClientKind::VncWebsocket))
        }
    }
}

/// `POST /v1/threads/{id}/desktop/live-view`. A user may make
/// `live_view_requests_per_minute` of them a minute; more answer 429
/// `rate_limited` with `Retry-After`, as the model proxy answers its limit.
async fn live_view(State(core): State<Core>, User(user): User, P(id): P<Uuid>) -> HttpResponse {
    let per_minute = core.tunables.live_view_requests_per_minute;
    if let Err(wait) = core.live_views.admit(user, per_minute, Instant::now()) {
        return crate::rate::rate_limited(wait, "Too many live-view requests; retry after the time given.");
    }
    make_live_view(core, user, id).await.into_response()
}

/// The live view, once the request is admitted.
async fn make_live_view(core: Core, user: Uuid, id: Uuid) -> ApiResult<Json<LiveView>> {
    let thread = writable_thread(&core, user, id).await?;
    if thread.state() != ThreadState::Active {
        return Err(not_active());
    }
    let provider = core.provider.provider.clone();
    let Some(kind) = provider.capabilities().live_view_kind else {
        return Err(unavailable_desktop(
            "This sandbox provider cannot show a desktop.",
        ));
    };
    let generation = thread.generation;
    core.touch_used(user, id).await?;
    // From here on, a stop of the desktop or the thread revokes what this
    // request is about to expose.
    let watch = core.watch_live_views(id);

    let call = ControlCall::DesktopStart(DesktopStart {
        width: None,
        height: None,
    });
    let answer = core
        .ask_daemon(id, generation, call, core.tunables.desktop_timeout)
        .await
        .ok_or_else(no_answer)?;
    if !answer.ok {
        return Err(daemon_refused(&answer));
    }
    let started: Started = answer
        .result
        .clone()
        .and_then(|r| serde_json::from_value(r).ok())
        .ok_or_else(|| {
            tracing::warn!(thread_id = %id, "desktop.start answered without a web port");
            no_answer()
        })?;
    // A path that is not one segment of the safe alphabet is the daemon's
    // fault; the value is a credential and is not logged.
    let web_path = WebPath::parse(started.web_path.as_ref().map_or("", Secret::expose)).ok_or_else(|| {
        tracing::warn!(thread_id = %id, "desktop.start answered a malformed web path");
        ApiError::internal()
    })?;
    // The daemon names the port; the provider says which ports it will not
    // expose (the system's, and its own agents').
    if !provider.capabilities().may_expose(started.web_port) {
        tracing::warn!(thread_id = %id, port = started.web_port, "desktop.start answered a port the provider does not expose");
        return Err(ApiError::internal());
    }

    let row = core
        .store
        .sandbox(id, generation)
        .await?
        .filter(|r| !r.provider_ref.is_empty())
        .ok_or_else(not_active)?;
    let sandbox = SandboxRef {
        provider: row.provider.clone(),
        id: row.provider_ref.clone(),
    };
    let exposing = Exposing {
        watch,
        thread_id: id,
        generation,
        sandbox,
        kind,
        web_port: started.web_port,
        web_path,
    };
    // Exposing and remembering run in a task of their own: neither the
    // request's timeout nor a client that goes away can stop it between
    // the two, which would leave a URL the provider made and nothing here
    // to revoke it. A view nobody is left to receive is revoked at once.
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = core.clone();
    tokio::spawn(async move {
        let made = expose_and_remember(&task, exposing).await;
        if let Err(Ok((_, handle))) = tx.send(made) {
            task.revoke_one(id, &handle, "not delivered").await;
        }
    });
    let (view, _) = rx.await.map_err(|_| ApiError::internal())??;
    Ok(Json(view))
}

/// What a live view is made from once the desktop runs.
struct Exposing {
    watch: Watching,
    thread_id: Uuid,
    generation: i64,
    sandbox: SandboxRef,
    kind: LiveViewKind,
    web_port: u16,
    web_path: WebPath,
}

/// Expose the desktop's web port, remember it, and check that the thread
/// is still active on the same machine and that its desktop has not
/// stopped since it was asked for; revoke it otherwise. The view, and the
/// provider's handle for it.
async fn expose_and_remember(core: &Core, e: Exposing) -> ApiResult<(LiveView, String)> {
    let Exposing {
        watch,
        thread_id: id,
        generation,
        sandbox,
        kind,
        web_port,
        web_path,
    } = e;
    let provider = core.provider.provider.clone();
    let ttl = core.tunables.live_view_ttl.min(LIVE_VIEW_MAX_TTL);
    let exposed = core
        .with_retries(|| {
            let (provider, sandbox) = (provider.clone(), sandbox.clone());
            async move { provider.expose_port(&sandbox, web_port, ttl).await }
        })
        .await
        .map_err(|e| match e {
            ProviderError::Unsupported => unavailable_desktop("This sandbox provider cannot show a desktop."),
            ProviderError::NotFound => not_active(),
            other => {
                tracing::warn!(thread_id = %id, error = %other, "exposing the desktop's port failed");
                ApiError::new(
                    ErrorCode::Unavailable,
                    "The sandbox provider did not answer; retry later.",
                )
            }
        })?;
    let handle = exposed.handle.clone();
    let built = client_url(kind, &exposed.url, &web_path);
    let latest = Utc::now() + chrono::Duration::from_std(LIVE_VIEW_MAX_TTL).unwrap_or_default();
    let expires_at: DateTime<Utc> = exposed.expires_at.min(latest);
    let remembered = core.live_views.remember(
        &watch,
        id,
        Held {
            generation,
            sandbox,
            exposed,
        },
    );
    drop(watch);
    let remembered = remembered.map(|pushed_out| {
        // Only the newest views stay usable: the oldest are revoked at
        // the provider, not merely forgotten.
        core.revoke_in_background(id, pushed_out, "replaced by a newer live view");
    });
    // Remembered first, checked after: a thread that left `active` (or
    // moved to another machine) since revoked what was remembered then,
    // and this one is revoked here. So is one whose desktop stopped since
    // it was asked for (the daemon's status or `desktop.state` said so).
    let still = core
        .store
        .thread(id)
        .await
        .map(|t| t.is_some_and(|t| t.state() == ThreadState::Active && t.generation == generation));
    if let Err(held) = remembered {
        core.revoke_held(id, *held, "desktop stopped").await;
        return Err(match still {
            Ok(true) => unavailable_desktop("The desktop stopped while its live view was made; ask again."),
            Ok(false) => not_active(),
            Err(e) => e.into(),
        });
    }
    let built = match still {
        Ok(true) => built.ok_or_else(ApiError::internal),
        Ok(false) => Err(not_active()),
        Err(e) => Err(e.into()),
    };
    let (url, client_kind) = match built {
        Ok(built) => built,
        Err(e) => {
            core.revoke_one(id, &handle, "not active").await;
            return Err(e);
        }
    };
    core.forget_at_expiry(id, handle.clone(), expires_at);
    let view = LiveView {
        url: Secret::new(url.to_string()),
        kind: client_kind,
        expires_at,
    };
    Ok((view, handle))
}

/// `POST /v1/threads/{id}/desktop/control`: forwards `desktop.control`;
/// the daemon reports the new holder in `desktop.state`.
async fn control(
    State(core): State<Core>,
    User(user): User,
    P(id): P<Uuid>,
    Body(body): Body<DesktopControl>,
) -> ApiResult<StatusCode> {
    if !matches!(body.holder, ControlHolder::User | ControlHolder::Agent) {
        return Err(ApiError::invalid("holder must be user or agent."));
    }
    let thread = writable_thread(&core, user, id).await?;
    if thread.state() != ThreadState::Active {
        return Err(not_active());
    }
    // The user takes the keyboard and mouse only of a desktop they can
    // see: one with a live view open (none is open while no desktop runs:
    // a stopped desktop's views are revoked).
    if body.holder == ControlHolder::User && !core.live_views.has_open(id) {
        return Err(unavailable_desktop(
            "Open a live view of the desktop before taking control of it.",
        ));
    }
    core.touch_used(user, id).await?;
    let call = ControlCall::DesktopControl(DesktopControlParams { holder: body.holder });
    let answer = core
        .ask_daemon(id, thread.generation, call, core.tunables.desktop_timeout)
        .await
        .ok_or_else(no_answer)?;
    if !answer.ok {
        return Err(daemon_refused(&answer));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/threads/{id}/desktop/keepalive`: the user still drives the
/// desktop, so the idle clock starts again. Only while the thread is
/// `active`, a live view of it is open and the user holds control, as the
/// daemon last reported it; watching alone keeps nothing awake. A user may
/// send [`KEEPALIVES_PER_MINUTE`] a minute; more answer 429 `rate_limited`.
async fn keepalive(State(core): State<Core>, User(user): User, P(id): P<Uuid>) -> HttpResponse {
    if let Err(wait) = core
        .live_views
        .keepalives
        .admit(user, KEEPALIVES_PER_MINUTE, Instant::now())
    {
        return crate::rate::rate_limited(wait, "Too many keepalives; retry after the time given.");
    }
    keep_alive(&core, user, id)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .into_response()
}

/// The keepalive, once the request is admitted.
async fn keep_alive(core: &Core, user: Uuid, id: Uuid) -> ApiResult<()> {
    let thread = writable_thread(core, user, id).await?;
    if thread.state() != ThreadState::Active {
        return Err(not_active());
    }
    let desktop = core.hub.desktop(id);
    let driving = desktop.running && desktop.control == ControlHolder::User;
    if !driving || !core.live_views.has_open(id) {
        return Err(unavailable_desktop(
            "The user does not hold control of the desktop.",
        ));
    }
    core.touch_used(user, id).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEG: &str = "Ab3-_def0123456789";

    #[test]
    fn live_view_requests_are_counted_per_user_over_a_minute_and_forgotten() {
        let views = LiveViews::default();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        for i in 0..6 {
            assert_eq!(views.admit(a, 6, at(i)), Ok(()));
        }
        // The seventh within the minute waits for the first to leave it.
        assert_eq!(views.admit(a, 6, at(10)), Err(Duration::from_secs(50)));
        assert_eq!(views.admit(b, 6, at(10)), Ok(()), "per user");
        // Refused requests are not counted: the user may go on at 60 s.
        assert_eq!(views.admit(a, 6, at(60)), Ok(()));
        assert_eq!(views.requests.held(a).1, 6, "at most the limit is kept");
        // Users with no request in the last minute are forgotten.
        assert_eq!(views.admit(b, 6, at(200)), Ok(()));
        assert_eq!(views.requests.held(b), (1, 1));
    }

    fn path() -> WebPath {
        WebPath::parse(&format!("/{SEG}/")).expect("a valid path")
    }

    #[test]
    fn a_novnc_page_connects_to_the_bridge_under_the_same_path() {
        let exposed = Url::parse("http://127.0.0.1:4100/tok-1/").expect("url");
        let (url, kind) = client_url(LiveViewKind::NoVncPage, &exposed, &path()).expect("url");
        assert_eq!(kind, ClientKind::NovncPage);
        assert_eq!(
            url.as_str(),
            format!(
                "http://127.0.0.1:4100/tok-1/{SEG}/vnc.html?autoconnect=true&reconnect=false&path=tok-1%2F{SEG}%2Fwebsockify"
            )
        );
        let exposed = Url::parse("https://6080-sb.example.test/?tkn=tok-2").expect("url");
        let (url, _) = client_url(LiveViewKind::NoVncPage, &exposed, &path()).expect("url");
        assert_eq!(
            url.as_str(),
            format!(
                "https://6080-sb.example.test/{SEG}/vnc.html?tkn=tok-2&autoconnect=true&reconnect=false&path={SEG}%2Fwebsockify"
            )
        );
        // A daemon without a path: the bridge's root.
        let root = WebPath::parse("").expect("empty is the root");
        let (url, _) = client_url(LiveViewKind::NoVncPage, &exposed, &root).expect("url");
        assert_eq!(
            url.as_str(),
            "https://6080-sb.example.test/vnc.html?tkn=tok-2&autoconnect=true&reconnect=false&path=websockify"
        );
    }

    #[test]
    fn a_vnc_websocket_is_the_bridge_over_ws() {
        let exposed = Url::parse("https://6080-sb.example.test/p?tkn=tok-2").expect("url");
        let (url, kind) = client_url(LiveViewKind::VncWebSocket, &exposed, &path()).expect("url");
        assert_eq!(kind, ClientKind::VncWebsocket);
        assert_eq!(
            url.as_str(),
            format!("wss://6080-sb.example.test/p/{SEG}/websockify?tkn=tok-2")
        );
        let exposed = Url::parse("http://127.0.0.1:4100/tok-1/").expect("url");
        let (url, _) = client_url(LiveViewKind::VncWebSocket, &exposed, &path()).expect("url");
        assert_eq!(
            url.as_str(),
            format!("ws://127.0.0.1:4100/tok-1/{SEG}/websockify")
        );
    }

    #[test]
    fn a_web_path_is_one_segment_of_a_safe_alphabet() {
        assert!(WebPath::parse("/").is_some());
        assert!(WebPath::parse("").is_some());
        assert!(WebPath::parse(&format!("/{}/", "a".repeat(16))).is_some());
        assert!(WebPath::parse(&format!("/{}/", "a".repeat(128))).is_some());
        for bad in [
            format!("/{}/", "a".repeat(15)),
            format!("/{}/", "a".repeat(129)),
            format!("{SEG}/"),
            format!("/{SEG}"),
            format!("/{SEG}/x/"),
            format!("/{SEG}/.."),
            "/aaaaaaaaaaaaaaa.b/".to_owned(),
            "/aaaaaaaaaaaaaaa%2F/".to_owned(),
            "/aaaaaaaaaaaaaaaa?x=1/".to_owned(),
            "//".to_owned(),
        ] {
            assert!(WebPath::parse(&bad).is_none(), "{bad}");
        }
        assert!(!format!("{:?}", path()).contains(SEG), "the path is redacted");
    }
}
