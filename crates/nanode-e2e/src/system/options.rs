//! What a test may change about the system it starts.

use std::path::PathBuf;
use std::time::Duration;

use nanode_control::Tunables;

/// What to change from the defaults when starting a system.
#[derive(Debug, Clone)]
pub struct Options {
    /// Timings and limits of the control plane. The default lets a user set
    /// `idle_to_warm_secs` and `warm_to_cold_secs` as low as one second
    /// (the product's lower bounds are a minute and an hour).
    pub tunables: Tunables,
    /// How often the control plane's reaper ticks (`config.tick_interval`);
    /// `None` keeps the configuration's default.
    pub tick_interval: Option<Duration>,
    /// Sign the user in on [`System::device`] with `nanode login`.
    pub sign_in: bool,
    /// The user the daemons run the agent as. Needs the tests to run as
    /// root, and the user to exist; the system is skipped otherwise.
    pub agent_user: Option<String>,
    /// Give the control plane the fake Supabase Auth's secret key, so
    /// deleting an account deletes the sign-in user too.
    pub delete_sign_in: bool,
    /// Start this instead of the real `nanoded`: a path that does not
    /// exist gives machines whose daemon never connects.
    pub daemon_bin: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tunables: Tunables {
                create_auth_users: true,
                min_idle_to_warm_secs: 1,
                min_warm_to_cold_secs: 1,
                // The sweep's own timer would run in the middle of a
                // test's checks that nothing touches the provider or
                // storage; a test sweeps with the cron route.
                sweep_first_after: Duration::from_secs(3600),
                ..Tunables::default()
            },
            tick_interval: None,
            sign_in: true,
            agent_user: None,
            delete_sign_in: false,
            daemon_bin: None,
        }
    }
}

impl Options {
    /// Options for the sleep tests: the reaper ticks every 200 ms, so a
    /// thread moves within a fraction of a second of its interval.
    pub fn sleepy() -> Self {
        Self {
            tick_interval: Some(Duration::from_millis(200)),
            ..Self::default()
        }
    }
}
