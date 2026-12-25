//! Assembling the service: [`build`] and [`Service`].
//!
//! A caller that needs the address before the service exists (the e2e
//! harness, which hands it to sandboxes) binds first, puts the address in
//! `Config::public_base_url`, then builds and serves on that listener:
//!
//! ```no_run
//! # async fn f() -> anyhow::Result<()> {
//! let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
//! let mut config = nanode_control::config::Config::for_tests();
//! config.public_base_url = format!("http://{}", listener.local_addr()?).parse()?;
//! let service = nanode_control::build(config, nanode_control::Deps::default()).await?;
//! service.serve(listener).await?;
//! # Ok(()) }
//! ```

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use axum::Router;
use axum::extract::State;
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use axum::serve::ListenerExt as _;
use nanode_proto::ErrorCode;
use nanode_sandbox::SandboxProvider;
use sqlx::PgPool;

use crate::auth::Verifier;
use crate::backend::StoreBackend;
use crate::config::{Config, SandboxProviderConfig};
use crate::core::{Core, CoreParts, ProviderHandle};
use crate::error::ApiError;
use crate::git_proxy::GitProxyState;
use crate::github::GitHubClient;
use crate::model_proxy::ModelProxyState;
use crate::pricing::PriceTable;
use crate::seams::{GitHubApi, InFlight, ProxyBackend};
use crate::store::Store;
use crate::tunables::Tunables;

/// How long an HTTP API request may take. Not applied to the sockets or to
/// the model proxy, whose streams run for minutes.
pub const API_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a desktop request may take: the daemon's 60 seconds for
/// `desktop.start`, then the provider's `expose_port`.
pub const DESKTOP_REQUEST_TIMEOUT: Duration = Duration::from_secs(90);

/// How long `GET /v1/threads/{id}/diff` may take: the daemon's 60 seconds
/// for `git.diff` and the route's margin (`Tunables::diff_timeout`).
pub const DIFF_REQUEST_TIMEOUT: Duration = Duration::from_secs(90);

/// Answer 503 `unavailable`, in the error shape, when a request takes
/// longer than `limit`.
async fn request_timeout(
    State(limit): State<Duration>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    match tokio::time::timeout(limit, next.run(req)).await {
        Ok(response) => response,
        Err(_) => {
            ApiError::new(ErrorCode::Unavailable, "The request took too long; retry later.").into_response()
        }
    }
}

/// Start the reaper timer again on any request (it stops when the service
/// is idle). After the handler, not before: a tick that ran while the
/// handler was queueing a thread could find nothing due and stop the timer
/// again, with the thread queued and nothing to start it.
async fn poke_timer(
    State(core): State<Core>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let response = next.run(req).await;
    core.poke();
    response
}

/// What [`build`] takes besides the configuration. Every field has a
/// default that builds the production service from `Config`.
#[derive(Default)]
pub struct Deps {
    /// A pool to use instead of connecting to `Config::database_url`.
    pub pool: Option<PgPool>,
    /// Apply the migrations at start (the binary does).
    pub migrate: bool,
    /// Before migrating, create the parts of Supabase the migrations
    /// expect (`supabase/local/auth.sql`). Only for a plain Postgres.
    pub local_auth_schema: bool,
    /// A sandbox provider to use instead of the configured one. Not
    /// checked at start.
    pub provider: Option<ProviderHandle>,
    /// With the Daytona provider configured and no `provider` above: its
    /// settings, in place of the `DAYTONA_*` variables of this process.
    pub daytona: Option<nanode_sandbox::daytona::DaytonaConfig>,
    /// A GitHub client to use instead of [`GitHubClient`].
    pub github: Option<Arc<dyn GitHubApi>>,
    /// The HTTP client for outbound calls. Must not follow redirects.
    pub http: Option<reqwest::Client>,
    /// Timings and limits; `None` is [`Tunables::default`].
    pub tunables: Option<Tunables>,
    /// A bucket to use instead of the configured one.
    pub objects: Option<Arc<dyn crate::objects::ObjectStore>>,
    /// A capsule service to use instead of the real one over `objects`.
    pub capsules: Option<Arc<dyn crate::capsule::Capsules>>,
    /// A push sender to use instead of the configured one.
    pub push: Option<Arc<dyn crate::push::Pusher>>,
}

/// The built service.
pub struct Service {
    /// Every route, ready to serve.
    pub router: Router,
    /// The shared state, for tests and the harness.
    pub core: Core,
    background: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service").finish_non_exhaustive()
    }
}

