//! Test support: a database per test, a JWKS server with a key made at run
//! time, a scripted sandbox provider, an in-memory GitHub, and socket
//! clients that speak the wire types.
//!
//! Tests need Postgres at `NANODE_TEST_DATABASE_URL` and skip (with a
//! message) when it is not set.

// Each test program uses a part of it.
#![allow(dead_code, unused_imports)]

mod app;
mod capsules;
mod client;
mod daemon;
mod database;
mod github;
mod log;
mod provider;
mod pushes;
mod sockets;
mod tokens;

use std::time::Duration;

pub use app::{CRON_SECRET, TestApp, USER_ANTHROPIC_KEY, fast_tunables};
pub use capsules::{CapsuleScript, ScriptedCapsules, manifest};
pub use client::ClientConn;
pub use daemon::{DaemonConn, ev, hello, item, status, turn_completed, turn_started};
pub use database::{TestDb, rows_holding};
pub use github::{DEFAULT_INSTALLATION, DEFAULT_REPO, MemGitHub, github_id, login_of};
pub use log::{CapturedLog, capture_log};
pub use provider::{StubProvider, StubState};
pub use pushes::PushLog;
pub use sockets::{Frame, Read};
pub use tokens::Jwks;

/// How long a test waits for something that should happen at once.
pub const WAIT: Duration = Duration::from_secs(10);
