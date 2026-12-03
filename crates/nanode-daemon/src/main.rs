//! `nanoded`, the daemon that runs inside every sandbox. This is the first
//! cut (`docs/specs/p0-local-and-check.md`): only the connection half. It
//! reads and deletes its boot file, scrubs its environment, keeps a single
//! instance per `NANODE_HOME`, dials the control plane and stays connected.

mod conn;
mod files;
mod messages;

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::Parser;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;

/// Where the daemon keeps its state when `NANODE_HOME` is not set.
const DEFAULT_HOME: &str = "/var/lib/nanode";

/// Prefix of the variables the daemon removes from its own environment.
const SCRUBBED_PREFIX: &str = "NANODE_";

#[derive(Parser, Debug)]
#[command(name = "nanoded", version, about = "The Nanode sandbox daemon")]
struct Args {
    /// The boot file the sandbox adapter wrote. Read, then deleted.
    #[arg(long)]
    boot_file: PathBuf,

    /// `NANODE_HOME`, carried across the daemon's own re-exec (which is how
    /// it removes `NANODE_*` from its environment). Not for operators.
    #[arg(long, hide = true)]
    home: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    // Read what is needed from the environment before scrubbing it.
    let home = args
        .home
        .clone()
        .or_else(|| std::env::var_os("NANODE_HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_HOME));
    init_tracing();

    if let Some(error) = scrub_environment(&args.boot_file, &home) {
        // Only reached when the re-exec failed. Children inherit nothing
        // from this process's environment in this cut, so carry on.
        tracing::warn!(%error, "could not scrub NANODE_* from the environment");
    }

    match run(args.boot_file, home) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = format!("{e:#}"), "nanoded failed");
            ExitCode::FAILURE
        }
    }
}

fn run(boot_file: PathBuf, home: PathBuf) -> anyhow::Result<()> {
    files::ensure_run_dir(&home)?;
    // The lock is taken before the boot file is touched, so a second daemon
    // leaves the file to the running one.
    let Some(_lock) = files::try_lock(&home)? else {
        tracing::info!(home = %home.display(), "another nanoded runs with this NANODE_HOME; exiting");
        return Ok(());
    };
    // One crypto provider for TLS; ignore "already installed".
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the runtime")?;
    runtime.block_on(async move {
        let (stop_tx, stop_rx) = watch::channel(false);
        let mut term = signal(SignalKind::terminate()).context("installing the SIGTERM handler")?;
        let mut int = signal(SignalKind::interrupt()).context("installing the SIGINT handler")?;
        tokio::spawn(async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
            tracing::info!("signal received; stopping");
            let _ = stop_tx.send(true);
        });

        let daemon = conn::Daemon::start(boot_file, home, conn::Timing::default(), stop_rx).await;
        let exit = daemon.run().await;
        tracing::info!(?exit, "nanoded exiting");
        Ok(())
    })
}

/// Replaces this process with itself minus every `NANODE_*` variable, with
/// `NANODE_HOME` passed as `--home` instead. Returns only on failure, or
/// with `None` when there was nothing to scrub. Re-executing is the only
/// way to drop variables without `unsafe` (`std::env::remove_var` is unsafe
/// in edition 2024), and unlike `remove_var` it also clears what
/// `/proc/<pid>/environ` shows.
fn scrub_environment(boot_file: &std::path::Path, home: &std::path::Path) -> Option<String> {
    let has_nanode = std::env::vars_os().any(|(name, _)| is_scrubbed(&name));
    if !has_nanode {
        return None;
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return Some(format!("finding the daemon's own binary: {e}")),
    };
    let kept: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| !is_scrubbed(name))
        .collect();
    let error = std::process::Command::new(exe)
        .arg0("nanoded")
        .arg("--boot-file")
        .arg(boot_file)
        .arg("--home")
        .arg(home)
        .env_clear()
        .envs(kept)
        .exec();
    Some(error.to_string())
}

fn is_scrubbed(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.starts_with(SCRUBBED_PREFIX))
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
}
