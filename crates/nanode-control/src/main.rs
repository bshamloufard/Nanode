//! `nanode-control`: reads its settings from the environment, applies the
//! migrations, and serves on `NANODE_BIND_ADDR` (default `0.0.0.0`) and
//! `PORT` until SIGTERM or Ctrl-C.
//!
//! `nanode-control --check-config` only checks the settings: it prints one
//! line per feature and whether the service would start, contacts nothing,
//! and exits 0 when it would start and 1 when it would not. A normal start
//! runs the same check first and stops with the same lines when it fails.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

use std::process::ExitCode;

use anyhow::Context as _;
use nanode_control::config::Config;
use nanode_control::{Deps, build, check};
use tracing_subscriber::EnvFilter;

const USAGE: &str = "usage: nanode-control [--check-config]";

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--check-config") => {
            let report = check::check_env();
            print!("{}", report.render());
            return Ok(if report.would_start() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        Some("-h" | "--help") => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        Some(other) => {
            eprintln!("nanode-control: unknown argument {other:?}\n{USAGE}");
            return Ok(ExitCode::from(2));
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let report = check::check_env();
    if !report.would_start() {
        eprint!("{}", report.render());
        return Ok(ExitCode::FAILURE);
    }
    let config = Config::from_env().context("reading the configuration")?;
    let addr = config.listen_addr();
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("listening on {addr}"))?;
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
    Ok(ExitCode::SUCCESS)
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
