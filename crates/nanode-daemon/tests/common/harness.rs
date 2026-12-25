//! Pi, the harness pinned in `harness/`.

use std::path::{Path, PathBuf};

/// Lets a daemon that runs as root with no agent user run Pi as root, as
/// the local development provider does. Tests that run Pi as the test
/// process's own user pass it; it means nothing to a daemon that is not
/// root.
pub const ROOT_AGENT: (&str, &str) = ("NANODE_ALLOW_ROOT_AGENT", "1");

/// The repository root.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Pi's binary, or `None` (with a message saying the test is skipped) when
/// `harness/node_modules` is absent.
pub fn pi(test: &str) -> Option<PathBuf> {
    let bin = repo_root().join("harness/node_modules/.bin/pi");
    if bin.exists() {
        Some(bin)
    } else {
        eprintln!(
            "SKIPPED {test}: harness/node_modules is absent; run `npm ci --ignore-scripts` in harness/ to run the tests that need Pi"
        );
        None
    }
}
