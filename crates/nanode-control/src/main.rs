//! `nanode-control`: reads its settings from the environment, applies the
//! migrations, and serves on `PORT` until SIGTERM or Ctrl-C.

use anyhow::Context as _;
use nanode_control::config::Config;
use nanode_control::{Deps, build};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let config = Config::from_env().context("reading the configuration")?;
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", config.port))
        .await
        .with_context(|| format!("binding port {}", config.port))?;
    let service = build(
        config,
        Deps {
            migrate: true,
            ..Deps::default()
        },
    )
    .await?;
    let core = service.core.clone();
    tokio::spawn(async move {
        signal().await;
        tracing::info!("shutting down");
        nanode_control::app::shutdown(&core).await;
    });
    tracing::info!(addr = %listener.local_addr()?, "serving");
    service.serve(listener).await.context("serving")?;
    Ok(())
}

async fn signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = term => {}
    }
}