/// An HTTP client that never follows redirects and names itself in
/// `User-Agent` (GitHub refuses REST calls without one, with 403).
pub fn http_client() -> anyhow::Result<reqwest::Client> {
    crate::model_proxy::upstream_http_client().context("building the HTTP client")
}

/// The local provider's settings. The local provider runs daemons as the
/// developer's own user. With an agent user configured (the control plane
/// runs as root) the daemon drops to it; without one there is no user to
/// drop to, so it sets the daemon's explicit development switch for running
/// the agent as the daemon's user (`NANODE_ALLOW_ROOT_AGENT=1`). No other
/// provider sets it.
fn local_config(local: &crate::config::LocalSandboxConfig) -> nanode_sandbox::local::LocalConfig {
    let mut cfg = nanode_sandbox::local::LocalConfig::new(&local.root, &local.daemon_bin);
    cfg.pass_env = vec!["RUST_LOG".to_owned()];
    if let Some(pi) = &local.pi_bin {
        cfg.daemon_env
            .push(("NANODE_PI_BIN".to_owned(), pi.display().to_string()));
    }
    if let Some(claude) = &local.claude_bin {
        cfg.daemon_env
            .push(("NANODE_CLAUDE_BIN".to_owned(), claude.display().to_string()));
    }
    if let Some(dir) = &local.extension_dir {
        cfg.daemon_env
            .push(("NANODE_EXTENSION_DIR".to_owned(), dir.display().to_string()));
    }
    if let Some(chromium) = &local.chromium_bin {
        cfg.daemon_env
            .push(("NANODE_CHROMIUM_BIN".to_owned(), chromium.display().to_string()));
    }
    cfg.agent_user.clone_from(&local.agent_user);
    if local.agent_user.is_none() {
        cfg.daemon_env
            .push(("NANODE_ALLOW_ROOT_AGENT".to_owned(), "1".to_owned()));
    }
    cfg
}

/// The name of the provider `Config::sandbox` names, as the rate table and
/// the `sandboxes` rows know it.
pub fn configured_provider_name(config: &Config) -> &'static str {
    match &config.sandbox {
        SandboxProviderConfig::Local(_) => "local",
        SandboxProviderConfig::Daytona => "daytona",
    }
}

/// The provider `Config::sandbox` names, unchecked: [`build`] makes the
/// Daytona one with [`verified_daytona`] instead.
pub fn configured_provider(config: &Config) -> anyhow::Result<ProviderHandle> {
    match &config.sandbox {
        SandboxProviderConfig::Local(local) => {
            let cfg = local_config(local);
            let provider: Arc<dyn SandboxProvider> = Arc::new(nanode_sandbox::local::LocalProvider::new(cfg));
            Ok(ProviderHandle {
                name: "local".to_owned(),
                provider,
            })
        }
        SandboxProviderConfig::Daytona => {
            let provider =
                nanode_sandbox::daytona::from_env().map_err(|e| anyhow::anyhow!("daytona provider: {e}"))?;
            Ok(ProviderHandle {
                name: "daytona".to_owned(),
                provider: Arc::new(provider),
            })
        }
    }
}

/// The Daytona adapter for `config`, once every snapshot it names has
/// passed its start-up check: it exists, is of the class
/// `DAYTONA_SANDBOX_CLASS` asks for (`linux-vm` unless set to `container`,
/// decision 0021) and is active (decision 0020, rule 3). A failure names
/// the snapshot and both classes, and the service does not start, because
/// the snapshot's class decides whether threads share a kernel.
pub async fn verified_daytona(
    config: nanode_sandbox::daytona::DaytonaConfig,
) -> anyhow::Result<ProviderHandle> {
    let provider = nanode_sandbox::daytona::DaytonaProvider::new(config)
        .map_err(|e| anyhow::anyhow!("daytona provider: {e}"))?;
    provider
        .verify()
        .await
        .map_err(|e| anyhow::anyhow!("the Daytona snapshots failed the start-up check: {e}"))?;
    Ok(ProviderHandle {
        name: "daytona".to_owned(),
        provider: Arc::new(provider),
    })
}

