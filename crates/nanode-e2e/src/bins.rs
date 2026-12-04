//! The real binaries a system runs: `nanoded` (started by the local
//! provider) and `nanode` (run by the tests), plus Pi and Nanode's
//! extension from the repository.
//!
//! Cargo gives a test the paths of its own package's binaries only, so the
//! harness builds the other two itself, once per test process, with the
//! same cargo and profile the tests were built with.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use anyhow::{Context as _, bail};

/// Paths of everything a system needs from the repository.
#[derive(Debug, Clone)]
pub struct Bins {
    /// The `nanode` command-line client.
    pub nanode: PathBuf,
    /// The sandbox daemon.
    pub nanoded: PathBuf,
    /// Pi, pinned in `harness/`.
    pub pi: PathBuf,
    /// Nanode's Pi extension.
    pub extension_dir: PathBuf,
}

/// The repository's root directory.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Whether Pi is installed (`npm ci --ignore-scripts` in `harness/`).
pub fn pi_installed() -> bool {
    repo_root().join("harness/node_modules/.bin/pi").exists()
}

/// Builds the binaries once per process and returns their paths.
pub fn bins() -> anyhow::Result<&'static Bins> {
    static BINS: OnceLock<Result<Bins, String>> = OnceLock::new();
    BINS.get_or_init(|| build().map_err(|e| format!("{e:#}")))
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e}"))
}

fn build() -> anyhow::Result<Bins> {
    let root = repo_root();
    let pi = root.join("harness/node_modules/.bin/pi");
    if !pi.exists() {
        bail!("Pi is not installed: run `npm ci --ignore-scripts` in harness/");
    }
    // The profile the running test was built with, from its own path
    // (target/<profile>/deps/<test>).
    let exe = std::env::current_exe().context("finding the test executable")?;
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or("debug");
    let profile = if profile_dir == "debug" {
        "dev"
    } else {
        profile_dir
    };
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = Command::new(cargo)
        .current_dir(&root)
        .args([
            "build",
            "--quiet",
            "--message-format=json-render-diagnostics",
            "--profile",
            profile,
            "-p",
            "nanode-cli",
            "--bin",
            "nanode",
            "-p",
            "nanode-daemon",
            "--bin",
            "nanoded",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .context("running cargo build")?;
    if !out.status.success() {
        bail!("cargo build of nanode and nanoded failed");
    }
    let mut nanode = None;
    let mut nanoded = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(exe) = msg["executable"].as_str() else {
            continue;
        };
        match msg["target"]["name"].as_str() {
            Some("nanode") => nanode = Some(PathBuf::from(exe)),
            Some("nanoded") => nanoded = Some(PathBuf::from(exe)),
            _ => {}
        }
    }
    Ok(Bins {
        nanode: nanode.context("cargo did not report the nanode binary")?,
        nanoded: nanoded.context("cargo did not report the nanoded binary")?,
        pi,
        extension_dir: root.join("extensions/nanode"),
    })
}
