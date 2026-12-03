//! Serves the fake Daytona for manual runs and prints how to point the
//! adapter at it:
//!
//! ```text
//! nanode-fake-daytona --port 8790 --daemon-bin target/debug/nanoded
//! ```

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use nanode_fakes::daytona::{FakeDaytona, FakeDaytonaConfig};

/// A fake Daytona v0 API that runs sandboxes as local process groups.
#[derive(Parser, Debug)]
#[command(version)]
struct Args {
    /// Port to listen on; 0 picks a free one.
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1")]
    host: IpAddr,
    /// The real daemon binary that the daemon path runs.
    #[arg(long, env = "NANODE_FAKE_DAYTONA_DAEMON_BIN")]
    daemon_bin: Option<PathBuf>,
    /// The daemon path inside a sandbox.
    #[arg(long, default_value = nanode_fakes::daytona::DEFAULT_DAEMON_PATH)]
    daemon_path: String,
    /// The API key to accept; generated when absent.
    #[arg(long, env = "NANODE_FAKE_DAYTONA_API_KEY")]
    api_key: Option<String>,
    /// Where sandbox directories go; a temporary directory when absent.
    #[arg(long)]
    root: Option<PathBuf>,
    /// How long transitional states last, in milliseconds.
    #[arg(long, default_value_t = 500)]
    transition_ms: u64,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let cfg = FakeDaytonaConfig {
        api_key: args.api_key,
        daemon_bin: args.daemon_bin,
        daemon_path: args.daemon_path,
        root: args.root,
        transition: Duration::from_millis(args.transition_ms),
        destroyed_linger: Duration::from_millis(args.transition_ms),
        addr: SocketAddr::new(args.host, args.port),
        ..FakeDaytonaConfig::default()
    };
    let fake = FakeDaytona::start(cfg).await.context("starting the fake")?;
    println!("DAYTONA_API_URL={}", fake.api_url());
    // A generated dummy key, printed so a manual run can use it.
    println!("DAYTONA_API_KEY={}", fake.api_key());
    // Either signal kills every sandbox process group before exiting.
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("installing the SIGTERM handler")?;
    tokio::select! {
        r = tokio::signal::ctrl_c() => r.context("waiting for ctrl-c")?,
        _ = term.recv() => {}
    }
    fake.shutdown().await;
    Ok(())
}