/// Build the service: database, providers, the core, every route, and the
/// background tick. Nothing listens until [`Service::serve`].
pub async fn build(config: Config, deps: Deps) -> anyhow::Result<Service> {
    let config = Arc::new(config);
    let http = match deps.http {
        Some(http) => http,
        None => http_client()?,
    };
    let rates =
        crate::metering::RateTable::load(config.rates_path.as_deref()).map_err(|e| anyhow::anyhow!("{e}"))?;
    if deps.provider.is_none() {
        // A configured machine with no rate would run free of charge. (A
        // provider handed in through `Deps` is a test's own and not checked.)
        rates
            .check_priced(configured_provider_name(&config), &config.sandbox_size)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    // Before anything is stored: a Daytona snapshot that is not of the
    // configured class stops the start here.
    let provider = match deps.provider {
        Some(p) => p,
        None => match (&config.sandbox, deps.daytona) {
            (SandboxProviderConfig::Daytona, Some(daytona)) => verified_daytona(daytona).await?,
            (SandboxProviderConfig::Daytona, None) => {
                verified_daytona(
                    crate::config::daytona_config(|name| std::env::var(name).ok())
                        .map_err(|e| anyhow::anyhow!("daytona provider: {e}"))?,
                )
                .await?
            }
            (SandboxProviderConfig::Local(_), _) => configured_provider(&config)?,
        },
    };
    let pool = match deps.pool {
        Some(pool) => pool,
        None => crate::store::connect(&config)
            .await
            .context("connecting to Postgres")?,
    };
    let store = Store::new(pool).with_rates(rates);
    if deps.local_auth_schema {
        store
            .apply_local_auth()
            .await
            .context("creating the local auth schema")?;
    }
    if deps.migrate {
        store.migrate().await.context("applying migrations")?;
    }
    let sizes = &provider.provider.capabilities().sizes;
    if !sizes.iter().any(|s| s.name == config.sandbox_size) {
        let known: Vec<&str> = sizes.iter().map(|s| s.name.as_str()).collect();
        anyhow::bail!(
            "NANODE_SANDBOX_SIZE is {:?}, which the {} provider does not have; it has: {}",
            config.sandbox_size,
            provider.name,
            known.join(", ")
        );
    }
    let github: Arc<dyn GitHubApi> = match deps.github {
        Some(g) => g,
        None => Arc::new(
            GitHubClient::new(&config, http.clone()).map_err(|e| anyhow::anyhow!("GitHub client: {e}"))?,
        ),
    };
    let signer = config
        .token_signer()
        .map_err(|e| anyhow::anyhow!("token signing keys: {e}"))?;
    let in_flight = InFlight::new();
    let tunables = deps.tunables.unwrap_or_default();
    let calls_per_thread = tunables.model_calls_per_thread;
    let objects = match deps.objects {
        Some(o) => o,
        None => {
            crate::objects::from_config(&config, &http).map_err(|e| anyhow::anyhow!("object storage: {e}"))?
        }
    };
    let capsules = match deps.capsules {
        Some(c) => c,
        None => crate::capsule::service(store.clone(), objects.clone(), tunables.capsule.clone()),
    };
    let push = match deps.push {
        Some(p) => p,
        None => crate::push::from_config(&config, &http).map_err(|e| anyhow::anyhow!("push: {e}"))?,
    };
    let core = Core::new(CoreParts {
        config: config.clone(),
        tunables,
        store,
        signer: signer.clone(),
        verifier: Verifier::new(config.auth.clone(), http.clone()),
        provider,
        github: github.clone(),
        capsules,
        objects,
        push,
        in_flight: in_flight.clone(),
        github_state: crate::github::access::GitHubState::new(http.clone()),
        model_accounts: crate::model_accounts::ModelAccounts::new(http.clone()),
    });
    let backend: Arc<dyn ProxyBackend> = Arc::new(StoreBackend::new(core.clone()));
    let prices = PriceTable::load(config.anthropic.pricing_table_path.as_deref())
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let api = crate::api::router().layer(axum::middleware::from_fn_with_state(
        API_REQUEST_TIMEOUT,
        request_timeout,
    ));
    // The desktop routes wait for the daemon's `desktop.start`, which may
    // take the daemon protocol's 60 seconds.
    let desktop = crate::desktop::routes().layer(axum::middleware::from_fn_with_state(
        DESKTOP_REQUEST_TIMEOUT,
        request_timeout,
    ));
    // `git.diff` may take the daemon 60 seconds.
    let diff = crate::files::diff_routes().layer(axum::middleware::from_fn_with_state(
        DIFF_REQUEST_TIMEOUT,
        request_timeout,
    ));
    // GitHub linking's browser pages read from GitHub for up to 30 seconds.
    let github_pages = crate::github::link::pages().layer(axum::middleware::from_fn_with_state(
        crate::github::link::CALLBACK_TIMEOUT,
        request_timeout,
    ));
    // The request limit covers the routes clients call. The daemon's socket
    // and the proxies, which sandboxes call (many from one address), are
    // not limited by it.
    let client = api
        .merge(desktop)
        .merge(diff)
        .merge(github_pages)
        .route("/v1/ws", get(crate::client_ws::upgrade))
        .layer(axum::middleware::from_fn_with_state(
            core.clone(),
            crate::rate::limit_requests,
        ));
    let router = client
        .route("/v1/daemon/ws", get(crate::daemon_ws::upgrade))
        .with_state(core.clone())
        .merge(crate::model_proxy::router(ModelProxyState {
            config: config.clone(),
            signer: signer.clone(),
            backend: backend.clone(),
            in_flight,
            prices: Arc::new(prices),
            http: http.clone(),
            calls_per_thread,
        }))
        .merge(crate::git_proxy::router(GitProxyState {
            config: config.clone(),
            signer,
            backend,
            github,
            http,
        }))
        .fallback(crate::api::not_found)
        .method_not_allowed_fallback(crate::api::not_found)
        .layer(axum::middleware::from_fn_with_state(core.clone(), poke_timer));
    let background = core.spawn_background();
    core.push.started(&core);
    // A one-off count, logged; the service does not wait for it.
    tokio::spawn({
        let core = core.clone();
        async move {
            tokio::select! {
                () = crate::secrets::count_unopenable(core.clone()) => {}
                () = core.shutdown.cancelled() => {}
            }
        }
    });
    Ok(Service {
        router,
        core,
        background,
    })
}

impl Service {
    /// Serve on `listener` until [`Service::shutdown`] (or the core's
    /// shutdown token) is triggered.
    pub async fn serve(self, listener: tokio::net::TcpListener) -> std::io::Result<()> {
        let token = self.core.shutdown.clone();
        // Frames are small and somebody waits for each: none is held back
        // until the one before it is acknowledged (Nagle's algorithm).
        let listener = listener.tap_io(|stream| {
            if let Err(e) = stream.set_nodelay(true) {
                tracing::debug!(error = %e, "could not set TCP_NODELAY");
            }
        });
        // The peer's address, for the request limit.
        let app = self
            .router
            .into_make_service_with_connect_info::<std::net::SocketAddr>();
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { token.cancelled().await })
            .await
    }

    /// Stop: background work ends, client sockets close with 1012, daemon
    /// sockets close, and [`Service::serve`] returns once requests in
    /// progress finish. Waits up to two seconds for the sockets to go.
    pub async fn shutdown(&self) {
        shutdown(&self.core).await;
        self.background.abort();
    }
}

