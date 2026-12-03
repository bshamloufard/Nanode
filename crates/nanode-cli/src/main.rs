//! `nanode`: see `nanode --help`.

use std::process::ExitCode;

use clap::Parser as _;

#[tokio::main]
async fn main() -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    // One crypto provider for TLS; ignore "already installed".
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    nanode_cli::cli::main(nanode_cli::cli::Args::parse()).await
}
