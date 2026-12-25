//! Pi, the harness pinned in `harness/`, and the user it runs as.

use std::path::{Path, PathBuf};

use nix::unistd::{Uid, User};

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

/// [`pi`]'s answer, or the end of the test.
#[allow(unused_macros)]
macro_rules! pi_or_skip {
    ($test:expr) => {
        match $crate::common::pi($test) {
            Some(pi) => pi,
            None => return,
        }
    };
}
pub(crate) use pi_or_skip;

/// Has the daemon run the agent as `nobody`. Only a root daemon can.
pub const AS_NOBODY: (&str, &str) = ("NANODE_AGENT_USER", "nobody");

/// The user `nobody`, for a test that must run as root and switch to it;
/// `None` (with a message saying the test is skipped) where it cannot.
pub fn nobody(test: &str) -> Option<User> {
    if !Uid::effective().is_root() {
        eprintln!("SKIPPED {test}: the test process is not root");
        return None;
    }
    let user = User::from_name("nobody").ok().flatten();
    if user.is_none() {
        eprintln!("SKIPPED {test}: there is no user nobody");
    }
    user
}

/// The daemon's settings for a test whose agent must not be root: `nobody`
/// when the tests run as root, nothing otherwise (the agent is then the
/// test's own user). `None`, with a message, when the tests run as root and
/// there is no `nobody`.
pub fn agent_user(test: &str) -> Option<Vec<(&'static str, &'static str)>> {
    if Uid::effective().is_root() {
        nobody(test)?;
        return Some(vec![AS_NOBODY]);
    }
    Some(Vec::new())
}