/// See [`Service::shutdown`]; usable with only the [`Core`] at hand.
pub async fn shutdown(core: &Core) {
    core.shutdown.cancel();
    for sink in core.hub.all_sockets() {
        sink.close(nanode_proto::client::close::SERVER_RESTART);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline
        && (!core.hub.all_sockets().is_empty() || !core.hub.connected_threads().is_empty())
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    #[test]
    fn only_the_local_provider_lets_the_agent_run_as_the_daemons_user() {
        let local = crate::config::LocalSandboxConfig {
            root: "/tmp/sandboxes".into(),
            daemon_bin: "/usr/local/bin/nanoded".into(),
            pi_bin: None,
            claude_bin: None,
            extension_dir: None,
            agent_user: None,
            chromium_bin: None,
        };
        let cfg = local_config(&local);
        assert!(
            cfg.daemon_env
                .contains(&("NANODE_ALLOW_ROOT_AGENT".to_owned(), "1".to_owned()))
        );
        assert_eq!(cfg.agent_user, None);
    }

    #[test]
    fn with_an_agent_user_the_local_provider_does_not_let_the_agent_run_as_root() {
        let local = crate::config::LocalSandboxConfig {
            root: "/tmp/sandboxes".into(),
            daemon_bin: "/usr/local/bin/nanoded".into(),
            pi_bin: None,
            claude_bin: None,
            extension_dir: None,
            agent_user: Some("agent".to_owned()),
            chromium_bin: None,
        };
        let cfg = local_config(&local);
        assert_eq!(cfg.agent_user.as_deref(), Some("agent"));
        assert!(
            !cfg.daemon_env
                .iter()
                .any(|(name, _)| name == "NANODE_ALLOW_ROOT_AGENT")
        );
    }

    /// The daemon reads the browser's path only from its own settings, and
    /// the provider passes it nothing else of this process's environment.
    #[test]
    fn the_local_provider_hands_the_daemon_the_browser() {
        let local = crate::config::LocalSandboxConfig {
            root: "/tmp/sandboxes".into(),
            daemon_bin: "/usr/local/bin/nanoded".into(),
            pi_bin: None,
            claude_bin: None,
            extension_dir: None,
            agent_user: None,
            chromium_bin: Some("/opt/browsers/chrome".into()),
        };
        let cfg = local_config(&local);
        assert!(cfg.daemon_env.contains(&(
            "NANODE_CHROMIUM_BIN".to_owned(),
            "/opt/browsers/chrome".to_owned()
        )));
    }

    /// M1: with the Daytona provider, a snapshot of class `container`
    /// stops the start, and the error names it; a VM snapshot starts.
    /// With `DAYTONA_SANDBOX_CLASS=container` (decision 0021) it is the
    /// other way round, and the service reports container isolation.
    #[tokio::test]
    async fn a_container_snapshot_stops_the_start() {
        use std::collections::BTreeMap;

        use nanode_fakes::daytona::{FakeDaytona, FakeDaytonaConfig};
        use nanode_sandbox::daytona::SandboxClass;
        let fake = FakeDaytona::start(FakeDaytonaConfig::default()).await.unwrap();
        let daytona = |class: SandboxClass, snapshot: &str| {
            let mut c = nanode_sandbox::daytona::DaytonaConfig::new(fake.api_url(), fake.api_key());
            c.sandbox_class = class;
            c.snapshots = BTreeMap::from([(
                "default".to_owned(),
                BTreeMap::from([("medium".to_owned(), snapshot.to_owned())]),
            )]);
            c
        };
        // A pool that never connects: nothing here needs the database.
        let deps_of = |class: SandboxClass, snapshot: &str| Deps {
            daytona: Some(daytona(class, snapshot)),
            pool: Some(
                sqlx::postgres::PgPoolOptions::new()
                    .connect_lazy("postgres://postgres@127.0.0.1:1/nanode")
                    .unwrap(),
            ),
            ..Deps::default()
        };
        let deps = |snapshot: &str| Deps {
            daytona: Some(daytona(SandboxClass::LinuxVm, snapshot)),
            pool: Some(
                sqlx::postgres::PgPoolOptions::new()
                    .connect_lazy("postgres://postgres@127.0.0.1:1/nanode")
                    .unwrap(),
            ),
            ..Deps::default()
        };
        let mut config = Config::for_tests();
        config.sandbox = SandboxProviderConfig::Daytona;
        let err = build(config.clone(), deps("nanode-ctr"))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("nanode-ctr") && err.contains("linux-vm"), "{err}");
        let service = build(config.clone(), deps("nanode-vm"))
            .await
            .expect("a VM snapshot starts");
        service.shutdown().await;

        // Containers asked for: a VM snapshot stops the start, naming both
        // classes; a container snapshot starts.
        let err = build(config.clone(), deps_of(SandboxClass::Container, "nanode-vm"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("nanode-vm") && err.contains("\"linux-vm\"") && err.contains("asks for container"),
            "{err}"
        );
        let provider = verified_daytona(daytona(SandboxClass::Container, "nanode-ctr"))
            .await
            .expect("a container snapshot passes");
        let caps = provider.provider.capabilities();
        assert_eq!(caps.isolation, nanode_sandbox::Isolation::Container);
        assert_eq!(caps.pause, Some(nanode_sandbox::PauseKind::Disk));
        let service = build(config, deps_of(SandboxClass::Container, "nanode-ctr"))
            .await
            .expect("a container snapshot starts when containers are asked for");
        service.shutdown().await;
        fake.shutdown().await;
    }

    #[tokio::test]
    async fn a_request_that_takes_too_long_gets_the_error_shape() {
        let router = Router::new()
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    "late"
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                Duration::from_millis(50),
                request_timeout,
            ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });
        let r = reqwest::get(format!("http://{addr}/slow")).await.unwrap();
        assert_eq!(r.status(), 503);
        let body: serde_json::Value = r.json().await.unwrap();
        assert_eq!(body["error"]["code"], "unavailable");
    }

    #[tokio::test]
    async fn the_default_client_sends_a_user_agent() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(|headers: HeaderMap| async move {
                headers
                    .get("user-agent")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned()
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = super::http_client().unwrap();
        let ua = client
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(!ua.is_empty(), "no User-Agent sent");
    }
}
