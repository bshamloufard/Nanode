//! The usual start of a test: a control plane and a daemon with its harness
//! running.

use std::path::PathBuf;

use nanode_proto::daemon::DaemonEvent;
use serde_json::Value;

use super::control_plane::Cp;
use super::repository::make_repo;
use super::sandbox::{Daemon, Sandbox};

/// Everything needed for one test: control plane, sandbox, daemon, and the
/// harness up and running.
pub struct Setup {
    /// First, so that the daemon and its terminals are killed before the
    /// directory they write in is removed.
    pub daemon: Daemon,
    pub cp: Cp,
    pub sb: Sandbox,
}

impl Setup {
    /// Starts it all and waits until `status` says the harness runs.
    pub async fn start(pi_bin: PathBuf, repo: bool, extra_env: &[(&str, &str)]) -> Self {
        let mut sb = Sandbox::new(pi_bin);
        let cp = Cp::start(&sb.git_root).await;
        if repo {
            make_repo(&sb.git_root, "o", "r");
            cp.set_repo("o", "r", "main");
        }
        sb.write_boot(&cp, "tok-boot-1");
        let daemon = sb.spawn(extra_env);
        cp.wait_status(|s| s.harness == nanode_proto::daemon::HarnessStatus::Running)
            .await;
        Setup { cp, sb, daemon }
    }

    /// Data of an event as JSON.
    pub fn data(e: &DaemonEvent) -> &Value {
        &e.data
    }
}
