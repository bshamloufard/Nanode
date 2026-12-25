//! How long a test waits.

use std::time::Duration;

/// Generous: the machine running the tests may be busy, and Pi starts slowly.
pub const DEADLINE: Duration = Duration::from_secs(60);
