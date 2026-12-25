//! `nanode-provider-check`: runs the contract's provider check against a
//! configured provider and prints `PASS`, `PART`, `FAIL` or `SKIP` per step,
//! then `PASS`, `PASS with N points not checked` (listing them) or `FAIL`.
//! Exits 1 when a step failed, 2 when the check could not start.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, ValueEnum};
use nanode_provider_check::{CheckConfig, CheckTarget, Desktop, run_check};
use nanode_sandbox::local::{LocalConfig, LocalProvider};
use url::Url;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ProviderKind {
    Local,
    Daytona,
}

#[derive(Parser, Debug)]
#[command(
    name = "nanode-provider-check",
    version,
    about = "Run the sandbox provider check"
)]
struct Args {
    /// Which provider to check.
    #[arg(long, env = "NANODE_CHECK_PROVIDER", value_enum)]
    provider: ProviderKind,

    /// Where the check's own control plane listens.
    #[arg(long, env = "NANODE_CHECK_LISTEN", default_value = "127.0.0.1:0")]
    listen: SocketAddr,

    /// The URL the daemon dials. For a real vendor, a public URL that
    /// reaches `--listen`. Default: `http://<listen address>`.
    #[arg(long, env = "NANODE_CHECK_ADVERTISE_URL")]
    advertise_url: Option<Url>,

    /// `SandboxSpec.image` (the adapter maps it to a snapshot or image).
    #[arg(long, env = "NANODE_CHECK_IMAGE", default_value = "default")]
    image: String,

    /// `SandboxSpec.size`. Default: the provider's first size class.
    #[arg(long, env = "NANODE_CHECK_SIZE")]
    size: Option<String>,

    /// `SandboxSpec.region`.
    #[arg(long, env = "NANODE_CHECK_REGION")]
    region: Option<String>,

    /// The agent's user, for step 4.
    #[arg(long, env = "NANODE_CHECK_AGENT_USER")]
    agent_user: Option<String>,

    /// Shell command that serves HTTP on `--desktop-port` inside the
    /// machine (step 10). Without it step 10 is skipped.
    #[arg(long, env = "NANODE_CHECK_DESKTOP_COMMAND", requires = "desktop_port")]
    desktop_command: Option<String>,

    /// The port the desktop command serves on.
    #[arg(long, env = "NANODE_CHECK_DESKTOP_PORT", requires = "desktop_command")]
    desktop_port: Option<u16>,

    /// How long to wait for a daemon's hello, in seconds.
    #[arg(long, env = "NANODE_CHECK_HELLO_TIMEOUT_SECS", default_value_t = 120)]
    hello_timeout_secs: u64,

    /// How long step 5 watches for a second daemon, in seconds.
    #[arg(long, env = "NANODE_CHECK_SETTLE_SECS", default_value_t = 3)]
    settle_secs: u64,

    /// The vendor is a simulation on this computer (the fake Daytona): user
    /// switching and kernel isolation are reported as not checked.
    #[arg(long, env = "NANODE_CHECK_SIMULATED")]
    simulated: bool,

    /// Local provider: the machines' root. Default: a temporary directory,
    /// removed at the end.
    #[arg(long, env = "NANODE_CHECK_LOCAL_ROOT")]
    local_root: Option<PathBuf>,

    /// Local provider: the `nanoded` binary. Default: `nanoded` beside this
    /// program (as `cargo build --workspace` leaves it).
    #[arg(long, env = "NANODE_CHECK_DAEMON_BIN")]
    daemon_bin: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    match run(Args::parse()).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("nanode-provider-check: {e:#}");
            ExitCode::from(2)
        }
    }
}

async fn run(args: Args) -> anyhow::Result<bool> {
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("listening on {}", args.listen))?;
    let addr = listener.local_addr().context("reading the listen address")?;
    let advertise_url = match args.advertise_url.clone() {
        Some(url) => url,
        None => Url::parse(&format!("http://{addr}")).context("building the advertise URL")?,
    };

    // Kept alive until the check ends, then removed.
    let mut _local_root: Option<tempfile::TempDir> = None;
    let target = match args.provider {
        ProviderKind::Local => {
            let root = match &args.local_root {
                Some(root) => root.clone(),
                None => {
                    let tmp = tempfile::Builder::new()
                        .prefix("nanode-check-")
                        .tempdir()
                        .context("creating a temporary root")?;
                    let path = tmp.path().to_path_buf();
                    _local_root = Some(tmp);
                    path
                }
            };
            local_target(root, args.daemon_bin.clone())?
        }
        ProviderKind::Daytona => daytona_target()?,
    };

    let mut config = CheckConfig::new(advertise_url);
    config.image = args.image;
    config.size = args.size;
    config.region = args.region;
    config.agent_user = args.agent_user;
    config.hello_timeout = Duration::from_secs(args.hello_timeout_secs);
    config.settle = Duration::from_secs(args.settle_secs);
    config.simulated = args.simulated;
    let simulated = args.simulated;
    config.desktop = match (args.desktop_command, args.desktop_port) {
        (Some(command), Some(port)) => Some(Desktop { command, port }),
        _ => None,
    };

    println!("provider check: {:?}, control plane on {addr}", args.provider);
    let report = run_check(target, config, listener, |step| println!("{step}")).await;
    println!("timings: {}", report.timings);
    if simulated && report.passed() {
        println!("against a simulated vendor only");
    }
    println!("result: {}", report.verdict());
    Ok(report.passed())
}

fn local_target(root: PathBuf, daemon_bin: Option<PathBuf>) -> anyhow::Result<CheckTarget> {
    let daemon_bin = match daemon_bin {
        Some(bin) => bin,
        None => std::env::current_exe()
            .context("finding this program")?
            .with_file_name("nanoded"),
    };
    if !daemon_bin.is_file() {
        bail!(
            "no daemon binary at {} (build it with `cargo build -p nanode-daemon`, or pass --daemon-bin)",
            daemon_bin.display()
        );
    }
    let mut config = LocalConfig::new(root, daemon_bin);
    config.pass_env = vec!["RUST_LOG".to_owned()];
    let provider = Arc::new(LocalProvider::new(config));
    Ok(CheckTarget {
        provider: provider.clone(),
        hooks: provider,
        can_revoke_ports: true,
        verify_isolation: None,
    })
}

/// The Daytona arm, configured from the `DAYTONA_*` environment variables,
/// as the control plane reads them; `DAYTONA_SANDBOX_CLASS` (`linux-vm` by
/// default, or `container`) decides which class of snapshot step 1 accepts
/// and whether step 7 pauses or stops the machine.
fn daytona_target() -> anyhow::Result<CheckTarget> {
    let provider = Arc::new(nanode_sandbox::daytona::from_env().context("configuring the Daytona provider")?);
    let verifier = provider.clone();
    Ok(CheckTarget {
        provider: provider.clone(),
        hooks: provider,
        can_revoke_ports: true,
        verify_isolation: Some(Arc::new(move || {
            let provider = verifier.clone();
            Box::pin(async move { provider.verify().await.map_err(|e| e.to_string()) })
        })),
    })
}
