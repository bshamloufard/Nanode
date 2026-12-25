//! `nanode`: see `nanode --help`.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

use std::process::ExitCode;

use clap::Parser as _;
use nanode_cli::cli::Args;

fn main() -> ExitCode {
    // Before anything is set up, so `--help` and a mistyped command only
    // print.
    let args = Args::parse();
    run(args)
}

/// One worker beside the main thread: it does all the client has to do at
/// once, and it still sees a signal, and puts the terminal back, while the
/// main thread waits for a reader of its output.
#[tokio::main(worker_threads = 1)]
async fn run(args: Args) -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    // One crypto provider for TLS; ignore "already installed".
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    nanode_cli::cli::main(args).await
}
