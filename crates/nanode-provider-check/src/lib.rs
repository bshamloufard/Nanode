//! The provider check: the thirteen steps of "The provider check" in
//! `docs/contracts/sandbox-provider.md`, against any
//! [`SandboxProvider`] with its [`ProviderCheckHooks`].
//!
//! The check serves its own control plane ([`control_plane`]) on a listener
//! it is given; the daemon in the machine dials the separate
//! `advertise_url`, which for a real vendor must be a public URL that
//! reaches that listener. Every step ends `Pass`, `Partial` (passed, with
//! points it could not check), `Fail` or `Skip`; later steps still run after
//! a failure where they can, and the machine is always destroyed at the end.
//!
//! The end-to-end test against the local provider with the real `nanoded`
//! is in `crates/nanode-daemon/tests/provider_check_local.rs`, where cargo
//! can name the daemon binary.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

pub mod control_plane;
mod report;
mod run;

pub use report::{CheckReport, Outcome, SeenHello, StepReport, Timings};
pub use run::run_check;

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use nanode_sandbox::{ProviderCheckHooks, SandboxProvider};
use url::Url;

/// A startup probe that the configured image yields the isolation the
/// provider reports (the Daytona adapter's `verify()`).
pub type VerifyFn = Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// What is checked.
#[derive(Clone)]
pub struct CheckTarget {
    /// The provider.
    pub provider: Arc<dyn SandboxProvider>,
    /// Its vendor-specific probes.
    pub hooks: Arc<dyn ProviderCheckHooks>,
    /// Whether `revoke_port` really cuts a URL off. Nothing in
    /// `Capabilities` says so, so the caller does.
    pub can_revoke_ports: bool,
    /// Run in step 1 when the provider claims `Vm` isolation.
    pub verify_isolation: Option<VerifyFn>,
}

/// A command that serves HTTP on a port inside the machine (the real image
/// starts noVNC). Run with `sh -c` in the background.
#[derive(Debug, Clone)]
pub struct Desktop {
    /// Shell command that keeps serving until killed.
    pub command: String,
    /// The port it serves on.
    pub port: u16,
}

/// Settings of one run.
#[derive(Debug, Clone)]
pub struct CheckConfig {
    /// The URL the daemon dials (its boot file's `control_url`).
    pub advertise_url: Url,
    /// `SandboxSpec.image`.
    pub image: String,
    /// `SandboxSpec.size`; `None`: the provider's first size class.
    pub size: Option<String>,
    /// `SandboxSpec.region`.
    pub region: Option<String>,
    /// Value of the `nanode-env` label.
    pub env_label: String,
    /// The agent's user, for step 4; `None` checks the default user only.
    pub agent_user: Option<String>,
    /// Step 10's desktop; `None` skips the step.
    pub desktop: Option<Desktop>,
    /// How long to wait for a daemon's `hello`, or for a URL to answer.
    pub hello_timeout: Duration,
    /// How long step 5 watches for a second daemon after the second
    /// `start_daemon`. Proving that something does not happen needs a
    /// window.
    pub settle: Duration,
    /// Deadline of each provider call.
    pub call_timeout: Duration,
    /// The vendor is a simulation running on this computer (the fake
    /// Daytona). It cannot switch users or give a machine its own kernel, so
    /// step 4 reports those two points as not checked instead of failing.
    pub simulated: bool,
}

impl CheckConfig {
    /// Defaults for everything but the URL the daemon dials.
    pub fn new(advertise_url: Url) -> Self {
        Self {
            advertise_url,
            image: "default".to_owned(),
            size: None,
            region: None,
            env_label: "check".to_owned(),
            agent_user: None,
            desktop: None,
            hello_timeout: Duration::from_secs(120),
            settle: Duration::from_secs(3),
            call_timeout: Duration::from_secs(600),
            simulated: false,
        }
    }
}
